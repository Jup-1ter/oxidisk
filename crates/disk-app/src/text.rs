//! User-facing strings (spec UX-003).
//!
//! Every string the UI shows comes from here, either from [`Msg`] for a fixed
//! label or from one of the formatting helpers for a line with values. English
//! is the only language so far; translation means adding a second `fn` next to
//! [`en`], not touching the GUI.

use std::ffi::OsString;
use std::fmt::Write as _;

use disk_core::age::BUCKET_LABELS;
use disk_core::ports::EntryKind;
use disk_core::snapshot::NodeKind;
use disk_core::stats::Explanation;
use disk_scan::MountPolicy;

use crate::Method;
use crate::map::{ColourScheme, Metric};
use crate::theme::Theme;
use crate::{HiddenFilter, Risk, SearchTarget};

/// Product name: the window title and the macOS application menu.
pub const APP_NAME: &str = "oxidisk";

/// A fixed user-facing message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Msg {
    /// Main menu and treemap pane: toggle of the colour legend.
    MapLegend,
    /// Command bar: choose the directory to scan.
    OpenFolder,
    /// Tooltip of the open button.
    OpenFolderHint,
    /// Command bar: the scan options popover.
    ScanOptions,
    /// Tooltip of the scan options button.
    ScanOptionsHint,
    /// Scan options popover heading.
    ScanOptionsHeading,
    /// Scan options popover: when the options apply.
    ScanOptionsNote,
    /// Scan options: worker thread count.
    Workers,
    /// Scan options: use the default worker count.
    WorkersAuto,
    /// Scan options: enter pseudo filesystems.
    IncludePseudo,
    /// Scan options: name patterns to leave out.
    ExcludeNames,
    /// Scan options: hint of the name patterns box.
    ExcludeNamesHint,
    /// Scan options: path patterns to leave out.
    ExcludePaths,
    /// Scan options: hint of the path patterns box.
    ExcludePathsHint,
    /// Scan options: restore the defaults.
    ResetOptions,
    /// Command bar: the main menu button.
    MenuLabel,
    /// Main menu: panel visibility group.
    MenuPanels,
    /// Main menu: analysis windows group.
    MenuTools,
    /// Main menu and window title of the scan report.
    ScanReportMenu,
    /// Tooltip of the scan report entry.
    ScanReportHint,
    /// Context bar: zoom out one level.
    GoUp,
    /// Tooltip of the up button.
    GoUpHint,
    /// Context bar: the filters popover button.
    FiltersButton,
    /// Tooltip of the filters button.
    FiltersHint,
    /// Filters popover: size range row.
    FilterSize,
    /// Filters popover: age range row (days before the scan).
    FilterModified,
    /// Filters popover: type row.
    FilterType,
    /// Filters popover: hidden-entry row.
    FilterVisibility,
    /// Context bar: opens the search field in a narrow window.
    SearchButton,
    /// Treemap header: the area metric.
    MapSizeBy,
    /// Treemap header: the colour scheme.
    MapColourBy,
    /// Treemap legend: age unknown.
    MapUnknownAge,
    /// Treemap legend: directories.
    MapDirectory,
    /// Treemap legend: marked for cleanup.
    MapMarked,
    /// Treemap legend: partly unreadable.
    MapIncomplete,
    /// Treemap legend: the depth scheme.
    MapDepthLegend,
    /// Selection bar: nothing is selected.
    SelectionNone,
    /// Selection bar: share of the parent.
    SelectionOfParent,
    /// Selection bar: show the directory in the views.
    ZoomInto,
    /// Tooltip of the open-directory button.
    ZoomIntoHint,
    /// Show the entry in the tree.
    ShowInTree,
    /// Tab title of the tree pane.
    TabTree,
    /// Tab title of the details pane.
    TabDetails,
    /// Welcome screen: heading.
    WelcomeTitle,
    /// Welcome screen: sub heading.
    WelcomeHint,
    /// Welcome screen: the list of places.
    WelcomePlaces,
    /// Welcome screen: choose another directory.
    WelcomeOther,
    /// Welcome screen: no place is known.
    WelcomeNoPlaces,
    /// Welcome screen: open a saved snapshot.
    WelcomeLoad,
    /// Welcome screen: label of a network filesystem.
    NetworkFilesystem,
    /// Welcome screen: label of the home directory.
    HomeLabel,
    /// Progress view: heading while scanning.
    ScanningHeading,
    /// Progress view: the treemap appears when the scan ends.
    ScanningHint,
    /// Scan report: file names.
    ReportFiles,
    /// Scan report: unique inodes.
    ReportInodes,
    /// Scan report: directories.
    ReportDirs,
    /// Scan report: apparent size.
    ReportApparent,
    /// Scan report: allocated size.
    ReportAllocated,
    /// Scan report: the allocated size is a lower bound.
    ReportLowerBound,
    /// Scan report: duration.
    ReportDuration,
    /// Scan report: completeness row.
    ReportCompleteness,
    /// Scan report: nothing was left unread.
    ReportCompleteYes,
    /// Scan report: something was left unread.
    ReportCompleteNo,
    /// Scan report: hard link section.
    ReportHardLinks,
    /// Scan report: names counted once.
    ReportExtraNames,
    /// Scan report: apparent bytes not counted twice.
    ReportSavedApparent,
    /// Scan report: allocated bytes not counted twice.
    ReportSavedAllocated,
    /// Scan report: names with links outside the scan.
    ReportExternalLinks,
    /// Scan report: skipped entries section.
    ReportSkippedHeading,
    /// Scan report: other filesystems.
    ReportMountBoundary,
    /// Scan report: pseudo filesystems.
    ReportPseudo,
    /// Scan report: automounts.
    ReportAutomount,
    /// Scan report: excluded by pattern.
    ReportExcluded,
    /// Scan report: errors section.
    ReportErrorsHeading,
    /// Scan report: warnings section.
    ReportWarningsHeading,
    /// Scan report: nothing to report.
    ReportNothing,
    /// Scan report: no scan yet.
    ReportNoSnapshot,
    /// Scan report: reveal the node in the views.
    ReportShow,
    /// Scan error kind.
    ErrorPermissionDenied,
    /// Scan error kind.
    ErrorNotFound,
    /// Scan error kind.
    ErrorIo,
    /// Scan error kind.
    ErrorBrokenSymlink,
    /// Scan error kind.
    ErrorChanged,
    /// Scan error kind.
    ErrorMetadata,
    /// Scan error kind.
    ErrorFilesystem,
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
    /// Marks were checked against a new snapshot and some were dropped
    /// (CLEAN-012); the detail says how many.
    MarksReconciled,
    /// Marks were dropped because another snapshot was loaded (CLEAN-012).
    MarksCleared,
    /// The Review was built from an older snapshot or has been run already
    /// (CLEAN-012).
    ReviewStale,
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
    /// A snapshot was written to a `.oxscn` file (SAVE-001).
    SnapshotSaved,
    /// A `.oxscn` snapshot was loaded and installed (SAVE-001).
    SnapshotLoaded,
    /// A snapshot could not be written.
    SnapshotSaveFailed,
    /// A snapshot file could not be read or is invalid.
    SnapshotLoadFailed,
    /// The snapshot was exported as JSON or CSV (SAVE-002).
    SnapshotExported,
    /// The snapshot could not be exported (SAVE-002).
    SnapshotExportFailed,
    /// Another snapshot save, load, export or compare is still running.
    SnapshotBusy,
    /// A snapshot cannot be loaded while a scan, refresh or cleanup runs.
    CannotLoadSnapshot,
    /// A comparison with a saved baseline was computed (DIFF-001).
    ComparisonReady,
    /// A comparison could not be computed.
    ComparisonFailed,
    /// A comparison cannot start while a scan, refresh or cleanup runs.
    CannotCompareSnapshot,
    /// The user catalog could not be read or parsed; the built-in rules are
    /// used.
    CatalogLoadFailed,
    /// Catalog panel heading (CAT-001).
    Catalog,
    /// Catalog panel before a scan: there is nothing to match.
    CatalogNoSnapshot,
    /// Catalog panel: the snapshot has no known-location matches.
    NoCatalogMatches,
    /// Catalog column: rule id and description.
    Rule,
    /// Catalog column: risk of reclaiming the match.
    Risk,
    /// Catalog column: action offered for the match.
    Action,
    /// Catalog action: a confirmed package-manager hand-off (PKG-002).
    HandOff,
    /// Risk: the content is regenerated on demand.
    RiskRegenerable,
    /// Risk: the content is a cache.
    RiskCache,
    /// Risk: the content is user data.
    RiskUserData,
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
    /// Toolbar: save the current snapshot to a `.oxscn` file (SAVE-001).
    SaveSnapshot,
    /// Tooltip of the save-snapshot button.
    SaveSnapshotHint,
    /// Toolbar: load a `.oxscn` snapshot file (SAVE-001).
    LoadSnapshot,
    /// Tooltip of the load-snapshot button.
    LoadSnapshotHint,
    /// Toolbar: compare the current snapshot with a `.oxscn` baseline
    /// (DIFF-001).
    CompareSnapshot,
    /// Tooltip of the compare-snapshot button.
    CompareSnapshotHint,
    /// Toolbar: export the current snapshot as JSON (SAVE-002).
    ExportSnapshotJson,
    /// Tooltip of the export-JSON button.
    ExportSnapshotJsonHint,
    /// Toolbar: export the current snapshot as CSV (SAVE-002).
    ExportSnapshotCsv,
    /// Tooltip of the export-CSV button.
    ExportSnapshotCsvHint,
    /// File dialog: filter name for `.oxscn` files.
    SnapshotFileFilter,
    /// File dialog: suggested name of a new snapshot file.
    SnapshotFileName,
    /// File dialog: filter name for JSON files.
    JsonFileFilter,
    /// File dialog: suggested name of a new JSON export.
    JsonFileName,
    /// File dialog: filter name for CSV files.
    CsvFileFilter,
    /// File dialog: suggested name of a new CSV export.
    CsvFileName,
    /// Toolbar: go back in the navigation history.
    BackHint,
    /// Toolbar: go forward in the navigation history.
    ForwardHint,
    /// Toolbar: reveal the selection in the file manager.
    RevealHint,
    /// Treemap context menu: show the item in the tree view (TREE-002).
    RevealInTree,
    /// Tooltip of the reveal-in-tree action.
    RevealInTreeHint,
    /// Toolbar: the search field.
    Search,
    /// Placeholder of the search field.
    SearchHint,
    /// Toolbar: pick the field the search text is matched against.
    SearchTarget,
    /// Toolbar: the maximum-size filter.
    MaxSize,
    /// Toolbar: the exact-extension filter; also the extension search target.
    Extension,
    /// Filter: include hidden and visible entries.
    Any,
    /// Filter: hidden entries only.
    Hidden,
    /// Filter: visible entries only.
    Visible,
    /// Modification-time filter: lower bound.
    After,
    /// Modification-time filter: upper bound.
    Before,
    /// Suffix of the day-relative modification-time fields.
    DaysAgo,
    /// Toolbar: the minimum-size filter.
    MinSize,
    /// Toolbar: toggle the details panel.
    Details,
    /// Toolbar and window title: largest files and directories (STAT-001).
    Largest,
    /// Largest window: heading of the largest files list.
    LargestFiles,
    /// Largest window: heading of the largest directories list.
    LargestDirectories,
    /// Largest window: the number of entries to show.
    TopN,
    /// Toolbar and window title: extension and category statistics
    /// (STAT-002).
    Statistics,
    /// Comparison window title (DIFF-001).
    Comparison,
    /// Comparison window: baseline file the old side was loaded from.
    Baseline,
    /// Comparison window: topmost entries only in the current snapshot.
    Added,
    /// Comparison window: topmost entries only in the baseline.
    Removed,
    /// Comparison window: directories present in both snapshots.
    Directories,
    /// Comparison window: whole-snapshot totals.
    Totals,
    /// Comparison section: there is nothing to list.
    NoChanges,
    /// Comparison column: value in the baseline.
    Old,
    /// Comparison column: value in the current snapshot.
    New,
    /// Comparison column: new minus old.
    Delta,
    /// Statistics window: heading of the extension table.
    Extensions,
    /// Statistics window: heading of the category table.
    Categories,
    /// Statistics window: number of files in a row.
    Count,
    /// Statistics window: size distribution heading (STAT-003).
    SizeDistribution,
    /// Statistics window: button that computes or refreshes the size
    /// distribution.
    Compute,
    /// Statistics window: refresh an existing size distribution.
    Refresh,
    /// Statistics window: log2 histogram bins.
    Log2Bins,
    /// Statistics window: fixed histogram bin width.
    FixedBins,
    /// Statistics window: width of a fixed histogram bin.
    BinWidth,
    /// Size distribution: minimum apparent size.
    Minimum,
    /// Size distribution: maximum apparent size.
    Maximum,
    /// Size distribution: arithmetic mean.
    Mean,
    /// Size distribution: median.
    Median,
    /// Size distribution: histogram heading.
    Histogram,
    /// Size distribution: histogram bin range.
    Size,
    /// Size distribution: relative bar in a histogram row.
    Share,
    /// Size distribution: not computed yet.
    NotComputed,
    /// Size distribution: computation failed.
    SizeDistributionFailed,
    /// Size distribution: computation is in progress.
    Computing,

    /// Age statistics: the caveat that mtime is not last-use time (STAT-004).
    AgeCaveat,
    /// Age statistics: entries whose mtime is unknown.
    UnknownAge,
    /// Age statistics: entries whose mtime is after the scan reference time.
    FutureMtime,
    /// Statistics window: unaccounted-space heading (FS-002).
    Unaccounted,
    /// Unaccounted space: allocated bytes of the scanned subtree.
    Scanned,
    /// Unaccounted space: filesystem used minus scanned, signed.
    Difference,
    /// Unaccounted space: the scan root is not a filesystem mount point.
    UnaccountedNotMountPoint,
    /// Unaccounted space: the scan was incomplete, so the scanned total is a
    /// lower bound (SCAN-031).
    UnaccountedLowerBound,
    /// Unaccounted space: the computation failed.
    UnaccountedFailed,
    /// Unaccounted space: heading of the explanation list.
    UnaccountedCauses,
    /// Unaccounted space explanation: filesystem snapshots (FS-002).
    UnaccountedSnapshots,
    /// Unaccounted space explanation: unreadable directories (FS-002).
    UnaccountedUnreadableDirectories,
    /// Unaccounted space explanation: other mounted filesystems (FS-002).
    UnaccountedOtherMounts,
    /// Unaccounted space explanation: deleted-but-open files (FS-002).
    UnaccountedDeletedButOpen,
    /// Toolbar: open the cleanup review.
    Review,
    /// Tooltip of the review button.
    ReviewHint,
    /// Toolbar: mark the selection for deletion.
    Mark,
    /// Tooltip of the mark action.
    MarkHint,
    /// Toolbar: unmark the selection.
    Unmark,
    /// Tooltip of the unmark action.
    UnmarkHint,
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
    /// A debounced search is waiting to run (FIND-001).
    Searching,
    /// A scan was started but has not reported progress yet.
    Starting,
    /// The scan could not read every entry.
    Incomplete,

    /// Review: no path is marked for deletion.
    NoMarks,
    /// Review cannot open while a scan or refresh is running.
    CannotReview,
    /// The platform has no cleanup support.
    CleanupUnavailable,
    /// A cleanup is already running; wait for its report.
    CleanupRunning,
    /// A path cannot be marked for deletion.
    CannotMark,
    /// A mark does not resolve in the current snapshot.
    MarkUnresolved,
    /// No marked item can use the chosen method.
    NoAllowedItems,
    /// The cleanup could not start.
    CleanupStartFailed,
    /// The cleanup finished.
    CleanupComplete,
    /// The cleanup was cancelled.
    CleanupCancelled,
    /// The cleanup failed.
    CleanupFailed,
    /// Review heading.
    ReviewHeading,
    /// Review: the chosen method.
    Method,
    /// Review: the path of one item.
    Path,
    /// Filesystem statistics: free bytes.
    Free,
    /// Filesystem statistics: bytes available to the current user.
    Available,
    /// Filesystem statistics: used bytes.
    Used,
    /// Review: the measured size of one item.
    Measured,
    /// Review: a per-method estimate column.
    Estimate,
    /// Report: the outcome of one item.
    Outcome,
    /// Review: the filesystem of one item.
    Filesystem,
    /// Review: the warnings of one item.
    Warnings,
    /// Review: an item without warnings.
    NoWarnings,
    /// Review: per-item unmark action.
    UnmarkItem,
    /// Review: move the marked items to the trash.
    MoveToTrash,
    /// Review: delete the marked items permanently.
    DeletePermanently,
    /// Review: the permanent-deletion confirmation title.
    ConfirmPermanent,
    /// Review: the list of paths the permanent deletion will remove.
    PermanentPathList,
    /// Review: the button that confirms the permanent deletion.
    ConfirmDeletePermanently,
    /// Review: cancel the whole operation.
    CancelReview,
    /// Review: close the report.
    CloseReport,
    /// Hand-off: the catalog has no rule with the requested id.
    HandoffUnknownRule,
    /// Hand-off: the catalog rule does not offer a hand-off.
    HandoffNotOffered,
    /// Hand-off: the matched path is not in the snapshot.
    HandoffPathUnresolved,
    /// Hand-off: another run is still active.
    HandoffRunning,
    /// Hand-off: the command finished successfully.
    HandoffComplete,
    /// Hand-off: the command could not start or exited non-zero.
    HandoffFailed,
    /// Hand-off: heading of the confirmation.
    HandoffConfirm,
    /// Hand-off: the button that runs the confirmed command.
    Run,
    /// Hand-off: dismiss the result.
    Close,
    /// Hand-off: the exit-status label.
    HandoffExit,
    /// Hand-off: the stdout heading.
    HandoffStdout,
    /// Hand-off: the stderr heading.
    HandoffStderr,
    /// Hand-off: the process wrote nothing to a stream.
    HandoffNoOutput,
    /// Report heading.
    ReportHeading,
    /// Report: one succeeded item.
    Succeeded,
    /// Report: one failed item.
    Failed,
    /// Report: one skipped item.
    Skipped,
    /// Report: the observed free-space section.
    ObservedSpace,
    /// Report: the after-space was not read.
    NoObservedSpace,
    /// Report: the after-space is still being read.
    ObservedSpacePending,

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
    /// Tree view: menu that reorders and hides columns (TREE-004).
    Columns,
    /// Tree view: move a column one place towards the first column.
    MoveColumnLeft,
    /// Tree view: move a column one place towards the last column.
    MoveColumnRight,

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
    /// Area metric and threshold selector: bytes older than a fixed bound
    /// (MAP-003).
    OlderThan,
    /// Colour scheme: depth in the layout.
    Depth,

    /// Treemap tooltip for the merged "other" cells.
    SmallerItems,
    /// Timestamp before the Unix epoch.
    BeforeEpoch,

    /// Shell: the chosen directory and the current view root (T10.1).
    Location,
    /// Filter bar: grouping caption for the view controls.
    View,
    /// Filter bar: grouping caption for the filters.
    Filters,
    /// Filter bar: reset every filter, keeping the search text (T12.4).
    ClearFilters,
    /// Filter bar: grouping caption for the panel toggles.
    Panels,
    /// App bar: the snapshot file menu.
    SnapshotMenu,
    /// Statistics row tooltip: the largest file of the row (STAT-002).
    LargestFile,
    /// App bar: no directory was chosen yet.
    NoDirectorySelected,
    /// Pre-scan banner: a directory is chosen but no scan has run (T10.1).
    ReadyToScan,
    /// Pre-scan banner: the next step is the Scan button.
    ReadyToScanHint,
    /// Pre-scan banner: start the scan.
    ScanNow,
    /// Treemap pane heading.
    Treemap,
    /// App bar: a platform file dialog is open and the shell waits for it (T10.2).
    DialogPending,
    /// App bar button and window title of the keyboard-shortcut help (T12.6).
    Help,
    /// Tooltip of the help button.
    HelpHint,
    /// Help window: heading over the shortcut table.
    Shortcuts,
    /// Help window: plain shortcuts yield to a focused text field.
    ShortcutsHint,
    /// Shortcut help: open the selected directory.
    ShortcutOpen,
    /// Shortcut help: go to the parent directory.
    ShortcutUp,
    /// Shortcut help: switch the focused pane.
    ShortcutSwitchPane,
    /// Shortcut help: give the tree view the focus.
    ShortcutTree,
    /// Shortcut help: give the treemap the focus.
    ShortcutMap,
    /// Shortcut help: start or cancel the scan.
    ShortcutScan,
    /// Shortcut help: mark or unmark the selection.
    ShortcutMark,
    /// Shortcut help: quit the application.
    ShortcutQuit,
    /// Shortcut help: show the shortcut list.
    ShortcutHelp,
    /// Filter bar: the mount-boundary policy group (T12.7).
    Mounts,
    /// Mount policy: do not enter other mounts (like `du -x`).
    MountStayOnMount,
    /// Mount policy: enter other mounts of the same filesystem.
    MountStayOnFilesystem,
    /// Mount policy: enter every mount.
    MountCrossAll,
    /// Editable root path: type a path and press Enter to scan (T12.10).
    RootPathHint,
    /// Pane header: dock control (T12.2).
    Dock,
    /// Dock control: attach the pane to the left side.
    DockLeft,
    /// Dock control: attach the pane to the right side.
    DockRight,
    /// Dock control: attach the pane to the bottom.
    DockBottom,
    /// Dock control: show the pane in its own floating window.
    DockFloating,
    /// Dock control: close the pane.
    DockClose,
}

