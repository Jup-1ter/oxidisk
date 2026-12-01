//! Oracle tests: `disk-cli scan` against GNU `du` on fixture trees
//! (testing.md §3, "Oracle").
//!
//! The fixture trees live in temporary directories only. `du` is located on
//! `PATH`; the tests skip with a message if it is not GNU coreutils.
//!
//! Documented deviations from `du` (also in docs/testing.md):
//!
//! 1. Apparent size: GNU `du --apparent-size` does not count the `st_size`
//!    of directories, the scanner does (directory own sizes contribute to
//!    totals like in the allocated metric, METR-003). Every apparent
//!    comparison therefore adds the `st_size` of every directory, the scan
//!    root included.
//! 2. Allocated size: identical to `du -B1` (directories included).
//! 3. Hard-link attribution differs per directory (ADR-0006), totals do not.
//! 4. `du` crosses mount points unless `-x` is given; the oracle always uses
//!    `-x`, and the fixtures contain no mount point.
//! 5. Broken and looping symbolic links are errors (`broken_symlink`) in the
//!    scanner and do not make the scan incomplete; `du` ignores the problem.
//!
//! Linux-only parts (non-UTF-8 names, the FIFO, the SIGINT test) are marked
//! `cfg(target_os = "linux")`; the macOS variant of the run is pending the
//! manual check in docs/testing.md §9. `du` is GNU coreutils from the dev
//! shell on both platforms (testing.md §3), so the flags are the same.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::trivially_copy_pass_by_ref,
    reason = "test helpers panic on failure by design"
)]

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use rustix::fs::{CWD, FileType, Mode, mknodat};
use serde_json::Value;

const CLI: &str = env!("CARGO_BIN_EXE_disk-cli");

// ---------------------------------------------------------------- helpers

/// Runs `du` with the given extra flags; returns `None` (after printing why)
/// if `du` is not GNU coreutils.
fn gnu_du_available() -> bool {
    let ok = Command::new("du")
        .arg("--version")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("GNU coreutils"));
    if !ok {
        eprintln!(
            "SKIPPED: `du` on PATH is missing or not GNU coreutils (nix shell nixpkgs#coreutils)"
        );
    }
    ok
}

/// Output of `du -s -x -B1 <flags> root` in bytes. `du` exits 1 for
/// unreadable directories; the total is still printed and is what we compare.
fn du_bytes(root: &Path, flags: &[&str]) -> u64 {
    let out = Command::new("du")
        .args(["-s", "-x", "-B1"])
        .args(flags)
        .arg(root)
        .output()
        .expect("run du");
    let text = String::from_utf8(out.stdout).expect("du output is UTF-8");
    text.split_whitespace()
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("cannot parse du output {text:?}"))
}

fn du_apparent(root: &Path, flags: &[&str]) -> u64 {
    let mut all = vec!["--apparent-size"];
    all.extend_from_slice(flags);
    du_bytes(root, &all)
}

fn du_allocated(root: &Path, flags: &[&str]) -> u64 {
    du_bytes(root, flags)
}

fn cli(args: &[&OsStr]) -> Output {
    Command::new(CLI)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run disk-cli")
}

/// Runs `disk-cli scan --json` and parses stdout.
fn scan_json(root: &Path, extra: &[&str]) -> Value {
    let mut args: Vec<&OsStr> = vec![OsStr::new("scan"), OsStr::new("--json")];
    args.extend(extra.iter().map(OsStr::new));
    args.push(root.as_os_str());
    let out = cli(&args);
    assert!(
        out.status.success(),
        "disk-cli failed: {:?}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON")
}

fn num(v: &Value, path: &[&str]) -> u64 {
    let mut cur = v;
    for key in path {
        cur = &cur[*key];
    }
    cur.as_u64()
        .unwrap_or_else(|| panic!("{path:?} is not a number in {v}"))
}

/// What an independent `std::fs` walk of the fixture sees.
#[derive(Debug, Default, PartialEq, Eq)]
struct Census {
    dirs: u64,
    files: u64,
    /// Sum of `st_size` of all directories (deviation 1).
    dir_apparent: u64,
}

