//! Save/load round trips, header layout and corruption handling (T8.1).
//!
//! Covers SAVE-001: a random but valid snapshot survives a save/load cycle
//! byte for byte in content, and every damaged input yields an error instead
//! of a panic.

// The generators mirror the snapshot fields one by one; splitting them would
// hide which field a case exercises.
#![expect(
    clippy::too_many_lines,
    reason = "the snapshot generator reads best as one field-by-field function"
)]

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use disk_core::age::{AgeHist, BUCKET_COUNT};
use disk_core::names::os_string_from_encoded;
use disk_core::ports::{AccessHint, Capabilities, EntryError, EntryErrorKind, FileId, FsToken};
use disk_core::snapshot::{
    FsInfo, NodeFlags, NodeId, NodeKind, NodeSpec, ScanWarning, SideTable, Snapshot,
    SnapshotBuilder,
};
use proptest::prelude::*;
use tempfile::TempDir;

use super::{
    FORMAT_VERSION, HEADER_LEN, MAGIC, PersistError, SavedSnapshotV1, decode, encode, load, save,
};

proptest! {
    /// SAVE-001: save → load preserves every stored field.
    #[test]
    fn random_snapshot_round_trips(snapshot in arb_snapshot()) {
        let bytes = encode(&snapshot).unwrap();
        let loaded = decode(&bytes).unwrap();

        prop_assert!(snapshot.same_content_as(&loaded));
        prop_assert_eq!(snapshot.reference_time(), loaded.reference_time());
        prop_assert_eq!(snapshot.summary().elapsed, loaded.summary().elapsed);
        prop_assert_eq!(
            snapshot.summary().allocated_unknown,
            loaded.summary().allocated_unknown,
        );
        prop_assert_eq!(
            snapshot.summary().incomplete,
            loaded.summary().incomplete,
        );

        // Re-encoding the loaded snapshot reproduces the exact file.
        prop_assert_eq!(encode(&loaded).unwrap(), bytes);
    }

    /// SAVE-001: arbitrary bytes never panic the loader.
    #[test]
    fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
        let _ = decode(&bytes);
    }
}

/// Builds one fixed multi-node snapshot with side tables and warnings.
fn sample() -> Snapshot {
    let input = [
        input(0, b"root", 0, NodeKind::Dir),
        input(1, b"alpha", NodeFlags::INCOMPLETE.bits(), NodeKind::Dir),
        input(2, b"one.txt", 0, NodeKind::File),
        input(3, b"link", 0, NodeKind::Symlink),
        input(4, b"special", 0, NodeKind::Special),
    ];
    build(&input, 0x5EED, Capabilities::default())
}

fn input(depth: usize, name: &[u8], flags: u16, kind: NodeKind) -> NodeInput {
    NodeInput {
        depth,
        name: name.to_vec(),
        flags,
        kind: kind_code(kind),
        error: false,
        mtime: false,
        mtime_secs: 0,
        mtime_nanos: 0,
        seed: u64::try_from(depth).unwrap_or(0).wrapping_mul(97),
    }
}

#[test]
fn header_layout_and_zstd_level_are_exact() {
    let snapshot = sample();
    let bytes = encode(&snapshot).unwrap();

    assert_eq!(bytes.get(..MAGIC.len()), Some(MAGIC.as_slice()));
    assert_eq!(
        u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
        FORMAT_VERSION
    );
    assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 0);
    assert!(bytes.len() > HEADER_LEN, "the file must carry a payload");

    let payload = zstd::stream::decode_all(&bytes[HEADER_LEN..]).unwrap();
    assert_ne!(payload, [] as [u8; 0]);
    // Level 3 recompression of the same bytes is byte-identical.
    let level_three = zstd::stream::encode_all(payload.as_slice(), 3).unwrap();
    assert_eq!(&bytes[HEADER_LEN..], level_three.as_slice());

    // The payload is exactly one postcard value with no trailing bytes.
    let (_, rest) = postcard::take_from_bytes::<SavedSnapshotV1>(&payload).unwrap();
    assert_eq!(rest, [] as [u8; 0]);
}