/// Returns the English text of `msg`.
#[must_use]
#[expect(
    clippy::match_same_arms,
    reason = "the same wording in two places must stay independently editable"
)]
pub const fn en(msg: Msg) -> &'static str {
    match msg {
        Msg::MapLegend => "Colour legend",
        Msg::OpenFolder => "Open…",
        Msg::OpenFolderHint => "Choose a directory to scan (Ctrl+O)",
        Msg::ScanOptions => "Options",
        Msg::ScanOptionsHint => "Threads, pseudo filesystems and exclusions of the next scan",
        Msg::ScanOptionsHeading => "Scan options",
        Msg::ScanOptionsNote => "Applies to the next scan.",
        Msg::Workers => "Worker threads",
        Msg::WorkersAuto => "Automatic",
        Msg::IncludePseudo => "Scan pseudo filesystems (proc, sysfs, …)",
        Msg::ExcludeNames => "Exclude names",
        Msg::ExcludeNamesHint => "one pattern per line, e.g. node_modules or *.tmp",
        Msg::ExcludePaths => "Exclude paths",
        Msg::ExcludePathsHint => "one pattern per line, relative to the root, e.g. src/*/target",
        Msg::ResetOptions => "Reset",
        Msg::MenuLabel => "Menu",
        Msg::MenuPanels => "Panels",
        Msg::MenuTools => "Analysis",
        Msg::ScanReportMenu => "Scan report",
        Msg::ScanReportHint => "Totals, skipped entries, errors and warnings of the last scan",
        Msg::GoUp => "Up",
        Msg::GoUpHint => "Show the parent directory",
        Msg::FiltersButton => "Filters",
        Msg::FiltersHint => "Narrow the tree and the treemap by size, type, age and visibility",
        Msg::FilterSize => "Size",
        Msg::FilterModified => "Age (days)",
        Msg::FilterType => "Type",
        Msg::FilterVisibility => "Visibility",
        Msg::SearchButton => "Search",
        Msg::MapSizeBy => "Size by",
        Msg::MapColourBy => "Colour by",
        Msg::MapUnknownAge => "unknown",
        Msg::MapDirectory => "Directory",
        Msg::MapMarked => "Marked",
        Msg::MapIncomplete => "Unreadable parts",
        Msg::MapDepthLegend => "from the root down; the colours repeat after eight levels",
        Msg::SelectionNone => "Nothing selected. Click a file or folder.",
        Msg::SelectionOfParent => "of parent",
        Msg::ZoomInto => "Open",
        Msg::ZoomIntoHint => "Make this directory the root of the views (Enter)",
        Msg::ShowInTree => "Show in tree",
        Msg::TabTree => "Tree",
        Msg::TabDetails => "Details",
        Msg::WelcomeTitle => "Find what is using your disk",
        Msg::WelcomeHint => "Pick a place to scan. Nothing is changed or deleted by scanning.",
        Msg::WelcomePlaces => "Places",
        Msg::WelcomeOther => "Another directory…",
        Msg::WelcomeNoPlaces => "Type a path in the bar above or choose a directory.",
        Msg::WelcomeLoad => "Open a saved snapshot…",
        Msg::NetworkFilesystem => "network",
        Msg::HomeLabel => "Home",
        Msg::ScanningHeading => "Scanning…",
        Msg::ScanningHint => "The treemap appears when the scan finishes.",
        Msg::ReportFiles => "Files",
        Msg::ReportInodes => "Unique files (inodes)",
        Msg::ReportDirs => "Directories",
        Msg::ReportApparent => "Apparent size",
        Msg::ReportAllocated => "Allocated size",
        Msg::ReportLowerBound => "at least",
        Msg::ReportDuration => "Duration",
        Msg::ReportCompleteness => "Result",
        Msg::ReportCompleteYes => "Complete",
        Msg::ReportCompleteNo => "Incomplete: some entries could not be read",
        Msg::ReportHardLinks => "Hard links",
        Msg::ReportExtraNames => "Extra names counted once",
        Msg::ReportSavedApparent => "Apparent size not counted twice",
        Msg::ReportSavedAllocated => "Allocated size not counted twice",
        Msg::ReportExternalLinks => "Names with links outside the scan",
        Msg::ReportSkippedHeading => "Skipped entries",
        Msg::ReportMountBoundary => "Other filesystems",
        Msg::ReportPseudo => "Pseudo filesystems",
        Msg::ReportAutomount => "Automounts",
        Msg::ReportExcluded => "Excluded by pattern",
        Msg::ReportErrorsHeading => "Errors",
        Msg::ReportWarningsHeading => "Warnings",
        Msg::ReportNothing => "Nothing was skipped and no errors occurred.",
        Msg::ReportNoSnapshot => "Scan a directory to see its report.",
        Msg::ReportShow => "Show",
        Msg::ErrorPermissionDenied => "Permission denied",
        Msg::ErrorNotFound => "Disappeared during the scan",
        Msg::ErrorIo => "Input/output error",
        Msg::ErrorBrokenSymlink => "Broken symbolic link",
        Msg::ErrorChanged => "Changed during the scan",
        Msg::ErrorMetadata => "Metadata unavailable",
        Msg::ErrorFilesystem => "Filesystem unavailable",
        Msg::NoRootChosen => "Choose a directory to scan.",
        Msg::ScanFailed => "Scan failed.",
        Msg::ScanCancelled => "Scan cancelled.",
        Msg::ScanComplete => "Scan complete.",
        Msg::RefreshFailed => "Refresh after cleanup failed; showing the previous data.",
        Msg::RefreshCancelled => "Refresh after cleanup cancelled; showing the previous data.",
        Msg::SelectionDropped => "Some selected items no longer exist.",
        Msg::MarksReconciled => "Marks were checked against the new scan.",
        Msg::MarksCleared => "Marks were cleared because another snapshot was loaded.",
        Msg::ReviewStale => "The Review is out of date. Open it again.",
        Msg::FreeSpaceMayIncludeUnrelatedActivity => {
            "The observed free-space change may include unrelated activity."
        }
        Msg::ExpandAllConfirm => "Expanding this folder adds many rows; confirm to continue.",
        Msg::SettingsSaved => "Settings saved.",
        Msg::SettingsSaveFailed => "Could not save the settings.",
        Msg::SettingsLoadFailed => "Could not load the settings; using defaults.",
        Msg::SnapshotSaved => "Snapshot saved.",
        Msg::SnapshotLoaded => "Snapshot loaded.",
        Msg::SnapshotSaveFailed => "Could not save the snapshot.",
        Msg::SnapshotLoadFailed => "Could not load the snapshot.",
        Msg::SnapshotExported => "Snapshot exported.",
        Msg::SnapshotExportFailed => "Could not export the snapshot.",
        Msg::SnapshotBusy => "A snapshot save, load, export or compare is already running.",
        Msg::CannotLoadSnapshot => {
            "The snapshot cannot be loaded while a scan, refresh or cleanup is running."
        }
        Msg::ComparisonReady => "Comparison ready.",
        Msg::ComparisonFailed => "Could not compare the snapshots.",
        Msg::CannotCompareSnapshot => {
            "A comparison cannot start while a scan, refresh or cleanup is running."
        }
        Msg::CatalogLoadFailed => "Could not load the catalog; using built-in rules.",
        Msg::Catalog => "Catalog",
        Msg::CatalogNoSnapshot => "Scan a directory to see known-location matches.",
        Msg::NoCatalogMatches => "No known-location matches in this snapshot.",
        Msg::Rule => "Rule",
        Msg::Risk => "Risk",
        Msg::Action => "Action",
        Msg::HandOff => "Hand-off to",
        Msg::RiskRegenerable => "Regenerable",
        Msg::RiskCache => "Cache",
        Msg::RiskUserData => "User data",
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
        Msg::MenuView | Msg::View => "View",
        Msg::Scan => "Scan",
        Msg::Cancel => "Cancel",
        Msg::SaveSnapshot => "Save snapshot…",
        Msg::SaveSnapshotHint => "Save the current snapshot to a .oxscn file",
        Msg::LoadSnapshot => "Load snapshot…",
        Msg::LoadSnapshotHint => "Open a .oxscn snapshot file",
        Msg::CompareSnapshot => "Compare…",
        Msg::CompareSnapshotHint => "Compare the current snapshot with a saved .oxscn baseline",
        Msg::ExportSnapshotJson => "Export JSON…",
        Msg::ExportSnapshotJsonHint => "Export the current snapshot to a JSON file",
        Msg::ExportSnapshotCsv => "Export CSV…",
        Msg::ExportSnapshotCsvHint => "Export the current snapshot to a CSV file",
        Msg::SnapshotFileFilter => "oxidisk snapshot",
        Msg::SnapshotFileName => "scan.oxscn",
        Msg::JsonFileFilter => "JSON",
        Msg::JsonFileName => "scan.json",
        Msg::CsvFileFilter => "CSV",
        Msg::CsvFileName => "scan.csv",
        Msg::BackHint => "Back (Alt+Left)",
        Msg::ForwardHint => "Forward (Alt+Right)",
        Msg::RevealHint => "Show the selection in the system file manager",
        Msg::RevealInTree => "Reveal in tree",
        Msg::RevealInTreeHint => "Expand the folders and show the item in the tree (Ctrl+Shift+T)",
        Msg::Search => "Search",
        Msg::SearchHint => "name substring",
        Msg::SearchTarget => "In",
        Msg::MaxSize => "Max size",
        Msg::Extension => "Extension",
        Msg::Any => "Any",
        Msg::Hidden => "Hidden",
        Msg::Visible => "Visible",
        Msg::After => "After",
        Msg::Before => "Before",
        Msg::DaysAgo => "days ago",
        Msg::MinSize => "Min size",
        Msg::Details => "Details",
        Msg::Largest => "Largest",
        Msg::LargestFiles => "Largest files",
        Msg::LargestDirectories => "Largest directories",
        Msg::TopN => "Top N",
        Msg::Statistics => "Statistics",
        Msg::Comparison => "Comparison",
        Msg::Baseline => "Baseline",
        Msg::Added => "Added",
        Msg::Removed => "Removed",
        Msg::Directories => "Directories",
        Msg::Totals => "Totals",
        Msg::NoChanges => "No changes.",
        Msg::Old => "Old",
        Msg::New => "New",
        Msg::Delta => "Delta",
        Msg::Extensions => "Extensions",
        Msg::Categories => "Categories",
        Msg::Count => "Count",
        Msg::SizeDistribution => "Size distribution",
        Msg::Compute => "Compute",
        Msg::Refresh => "Refresh",
        Msg::Log2Bins => "Log2 bins",
        Msg::FixedBins => "Fixed width",
        Msg::BinWidth => "Bin width",
        Msg::Minimum => "Minimum",
        Msg::Maximum => "Maximum",
        Msg::Mean => "Mean",
        Msg::Median => "Median",
        Msg::Histogram => "Histogram",
        Msg::Size => "Size",
        Msg::Share => "Share",
        Msg::NotComputed => "Not computed",
        Msg::SizeDistributionFailed => "Could not compute the size distribution.",
        Msg::Computing => "Computing…",

        Msg::AgeCaveat => "Modification time is not the last-use time.",
        Msg::UnknownAge => "Unknown age",
        Msg::FutureMtime => "Future mtime",
        Msg::Unaccounted => "Unaccounted space",
        Msg::Scanned => "Scanned",
        Msg::Difference => "Difference",
        Msg::UnaccountedNotMountPoint => {
            "Unaccounted space is shown only when the scan root is a filesystem mount point."
        }
        Msg::UnaccountedLowerBound => "The scan was incomplete: the scanned size is a lower bound.",
        Msg::UnaccountedFailed => "Could not compute unaccounted space.",
        Msg::UnaccountedCauses => "Possible causes",
        Msg::UnaccountedSnapshots => "filesystem snapshots",
        Msg::UnaccountedUnreadableDirectories => "unreadable directories",
        Msg::UnaccountedOtherMounts => "other mounted filesystems",
        Msg::UnaccountedDeletedButOpen => "deleted files still held open",
        Msg::Review => "Review…",
        Msg::ReviewHint => "Review the marked items before deleting them",
        Msg::Mark => "Mark for deletion",
        Msg::MarkHint => "Mark the selected items for review (Space)",
        Msg::Unmark | Msg::UnmarkItem => "Unmark",
        Msg::UnmarkHint => "Remove the mark from the selected items",
        Msg::Theme => "Theme",
        Msg::ThemeSystem => "System",
        Msg::ThemeLight => "Light",
        Msg::ThemeDark => "Dark",
        Msg::NoSnapshot => "No snapshot",
        Msg::Idle => "Idle",
        Msg::Searching => "Searching…",
        Msg::Starting => "Starting…",
        Msg::Incomplete => "incomplete",
        Msg::Location => "Location",
        Msg::Filters => "Filters",
        Msg::ClearFilters => "Clear filters",
        Msg::Panels => "Panels",
        Msg::SnapshotMenu => "Snapshot",
        Msg::LargestFile => "Largest file",
        Msg::NoDirectorySelected => "No directory selected",
        Msg::ReadyToScan => "Ready to scan",
        Msg::ReadyToScanHint => "No data yet. Start a scan to build the tree and the treemap.",
        Msg::ScanNow => "Scan now",
        Msg::Treemap => "Treemap",
        Msg::DialogPending => "Waiting for the file dialog…",
        Msg::Help => "Help",
        Msg::HelpHint => "Keyboard shortcuts (F1)",
        Msg::Shortcuts => "Keyboard shortcuts",
        Msg::ShortcutsHint => {
            "Plain keys work while no text field has focus; Command shortcuts also work inside text fields."
        }
        Msg::ShortcutOpen => "Open the selected directory",
        Msg::ShortcutUp => "Go to the parent directory",
        Msg::ShortcutSwitchPane => "Switch the focused pane",
        Msg::ShortcutTree => "Focus the Tree View",
        Msg::ShortcutMap => "Focus the treemap",
        Msg::ShortcutScan => "Start or cancel the scan",
        Msg::ShortcutMark => "Mark or unmark the selection",
        Msg::ShortcutQuit => "Quit",
        Msg::ShortcutHelp => "Show this help",
        Msg::Mounts => "Mounts",
        Msg::MountStayOnMount => "Do not cross mounts",
        Msg::MountStayOnFilesystem => "Cross mounts of this filesystem",
        Msg::MountCrossAll => "Cross every mount",
        Msg::RootPathHint => "Type a directory and press Enter to scan it",
        Msg::Dock => "Dock",
        Msg::DockLeft => "Left edge",
        Msg::DockRight => "Right edge",
        Msg::DockBottom => "Bottom",
        Msg::DockFloating => "Floating window",
        Msg::DockClose => "Close pane",

        Msg::NoMarks => "No items are marked for deletion.",
        Msg::CannotReview => "The review cannot be opened while a scan or refresh is running.",
        Msg::CleanupUnavailable => "Deletion is not available on this platform.",
        Msg::CleanupRunning => "A cleanup is already running; wait for its report.",
        Msg::CannotMark => "This item cannot be marked for deletion.",
        Msg::MarkUnresolved => "The path is outside the scanned tree.",
        Msg::NoAllowedItems => "No marked item can use this method.",
        Msg::CleanupStartFailed => "The cleanup could not start.",
        Msg::CleanupComplete => "Cleanup complete.",
        Msg::CleanupCancelled => "Cleanup cancelled.",
        Msg::CleanupFailed => "Cleanup failed.",
        Msg::ReviewHeading => "Review cleanup",
        Msg::Method => "Method",
        Msg::Path => "Path",
        Msg::Free => "Free",
        Msg::Available => "Available",
        Msg::Used => "Used",
        Msg::Measured => "Measured",
        Msg::Estimate => "estimate",
        Msg::Outcome => "Outcome",
        Msg::Filesystem => "Filesystem",
        Msg::Warnings => "Warnings",
        Msg::NoWarnings => "No warnings",
        Msg::MoveToTrash => "Move to Trash",
        Msg::DeletePermanently => "Delete Permanently",
        Msg::ConfirmPermanent => "Confirm permanent deletion",
        Msg::PermanentPathList => "These paths will be deleted permanently and cannot be restored:",
        Msg::ConfirmDeletePermanently => "Delete permanently",
        Msg::CancelReview => "Cancel review",
        Msg::CloseReport => "Close report",
        Msg::HandoffUnknownRule => "The catalog has no rule with this id.",
        Msg::HandoffNotOffered => "This catalog rule does not offer a hand-off.",
        Msg::HandoffPathUnresolved => "The chosen path is not in the snapshot.",
        Msg::HandoffRunning => "A hand-off is already running; wait for its result.",
        Msg::HandoffComplete => "Hand-off complete.",
        Msg::HandoffFailed => "Hand-off failed.",
        Msg::HandoffConfirm => "Run this command?",
        Msg::Run => "Run",
        Msg::Close => "Close",
        Msg::HandoffExit => "Exit status",
        Msg::HandoffStdout => "stdout",
        Msg::HandoffStderr => "stderr",
        Msg::HandoffNoOutput => "(no output)",
        Msg::ReportHeading => "Cleanup report",
        Msg::Succeeded => "succeeded",
        Msg::Failed => "failed",
        Msg::Skipped => "skipped",
        Msg::ObservedSpace => "Observed free-space change",
        Msg::NoObservedSpace => "Free space after the cleanup could not be read.",
        Msg::ObservedSpacePending => "Free space after the cleanup is still being read…",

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
        Msg::Columns => "Columns",
        Msg::MoveColumnLeft => "Move left",
        Msg::MoveColumnRight => "Move right",

        Msg::MenuFile | Msg::KindFile => "File",
        Msg::KindDirectory => "Dir",
        Msg::KindSymlink => "Link",
        Msg::KindSpecial => "Special",

        Msg::FileCount => "File count",
        Msg::Age => "Age",
        Msg::OlderThan => "Older than",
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

/// The label of the field the search text is matched against (FIND-001).
#[must_use]
pub const fn search_target(target: SearchTarget) -> &'static str {
    match target {
        SearchTarget::Name => en(Msg::ColumnName),
        SearchTarget::Path => en(Msg::Path),
        SearchTarget::Extension => en(Msg::Extension),
    }
}

