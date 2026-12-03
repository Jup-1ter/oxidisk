//! Name storage: one byte arena for many names (ADR-0004).
//!
//! Names are stored as the output of [`OsStr::as_encoded_bytes`], back to
//! back in one buffer, with one end offset per name. Compared with an
//! `OsString` per node this removes one heap allocation and 24 bytes per
//! name.
//!
//! This module holds the only `unsafe` code outside the platform crates
//! (AGENTS.md exception). Soundness rests on one invariant that the type
//! enforces: every stored slice is exactly one whole name that was produced
//! by `as_encoded_bytes` (or copied whole from another arena), never a
//! fragment. [`NameId`]s are indices, so an id from another arena can only
//! ever select a whole name of this arena.

use std::ffi::{OsStr, OsString};
use std::mem::size_of;

/// Index of a name inside a [`NameArena`] (insertion order, starting at 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NameId(u32);

impl NameId {
    /// Position of the name in insertion order.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// The arena cannot hold more names or bytes (limit: `u32::MAX` of each).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("name arena is full")]
pub struct ArenaFull;

/// Append-only storage of names. See the [module documentation](self).
#[derive(Debug, Clone, Default)]
pub struct NameArena {
    bytes: Vec<u8>,
    /// `ends[i]` is the end offset of name `i`; its start is `ends[i - 1]` (or 0).
    ends: Vec<u32>,
}

impl NameArena {
    /// Creates an empty arena.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            ends: Vec::new(),
        }
    }

    /// Creates an arena with room for `names` names and `bytes` bytes.
    #[must_use]
    pub fn with_capacity(names: usize, bytes: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(bytes),
            ends: Vec::with_capacity(names),
        }
    }

    /// Number of stored names.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.ends.len()
    }

    /// Whether the arena holds no names.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Total bytes stored.
    #[must_use]
    pub const fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    /// Heap bytes held by the arena (capacity, not length).
    #[expect(
        clippy::missing_const_for_fn,
        reason = "`Vec::capacity` is not a const fn"
    )]
    pub(crate) fn memory_usage(&self) -> usize {
        self.bytes.capacity() + self.ends.capacity() * size_of::<u32>()
    }

    /// Reserves room for `names` more names and `bytes` more bytes.
    pub fn reserve(&mut self, names: usize, bytes: usize) {
        self.ends.reserve(names);
        self.bytes.reserve(bytes);
    }

    /// Appends a name.
    ///
    /// # Errors
    /// [`ArenaFull`] if the arena would exceed `u32::MAX` names or bytes.
    pub fn push(&mut self, name: &OsStr) -> Result<NameId, ArenaFull> {
        self.push_encoded(name.as_encoded_bytes())
    }

    /// Copies a name of another arena into this one. Returns `Ok(None)` if
    /// `id` is not a name of `src`.
    ///
    /// # Errors
    /// [`ArenaFull`] if this arena is full.
    pub fn push_from(&mut self, src: &Self, id: NameId) -> Result<Option<NameId>, ArenaFull> {
        src.encoded(id)
            .map_or(Ok(None), |bytes| self.push_encoded(bytes).map(Some))
    }

    /// Private: callers only pass whole encoded names.
    fn push_encoded(&mut self, bytes: &[u8]) -> Result<NameId, ArenaFull> {
        let id = u32::try_from(self.ends.len()).map_err(|_| ArenaFull)?;
        let end = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .and_then(|e| u32::try_from(e).ok())
            .ok_or(ArenaFull)?;
        self.bytes.extend_from_slice(bytes);
        self.ends.push(end);
        Ok(NameId(id))
    }

    /// The encoded bytes of a name (as returned by `OsStr::as_encoded_bytes`).
    #[must_use]
    pub fn encoded(&self, id: NameId) -> Option<&[u8]> {
        let end = *self.ends.get(id.index())? as usize;
        let start = match id.index().checked_sub(1) {
            Some(prev) => *self.ends.get(prev)? as usize,
            None => 0,
        };
        self.bytes.get(start..end)
    }

    /// The encoded bytes of the name at insertion position `index`.
    #[must_use]
    pub fn encoded_at(&self, index: usize) -> Option<&[u8]> {
        u32::try_from(index)
            .ok()
            .and_then(|i| self.encoded(NameId(i)))
    }

    /// The name at insertion position `index` as an [`OsStr`].
    #[must_use]
    pub fn get_at(&self, index: usize) -> Option<&OsStr> {
        self.encoded_at(index).map(os_str_from_encoded)
    }

    /// The name as an [`OsStr`], or `None` if `id` is not in this arena.
    #[must_use]
    pub fn get(&self, id: NameId) -> Option<&OsStr> {
        self.encoded(id).map(os_str_from_encoded)
    }
}

/// Rebuilds one `OsString` from bytes that were produced by
/// [`OsStr::as_encoded_bytes`].
///
/// The caller must only pass whole name or path bytes that originally came
/// from `as_encoded_bytes`; arbitrary bytes may not be valid for the platform.
/// `disk-persist` uses this for the names and paths of a validated `.dascan`
/// file (ADR-0012).
#[must_use]
pub fn os_string_from_encoded(bytes: &[u8]) -> OsString {
    os_str_from_encoded(bytes).to_os_string()
}

/// Reinterprets bytes that came from `OsStr::as_encoded_bytes` as an `OsStr`.
///
/// Private on purpose: it is only sound for whole names, a property that
/// [`NameArena`] guarantees and a bare byte slice cannot.
#[expect(
    unsafe_code,
    reason = "ADR-0004: single audited conversion for arena-stored names; no safe stable alternative without OS-specific traits"
)]
pub(crate) fn os_str_from_encoded(bytes: &[u8]) -> &OsStr {
    // SAFETY: `bytes` is a whole name that was produced by
    // `OsStr::as_encoded_bytes` in this process and stored unmodified:
    // `NameArena` only appends whole names (`push`, `push_from`) and selects
    // slices by name index, never by arbitrary byte range. This is the
    // contract of `OsStr::from_encoded_bytes_unchecked`.
    unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_ids() {
        let mut a = NameArena::new();
        let x = a.push(OsStr::new("alpha")).unwrap();
        let y = a.push(OsStr::new("")).unwrap();
        let z = a.push(OsStr::new("ß ü")).unwrap();
        assert_eq!(a.get(x), Some(OsStr::new("alpha")));
        assert_eq!(a.get(y), Some(OsStr::new("")));
        assert_eq!(a.get(z), Some(OsStr::new("ß ü")));
        assert_eq!(a.len(), 3);
        assert_eq!(a.byte_len(), 5 + "ß ü".len());
        assert_eq!(a.get(NameId(3)), None);
    }

    #[test]
    fn copy_between_arenas() {
        let mut a = NameArena::new();
        let x = a.push(OsStr::new("one")).unwrap();
        let mut b = NameArena::new();
        let id = b.push_from(&a, x).unwrap().unwrap();
        assert_eq!(b.get(id), Some(OsStr::new("one")));
        assert_eq!(b.push_from(&a, NameId(9)), Ok(None));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_round_trip() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let raw = OsString::from_vec(vec![b'a', 0xff, 0xfe, b'z']);
        let mut a = NameArena::new();
        let id = a.push(&raw).unwrap();
        assert_eq!(a.get(id).unwrap().as_bytes(), &[b'a', 0xff, 0xfe, b'z']);
    }
}