#[test]
fn non_utf8_names_and_paths_round_trip_byte_exactly() {
    let mut input = sample_input();
    input[0].name = b"/scan/\xFF\xFE".to_vec();
    input[1].name = b"\xFEbad\xFF".to_vec();
    let snapshot = build(&input, 7, Capabilities::default());

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("non-utf8.dascan");
    save(&path, &snapshot).unwrap();
    let loaded = load(&path).unwrap();

    assert!(snapshot.same_content_as(&loaded));
    assert_eq!(
        loaded.root_path().as_os_str().as_encoded_bytes(),
        snapshot.root_path().as_os_str().as_encoded_bytes(),
    );
    let child = NodeId::from_index(1);
    assert_eq!(loaded.name_bytes(child), Some(&b"\xFEbad\xFF"[..]));
    assert_eq!(
        loaded.path(child).unwrap().as_os_str().as_encoded_bytes(),
        snapshot.path(child).unwrap().as_os_str().as_encoded_bytes(),
    );
    assert_eq!(
        loaded.fs()[0].mount_point.as_os_str().as_encoded_bytes(),
        snapshot.fs()[0].mount_point.as_os_str().as_encoded_bytes(),
    );
}

#[test]
fn truncated_files_are_corrupt() {
    let bytes = encode(&sample()).unwrap();
    for end in 0..HEADER_LEN {
        assert!(
            matches!(decode(&bytes[..end]), Err(PersistError::Corrupt(_))),
            "a {end}-byte file must be rejected",
        );
    }
    // Exactly the header, no payload.
    assert!(matches!(
        decode(&bytes[..HEADER_LEN]),
        Err(PersistError::Corrupt(_))
    ));
    // A cut inside the compressed frame.
    assert!(matches!(
        decode(&bytes[..bytes.len() - 1]),
        Err(PersistError::Corrupt(_))
    ));
}

#[test]
fn wrong_magic_flags_and_version_are_reported() {
    let bytes = encode(&sample()).unwrap();

    let mut wrong_magic = bytes.clone();
    wrong_magic[0] = b'X';
    assert!(matches!(
        decode(&wrong_magic),
        Err(PersistError::Corrupt(_))
    ));

    let mut wrong_flags = bytes.clone();
    wrong_flags[12] = 1;
    assert!(matches!(
        decode(&wrong_flags),
        Err(PersistError::Corrupt(_))
    ));

    let mut newer = bytes.clone();
    newer[8..12].copy_from_slice(&2_u32.to_le_bytes());
    assert!(matches!(
        decode(&newer),
        Err(PersistError::UnsupportedVersion(2))
    ));

    let mut older = bytes;
    older[8..12].copy_from_slice(&0_u32.to_le_bytes());
    assert!(matches!(decode(&older), Err(PersistError::Corrupt(_))));
}

#[test]
fn flipped_compressed_bytes_are_corrupt() {
    let mut bytes = encode(&sample()).unwrap();
    bytes[HEADER_LEN] ^= 0xFF;
    assert!(matches!(decode(&bytes), Err(PersistError::Corrupt(_))));
}

#[test]
fn trailing_payload_bytes_are_corrupt() {
    let bytes = encode(&sample()).unwrap();
    let mut payload = zstd::stream::decode_all(&bytes[HEADER_LEN..]).unwrap();
    payload.push(0);
    let compressed = zstd::stream::encode_all(payload.as_slice(), 3).unwrap();
    let file = file_bytes(&compressed);
    assert!(matches!(decode(&file), Err(PersistError::Corrupt(_))));
}