/// The label of the hidden-entry filter (FIND-002).
#[must_use]
pub const fn hidden_filter(filter: HiddenFilter) -> &'static str {
    match filter {
        HiddenFilter::Any => en(Msg::Any),
        HiddenFilter::Hidden => en(Msg::Hidden),
        HiddenFilter::Visible => en(Msg::Visible),
    }
}

/// The label of the mount-boundary policy (SCAN-014).
#[must_use]
pub const fn mount_policy(policy: MountPolicy) -> &'static str {
    match policy {
        MountPolicy::StayOnMount => en(Msg::MountStayOnMount),
        MountPolicy::StayOnFilesystem => en(Msg::MountStayOnFilesystem),
        MountPolicy::CrossAll => en(Msg::MountCrossAll),
    }
}

/// Pluralised count of active filters on the filters button.
#[must_use]
pub fn filters_active(count: usize) -> String {
    if count == 0 {
        en(Msg::FiltersButton).to_owned()
    } else {
        format!("{} ({count})", en(Msg::FiltersButton))
    }
}

/// Count of non-default scan options on the options button.
#[must_use]
pub fn options_active(count: usize) -> String {
    if count == 0 {
        en(Msg::ScanOptions).to_owned()
    } else {
        format!("{} ({count})", en(Msg::ScanOptions))
    }
}

