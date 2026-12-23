//! Requests and approvals in the user's own directory.
//!
//! `<home>/.nexus/approvals/{pending,signed,runs}`. The home directory comes
//! from the password database on both sides, never from a variable, so the
//! engine and the root command always mean the same place.
//!
//! The root command touches these files only with the user's own rights (see
//! [`as_user`]). Whatever links that user plants, root then reads and writes
//! nothing that the user could not read or write anyway.

use super::keys::{mkdir_at, open_at};
use super::CODE_LEN;
use crate::tradecore::types::Refusal;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};

/// Hex of a request body of `consent::MAX_BODY` plus its frame.
pub const MAX_PENDING: u64 = 3 << 20;
pub const MAX_APPROVAL: u64 = 16 << 10;

pub const PENDING: &str = "pending";
pub const SIGNED: &str = "signed";
pub const RUNS: &str = "runs";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub uid: u32,
    pub gid: u32,
    pub name: String,
    pub home: PathBuf,
}

impl User {
    pub fn by_uid(uid: u32) -> Option<Self> {
        let mut buf = vec![0 as libc::c_char; 16 << 10];
        // SAFETY: every pointer is live for the call, and the strings are
        // copied out while `buf`, which they point into, is still alive.
        unsafe {
            let mut entry: libc::passwd = std::mem::zeroed();
            let mut found = std::ptr::null_mut();
            let rc = libc::getpwuid_r(uid, &mut entry, buf.as_mut_ptr(), buf.len(), &mut found);
            if rc != 0 || found.is_null() {
                return None;
            }
            let own = |p: *const libc::c_char| CStr::from_ptr(p).to_str().ok().map(str::to_string);
            Some(Self {
                uid,
                gid: entry.pw_gid,
                name: own(entry.pw_name)?,
                home: own(entry.pw_dir)?.into(),
            })
            .filter(|u| u.home.is_absolute())
        }
    }

    pub fn me() -> Option<Self> {
        #[cfg(test)]
        if let Some(home) = super::tests::test_home() {
            // SAFETY: no preconditions.
            let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
            return home.map(|home| Self {
                uid,
                gid,
                name: "test".into(),
                home,
            });
        }
        // SAFETY: no preconditions.
        Self::by_uid(unsafe { libc::geteuid() })
    }
}

fn unsafe_path(detail: impl Into<String>) -> Refusal {
    Refusal::new("HUMAN_PENDING_UNSAFE", detail)
}

/// Runs `f` with exactly the file rights of `user`.
///
/// The change is made on a helper thread with raw system calls, so it never
/// touches the rest of the process and cannot be forgotten half way: the
/// thread ends with it. Linux marks the process as not dumpable when that
/// happens, so the user still cannot attach to it.
pub fn as_user<T: Send>(user: &User, f: impl FnOnce() -> T + Send) -> Result<T, Refusal> {
    // SAFETY: no preconditions.
    if unsafe { libc::geteuid() } == user.uid {
        return Ok(f());
    }
    let (uid, gid) = (user.uid as libc::c_long, user.gid as libc::c_long);
    let failed = || Refusal::new("HUMAN_USER_SWITCH", "could not take the user's rights");
    std::thread::scope(|s| {
        s.spawn(|| {
            // SAFETY: plain system calls without pointers to live data. The
            // raw form changes this thread only, unlike the libc wrappers.
            let ok = unsafe {
                libc::syscall(
                    libc::SYS_setgroups,
                    0 as libc::c_long,
                    std::ptr::null::<u32>(),
                ) == 0
                    && libc::syscall(libc::SYS_setresgid, gid, gid, gid) == 0
                    && libc::syscall(libc::SYS_setresuid, uid, uid, uid) == 0
                    && libc::syscall(libc::SYS_geteuid) == uid
            };
            ok.then(f).ok_or_else(failed)
        })
        .join()
        .unwrap_or_else(|_| Err(failed()))
    })
}

