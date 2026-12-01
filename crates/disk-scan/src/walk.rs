//! The parallel walker (ADR-0002): one rayon task per directory.
//!
//! The walk only collects raw records. Everything that must not depend on
//! scheduling (hard-link attribution, aggregation, ordering) happens later in
//! [`finalize`](crate::finalize).

#![expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with `unreachable_pub`: items are shared inside the crate only"
)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

use disk_core::ports::{
    DirReader, EntryError, EntryErrorKind, EntryKind, FileId, FsToken, MountClass, MountInfo,
    MountToken, RawEntry, RawMeta,
};
use disk_core::snapshot::NodeFlags;

use crate::config::{CancelToken, MountPolicy, ScanConfig};
use crate::event::ScanWarning;
use crate::progress::{Shared, lock};
use crate::to_u32;

/// Cancellation is polled every this many entries (ADR-0002).
const CANCEL_STRIDE: usize = 256;

/// Raw record of one entry.
#[derive(Debug)]
pub(crate) struct Rec {
    pub name: OsString,
    pub kind: EntryKind,
    pub flags: NodeFlags,
    pub error: Option<EntryError>,
    pub mtime: Option<SystemTime>,
    pub own_apparent: u64,
    pub own_allocated: Option<u64>,
    /// Identity of the entry, if the platform reported one (METR-010).
    pub file_id: Option<FileId>,
    /// Mount the entry lives on, if its metadata was read.
    pub mount: Option<MountToken>,
    /// Whether metadata was available: only then does the entry carry bytes
    /// and count as a unique inode (METR-012).
    pub meta_known: bool,
    pub symlink: Option<Box<Result<PathBuf, EntryError>>>,
    /// Id of the directory record when the entry is a directory that was
    /// descended into (or whose opening failed).
    pub child: Option<u32>,
}

/// A hard-link candidate inside one directory record.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LinkRec {
    /// Position in `DirRecord::entries`.
    pub idx: u32,
    pub file_id: FileId,
    pub link_count: u64,
}

/// What one directory task found.
#[derive(Debug)]
pub(crate) struct DirRecord {
    pub id: u32,
    pub entries: Vec<Rec>,
    /// Ascending by `idx`.
    pub links: Vec<LinkRec>,
    /// The directory could not be opened or listed.
    pub error: Option<EntryError>,
}

/// Immutable context of one walk plus the sinks tasks write to.
pub(crate) struct Walk<'a, R: DirReader> {
    pub reader: &'a R,
    pub config: &'a ScanConfig,
    pub cancel: &'a CancelToken,
    pub shared: &'a Shared,
    pub root_mount: MountToken,
    root_fs: Option<FsToken>,
    mounts: HashMap<MountToken, &'a MountInfo>,
    next_id: AtomicU32,
    shards: Vec<Mutex<Vec<DirRecord>>>,
}

/// Fills the own-size fields of a record from metadata.
fn fill_own(rec: &mut Rec, meta: &RawMeta) {
    rec.mtime = meta.mtime;
    rec.own_apparent = meta.apparent;
    rec.own_allocated = meta.allocated;
    rec.file_id = meta.file_id;
    rec.mount = Some(meta.mount);
    rec.meta_known = true;
    if meta.flags.dataless {
        rec.flags |= NodeFlags::DATALESS;
    }
}

const fn is_vanish(kind: EntryErrorKind) -> bool {
    matches!(
        kind,
        EntryErrorKind::NotFound | EntryErrorKind::ChangedDuringScan
    )
}

impl<'a, R: DirReader> Walk<'a, R> {
    pub(crate) fn new(
        reader: &'a R,
        mounts: &'a [MountInfo],
        config: &'a ScanConfig,
        cancel: &'a CancelToken,
        shared: &'a Shared,
        root_mount: MountToken,
    ) -> Self {
        let mounts: HashMap<MountToken, &MountInfo> = mounts.iter().map(|m| (m.token, m)).collect();
        let root_fs = mounts.get(&root_mount).map(|m| m.filesystem);
        Self {
            reader,
            config,
            cancel,
            shared,
            root_mount,
            root_fs,
            mounts,
            next_id: AtomicU32::new(1),
            shards: (0..config.workers.get())
                .map(|_| Mutex::new(Vec::new()))
                .collect(),
        }
    }