/// The label of an entry error kind in the scan report.
#[must_use]
pub const fn error_kind(kind: disk_core::ports::EntryErrorKind) -> &'static str {
    use disk_core::ports::EntryErrorKind as Kind;
    match kind {
        Kind::PermissionDenied(_) => en(Msg::ErrorPermissionDenied),
        Kind::NotFound => en(Msg::ErrorNotFound),
        Kind::Io => en(Msg::ErrorIo),
        Kind::BrokenSymlink => en(Msg::ErrorBrokenSymlink),
        Kind::ChangedDuringScan => en(Msg::ErrorChanged),
        Kind::MetadataUnavailable => en(Msg::ErrorMetadata),
        Kind::FilesystemUnavailable => en(Msg::ErrorFilesystem),
    }
}

/// One scan warning as a line of text.
#[must_use]
pub fn scan_warning(warning: &disk_core::snapshot::ScanWarning) -> String {
    use disk_core::snapshot::ScanWarning;
    match warning {
        ScanWarning::EntryVanished { path, .. } => {
            format!("Disappeared or changed while scanning: {}", path.display())
        }
        ScanWarning::MissingFileId { path, link_count } => format!(
            "No file identity, counted {link_count} times: {}",
            path.display()
        ),
        ScanWarning::UnknownMount { path } => {
            format!(
                "Unknown mount, treated as another filesystem: {}",
                path.display()
            )
        }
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

/// The label of `risk` in the catalog panel (CAT-001).
#[must_use]
pub const fn risk(risk: Risk) -> &'static str {
    match risk {
        Risk::Regenerable => en(Msg::RiskRegenerable),
        Risk::Cache => en(Msg::RiskCache),
        Risk::UserData => en(Msg::RiskUserData),
    }
}

/// One catalog rule as `id — description` (CAT-001).
#[must_use]
pub fn rule(id: &str, description: &str) -> String {
    format!("{id} — {description}")
}

/// The tooltip of a statistics row: the largest file of the category or
/// extension (STAT-002).
#[must_use]
pub fn largest_file(path: &str) -> String {
    format!("{}: {path}", en(Msg::LargestFile))
}

/// The hand-off line of a catalog match: the owner and the exact argv, each
/// argument quoted so whitespace and empty arguments stay visible
/// (PKG-002).
#[must_use]
pub fn handoff(owner: &str, argv: &[OsString]) -> String {
    let mut line = format!("{} {owner}:", en(Msg::HandOff));
    for argument in argv {
        line.push(' ');
        let _ = write!(line, "{:?}", argument.to_string_lossy());
    }
    line
}

/// One hand-off argv argument, quoted so whitespace and empty arguments stay
/// visible in the confirmation (PKG-002).
#[must_use]
pub fn handoff_argument(argument: &OsString) -> String {
    format!("{:?}", argument.to_string_lossy())
}

/// Captured stdout or stderr of a hand-off, decoded lossily for display
/// (PKG-002).
#[must_use]
pub fn handoff_output(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return en(Msg::HandoffNoOutput).to_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// An extension with a leading dot; non-ASCII bytes are shown lossily
/// (STAT-002).
#[must_use]
pub fn extension(extension: &[u8]) -> String {
    format!(".{}", String::from_utf8_lossy(extension))
}

/// The label of `metric`.
#[must_use]
pub const fn metric(metric: Metric) -> &'static str {
    match metric {
        Metric::Allocated => en(Msg::Allocated),
        Metric::Apparent => en(Msg::Apparent),
        Metric::Files => en(Msg::FileCount),
        Metric::OlderThan => en(Msg::OlderThan),
    }
}

/// The label of the age bucket bound at `index`, without the `<` prefix:
/// for example `1 year` (METR-032, MAP-003).
#[must_use]
pub fn age_bound(index: usize) -> &'static str {
    let label = BUCKET_LABELS
        .get(index)
        .copied()
        .unwrap_or_else(|| en(Msg::Unknown));
    label.strip_prefix("< ").unwrap_or(label)
}

