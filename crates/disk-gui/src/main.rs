//! Binary: the composition root picks the platform and starts the window.
//!
//! Logging goes to stderr with `RUST_LOG` (ADR-0015); never log file contents
//! (CFG-002).

use std::process::ExitCode;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let Some(platform) = disk_gui::platform() else {
        eprintln!("disk-analyzer: scanning is not supported on this platform yet");
        return ExitCode::from(2);
    };
    match disk_gui::run(platform) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("disk-analyzer: {error}");
            ExitCode::FAILURE
        }
    }
}
