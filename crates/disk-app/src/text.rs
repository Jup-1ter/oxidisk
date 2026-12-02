//! User-facing strings (spec UX-003).

/// A user-facing message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Msg {
    /// No directory was chosen before a scan was requested.
    NoRootChosen,
    /// The scan failed.
    ScanFailed,
    /// The scan was cancelled.
    ScanCancelled,
    /// The scan completed.
    ScanComplete,
    /// Some selected paths no longer exist after a snapshot replacement.
    SelectionDropped,
    /// Expanding every directory below one node would add many rows (TREE-002).
    ExpandAllConfirm,
}

/// Returns the English text of `msg`.
#[must_use]
pub const fn en(msg: Msg) -> &'static str {
    match msg {
        Msg::NoRootChosen => "Choose a directory to scan.",
        Msg::ScanFailed => "Scan failed.",
        Msg::ScanCancelled => "Scan cancelled.",
        Msg::ScanComplete => "Scan complete.",
        Msg::SelectionDropped => "Some selected items no longer exist.",
        Msg::ExpandAllConfirm => "Expanding this folder adds many rows; confirm to continue.",
    }
}
