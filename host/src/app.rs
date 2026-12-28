//! Application entry-point orchestration and CLI parsing.
//!
//! On macOS [`run`] starts AVFoundation capture, optionally loads the Core ML
//! `resample` warp model and builds the fp32 coordinate grid via
//! [`crate::geometry`], and runs throttled Vision OCR on frames.
//!
//! The scaffold intentionally uses a full-frame source quad (identity
//! calibration) when warping until the corner-detector/tracker module supplies
//! a real display quad. OCR and warp paths are wired so the model and capture
//! can be exercised as soon as a `.mlmodelc` and app bundle exist.
//!
//! On non-macOS, [`run`] returns [`AppError::UnsupportedPlatform`] after
//! validating the config; only CLI/config/pure-Rust logic is testable on Linux.

use crate::capture::CaptureError;
use crate::config::{Config, ConfigError};
use crate::geometry::GeometryError;
use crate::ml::MlError;
use crate::ocr::OcrError;
use crate::transport::link::LinkError;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum AppError {
    Config(ConfigError),
    Capture(CaptureError),
    Geometry(GeometryError),
    Ml(MlError),
    Ocr(OcrError),
    Transport(LinkError),
    UnsupportedPlatform(&'static str),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(err) => write!(f, "{err}"),
            Self::Capture(err) => write!(f, "{err}"),
            Self::Geometry(err) => write!(f, "geometry error: {err}"),
            Self::Ml(err) => write!(f, "{err}"),
            Self::Ocr(err) => write!(f, "{err}"),
            Self::Transport(err) => write!(f, "{err}"),
            Self::UnsupportedPlatform(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(err) => Some(err),
            Self::Capture(err) => Some(err),
            Self::Geometry(err) => Some(err),
            Self::Ml(err) => Some(err),
            Self::Ocr(err) => Some(err),
            Self::Transport(err) => Some(err),
            Self::UnsupportedPlatform(_) => None,
        }
    }
}

impl From<ConfigError> for AppError {
    fn from(err: ConfigError) -> Self {
        Self::Config(err)
    }
}

impl From<CaptureError> for AppError {
    fn from(err: CaptureError) -> Self {
        Self::Capture(err)
    }
}

impl From<GeometryError> for AppError {
    fn from(err: GeometryError) -> Self {
        Self::Geometry(err)
    }
}

impl From<MlError> for AppError {
    fn from(err: MlError) -> Self {
        Self::Ml(err)
    }
}

impl From<OcrError> for AppError {
    fn from(err: OcrError) -> Self {
        Self::Ocr(err)
    }
}

impl From<LinkError> for AppError {
    fn from(err: LinkError) -> Self {
        Self::Transport(err)
    }
}

/// Parsed command-line action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Run {
        config_path: Option<PathBuf>,
        max_frames: Option<u64>,
    },
    PrintConfig {
        config_path: Option<PathBuf>,
    },
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError(pub String);

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CliError {}

/// Parse arguments excluding `argv[0]`.
pub fn parse_args<I, S>(args: I) -> Result<CliCommand, CliError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut config_path: Option<PathBuf> = None;
    let mut max_frames: Option<u64> = None;
    let mut print_config = false;
    let mut help = false;
    let mut version = false;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let arg = arg.as_ref();
        match arg {
            "-h" | "--help" => help = true,
            "-V" | "--version" => version = true,
            "--print-config" => print_config = true,
            "--config" => {
                let value = iter
                    .next()
                    .ok_or_else(|| CliError("--config requires a path".into()))?;
                let value = value.as_ref();
                if value.is_empty() {
                    return Err(CliError("--config path must not be empty".into()));
                }
                config_path = Some(PathBuf::from(value));
            }
            "--frames" => {
                let value = iter
                    .next()
                    .ok_or_else(|| CliError("--frames requires a positive integer".into()))?;
                max_frames = Some(parse_frames(value.as_ref())?);
            }
            _ => {
                if let Some(value) = arg.strip_prefix("--config=") {
                    if value.is_empty() {
                        return Err(CliError("--config path must not be empty".into()));
                    }
                    config_path = Some(PathBuf::from(value));
                } else if let Some(value) = arg.strip_prefix("--frames=") {
                    max_frames = Some(parse_frames(value)?);
                } else {
                    return Err(CliError(format!("unknown argument: {arg}")));
                }
            }
        }
    }

    if help {
        return Ok(CliCommand::Help);
    }
    if version {
        return Ok(CliCommand::Version);
    }
    if print_config {
        if max_frames.is_some() {
            return Err(CliError(
                "--print-config cannot be combined with --frames".into(),
            ));
        }
        return Ok(CliCommand::PrintConfig { config_path });
    }
    Ok(CliCommand::Run {
        config_path,
        max_frames,
    })
}