    /// Builds the record of the scan root.
    pub(crate) fn root_rec(&self, raw: RawEntry, has_dir: bool) -> Rec {
        let mut rec = new_rec(raw.name, raw.kind);
        match &raw.meta {
            Ok(meta) => {
                fill_own(&mut rec, meta);
                self.count_meta(meta);
                self.record_symlink(&mut rec, meta);
            }
            Err(e) => {
                rec.error = Some(e.clone());
                rec.flags |= NodeFlags::INCOMPLETE;
            }
        }
        if raw.kind == EntryKind::Dir {
            self.shared.dirs.fetch_add(1, Ordering::Relaxed);
            if has_dir && !rec.flags.contains(NodeFlags::DATALESS) {
                rec.child = Some(0);
            } else if !has_dir {
                rec.flags |= NodeFlags::INCOMPLETE;
            }
        } else {
            self.shared.files.fetch_add(1, Ordering::Relaxed);
        }
        rec
    }

    /// Collects all directory records, indexed by id. `None` slots never
    /// happen for a complete walk.
    pub(crate) fn into_records(self) -> Vec<Option<DirRecord>> {
        let total = self.next_id.load(Ordering::Relaxed) as usize;
        let mut out: Vec<Option<DirRecord>> = Vec::new();
        out.resize_with(total, || None);
        for shard in self.shards {
            let list = shard
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for rec in list {
                let id = rec.id as usize;
                if let Some(slot) = out.get_mut(id) {
                    *slot = Some(rec);
                }
            }
        }
        out
    }

    fn push_record(&self, rec: DirRecord) {
        let shard = rayon::current_thread_index().unwrap_or(0) % self.shards.len().max(1);
        if let Some(m) = self.shards.get(shard) {
            lock(m).push(rec);
        }
    }

    fn count_meta(&self, meta: &RawMeta) {
        self.shared
            .apparent
            .fetch_add(meta.apparent, Ordering::Relaxed);
        if let Some(a) = meta.allocated {
            self.shared.allocated.fetch_add(a, Ordering::Relaxed);
        }
    }

    fn record_symlink(&self, rec: &mut Rec, meta: &RawMeta) {
        let Some(info) = &meta.symlink else {
            return;
        };
        if info.target_exists == Some(false) {
            rec.flags |= NodeFlags::BROKEN_SYMLINK;
            rec.error = Some(EntryError {
                kind: EntryErrorKind::BrokenSymlink,
                os_code: None,
            });
            self.shared.errors.fetch_add(1, Ordering::Relaxed);
        } else if let Err(e) = &info.target {
            rec.error = Some(e.clone());
            self.shared.errors.fetch_add(1, Ordering::Relaxed);
        }
        rec.symlink = Some(Box::new(info.target.clone()));
    }

    /// Why a directory with this metadata must not be entered, if so.
    fn skip_flag(&self, meta: &RawMeta, path: &dyn Fn() -> PathBuf) -> Option<NodeFlags> {
        if meta.flags.automount {
            return Some(NodeFlags::AUTOMOUNT);
        }
        if meta.flags.volume_alias {
            return Some(NodeFlags::MOUNT_BOUNDARY);
        }
        if meta.mount == self.root_mount {
            return None;
        }
        let info = self.mounts.get(&meta.mount);
        match info.map(|i| i.class) {
            Some(MountClass::Automount) => return Some(NodeFlags::AUTOMOUNT),
            Some(MountClass::Pseudo) if !self.config.include_pseudo => {
                return Some(NodeFlags::PSEUDO_SKIPPED);
            }
            _ => {}
        }
        match self.config.mount_policy {
            MountPolicy::CrossAll => None,
            MountPolicy::StayOnMount => Some(NodeFlags::MOUNT_BOUNDARY),
            MountPolicy::StayOnFilesystem => {
                let fs = info.map(|i| i.filesystem);
                if let (Some(a), Some(b)) = (fs, self.root_fs) {
                    if a == b {
                        return None;
                    }
                } else {
                    self.shared.warn(ScanWarning::UnknownMount { path: path() });
                }
                Some(NodeFlags::MOUNT_BOUNDARY)
            }
        }
    }