#[test]
fn invalid_invariants_are_corrupt() {
    // Bad subtree length.
    let mut saved = SavedSnapshotV1::from_snapshot(&sample()).unwrap();
    saved.nodes[0].subtree_len = 0;
    assert!(matches!(
        decode(&file_from_saved(&saved)),
        Err(PersistError::Corrupt(_))
    ));

    // Unknown flag bits.
    let mut saved = SavedSnapshotV1::from_snapshot(&sample()).unwrap();
    saved.nodes[0].flags |= 1 << 15;
    assert!(matches!(
        decode(&file_from_saved(&saved)),
        Err(PersistError::Corrupt(_))
    ));

    // A summary that disagrees with the rebuilt tree.
    let mut saved = SavedSnapshotV1::from_snapshot(&sample()).unwrap();
    saved.summary.files = saved.summary.files.saturating_add(1);
    assert!(matches!(
        decode(&file_from_saved(&saved)),
        Err(PersistError::Corrupt(_))
    ));

    // A side table with a node id outside the snapshot.
    let mut saved = SavedSnapshotV1::from_snapshot(&sample()).unwrap();
    saved.errors.push((
        99,
        super::SavedError {
            kind: super::SavedErrorKind::NotFound,
            os_code: None,
        },
    ));
    assert!(matches!(
        decode(&file_from_saved(&saved)),
        Err(PersistError::Corrupt(_))
    ));

    // A filesystem row that does not index the filesystem list.
    let mut saved = SavedSnapshotV1::from_snapshot(&sample()).unwrap();
    saved.filesystems[0].1 = 99;
    assert!(matches!(
        decode(&file_from_saved(&saved)),
        Err(PersistError::Corrupt(_))
    ));

    // A nanosecond field that `Duration::new` would carry or panic on.
    let mut saved = SavedSnapshotV1::from_snapshot(&sample()).unwrap();
    saved.reference_time.nanos = 1_000_000_000;
    assert!(matches!(
        decode(&file_from_saved(&saved)),
        Err(PersistError::Corrupt(_))
    ));

    // A timestamp beyond the platform clock range.
    let mut saved = SavedSnapshotV1::from_snapshot(&sample()).unwrap();
    saved.reference_time.seconds = u64::MAX;
    assert!(matches!(
        decode(&file_from_saved(&saved)),
        Err(PersistError::Corrupt(_))
    ));

    // A summary duration with invalid nanoseconds.
    let mut saved = SavedSnapshotV1::from_snapshot(&sample()).unwrap();
    saved.summary.elapsed.nanos = 1_000_000_000;
    assert!(matches!(
        decode(&file_from_saved(&saved)),
        Err(PersistError::Corrupt(_))
    ));
}

#[test]
fn missing_file_is_an_io_error() {
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("missing.dascan");
    assert!(matches!(load(&missing), Err(PersistError::Io(_))));
    assert!(!Path::new(&missing).exists());
}

fn file_bytes(compressed: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER_LEN + compressed.len());
    bytes.extend_from_slice(&MAGIC);
    bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    bytes.extend_from_slice(&0_u32.to_le_bytes());
    bytes.extend_from_slice(compressed);
    bytes
}

fn file_from_saved(saved: &SavedSnapshotV1) -> Vec<u8> {
    let payload = postcard::to_allocvec(saved).unwrap();
    let compressed = zstd::stream::encode_all(payload.as_slice(), 3).unwrap();
    file_bytes(&compressed)
}

fn sample_input() -> Vec<NodeInput> {
    vec![
        input(0, b"/scan", 0, NodeKind::Dir),
        input(1, b"alpha", NodeFlags::INCOMPLETE.bits(), NodeKind::Dir),
        input(2, b"one.txt", 0, NodeKind::File),
        input(3, b"link", 0, NodeKind::Symlink),
        input(4, b"special", 0, NodeKind::Special),
    ]
}

/// Raw material for one generated node.
#[derive(Debug, Clone)]
struct NodeInput {
    depth: usize,
    name: Vec<u8>,
    flags: u16,
    kind: u8,
    error: bool,
    mtime: bool,
    mtime_secs: i64,
    mtime_nanos: u32,
    seed: u64,
}

