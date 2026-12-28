//! `rig-host` CLI entry point.

use rig_host::app::{self, CliCommand};

fn print_help() {
    println!(
        "\
rig-host {version} — macOS host runtime scaffold for the stock-phone optical/HID rig

USAGE:
    rig-host [OPTIONS]

OPTIONS:
    --config <PATH>     Load JSON configuration (defaults if omitted)
    --print-config      Print the resolved/validated JSON config and exit
    --frames <N>        Stop after N captured frames (smoke-test helper)
    -h, --help          Show this help
    -V, --version       Show version

NOTES:
    - Camera capture, Vision OCR, and Core ML require macOS plus an app bundle
      with NSCameraUsageDescription for TCC camera permission.
    - On Linux, the binary validates config and reports that the runtime is
      unsupported; pure-Rust modules are tested with `cargo test`.
"
    , version = env!("CARGO_PKG_VERSION"));
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match app::parse_args(args) {
        Ok(CliCommand::Help) => {
            print_help();
            0
        }
        Ok(CliCommand::Version) => {
            println!("rig-host {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Ok(CliCommand::PrintConfig { config_path }) => {
            match app::load_config(config_path.as_deref()) {
                Ok(config) => match config.to_json_pretty() {
                    Ok(json) => {
                        println!("{json}");
                        0
                    }
                    Err(err) => {
                        eprintln!("rig-host: failed to serialize config: {err}");
                        1
                    }
                },
                Err(err) => {
                    eprintln!("rig-host: {err}");
                    1
                }
            }
        }
        Ok(CliCommand::Run {
            config_path,
            max_frames,
        }) => match app::load_config(config_path.as_deref()) {
            Ok(mut config) => {
                if let Some(n) = max_frames {
                    config.app.max_frames = Some(n);
                }
                match app::run(config) {
                    Ok(()) => 0,
                    Err(err) => {
                        eprintln!("rig-host: {err}");
                        1
                    }
                }
            }
            Err(err) => {
                eprintln!("rig-host: {err}");
                1
            }
        },
        Err(err) => {
            eprintln!("rig-host: {err}\nTry --help for usage.");
            2
        }
    };
    std::process::exit(code);
}
