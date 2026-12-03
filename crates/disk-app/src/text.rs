//! User-facing strings (spec UX-003).
//!
//! Every string the UI shows comes from here, either from [`Msg`] for a fixed
//! label or from one of the formatting helpers for a line with values. English
//! is the only language so far; translation means adding a second `fn` next to
//! [`en`], not touching the GUI.

use disk_core::ports::EntryKind;
use disk_core::snapshot::NodeKind;

use crate::map::{ColourScheme, Metric};
use crate::theme::Theme;

/// Product name: the window title and the macOS application menu.
pub const APP_NAME: &str = "Disk Analyzer";

/// A fixed user-facing message.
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
    /// The partial rescan after a cleanup failed; the old snapshot is kept.
    RefreshFailed,
    /// The partial rescan after a cleanup was cancelled; the old snapshot is
    /// kept.
    RefreshCancelled,
    /// Some selected paths no longer exist after a snapshot replacement.
    SelectionDropped,
    /// The observed free-space change may include unrelated activity
    /// (METR-020).
    FreeSpaceMayIncludeUnrelatedActivity,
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
    /// User-defined managed regions with an empty or relative prefix were
    /// ignored (CLEAN-043).
    ManagedRegionsDropped,
    /// macOS privacy protection denied access to some locations (MAC-002).
    FullDiskAccessNeeded,
    /// The platform has no file manager integration.
    RevealUnavailable,
    /// The file manager could not be asked to show the item.
    RevealFailed,

    /// Toolbar: choose the directory to scan.
    ChooseDirectory,
    /// Menu: choose the directory to scan.
    OpenDirectory,
    /// Menu bar: the file menu.
    MenuFile,
    /// Menu bar: the view menu.
    MenuView,
    /// Toolbar: start the scan.
    Scan,
    /// Toolbar: cancel the running scan.
    Cancel,
    /// Toolbar: go back in the navigation history.
    BackHint,
    /// Toolbar: go forward in the navigation history.
    ForwardHint,
    /// Toolbar: reveal the selection in the file manager.
    RevealHint,
    /// Toolbar: the search field.
    Search,
    /// Placeholder of the search field.
    SearchHint,
    /// Toolbar: the minimum-size filter.
    MinSize,
    /// Toolbar: toggle the details panel.
    Details,
    /// Toolbar: the theme picker.
    Theme,
    /// Theme: follow the system.
    ThemeSystem,
    /// Theme: always light.
    ThemeLight,
    /// Theme: always dark.
    ThemeDark,
    /// No scan has produced a snapshot yet.
    NoSnapshot,
    /// The scan is not running.
    Idle,
    /// A scan was started but has not reported progress yet.
    Starting,
    /// The scan could not read every entry.
    Incomplete,

    /// Tree pane title.
    TreeView,
    /// Tree pane: expand every directory.
    ExpandAll,
    /// Tooltip of the expand-all button.
    ExpandAllHint,
    /// Hint in an empty tree or treemap.
    NoSnapshotHint,
    /// Details panel without a selection.
    NoSelectionDetails,
    /// Details panel: the entry changed after the scan.
    StaleDetails,

    /// Details row: kind of the entry.
    Kind,
    /// Details row: the directory is a package (MAC-004).
    Package,
    /// Details row: apparent size.
    Apparent,
    /// Details row: allocated size.
    Allocated,
    /// Details row: permission bits.
    Mode,
    /// Details row: owner.
    Owner,
    /// Details row: hard links.
    Links,
    /// Details row: modification time.
    Modified,
    /// Details row: creation time.
    Created,
    /// Details row: status-change time.
    Changed,
    /// Details row: file identity.
    Identity,
    /// Details row: symlink target.
    Target,
    /// A field the platform does not provide.
    Unknown,
    /// Affirmative value.
    Yes,

    /// Tree column: name.
    ColumnName,
    /// Tree column: entry type.
    ColumnType,
    /// Tree column: percentage of the parent.
    ColumnPercentage,
    /// Tree column: files in the subtree.
    ColumnFiles,
    /// Tree column: directories in the subtree.
    ColumnDirectories,
    /// Tree column: modification time.
    ColumnModified,

    /// Kind of a regular file.
    KindFile,
    /// Kind of a directory.
    KindDirectory,
    /// Kind of a symbolic link.
    KindSymlink,
    /// Kind of a special file.
    KindSpecial,

    /// Metric: the number of files.
    FileCount,
    /// Metric or colour scheme: age.
    Age,
    /// Colour scheme: depth in the layout.
    Depth,

    /// Treemap tooltip for the merged "other" cells.
    SmallerItems,
    /// Timestamp before the Unix epoch.
    BeforeEpoch,
}

