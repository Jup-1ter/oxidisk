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
            let written = if args.tree {
                write_tree(&result, args)
            } else if args.errors {
                write_errors(&result)
            } else {
                let report = Report::from_result(&result);
                write_report(&report, args.json)
            };
            match written {
                Ok(()) => Ok(ExitCode::SUCCESS),
                // The reader went away (`disk-cli scan | head`): this is not
                // an error, and reporting it on stderr would be noise
                // (REL-001).
                Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
                    Ok(ExitCode::SUCCESS)
                }
                Err(error) => Err(error).context("cannot write the result"),
            }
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

/// Writes the tree to stdout.
fn write_tree(result: &disk_core::snapshot::Snapshot, args: &ScanArgs) -> std::io::Result<()> {
    let options = crate::tree::TreeOptions {
        depth: args.depth,
        top: args.top,
    };
    let text = crate::tree::render(result, options);
    std::io::stdout().lock().write_all(text.as_bytes())
}

/// Writes the error listing to stdout.
fn write_errors(result: &disk_core::snapshot::Snapshot) -> std::io::Result<()> {
    let text = crate::errors::render(result);
    std::io::stdout().lock().write_all(text.as_bytes())
}

/// Writes the report to stdout. Only I/O errors can occur here: the JSON value
/// is serialized before stdout is touched, so a closed pipe surfaces as
/// [`std::io::ErrorKind::BrokenPipe`] rather than as a serializer error.
fn write_report(report: &Report, json: bool) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    if json {
        let bytes = serde_json::to_vec_pretty(&report.to_json()).map_err(std::io::Error::other)?;
        out.write_all(&bytes)?;
        out.write_all(b"\n")?;
    } else {
        out.write_all(report.render_human().as_bytes())?;
    }
    out.flush()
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