/// The label of [`Metric::OlderThan`] at `older_than`, an index into the fixed
/// age bucket bounds (MAP-003, METR-032).
#[must_use]
pub fn older_than(older_than: usize) -> String {
    format!("{} {}", en(Msg::OlderThan), age_bound(older_than))
}

/// The label of `metric` including the [`Metric::OlderThan`] threshold.
#[must_use]
pub fn metric_label(kind: Metric, bound: usize) -> String {
    match kind {
        Metric::OlderThan => older_than(bound),
        _ => metric(kind).to_owned(),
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

/// `<count> match|matches`, for the search result count (FIND-001).
#[must_use]
pub fn matches(count: usize) -> String {
    format!("{count} {}", plural(count as u64, "match", "matches"))
}

/// `<apparent> apparent, <allocated> allocated`.
#[must_use]
pub fn sizes(apparent: &str, allocated: &str) -> String {
    format!("{apparent} apparent, {allocated} allocated")
}

/// The label of one percentile, for example `p90` (STAT-003).
#[must_use]
pub fn percentile(percent: u8) -> String {
    format!("p{percent}")
}

/// The label of the fixed age bucket at `index` (STAT-004, METR-032).
#[must_use]
pub fn age_bucket(index: usize) -> &'static str {
    BUCKET_LABELS
        .get(index)
        .copied()
        .unwrap_or_else(|| en(Msg::Unknown))
}

/// The label of one unaccounted-space explanation (FS-002).
#[must_use]
pub const fn explanation(explanation: Explanation) -> &'static str {
    match explanation {
        Explanation::Snapshots => en(Msg::UnaccountedSnapshots),
        Explanation::UnreadableDirectories => en(Msg::UnaccountedUnreadableDirectories),
        Explanation::OtherMounts => en(Msg::UnaccountedOtherMounts),
        Explanation::DeletedButOpen => en(Msg::UnaccountedDeletedButOpen),
    }
}

