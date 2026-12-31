//! Asahi M1 capture probe and raw-frame dumper.
//!
//! Uses direct V4L2 on the current Asahi `apple-isp` single-node NV12 capture
//! device (`/dev/video0`). No libcamera, PipeWire, or GStreamer dependency.

use anyhow::{bail, Context, Result};
use kodecs_v4l::framesize::FrameSizeEnum;
use kodecs_v4l::io::mmap::Stream as MmapStream;
use kodecs_v4l::{Device, Format, FourCC};
use ocrs::{ImageSource, OcrEngine, OcrEngineParams};
use perception::{
    detect_screen_quad, draw_quad_overlay, load_rgb, pad_quad, rectify_screen, save_rgb, Image,
    Point2, Quad, ScreenDetection,
};
use rig_asahi::{nv12_luma_stats, nv12_to_rgb24};
use rten::Model;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::io::{BufWriter, Write};
use std::num::NonZeroU32;
use std::time::Duration;

const DEFAULT_DEVICE: &str = "/dev/video0";
const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;
const DEFAULT_FRAMES: u32 = 10;
const DEFAULT_WARMUP: u32 = 15;
const DEFAULT_SHADOW_WIDTH: u32 = 960;
const DEFAULT_SHADOW_HEIGHT: u32 = 444;
const DEFAULT_PAD: f64 = 0.015;

fn usage() -> &'static str {
    "usage:
  rig-asahi probe [--device /dev/video0]
  rig-asahi dump [--device /dev/video0] --out FILE.nv12 [--frames 10] [--width 1280] [--height 720] [--warmup 15] [--ppm-first FILE.ppm] [--ppm-index 0]
  rig-asahi rectify --input FRAME.png --out-dir DIR [--quad x1,y1,x2,y2,x3,y3,x4,y4] [--width 960] [--height 444] [--pad 0.015]
  rig-asahi shadow --input FRAME.png --out-dir DIR [--quad x1,y1,x2,y2,x3,y3,x4,y4] [--width 960] [--height 444] [--pad 0.015] [--no-ocr]
"
}