fn parse_frames(value: &str) -> Result<u64, CliError> {
    let n: u64 = value
        .parse()
        .map_err(|_| CliError(format!("invalid --frames value `{value}`")))?;
    if n == 0 {
        return Err(CliError("--frames must be >= 1".into()));
    }
    Ok(n)
}

/// Load a config file or defaults, then validate it.
pub fn load_config(path: Option<&Path>) -> Result<Config, ConfigError> {
    let config = match path {
        Some(path) => Config::load(path)?,
        None => Config::default(),
    };
    config.validate()?;
    Ok(config)
}

/// Run the host runtime.
///
/// On Linux/other non-macOS targets this validates the config and returns
/// [`AppError::UnsupportedPlatform`].
pub fn run(config: Config) -> Result<(), AppError> {
    config.validate().map_err(AppError::Config)?;

    #[cfg(target_os = "macos")]
    {
        run_macos(config)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = config;
        Err(AppError::UnsupportedPlatform(
            "rig-host runtime requires macOS (AVFoundation, Vision, Core ML); Linux builds only compile/test the pure-Rust modules and stubs",
        ))
    }
}

#[cfg(target_os = "macos")]
fn run_macos(config: Config) -> Result<(), AppError> {
    use crate::capture::{Camera, Frame};
    use crate::geometry::{build_inverse_homography, generate_warp_grid, Point, WarpGridSpec};
    use crate::ml::{CoreMlModel, WarpOutput};
    use crate::ocr::{OcrEngine, Throttle};
    use std::time::{Duration, Instant};

    let mut camera = Camera::start(&config.capture)?;
    let effect_status = camera.effect_status();
    eprintln!(
        "[rig-host] capture started (requested {}x{}@{}), center_stage_enabled={} portrait_active={} studio_light_active={}",
        config.capture.width,
        config.capture.height,
        config.capture.fps,
        effect_status.center_stage_enabled,
        effect_status.portrait_effect_active,
        effect_status.studio_light_active
    );

    let warp_model = match &config.ml.warp_model_path {
        Some(path) if !path.as_os_str().is_empty() => {
            Some(CoreMlModel::load(&config.ml).map_err(AppError::Ml)?)
        }
        _ => None,
    };
    let ocr_engine = OcrEngine::new(&config.ocr).map_err(AppError::Ocr)?;
    let mut throttle = Throttle::new(Duration::from_millis(config.ocr.min_interval_ms));
    let mut grid_cache: Option<(usize, usize, Vec<f32>)> = None;
    let canvas_w = config.ml.canvas_width as usize;
    let canvas_h = config.ml.canvas_height as usize;

    let mut frames_seen: u64 = 0;
    let mut ocr_runs: u64 = 0;

    loop {
        if let Some(max) = config.app.max_frames {
            if frames_seen >= max {
                break;
            }
        }
        let timeout = Duration::from_millis(config.app.frame_timeout_ms);
        let Some(frame) = camera.recv_frame(timeout).map_err(AppError::Capture)? else {
            continue;
        };
        frames_seen += 1;

        // Scaffold calibration: full-frame source quad. A corner tracker will
        // replace this with the detected active-display quad/homography.
        let ocr_frame: Frame = if let Some(model) = &warp_model {
            let (src_w, src_h) = (frame.width(), frame.height());
            if src_w == 0 || src_h == 0 {
                continue;
            }
            let needs_grid = match &grid_cache {
                Some((w, h, _)) => *w != src_w || *h != src_h,
                None => true,
            };
            if needs_grid {
                let quad = [
                    Point::new(0.0, 0.0),
                    Point::new((src_w - 1) as f64, 0.0),
                    Point::new((src_w - 1) as f64, (src_h - 1) as f64),
                    Point::new(0.0, (src_h - 1) as f64),
                ];
                let output_to_source =
                    build_inverse_homography(quad, canvas_w, canvas_h).map_err(AppError::Geometry)?;
                let spec = WarpGridSpec {
                    out_width: canvas_w,
                    out_height: canvas_h,
                    source_width: src_w,
                    source_height: src_h,
                    output_to_source,
                    mode: config.ml.coordinate_mode,
                    align_corners: config.ml.align_corners,
                };
                let grid = generate_warp_grid(&spec).map_err(AppError::Geometry)?;
                grid_cache = Some((src_w, src_h, grid));
            }
            let Some((_, _, grid)) = grid_cache.as_ref() else {
                continue;
            };
            match model
                .predict_warp(&frame, grid, canvas_w, canvas_h)
                .map_err(AppError::Ml)?
            {
                WarpOutput::PixelBuffer(out) => out,
                WarpOutput::Tensor { .. } => {
                    if throttle.begin(Instant::now()) {
                        throttle.finish();
                        eprintln!(
                            "[rig-host] warp model returned tensor output; OCR expects CVPixelBuffer, skipping OCR for this frame"
                        );
                    }
                    continue;
                }
            }
        } else {
            frame
        };

        let now = Instant::now();
        if throttle.begin(now) {
            let recognized = ocr_engine.recognize(&ocr_frame, None);
            throttle.finish();
            let texts = recognized.map_err(AppError::Ocr)?;
            ocr_runs += 1;
            if config.app.print_ocr {
                for t in &texts {
                    println!("{:.2}\t{}", t.confidence, t.text);
                }
            }
        }
    }

    eprintln!(
        "[rig-host] stopping: frames_seen={frames_seen} ocr_runs={ocr_runs} dropped_frames={} overwritten_frames={}",
        camera.dropped_frames(),
        camera.overwritten_frames()
    );
    camera.stop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_default_run() {
        let cmd = parse_args(Vec::<String>::new()).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Run {
                config_path: None,
                max_frames: None
            }
        );
    }

    #[test]
    fn parse_config_and_frames_options() {
        assert_eq!(
            parse_args(["--config", "/tmp/rig.json", "--frames", "5"]).unwrap(),
            CliCommand::Run {
                config_path: Some(PathBuf::from("/tmp/rig.json")),
                max_frames: Some(5)
            }
        );
        assert_eq!(
            parse_args(["--config=/tmp/a.json", "--frames=10"]).unwrap(),
            CliCommand::Run {
                config_path: Some(PathBuf::from("/tmp/a.json")),
                max_frames: Some(10)
            }
        );
        assert_eq!(
            parse_args(["--print-config", "--config=/tmp/a.json"]).unwrap(),
            CliCommand::PrintConfig {
                config_path: Some(PathBuf::from("/tmp/a.json"))
            }
        );
        assert_eq!(parse_args(["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["--version"]).unwrap(), CliCommand::Version);
    }

    #[test]
    fn parse_errors_are_explicit() {
        let err = parse_args(["--bogus"]).unwrap_err();
        assert!(err.to_string().contains("unknown argument"));
        let err = parse_args(["--config"]).unwrap_err();
        assert!(err.to_string().contains("requires a path"));
        let err = parse_args(["--frames"]).unwrap_err();
        assert!(err.to_string().contains("requires"));
        let err = parse_args(["--frames", "0"]).unwrap_err();
        assert!(err.to_string().contains(">= 1"));
        let err = parse_args(["--frames", "abc"]).unwrap_err();
        assert!(err.to_string().contains("invalid --frames"));
        let err = parse_args(["--print-config", "--frames", "2"]).unwrap_err();
        assert!(err.to_string().contains("cannot be combined"));
        let err = parse_args(["--config="]).unwrap_err();
        assert!(err.to_string().contains("must not be empty"));
    }

    #[test]
    fn load_default_config_validates() {
        let cfg = load_config(None).unwrap();
        assert_eq!(cfg.capture.width, 1920);
        assert_eq!(cfg.ocr.revision, 3);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn run_on_non_macos_returns_unsupported_after_validation() {
        let mut cfg = Config::default();
        cfg.capture.fps = 0;
        // Validation happens before the platform check.
        match run(cfg).unwrap_err() {
            AppError::Config(_) => {}
            other => panic!("expected config error, got {other:?}"),
        }

        let err = run(Config::default()).unwrap_err();
        assert!(matches!(err, AppError::UnsupportedPlatform(_)));
        assert!(err.to_string().contains("requires macOS"));
    }
}
