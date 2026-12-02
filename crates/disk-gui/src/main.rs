//! Binary: the composition root picks the platform and starts the window.
//!
//! Logging goes to stderr with `RUST_LOG` (ADR-0015); never log file contents
//! (CFG-002). `--bench` runs the synthetic frame-interval benchmark (T4.7).

use std::process::ExitCode;

use disk_gui::bench::BenchOptions;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let bench = match BenchOptions::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("disk-analyzer: {message}");
            eprintln!("usage: disk-analyzer [--bench [--frames N] [--nodes N] [--out FILE]]");
            return ExitCode::from(2);
        }
    };
    let platform = if let Some(options) = &bench {
        disk_gui::bench::platform(options.nodes)
    } else {
        let Some(platform) = disk_gui::platform() else {
            eprintln!("disk-analyzer: scanning is not supported on this platform yet");
            return ExitCode::from(2);
        };
        platform
    };
    match disk_gui::run(platform, bench) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("disk-analyzer: {error}");
            ExitCode::FAILURE
        }
    }
}