pub fn is_code(s: &str) -> bool {
    s.len() == CODE_LEN && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `kind` is one of our own words; `code` is checked. No other text can
/// become part of a file name.
fn file_name(kind: &str, code: &str) -> Result<String, Refusal> {
    if !is_code(code) {
        return Err(Refusal::new(
            "HUMAN_BAD_CODE",
            format!("a code is {CODE_LEN} characters from 0-9 and a-f"),
        ));
    }
    Ok(format!("{kind}-{code}.json"))
}

/// For messages to the caller only; nothing is opened by this path.
pub fn shown_path(user: &User, area: &str, kind: &str, code: &str) -> String {
    format!(
        "{}/.nexus/approvals/{area}/{kind}-{code}.json",
        user.home.display()
    )
}

/// One of our directories, opened link by link and private to its owner.
pub fn area(user: &User, area: &str, create: bool) -> Result<File, Refusal> {
    let mut at = File::open(&user.home).map_err(|e| unsafe_path(format!("home: {e}")))?;
    for name in [".nexus", "approvals", area] {
        if create {
            mkdir_at(at.as_raw_fd(), name, 0o700)
                .map_err(|e| unsafe_path(format!("{name}: {e}")))?;
        }
        at = open_at(at.as_raw_fd(), name, libc::O_RDONLY | libc::O_DIRECTORY, 0).map_err(|e| {
            match e.kind() {
                io::ErrorKind::NotFound => not_found(),
                _ => unsafe_path(format!("{name}: {e}")),
            }
        })?;
    }
    Ok(at)
}

fn not_found() -> Refusal {
    Refusal::new("HUMAN_PENDING_NOT_FOUND", "no request with this code")
}

/// Whole regular file of at most `max` bytes.
fn read_all(f: File, max: u64) -> Result<Vec<u8>, Refusal> {
    let meta = f.metadata().map_err(|e| unsafe_path(e.to_string()))?;
    if !meta.is_file() {
        return Err(unsafe_path("not a regular file"));
    }
    let mut out = Vec::new();
    // Counted while reading: the size may change after it was looked at.
    f.take(max + 1)
        .read_to_end(&mut out)
        .map_err(|e| unsafe_path(e.to_string()))?;
    if out.len() as u64 > max {
        return Err(unsafe_path("file is too large"));
    }
    Ok(out)
}

fn read_at(dir: &File, name: &str, max: u64) -> Result<Vec<u8>, Refusal> {
    let f = open_at(dir.as_raw_fd(), name, libc::O_RDONLY, 0).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => not_found(),
        _ => unsafe_path(e.to_string()),
    })?;
    read_all(f, max)
}

pub fn read(user: &User, dir: &str, kind: &str, code: &str, max: u64) -> Result<Vec<u8>, Refusal> {
    let name = file_name(kind, code)?;
    as_user(user, || read_at(&area(user, dir, false)?, &name, max))?
}

/// A file that a caller named. The last part may not be a link.
pub fn read_named(user: &User, path: &Path, max: u64) -> Result<Vec<u8>, Refusal> {
    let path = path
        .to_str()
        .ok_or_else(|| unsafe_path("unreadable path"))?;
    as_user(user, || read_at_cwd(path, max))?
}

fn read_at_cwd(path: &str, max: u64) -> Result<Vec<u8>, Refusal> {
    let f = open_at(libc::AT_FDCWD, path, libc::O_RDONLY, 0).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => not_found(),
        _ => unsafe_path(e.to_string()),
    })?;
    read_all(f, max)
}

pub(super) fn unlink_at(dir: &File, name: &str) {
    if let Ok(name) = CString::new(name) {
        // SAFETY: `name` is a live C string. Without flags this removes a
        // link itself, never what it points to.
        unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) };
    }
}

pub fn create_new(dir: &File, name: &str, bytes: &[u8]) -> io::Result<File> {
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
    let mut f = open_at(dir.as_raw_fd(), name, flags, 0o600)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    dir.sync_all()?;
    Ok(f)
}

/// Puts `bytes` in a new file, replacing an older one of the same name.
pub fn write(user: &User, dir: &str, kind: &str, code: &str, bytes: &[u8]) -> Result<(), Refusal> {
    let name = file_name(kind, code)?;
    as_user(user, || {
        let dir = area(user, dir, true)?;
        unlink_at(&dir, &name);
        create_new(&dir, &name, bytes)
            .map(drop)
            .map_err(|e| Refusal::new("HUMAN_FILE_WRITE", e.to_string()))
    })?
}

/// Removes a request and its approval once they are no use any more.
pub fn forget(user: &User, kind: &str, code: &str) {
    if let Ok(name) = file_name(kind, code) {
        for dir in [PENDING, SIGNED]
            .iter()
            .filter_map(|d| area(user, d, false).ok())
        {
            unlink_at(&dir, &name);
        }
    }
}