/// Returns the English text of `msg`.
#[must_use]
pub const fn en(msg: Msg) -> &'static str {
    match msg {
        Msg::NoRootChosen => "Choose a directory to scan.",
        Msg::ScanFailed => "Scan failed.",
        Msg::ScanCancelled => "Scan cancelled.",
        Msg::ScanComplete => "Scan complete.",
        Msg::RefreshFailed => "Refresh after cleanup failed; showing the previous data.",
        Msg::RefreshCancelled => "Refresh after cleanup cancelled; showing the previous data.",
        Msg::SelectionDropped => "Some selected items no longer exist.",
        Msg::FreeSpaceMayIncludeUnrelatedActivity => {
            "The observed free-space change may include unrelated activity."
        }
        Msg::ExpandAllConfirm => "Expanding this folder adds many rows; confirm to continue.",
        Msg::SettingsSaved => "Settings saved.",
        Msg::SettingsSaveFailed => "Could not save the settings.",
        Msg::SettingsLoadFailed => "Could not load the settings; using defaults.",
        Msg::SettingsUnknownKeys => "The settings file has keys this version does not know.",
        Msg::ManagedRegionsDropped => "Some managed regions in the settings were ignored.",
        Msg::FullDiskAccessNeeded => {
            "Some folders were skipped because macOS privacy protection denied access. \
             Grant Full Disk Access in System Settings > Privacy & Security > Full Disk Access, \
             then scan again."
        }
        Msg::RevealUnavailable => "Showing items in the file manager is not available here.",
        Msg::RevealFailed => "Could not show the item in the file manager.",

        Msg::ChooseDirectory => "Choose directory…",
        Msg::OpenDirectory => "Open Directory…",
        Msg::MenuView => "View",
        Msg::Scan => "Scan",
        Msg::Cancel => "Cancel",
        Msg::BackHint => "Back (Alt+Left)",
        Msg::ForwardHint => "Forward (Alt+Right)",
        Msg::RevealHint => "Show the selection in the system file manager",
        Msg::Search => "Search",
        Msg::SearchHint => "name substring",
        Msg::MinSize => "Min size",
        Msg::Details => "Details",
        Msg::Theme => "Theme",
        Msg::ThemeSystem => "System",
        Msg::ThemeLight => "Light",
        Msg::ThemeDark => "Dark",
        Msg::NoSnapshot => "No snapshot",
        Msg::Idle => "Idle",
        Msg::Starting => "Starting…",
        Msg::Incomplete => "incomplete",

        Msg::TreeView => "Tree View",
        Msg::ExpandAll => "Expand all",
        Msg::ExpandAllHint => "Expands every directory below the view root",
        Msg::NoSnapshotHint => "Choose a directory and scan it.",
        Msg::NoSelectionDetails => "Select an object to see its details.",
        Msg::StaleDetails => "Changed since the scan; read the values again.",

        Msg::Kind => "Kind",
        Msg::Package => "Package",
        Msg::Apparent => "Apparent",
        Msg::Allocated => "Allocated",
        Msg::Mode => "Mode",
        Msg::Owner => "Owner",
        Msg::Links => "Links",
        Msg::Modified | Msg::ColumnModified => "Modified",
        Msg::Created => "Created",
        Msg::Changed => "Changed",
        Msg::Identity => "Identity",
        Msg::Target => "Target",
        Msg::Unknown => "unknown",
        Msg::Yes => "yes",

        Msg::ColumnName => "Name",
        Msg::ColumnType => "Type",
        Msg::ColumnPercentage => "%",
        Msg::ColumnFiles => "Files",
        Msg::ColumnDirectories => "Dirs",

        Msg::MenuFile | Msg::KindFile => "File",
        Msg::KindDirectory => "Dir",
        Msg::KindSymlink => "Link",
        Msg::KindSpecial => "Special",

        Msg::FileCount => "File count",
        Msg::Age => "Age",
        Msg::Depth => "Depth",

        Msg::SmallerItems => "Smaller items",
        Msg::BeforeEpoch => "before 1970",
    }
}

/// The label of the reveal action, named after the platform's file manager.
#[must_use]
pub const fn reveal() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else {
        "Show in folder"
    }
}

/// The label of `kind` in the tree.
#[must_use]
pub const fn node_kind(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::File => en(Msg::KindFile),
        NodeKind::Dir => en(Msg::KindDirectory),
        NodeKind::Symlink => en(Msg::KindSymlink),
        NodeKind::Special => en(Msg::KindSpecial),
    }
}

/// The label of `kind` in the details panel.
#[must_use]
pub const fn entry_kind(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => en(Msg::KindFile),
        EntryKind::Dir => en(Msg::KindDirectory),
        EntryKind::Symlink => en(Msg::KindSymlink),
        EntryKind::Special => en(Msg::KindSpecial),
    }
}

