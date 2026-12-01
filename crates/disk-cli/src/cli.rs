//! Command-line grammar.

use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use disk_scan::MountPolicy;

/// Disk Analyzer command-line front end.
#[derive(Debug, Parser)]
#[command(name = "disk-cli", version, about)]
pub(crate) struct Cli {
    /// What to do.
    #[command(subcommand)]
    pub(crate) command: Command,
}

/// Subcommands.
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Scan a directory tree and print totals.
    ///
    /// Symbolic links are not followed. A file with several hard links is
    /// counted once. Unreadable entries are counted as errors and make the
    /// result incomplete (totals are then lower bounds); the exit code is
    /// still 0. Ctrl-C cancels the scan (exit code 130, no output); a second
    /// Ctrl-C exits immediately.
    Scan(ScanArgs),
}

/// Mount boundary policy (spec SCAN-014, ADR-0003).
#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub(crate) enum MountsArg {
    /// Do not enter other mounts (like `du -x`).
    #[default]
    StayOnMount,
    /// Enter other mounts of the same filesystem (bind mounts, subvolumes).
    StayOnFilesystem,
    /// Enter every mount; pseudo filesystems still need `--include-pseudo`.
    CrossAll,
}

impl From<MountsArg> for MountPolicy {
    fn from(value: MountsArg) -> Self {
        match value {
            MountsArg::StayOnMount => Self::StayOnMount,
            MountsArg::StayOnFilesystem => Self::StayOnFilesystem,
            MountsArg::CrossAll => Self::CrossAll,
        }
    }
}

/// Arguments of `scan`.
#[derive(Debug, Parser)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "these are independent command-line switches, not a state"
)]
pub(crate) struct ScanArgs {
    /// Directory (or file) to scan.
    pub(crate) path: PathBuf,
    /// Print the result as JSON on stdout.
    #[arg(long)]
    pub(crate) json: bool,
    /// Print the tree with sizes and age buckets instead of the totals.
    #[arg(long, conflicts_with = "json")]
    pub(crate) tree: bool,
    /// List entries that failed to read, with paths, instead of the totals.
    #[arg(long, conflicts_with_all = ["json", "tree"])]
    pub(crate) errors: bool,
    /// Deepest tree level to print; the root is level 0 (default: all).
    #[arg(long, value_name = "N", requires = "tree")]
    pub(crate) depth: Option<usize>,
    /// Show at most K children per directory, largest allocated first.
    #[arg(long, value_name = "K", requires = "tree")]
    pub(crate) top: Option<usize>,
    /// Number of worker threads (default: available parallelism, at most 16).
    #[arg(short = 't', long, value_name = "N")]
    pub(crate) threads: Option<NonZeroUsize>,
    /// How to treat mount boundaries.
    #[arg(long, value_enum, default_value_t)]
    pub(crate) mounts: MountsArg,
    /// Enter pseudo filesystems (proc, sysfs, ...) that `--mounts` allows.
    #[arg(long)]
    pub(crate) include_pseudo: bool,
    /// Skip entries whose name matches the glob (`*` and `?`); repeatable.
    #[arg(long, value_name = "GLOB")]
    pub(crate) exclude: Vec<OsString>,
    /// Skip entries whose path relative to the scan root matches the glob;
    /// repeatable.
    #[arg(long, value_name = "GLOB")]
    pub(crate) exclude_path: Vec<OsString>,
}