fn arb_node_input() -> impl Strategy<Value = NodeInput> {
    (
        0_usize..8,
        prop::collection::vec(any::<u8>(), 0..8),
        any::<u16>(),
        0_u8..4,
        any::<bool>(),
        any::<bool>(),
        any::<i64>(),
        any::<u32>(),
        any::<u64>(),
    )
        .prop_map(
            |(depth, name, flags, kind, error, mtime, mtime_secs, mtime_nanos, seed)| NodeInput {
                depth,
                name,
                flags,
                kind,
                error,
                mtime,
                mtime_secs,
                mtime_nanos,
                seed,
            },
        )
}

fn arb_snapshot() -> impl Strategy<Value = Snapshot> {
    (
        prop::collection::vec(arb_node_input(), 1..40),
        any::<u64>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(input, seed, birth_time, allocated_size, mount_identity, dataless_detection)| {
                build(
                    &input,
                    seed,
                    Capabilities {
                        birth_time,
                        allocated_size,
                        mount_identity,
                        dataless_detection,
                    },
                )
            },
        )
}

const fn kind_code(kind: NodeKind) -> u8 {
    match kind {
        NodeKind::File => 0,
        NodeKind::Dir => 1,
        NodeKind::Symlink => 2,
        NodeKind::Special => 3,
    }
}

const fn kind_from_code(code: u8) -> NodeKind {
    match code {
        0 => NodeKind::File,
        1 => NodeKind::Dir,
        2 => NodeKind::Symlink,
        _ => NodeKind::Special,
    }
}

/// A `SystemTime` from whole seconds relative to the epoch and nanoseconds.
fn system_time(secs: i64, nanos: u32) -> SystemTime {
    let duration = Duration::new(secs.unsigned_abs(), nanos % 1_000_000_000);
    if secs >= 0 {
        UNIX_EPOCH.checked_add(duration).unwrap_or(UNIX_EPOCH)
    } else {
        UNIX_EPOCH.checked_sub(duration).unwrap_or(UNIX_EPOCH)
    }
}

fn path_from(bytes: &[u8]) -> PathBuf {
    PathBuf::from(os_string_from_encoded(bytes))
}

fn error_kind(seed: u64) -> EntryErrorKind {
    match seed % 7 {
        0 => EntryErrorKind::PermissionDenied(None),
        1 => EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions)),
        2 => EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection)),
        3 => EntryErrorKind::NotFound,
        4 => EntryErrorKind::Io,
        5 => EntryErrorKind::BrokenSymlink,
        _ => EntryErrorKind::MetadataUnavailable,
    }
}

fn age_hist(seed: u64) -> AgeHist {
    let mut hist = AgeHist::new();
    for bucket in 0..BUCKET_COUNT {
        let shift = u32::try_from(bucket).unwrap_or(0) % 32;
        hist.alloc[bucket] = seed.rotate_left(shift) % 1_000_000;
        hist.files[bucket] = u32::try_from((seed >> shift) % 1000).unwrap_or(0);
    }
    hist.unknown_alloc = seed % 4096;
    hist.unknown_files = u32::try_from((seed >> 7) % 100).unwrap_or(0);
    hist.future_files = u32::try_from((seed >> 13) % 10).unwrap_or(0);
    hist.age_weighted = u128::from(seed)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15_9E37_79B9_7F4A_7C15)
        .rotate_left(u32::try_from(seed % 128).unwrap_or(0));
    hist
}