/// Walks `dir` without following symlinks, skipping names for which
/// `excluded` is true and directories that cannot be read.
fn census(dir: &Path, excluded: &dyn Fn(&OsStr) -> bool) -> Census {
    let mut c = Census {
        dirs: 1,
        dir_apparent: fs::symlink_metadata(dir).unwrap().len(),
        files: 0,
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return c;
    };
    for entry in entries {
        let entry = entry.unwrap();
        if excluded(&entry.file_name()) {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            let sub = census(&entry.path(), excluded);
            c.dirs += sub.dirs;
            c.files += sub.files;
            c.dir_apparent += sub.dir_apparent;
        } else {
            c.files += 1;
        }
    }
    c
}

const fn no_exclusions(_: &OsStr) -> bool {
    false
}

/// Fails loudly when permission tests would pass vacuously (testing.md §3).
fn require_effective_permissions() {
    assert!(
        !rustix::process::geteuid().is_root(),
        "running as root (euid 0): permission tests would pass vacuously; \
         run the test suite as an unprivileged user"
    );
    let probe = tempfile::tempdir().unwrap();
    let locked = probe.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable = fs::read_dir(&locked).is_ok();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        !readable,
        "chmod 000 did not deny reading a directory (CAP_DAC_OVERRIDE?): permission tests would pass vacuously"
    );
}

/// Restores permissions on drop so the temp directory can be removed.
struct RestoreMode(PathBuf);

impl Drop for RestoreMode {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
    }
}

fn write_bytes(path: &Path, len: usize) {
    fs::write(path, vec![b'x'; len]).unwrap();
}

/// A fixture: `base/tree` is scanned, `base/outside` holds files that are
/// hard-linked into the tree.
struct Fixture {
    _tmp: tempfile::TempDir,
    tree: PathBuf,
    _restore: Option<RestoreMode>,
}