/// An inclusive histogram bin range, for example `<lower>–<upper>`
/// (STAT-003).
#[must_use]
pub fn size_range(lower: &str, upper: &str) -> String {
    format!("{lower}–{upper}")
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

/// `<count> marked`, for the review button (CLEAN-002).
#[must_use]
pub fn marked(count: usize) -> String {
    format!(
        "{count} {}",
        plural(count as u64, "marked item", "marked items")
    )
}

/// Note under the review count: marks that lie inside another marked
/// directory and so are not listed on their own.
#[must_use]
pub fn covered(count: usize) -> String {
    format!(
        "{count} {} inside a marked directory, covered by it",
        plural(count as u64, "item", "items")
    )
}

/// The label of `method` (CLEAN-030, CLEAN-032).
#[must_use]
pub const fn method(method: Method) -> &'static str {
    match method {
        Method::Trash => en(Msg::MoveToTrash),
        Method::Permanent => en(Msg::DeletePermanently),
    }
}

/// `<count> remaining`, for the report (CLEAN-050).
#[must_use]
pub fn remaining(count: usize) -> String {
    format!(
        "{count} {}",
        plural(count as u64, "item remaining", "items remaining")
    )
}

/// `<succeeded> succeeded, <failed> failed, <skipped> skipped` with singular
/// forms, for the report screen (CLEAN-050).
#[must_use]
pub fn report(succeeded: usize, failed: usize, skipped: usize) -> String {
    format!(
        "{succeeded} {}, {failed} {}, {skipped} {}",
        en(Msg::Succeeded),
        en(Msg::Failed),
        en(Msg::Skipped)
    )
}

