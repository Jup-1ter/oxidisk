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
    /// The settings were written.
    SettingsSaved,
    /// The settings could not be written.
    SettingsSaveFailed,
    /// The settings file could not be read or parsed.
    SettingsLoadFailed,
    /// The settings file contains keys of a newer version.
    SettingsUnknownKeys,
    /// macOS privacy protection denied access to some locations (MAC-002).
    FullDiskAccessNeeded,
    /// The platform has no file manager integration.
    RevealUnavailable,
    /// The file manager could not be asked to show the item.
    RevealFailed,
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
        Msg::SettingsSaved => "Settings saved.",
        Msg::SettingsSaveFailed => "Could not save the settings.",
        Msg::SettingsLoadFailed => "Could not load the settings; using defaults.",
        Msg::SettingsUnknownKeys => "The settings file has keys this version does not know.",
        Msg::FullDiskAccessNeeded => {
            "Some folders were skipped because macOS privacy protection denied access. \
             Grant Full Disk Access in System Settings > Privacy & Security > Full Disk Access, \
             then scan again."
        }
        Msg::RevealUnavailable => "Showing items in the file manager is not available here.",
        Msg::RevealFailed => "Could not show the item in the file manager.",
    }
}