/// The label of `metric`.
#[must_use]
pub const fn metric(metric: Metric) -> &'static str {
    match metric {
        Metric::Allocated => en(Msg::Allocated),
        Metric::Apparent => en(Msg::Apparent),
        Metric::Files => en(Msg::FileCount),
    }
}

/// The label of `colour`.
#[must_use]
pub const fn colour(colour: ColourScheme) -> &'static str {
    match colour {
        ColourScheme::Type => en(Msg::ColumnType),
        ColourScheme::Age => en(Msg::Age),
        ColourScheme::Depth => en(Msg::Depth),
    }
}

/// The label of `theme`.
#[must_use]
pub const fn theme(theme: Theme) -> &'static str {
    match theme {
        Theme::System => en(Msg::ThemeSystem),
        Theme::Light => en(Msg::ThemeLight),
        Theme::Dark => en(Msg::ThemeDark),
    }
}

/// `Scan failed: <message>`.
#[must_use]
pub fn scan_failed(message: &str) -> String {
    format!("{} {message}", en(Msg::ScanFailed))
}

/// `<files> files, <directories> directories, <errors> errors` with singular forms.
#[must_use]
pub fn counts(files: u64, directories: u64, errors: u64) -> String {
    format!(
        "{} {}, {} {}, {} {}",
        files,
        plural(files, "file", "files"),
        directories,
        plural(directories, "directory", "directories"),
        errors,
        plural(errors, "error", "errors")
    )
}

/// `<apparent> apparent, <allocated> allocated`.
#[must_use]
pub fn sizes(apparent: &str, allocated: &str) -> String {
    format!("{apparent} apparent, {allocated} allocated")
}

/// `<filesystem> at <mount point>`.
#[must_use]
pub fn mount(fs_type: &str, mount_point: &str) -> String {
    format!("{fs_type} at {mount_point}")
}

/// `<used> of <total> used, free|available <rest>`.
#[must_use]
pub fn space(used: &str, total: &str, rest: &str, distinguishes_available: bool) -> String {
    let label = if distinguishes_available {
        "available"
    } else {
        "free"
    };
    format!("{used} of {total} used, {label} {rest}")
}

/// `filesystem statistics: <error>`.
#[must_use]
pub fn fs_error(error: &str) -> String {
    format!("filesystem statistics: {error}")
}

/// `<message> <detail>`, used for notices with an error string.
#[must_use]
pub fn with_detail(message: &str, detail: &str) -> String {
    format!("{message} {detail}")
}

/// `Expand all` rows count: `<count> rows`.
#[must_use]
pub fn rows(count: usize) -> String {
    format!("{count} {}", plural(count as u64, "row", "rows"))
}

/// `<detail> in total`, for a merged treemap cell.
#[must_use]
pub fn in_total(detail: &str) -> String {
    format!("{detail} in total")
}

/// `<count> files`, for a treemap cell weighted by file count.
#[must_use]
pub fn file_weight(count: u64) -> String {
    format!("{count} {}", plural(count, "file", "files"))
}

/// `<count> locations were skipped` for the Full Disk Access banner.
#[must_use]
pub fn skipped(count: usize) -> String {
    format!(
        "{count} {} {} skipped.",
        plural(count as u64, "location", "locations"),
        if count == 1 { "was" } else { "were" }
    )
}

const fn plural(count: u64, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: UX-003
    #[test]
    fn counts_use_singular_forms() {
        assert_eq!(counts(0, 0, 0), "0 files, 0 directories, 0 errors");
        assert_eq!(counts(1, 1, 1), "1 file, 1 directory, 1 error");
        assert_eq!(counts(2, 3, 4), "2 files, 3 directories, 4 errors");
        assert_eq!(rows(1), "1 row");
        assert_eq!(rows(2), "2 rows");
        assert_eq!(file_weight(1), "1 file");
    }

    // covers: UX-003, MAC-002
    #[test]
    fn skipped_locations_agree_with_the_count() {
        assert_eq!(skipped(1), "1 location was skipped.");
        assert_eq!(skipped(3), "3 locations were skipped.");
    }

    // covers: UX-003
    #[test]
    fn composed_lines_keep_their_wording() {
        assert_eq!(
            sizes("1.0 GiB", "900 MiB"),
            "1.0 GiB apparent, 900 MiB allocated"
        );
        assert_eq!(mount("apfs", "/"), "apfs at /");
        assert_eq!(
            space("10 GiB", "20 GiB", "10 GiB", true),
            "10 GiB of 20 GiB used, available 10 GiB"
        );
        assert_eq!(
            space("10 GiB", "20 GiB", "10 GiB", false),
            "10 GiB of 20 GiB used, free 10 GiB"
        );
        assert_eq!(in_total("4 KiB"), "4 KiB in total");
        assert_eq!(
            with_detail("Settings saved.", "EACCES"),
            "Settings saved. EACCES"
        );
    }
}