/// `Kept 3 marks, removed 2 (1 missing, 1 replaced) …`, for the notice after a
/// rescan (CLEAN-012).
#[must_use]
pub fn marks_report(result: &disk_cleanup::Reconciled) -> String {
    let mut text = format!(
        "Kept {} {}, removed {}",
        result.kept,
        plural(result.kept as u64, "mark", "marks"),
        result.removed()
    );
    let mut reasons = Vec::new();
    for (count, label) in [
        (result.missing, "no longer exist"),
        (result.replaced, "replaced by another entry"),
        (result.outside, "outside the new root"),
    ] {
        if count > 0 {
            reasons.push(format!("{count} {label}"));
        }
    }
    if !reasons.is_empty() {
        let _ = write!(text, " ({})", reasons.join(", "));
    }
    if result.changed > 0 {
        let _ = write!(text, "; {} changed in size since marking", result.changed);
    }
    text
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

    // covers: FIND-001
    #[test]
    fn matches_use_singular_and_plural_forms() {
        assert_eq!(matches(0), "0 matches");
        assert_eq!(matches(1), "1 match");
        assert_eq!(matches(5), "5 matches");
    }

    // covers: MAP-003, METR-032
    #[test]
    fn older_than_labels_use_the_bucket_bound() {
        assert_eq!(age_bound(0), "1 day");
        assert_eq!(age_bound(5), "1 year");
        assert_eq!(age_bound(BUCKET_LABELS.len() - 1), "≥ 5 years");
        assert_eq!(older_than(5), "Older than 1 year");
        assert_eq!(metric_label(Metric::OlderThan, 7), "Older than 5 years");
        assert_eq!(metric_label(Metric::Allocated, 7), en(Msg::Allocated));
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

    // covers: PKG-002
    #[test]
    fn handoff_arguments_and_output_stay_visible() {
        assert_eq!(
            handoff_argument(&OsString::from("two words")),
            "\"two words\""
        );
        assert_eq!(handoff_output(b""), en(Msg::HandoffNoOutput));
        assert_eq!(handoff_output(b"done\n"), "done\n");
        assert_eq!(handoff_output(&[0xFF]), "\u{FFFD}");
    }

    // covers: CAT-001
    #[test]
    fn risks_have_names_and_rules_show_id_and_description() {
        assert_eq!(risk(Risk::Regenerable), "Regenerable");
        assert_eq!(risk(Risk::Cache), "Cache");
        assert_eq!(risk(Risk::UserData), "User data");
        assert_eq!(
            rule("rust-target", "Cargo build output"),
            "rust-target — Cargo build output"
        );
    }

    // covers: PKG-002
    #[test]
    fn handoff_line_keeps_the_owner_and_the_exact_argv() {
        let argv = [
            OsString::from("nix-collect-garbage"),
            OsString::from("/nix/store"),
            OsString::from("two words"),
        ];
        assert_eq!(
            handoff("Nix", &argv),
            "Hand-off to Nix: \"nix-collect-garbage\" \"/nix/store\" \"two words\""
        );
    }

    // covers: STAT-002, UX-003
    #[test]
    fn largest_file_tooltip_names_the_row() {
        assert_eq!(
            largest_file("/scan/build/output.bin"),
            "Largest file: /scan/build/output.bin"
        );
    }

    // covers: UX-001, UX-003
    #[test]
    fn labels_avoid_glyphs_the_bundled_faces_lack() {
        for label in [en(Msg::SnapshotMenu), en(Msg::LargestFile), en(Msg::Idle)] {
            assert!(
                !label.chars().any(|c| matches!(c, '●' | '▾' | '█')),
                "uncovered glyph in {label:?}"
            );
        }
    }
}