/// Builds the full matrix of the scanner tests (testing.md §3). With
/// `unreadable`, a directory without permissions is included.
fn build_fixture(unreadable: bool) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let tree = base.join("tree");
    let outside = base.join("outside");
    fs::create_dir(&tree).unwrap();
    fs::create_dir(&outside).unwrap();

    // Empty directory.
    fs::create_dir(tree.join("empty")).unwrap();

    // Deep nesting (40 levels) with a file at the bottom.
    let mut deep = tree.join("deep");
    for i in 0..40 {
        deep.push(format!("d{i}"));
    }
    fs::create_dir_all(&deep).unwrap();
    write_bytes(&deep.join("leaf.txt"), 1234);

    // Many small files (2000 in 20 directories), hidden ones included.
    for d in 0..20 {
        let dir = tree.join("many").join(format!("{d:02}"));
        fs::create_dir_all(&dir).unwrap();
        for f in 0..100 {
            let name = if f % 10 == 0 {
                format!(".hidden{f}")
            } else {
                format!("f{f:03}.txt")
            };
            write_bytes(&dir.join(name), (d * 100 + f * 7) % 3000);
        }
    }

    // Empty, dense and sparse files.
    let files = tree.join("files");
    fs::create_dir(&files).unwrap();
    File::create(files.join("zero")).unwrap();
    write_bytes(&files.join("dense"), 1 << 20);
    let mut sparse = File::create(files.join("sparse")).unwrap();
    sparse.set_len(1 << 30).unwrap();
    sparse.seek(SeekFrom::Start(1 << 29)).unwrap();
    sparse.write_all(b"data").unwrap();
    drop(sparse);

    // Hard links: two names in one directory, one in another directory
    // (three names in the tree), and files that also have names outside.
    let links = tree.join("links");
    fs::create_dir_all(links.join("sub")).unwrap();
    write_bytes(&links.join("a"), 5000);
    fs::hard_link(links.join("a"), links.join("b")).unwrap();
    fs::hard_link(links.join("a"), links.join("sub").join("c")).unwrap();
    write_bytes(&outside.join("ext"), 7000);
    fs::hard_link(outside.join("ext"), links.join("ext")).unwrap();
    write_bytes(&outside.join("ext2"), 9000);
    fs::hard_link(outside.join("ext2"), links.join("ext2_x")).unwrap();
    fs::hard_link(outside.join("ext2"), links.join("sub").join("ext2_y")).unwrap();

    // Symbolic links: to a file, to a directory, broken, looping.
    let sl = tree.join("symlinks");
    fs::create_dir(&sl).unwrap();
    symlink("../files/dense", sl.join("to_file")).unwrap();
    symlink("../empty", sl.join("to_dir")).unwrap();
    symlink("does/not/exist", sl.join("broken")).unwrap();
    symlink("loop", sl.join("loop")).unwrap();

    // Special files: FIFO and socket.
    let special = tree.join("special");
    fs::create_dir(&special).unwrap();
    // rustix has no `mknodat`/`mkfifoat` on apple targets; the Mac fixture
    // skips the FIFO (pending Mac check).
    #[cfg(target_os = "linux")]
    mknodat(
        CWD,
        special.join("fifo"),
        FileType::Fifo,
        Mode::from_bits_truncate(0o600),
        0,
    )
    .unwrap();
    let _listener = UnixListener::bind(special.join("sock")).unwrap();

    // Unusual names: spaces, newline, control character, non-UTF-8, Unicode.
    let names = tree.join("names");
    fs::create_dir(&names).unwrap();
    for name in [
        OsString::from("with space"),
        OsString::from("new\nline"),
        OsString::from("tab\there"),
        OsString::from("\u{65e5}\u{672c}\u{8a9e}.txt"),
    ] {
        write_bytes(&names.join(name), 100);
    }
    // APFS rejects names that are not valid UTF-8 (testing.md §3).
    #[cfg(target_os = "linux")]
    write_bytes(
        &names.join(OsString::from_vec(b"bad\xff\xfe".to_vec())),
        100,
    );

    // A directory without permissions (content created beforehand).
    let restore = unreadable.then(|| {
        require_effective_permissions();
        let locked = tree.join("locked");
        fs::create_dir(&locked).unwrap();
        write_bytes(&locked.join("hidden"), 4000);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        RestoreMode(locked)
    });

    Fixture {
        _tmp: tmp,
        tree,
        _restore: restore,
    }
}

/// Asserts totals equal `du` (with the documented deviation 1) and returns
/// the JSON for further checks.
fn assert_matches_du(
    root: &Path,
    extra: &[&str],
    du_flags: &[&str],
    excluded: &dyn Fn(&OsStr) -> bool,
) -> Value {
    let v = scan_json(root, extra);
    let c = census(root, excluded);
    assert_eq!(
        num(&v, &["apparent_bytes"]),
        du_apparent(root, du_flags) + c.dir_apparent,
        "apparent size = du --apparent-size + directory sizes (deviation 1)"
    );
    assert_eq!(
        num(&v, &["allocated_bytes"]),
        du_allocated(root, du_flags),
        "allocated size = du"
    );
    v
}

// ------------------------------------------------------------------ tests

// covers: SCAN-001, SCAN-010, SCAN-011, SCAN-012, SCAN-030, SCAN-031, SCAN-033,
// covers: METR-001, METR-002, METR-010, METR-011, REL-001
#[test]
fn full_fixture_matches_du() {
    if !gnu_du_available() {
        return;
    }
    let fx = build_fixture(true);
    let v = assert_matches_du(&fx.tree, &[], &[], &no_exclusions);

    // Counts against an independent walk (root counted as a directory).
    let c = census(&fx.tree, &no_exclusions);
    assert_eq!(num(&v, &["dirs"]), c.dirs, "directories, root included");
    assert_eq!(num(&v, &["files"]), c.files, "non-directory names");
    // METR-012: unique inodes = names minus hard-link secondaries.
    assert_eq!(
        num(&v, &["inodes"]),
        c.files - num(&v, &["hard_links", "secondary_names"]),
        "unique inodes behind the names"
    );

    // The unreadable directory is the only permission error and makes the
    // scan incomplete; the broken and looping links are the other errors.
    assert_eq!(num(&v, &["errors", "by_kind", "permission_denied"]), 1);
    assert_eq!(num(&v, &["errors", "by_kind", "broken_symlink"]), 2);
    assert_eq!(num(&v, &["errors", "total"]), 3);
    assert_eq!(v["complete"], false, "unreadable directory => incomplete");

    // Sparse file: apparent size is far above allocated size.
    assert!(
        num(&v, &["apparent_bytes"]) > num(&v, &["allocated_bytes"]) + (1 << 29),
        "sparse file must make apparent >> allocated: {v}"
    );
}

