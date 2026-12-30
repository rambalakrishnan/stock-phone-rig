//! Asahi M1 capture probe and raw-frame dumper.
//!
//! Uses direct V4L2 on the current Asahi `apple-isp` single-node NV12 capture
//! device (`/dev/video0`). No libcamera, PipeWire, or GStreamer dependency.

use anyhow::{bail, Context, Result};
use kodecs_v4l::framesize::FrameSizeEnum;
use kodecs_v4l::io::mmap::Stream as MmapStream;
use kodecs_v4l::{Device, Format, FourCC};
use rig_asahi::{nv12_luma_stats, nv12_to_rgb24};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::num::NonZeroU32;
use std::time::Duration;

const DEFAULT_DEVICE: &str = "/dev/video0";
const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;
const DEFAULT_FRAMES: u32 = 10;
const DEFAULT_WARMUP: u32 = 15;

fn usage() -> &'static str {
    "usage:
  rig-asahi probe [--device /dev/video0]
  rig-asahi dump [--device /dev/video0] --out FILE.nv12 [--frames 10] [--width 1280] [--height 720] [--warmup 15] [--ppm-first FILE.ppm] [--ppm-index 0]
"
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Probe {
        device: String,
    },
    Dump {
        device: String,
        out: String,
        frames: u32,
        width: u32,
        height: u32,
        warmup: u32,
        ppm_first: Option<String>,
        ppm_index: u32,
    },
}

fn parse_args<I, S>(args: I) -> Result<Command>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter().map(|s| s.as_ref().to_owned());
    let cmd = iter.next().context(usage())?;
    if cmd == "-h" || cmd == "--help" {
        print!("{}", usage());
        std::process::exit(0);
    }
    let mut device = DEFAULT_DEVICE.to_owned();
    let mut out = None;
    let mut frames = DEFAULT_FRAMES;
    let mut width = DEFAULT_WIDTH;
    let mut height = DEFAULT_HEIGHT;
    let mut warmup = DEFAULT_WARMUP;
    let mut ppm_first = None;
    let mut ppm_index = 0u32;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--device" => device = iter.next().context("--device requires a path")?,
            "--out" => out = Some(iter.next().context("--out requires a path")?),
            "--frames" => {
                frames = iter
                    .next()
                    .context("--frames requires a number")?
                    .parse()
                    .context("--frames must be a positive integer")?;
            }
            "--width" => {
                width = iter
                    .next()
                    .context("--width requires a number")?
                    .parse()
                    .context("--width must be a positive integer")?;
            }
            "--height" => {
                height = iter
                    .next()
                    .context("--height requires a number")?
                    .parse()
                    .context("--height must be a positive integer")?;
            }
            "--warmup" => {
                warmup = iter
                    .next()
                    .context("--warmup requires a number")?
                    .parse()
                    .context("--warmup must be a non-negative integer")?;
            }
            "--ppm-first" => {
                ppm_first = Some(iter.next().context("--ppm-first requires a path")?);
            }
            "--ppm-index" => {
                ppm_index = iter
                    .next()
                    .context("--ppm-index requires a number")?
                    .parse()
                    .context("--ppm-index must be a non-negative integer")?;
            }
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}\n{}", usage()),
        }
    }

    if frames == 0 || width == 0 || height == 0 {
        bail!("frames, width, and height must be > 0");
    }

    match cmd.as_str() {
        "probe" => Ok(Command::Probe { device }),
        "dump" => Ok(Command::Dump {
            device,
            out: out.context("dump requires --out FILE.nv12")?,
            frames,
            width,
            height,
            warmup,
            ppm_first,
            ppm_index,
        }),
        _ => bail!("unknown command `{cmd}`\n{}", usage()),
    }
}

