//! The approver's key pair.
//!
//! The private half is readable by root only. The public half is trusted
//! only while root alone can change it: every directory from `/` down and
//! the file itself must be root's and not writable by group or others. That
//! is checked on open descriptors, so nothing can be swapped in between.

use super::{hex, sha256, text, unhex32, PublicKeyVerifier};
use crate::tradecore::types::Refusal;
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, RawFd};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

const PRIVATE: &str = "approver.key";
const PUBLIC: &str = "approver.pub";
const MAX_KEY_FILE: u64 = 4096;

fn untrusted(detail: impl Into<String>) -> Refusal {
    Refusal::new("HUMAN_KEY_NOT_TRUSTED", detail)
}

/// `openat` that never follows a symlink and never blocks on a pipe.
pub(super) fn open_at(dir: RawFd, name: &str, flags: i32, mode: u32) -> io::Result<File> {
    let name = CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    // SAFETY: `name` is a live C string; a non-negative result is a new
    // descriptor that nothing else owns.
    unsafe {
        let fd = libc::openat(dir, name.as_ptr(), flags, mode as libc::c_uint);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_fd(fd))
    }
}

pub(super) fn mkdir_at(dir: RawFd, name: &str, mode: u32) -> io::Result<()> {
    let name = CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: `name` is a live C string.
    if unsafe { libc::mkdirat(dir, name.as_ptr(), mode as libc::mode_t) } == 0 {
        return Ok(());
    }
    match io::Error::last_os_error() {
        e if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        e => Err(e),
    }
}

/// Only `owner` can change what `f` holds or, for a directory, its entries.
fn only_owner_writes(f: &File, owner: u32, want_dir: bool) -> Result<(), &'static str> {
    let m = f.metadata().map_err(|_| "cannot be examined")?;
    if want_dir != m.is_dir() || want_dir == m.is_file() {
        return Err("is not the expected kind of file");
    }
    if m.uid() != owner {
        return Err("belongs to another user");
    }
    if m.mode() & 0o022 != 0 {
        return Err("can be changed by other users");
    }
    Ok(())
}

/// Opens `rel` below `anchor` one directory at a time, checking each one.
pub(super) fn trusted_dir(anchor: &Path, rel: &Path, owner: u32) -> Result<File, String> {
    let mut at = File::open(anchor).map_err(|e| format!("{}: {e}", anchor.display()))?;
    let mut shown = anchor.to_path_buf();
    only_owner_writes(&at, owner, true).map_err(|why| format!("{} {why}", shown.display()))?;
    for part in rel.components() {
        let std::path::Component::Normal(name) = part else {
            return Err("path is not plain".into());
        };
        shown.push(name);
        let name = name.to_str().ok_or("path is not plain")?;
        at = open_at(at.as_raw_fd(), name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
            .map_err(|e| format!("{}: {e}", shown.display()))?;
        only_owner_writes(&at, owner, true).map_err(|why| format!("{} {why}", shown.display()))?;
    }
    Ok(at)
}

pub(super) fn trusted_file(dir: &File, name: &str, owner: u32) -> Result<File, String> {
    let f =
        open_at(dir.as_raw_fd(), name, libc::O_RDONLY, 0).map_err(|e| format!("{name}: {e}"))?;
    only_owner_writes(&f, owner, false).map_err(|why| format!("{name} {why}"))?;
    Ok(f)
}

/// Is the program at `path` safe from every user but root?
pub(super) fn trusted_program(path: &Path, owner: u32) -> Result<File, String> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err("no such program".into());
    };
    let rel = dir.strip_prefix("/").map_err(|_| "path is not absolute")?;
    let name = name.to_str().ok_or("path is not plain")?;
    trusted_file(&trusted_dir(Path::new("/"), rel, owner)?, name, owner)
}

pub struct SigningKey {
    key_id: String,
    pair: Ed25519KeyPair,
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SigningKey({})", self.key_id)
    }
}

/// Short enough to compare by eye, and derived, so it cannot be mislabelled.
fn key_id_for(public: &[u8]) -> String {
    format!("human-{}", &hex(&sha256(public))[..16])
}

impl SigningKey {
    fn from_pkcs8(bytes: &[u8]) -> Result<Self, Refusal> {
        let pair = Ed25519KeyPair::from_pkcs8(bytes)
            .map_err(|_| Refusal::new("HUMAN_KEY_INVALID", "the private key is damaged"))?;
        Ok(Self {
            key_id: key_id_for(pair.public_key().as_ref()),
            pair,
        })
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.pair.sign(message).as_ref().to_vec()
    }

    #[cfg(test)]
    pub fn throwaway_der() -> Vec<u8> {
        let der = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        der.as_ref().to_vec()
    }

    #[cfg(test)]
    pub fn from_der(der: &[u8]) -> Self {
        Self::from_pkcs8(der).unwrap()
    }

    #[cfg(test)]
    pub fn throwaway() -> Self {
        Self::from_der(&Self::throwaway_der())
    }