// covers: SCAN-031, METR-001, METR-002, SCAN-012
#[test]
fn readable_fixture_is_complete_and_matches_du() {
    if !gnu_du_available() {
        return;
    }
    let fx = build_fixture(false);
    let v = assert_matches_du(&fx.tree, &[], &[], &no_exclusions);
    assert_eq!(v["complete"], true);
    assert_eq!(num(&v, &["errors", "by_kind", "permission_denied"]), 0);
    assert_eq!(v["allocated_lower_bound"], false);
}

// covers: SCAN-013, METR-010, METR-011, METR-012 (flag only)
#[test]
fn hard_links_are_counted_once_and_reported() {
    let fx = build_fixture(false);
    let v = scan_json(&fx.tree, &[]);
    // links/{a,b,sub/c}: 2 secondary names; links/ext2_x and sub/ext2_y:
    // 1 secondary name; links/ext has one name in the tree and no secondary.
    assert_eq!(num(&v, &["hard_links", "secondary_names"]), 3);
    // Secondary bytes: 2 x 5000 + 1 x 9000 apparent.
    assert_eq!(num(&v, &["hard_links", "deduped_apparent_bytes"]), 19_000);
    assert!(
        num(&v, &["hard_links", "deduped_allocated_bytes"]) >= 19_000,
        "allocated dedup is a multiple of the block size and not below apparent: {v}"
    );
    // ext (1 name) and ext2_x/ext2_y (2 names) have links outside the tree.
    assert_eq!(num(&v, &["hard_links", "external_link_names"]), 3);
    // METR-012: names, unique inodes and attributed bytes.
    assert_eq!(
        num(&v, &["inodes"]),
        num(&v, &["files"]) - num(&v, &["hard_links", "secondary_names"])
    );
    assert!(
        num(&v, &["allocated_bytes"]) > num(&v, &["hard_links", "deduped_allocated_bytes"]),
        "the tree total includes the canonical names: {v}"
    );
}

// covers: METR-011, SCAN-020
#[test]
fn totals_do_not_depend_on_thread_count() {
    let fx = build_fixture(false);
    let mut reference: Option<Value> = None;
    for threads in ["1", "2", "7", "16"] {
        let mut v = scan_json(&fx.tree, &["--threads", threads]);
        v.as_object_mut().unwrap().remove("elapsed_ms");
        match &reference {
            None => reference = Some(v),
            Some(r) => assert_eq!(r, &v, "--threads {threads}"),
        }
    }
}

// covers: METR-003, SCAN-010 (empty directory; deviation 1)
#[test]
fn empty_directory_counts_only_its_own_size() {
    if !gnu_du_available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let v = assert_matches_du(&root, &[], &[], &no_exclusions);
    assert_eq!(num(&v, &["files"]), 0);
    assert_eq!(num(&v, &["dirs"]), 1);
    // `du --apparent-size` reports 0; the scanner reports the directory's
    // own st_size (deviation 1), which is exactly what stat says.
    assert_eq!(du_apparent(&root, &[]), 0);
    assert_eq!(
        num(&v, &["apparent_bytes"]),
        fs::symlink_metadata(&root).unwrap().size()
    );
    assert_eq!(v["complete"], true);
}

// covers: METR-001, METR-002 (sparse file)
#[test]
fn sparse_file_has_apparent_size_far_above_allocated() {
    if !gnu_du_available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let mut f = File::create(root.join("sparse")).unwrap();
    f.set_len(256 << 20).unwrap();
    f.seek(SeekFrom::Start(100 << 20)).unwrap();
    f.write_all(b"x").unwrap();
    drop(f);
    let v = assert_matches_du(&root, &[], &[], &no_exclusions);
    assert!(num(&v, &["apparent_bytes"]) >= 256 << 20);
    assert!(
        num(&v, &["allocated_bytes"]) < 64 << 20,
        "sparse file must not be fully allocated: {v}"
    );
}

