//! Developer command-line front end (architecture §2).
//!
//! Exit codes of `scan`: 0 the scan finished (check `complete` for partial
//! results, spec SCAN-033); 1 the scan failed; 2 usage error or unsupported
//! platform; 130 cancelled.

#![expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with `unreachable_pub`: items are shared inside the binary only"
)]

mod cli;
mod errors;
mod platform;
mod report;
mod scan_cmd;
mod tree;

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    let result = match cli.command {
        cli::Command::Scan(args) => scan_cmd::run(&args),
    };
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("disk-cli: {error:#}");
            if platform::is_unsupported(&error) {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
