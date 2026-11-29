//! The system calls that `rustix` does not wrap: `getfsstat(2)`.
//!
//! The only `unsafe` code of this crate lives here, behind two safe
//! functions: [`list_mounts`] and [`fsid_dev`].

use std::ffi::OsString;
use std::io;
use std::mem::size_of;
use std::os::raw::{c_char, c_int};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use crate::entry::dev_bits;
use crate::mounts::FsRecord;

/// Extra room for mounts that appear between counting and reading.
const SLACK: usize = 8;

/// How often the buffer is regrown before giving up.
const MAX_ATTEMPTS: usize = 8;

/// Reads the mount table with `getfsstat(MNT_NOWAIT)`.
///
/// `MNT_NOWAIT` returns the values the kernel has cached and never waits for
/// a (possibly hung) filesystem to answer, so the free-space figures of a
/// record may be stale; this crate only uses type, flags, device and mount
/// point from it.
///
/// # Errors
/// The OS error of `getfsstat`, or `Other` if the table kept growing.
pub fn list_mounts() -> io::Result<Vec<FsRecord>> {
    let mut capacity = count_mounts()?.saturating_add(SLACK);
    for _ in 0..MAX_ATTEMPTS {
        let mut buf: Vec<libc::statfs> = Vec::with_capacity(capacity);
        let filled = fill(&mut buf)?;
        // A full buffer may have been truncated: read again with more room.
        if filled < capacity {
            return Ok(buf.iter().map(record).collect());
        }
        capacity = capacity.saturating_mul(2);
    }
    Err(io::Error::other(
        "the mount table kept growing while it was being read",
    ))
}

/// Number of mounted filesystems (`getfsstat` with a null buffer).
#[expect(
    unsafe_code,
    reason = "getfsstat(2) has no safe wrapper in rustix or std"
)]
fn count_mounts() -> io::Result<usize> {
    // SAFETY: with a null buffer and a size of 0, getfsstat(2) writes nothing
    // and returns the number of mounted filesystems (or -1 and sets errno).
    let n = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// Fills the spare capacity of `buf` and sets its length to the number of
/// records the kernel wrote.
#[expect(
    unsafe_code,
    reason = "getfsstat(2) has no safe wrapper in rustix or std"
)]
fn fill(buf: &mut Vec<libc::statfs>) -> io::Result<usize> {
    let capacity = buf.capacity();
    let bytes = capacity
        .checked_mul(size_of::<libc::statfs>())
        .and_then(|b| c_int::try_from(b).ok())
        .ok_or_else(|| io::Error::other("the mount table buffer is too large"))?;
    // SAFETY: `buf` owns `capacity * size_of::<statfs>()` writable bytes,
    // which is exactly the `bytes` passed; getfsstat(2) writes at most that
    // many bytes and returns the number of whole records written (or -1).
    let n = unsafe { libc::getfsstat(buf.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    let n = usize::try_from(n)
        .map_err(|_| io::Error::last_os_error())?
        .min(capacity);
    // SAFETY: the kernel initialised the first `n` records (`n <= capacity`),
    // and `statfs` is plain old data without invalid bit patterns.
    unsafe { buf.set_len(n) };
    Ok(n)
}

fn record(st: &libc::statfs) -> FsRecord {
    FsRecord {
        dev: fsid_dev(st.f_fsid),
        fs_type: OsString::from_vec(c_bytes(&st.f_fstypename)),
        mount_point: PathBuf::from(OsString::from_vec(c_bytes(&st.f_mntonname))),
        flags: st.f_flags,
    }
}

/// The device number in a `statfs` filesystem id (`f_fsid.val[0]`), in the
/// form [`dev_bits`] gives for `st_dev`.
///
/// `libc` keeps the field of `fsid_t` private, so it is read by value.
#[expect(
    unsafe_code,
    reason = "libc::fsid_t has a private field; reading it needs a transmute"
)]
fn fsid_dev(fsid: libc::fsid_t) -> u64 {
    // SAFETY: `fsid_t` is `#[repr(C)] struct { val: [i32; 2] }` in
    // <sys/mount.h>, and libc declares it as a struct of one `[i32; 2]`
    // field. `transmute` fails to compile if the sizes differ, and every bit
    // pattern is a valid `[i32; 2]`.
    let val: [i32; 2] = unsafe { std::mem::transmute(fsid) };
    dev_bits(val[0])
}

/// The bytes of a NUL-terminated C string stored in a fixed-size array.
#[must_use]
pub fn c_bytes(field: &[c_char]) -> Vec<u8> {
    field
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c.cast_unsigned())
        .collect()
}