// covers: SCAN-015
#[test]
fn name_exclusions_match_du_exclude() {
    if !gnu_du_available() {
        return;
    }
    let fx = build_fixture(false);
    let excluded = |n: &OsStr| n == "deep" || n.as_bytes().ends_with(b".txt");
    let v = scan_json(&fx.tree, &["--exclude", "deep", "--exclude", "*.txt"]);
    let c = census(&fx.tree, &excluded);
    let flags = ["--exclude=deep", "--exclude=*.txt"];
    assert_eq!(
        num(&v, &["apparent_bytes"]),
        du_apparent(&fx.tree, &flags) + c.dir_apparent
    );
    assert_eq!(
        num(&v, &["allocated_bytes"]),
        du_allocated(&fx.tree, &flags)
    );
    assert_eq!(num(&v, &["dirs"]), c.dirs);
    assert_eq!(num(&v, &["files"]), c.files);
    assert!(num(&v, &["skipped", "excluded"]) > 0);
}

// covers: SCAN-015
#[test]
fn path_exclusions_are_anchored_at_the_root() {
    let fx = build_fixture(false);
    let base = scan_json(&fx.tree, &[]);
    let v = scan_json(&fx.tree, &["--exclude-path", "many/00"]);
    assert_eq!(num(&v, &["skipped", "excluded"]), 1);
    assert_eq!(num(&v, &["dirs"]), num(&base, &["dirs"]) - 1);
    // No directory named `00` exists at the top level, so nothing matches.
    let v = scan_json(&fx.tree, &["--exclude-path", "00"]);
    assert_eq!(num(&v, &["skipped", "excluded"]), 0);
}

// covers: SCAN-014 (no mount points in a temp tree: every policy agrees)
#[test]
fn mount_policies_agree_without_mount_points() {
    let fx = build_fixture(false);
    let mut reference: Option<Value> = None;
    for policy in ["stay-on-mount", "stay-on-filesystem", "cross-all"] {
        let mut v = scan_json(&fx.tree, &["--mounts", policy]);
        v.as_object_mut().unwrap().remove("elapsed_ms");
        assert_eq!(num(&v, &["skipped", "mount_boundary"]), 0, "{policy}");
        match &reference {
            None => reference = Some(v),
            Some(r) => assert_eq!(r, &v, "--mounts {policy}"),
        }
    }
}

// covers: SCAN-011 (a symlink root is not followed)
#[test]
fn symlink_root_is_not_followed() {
    let fx = build_fixture(false);
    let link = fx.tree.parent().unwrap().join("link_to_tree");
    symlink(&fx.tree, &link).unwrap();
    let v = scan_json(&link, &[]);
    assert_eq!(num(&v, &["dirs"]), 0, "a link is not a directory: {v}");
    assert_eq!(num(&v, &["files"]), 1);
}

// covers: SCAN-030 (root failure is reported, not a panic)
#[test]
fn missing_root_fails_with_exit_code_1() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("missing");
    let out = cli(&[OsStr::new("scan"), missing.as_os_str()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, b"");
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot scan"));
}