fn probe(device_path: &str) -> Result<()> {
    let dev = Device::with_path(device_path)
        .with_context(|| format!("open V4L2 device {device_path}"))?;
    println!("Device: {device_path}");
    println!("Capabilities:\n{}", dev.query_caps()?);
    println!("Active format:\n{}", dev.format()?);
    println!("Active parameters:\n{}", dev.params()?);

    println!("Formats:");
    for fmt in dev.formats() {
        let fmt = fmt?;
        println!("  {} ({})", fmt.fourcc, fmt.description);
        for size in dev.frame_sizes(fmt.fourcc) {
            let size = match size {
                Ok(size) => size,
                Err(err) => {
                    println!("    framesizes unavailable: {err}");
                    break;
                }
            };
            println!("    {size}");
            if let FrameSizeEnum::Discrete(d) = &size {
                for interval in dev.frame_intervals(fmt.fourcc, d.width, d.height) {
                    match interval {
                        Ok(interval) => println!("      interval: {interval}"),
                        Err(err) => {
                            println!("      intervals unavailable: {err}");
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn dump(
    device_path: &str,
    out: &str,
    frames: u32,
    width: u32,
    height: u32,
    warmup: u32,
    ppm_first: Option<&str>,
    ppm_index: u32,
) -> Result<()> {
    if ppm_index >= frames {
        bail!("--ppm-index {ppm_index} is outside the {frames} saved frame(s)");
    }
    let dev = Device::with_path(device_path)
        .with_context(|| format!("open V4L2 device {device_path}"))?;

    let requested = Format::new(width, height, FourCC::new(b"NV12"));
    let format = dev
        .set_format(&requested)
        .with_context(|| format!("set NV12 {width}x{height}"))?;
    if format.fourcc != FourCC::new(b"NV12") {
        bail!("driver did not accept NV12; active format: {format}");
    }
    if format.width != width || format.height != height {
        bail!(
            "driver adjusted format to {}x{} (requested {width}x{height})",
            format.width,
            format.height
        );
    }
    println!("Active format:\n{format}");

    let file = File::create(out).with_context(|| format!("create {out}"))?;
    let mut writer = BufWriter::new(file);
    let mut stream = MmapStream::new(
        &dev,
        NonZeroU32::new(4).unwrap(),
        Some(Duration::from_secs(2)),
    )
    .context("create MMAP capture stream")?;

    for _ in 0..warmup {
        let _ = stream.next_frame().context("dequeue warmup frame")?;
    }
    if warmup > 0 {
        println!("discarded {warmup} warmup frame(s)");
    }

    for i in 0..frames {
        let (buf, meta) = stream.next_frame().context("dequeue frame")?;
        let (luma_mean, luma_min, luma_max) = nv12_luma_stats(
            buf,
            format.width as usize,
            format.height as usize,
            format.stride as usize,
        );
        writer.write_all(buf).context("write raw NV12 frame")?;
        println!(
            "frame {i}: bytes={} luma_mean={luma_mean:.1} min={luma_min} max={luma_max} seq={} timestamp={}",
            buf.len(),
            meta.sequence,
            meta.timestamp
        );
        if i == ppm_index {
            if let Some(ppm_path) = ppm_first {
                let rgb = nv12_to_rgb24(
                    buf,
                    format.width as usize,
                    format.height as usize,
                    format.stride as usize,
                    format.stride as usize,
                );
                let mut ppm = BufWriter::new(
                    File::create(ppm_path).with_context(|| format!("create {ppm_path}"))?,
                );
                write!(ppm, "P6\n{} {}\n255\n", format.width, format.height)?;
                ppm.write_all(&rgb)?;
                ppm.flush()?;
                println!("wrote {ppm_path}");
            }
        }
    }
    writer.flush()?;
    drop(stream);
    println!("wrote {frames} frame(s) to {out}");
    Ok(())
}

fn main() -> Result<()> {
    match parse_args(std::env::args().skip(1))? {
        Command::Probe { device } => probe(&device),
        Command::Dump {
            device,
            out,
            frames,
            width,
            height,
            warmup,
            ppm_first,
            ppm_index,
        } => dump(
            &device,
            &out,
            frames,
            width,
            height,
            warmup,
            ppm_first.as_deref(),
            ppm_index,
        ),
    }
}