    fn note_vanished(&self, kind: EntryErrorKind, path: PathBuf) {
        if is_vanish(kind) {
            self.shared.warn(ScanWarning::EntryVanished { path, kind });
        }
    }
}

const fn new_rec(name: OsString, kind: EntryKind) -> Rec {
    Rec {
        name,
        kind,
        flags: NodeFlags::EMPTY,
        error: None,
        mtime: None,
        own_apparent: 0,
        own_allocated: None,
        file_id: None,
        mount: None,
        meta_known: false,
        symlink: None,
        child: None,
    }
}

/// The directory a task is reading.
struct DirCtx<'d, D> {
    dir: &'d D,
    path: &'d Path,
    /// Path relative to the scan root, `/`-joined (only maintained when path
    /// exclusion patterns exist).
    rel: &'d [u8],
}

/// What a directory task has collected so far.
#[derive(Default)]
struct DirState {
    recs: Vec<Rec>,
    links: Vec<LinkRec>,
    /// Relative path of the entry being examined (path patterns only).
    scratch: Vec<u8>,
}

impl<R: DirReader> Walk<'_, R> {
    /// Examines one listed entry, records it, and spawns a task if it is a
    /// directory that must be entered.
    fn examine<'scope>(
        &'scope self,
        scope: &rayon::Scope<'scope>,
        ctx: &DirCtx<'_, R::Dir>,
        st: &mut DirState,
        raw: RawEntry,
    ) {
        let RawEntry { name, kind, meta } = raw;
        let mut rec = new_rec(name, kind);
        let exclusions = &self.config.exclusions;
        if exclusions.has_path_patterns() {
            st.scratch.clear();
            st.scratch.extend_from_slice(ctx.rel);
            if !st.scratch.is_empty() {
                st.scratch.push(b'/');
            }
            st.scratch.extend_from_slice(rec.name.as_encoded_bytes());
        }
        if !exclusions.is_empty() && exclusions.is_excluded(&rec.name, &st.scratch) {
            rec.flags |= NodeFlags::EXCLUDED;
            if let Ok(m) = &meta {
                fill_own(&mut rec, m);
            }
            st.recs.push(rec);
            return;
        }

        let is_dir = kind == EntryKind::Dir;
        match meta {
            Err(e) => {
                self.shared.errors.fetch_add(1, Ordering::Relaxed);
                self.note_vanished(e.kind, ctx.path.join(&rec.name));
                rec.flags |= NodeFlags::INCOMPLETE;
                rec.error = Some(e);
                self.count_entry(is_dir);
            }
            Ok(m) => {
                fill_own(&mut rec, &m);
                if is_dir {
                    let skip = self.skip_flag(&m, &|| ctx.path.join(&rec.name));
                    if let Some(flag) = skip {
                        rec.flags |= flag;
                        st.recs.push(rec);
                        return;
                    }
                    self.count_entry(true);
                    self.count_meta(&m);
                    if m.flags.dataless {
                        // MAC-003: recorded and its own size counted, but the
                        // contents are not on this device; never list it.
                        st.recs.push(rec);
                        return;
                    }
                    self.descend(scope, ctx, st, &mut rec);
                } else {
                    self.count_entry(false);
                    self.record_symlink(&mut rec, &m);
                    self.note_links(&rec, &m, ctx, st);
                    self.count_meta(&m);
                }
            }
        }
        st.recs.push(rec);
    }

    fn count_entry(&self, is_dir: bool) {
        let counter = if is_dir {
            &self.shared.dirs
        } else {
            &self.shared.files
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// Remembers hard-link candidates (ADR-0006).
    fn note_links(&self, rec: &Rec, m: &RawMeta, ctx: &DirCtx<'_, R::Dir>, st: &mut DirState) {
        match (m.link_count, m.file_id) {
            (Some(n), Some(file_id)) if n > 1 => st.links.push(LinkRec {
                idx: to_u32(st.recs.len()),
                file_id,
                link_count: n,
            }),
            (Some(n), None) if n > 1 => self.shared.warn(ScanWarning::MissingFileId {
                path: ctx.path.join(&rec.name),
                link_count: n,
            }),
            _ => {}
        }
    }

    /// Opens a child directory and spawns its task; an open failure becomes
    /// the record of that directory.
    fn descend<'scope>(
        &'scope self,
        scope: &rayon::Scope<'scope>,
        ctx: &DirCtx<'_, R::Dir>,
        st: &DirState,
        rec: &mut Rec,
    ) {
        let child_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        rec.child = Some(child_id);
        match self.reader.open_child(ctx.dir, &rec.name) {
            Ok(handle) => {
                let child_path = ctx.path.join(&rec.name);
                let child_rel = if self.config.exclusions.has_path_patterns() {
                    st.scratch.clone()
                } else {
                    Vec::new()
                };
                scope.spawn(move |s| {
                    walk_dir(self, s, child_id, &handle, &child_path, &child_rel);
                });
            }
            Err(e) => {
                self.shared.errors.fetch_add(1, Ordering::Relaxed);
                self.note_vanished(e.kind, ctx.path.join(&rec.name));
                self.push_record(DirRecord {
                    id: child_id,
                    entries: Vec::new(),
                    links: Vec::new(),
                    error: Some(e),
                });
            }
        }
    }
}