// covers: SCAN-001 (human output carries every figure)
#[test]
fn human_output_lists_the_required_figures() {
    let fx = build_fixture(false);
    let out = cli(&[OsStr::new("scan"), fx.tree.as_os_str()]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    for label in [
        "files:",
        "unique inodes:",
        "directories:",
        "apparent size:",
        "allocated size:",
        "hard links:",
        "errors:",
        "completeness:",
        "elapsed:",
    ] {
        assert!(text.contains(label), "missing {label:?} in\n{text}");
    }
}

// covers: SCAN-001 (tree output), METR-032 (age buckets in the tree)
#[test]
fn tree_output_lists_nodes_with_age_buckets() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("tree");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    write_bytes(&root.join("a.txt"), 100);
    write_bytes(&root.join("sub").join("b.txt"), 200);

    let out = cli(&[OsStr::new("scan"), OsStr::new("--tree"), root.as_os_str()]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let mut lines = text.lines();
    let first = lines.next().expect("root line");
    // The freshly created files are younger than a day.
    assert!(first.starts_with(&*root.to_string_lossy()), "{text}");
    assert!(first.contains("2 files  2 dirs"), "{text}");
    assert!(first.contains("age: < 1 day 100%"), "{text}");
    let lines: Vec<&str> = lines.collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(lines.iter().any(|l| l.starts_with("  sub/")), "{text}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("a.txt") && l.contains("100 B")),
        "{text}"
    );

    // --tree and --json exclude each other (clap usage error).
    let both = cli(&[
        OsStr::new("scan"),
        OsStr::new("--tree"),
        OsStr::new("--json"),
        root.as_os_str(),
    ]);
    assert_eq!(both.status.code(), Some(2));
}

// covers: SCAN-032 (errors are countable per kind and navigable to nodes)
#[test]
fn errors_output_lists_unreadable_and_broken_entries_with_paths() {
    let fx = build_fixture(true);
    let out = cli(&[
        OsStr::new("scan"),
        OsStr::new("--errors"),
        fx.tree.as_os_str(),
    ]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("errors: 3\n"), "{text}");
    assert!(text.contains("permission_denied (1)\n"), "{text}");
    assert!(text.contains("broken_symlink (2)\n"), "{text}");
    let locked = fx.tree.join("locked");
    assert!(
        text.contains(&format!("  {}\n", locked.display())),
        "{text}"
    );
    for name in ["broken", "loop"] {
        let path = fx.tree.join("symlinks").join(name);
        assert!(text.contains(&format!("  {}\n", path.display())), "{text}");
    }
}

/// Number of live threads of `pid` whose name starts with `dscan-w`.
#[cfg(target_os = "linux")]
fn scan_workers_alive(pid: u32) -> usize {
    let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
        return 0;
    };
    tasks
        .flatten()
        .filter_map(|t| fs::read_to_string(t.path().join("comm")).ok())
        .filter(|name| name.starts_with("dscan-w"))
        .count()
}

// covers: REL-004, PERF-005 (Ctrl-C cancels cleanly within 500 ms)
#[cfg(target_os = "linux")]
#[test]
fn sigint_cancels_the_scan_with_exit_code_130() {
    use rustix::process::{Pid, Signal, kill_process};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    // 60 000 tiny files: a single worker needs far longer than the test's
    // reaction time.
    for d in 0..300 {
        let dir = root.join(format!("d{d:03}"));
        fs::create_dir(&dir).unwrap();
        for f in 0..200 {
            File::create(dir.join(format!("f{f:03}"))).unwrap();
        }
    }
    let mut cancelled = 0;
    for _attempt in 0..5 {
        let mut child = Command::new(CLI)
            .args(["scan", "--threads", "1", "--json"])
            .arg(&root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        // Wait until the scan is running (a worker thread exists), so the
        // signal handler is installed.
        let deadline = Instant::now() + Duration::from_secs(10);
        while scan_workers_alive(pid) == 0 && Instant::now() < deadline {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        let sent = Instant::now();
        kill_process(Pid::from_child(&child), Signal::INT).ok();
        let out = child.wait_with_output().unwrap();
        let latency = sent.elapsed();
        match out.status.code() {
            Some(130) => {
                cancelled += 1;
                assert!(out.stdout.is_empty(), "a cancelled scan prints no result");
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("cancelled"),
                    "stderr: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert!(
                    latency < Duration::from_millis(500),
                    "cancel latency {latency:?} exceeds PERF-005"
                );
            }
            // The scan finished before the signal arrived: legal, retry.
            Some(0) => {}
            other => panic!("unexpected exit status {other:?}"),
        }
        if cancelled > 0 {
            break;
        }
    }
    assert!(cancelled > 0, "no attempt was cancelled; enlarge the tree");
}