/// Builds a valid snapshot from generated input.
fn build(input: &[NodeInput], seed: u64, capabilities: Capabilities) -> Snapshot {
    let count = input.len();
    let mut depths = vec![0_usize; count];
    let mut previous = 0_usize;
    for index in 1..count {
        depths[index] = input[index].depth.min(previous + 1).max(1);
        previous = depths[index];
    }

    let mut parents: Vec<Option<usize>> = vec![None; count];
    let mut path: Vec<usize> = vec![0];
    for index in 1..count {
        let depth = depths[index];
        path.truncate(depth);
        parents[index] = path.last().copied();
        path.push(index);
    }

    let kinds: Vec<NodeKind> = input.iter().map(|node| kind_from_code(node.kind)).collect();
    // Random flag bits, excluding the hard-link bit we assign deliberately.
    let mut flags: Vec<NodeFlags> = input
        .iter()
        .map(|node| {
            NodeFlags::from_bits(
                node.flags & NodeFlags::ALL.bits() & !NodeFlags::HARDLINK_SECONDARY.bits(),
            )
        })
        .collect();

    let mut errors: Vec<Option<EntryErrorKind>> = vec![None; count];
    let mut error_rows: Vec<(NodeId, EntryError)> = Vec::new();
    for (index, node) in input.iter().enumerate() {
        if node.error {
            let kind = error_kind(node.seed);
            errors[index] = Some(kind);
            flags[index].insert(NodeFlags::INCOMPLETE);
            error_rows.push((
                NodeId::from_index(u32::try_from(index).unwrap()),
                EntryError {
                    kind,
                    os_code: Some(i32::try_from(node.seed % 100).unwrap_or(0) - 50),
                },
            ));
        }
    }

    // One canonical/secondary hard-link pair, if there are two files.
    let files: Vec<usize> = (0..count)
        .filter(|&index| kinds[index] == NodeKind::File)
        .collect();
    let hardlink_pair = files
        .first()
        .zip(files.last())
        .filter(|(canonical, secondary)| canonical != secondary);
    if let Some((&canonical, &secondary)) = hardlink_pair {
        flags[secondary].insert(NodeFlags::HARDLINK_SECONDARY);
        let _ = canonical;
    }

    let mut alloc_total: Vec<u64> = input.iter().map(|node| node.seed % 4096).collect();
    let mut apparent_total: Vec<u64> = input.iter().map(|node| (node.seed >> 8) % 8192).collect();
    let mut files_count: Vec<u32> = kinds
        .iter()
        .map(|kind| u32::from(*kind != NodeKind::Dir))
        .collect();
    let mut dirs_count: Vec<u32> = kinds
        .iter()
        .map(|kind| u32::from(*kind == NodeKind::Dir))
        .collect();
    let mut inodes_count: Vec<u32> = kinds
        .iter()
        .map(|kind| u32::from(*kind == NodeKind::File))
        .collect();
    if let Some((_, &secondary)) = hardlink_pair {
        inodes_count[secondary] = 0;
    }

    let mut subtree_len: Vec<u32> = vec![1; count];
    for index in (1..count).rev() {
        let Some(parent) = parents[index] else {
            continue;
        };
        subtree_len[parent] = subtree_len[parent].saturating_add(subtree_len[index]);
        alloc_total[parent] = alloc_total[parent].saturating_add(alloc_total[index]);
        apparent_total[parent] = apparent_total[parent].saturating_add(apparent_total[index]);
        files_count[parent] = files_count[parent].saturating_add(files_count[index]);
        dirs_count[parent] = dirs_count[parent].saturating_add(dirs_count[index]);
        inodes_count[parent] = inodes_count[parent].saturating_add(inodes_count[index]);
        if flags[index].intersects(NodeFlags::INCOMPLETE) {
            flags[parent].insert(NodeFlags::INCOMPLETE);
        }
        if flags[index].intersects(NodeFlags::ALLOC_UNKNOWN) {
            flags[parent].insert(NodeFlags::ALLOC_UNKNOWN);
        }
    }

    let root_path = {
        let mut bytes = vec![b'/'];
        bytes.extend_from_slice(&input[0].name);
        path_from(&bytes)
    };
    let reference_time = system_time(input[0].mtime_secs, input[0].mtime_nanos);
    let mut builder = SnapshotBuilder::new(root_path, reference_time, capabilities);
    let name_bytes: usize = input.iter().map(|node| node.name.len()).sum();
    builder.reserve(count, name_bytes);
    let mut ids = Vec::with_capacity(count);
    for index in 0..count {
        let spec = NodeSpec {
            parent: parents[index].map(|parent| NodeId::from_index(u32::try_from(parent).unwrap())),
            subtree_len: subtree_len[index],
            kind: kinds[index],
            flags: flags[index],
            error: errors[index],
            mtime: input[index]
                .mtime
                .then(|| system_time(input[index].mtime_secs, input[index].mtime_nanos)),
            alloc_total: alloc_total[index],
            apparent_total: apparent_total[index],
            files: files_count[index],
            dirs: dirs_count[index],
            inodes: inodes_count[index],
        };
        ids.push(builder.push_node_encoded(&input[index].name, spec).unwrap());
    }

    let symlinks = ids
        .iter()
        .zip(&kinds)
        .enumerate()
        .filter(|(_, (_, kind))| **kind == NodeKind::Symlink)
        .map(|(index, (id, _))| {
            let target = if index % 3 == 0 {
                Err(EntryError {
                    kind: EntryErrorKind::BrokenSymlink,
                    os_code: Some(2),
                })
            } else {
                let mut bytes = input[index].name.clone();
                bytes.push(0xFF);
                Ok(path_from(&bytes))
            };
            (*id, target)
        })
        .collect();
    builder.set_symlinks(SideTable::from_rows(symlinks));
    builder.set_errors(SideTable::from_rows(error_rows));

    let hardlinks: Vec<(NodeId, NodeId)> = hardlink_pair
        .map(|(&canonical, &secondary)| {
            (
                ids[secondary],
                NodeId::from_index(u32::try_from(canonical).unwrap()),
            )
        })
        .into_iter()
        .collect();
    builder.set_hardlinks(SideTable::from_rows(hardlinks));

    let file_id_rows: Vec<(NodeId, FileId)> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let canonical = hardlink_pair
                .filter(|(_, secondary)| **secondary == index)
                .map_or(index, |(&canonical, _)| canonical);
            (
                *id,
                FileId::new(seed % 3 + 1, seed ^ u64::try_from(canonical).unwrap_or(0)),
            )
        })
        .collect();
    builder.set_file_ids(SideTable::from_rows(file_id_rows));

    let dir_age: Vec<(NodeId, AgeHist)> = ids
        .iter()
        .zip(&kinds)
        .zip(input)
        .enumerate()
        .filter(|(_, ((_, kind), _))| **kind == NodeKind::Dir)
        .map(|(index, ((id, _), node))| (*id, age_hist(node.seed ^ seed ^ index as u64)))
        .collect();
    builder.set_dir_age(SideTable::from_rows(dir_age));

    let fs_count = usize::try_from(seed % 2).unwrap_or(0) + 1;
    let fs: Vec<FsInfo> = (0..fs_count)
        .map(|index| {
            let mut mount = vec![b'/'];
            mount.extend_from_slice(&input[index % count].name);
            let fs_type = match index % 2 {
                0 => b"ext4".to_vec(),
                _ => vec![b'x', b'f', b's', 0xFF],
            };
            FsInfo {
                token: FsToken::new(seed ^ u64::try_from(index).unwrap_or(0)),
                mount_point: path_from(&mount),
                fs_type: os_string_from_encoded(&fs_type),
            }
        })
        .collect();
    builder.set_fs(fs.clone());
    let filesystems: Vec<(NodeId, u32)> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let slot = usize::try_from(seed % 1024).unwrap_or(0) + index;
            (*id, u32::try_from(slot % fs.len()).unwrap_or(0))
        })
        .collect();
    builder.set_filesystems(SideTable::from_rows(filesystems));

    builder.set_elapsed(Duration::new(
        seed % 10_000,
        u32::try_from(seed >> 32).unwrap_or(0) % 1_000_000_000,
    ));
    builder.set_warnings(vec![
        ScanWarning::EntryVanished {
            path: path_from(&[b'/', b'v', 0xFF]),
            kind: EntryErrorKind::NotFound,
        },
        ScanWarning::MissingFileId {
            path: path_from(&[b'/', b'h', 0xFE]),
            link_count: seed % 10 + 2,
        },
        ScanWarning::UnknownMount {
            path: path_from(&[b'/', b'm', 0xFD]),
        },
    ]);

    builder.build().unwrap()
}