/// Walks one directory and spawns a task per child directory.
pub(crate) fn walk_dir<'scope, 'a: 'scope, R: DirReader + 'a>(
    w: &'scope Walk<'a, R>,
    scope: &rayon::Scope<'scope>,
    id: u32,
    dir: &R::Dir,
    path: &Path,
    rel: &[u8],
) {
    if w.cancel.is_cancelled() {
        return;
    }
    if let Ok(mut cur) = w.shared.current.try_lock() {
        path.clone_into(&mut cur);
    }
    let entries = match w.reader.read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            w.shared.errors.fetch_add(1, Ordering::Relaxed);
            w.note_vanished(e.kind, path.to_path_buf());
            w.push_record(DirRecord {
                id,
                entries: Vec::new(),
                links: Vec::new(),
                error: Some(e),
            });
            return;
        }
    };
    let ctx = DirCtx { dir, path, rel };
    let mut st = DirState {
        recs: Vec::with_capacity(entries.len()),
        ..DirState::default()
    };
    for (i, raw) in entries.into_iter().enumerate() {
        if i % CANCEL_STRIDE == 0 && w.cancel.is_cancelled() {
            return;
        }
        w.examine(scope, &ctx, &mut st, raw);
    }
    w.push_record(DirRecord {
        id,
        entries: st.recs,
        links: st.links,
        error: None,
    });
}

/// Runs the walk on the dedicated pool. Returns the records, or `None` if
/// the scan was cancelled.
pub(crate) fn run<R: DirReader>(
    walk: Walk<'_, R>,
    pool: &rayon::ThreadPool,
    root_dir: R::Dir,
    root_path: &Path,
) -> Option<Vec<Option<DirRecord>>> {
    let w = &walk;
    pool.scope(|s| {
        let path = root_path.to_path_buf();
        s.spawn(move |s| walk_dir(w, s, 0, &root_dir, &path, &[]));
    });
    if walk.cancel.is_cancelled() {
        return None;
    }
    Some(walk.into_records())
}
