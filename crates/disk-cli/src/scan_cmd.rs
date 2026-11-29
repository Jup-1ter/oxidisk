//! The `scan` subcommand.

use std::io::{IsTerminal as _, Write as _};
use std::process::ExitCode;

use anyhow::{Context as _, bail};
use disk_scan::{CancelToken, Exclusions, ScanConfig, ScanEvent, ScanOutcome};

use crate::cli::ScanArgs;
use crate::platform;
use crate::report::{Report, format_bytes};

/// Exit code of a cancelled scan: 128 + SIGINT (shell convention).
const EXIT_CANCELLED: u8 = 130;

pub(crate) fn run(args: &ScanArgs) -> anyhow::Result<ExitCode> {
    let mut config = ScanConfig::new(&args.path);
    config.mount_policy = args.mounts.into();
    config.include_pseudo = args.include_pseudo;
    if let Some(threads) = args.threads {
        config.workers = threads;
    }
    let mut exclusions = Exclusions::new();
    for pattern in &args.exclude {
        exclusions.add_name_pattern(pattern);
    }
    for pattern in &args.exclude_path {
        exclusions.add_path_pattern(pattern);
    }
    config.exclusions = exclusions;

    let cancel = install_cancel_handler()?;
    let show_progress = std::io::stderr().is_terminal();
    let on_event = move |event: ScanEvent| {
        if show_progress {
            draw_progress(&event);
        }
    };

    match platform::scan(&config, &cancel, &on_event)? {
        ScanOutcome::Completed(result) => {
            let report = Report::from_result(&result);
            let mut out = std::io::stdout().lock();
            if args.json {
                serde_json::to_writer_pretty(&mut out, &report.to_json())
                    .context("cannot write the result")?;
                writeln!(out).context("cannot write the result")?;
            } else {
                write!(out, "{}", report.render_human()).context("cannot write the result")?;
            }
            Ok(ExitCode::SUCCESS)
        }
        ScanOutcome::Cancelled => {
            eprintln!("disk-cli: scan cancelled");
            Ok(ExitCode::from(EXIT_CANCELLED))
        }
        ScanOutcome::Failed(error) => bail!(
            "cannot scan {}: {:?} (os error {})",
            args.path.display(),
            error.kind,
            error
                .os_code
                .map_or_else(|| "unknown".to_owned(), |c| c.to_string())
        ),
    }
}

/// Ctrl-C (and SIGTERM/SIGHUP) cancels the scan cooperatively (REL-004,
/// PERF-005). A second signal exits at once, for a scan stuck in a blocking
/// system call (for example a hung network mount).
fn install_cancel_handler() -> anyhow::Result<CancelToken> {
    let token = CancelToken::new();
    let handler_token = token.clone();
    ctrlc::set_handler(move || {
        if handler_token.is_cancelled() {
            #[expect(
                clippy::exit,
                reason = "second interrupt: the scan cannot be stopped cooperatively"
            )]
            std::process::exit(i32::from(EXIT_CANCELLED));
        }
        handler_token.cancel();
    })
    .context("cannot install the signal handler")?;
    Ok(token)
}

/// One-line progress on a terminal; erased when the scan completes.
fn draw_progress(event: &ScanEvent) {
    let mut err = std::io::stderr().lock();
    // Progress is cosmetic: a failed write to stderr is ignored.
    let _ = match event {
        ScanEvent::Progress(p) => write!(
            err,
            "\r\x1b[Kscanning: {} files, {} dirs, {}, {} errors",
            p.files,
            p.dirs,
            format_bytes(p.apparent_bytes),
            p.errors
        ),
        ScanEvent::Completed(_) => write!(err, "\r\x1b[K"),
        ScanEvent::Started | ScanEvent::Warning(_) => Ok(()),
    };
    let _ = err.flush();
}