#[derive(Debug, PartialEq)]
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
    Rectify {
        input: String,
        out_dir: String,
        width: u32,
        height: u32,
        quad: Option<String>,
        pad: f64,
    },
    Shadow {
        input: String,
        out_dir: String,
        width: u32,
        height: u32,
        quad: Option<String>,
        pad: f64,
        no_ocr: bool,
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
    let (default_w, default_h) = if cmd == "rectify" || cmd == "shadow" {
        (DEFAULT_SHADOW_WIDTH, DEFAULT_SHADOW_HEIGHT)
    } else {
        (DEFAULT_WIDTH, DEFAULT_HEIGHT)
    };
    let mut width = default_w;
    let mut height = default_h;
    let mut warmup = DEFAULT_WARMUP;
    let mut ppm_first = None;
    let mut ppm_index = 0u32;
    let mut input = None;
    let mut out_dir = None;
    let mut quad_arg = None;
    let mut pad = DEFAULT_PAD;
    let mut no_ocr = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--device" => device = iter.next().context("--device requires a path")?,
            "--out" => out = Some(iter.next().context("--out requires a path")?),
            "--input" => input = Some(iter.next().context("--input requires a path")?),
            "--out-dir" => out_dir = Some(iter.next().context("--out-dir requires a path")?),
            "--quad" => quad_arg = Some(iter.next().context("--quad requires 8 comma-separated numbers")?),
            "--pad" => {
                pad = iter
                    .next()
                    .context("--pad requires a fraction")?
                    .parse()
                    .context("--pad must be a number")?;
            }
            "--no-ocr" => no_ocr = true,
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
        "rectify" => Ok(Command::Rectify {
            input: input.context("rectify requires --input")?,
            out_dir: out_dir.context("rectify requires --out-dir")?,
            width,
            height,
            quad: quad_arg,
            pad,
        }),
        "shadow" => Ok(Command::Shadow {
            input: input.context("shadow requires --input")?,
            out_dir: out_dir.context("shadow requires --out-dir")?,
            width,
            height,
            quad: quad_arg,
            pad,
            no_ocr,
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

fn parse_quad_arg(s: &str) -> Result<Quad> {
    let vals: Vec<f64> = s
        .split(',')
        .map(|v| v.trim().parse::<f64>())
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("--quad must contain eight comma-separated numbers")?;
    if vals.len() != 8 {
        bail!("--quad requires 8 numbers: x1,y1,x2,y2,x3,y3,x4,y4");
    }
    let quad = Quad::new([
        Point2::new(vals[0], vals[1]),
        Point2::new(vals[2], vals[3]),
        Point2::new(vals[4], vals[5]),
        Point2::new(vals[6], vals[7]),
    ]);
    quad.validate()
        .map_err(|e| anyhow::anyhow!("invalid --quad: {e:?}"))?;
    Ok(quad)
}

fn fmt_quad(q: &Quad) -> String {
    q.corners
        .iter()
        .map(|p| format!("({:.1},{:.1})", p.x, p.y))
        .collect::<Vec<_>>()
        .join(" ")
}

fn run_shadow(
    input: &str,
    out_dir: &str,
    width: u32,
    height: u32,
    quad_arg: Option<&str>,
    pad: f64,
    run_ocr: bool,
) -> Result<()> {
    let out_dir = PathBuf::from(out_dir);
    std::fs::create_dir_all(&out_dir)
        .with_context(|| format!("create output directory {}", out_dir.display()))?;
    let img: Image = load_rgb(Path::new(input))?;
    let (raw_quad, detection): (Quad, Option<ScreenDetection>) = if let Some(q) = quad_arg {
        (parse_quad_arg(q)?, None)
    } else {
        let det = detect_screen_quad(&img)?;
        (det.quad, Some(det))
    };
    let quad = pad_quad(&raw_quad, pad)?;
    println!("raw quad:     {}", fmt_quad(&raw_quad));
    println!("padded quad:  {} (pad={pad})", fmt_quad(&quad));
    if let Some(det) = &detection {
        println!(
            "detector:     mask_pixels={} active_blocks={} hull_points={}",
            det.mask_pixels, det.active_blocks, det.hull_points
        );
    }

    let overlay = draw_quad_overlay(&img, &quad);
    let overlay_path = out_dir.join("overlay.png");
    save_rgb(&overlay, &overlay_path)?;
    println!("wrote {}", overlay_path.display());

    let rectified = rectify_screen(&img, &quad, width, height)?;
    let rectified_path = out_dir.join("rectified.png");
    save_rgb(&rectified, &rectified_path)?;
    println!("wrote {} ({}x{})", rectified_path.display(), width, height);

    let mut summary = format!(
        "input={input}\nraw_quad={}\npadded_quad={}\nrectified={}x{}\n",
        fmt_quad(&raw_quad),
        fmt_quad(&quad),
        width,
        height
    );
    if let Some(det) = &detection {
        summary.push_str(&format!(
            "mask_pixels={}\nactive_blocks={}\nhull_points={}\n",
            det.mask_pixels, det.active_blocks, det.hull_points
        ));
    }
    std::fs::write(out_dir.join("shadow.txt"), &summary)?;

    if run_ocr {
        run_ocr_auto(&rectified, &rectified_path, &out_dir)?;
    }
    println!("shadow outputs in {}", out_dir.display());
    Ok(())
}

fn ocrs_models_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OCRS_MODELS_DIR") {
        return PathBuf::from(dir);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("models");
            if bundled.join("text-detection.onnx").is_file()
                && bundled.join("text-recognition.onnx").is_file()
            {
                return bundled;
            }
        }
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache/ocrs")
}

fn run_ocr_auto(image: &Image, image_path: &Path, out_dir: &Path) -> Result<()> {
    let models_dir = ocrs_models_dir();
    let det = models_dir.join("text-detection.onnx");
    let rec = models_dir.join("text-recognition.onnx");
    if det.is_file() && rec.is_file() {
        return run_ocrs(image, &det, &rec, out_dir);
    }
    let has_tesseract = std::process::Command::new("tesseract")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if has_tesseract {
        return run_tesseract(image_path, out_dir);
    }
    bail!(
        "no OCR backend found: download ocrs models to {} or install tesseract",
        models_dir.display()
    );
}

fn run_ocrs(image: &Image, det_path: &Path, rec_path: &Path, out_dir: &Path) -> Result<()> {
    let detection = Model::load_file(det_path)
        .with_context(|| format!("load OCR detection model {}", det_path.display()))?;
    let recognition = Model::load_file(rec_path)
        .with_context(|| format!("load OCR recognition model {}", rec_path.display()))?;
    let engine = OcrEngine::new(OcrEngineParams {
        detection_model: Some(detection),
        recognition_model: Some(recognition),
        ..Default::default()
    })
    .map_err(|e| anyhow::anyhow!("create ocrs engine: {e}"))?;
    let source = ImageSource::from_bytes(image.as_raw(), (image.width(), image.height()))
        .map_err(|e| anyhow::anyhow!("prepare OCR image: {e}"))?;
    let input = engine
        .prepare_input(source)
        .map_err(|e| anyhow::anyhow!("ocrs prepare input: {e}"))?;
    let words = engine
        .detect_words(&input)
        .map_err(|e| anyhow::anyhow!("ocrs detect words: {e}"))?;
    let lines = engine.find_text_lines(&input, &words);
    let recognized = engine
        .recognize_text(&input, &lines)
        .map_err(|e| anyhow::anyhow!("ocrs recognize: {e}"))?;
    let mut texts: Vec<String> = Vec::new();
    for line in recognized.iter().flatten() {
        let text = line.to_string();
        if text.len() > 1 {
            texts.push(text);
        }
    }
    let all = texts.join("\n") + "\n";
    std::fs::write(out_dir.join("ocr.txt"), &all)?;
    let numeric: Vec<&str> = texts
        .iter()
        .map(|s| s.as_str())
        .filter(|s| s.chars().any(|c| c.is_ascii_digit()))
        .collect();
    std::fs::write(out_dir.join("ocr_numeric.txt"), numeric.join("\n") + "\n")?;
    println!("--- OCR (ocrs) ---");
    for t in &texts {
        println!("{t}");
    }
    println!("--- OCR numeric lines ---");
    for t in numeric {
        println!("{t}");
    }
    Ok(())
}

fn run_tesseract(image_path: &Path, out_dir: &Path) -> Result<()> {
    let output = std::process::Command::new("tesseract")
        .arg(image_path)
        .arg("stdout")
        .args(["--psm", "11", "-l", "eng"])
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!(
                    "tesseract not found; install tesseract + English traineddata (Fedora: tesseract tesseract-langpack-eng)"
                )
            } else {
                anyhow::anyhow!("run tesseract: {e}")
            }
        })?;
    if !output.status.success() {
        bail!(
            "tesseract failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&output.stdout);
    std::fs::write(out_dir.join("ocr.txt"), text.as_bytes())?;
    println!("--- OCR (psm 11) ---");
    println!("{}", text.trim());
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
        Command::Rectify {
            input,
            out_dir,
            width,
            height,
            quad,
            pad,
        } => run_shadow(&input, &out_dir, width, height, quad.as_deref(), pad, false),
        Command::Shadow {
            input,
            out_dir,
            width,
            height,
            quad,
            pad,
            no_ocr,
        } => run_shadow(
            &input,
            &out_dir,
            width,
            height,
            quad.as_deref(),
            pad,
            !no_ocr,
        ),
    }
}