    #[cfg(test)]
    pub fn verifier(&self) -> PublicKeyVerifier {
        PublicKeyVerifier::new(
            self.key_id.clone(),
            self.pair.public_key().as_ref().to_vec(),
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublicFile {
    key_id: String,
    public_key: String,
}

/// Where the pair lives and who must own it. Only `system` exists in the
/// real program; no flag or variable can point it elsewhere.
#[derive(Debug, Clone)]
pub struct KeyStore {
    anchor: PathBuf,
    parent: PathBuf,
    dir: &'static str,
    owner: u32,
}

impl KeyStore {
    fn system() -> Self {
        Self {
            anchor: "/".into(),
            parent: "etc".into(),
            dir: "nexus",
            owner: 0,
        }
    }

    #[cfg(test)]
    pub fn for_test(anchor: &Path, owner: u32) -> Self {
        Self {
            anchor: anchor.into(),
            parent: "etc".into(),
            dir: "nexus",
            owner,
        }
    }

    /// The real store, or in tests the one set for this thread.
    pub fn current() -> Self {
        #[cfg(test)]
        if let Some(s) = super::tests::test_store() {
            return s;
        }
        Self::system()
    }

    fn open_dir(&self) -> Result<File, String> {
        trusted_dir(&self.anchor, &self.parent.join(self.dir), self.owner)
    }

    fn write_new(dir: &File, name: &str, mode: u32, bytes: &[u8]) -> io::Result<()> {
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
        let mut f = open_at(dir.as_raw_fd(), name, flags, mode)?;
        // The umask may have taken bits away that the mode needs.
        f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
        f.write_all(bytes)?;
        f.sync_all()?;
        dir.sync_all()
    }

    /// Makes the pair and returns the key id. Overwrites nothing. If a crash
    /// left only the private half, the public half is derived again.
    pub(super) fn init(&self) -> Result<String, Refusal> {
        let io = |e: io::Error| Refusal::new("HUMAN_KEY_IO", e.to_string());
        let parent = trusted_dir(&self.anchor, &self.parent, self.owner).map_err(untrusted)?;
        mkdir_at(parent.as_raw_fd(), self.dir, 0o755).map_err(io)?;
        let dir = self.open_dir().map_err(untrusted)?;
        let der = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .map_err(|_| Refusal::new("HUMAN_KEY_IO", "no randomness"))?;
        let fresh = match Self::write_new(&dir, PRIVATE, 0o600, der.as_ref()) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(io(e)),
        };
        let key = self.signing_key()?;
        let public = PublicFile {
            key_id: key.key_id.clone(),
            public_key: hex(key.pair.public_key().as_ref()),
        };
        let body = serde_json::to_vec(&public)
            .map_err(|_| Refusal::new("HUMAN_KEY_IO", "cannot encode"))?;
        match Self::write_new(&dir, PUBLIC, 0o644, &body) {
            Ok(()) => Ok(key.key_id),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && !fresh => Err(Refusal::new(
                "HUMAN_KEY_EXISTS",
                "a key pair is already there; nothing was changed",
            )),
            Err(e) => Err(io(e)),
        }
    }

    pub(super) fn signing_key(&self) -> Result<SigningKey, Refusal> {
        let dir = self.open_dir().map_err(untrusted)?;
        let f = trusted_file(&dir, PRIVATE, self.owner).map_err(untrusted)?;
        if f.metadata().map_or(true, |m| m.mode() & 0o077 != 0) {
            return Err(untrusted("the private key can be read by other users"));
        }
        let mut der = Vec::new();
        f.take(MAX_KEY_FILE)
            .read_to_end(&mut der)
            .map_err(|e| Refusal::new("HUMAN_KEY_IO", e.to_string()))?;
        SigningKey::from_pkcs8(&der)
    }

    pub fn verifier(&self) -> Result<PublicKeyVerifier, Refusal> {
        let dir = self.open_dir().map_err(untrusted)?;
        let f = trusted_file(&dir, PUBLIC, self.owner).map_err(untrusted)?;
        let mut body = Vec::new();
        f.take(MAX_KEY_FILE)
            .read_to_end(&mut body)
            .map_err(|e| Refusal::new("HUMAN_KEY_IO", e.to_string()))?;
        let bad = || Refusal::new("HUMAN_KEY_INVALID", "the public key file is damaged");
        let p: PublicFile = serde_json::from_slice(&body).map_err(|_| bad())?;
        let public = unhex32(&p.public_key).ok_or_else(bad)?;
        if p.key_id != key_id_for(&public) {
            return Err(bad());
        }
        Ok(PublicKeyVerifier::new(p.key_id, public.to_vec()))
    }
}

/// The approver this machine trusts, read afresh on every call.
pub fn load_trusted_verifier() -> Result<PublicKeyVerifier, String> {
    KeyStore::current().verifier().map_err(text)
}
