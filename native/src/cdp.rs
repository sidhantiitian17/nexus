use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::RawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tempfile::TempDir;

/// WARM-RESET-01: fresh BrowserContext swap for a warm-worker reset.
mod warm_context;

/// Chrome discovery: NEXUS_CHROME_PATH override, then per-OS defaults.
/// The ceremony runs on the user's own machine, so the binary must not be
/// hardcoded to one Linux path.
///
/// An explicit override means exactly that binary: silently falling
/// back to a different Chrome when the override is broken would make
/// the engine run a browser the operator did not choose — the same
/// lie scripts/check-chrome.sh was fixed to stop telling (gate and
/// engine must agree on which Chrome runs). Explicit + missing =
/// CHROME_NOT_FOUND, fail-closed.
/// Test-only: every test that reads or mutates `NEXUS_CHROME_PATH`
/// (discovery tests and real-Chrome fixtures) serializes on this lock,
/// and mutating tests restore the previous value on drop. Without
/// this, a discovery test removing the override raced the fixture
/// launches and they saw `CHROME_NOT_FOUND` (hosted gate run
/// 50763342807).
#[cfg(test)]
pub(crate) static CHROME_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) struct ChromeEnvRestore(Option<std::ffi::OsString>);

#[cfg(test)]
impl ChromeEnvRestore {
    pub(crate) fn capture() -> Self {
        ChromeEnvRestore(std::env::var_os("NEXUS_CHROME_PATH"))
    }
}

#[cfg(test)]
impl Drop for ChromeEnvRestore {
    fn drop(&mut self) {
        match &self.0 {
            Some(v) => std::env::set_var("NEXUS_CHROME_PATH", v),
            None => std::env::remove_var("NEXUS_CHROME_PATH"),
        }
    }
}

pub fn chrome_candidates() -> Vec<String> {
    if let Ok(p) = std::env::var("NEXUS_CHROME_PATH") {
        if !p.trim().is_empty() {
            return vec![p];
        }
    }
    let mut out = Vec::new();
    for c in [
        "/opt/google/chrome/chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ] {
        out.push(c.to_string());
    }
    out
}

pub fn resolve_chrome() -> Option<String> {
    chrome_candidates()
        .into_iter()
        .find(|c| std::path::Path::new(c).is_file())
}

/// True when a Chrome/Chromium binary exists in an approved location.
/// Ping reports this so a missing browser is visible immediately,
/// not only as a failed first navigate (found 2026-12-18: ping said
/// healthy while Chrome was absent after a VM replacement).
pub fn chrome_found() -> bool {
    resolve_chrome().is_some()
}

/// Fail-closed launch guard: no code path may start Chrome with
/// its sandbox disabled. Checked against the exact argument list
/// immediately before spawn, so a future edit that adds one of
/// these flags breaks the launch instead of silently weakening
/// every sandbox claim built on top of it. The `=value` form is
/// rejected too — `--no-sandbox=true` disables just the same.
pub fn assert_launch_args_sandboxed(args: &[String]) -> Result<(), String> {
    const FORBIDDEN: [&str; 5] = [
        "--no-sandbox",
        "--disable-setuid-sandbox",
        "--disable-seccomp-filter-sandbox",
        "--disable-sandbox",
        "--no-zygote",
    ];
    for arg in args {
        let name = arg.split('=').next().unwrap_or(arg);
        if FORBIDDEN.contains(&name) {
            return Err("SANDBOX_DISABLED_FORBIDDEN".to_string());
        }
    }
    Ok(())
}

/// COLD-02: fontconfig cache seeding for ephemeral launches.
///
/// Measured on the reference VM (Chrome 159, 1875 system fonts):
/// spawn -> first CDP response p50 1149 ms with a fresh HOME, of
/// which ~930 ms is fontconfig rescanning every font into the
/// fresh XDG cache. Copying a previously harvested fontconfig
/// cache (3.5 MB, ~11 ms) into the fresh home drops that stage to
/// p50 183 ms. The seed holds font metadata only -- no profile,
/// cookies or browsing state -- and each session gets its own
/// copy, so no writable state is shared between sessions. A
/// pre-seeded *profile* template was measured and does not help
/// (1154 ms): the cost is the font cache, not profile creation.
///
/// Trust boundary: the seed lives under the Nexus home, same UID
/// as the profile vault; Chrome parses it exactly as it would the
/// user's own ~/.cache/fontconfig. Symlinked seeds, foreign
/// owners, non-cache filenames and oversized files are refused.
/// Any failure is non-fatal: launch proceeds unseeded (slow),
/// never blocked. Opt out with NEXUS_NO_FONTCACHE_SEED=1.
const FONTCACHE_MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const FONTCACHE_MAX_FILES: usize = 512;
/// COLD-04 hardening: per-file cap akela kaafi nahi (512 x 64 MiB
/// theoretical tha). Asli seed ~3.5 MB hai; total cap cross ho toh
/// poora seed refuse hota hai, aadha seed chup-chaap nahi banta.
const FONTCACHE_MAX_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
/// Dot review 2026-12-21 11:35 IST: manifest-validate ABBA se
/// pehle. Seed generation ke saath ek manifest rehta hai (exact
/// inventory + per-file size/SHA-256); missing/changed/extra
/// member wala partial-but-plausible seed refuse hota hai aur
/// harvest poori generation rebuild karta hai. Checksum sirf
/// manifest se consistency deta hai, same-UID writer ke against
/// authenticity nahi — woh threat model se bahar hai, koi
/// security claim nahi. Manifest seed ke andar rehta hai par
/// home mein copy nahi hota (cache filename nahi hai).
const FONTCACHE_MANIFEST_NAME: &str = ".nx-seed-manifest";
const FONTCACHE_MANIFEST_HEADER: &str = "nexus-fontcache-seed-manifest-v1";
const FONTCACHE_MANIFEST_MAX_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
struct FontcacheMember {
    name: String,
    size: u64,
    sha256: String,
}

pub fn fontcache_seed_dir() -> std::path::PathBuf {
    crate::profile::profile_root()
        .parent()
        .map(|p| p.join("fontconfig-seed"))
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp/fontconfig-seed"))
}

fn fontcache_file_ok(name: &str) -> bool {
    name == "CACHEDIR.TAG"
        || (name.contains(".cache-")
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_'))
}

fn fontcache_entries(dir: &std::path::Path) -> Option<Vec<std::path::PathBuf>> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::symlink_metadata(dir).ok()?;
    if md.file_type().is_symlink() || !md.is_dir() || md.uid() != unsafe { libc::getuid() } {
        return None;
    }
    let mut out = Vec::new();
    let mut total: u64 = 0;
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !fontcache_file_ok(&name) {
            continue;
        }
        let md = std::fs::symlink_metadata(entry.path()).ok()?;
        if md.file_type().is_symlink()
            || !md.is_file()
            || md.uid() != unsafe { libc::getuid() }
            || md.len() > FONTCACHE_MAX_FILE_BYTES
        {
            continue;
        }
        total = total.checked_add(md.len())?;
        if total > FONTCACHE_MAX_TOTAL_BYTES {
            return None;
        }
        out.push(entry.path());
        if out.len() > FONTCACHE_MAX_FILES {
            return None;
        }
    }
    Some(out)
}

/// Bounded no-follow hash: uid/type/size check ke saath file ka
/// (bytes, SHA-256 hex). Limit se ek byte zyada padha toh None —
/// growth race mein aadha hash kabhi valid nahi banta.
fn fontcache_hash_file(path: &std::path::Path, limit: u64) -> Option<(u64, String)> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let md = file.metadata().ok()?;
    if !md.is_file() || md.uid() != unsafe { libc::getuid() } || md.len() > limit {
        return None;
    }
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        total = total.checked_add(n as u64)?;
        if total > limit {
            return None;
        }
        ctx.update(&buf[..n]);
    }
    let hex = ctx
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Some((total, hex))
}

/// Seed parent verified containment (Dot 2026-12-21): parent
/// symlink ya foreign-owned ho toh fail closed — seed copy ya
/// harvest uske through kuch nahi banata/mitata. Yeh accidental/
/// concurrent path replacement ke against hai; adversarial
/// same-UID compromise threat model se bahar hai. Check-then-act
/// hai, dirfd-relative nahi: check ke baad ka swap window imaandaari
/// se khula hai, claim sirf itna hai ki symlinked parent par
/// operation shuru hi nahi hota. Parent absent ho toh harvest
/// use banata hai (seed copy pehle hi ruk jaati hai).
fn fontcache_parent_ok(seed: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(parent) = seed.parent() else {
        return false;
    };
    match std::fs::symlink_metadata(parent) {
        Ok(md) => {
            !md.file_type().is_symlink() && md.is_dir() && md.uid() == unsafe { libc::getuid() }
        }
        Err(_) => true,
    }
}

/// Manifest likho staging ke andar: temp (0600, create_new) +
/// rename, aadha manifest kabhi visible nahi. Members naam se
/// sorted hone chahiye (caller bandhta hai).
fn write_fontcache_manifest(
    dir: &std::path::Path,
    members: &[FontcacheMember],
) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut text = String::from(FONTCACHE_MANIFEST_HEADER);
    text.push('\n');
    for member in members {
        text.push_str(&format!(
            "{} {} {}\n",
            member.name, member.size, member.sha256
        ));
    }
    let tmp = dir.join(format!(
        ".nx-manifest-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    let write = |tmp: &std::path::Path| -> Result<(), String> {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(tmp)
            .map_err(|_| "FONTCACHE_MANIFEST_FAILED".to_string())?;
        out.write_all(text.as_bytes())
            .map_err(|_| "FONTCACHE_MANIFEST_FAILED".to_string())?;
        out.flush()
            .map_err(|_| "FONTCACHE_MANIFEST_FAILED".to_string())
    };
    if let Err(e) = write(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, dir.join(FONTCACHE_MANIFEST_NAME)).map_err(|_| {
        let _ = std::fs::remove_file(&tmp);
        "FONTCACHE_MANIFEST_FAILED".to_string()
    })
}

/// Poori seed generation validate karo: manifest present aur
/// strict-parse, seed dir ki exact inventory manifest se mile
/// (extra/missing/unexpected kuch bhi = invalid), har member ka
/// size + SHA-256 match, caps bandhe hue. Legacy bina-manifest
/// seed invalid hai — refuse + harvest rebuild, ek slow launch.
/// Returns sorted members sirf tab jab sab sahi ho.
fn fontcache_seed_members(seed: &std::path::Path) -> Option<Vec<FontcacheMember>> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if !fontcache_parent_ok(seed) {
        return None;
    }
    let md = std::fs::symlink_metadata(seed).ok()?;
    if md.file_type().is_symlink() || !md.is_dir() || md.uid() != unsafe { libc::getuid() } {
        return None;
    }
    let mut present: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(seed).ok()? {
        let entry = entry.ok()?;
        present.push(entry.file_name().to_string_lossy().into_owned());
    }
    present.sort();
    // Manifest bounded, no-follow, apna uid.
    let mut manifest_file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(seed.join(FONTCACHE_MANIFEST_NAME))
        .ok()?;
    let mmd = manifest_file.metadata().ok()?;
    if !mmd.is_file()
        || mmd.uid() != unsafe { libc::getuid() }
        || mmd.len() > FONTCACHE_MANIFEST_MAX_BYTES
    {
        return None;
    }
    let mut raw = Vec::new();
    manifest_file
        .by_ref()
        .take(FONTCACHE_MANIFEST_MAX_BYTES + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > FONTCACHE_MANIFEST_MAX_BYTES {
        return None;
    }
    let text = String::from_utf8(raw).ok()?;
    let mut lines = text.lines();
    if lines.next()? != FONTCACHE_MANIFEST_HEADER {
        return None;
    }
    let mut members: Vec<FontcacheMember> = Vec::new();
    let mut total: u64 = 0;
    for line in lines {
        let mut parts = line.split(' ');
        let name = parts.next()?;
        let size: u64 = parts.next()?.parse().ok()?;
        let sha256 = parts.next()?;
        if parts.next().is_some()
            || !fontcache_file_ok(name)
            || size > FONTCACHE_MAX_FILE_BYTES
            || sha256.len() != 64
            || !sha256
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        {
            return None;
        }
        // Canonical order: strictly ascending, duplicate nahi.
        if members
            .last()
            .is_some_and(|m: &FontcacheMember| m.name.as_str() >= name)
        {
            return None;
        }
        total = total.checked_add(size)?;
        if total > FONTCACHE_MAX_TOTAL_BYTES {
            return None;
        }
        members.push(FontcacheMember {
            name: name.to_string(),
            size,
            sha256: sha256.to_string(),
        });
        if members.len() > FONTCACHE_MAX_FILES {
            return None;
        }
    }
    if members.is_empty() {
        return None;
    }
    // Exact inventory: dir mein manifest + listed members, aur kuch nahi.
    let mut expected: Vec<String> = members.iter().map(|m| m.name.clone()).collect();
    expected.push(FONTCACHE_MANIFEST_NAME.to_string());
    expected.sort();
    if present != expected {
        return None;
    }
    for member in &members {
        let (size, sha256) =
            fontcache_hash_file(&seed.join(&member.name), FONTCACHE_MAX_FILE_BYTES)?;
        if size != member.size || sha256 != member.sha256 {
            return None;
        }
    }
    Some(members)
}

/// COLD-04: ek cache file bounded, no-follow, atomic copy.
/// Check aur copy ke beech symlink swap ya file growth ho toh
/// O_NOFOLLOW + fstat + limit+1 read use refuse karta hai; dest
/// mein temp file + rename, aadhi file kabhi visible nahi.
/// `max_bytes` caller ka bacha hua aggregate budget hai (Dot
/// review 2026-12-21): enumeration ke baad files grow hon toh bhi
/// total cap copy ke dauraan bandha rehta hai, sirf pehle nahi.
/// Returns (bytes, SHA-256 hex) jo asal mein copy hua — caller
/// manifest se milata hai, taaki validate-aur-copy ke beech ka
/// badlaav bhi pakda jaye, sirf validate ke samay ka nahi.
fn copy_fontcache_file(
    src: &std::path::Path,
    dest: &std::path::Path,
    max_bytes: u64,
) -> Result<(u64, String), String> {
    use std::io::{Read, Write};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let limit = max_bytes.min(FONTCACHE_MAX_FILE_BYTES);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(src)
        .map_err(|_| "FONTCACHE_COPY_FAILED".to_string())?;
    let md = file
        .metadata()
        .map_err(|_| "FONTCACHE_COPY_FAILED".to_string())?;
    if !md.is_file() || md.uid() != unsafe { libc::getuid() } || md.len() > limit {
        return Err("FONTCACHE_COPY_FAILED".to_string());
    }
    let parent = dest.parent().ok_or("FONTCACHE_COPY_FAILED")?;
    let tmp = parent.join(format!(
        ".nx-fontcache-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    let write_tmp = |file: &mut std::fs::File| -> Result<(u64, String), String> {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|_| "FONTCACHE_COPY_FAILED".to_string())?;
        let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
        let mut copied: u64 = 0;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf).map_err(|_| "FONTCACHE_COPY_FAILED")?;
            if n == 0 {
                break;
            }
            copied += n as u64;
            if copied > limit {
                return Err("FONTCACHE_COPY_FAILED".to_string());
            }
            ctx.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|_| "FONTCACHE_COPY_FAILED")?;
        }
        out.flush().map_err(|_| "FONTCACHE_COPY_FAILED")?;
        let hex = ctx
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok((copied, hex))
    };
    let copied = match write_tmp(&mut file) {
        Ok(copied) => copied,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };
    if std::fs::rename(&tmp, dest).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err("FONTCACHE_COPY_FAILED".to_string());
    }
    Ok(copied)
}

/// Whole-seed atomicity lock (Dot review 2026-12-21): per-file
/// rename akela generation-mixing nahi rokta — concurrent harvest
/// swap ke beech seed copy purani+nayi generation mila sakti thi.
/// Seed copy shared lock, harvest swap exclusive lock leta hai;
/// flock process death par khud chhootta hai. Yeh sirf cooperating
/// Nexus processes ke beech hai (advisory); same-UID bahari actor
/// trust boundary ke andar hai, jaisa seed dir khud hai.
struct FontcacheSeedLock {
    _file: std::fs::File,
}

fn fontcache_seed_lock(seed: &std::path::Path, exclusive: bool) -> Option<FontcacheSeedLock> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd as _;
    let parent = seed.parent()?;
    let name = seed.file_name()?.to_string_lossy();
    let lock_path = parent.join(format!(".{name}.lock"));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)
        .ok()?;
    let op = if exclusive {
        libc::LOCK_EX
    } else {
        libc::LOCK_SH
    };
    if unsafe { libc::flock(file.as_raw_fd(), op) } != 0 {
        return None;
    }
    Some(FontcacheSeedLock { _file: file })
}

fn unique_suffix() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    t ^ (n.wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

/// Copies seed cache files into `<home>/fontconfig` (the
/// XDG_CACHE_HOME layout launch uses). Returns files copied;
/// 0 when no usable seed exists.
pub fn seed_fontcache(seed: &std::path::Path, home: &std::path::Path) -> Result<usize, String> {
    // Seed hi nahi hai toh lock file banane ki koshish bhi nahi;
    // launch unseeded (slow) chalega, blocked kabhi nahi.
    if std::fs::symlink_metadata(seed).is_err() || !fontcache_parent_ok(seed) {
        return Ok(0);
    }
    // Shared lock: harvest swap iske beech generation nahi badal
    // sakta. Lock na mile toh aadha/mixed seed lene se behtar hai
    // unseeded launch.
    let Some(_lock) = fontcache_seed_lock(seed, false) else {
        return Ok(0);
    };
    // Manifest-validate: exact inventory + size/digest match
    // nahi toh poora seed refuse (partial plausible seed ABBA ko
    // confound karta, Dot 2026-12-21). Agla harvest rebuild karega.
    let Some(members) = fontcache_seed_members(seed) else {
        return Ok(0);
    };
    let dest = home.join("fontconfig");
    std::fs::create_dir_all(&dest).map_err(|_| "FONTCACHE_SEED_FAILED".to_string())?;
    std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o700))
        .map_err(|_| "FONTCACHE_SEED_FAILED".to_string())?;
    // Poori generation ya kuch nahi: ek bhi copy fail (race,
    // growth, budget) toh jo copy hua woh hata do — partial seed
    // chup-chaap istemal nahi hoga.
    let mut copied_paths: Vec<std::path::PathBuf> = Vec::new();
    let mut total: u64 = 0;
    for member in &members {
        let dest_path = dest.join(&member.name);
        // Copy ke dauraan ka digest manifest se milao: validate
        // aur copy ke beech badli file bhi refuse hogi.
        match copy_fontcache_file(
            &seed.join(&member.name),
            &dest_path,
            FONTCACHE_MAX_TOTAL_BYTES - total,
        ) {
            Ok((bytes, sha256)) if bytes == member.size && sha256 == member.sha256 => {
                total += bytes;
                copied_paths.push(dest_path);
            }
            _ => {
                let _ = std::fs::remove_file(&dest_path);
                for path in &copied_paths {
                    let _ = std::fs::remove_file(path);
                }
                return Ok(0);
            }
        }
    }
    Ok(copied_paths.len())
}

/// Seed usable hai ya nahi: sirf manifest-validated poori
/// generation. Empty/corrupt/symlink/partial/legacy seed
/// unusable hai aur self-heal se replace ho sakta hai; valid
/// seed kabhi overwrite nahi hota.
fn fontcache_seed_usable(seed: &std::path::Path) -> bool {
    fontcache_seed_members(seed).is_some()
}

/// Owned cache root ka khula dirfd (Dot review 2026-12-21 12:09):
/// check-before-act parent symlink control stable containment
/// nahi hai — check ke baad ancestor swap ho toh path dobara
/// resolve hokar bahar ja sakta hai. Dirfd asli inode ko pin
/// karta hai; uske relative unlinkat/renameat ancestor swap ke
/// baad bhi wahi inode ke andar rehte hain. Dirfd na khule toh
/// destructive cleanup refuse hai, path-based fallback kabhi
/// nahi. Yeh same-UID authenticity nahi hai — manifest ki tarah
/// cooperative consistency se aage ka daava nahi; sirf itna ki
/// cleanup galti/race se owned root ke bahar nahi jaati.
struct FontcacheDirFd {
    fd: std::os::unix::io::RawFd,
}

impl Drop for FontcacheDirFd {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

impl FontcacheDirFd {
    fn as_raw_fd(&self) -> std::os::unix::io::RawFd {
        self.fd
    }
}

fn fontcache_dirfd_from_raw(fd: std::os::unix::io::RawFd) -> Option<FontcacheDirFd> {
    if fd < 0 {
        return None;
    }
    let dir = FontcacheDirFd { fd };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(dir.fd, &mut st) } != 0
        || st.st_mode & libc::S_IFMT != libc::S_IFDIR
        || st.st_uid != unsafe { libc::getuid() }
    {
        return None;
    }
    Some(dir)
}

fn fontcache_open_parent_fd(parent: &std::path::Path) -> Option<FontcacheDirFd> {
    use std::os::unix::ffi::OsStrExt as _;
    let c_parent = std::ffi::CString::new(parent.as_os_str().as_bytes()).ok()?;
    let fd = unsafe {
        libc::open(
            c_parent.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    fontcache_dirfd_from_raw(fd)
}

fn fontcache_component_cstring(name: &std::ffi::OsStr) -> Option<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt as _;
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
        return None;
    }
    std::ffi::CString::new(bytes).ok()
}

/// Dirfd-relative destructive cleanup: sirf ek component naam,
/// symlink khud unlink (target kabhi nahi), asli dir sirf apne
/// uid ki ho tab andar se khaali karke hatayi jaati hai.
/// Foreign-owned, slash wala naam, ya zyada gehri nesting —
/// sab refuse, kuch mitaya nahi jaata.
fn remove_fontcache_owned_at(dir: &FontcacheDirFd, name: &std::ffi::OsStr) -> bool {
    remove_fontcache_owned_at_depth(dir, name, 0)
}

fn remove_fontcache_owned_at_depth(
    dir: &FontcacheDirFd,
    name: &std::ffi::OsStr,
    depth: usize,
) -> bool {
    if depth > 16 {
        return false;
    }
    let Some(c_name) = fontcache_component_cstring(name) else {
        return false;
    };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            c_name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return false;
    }
    if st.st_mode & libc::S_IFMT != libc::S_IFDIR {
        // File ya symlink: link khud unlink, target untouched.
        return unsafe { libc::unlinkat(dir.as_raw_fd(), c_name.as_ptr(), 0) } == 0;
    }
    if st.st_uid != unsafe { libc::getuid() } {
        return false;
    }
    let child_fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    let Some(child) = fontcache_dirfd_from_raw(child_fd) else {
        return false;
    };
    // Entries dirfd se padho: /proc/self/fd pinned inode ko hi
    // dikhata hai, ancestor swap ke baad bhi.
    let entries = match std::fs::read_dir(format!("/proc/self/fd/{}", child.as_raw_fd())) {
        Ok(read) => read.flatten().map(|e| e.file_name()).collect::<Vec<_>>(),
        Err(_) => return false,
    };
    for entry in &entries {
        if !remove_fontcache_owned_at_depth(&child, entry, depth + 1) {
            return false;
        }
    }
    drop(child);
    (unsafe { libc::unlinkat(dir.as_raw_fd(), c_name.as_ptr(), libc::AT_REMOVEDIR) }) == 0
}

fn fontcache_exists_at(dir: &FontcacheDirFd, name: &std::ffi::OsStr) -> bool {
    let Some(c_name) = fontcache_component_cstring(name) else {
        return false;
    };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            c_name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    }) == 0
}

fn fontcache_rename_at(dir: &FontcacheDirFd, old: &std::ffi::OsStr, new: &std::ffi::OsStr) -> bool {
    let (Some(c_old), Some(c_new)) = (
        fontcache_component_cstring(old),
        fontcache_component_cstring(new),
    ) else {
        return false;
    };
    (unsafe {
        libc::renameat(
            dir.as_raw_fd(),
            c_old.as_ptr(),
            dir.as_raw_fd(),
            c_new.as_ptr(),
        )
    }) == 0
}

/// Harvests `<home>/fontconfig` into the seed dir. Valid existing
/// seed is never overwritten; an unusable seed (empty, corrupt or
/// a symlink) self-heals via staging + quarantine rename, so a
/// crashed harvest never leaves a half seed and a bad seed never
/// blocks seeding forever. Returns true if (re)created.
pub fn harvest_fontcache(home: &std::path::Path, seed: &std::path::Path) -> Result<bool, String> {
    // Symlinked/foreign parent ke through kuch banana/mitana nahi.
    if !fontcache_parent_ok(seed) {
        return Ok(false);
    }
    if fontcache_seed_usable(seed) {
        return Ok(false);
    }
    let src_dir = home.join("fontconfig");
    let Some(entries) = fontcache_entries(&src_dir) else {
        return Ok(false);
    };
    if entries.is_empty() {
        return Ok(false);
    }
    let Some(parent) = seed.parent() else {
        return Ok(false);
    };
    std::fs::create_dir_all(parent).map_err(|_| "FONTCACHE_HARVEST_FAILED".to_string())?;
    let Some(seed_name) = seed.file_name().map(|n| n.to_os_string()) else {
        return Ok(false);
    };
    // Owned root ka dirfd pin karo. Na khule toh harvest hi
    // refuse — destructive cleanup path-based kabhi nahi hogi
    // (Dot 2026-12-21 12:09).
    let Some(parent_fd) = fontcache_open_parent_fd(parent) else {
        return Ok(false);
    };
    // Unpredictable staging, exclusive create dirfd ke andar:
    // predictable path par remove_dir_all symlink race ka
    // darwaza tha, aur mkdirat ancestor swap se bahar nahi jaata.
    let mut staging = None;
    for _ in 0..16 {
        let name = format!(
            ".fontconfig-seed-{}-{}",
            std::process::id(),
            unique_suffix()
        );
        let Some(c_name) = fontcache_component_cstring(std::ffi::OsStr::new(&name)) else {
            return Err("FONTCACHE_HARVEST_FAILED".to_string());
        };
        if unsafe { libc::mkdirat(parent_fd.as_raw_fd(), c_name.as_ptr(), 0o700) } == 0 {
            staging = Some((parent.join(&name), std::ffi::OsString::from(name)));
            break;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists {
            return Err("FONTCACHE_HARVEST_FAILED".to_string());
        }
    }
    let (staging, staging_name) = staging.ok_or("FONTCACHE_HARVEST_FAILED")?;
    let harvest = |staging: &std::path::Path| -> Result<bool, String> {
        std::fs::set_permissions(staging, std::fs::Permissions::from_mode(0o700))
            .map_err(|_| "FONTCACHE_HARVEST_FAILED".to_string())?;
        let mut total: u64 = 0;
        let mut members: Vec<FontcacheMember> = Vec::new();
        for src in &entries {
            let Some(name) = src.file_name() else {
                continue;
            };
            // Aggregate budget copy ke dauraan bhi bandha hai:
            // enumeration ke baad source grow ho toh bhi total cap
            // cross nahi hoga; staging poora phenk diya jayega.
            // Manifest copy hue bytes ke digest se banta hai,
            // source ke dobara padhne se nahi.
            let (bytes, sha256) =
                copy_fontcache_file(src, &staging.join(name), FONTCACHE_MAX_TOTAL_BYTES - total)
                    .map_err(|_| "FONTCACHE_HARVEST_FAILED".to_string())?;
            total += bytes;
            members.push(FontcacheMember {
                name: name.to_string_lossy().into_owned(),
                size: bytes,
                sha256,
            });
        }
        members.sort_by(|a, b| a.name.cmp(&b.name));
        write_fontcache_manifest(staging, &members)
            .map_err(|_| "FONTCACHE_HARVEST_FAILED".to_string())?;
        // Swap exclusive lock ke andar: seed copy (shared) iske
        // beech generation-mix nahi kar sakti, aur do harvest swap
        // ek saath nahi kar sakte. Lock na mile toh harvest chhod
        // do — seed jaisa hai waisa rahega.
        let Some(_lock) = fontcache_seed_lock(seed, true) else {
            return Ok(false);
        };
        // Kill-mid-quarantine ke stale orphan saaf karo. Quarantine
        // sirf isi exclusive section mein banta hai, isliye yahan
        // dikhne wala har `.fontconfig-seed-old-*` purana orphan hai,
        // kisi chal rahe cooperating harvest ka nahi. Entries aur
        // deletion dono dirfd se — ancestor swap sentinel ko
        // nahi chhu sakta.
        if let Ok(read) = std::fs::read_dir(format!("/proc/self/fd/{}", parent_fd.as_raw_fd())) {
            for entry in read.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with(".fontconfig-seed-old-") {
                    let _ = remove_fontcache_owned_at(&parent_fd, &name);
                }
            }
        }
        // Doosra process beech mein valid seed bana gaya toh wahi
        // jeetega; hum apna staging phenk denge.
        if fontcache_seed_usable(seed) {
            return Ok(false);
        }
        // Unusable seed ko quarantine karo (symlink khud move hota
        // hai, target kabhi touch nahi), staging ko jagah do,
        // fail ho toh purana wapas. Saare rename dirfd-relative
        // hain — ancestor swap inhe owned root se bahar nahi le
        // ja sakta.
        let quarantine = if fontcache_exists_at(&parent_fd, &seed_name) {
            let q = std::ffi::OsString::from(format!(
                ".fontconfig-seed-old-{}-{}",
                std::process::id(),
                unique_suffix()
            ));
            if !fontcache_rename_at(&parent_fd, &seed_name, &q) {
                return Err("FONTCACHE_HARVEST_FAILED".to_string());
            }
            Some(q)
        } else {
            None
        };
        if fontcache_rename_at(&parent_fd, &staging_name, &seed_name) {
            if let Some(q) = quarantine {
                let _ = remove_fontcache_owned_at(&parent_fd, &q);
            }
            Ok(true)
        } else {
            if let Some(q) = quarantine {
                let _ = fontcache_rename_at(&parent_fd, &q, &seed_name);
            }
            Err("FONTCACHE_HARVEST_FAILED".to_string())
        }
    };
    match harvest(&staging) {
        Ok(created) => {
            if !created {
                let _ = remove_fontcache_owned_at(&parent_fd, &staging_name);
            }
            Ok(created)
        }
        Err(e) => {
            let _ = remove_fontcache_owned_at(&parent_fd, &staging_name);
            Err(e)
        }
    }
}

fn fontcache_seed_enabled() -> bool {
    std::env::var("NEXUS_NO_FONTCACHE_SEED").map_or(true, |v| v != "1")
}

/// Resolve the parent directory for ephemeral `nx-*` Chrome profile
/// tempdirs. Accepts an explicit `NEXUS_PROFILE_ROOT` only when it
/// is absolute, exists, is a non-symlink directory owned by the
/// current uid, and has exact mode 0700; otherwise falls back to /tmp.
fn resolve_profile_root_from(raw: Option<&str>, current_uid: u32) -> std::path::PathBuf {
    use std::os::unix::fs::MetadataExt;
    let fallback = std::path::PathBuf::from("/tmp");
    let Some(raw) = raw else {
        return fallback;
    };
    if raw.is_empty() {
        return fallback;
    }
    let path = std::path::Path::new(raw);
    if !path.is_absolute() {
        return fallback;
    }
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return fallback;
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        return fallback;
    }
    if md.uid() != current_uid {
        return fallback;
    }
    if (md.permissions().mode() & 0o7777) != 0o700 {
        return fallback;
    }
    path.to_path_buf()
}

fn resolve_profile_root() -> std::path::PathBuf {
    let raw = std::env::var("NEXUS_PROFILE_ROOT").ok();
    resolve_profile_root_from(raw.as_deref(), unsafe { libc::getuid() })
}

/// True when this process runs as root (real or effective uid).
/// Chrome refuses to run its sandbox as root, so any launch from
/// here is doomed; callers must surface that before spawning.
pub fn running_as_root() -> bool {
    unsafe { libc::getuid() == 0 || libc::geteuid() == 0 }
}

/// Inputs for the pure launchability assessment. Injectable so the
/// root case is testable on any machine (BROWSER-CLIENT-01).
#[derive(Debug, Clone)]
pub struct LaunchInputs {
    pub uid: u32,
    pub euid: u32,
    pub chrome_path: Option<String>,
    pub chrome_executable: bool,
    /// Some(true)=userns allowed, Some(false)=disabled, None=unknown.
    pub userns_allowed: Option<bool>,
    /// Sibling chrome-sandbox helper present, setuid, root-owned.
    pub sandbox_helper_ok: Option<bool>,
    pub apparmor_restrict_userns: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchAssessment {
    /// "predicted" | "blocked" | "unknown" (never "ready": only a
    /// live browser earns that, and ping adds it separately).
    pub launchable: &'static str,
    pub healthy: bool,
    pub sandbox_usable: Option<bool>,
    pub blockers: Vec<&'static str>,
    pub next_step: &'static str,
}

/// Pure assessment: ping must never claim what it did not measure.
/// Unknown stays unknown, predicted is never called ready.
pub fn assess_launchability(i: &LaunchInputs) -> LaunchAssessment {
    let mut blockers: Vec<&'static str> = Vec::new();
    if i.uid == 0 || i.euid == 0 {
        blockers.push("RUNNING_AS_ROOT");
        return LaunchAssessment {
            launchable: "blocked",
            healthy: false,
            sandbox_usable: Some(false),
            blockers,
            next_step: "Run Nexus as a normal non-root user, then retry. Do not add --no-sandbox.",
        };
    }
    if i.chrome_path.is_none() {
        blockers.push("CHROME_NOT_FOUND");
        return LaunchAssessment {
            launchable: "blocked",
            healthy: false,
            sandbox_usable: None,
            blockers,
            next_step: "Install Chrome/Chromium or set NEXUS_CHROME_PATH, then retry.",
        };
    }
    if !i.chrome_executable {
        blockers.push("CHROME_NOT_EXECUTABLE");
        return LaunchAssessment {
            launchable: "blocked",
            healthy: false,
            sandbox_usable: None,
            blockers,
            next_step: "Make the Chrome binary executable or set NEXUS_CHROME_PATH, then retry.",
        };
    }
    let sandbox_usable = match (i.userns_allowed, i.sandbox_helper_ok) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    };
    match sandbox_usable {
        Some(true) => LaunchAssessment {
            launchable: "predicted",
            healthy: true,
            sandbox_usable,
            blockers,
            next_step: "No action needed; browser launch is predicted to work.",
        },
        Some(false) => {
            blockers.push("SANDBOX_UNAVAILABLE");
            LaunchAssessment {
                launchable: "blocked",
                healthy: false,
                sandbox_usable,
                blockers,
                next_step: "Enable unprivileged user namespaces or install the setuid chrome-sandbox helper, then retry. Do not add --no-sandbox.",
            }
        }
        None => {
            let _ = i.apparmor_restrict_userns;
            blockers.push("SANDBOX_UNKNOWN");
            LaunchAssessment {
                launchable: "unknown",
                healthy: false,
                sandbox_usable: None,
                blockers,
                next_step: "Run the sandbox probe to verify Chrome sandboxing on this machine.",
            }
        }
    }
}

fn read_sysctl(path: &str) -> Option<i64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Gather live inputs (stat/access/sysctl reads only, no spawn) and
/// assess. Fresh every call: env override may change between pings.
pub fn current_launch_assessment() -> (LaunchInputs, LaunchAssessment) {
    let chrome_path = resolve_chrome();
    let chrome_executable = chrome_path.as_deref().is_some_and(|p| {
        std::ffi::CString::new(p)
            .map(|c| unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 })
            .unwrap_or(false)
    });
    let userns_allowed = match (
        read_sysctl("/proc/sys/kernel/unprivileged_userns_clone"),
        read_sysctl("/proc/sys/user/max_user_namespaces"),
    ) {
        (Some(0), _) | (_, Some(0)) => Some(false),
        (Some(_), Some(_)) => Some(true),
        _ => None,
    };
    let sandbox_helper_ok = chrome_path.as_deref().map(|p| {
        let helper = std::path::Path::new(p)
            .parent()
            .map(|d| d.join("chrome-sandbox"));
        match helper.and_then(|h| std::fs::metadata(h).ok()) {
            Some(m) => {
                use std::os::unix::fs::MetadataExt;
                m.is_file() && m.uid() == 0 && m.permissions().mode() & 0o4000 != 0
            }
            None => false,
        }
    });
    let inputs = LaunchInputs {
        uid: unsafe { libc::getuid() },
        euid: unsafe { libc::geteuid() },
        chrome_path,
        chrome_executable,
        userns_allowed,
        sandbox_helper_ok,
        apparmor_restrict_userns: read_sysctl(
            "/proc/sys/kernel/apparmor_restrict_unprivileged_userns",
        ) == Some(1),
    };
    let assessment = assess_launchability(&inputs);
    (inputs, assessment)
}
const LAUNCH_TIMEOUT_MS: u64 = 10_000;
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const MAX_EVENTS: usize = 256;

struct PipeFd(RawFd);

impl PipeFd {
    fn as_raw(&self) -> RawFd {
        self.0
    }
}

impl Drop for PipeFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                libc::close(self.0);
            }
            self.0 = -1;
        }
    }
}

fn create_cloexec_pipe() -> Result<(PipeFd, PipeFd), String> {
    let mut fds = [-1 as RawFd; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err("PIPE_CREATE_FAILED".to_string());
    }
    Ok((PipeFd(fds[0]), PipeFd(fds[1])))
}

fn set_nonblocking(fd: RawFd) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err("PIPE_CREATE_FAILED".to_string());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err("PIPE_CREATE_FAILED".to_string());
    }
    Ok(())
}

fn remaining_ms(deadline: Instant) -> u64 {
    let now = Instant::now();
    if now >= deadline {
        0
    } else {
        deadline.duration_since(now).as_millis() as u64
    }
}

fn poll_timeout_ms(deadline: Instant) -> Result<libc::c_int, String> {
    let rem = remaining_ms(deadline);
    if rem == 0 {
        return Err("CDP_TIMEOUT".to_string());
    }
    let clamped = rem.min(libc::c_int::MAX as u64) as libc::c_int;
    Ok(clamped.max(1))
}

fn last_errno() -> libc::c_int {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// Process-wide SIGTERM/SIGINT flag, registered once by main next to
/// the signal_hook registration. CDP waits poll it so a signal
/// during a long operation (e.g. a 30s wait) interrupts promptly
/// instead of only being honoured between commands — measured
/// 2026-12-18: SIGTERM mid-wait left Chrome running past a 15s
/// cleanup deadline (scripts/sigterm-chrome-verify.mjs).
static TERM_FLAG: OnceLock<Arc<AtomicBool>> = OnceLock::new();

pub fn register_term_flag(flag: Arc<AtomicBool>) {
    let _ = TERM_FLAG.set(flag);
}

fn term_interrupted(flag: Option<&Arc<AtomicBool>>, closing: bool) -> bool {
    // close() sets `closing` before Browser.close so the graceful
    // shutdown (profile flush) is never interrupted by the very
    // signal that triggered it.
    !closing && flag.is_some_and(|f| f.load(Ordering::Relaxed))
}

#[derive(Clone, Default)]
pub struct LaunchOpts {
    pub eager: bool,
    pub headed: bool,
    pub profile: Option<String>,
    pub egress_guard: Option<crate::proxy::HostGuard>,
    pub egress_bundle_id: Option<String>,
    /// Never the light engine, whatever the settings say.
    pub chrome_only: bool,
}

/// Bundle-mode document guard (FETCH-01): given a paused Document
/// request URL, return true to let it load. Installed by the engine
/// before `Fetch.enable`; consulted synchronously inside every CDP
/// read loop, because a paused request blocks the navigation until
/// it is continued or failed — buffering it like a normal event
/// would deadlock the op that is waiting for the navigation.
pub type FetchGuard = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// What the Fetch guard stopped, split by frame so the engine can
/// fail a main-frame navigation op while tolerating a blocked
/// foreign subframe inside an otherwise declared page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FetchBlocked {
    pub main: u64,
    pub sub: u64,
    /// POPUP-01: foreign popup/new-target documents closed before
    /// load, plus foreign navigations blocked inside a declared
    /// popup. Counted apart from `main` so a popup's attempt never
    /// fails the main-page op that happened to be running.
    pub popup: u64,
    /// EGRESS-01: foreign non-document requests stopped before the
    /// foreign server was hit (script/pixel/fetch/websocket/...).
    pub egress: u64,
    /// ADBLOCK-01: ad/tracker requests stopped by the built-in
    /// network matcher (never cosmetic, never main documents).
    pub adblock: u64,
    /// Host only, never the full URL (query strings can carry secrets).
    pub last_host: Option<String>,
    /// Requests on declared sites that would have changed something there
    /// and that no person approved.
    pub sends: u64,
}

pub type SendGuard = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// POPUP-01/EGRESS-02: a non-main target session the bundle guard watches.
/// `Popup` = new page/webview target; `Iframe` = out-of-process
/// subframe target; `Worker` = dedicated/shared/service worker target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuardedKind {
    Popup,
    Iframe,
    Worker,
}

/// Pure Chrome network flag selection. Bundle mode routes all traffic
/// (including loopback via `<-loopback>`) through the in-process SOCKS5
/// egress gate, disables QUIC, and prevents non-proxied WebRTC UDP.
/// Non-bundle mode preserves the legacy HTTP proxy bridge flags.
pub fn network_args(
    egress_gate_port: Option<u16>,
    bridge_port: Option<u16>,
    bypass_list: &str,
) -> Vec<String> {
    if let Some(port) = egress_gate_port {
        return vec![
            format!("--proxy-server=socks5://127.0.0.1:{port}"),
            "--proxy-bypass-list=<-loopback>".to_string(),
            "--disable-quic".to_string(),
            "--webrtc-ip-handling-policy=disable_non_proxied_udp".to_string(),
        ];
    }
    if let Some(port) = bridge_port {
        return vec![
            format!("--proxy-server=http://127.0.0.1:{port}"),
            format!("--proxy-bypass-list={bypass_list}"),
        ];
    }
    Vec::new()
}

type PreparedNetwork = (
    Option<crate::proxy::EgressGate>,
    Option<crate::proxy::ProxyBridge>,
    Option<String>,
);

fn prepare_network(
    egress_guard: Option<crate::proxy::HostGuard>,
    egress_bundle_id: Option<String>,
    proxy_env: Result<Option<crate::proxy::ProxyConfig>, String>,
    no_proxy_raw: Option<String>,
    start_gate: impl FnOnce(
        crate::proxy::HostGuard,
        Option<crate::proxy::ProxyConfig>,
        Option<String>,
    ) -> std::io::Result<crate::proxy::EgressGate>,
    start_bridge: impl FnOnce(crate::proxy::ProxyConfig) -> std::io::Result<crate::proxy::ProxyBridge>,
) -> Result<PreparedNetwork, String> {
    let upstream = proxy_env?;
    if let Some(guard) = egress_guard {
        let gate = start_gate(guard, upstream, no_proxy_raw)
            .map_err(|_| "EGRESS_GATE_FAILED".to_string())?;
        Ok((Some(gate), None, egress_bundle_id))
    } else {
        let bridge = match upstream {
            Some(cfg) => Some(start_bridge(cfg).map_err(|_| "PROXY_BRIDGE_FAILED".to_string())?),
            None => None,
        };
        Ok((None, bridge, None))
    }
}

pub struct Chrome {
    child: Option<Child>,
    _proxy_bridge: Option<crate::proxy::ProxyBridge>,
    egress_gate: Option<crate::proxy::EgressGate>,
    egress_bundle_id: Option<String>,
    write_fd: Option<PipeFd>,
    read_fd: Option<PipeFd>,
    _temp_dir: Option<TempDir>,
    ephemeral_home: Option<std::path::PathBuf>,
    read_buf: Vec<u8>,
    next_id: u64,
    session_id: Option<String>,
    events: VecDeque<Value>,
    closed: bool,
    term_flag: Option<Arc<AtomicBool>>,
    closing: bool,
    fetch_guard: Option<FetchGuard>,
    main_frame_id: Option<String>,
    fetch_blocked: FetchBlocked,
    /// POPUP-01: the target we drive; auto-attach must never treat
    /// it as a popup (double Fetch.enable would double-pause).
    main_target_id: Option<String>,
    /// Sessions of declared popups/OOPIFs/workers with Fetch guard armed.
    guarded_sessions: HashMap<String, (GuardedKind, String)>,
    /// Fetch.enable request id -> (session, target, kind) awaiting its
    /// response before the paused target may be released. Release
    /// only on confirmed guard arming (or worker -32601 when the
    /// egress gate is active); otherwise the target is closed.
    pending_guarded_release: HashMap<u64, (String, String, GuardedKind)>,
    /// What a page may send without a payment signature; see
    /// `bundle::send_allowed`. Set together with the Fetch guard.
    send_guard: Option<SendGuard>,
    /// While set, page requests of the main frame are kept here and stopped.
    pub(crate) catch: Option<Vec<Value>>,
    /// Open only while a payment that a person signed is being made.
    paying: bool,
    /// BET1-CONSENT-02: opt-in wire-bound consent hold (consent_hold.rs).
    /// Consulted inside answer_paused, after the bundle guard allows.
    consent_hold: Option<crate::consent_hold::ConsentHold>,
    light: bool,
    light_refused: Option<String>,
    /// COLD-03: init mein target kaise mila — launch marks mein
    /// jaata hai taaki poll-vs-event ablation binary ke bahar se
    /// verify ho sake, andaze se nahi.
    pub target_stats: TargetStats,
}

/// COLD-03: target discovery ka saboot. `mode` None = init abhi
/// target tak nahi pahuncha. `get_targets_calls` event mode mein
/// 0 hona chahiye — yahi poll-hatne ka machine-checkable saboot hai.
#[derive(Debug, Default, Clone, Copy)]
pub struct TargetStats {
    pub mode: Option<&'static str>,
    pub get_targets_calls: u32,
    pub target_wait_ms: Option<f64>,
    /// COLD-04 named launch phases: font-seed copy (spawn),
    /// attach, pipelined enables, fontcache harvest (init).
    /// target_wait_ms ke saath residual gate inhi se banta hai.
    pub font_seed_ms: Option<f64>,
    pub attach_ms: Option<f64>,
    pub enables_ms: Option<f64>,
    pub harvest_ms: Option<f64>,
}

/// COLD-03: Hybrid default hai; Event/Poll ablation controls hain
/// (Dot review 2026-12-20: polling-vs-events ek hi binary par
/// naapo). Pehla naap (reports/cold03-target-discovery-proof.py,
/// N=24/condition, ABBA): poll kabhi tick hi nahi karta
/// (getTargetsCalls=1 har run — pehla jawab target ke saath aata
/// hai), aur shudh event targetWait paired median +42.7 ms slow
/// nikla (10/12 blocks). Isliye Hybrid: pehle ek getTargets
/// (fast regime mein poll ke barabar), page na mile toh event
/// wait (slow-target regime mein 25 ms quantization nahi).
/// `NEXUS_TARGET_DISCOVERY=poll|event` controls chunte hain;
/// baaki sab (absent/hybrid/ajnabi) Hybrid hai.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetDiscovery {
    Hybrid,
    Event,
    Poll,
}

impl TargetDiscovery {
    pub fn as_str(&self) -> &'static str {
        match self {
            TargetDiscovery::Hybrid => "hybrid",
            TargetDiscovery::Event => "event",
            TargetDiscovery::Poll => "poll",
        }
    }
}

pub fn target_discovery_from_env_value(v: Option<&str>) -> TargetDiscovery {
    match v.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("poll") => TargetDiscovery::Poll,
        Some("event") => TargetDiscovery::Event,
        _ => TargetDiscovery::Hybrid,
    }
}

pub fn target_discovery_from_env() -> TargetDiscovery {
    target_discovery_from_env_value(std::env::var("NEXUS_TARGET_DISCOVERY").ok().as_deref())
}

/// COLD-03 pure matcher: sirf `Target.targetCreated` jiska
/// targetInfo page ho aur targetId khaali na ho. Sanitized event
/// par bhi waisa hi chalta hai (targetId/type bache rehte hain).
pub fn page_target_created_id(ev: &Value) -> Option<String> {
    if ev.get("method").and_then(Value::as_str) != Some("Target.targetCreated") {
        return None;
    }
    let info = ev.get("params")?.get("targetInfo")?;
    if info.get("type").and_then(Value::as_str) != Some("page") {
        return None;
    }
    info.get("targetId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// COLD-03: buffered targetCreated burst mein se page chuno —
/// about:blank ko pehle (poll wala purana vyavhaar), warna pehla
/// page. Startup par ek hi initial page hota hai (hum about:blank
/// launch karte hain, fresh profile), isliye burst-preference hi
/// kaafi hai; baad mein aane wala doosra page startup race nahi hai.
pub fn choose_page_target<'a>(events: impl Iterator<Item = &'a Value>) -> Option<String> {
    let mut fallback: Option<String> = None;
    for ev in events {
        let Some(id) = page_target_created_id(ev) else {
            continue;
        };
        let url = ev
            .get("params")
            .and_then(|p| p.get("targetInfo"))
            .and_then(|i| i.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if url == "about:blank" || url.starts_with("about:blank") {
            return Some(id);
        }
        if fallback.is_none() {
            fallback = Some(id);
        }
    }
    fallback
}

impl Chrome {
    /// Browser process pid (CPU-COST test seam: read its cmdline).
    #[allow(dead_code)]
    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }

    /// Full launch: spawn the Chrome process, then run CDP session
    /// init. Callers that overlap init with other work (prelaunch)
    /// must use `spawn` + `finish_init` instead: the child arms
    /// PR_SET_PDEATHSIG against the forking thread, so the fork must
    /// happen on a thread that outlives the browser.
    pub fn launch(opts: &LaunchOpts) -> Result<Self, String> {
        let mut chrome = Self::spawn(opts)?;
        if let Err(err) = chrome.finish_init() {
            chrome.close();
            return Err(err);
        }
        Ok(chrome)
    }

    /// OS pid of the browser process this handle spawned. Sandbox
    /// evidence binds renderer pids to this exact process tree;
    /// a pid list from any other browser proves nothing here.
    pub fn browser_pid(&self) -> Option<u64> {
        self.child.as_ref().map(|c| c.id() as u64)
    }

    /// Spawns the Chrome process and pipes without CDP session init.
    /// Fast (no browser startup wait); `finish_init` completes launch.
    pub fn spawn(opts: &LaunchOpts) -> Result<Self, String> {
        // BROWSER-CLIENT-01: Chrome refuses its sandbox as root and
        // dies before CDP answers; surface the real cause up front
        // instead of an opaque CDP_EOF on every step. The sandbox
        // is never disabled to work around this.
        if running_as_root() {
            return Err("ROOT_FORBIDDEN".to_string());
        }
        let eager = opts.eager;
        // Persistent profile (human sign-in bridge) or ephemeral temp dirs.
        let (temp_dir, user_data_dir, home_dir) = match &opts.profile {
            Some(name) => {
                let (u, h) = crate::profile::prepare_profile(name)?;
                (None, u, h)
            }
            None => {
                let profile_root = resolve_profile_root();
                let temp_dir = tempfile::Builder::new()
                    .prefix("nx-")
                    .tempdir_in(&profile_root)
                    .map_err(|_| "TEMP_DIR_FAILED".to_string())?;
                std::fs::set_permissions(temp_dir.path(), std::fs::Permissions::from_mode(0o700))
                    .map_err(|_| "TEMP_DIR_FAILED".to_string())?;
                let user_data_dir = temp_dir.path().join("u");
                let home_dir = temp_dir.path().join("h");
                std::fs::create_dir(&user_data_dir).map_err(|_| "TEMP_DIR_FAILED".to_string())?;
                std::fs::create_dir(&home_dir).map_err(|_| "TEMP_DIR_FAILED".to_string())?;
                std::fs::set_permissions(&user_data_dir, std::fs::Permissions::from_mode(0o700))
                    .map_err(|_| "TEMP_DIR_FAILED".to_string())?;
                std::fs::set_permissions(&home_dir, std::fs::Permissions::from_mode(0o700))
                    .map_err(|_| "TEMP_DIR_FAILED".to_string())?;
                (Some(temp_dir), user_data_dir, home_dir)
            }
        };
        // COLD-02: seed fontconfig cache into the fresh ephemeral
        // home before spawn; persistent profiles already keep
        // their cache. Best-effort: failure never blocks launch.
        // COLD-04: seed copy ka samay named phase hai; persistent
        // profile par phase 0 hai (copy hua hi nahi), missing nahi.
        let font_seed_start = Instant::now();
        if opts.profile.is_none() && fontcache_seed_enabled() {
            let _ = seed_fontcache(&fontcache_seed_dir(), &home_dir);
        }
        let font_seed_ms = font_seed_start.elapsed().as_secs_f64() * 1000.0;
        let ephemeral_home = if opts.profile.is_none() {
            Some(home_dir.clone())
        } else {
            None
        };
        let tmp_root = temp_dir
            .as_ref()
            .map(|t| t.path().to_path_buf())
            .unwrap_or_else(|| home_dir.clone());

        let (to_chrome_r, to_chrome_w) = create_cloexec_pipe()?;
        let (from_chrome_r, from_chrome_w) = create_cloexec_pipe()?;

        set_nonblocking(to_chrome_w.as_raw())?;
        set_nonblocking(from_chrome_r.as_raw())?;

        let child_in_fd = to_chrome_r.as_raw();
        let child_out_fd = from_chrome_w.as_raw();
        let parent_pid = unsafe { libc::getpid() };

        let mut user_data_arg = OsString::from("--user-data-dir=");
        user_data_arg.push(user_data_dir.as_os_str());

        // EGRESS-02: start the SOCKS5 egress gate (bundle mode) or the
        // secret-blind legacy proxy bridge (non-bundle mode) before
        // spawning Chrome. Any invalid env proxy or listener failure
        // aborts launch — never silently fall back to direct egress.
        let proxy_env =
            crate::proxy::proxy_from_env_checked().map_err(|_| "PROXY_CONFIG_INVALID".to_string());
        let no_proxy_raw = crate::proxy::no_proxy_from_env();
        let (egress_gate, proxy_bridge, egress_bundle_id) = prepare_network(
            opts.egress_guard.clone(),
            opts.egress_bundle_id.clone(),
            proxy_env,
            no_proxy_raw,
            crate::proxy::start_egress_gate,
            crate::proxy::start_bridge,
        )?;

        // The light engine keeps no profile and shows no window.
        let mut light = None;
        let mut light_refused = None;
        if crate::moli::wanted() && !opts.chrome_only && !opts.headed && opts.profile.is_none() {
            match crate::moli::open_pinned().and_then(|exe| {
                let gate = egress_gate.as_ref().map(|g| g.port);
                crate::jail::Jail::new(&exe, &tmp_root, gate).map(|jail| (exe, jail))
            }) {
                Ok(l) => light = Some(l),
                Err(why) => light_refused = Some(why),
            }
        }
        let is_light = light.is_some();
        let chrome_bin = match &light {
            Some((exe, _)) => format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(exe)),
            None => resolve_chrome().ok_or_else(|| "CHROME_NOT_FOUND".to_string())?,
        };
        let mut cmd = Command::new(chrome_bin);
        // Every launch argument is collected first and checked by
        // the sandbox guard before spawn: disabling the sandbox
        // must fail the launch, never slip through as a flag edit.
        let mut launch_args: Vec<String> = Vec::new();
        // Launcher-only option. This changes page task ordering relative to paint.
        if eager {
            launch_args.push("--disable-features=DeferRendererTasksAfterInput".to_string());
        }
        cmd.env_clear()
            .env("HOME", &home_dir)
            .env("TMPDIR", &tmp_root)
            .env("XDG_CONFIG_HOME", &home_dir)
            .env("XDG_CACHE_HOME", &home_dir)
            .env("XDG_DATA_HOME", &home_dir)
            .env("LANG", "C.UTF-8")
            .env("PATH", "/usr/bin:/bin");
        launch_args.push(
            if opts.headed {
                "--start-maximized"
            } else {
                "--headless=new"
            }
            .to_string(),
        );
        launch_args.push("--remote-debugging-pipe".to_string());
        launch_args.push(user_data_arg.to_string_lossy().into_owned());
        for a in [
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-sync",
            "--disable-default-apps",
            "--disable-extensions",
            "--disable-gpu",
            "--mute-audio",
            "about:blank",
        ] {
            launch_args.push(a.to_string());
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let ca_hashes = crate::proxy::env_ca_spki_hashes();
        if !ca_hashes.is_empty() {
            launch_args.push(format!(
                "--ignore-certificate-errors-spki-list={}",
                ca_hashes.join(",")
            ));
        }
        if opts.profile.is_some() {
            // Ceremony Chrome uses --password-store=basic so the cookie
            // encryption key lives in the profile itself, not the OS
            // keyring (which isolated HOME/env cannot reach).
            launch_args.push("--password-store=basic".to_string());
        }
        if opts.headed {
            for key in [
                "DISPLAY",
                "XAUTHORITY",
                "WAYLAND_DISPLAY",
                "XDG_RUNTIME_DIR",
            ] {
                if let Ok(v) = std::env::var(key) {
                    cmd.env(key, v);
                }
            }
        }
        let bypass_list = if proxy_bridge.is_some() {
            crate::proxy::proxy_bypass_list()
        } else {
            String::new()
        };
        for arg in network_args(
            egress_gate.as_ref().map(|g| g.port),
            proxy_bridge.as_ref().map(|b| b.port),
            &bypass_list,
        ) {
            launch_args.push(arg);
        }
        // CPU-COST: trim optional Chrome work; the sandbox guard below
        // still checks the final list.
        crate::cpu_cost::apply_network_quiet(&mut launch_args);
        crate::cpu_cost::apply_cpu_trim(&mut launch_args, crate::cpu_cost::enabled_from_env());
        let mut jail = None;
        // Held open until the program has started from it.
        let mut _exe = None;
        if let Some((exe, j)) = light {
            launch_args = crate::moli::args(
                egress_gate.as_ref().map(|g| g.port),
                proxy_bridge.as_ref().map(|b| b.port),
                &bypass_list,
            );
            if let Some(pem) = crate::proxy::env_ca_pem() {
                let own = tmp_root.join("ca.pem");
                std::fs::write(&own, pem).map_err(|_| "TEMP_DIR_FAILED".to_string())?;
                launch_args.push(format!("--ca-cert={}", own.display()));
            }
            cmd.arg0("moli");
            jail = Some(j);
            _exe = Some(exe);
        }
        assert_launch_args_sandboxed(&launch_args)?;
        cmd.args(&launch_args);

        unsafe {
            cmd.pre_exec(move || {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent_pid {
                    libc::_exit(1);
                }

                // Move pipe ends to high fds (>= 10) before dup2 onto 3 and 4
                // so neither fd can clobber the other if pipe2 returned 3 or 4.
                let in_hi = if child_in_fd <= 4 {
                    let fd = libc::fcntl(child_in_fd, libc::F_DUPFD_CLOEXEC, 10);
                    if fd < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    fd
                } else {
                    child_in_fd
                };

                let out_hi = if child_out_fd <= 4 {
                    let fd = libc::fcntl(child_out_fd, libc::F_DUPFD_CLOEXEC, 10);
                    if fd < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    fd
                } else {
                    child_out_fd
                };

                if libc::dup2(in_hi, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::dup2(out_hi, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }

                if in_hi != 3 {
                    libc::close(in_hi);
                }
                if out_hi != 4 {
                    libc::close(out_hi);
                }
                if child_in_fd != in_hi && child_in_fd != 3 && child_in_fd != 4 {
                    libc::close(child_in_fd);
                }
                if child_out_fd != out_hi && child_out_fd != 3 && child_out_fd != 4 {
                    libc::close(child_out_fd);
                }
                if let Some(j) = jail.as_mut() {
                    j.enter()?;
                }

                Ok(())
            });
        }

        let child = cmd.spawn().map_err(|_| "CHROME_SPAWN_FAILED".to_string())?;
        drop(to_chrome_r);
        drop(from_chrome_w);

        Ok(Self {
            child: Some(child),
            _proxy_bridge: proxy_bridge,
            egress_gate,
            egress_bundle_id,
            write_fd: Some(to_chrome_w),
            read_fd: Some(from_chrome_r),
            _temp_dir: temp_dir,
            ephemeral_home,
            read_buf: Vec::with_capacity(8192),
            next_id: 1,
            session_id: None,
            events: VecDeque::with_capacity(64),
            closed: false,
            term_flag: TERM_FLAG.get().cloned(),
            closing: false,
            fetch_guard: None,
            send_guard: None,
            catch: None,
            paying: false,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
            consent_hold: None,
            light: is_light,
            light_refused,
            target_stats: TargetStats {
                font_seed_ms: Some(font_seed_ms),
                ..TargetStats::default()
            },
        })
    }

    /// CDP session init for a spawned Chrome: waits for the page
    /// target, attaches, enables Page/Runtime. This is the slow part
    /// of launch and is safe to run on a background thread.
    pub fn finish_init(&mut self) -> Result<(), String> {
        self.init_session()?;
        self.state_identity()
    }

    /// The light engine (`moli`) and not Chrome.
    pub fn is_light(&self) -> bool {
        self.light
    }

    /// Why the light engine was asked for and not used.
    pub fn light_refused(&self) -> Option<&str> {
        self.light_refused.as_deref()
    }

    /// The only folder that the light engine can read and write.
    pub fn own_dir(&self) -> Option<&std::path::Path> {
        self._temp_dir
            .as_ref()
            .filter(|_| self.light)
            .map(|t| t.path())
    }

    /// Each new page of the light engine must first say what it is.
    pub fn state_identity(&mut self) -> Result<(), String> {
        if self.light {
            for (method, params) in crate::moli::identity() {
                self.call(method, params, 5000)?;
            }
        }
        Ok(())
    }

    /// COLD-03: event-driven target discovery. Discovery on karo,
    /// page targetCreated ka intezaar karo (response se pehle aaya
    /// event send_command ke read loop mein buffer ho chuka hota
    /// hai — dono kram chalte hain), phir discovery band karo
    /// taaki Target.* chatter bounded buffer se FENCE-01 lifecycle
    /// events ko evict na kare. Discovery band karna fail ho toh
    /// init fail — chatter ke saath aage badhna surakshit nahi.
    fn acquire_target_event(&mut self, deadline: Instant) -> Result<String, String> {
        let rem = remaining_ms(deadline);
        if rem == 0 {
            return Err("CDP_NO_TARGET".to_string());
        }
        self.browser_call(
            "Target.setDiscoverTargets",
            json!({ "discover": true }),
            rem,
        )?;
        let target_id = self.wait_page_target(deadline)?;
        let rem = remaining_ms(deadline);
        if rem == 0 {
            return Err("CDP_TIMEOUT".to_string());
        }
        self.browser_call(
            "Target.setDiscoverTargets",
            json!({ "discover": false }),
            rem,
        )?;
        Ok(target_id)
    }

    fn wait_page_target(&mut self, deadline: Instant) -> Result<String, String> {
        if self.closed {
            return Err("CDP_CLOSED".to_string());
        }
        loop {
            if let Some(id) = choose_page_target(self.events.iter()) {
                self.events.retain(|e| {
                    e.get("method").and_then(Value::as_str) != Some("Target.targetCreated")
                });
                return Ok(id);
            }
            let msg = self.read_frame_deadline(deadline).map_err(|e| {
                if e == "CDP_TIMEOUT" {
                    "CDP_NO_TARGET".to_string()
                } else {
                    e
                }
            })?;
            if msg.get("method").is_some() {
                if let Some(ev) = self.handle_incoming(msg) {
                    self.push_event(ev);
                }
            }
        }
    }

    /// Ek getTargets snapshot: page mile toh id (about:blank
    /// pehle), warna None. Poll aur Hybrid dono yahi istemal
    /// karte hain taaki fast-path vyavhaar ek hi jagah rahe.
    fn get_targets_once(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        let rem = remaining_ms(deadline);
        if rem == 0 {
            return Ok(None);
        }
        self.target_stats.get_targets_calls += 1;
        let res = self.browser_call("Target.getTargets", json!({}), rem)?;
        let mut fallback: Option<String> = None;
        if let Some(infos) = res.get("targetInfos").and_then(|v| v.as_array()) {
            for info in infos {
                let is_page = info.get("type").and_then(|v| v.as_str()) == Some("page");
                if !is_page {
                    continue;
                }
                let tid = match info.get("targetId").and_then(|v| v.as_str()) {
                    Some(s) if !s.is_empty() => s,
                    _ => continue,
                };
                let url = info.get("url").and_then(|v| v.as_str()).unwrap_or("");
                if url == "about:blank" || url.starts_with("about:blank") {
                    return Ok(Some(tid.to_string()));
                }
                if fallback.is_none() {
                    fallback = Some(tid.to_string());
                }
            }
        }
        Ok(fallback)
    }

    /// COLD-03 default: pehle ek getTargets (fast regime — naap
    /// mein pehla jawab hi target laata hai), page na mile toh
    /// event wait (slow-target regime — 25 ms quantization nahi,
    /// baar-baar roundtrip nahi).
    fn acquire_target_hybrid(&mut self, deadline: Instant) -> Result<String, String> {
        if let Some(id) = self.get_targets_once(deadline)? {
            return Ok(id);
        }
        self.acquire_target_event(deadline)
    }

    /// COLD-03 ablation control: purana 25 ms getTargets poll,
    /// shabdashah waisa hi. Sirf NEXUS_TARGET_DISCOVERY=poll par.
    fn acquire_target_poll(&mut self, deadline: Instant) -> Result<String, String> {
        let mut target_id: Option<String> = None;
        while Instant::now() < deadline {
            target_id = self.get_targets_once(deadline)?;
            if target_id.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        target_id.ok_or_else(|| "CDP_NO_TARGET".to_string())
    }

    fn init_session(&mut self) -> Result<(), String> {
        self.init_session_with_mode(target_discovery_from_env())
    }

    fn init_session_with_mode(&mut self, mode: TargetDiscovery) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_millis(LAUNCH_TIMEOUT_MS);
        let discover_start = Instant::now();
        let target_id = match mode {
            TargetDiscovery::Hybrid => self.acquire_target_hybrid(deadline)?,
            TargetDiscovery::Event => self.acquire_target_event(deadline)?,
            TargetDiscovery::Poll => self.acquire_target_poll(deadline)?,
        };
        self.target_stats.mode = Some(mode.as_str());
        self.target_stats.target_wait_ms = Some(discover_start.elapsed().as_secs_f64() * 1000.0);
        self.main_target_id = Some(target_id.clone());

        let rem = remaining_ms(deadline);
        if rem == 0 {
            return Err("CDP_TIMEOUT".to_string());
        }
        let attach_start = Instant::now();
        let attach = self.browser_call(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
            rem,
        )?;
        self.target_stats.attach_ms = Some(attach_start.elapsed().as_secs_f64() * 1000.0);
        let session_id = attach
            .get("sessionId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "CDP_PROTOCOL_ERROR".to_string())?
            .to_string();
        self.session_id = Some(session_id);

        let rem = remaining_ms(deadline);
        if rem == 0 {
            return Err("CDP_TIMEOUT".to_string());
        }
        // COLD-02: pipeline the three domain enables in one
        // write; sequential roundtrips measured ~76 ms, pipelined
        // ~26 ms on the reference VM. Order on the wire is the
        // same; any error fails the whole init.
        let enables_start = Instant::now();
        self.call_batch(
            &[
                ("Page.enable", json!({})),
                // FENCE-01: loader-fenced lifecycle events.
                ("Page.setLifecycleEventsEnabled", json!({ "enabled": true })),
                ("Runtime.enable", json!({})),
            ],
            rem,
        )?;
        self.target_stats.enables_ms = Some(enables_start.elapsed().as_secs_f64() * 1000.0);

        // COLD-02: first ephemeral launch on this machine pays
        // the font scan; harvest its cache so later launches
        // seed from it. Best-effort, never fails init.
        // COLD-04: harvest named phase hai (valid seed par ~0).
        let harvest_start = Instant::now();
        if fontcache_seed_enabled() {
            if let Some(home) = self.ephemeral_home.clone() {
                let _ = harvest_fontcache(&home, &fontcache_seed_dir());
            }
        }
        self.target_stats.harvest_ms = Some(harvest_start.elapsed().as_secs_f64() * 1000.0);

        Ok(())
    }

    pub fn call(&mut self, method: &str, params: Value, timeout_ms: u64) -> Result<Value, String> {
        let sid = self
            .session_id
            .clone()
            .ok_or_else(|| "CDP_NO_SESSION".to_string())?;
        self.send_command(method, params, Some(&sid), timeout_ms)
    }

    /// TRADE-02: pipelined commands — saare frames pehle likho, phir
    /// responses id se match karke bheje gaye kram mein do. Click ke
    /// 3 mouse events sequential roundtrip mein dispatch ka sabse
    /// bada hissa the (audit: dispatch p50 10.5ms, confirm 0.54ms).
    /// Events (fetch-guard pauses samet) beech mein waisa hi handle
    /// hote hain jaisa send_command mein. Koi bhi error = poora batch
    /// fail; aadha dispatch kabhi success nahi banta.
    pub fn call_batch(
        &mut self,
        cmds: &[(&str, Value)],
        timeout_ms: u64,
    ) -> Result<Vec<Value>, String> {
        if self.closed {
            return Err("CDP_CLOSED".to_string());
        }
        let sid = self
            .session_id
            .clone()
            .ok_or_else(|| "CDP_NO_SESSION".to_string())?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut ids = Vec::with_capacity(cmds.len());
        let mut wire = Vec::new();
        for (method, params) in cmds {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            ids.push(id);
            let mut obj = Map::new();
            obj.insert("id".to_string(), Value::from(id));
            obj.insert("method".to_string(), Value::from(*method));
            obj.insert("params".to_string(), params.clone());
            obj.insert("sessionId".to_string(), Value::from(sid.as_str()));
            let mut frame = serde_json::to_vec(&Value::Object(obj))
                .map_err(|_| "CDP_SERIALIZE_ERROR".to_string())?;
            frame.push(0);
            wire.extend_from_slice(&frame);
        }
        self.write_all_deadline(&wire, deadline)?;
        let mut results: Vec<Option<Value>> = ids.iter().map(|_| None).collect();
        let mut remaining = ids.len();
        while remaining > 0 {
            let mut msg = self.read_frame_deadline(deadline)?;
            if let Some(msg_id) = msg.get("id").and_then(|v| v.as_u64()) {
                if let Some(pos) = ids.iter().position(|&i| i == msg_id) {
                    if results[pos].is_none() {
                        if let Some(err) = msg.get("error") {
                            if !err.is_null() {
                                return Err("CDP_REMOTE_ERROR".to_string());
                            }
                        }
                        results[pos] = Some(
                            msg.get_mut("result")
                                .map(Value::take)
                                .unwrap_or_else(|| Value::Object(Map::new())),
                        );
                        remaining -= 1;
                    }
                }
                continue;
            }
            if msg.get("method").is_some() {
                if let Some(ev) = self.handle_incoming(msg) {
                    self.push_event(ev);
                }
            }
        }
        Ok(results.into_iter().map(|r| r.unwrap()).collect())
    }

    /// FILL-01: fire-and-forget safai call (Runtime.releaseObject).
    /// Frame likh kar turant laut aao; jawab baad ki kisi call ke
    /// read loop mein id-match na hone par skip ho jata hai
    /// (send_command/call_batch dono ajnabi id chhod dete hain).
    /// Sirf un calls ke liye jinka natija kabhi padha nahi jata —
    /// objectId dobara istemal nahi hota, isliye release ka
    /// intezaar shudh kharcha tha (fill ke 5 turn mein se 1).
    pub fn call_detached(&mut self, method: &str, params: Value) {
        if self.closed {
            return;
        }
        let Some(sid) = self.session_id.clone() else {
            return;
        };
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::from(id));
        obj.insert("method".to_string(), Value::from(method));
        obj.insert("params".to_string(), params);
        obj.insert("sessionId".to_string(), Value::from(sid.as_str()));
        let Ok(mut frame) = serde_json::to_vec(&Value::Object(obj)) else {
            return;
        };
        frame.push(0);
        let deadline = Instant::now() + Duration::from_millis(1000);
        let _ = self.write_all_deadline(&frame, deadline);
    }

    pub fn browser_call(
        &mut self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        self.send_command(method, params, None, timeout_ms)
    }

    pub fn wait_event(&mut self, method: &str, timeout_ms: u64) -> Result<Value, String> {
        if self.closed {
            return Err("CDP_CLOSED".to_string());
        }

        if let Some(idx) = self
            .events
            .iter()
            .position(|ev| self.event_matches(ev, method))
        {
            let ev = self.events.remove(idx).unwrap();
            return Ok(ev
                .get("params")
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new())));
        }

        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let msg = self.read_frame_deadline(deadline)?;
            if msg.get("method").is_some() {
                if let Some(ev) = self.handle_incoming(msg) {
                    if self.event_matches(&ev, method) {
                        return Ok(ev
                            .get("params")
                            .cloned()
                            .unwrap_or_else(|| Value::Object(Map::new())));
                    }
                    self.push_event(ev);
                }
            }
        }
    }

    /// FENCE-01: lifecycle completion fenced to one document.
    /// `Page.loadEventFired` carries no frame/loader identity, so a
    /// stale document finishing late could complete the current
    /// navigation. `Page.lifecycleEvent` carries (frameId, loaderId,
    /// name); only an exact session+frame+loader+name match counts.
    /// Buffered matches are accepted (the event may precede the
    /// Page.navigate response); stale events stay buffered and never
    /// complete this wait. No fallback to the plain load event.
    pub fn wait_lifecycle(
        &mut self,
        frame_id: Option<&str>,
        loader_id: &str,
        name: &str,
        timeout_ms: u64,
    ) -> Result<(), String> {
        let session = self.session_id.clone();
        self.wait_matching(timeout_ms, |ev| {
            lifecycle_event_matches(ev, session.as_deref(), frame_id, loader_id, name)
        })
    }

    /// FENCE-01: same-document navigation has no loader or attempt
    /// token. Completion requires the same frame and the expected
    /// destination URL (exact string match, no canonicalisation).
    /// Callers clear events before dispatch, but clearing is NOT an
    /// attempt fence: a delayed event from an earlier attempt to the
    /// same frame+destination arriving after the clear is
    /// indistinguishable from the current attempt's event and will
    /// complete this wait. That case is explicitly ambiguous
    /// (Dot review 2026-12-19); do not claim stronger correlation
    /// than frame+destination.
    pub fn wait_same_document(
        &mut self,
        frame_id: Option<&str>,
        url: &str,
        timeout_ms: u64,
    ) -> Result<(), String> {
        let session = self.session_id.clone();
        self.wait_matching(timeout_ms, |ev| {
            same_document_event_matches(ev, session.as_deref(), frame_id, url)
        })
    }

    fn wait_matching<F: Fn(&Value) -> bool>(
        &mut self,
        timeout_ms: u64,
        matches: F,
    ) -> Result<(), String> {
        if self.closed {
            return Err("CDP_CLOSED".to_string());
        }
        if let Some(idx) = self.events.iter().position(&matches) {
            self.events.remove(idx);
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let msg = self.read_frame_deadline(deadline)?;
            if msg.get("method").is_some() {
                if let Some(ev) = self.handle_incoming(msg) {
                    if matches(&ev) {
                        return Ok(());
                    }
                    self.push_event(ev);
                }
            }
        }
    }

    pub fn clear_events(&mut self) {
        self.events.clear();
    }

    /// Install the bundle document guard. Must be set before
    /// `Fetch.enable` so no paused request can arrive unguarded.
    /// `main_frame_id` splits blocked counts main vs subframe; the
    /// main frame id is stable across navigations.
    pub fn set_fetch_guard(&mut self, guard: FetchGuard, main_frame_id: Option<String>) {
        self.fetch_guard = Some(guard);
        self.main_frame_id = main_frame_id;
    }

    pub fn set_send_guard(&mut self, guard: SendGuard) {
        self.send_guard = Some(guard);
    }

    pub fn set_paying(&mut self, on: bool) {
        self.paying = on;
    }

    /// Hold mode asks a person about each request; without it, only what the
    /// permission names may be sent.
    fn send_refused(&self, msg: &Value) -> bool {
        let Some(guard) = self.send_guard.as_ref() else {
            return false;
        };
        if self.paying || self.consent_hold.is_some() {
            return false;
        }
        let r = &msg["params"]["request"];
        match (r["method"].as_str(), r["url"].as_str()) {
            (Some(method), Some(url)) => !guard(method, url),
            _ => true,
        }
    }

    pub fn fetch_blocked(&self) -> FetchBlocked {
        self.fetch_blocked.clone()
    }

    /// BET1-CONSENT-02 hooks (consent_hold.rs owns the logic).
    pub fn fetch_guard_active(&self) -> bool {
        self.fetch_guard.is_some()
    }

    pub fn consent_hold(&self) -> Option<&crate::consent_hold::ConsentHold> {
        self.consent_hold.as_ref()
    }

    pub fn consent_hold_mut(&mut self) -> Option<&mut crate::consent_hold::ConsentHold> {
        self.consent_hold.as_mut()
    }

    pub fn set_consent_hold(&mut self, hold: crate::consent_hold::ConsentHold) {
        self.consent_hold = Some(hold);
    }

    pub fn take_consent_hold(&mut self) -> Option<crate::consent_hold::ConsentHold> {
        self.consent_hold.take()
    }

    /// W4: a command on `session` (main session when None).
    pub fn call_in_session(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let sid = session
            .map(str::to_string)
            .or_else(|| self.session_id.clone())
            .ok_or_else(|| "CDP_NO_SESSION".to_string())?;
        self.send_command(method, params, Some(&sid), timeout_ms)
    }

    /// Fire-and-forget answer to a paused request (main session when
    /// `session` is None). False when the write failed.
    pub fn reply_detached(&mut self, method: &str, params: Value, session: Option<&str>) -> bool {
        let session = session
            .map(str::to_string)
            .or_else(|| self.session_id.clone());
        self.write_detached(method, params, session.as_deref())
            .is_some()
    }

    /// Runs the consent hold on one paused request. True when it
    /// answered or kept the pause (held / failed closed); false means
    /// the caller continues it as before.
    fn consent_paused(&mut self, msg: &Value) -> bool {
        let Some(hold) = self.consent_hold.as_mut() else {
            return false;
        };
        let session = msg.get("sessionId").and_then(Value::as_str);
        let params = msg.get("params").unwrap_or(&Value::Null);
        let armed = crate::consent_hold::armed_now();
        match hold.on_paused(session, params, armed, crate::consent::now_ms()) {
            crate::consent_hold::PausedDecision::Continue => false,
            crate::consent_hold::PausedDecision::Held(_) => true,
            crate::consent_hold::PausedDecision::Fail(_) => {
                if let Some(rid) = params.get("requestId").and_then(Value::as_str) {
                    let rid = rid.to_string();
                    let session = session.map(str::to_string);
                    self.reply_detached(
                        "Fetch.failRequest",
                        json!({ "requestId": rid, "errorReason": "BlockedByClient" }),
                        session.as_deref(),
                    );
                }
                true
            }
        }
    }

    pub fn has_egress_gate(&self) -> bool {
        self.egress_gate.is_some()
    }

    pub fn egress_bundle_id(&self) -> Option<&str> {
        self.egress_bundle_id.as_deref()
    }

    pub fn proxy_egress_stats(&self) -> Option<crate::proxy::EgressStats> {
        self.egress_gate.as_ref().map(|g| g.stats())
    }

    #[cfg(test)]
    pub(crate) fn test_bare_chrome(with_gate: bool, egress_bundle_id: Option<String>) -> Self {
        let egress_gate = with_gate
            .then(|| crate::proxy::start_egress_gate(Arc::new(|_, _| true), None, None).unwrap());
        Self {
            child: None,
            _proxy_bridge: None,
            egress_gate,
            egress_bundle_id,
            write_fd: None,
            read_fd: None,
            _temp_dir: None,
            ephemeral_home: None,
            read_buf: Vec::new(),
            next_id: 1,
            session_id: Some("s1".into()),
            events: VecDeque::new(),
            closed: false,
            term_flag: None,
            closing: false,
            fetch_guard: None,
            send_guard: None,
            catch: None,
            paying: false,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
            consent_hold: None,
            light: false,
            light_refused: None,
            target_stats: TargetStats::default(),
        }
    }

    /// Route one incoming CDP frame: a paused Fetch request is
    /// answered immediately (continue/fail) and never buffered —
    /// its params carry request headers, which must not sit in the
    /// event queue. Everything else goes through event sanitizing.
    fn handle_incoming(&mut self, msg: Value) -> Option<Value> {
        match msg.get("method").and_then(Value::as_str) {
            Some("Fetch.requestPaused") => {
                self.answer_paused(&msg);
                None
            }
            // The page dropped a request that a person may be looking at.
            Some("Network.loadingFailed")
                if self.consent_hold.is_some() && msg["params"]["canceled"] == true =>
            {
                if let (Some(h), Some(id)) = (
                    self.consent_hold.as_mut(),
                    msg["params"]["requestId"].as_str(),
                ) {
                    h.on_dropped(id);
                }
                sanitize_incoming_event(msg)
            }
            // POPUP-01: attach events carry target URLs (query
            // strings can carry secrets) — handled synchronously,
            // never buffered.
            Some("Target.attachedToTarget") => {
                self.handle_attached(&msg);
                None
            }
            Some("Target.detachedFromTarget") => {
                if let Some(sid) = msg
                    .get("params")
                    .and_then(|p| p.get("sessionId"))
                    .and_then(Value::as_str)
                {
                    self.guarded_sessions.remove(sid);
                    self.pending_guarded_release.retain(|_, (s, _, _)| s != sid);
                }
                None
            }
            _ => sanitize_incoming_event(msg),
        }
    }

    /// Fire-and-forget CDP command; returns its id so a caller can
    /// correlate the response when it surfaces in a read loop.
    /// Waiting for the response here would re-enter the read loop.
    fn write_detached(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Option<u64> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::from(id));
        obj.insert("method".to_string(), Value::from(method));
        obj.insert("params".to_string(), params);
        if let Some(sid) = session_id {
            obj.insert("sessionId".to_string(), Value::from(sid));
        }
        let mut frame = serde_json::to_vec(&Value::Object(obj)).ok()?;
        frame.push(0);
        self.write_all_deadline(&frame, Instant::now() + Duration::from_millis(1000))
            .ok()?;
        Some(id)
    }

    /// POPUP-01: a new target attached paused (waitForDebuggerOnStart).
    /// Foreign page/webview targets are closed before their document
    /// loads; declared ones get the same Fetch document guard as the
    /// main page and are released only once arming is confirmed
    /// (see pending_guarded_release). Foreign OOPIF subframes stay
    /// paused — contained, document never loads. Workers and other
    /// internal targets release immediately so pages never wedge.
    fn handle_attached(&mut self, msg: &Value) {
        let Some(guard) = self.fetch_guard.clone() else {
            // Auto-attach is only armed in bundle mode; without a
            // guard, release rather than wedge the browser.
            if let Some(sid) = msg
                .get("params")
                .and_then(|p| p.get("sessionId"))
                .and_then(Value::as_str)
            {
                let sid = sid.to_string();
                self.write_detached("Runtime.runIfWaitingForDebugger", json!({}), Some(&sid));
            }
            return;
        };
        match popup_attach_decision(msg, self.main_target_id.as_deref(), &*guard) {
            PopupDecision::Close { target_id, url } => {
                self.fetch_blocked.popup += 1;
                self.fetch_blocked.last_host = Some(blocked_host_label(&url));
                self.write_detached("Target.closeTarget", json!({ "targetId": target_id }), None);
            }
            PopupDecision::Hold { url } => {
                self.fetch_blocked.sub += 1;
                self.fetch_blocked.last_host = Some(blocked_host_label(&url));
            }
            PopupDecision::TerminateWorker { target_id, url } => {
                self.fetch_blocked.egress += 1;
                self.fetch_blocked.last_host = Some(blocked_host_label(&url));
                self.write_detached("Target.closeTarget", json!({ "targetId": target_id }), None);
            }
            PopupDecision::GuardedRelease {
                session_id,
                target_id,
                kind,
            } => {
                self.guarded_sessions
                    .insert(session_id.clone(), (kind, target_id.clone()));
                let armed = self.write_detached(
                    "Fetch.enable",
                    json!({
                        // EGRESS-01: no resourceType filter — every
                        // request pauses for the territory check.
                        "patterns": [{
                            "urlPattern": "*",
                            "requestStage": "Request"
                        }],
                        "handleAuthRequests": false
                    }),
                    Some(&session_id),
                );
                match armed {
                    Some(id) => {
                        self.pending_guarded_release
                            .insert(id, (session_id, target_id, kind));
                    }
                    None => {
                        // Could not even ask: close, never release
                        // an unguarded target.
                        self.guarded_sessions.remove(&session_id);
                        if kind == GuardedKind::Worker {
                            self.fetch_blocked.egress += 1;
                        } else {
                            self.fetch_blocked.popup += 1;
                        }
                        self.write_detached(
                            "Target.closeTarget",
                            json!({ "targetId": target_id }),
                            None,
                        );
                    }
                }
            }
            PopupDecision::Release { session_id } => {
                self.write_detached(
                    "Runtime.runIfWaitingForDebugger",
                    json!({}),
                    Some(&session_id),
                );
            }
            PopupDecision::Ignore => {}
        }
    }

    /// POPUP-01/EGRESS-02: a Fetch.enable response for a paused
    /// popup/OOPIF/worker surfaced in a read loop. Confirmed arming
    /// releases the target. For workers, `-32601` (method not found)
    /// resumes gate-only when the SOCKS5 egress gate is active; any
    /// other worker error (or `-32601` without the gate) terminates
    /// the target. Popup and iframe errors always close.
    fn settle_guarded_release(&mut self, msg: &Value) {
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some((session_id, target_id, kind)) = self.pending_guarded_release.remove(&id) else {
            return;
        };
        if let Some(err) = msg.get("error").filter(|e| !e.is_null()) {
            self.guarded_sessions.remove(&session_id);
            let err_code = err.get("code").and_then(Value::as_i64);
            if kind == GuardedKind::Worker && err_code == Some(-32601) && self.egress_gate.is_some()
            {
                self.write_detached(
                    "Runtime.runIfWaitingForDebugger",
                    json!({}),
                    Some(&session_id),
                );
            } else {
                if kind == GuardedKind::Worker {
                    self.fetch_blocked.egress += 1;
                } else {
                    self.fetch_blocked.popup += 1;
                }
                self.write_detached("Target.closeTarget", json!({ "targetId": target_id }), None);
            }
        } else {
            self.write_detached(
                "Runtime.runIfWaitingForDebugger",
                json!({}),
                Some(&session_id),
            );
        }
    }

    fn answer_paused(&mut self, msg: &Value) {
        let Some(guard) = self.fetch_guard.clone() else {
            // BET1-CONSENT-02: hold mode without a bundle owns Fetch on
            // the main session only; anything not held continues.
            let msg_session = msg.get("sessionId").and_then(Value::as_str);
            let main = msg_session.is_none() || msg_session == self.session_id.as_deref();
            if main && self.consent_hold.is_some() && !self.consent_paused(msg) {
                if let Some((request_id, ..)) = fetch_paused_parts(msg) {
                    self.reply_detached(
                        "Fetch.continueRequest",
                        json!({ "requestId": request_id }),
                        msg_session,
                    );
                }
            }
            return;
        };
        // Only pauses on sessions we guard are ours to answer: the
        // main session, or a declared popup/OOPIF session armed by
        // handle_attached. Any other session's request stays paused
        // (contained, fail-closed).
        let msg_session = msg.get("sessionId").and_then(Value::as_str);
        let kind = match msg_session {
            Some(sid) if Some(sid) == self.session_id.as_deref() => None,
            Some(sid) => match self.guarded_sessions.get(sid) {
                Some((k, t)) => Some((*k, t.clone())),
                None => return,
            },
            None => None,
        };
        let Some((request_id, url, frame_id, resource_type, referer_host)) =
            fetch_paused_parts(msg)
        else {
            return;
        };
        // EGRESS-01: every paused request is territory-checked,
        // documents and subresources alike.
        let is_document = resource_type == "Document";
        let territory_allow = egress_allow(&resource_type, &url, &*guard);
        // ADBLOCK-01: network-only ad/tracker block, applied only
        // to requests territory already allows. Main-frame
        // documents are never blocked; unknown frame identity on
        // the main session counts as main (never break a chosen
        // navigation on a guess). Counted apart from egress so a
        // blocked ad never fails the op like a territory breach.
        let is_main_document = is_document
            && kind.is_none()
            && match (&frame_id, &self.main_frame_id) {
                (Some(f), Some(m)) => f == m,
                _ => true,
            };
        let ad_block = territory_allow
            && crate::adblock::enabled()
            && crate::adblock::is_ad_request_ctx(&crate::adblock::RequestCtx {
                url: &url,
                is_main_document,
                resource_type: Some(&resource_type),
                page_host: referer_host.as_deref(),
            });
        if ad_block {
            self.fetch_blocked.adblock += 1;
            self.fetch_blocked.last_host = Some(blocked_host_label(&url));
        }
        let allow = territory_allow && !ad_block;
        if !territory_allow {
            match kind.as_ref().map(|(k, _)| *k) {
                // EGRESS-02: blocked worker document/script/subresource
                // always counts as egress, never main or popup.
                Some(GuardedKind::Worker) => self.fetch_blocked.egress += 1,
                _ if !is_document => self.fetch_blocked.egress += 1,
                Some(GuardedKind::Popup) => self.fetch_blocked.popup += 1,
                Some(GuardedKind::Iframe) => self.fetch_blocked.sub += 1,
                None => {
                    let is_main = match (&frame_id, &self.main_frame_id) {
                        (Some(f), Some(m)) => f == m,
                        // Unknown frame identity: count as main so
                        // the op fails closed rather than reporting
                        // success.
                        _ => true,
                    };
                    if is_main {
                        self.fetch_blocked.main += 1;
                    } else {
                        self.fetch_blocked.sub += 1;
                    }
                }
            }
            self.fetch_blocked.last_host = Some(blocked_host_label(&url));
        }
        let in_territory = allow;
        let caught = allow && is_document && kind.is_none() && self.catch.is_some();
        if let Some(c) = self.catch.as_mut().filter(|_| caught) {
            c.push(msg["params"]["request"].clone());
        }
        let allow = allow && !caught;
        let allow = allow && !self.send_refused(msg);
        if in_territory && !allow {
            self.fetch_blocked.sends += 1;
            self.fetch_blocked.last_host = Some(blocked_host_label(&url));
        }
        // BET1-CONSENT-02: what the guard allows may still be held.
        if allow && self.consent_hold.is_some() && self.consent_paused(msg) {
            return;
        }
        let (method, params) = if allow {
            ("Fetch.continueRequest", json!({ "requestId": request_id }))
        } else if !is_document || ad_block {
            // Subresources fail as a network error the page can
            // handle (script onerror, fetch rejection, broken
            // image) — a synthetic 204 would lie to page code
            // that data arrived. The foreign server is never hit.
            (
                "Fetch.failRequest",
                json!({ "requestId": request_id, "errorReason": "BlockedByClient" }),
            )
        } else {
            // Fulfill 204 instead of failing: a failed main-frame
            // navigation commits Chrome's error page and destroys
            // the declared page the agent was working on, while a
            // 204 leaves the current document in place (verified
            // live, FETCH-01). The foreign server is never hit
            // either way; the op still reports BUNDLE_NOT_ALLOWED
            // via the blocked counter.
            (
                "Fetch.fulfillRequest",
                json!({
                    "requestId": request_id,
                    "responseCode": 204,
                    "responseHeaders": [],
                }),
            )
        };
        // Fire-and-forget: waiting for this response inside a read
        // loop would re-enter the loop. The response id is skipped
        // by send_command/wait loops when it arrives. A failed
        // write leaves the request paused — contained, and the
        // waiting op times out fail-closed. The answer goes to the
        // session that paused, popup sessions included.
        let reply_session = msg_session
            .map(str::to_string)
            .or_else(|| self.session_id.clone());
        self.write_detached(method, params, reply_session.as_deref());
        // POPUP-01: a popup whose document was just blocked is
        // closed outright — a blank foreign popup left open is a
        // loaded gun for later opener-script navigation, and the
        // agent never drives popups anyway. (Declared popups that
        // stay inside territory are left alone, and so is one whose
        // document was only an ad.)
        if !allow && !ad_block && is_document {
            if let Some((GuardedKind::Popup, target_id)) = kind {
                self.write_detached("Target.closeTarget", json!({ "targetId": target_id }), None);
            }
        }
    }

    /// Navigation signals from events buffered so far (no I/O).
    pub fn buffered_nav_signal(&self) -> NavSignal {
        let events: Vec<Value> = self.events.iter().cloned().collect();
        nav_signal_from_events(&events, self.session_id.as_deref())
    }

    /// Waits for any of `methods`, buffering other events. Returns the
    /// matched method, or None on timeout/transport end. Used for
    /// bounded post-action navigation settle: callers pass a short
    /// budget and treat None as "no navigation started".
    pub fn wait_any_event(&mut self, methods: &[&str], timeout_ms: u64) -> Option<String> {
        if self.closed {
            return None;
        }
        for ev in self.events.iter() {
            for m in methods {
                if self.event_matches(ev, m) {
                    return Some((*m).to_string());
                }
            }
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let msg = self.read_frame_deadline(deadline).ok()?;
            if msg.get("method").is_some() {
                if let Some(ev) = self.handle_incoming(msg) {
                    let matched = methods
                        .iter()
                        .find(|m| self.event_matches(&ev, m))
                        .map(|m| (*m).to_string());
                    self.push_event(ev);
                    if matched.is_some() {
                        return matched;
                    }
                }
            }
        }
    }

    /// Consumes sanitized `Network.responseReceived` Document events and returns
    /// the final HTTP status matching `(frame_id, loader_id)` if present.
    pub fn take_document_status(
        &mut self,
        frame_id: Option<&str>,
        loader_id: Option<&str>,
    ) -> Option<u64> {
        let mut matched_status: Option<u64> = None;
        let cur_sid = self.session_id.clone();
        let mut retained = VecDeque::with_capacity(self.events.len());

        while let Some(ev) = self.events.pop_front() {
            if ev.get("method").and_then(Value::as_str) == Some("Network.responseReceived") {
                let sid_ok = match (
                    ev.get("sessionId").and_then(Value::as_str),
                    cur_sid.as_deref(),
                ) {
                    (Some(a), Some(b)) => a == b,
                    _ => true,
                };
                if sid_ok {
                    if let (Some(fid), Some(lid)) = (frame_id, loader_id) {
                        let params = ev.get("params");
                        let ev_fid = params
                            .and_then(|p| p.get("frameId"))
                            .and_then(Value::as_str);
                        let ev_lid = params
                            .and_then(|p| p.get("loaderId"))
                            .and_then(Value::as_str);
                        let ev_type = params.and_then(|p| p.get("type")).and_then(Value::as_str);
                        if ev_type == Some("Document") && ev_fid == Some(fid) && ev_lid == Some(lid)
                        {
                            if let Some(st) =
                                params.and_then(|p| p.get("status")).and_then(Value::as_u64)
                            {
                                matched_status = Some(st);
                            }
                        }
                    }
                }
                continue;
            }
            retained.push_back(ev);
        }
        self.events = retained;
        matched_status
    }

    pub fn close(&mut self) {
        if self.closed && self.child.is_none() {
            return;
        }
        // From here the term flag must not interrupt: Browser.close
        // is the graceful path the signal asked for.
        self.closing = true;
        // Graceful Browser.close first so persistent profiles flush
        // cookies/session state to disk before the process group is killed.
        let _ = self.browser_call("Browser.close", json!({}), 2000);
        self.closed = true;
        self.write_fd = None;
        self.read_fd = None;

        if let Some(mut child) = self.child.take() {
            let pid = child.id() as libc::pid_t;
            // Give Browser.close time to flush profile state and exit on
            // its own before escalating to signals.
            let grace = Instant::now() + Duration::from_millis(3000);
            let mut exited = false;
            while Instant::now() < grace {
                if let Ok(Some(_)) = child.try_wait() {
                    exited = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            match if exited {
                Ok(Some(child.wait().unwrap()))
            } else {
                child.try_wait()
            } {
                Ok(Some(_)) => {}
                _ => {
                    unsafe {
                        libc::kill(-pid, libc::SIGTERM);
                    }
                    let deadline = Instant::now() + Duration::from_millis(2000);
                    let mut exited = false;
                    while Instant::now() < deadline {
                        if let Ok(Some(_)) = child.try_wait() {
                            exited = true;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if !exited {
                        unsafe {
                            libc::kill(-pid, libc::SIGKILL);
                        }
                    }
                    let _ = child.wait();
                }
            }
        }
    }

    fn event_matches(&self, ev: &Value, method: &str) -> bool {
        if ev.get("method").and_then(|v| v.as_str()) != Some(method) {
            return false;
        }
        match (
            ev.get("sessionId").and_then(|v| v.as_str()),
            self.session_id.as_deref(),
        ) {
            (Some(ev_sid), Some(cur_sid)) => ev_sid == cur_sid,
            _ => true,
        }
    }

    fn push_event(&mut self, ev: Value) {
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(ev);
    }

    fn send_command(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        if self.closed {
            return Err("CDP_CLOSED".to_string());
        }

        #[cfg(test)]
        let _span = crate::engine::timeline::command(method, &params);
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);

        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::from(id));
        obj.insert("method".to_string(), Value::from(method));
        obj.insert("params".to_string(), params);
        if let Some(sid) = session_id {
            obj.insert("sessionId".to_string(), Value::from(sid));
        }

        let mut frame = serde_json::to_vec(&Value::Object(obj))
            .map_err(|_| "CDP_SERIALIZE_ERROR".to_string())?;
        frame.push(0);

        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        #[cfg(test)]
        if method == "Runtime.callFunctionOn" {
            crate::engine::timeline::dispatch();
        }
        self.write_all_deadline(&frame, deadline)?;

        loop {
            let mut msg = self.read_frame_deadline(deadline)?;
            if let Some(msg_id) = msg.get("id").and_then(|v| v.as_u64()) {
                if msg_id == id {
                    if let Some(err) = msg.get("error") {
                        if !err.is_null() {
                            note_remote_error(err);
                            return Err("CDP_REMOTE_ERROR".to_string());
                        }
                    }
                    return Ok(msg
                        .get_mut("result")
                        .map(Value::take)
                        .unwrap_or_else(|| Value::Object(Map::new())));
                }
                continue;
            }
            if msg.get("method").is_some() {
                if let Some(ev) = self.handle_incoming(msg) {
                    self.push_event(ev);
                }
            }
        }
    }

    fn write_all_deadline(&self, data: &[u8], deadline: Instant) -> Result<(), String> {
        let fd = self
            .write_fd
            .as_ref()
            .map(|p| p.as_raw())
            .ok_or_else(|| "CDP_CLOSED".to_string())?;

        let mut written = 0usize;
        while written < data.len() {
            if term_interrupted(self.term_flag.as_ref(), self.closing) {
                return Err("CDP_INTERRUPTED".to_string());
            }
            let timeout = poll_timeout_ms(deadline)?.min(100);
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd as *mut libc::pollfd, 1, timeout) };
            if rc < 0 {
                if last_errno() == libc::EINTR {
                    continue;
                }
                return Err("CDP_IO_ERROR".to_string());
            }
            if rc == 0 {
                continue;
            }
            if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                return Err("CDP_EOF".to_string());
            }
            if (pfd.revents & libc::POLLOUT) == 0 {
                continue;
            }

            let n = unsafe {
                libc::write(
                    fd,
                    data[written..].as_ptr() as *const libc::c_void,
                    data.len() - written,
                )
            };
            if n > 0 {
                written += n as usize;
            } else if n == 0 {
                return Err("CDP_IO_ERROR".to_string());
            } else {
                let err = last_errno();
                if err == libc::EINTR || err == libc::EAGAIN || err == libc::EWOULDBLOCK {
                    continue;
                }
                if err == libc::EPIPE {
                    return Err("CDP_EOF".to_string());
                }
                return Err("CDP_IO_ERROR".to_string());
            }
        }
        Ok(())
    }

    fn read_frame_deadline(&mut self, deadline: Instant) -> Result<Value, String> {
        let fd = self
            .read_fd
            .as_ref()
            .map(|p| p.as_raw())
            .ok_or_else(|| "CDP_CLOSED".to_string())?;

        let mut tmp = [0u8; 8192];
        let mut scanned = 0;
        loop {
            if let Some(offset) = self.read_buf[scanned..].iter().position(|&b| b == 0) {
                let pos = scanned + offset;
                let parsed = serde_json::from_slice(&self.read_buf[..pos]);
                self.read_buf.drain(..=pos);
                if pos == 0 {
                    scanned = 0;
                    continue;
                }
                let parsed = parsed.map_err(|_| "CDP_PROTOCOL_ERROR".to_string())?;
                // POPUP-01: every read loop funnels through here, so
                // a guarded target's Fetch.enable response settles
                // its release no matter which op is reading. The
                // response itself is still returned; callers skip
                // ids they did not send.
                self.settle_guarded_release(&parsed);
                return Ok(parsed);
            }
            scanned = self.read_buf.len();

            if term_interrupted(self.term_flag.as_ref(), self.closing) {
                return Err("CDP_INTERRUPTED".to_string());
            }
            // Poll in short slices so the term flag is re-checked
            // promptly even when the op deadline is far away.
            let timeout = poll_timeout_ms(deadline)?.min(100);
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd as *mut libc::pollfd, 1, timeout) };
            if rc < 0 {
                if last_errno() == libc::EINTR {
                    continue;
                }
                return Err("CDP_IO_ERROR".to_string());
            }
            if rc == 0 {
                continue;
            }

            if (pfd.revents & libc::POLLIN) != 0 {
                let n = unsafe { libc::read(fd, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len()) };
                if n > 0 {
                    let count = n as usize;
                    if self.read_buf.len() + count > MAX_FRAME_BYTES {
                        return Err("CDP_FRAME_TOO_LARGE".to_string());
                    }
                    self.read_buf.extend_from_slice(&tmp[..count]);
                } else if n == 0 {
                    return Err("CDP_EOF".to_string());
                } else {
                    let err = last_errno();
                    if err == libc::EINTR || err == libc::EAGAIN || err == libc::EWOULDBLOCK {
                        continue;
                    }
                    return Err("CDP_IO_ERROR".to_string());
                }
            } else if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                return Err("CDP_EOF".to_string());
            }
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        self.close();
    }
}

/// Main-frame navigation signals extracted from buffered CDP events.
/// `frame_navigated` is set only for the main frame (no parentId);
/// subframe navigations do not replace the tracked document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NavSignal {
    pub started: bool,
    pub frame_navigated: bool,
    pub dom_content: bool,
    pub load: bool,
    pub navigated_url: Option<String>,
    pub navigated_loader: Option<String>,
}

thread_local! {
    static LAST_REMOTE_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

fn note_remote_error(err: &Value) {
    let m = err
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string);
    LAST_REMOTE_ERROR.with(|e| *e.borrow_mut() = m);
}

/// W4: message of the last CDP error answer on this thread (taken).
pub fn take_last_remote_error() -> Option<String> {
    LAST_REMOTE_ERROR.with(|e| e.borrow_mut().take())
}

pub fn nav_signal_from_events(events: &[Value], session_id: Option<&str>) -> NavSignal {
    let mut sig = NavSignal::default();
    for ev in events {
        if let (Some(ev_sid), Some(cur_sid)) =
            (ev.get("sessionId").and_then(Value::as_str), session_id)
        {
            if ev_sid != cur_sid {
                continue;
            }
        }
        match ev.get("method").and_then(Value::as_str) {
            Some("Page.frameStartedLoading") | Some("Page.frameScheduledNavigation") => {
                sig.started = true;
            }
            Some("Page.frameNavigated") => {
                let frame = ev.get("params").and_then(|p| p.get("frame"));
                let is_main = frame
                    .and_then(|f| f.get("parentId"))
                    .map(|p| p.is_null())
                    .unwrap_or(true);
                if is_main {
                    sig.frame_navigated = true;
                    sig.started = true;
                    if let Some(frame) = frame {
                        if let Some(u) = frame.get("url").and_then(Value::as_str) {
                            sig.navigated_url = Some(u.to_string());
                        }
                        if let Some(l) = frame.get("loaderId").and_then(Value::as_str) {
                            sig.navigated_loader = Some(l.to_string());
                        }
                    }
                }
            }
            Some("Page.domContentEventFired") => {
                sig.dom_content = true;
            }
            Some("Page.loadEventFired") => {
                sig.load = true;
                sig.dom_content = true;
            }
            _ => {}
        }
    }
    sig
}

/// POPUP-01 pure decision for one `Target.attachedToTarget` event.
/// The target is paused (waitForDebuggerOnStart) when this runs, so
/// every outcome is decided before its document can load.
#[derive(Debug, PartialEq)]
enum PopupDecision {
    /// Foreign page/webview: close before load.
    Close { target_id: String, url: String },
    /// Foreign OOPIF subframe: leave paused, never release.
    Hold { url: String },
    /// Foreign or unparseable worker/shared_worker/service_worker:
    /// never resume, close target, count egress + last host.
    TerminateWorker { target_id: String, url: String },
    /// Declared page/iframe/worker: arm Fetch guard, then release.
    GuardedRelease {
        session_id: String,
        target_id: String,
        kind: GuardedKind,
    },
    /// Main target itself, unknown/internal targets: just release.
    Release { session_id: String },
    /// Malformed event: do nothing (target stays paused, contained).
    Ignore,
}

fn popup_attach_decision(
    msg: &Value,
    main_target_id: Option<&str>,
    guard: &dyn Fn(&str) -> bool,
) -> PopupDecision {
    let Some(params) = msg.get("params") else {
        return PopupDecision::Ignore;
    };
    let (Some(session_id), Some(info)) = (
        params.get("sessionId").and_then(Value::as_str),
        params.get("targetInfo"),
    ) else {
        return PopupDecision::Ignore;
    };
    let (Some(target_id), Some(target_type)) = (
        info.get("targetId").and_then(Value::as_str),
        info.get("type").and_then(Value::as_str),
    ) else {
        return PopupDecision::Ignore;
    };
    if Some(target_id) == main_target_id {
        return PopupDecision::Release {
            session_id: session_id.to_string(),
        };
    }
    let url = info
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // Live-measured (POPUP-01): a fresh popup target attaches with
    // an EMPTY url, not its destination, and closing it wedges the
    // opener inside window.open. Empty therefore means "not yet
    // navigated", like about:blank: release only with the Fetch
    // guard armed, and let the document request itself be judged.
    let unjudged = url.is_empty();
    match target_type {
        "page" | "webview" => {
            if unjudged || guard(&url) {
                PopupDecision::GuardedRelease {
                    session_id: session_id.to_string(),
                    target_id: target_id.to_string(),
                    kind: GuardedKind::Popup,
                }
            } else {
                PopupDecision::Close {
                    target_id: target_id.to_string(),
                    url,
                }
            }
        }
        "iframe" => {
            if unjudged || guard(&url) {
                PopupDecision::GuardedRelease {
                    session_id: session_id.to_string(),
                    target_id: target_id.to_string(),
                    kind: GuardedKind::Iframe,
                }
            } else {
                PopupDecision::Hold { url }
            }
        }
        "worker" | "shared_worker" | "service_worker" => {
            if unjudged || egress_allow("Worker", &url, guard) {
                PopupDecision::GuardedRelease {
                    session_id: session_id.to_string(),
                    target_id: target_id.to_string(),
                    kind: GuardedKind::Worker,
                }
            } else {
                PopupDecision::TerminateWorker {
                    target_id: target_id.to_string(),
                    url,
                }
            }
        }
        // ORIGIN-GUARD subset (agent23): only the browser target
        // itself releases unguarded. Unknown/worklet/background
        // types stay paused (contained) in bundle mode instead of
        // releasing with no Fetch guard armed.
        "browser" => PopupDecision::Release {
            session_id: session_id.to_string(),
        },
        _ => PopupDecision::Hold { url },
    }
}

/// EGRESS-01 pure decision: may this paused request leave the
/// browser? Bundle territory covers every network request, not
/// just documents — a foreign script executes with page
/// privileges, a foreign pixel/fetch/beacon carries page data
/// out, a foreign stylesheet can exfiltrate through selectors.
/// The one non-network exception is a non-document `data:` URL
/// (inline bytes, no server exists to hit); a `data:` document
/// still goes through the guard, which refuses it. Everything
/// else — http(s), ws(s), blob: (guard checks the inner origin),
/// file:, extension schemes, unparseable — is the guard's call,
/// fail-closed.
pub fn egress_allow(resource_type: &str, url: &str, guard: &dyn Fn(&str) -> bool) -> bool {
    if resource_type != "Document" && url.trim_start().starts_with("data:") {
        return true;
    }
    guard(url)
}

/// Extract (requestId, url, frameId, resourceType, refererHost)
/// from a `Fetch.requestPaused` event. None when the event is
/// malformed — an unanswerable pause stays paused (contained).
/// Referer host (host only) is the page host for adblock
/// $third-party/$domain= options; it is never stored or logged.
type FetchPausedParts = (String, String, Option<String>, String, Option<String>);

fn fetch_paused_parts(msg: &Value) -> Option<FetchPausedParts> {
    let params = msg.get("params")?;
    let request_id = params.get("requestId").and_then(Value::as_str)?.to_string();
    let url = params
        .get("request")
        .and_then(|r| r.get("url"))
        .and_then(Value::as_str)?
        .to_string();
    let frame_id = params
        .get("frameId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let resource_type = params
        .get("resourceType")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let referer_host = params
        .get("request")
        .and_then(|r| r.get("headers"))
        .and_then(Value::as_object)
        .and_then(|headers| {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("referer"))
                .and_then(|(_, v)| v.as_str())
        })
        .and_then(|referer| {
            let rest = referer.split_once("://")?.1;
            let authority = rest.split(['/', '?', '#']).next()?;
            let hostport = authority.rsplit('@').next().unwrap_or(authority);
            let host = hostport.split(':').next().unwrap_or(hostport);
            (!host.is_empty()).then(|| host.to_ascii_lowercase())
        });
    Some((request_id, url, frame_id, resource_type, referer_host))
}

/// Host label for blocked stats: host only, never path/query.
fn blocked_host_label(url: &str) -> String {
    let trimmed = url.trim();
    let target = trimmed.strip_prefix("blob:").unwrap_or(trimmed);
    match url::Url::parse(target) {
        Ok(u) => u
            .host_str()
            .map(|h| h.to_ascii_lowercase())
            .unwrap_or_else(|| u.scheme().to_string()),
        Err(_) => "unparseable".to_string(),
    }
}

/// FENCE-01 pure matcher: exact (session, frame, loader, name).
/// A known session must match exactly — a missing session on the
/// event is ambiguous and rejected. Frame is checked when the
/// caller knows it; the loader alone is already document-unique.
pub fn lifecycle_event_matches(
    ev: &Value,
    session_id: Option<&str>,
    frame_id: Option<&str>,
    loader_id: &str,
    name: &str,
) -> bool {
    if ev.get("method").and_then(Value::as_str) != Some("Page.lifecycleEvent") {
        return false;
    }
    if let Some(sid) = session_id {
        if ev.get("sessionId").and_then(Value::as_str) != Some(sid) {
            return false;
        }
    }
    let params = ev.get("params");
    if let Some(fid) = frame_id {
        if params
            .and_then(|p| p.get("frameId"))
            .and_then(Value::as_str)
            != Some(fid)
        {
            return false;
        }
    }
    params
        .and_then(|p| p.get("loaderId"))
        .and_then(Value::as_str)
        == Some(loader_id)
        && params.and_then(|p| p.get("name")).and_then(Value::as_str) == Some(name)
}

/// FENCE-01 pure matcher for same-document completion.
pub fn same_document_event_matches(
    ev: &Value,
    session_id: Option<&str>,
    frame_id: Option<&str>,
    url: &str,
) -> bool {
    if ev.get("method").and_then(Value::as_str) != Some("Page.navigatedWithinDocument") {
        return false;
    }
    if let Some(sid) = session_id {
        if ev.get("sessionId").and_then(Value::as_str) != Some(sid) {
            return false;
        }
    }
    let params = ev.get("params");
    if let Some(fid) = frame_id {
        if params
            .and_then(|p| p.get("frameId"))
            .and_then(Value::as_str)
            != Some(fid)
        {
            return false;
        }
    }
    params.and_then(|p| p.get("url")).and_then(Value::as_str) == Some(url)
}

fn sanitize_incoming_event(msg: Value) -> Option<Value> {
    #[cfg(test)]
    if msg["method"] == "Tracing.dataCollected" {
        crate::engine::timeline::events(&msg["params"]["value"]);
        return None;
    }
    let method = msg.get("method").and_then(Value::as_str)?;
    // COLD-03: Target.* sirf init ke dauraan discovery se aata hai.
    // targetCreated sanitize hokar (targetId, type, blank/other)
    // bachta hai — URL query buffer mein kabhi nahi (POPUP-01 ki
    // wahi wajah: query mein secret ho sakta hai). Baaki Target.*
    // chatter (infoChanged/destroyed/crashed) kabhi wait nahi hoti
    // aur bounded buffer se FENCE-01 lifecycle events ko evict kar
    // sakti hai, isliye drop. attached/detached handle_incoming
    // pehle hi rok leta hai, yahan tak nahi aate.
    if method.starts_with("Target.") {
        if method != "Target.targetCreated" {
            return None;
        }
        let info = msg.get("params")?.get("targetInfo")?;
        let target_id = info.get("targetId").and_then(Value::as_str)?;
        let ty = info.get("type").and_then(Value::as_str)?;
        let url = info.get("url").and_then(Value::as_str).unwrap_or("");
        let blank = url == "about:blank" || url.starts_with("about:blank");
        return Some(json!({
            "method": "Target.targetCreated",
            "params": { "targetInfo": {
                "targetId": target_id,
                "type": ty,
                "url": if blank { "about:blank" } else { "other" },
            }},
        }));
    }
    // FENCE-01: lifecycle events are per-frame and chatty; only the
    // two completion names are ever waited on, so the rest never
    // enter (or evict from) the bounded event buffer.
    if method == "Page.lifecycleEvent" {
        return match msg
            .get("params")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
        {
            Some("DOMContentLoaded") | Some("load") => Some(msg),
            _ => None,
        };
    }
    if method.starts_with("Network.") {
        if method != "Network.responseReceived" {
            return None;
        }
        let params = msg.get("params").and_then(Value::as_object)?;
        if params.get("type").and_then(Value::as_str) != Some("Document") {
            return None;
        }
        let status = params
            .get("response")
            .and_then(|r| r.get("status"))
            .and_then(|s| {
                s.as_u64().or_else(|| {
                    s.as_f64()
                        .filter(|f| f.is_finite() && *f >= 0.0 && *f <= u64::MAX as f64)
                        .map(|f| f as u64)
                })
            })?;

        let mut clean_params = Map::new();
        clean_params.insert("type".to_string(), Value::String("Document".to_string()));
        clean_params.insert("status".to_string(), Value::from(status));
        if let Some(fid) = params.get("frameId").and_then(Value::as_str) {
            clean_params.insert("frameId".to_string(), Value::String(fid.to_string()));
        }
        if let Some(lid) = params.get("loaderId").and_then(Value::as_str) {
            clean_params.insert("loaderId".to_string(), Value::String(lid.to_string()));
        }

        let mut clean_ev = Map::new();
        clean_ev.insert(
            "method".to_string(),
            Value::String("Network.responseReceived".to_string()),
        );
        if let Some(sid) = msg.get("sessionId").and_then(Value::as_str) {
            clean_ev.insert("sessionId".to_string(), Value::String(sid.to_string()));
        }
        clean_ev.insert("params".to_string(), Value::Object(clean_params));
        return Some(Value::Object(clean_ev));
    }
    Some(msg)
}

#[cfg(test)]
mod chrome_discovery_tests {
    use super::*;

    // Env mutation is process-global; tests that touch
    // NEXUS_CHROME_PATH serialize on this lock.
    use super::{ChromeEnvRestore, CHROME_ENV_LOCK as ENV_LOCK};

    #[test]
    fn chrome_override_file_is_found() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = ChromeEnvRestore::capture();
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("chrome");
        std::fs::write(&fake, b"fake").unwrap();
        std::env::set_var("NEXUS_CHROME_PATH", &fake);
        assert_eq!(chrome_candidates()[0], fake.to_string_lossy());
        assert!(chrome_found());
        assert_eq!(
            resolve_chrome().as_deref(),
            Some(fake.to_string_lossy().as_ref())
        );
        std::env::remove_var("NEXUS_CHROME_PATH");
    }

    #[test]
    fn chrome_override_missing_file_fails_closed() {
        // Explicit override = exactly that binary (matching
        // scripts/check-chrome.sh). A broken override must not
        // silently fall back to a different Chrome: gate and engine
        // would disagree about which browser runs. This test is
        // deterministic on any machine because the override is the
        // only candidate.
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = ChromeEnvRestore::capture();
        std::env::set_var("NEXUS_CHROME_PATH", "/nonexistent/nexus-test-chrome");
        assert_eq!(
            chrome_candidates(),
            vec!["/nonexistent/nexus-test-chrome".to_string()]
        );
        assert_eq!(resolve_chrome(), None);
        assert!(!chrome_found());
        std::env::remove_var("NEXUS_CHROME_PATH");
    }

    #[test]
    fn term_flag_interrupts_waits_but_never_close() {
        let flag = Arc::new(AtomicBool::new(false));
        assert!(!term_interrupted(Some(&flag), false));
        assert!(!term_interrupted(None, false));
        flag.store(true, Ordering::Relaxed);
        assert!(term_interrupted(Some(&flag), false));
        // close() must complete Browser.close even when the signal
        // that triggered it is still raised.
        assert!(!term_interrupted(Some(&flag), true));
    }

    // Regression: Chrome arms PR_SET_PDEATHSIG against the thread that
    // forks it. Prelaunch therefore spawns on the long-lived calling
    // thread and only runs CDP init on the background thread; the
    // child must survive that thread's exit and stay reapable.
    #[test]
    fn spawned_child_survives_init_thread_exit() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = ChromeEnvRestore::capture();
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("chrome");
        std::fs::write(&fake, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("NEXUS_CHROME_PATH", &fake);

        // BROWSER-CLIENT-01: root par spawn preflight refuse karta
        // hai; ye test non-root par child-survival naapta hai.
        if super::running_as_root() {
            assert_eq!(
                Chrome::spawn(&LaunchOpts::default()).err().as_deref(),
                Some("ROOT_FORBIDDEN")
            );
            std::env::remove_var("NEXUS_CHROME_PATH");
            return;
        }
        let chrome = Chrome::spawn(&LaunchOpts::default()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(chrome);
        })
        .join()
        .unwrap();
        let mut chrome = rx.recv().unwrap();
        std::env::remove_var("NEXUS_CHROME_PATH");

        // Init thread is gone; the child must still be alive (no
        // PDEATHSIG kill) and close() must reap it via group kill.
        assert!(matches!(
            chrome.child.as_mut().unwrap().try_wait(),
            Ok(None)
        ));
        chrome.close();
        assert!(chrome.child.is_none());
    }

    // FETCH-01: paused-event parsing + host-only blocked labels.
    #[test]
    fn fetch_paused_parts_and_host_label() {
        let msg = json!({"method":"Fetch.requestPaused","sessionId":"s1","params":{
            "requestId":"r1","frameId":"F1","resourceType":"Document",
            "request":{"url":"http://localhost:9/foreign?token=secret","method":"GET","headers":{"Referer":"http://Example.COM:8080/page?x=1"}}}});
        let (rid, url, fid, rt, referer_host) = fetch_paused_parts(&msg).unwrap();
        assert_eq!(rid, "r1");
        assert_eq!(fid.as_deref(), Some("F1"));
        assert_eq!(rt, "Document");
        assert_eq!(referer_host.as_deref(), Some("example.com"));
        assert_eq!(blocked_host_label(&url), "localhost");
        assert_eq!(blocked_host_label("data:text/html,hi"), "data");
        assert_eq!(blocked_host_label(":::"), "unparseable");
        // Malformed pauses are unanswerable, never guessed.
        assert!(fetch_paused_parts(&json!({"params":{}})).is_none());
        assert!(fetch_paused_parts(&json!({})).is_none());
    }

    // EGRESS-01: bundle mode mein sirf Document nahi, har network
    // request territory se authorize hoga. Foreign script/pixel/
    // fetch/websocket = data exfiltration ka raasta hai; data: URL
    // network par jaata hi nahi isliye non-document data: allowed.
    #[test]
    fn egress_allow_matrix() {
        let guard = |url: &str| {
            url == "about:blank"
                || url.starts_with("http://127.0.0.1")
                || url.starts_with("https://127.0.0.1")
                || url.starts_with("ws://127.0.0.1")
                || url.starts_with("blob:http://127.0.0.1")
        };
        // Declared host: har resource type chalega.
        for rt in [
            "Document",
            "Script",
            "Image",
            "XHR",
            "Fetch",
            "WebSocket",
            "Stylesheet",
            "Font",
        ] {
            assert!(egress_allow(rt, "http://127.0.0.1:9/x", &guard), "rt={rt}");
        }
        // Foreign host: kuch nahi chalega — pixel beacon bhi nahi.
        for rt in [
            "Document",
            "Script",
            "Image",
            "Media",
            "XHR",
            "Fetch",
            "WebSocket",
            "EventSource",
            "Ping",
            "Stylesheet",
            "Font",
            "Manifest",
            "Other",
            "Preflight",
            "CSPViolationReport",
            "",
        ] {
            assert!(!egress_allow(rt, "http://localhost:9/x", &guard), "rt={rt}");
        }
        assert!(!egress_allow("WebSocket", "ws://localhost:9/ws", &guard));
        assert!(egress_allow("WebSocket", "ws://127.0.0.1:9/ws", &guard));
        // data: network egress nahi hai — non-document allowed,
        // lekin data: Document guard ke paas hi jaayega (blocked).
        assert!(egress_allow(
            "Image",
            "data:image/png;base64,iVBORw0KGgo=",
            &guard
        ));
        assert!(egress_allow("Script", "data:text/javascript,1", &guard));
        assert!(!egress_allow(
            "Document",
            "data:text/html,<script>1</script>",
            &guard
        ));
        // blob: inner origin declared ho tabhi.
        assert!(egress_allow(
            "Script",
            "blob:http://127.0.0.1:9/uuid",
            &guard
        ));
        assert!(!egress_allow(
            "Script",
            "blob:http://localhost:9/uuid",
            &guard
        ));
        // Hostless/ajeeb schemes fail-closed.
        assert!(!egress_allow("Script", "file:///etc/passwd", &guard));
        assert!(!egress_allow("XHR", "chrome-extension://abc/x", &guard));
        assert!(!egress_allow("Fetch", ":::", &guard));
        assert!(egress_allow("Document", "about:blank", &guard));
    }

    // POPUP-01: har naye target ka faisla document load se pehle.
    // Foreign page band, declared page guard ke saath release,
    // foreign OOPIF paused (release kabhi nahi), worker release,
    // main target kabhi popup nahi, malformed = kuch nahi.
    #[test]
    fn popup_attach_decision_matrix() {
        let guard = |url: &str| url == "about:blank" || url.starts_with("http://127.0.0.1");
        let ev = |ty: &str, url: &str| {
            json!({"method":"Target.attachedToTarget","params":{
                "sessionId":"sp","waitingForDebugger":true,
                "targetInfo":{"targetId":"tp","type":ty,"url":url}}})
        };
        assert_eq!(
            popup_attach_decision(
                &ev("page", "http://localhost:9/foreign"),
                Some("tm"),
                &guard
            ),
            PopupDecision::Close {
                target_id: "tp".into(),
                url: "http://localhost:9/foreign".into()
            }
        );
        assert_eq!(
            popup_attach_decision(&ev("webview", "http://localhost:9/x"), Some("tm"), &guard),
            PopupDecision::Close {
                target_id: "tp".into(),
                url: "http://localhost:9/x".into()
            }
        );
        assert_eq!(
            popup_attach_decision(&ev("page", "http://127.0.0.1:9/ok"), Some("tm"), &guard),
            PopupDecision::GuardedRelease {
                session_id: "sp".into(),
                target_id: "tp".into(),
                kind: GuardedKind::Popup
            }
        );
        // about:blank popup baad mein foreign bhej sakta hai — isiliye
        // release bhi guarded hi hota hai, seedha kabhi nahi.
        assert_eq!(
            popup_attach_decision(&ev("page", "about:blank"), Some("tm"), &guard),
            PopupDecision::GuardedRelease {
                session_id: "sp".into(),
                target_id: "tp".into(),
                kind: GuardedKind::Popup
            }
        );
        // Khaali URL wala fresh popup: destination abhi pata nahi,
        // Fetch guard document request par faisla karega.
        assert_eq!(
            popup_attach_decision(&ev("page", ""), Some("tm"), &guard),
            PopupDecision::GuardedRelease {
                session_id: "sp".into(),
                target_id: "tp".into(),
                kind: GuardedKind::Popup
            }
        );
        assert_eq!(
            popup_attach_decision(&ev("iframe", "http://localhost:9/sub"), Some("tm"), &guard),
            PopupDecision::Hold {
                url: "http://localhost:9/sub".into()
            }
        );
        assert_eq!(
            popup_attach_decision(&ev("iframe", "http://127.0.0.1:9/sub"), Some("tm"), &guard),
            PopupDecision::GuardedRelease {
                session_id: "sp".into(),
                target_id: "tp".into(),
                kind: GuardedKind::Iframe
            }
        );
        assert_eq!(
            popup_attach_decision(&ev("worker", "http://localhost:9/w.js"), Some("tm"), &guard),
            PopupDecision::TerminateWorker {
                target_id: "tp".into(),
                url: "http://localhost:9/w.js".into(),
            }
        );
        // Browser target releases; unknown/worklet types Hold
        // (agent23: no unguarded release in bundle mode).
        assert_eq!(
            popup_attach_decision(&ev("browser", "http://localhost:9/x"), Some("tm"), &guard),
            PopupDecision::Release {
                session_id: "sp".into()
            }
        );
        for ty in [
            "other",
            "background_page",
            "auction_worklet",
            "shared_storage_worklet",
        ] {
            assert_eq!(
                popup_attach_decision(&ev(ty, "http://localhost:9/x"), Some("tm"), &guard),
                PopupDecision::Hold {
                    url: "http://localhost:9/x".into()
                },
                "{ty} must Hold, not Release"
            );
        }
        // Main target khud attach ho jaye toh popup mat samjho.
        let main_ev = json!({"method":"Target.attachedToTarget","params":{
            "sessionId":"sm","waitingForDebugger":true,
            "targetInfo":{"targetId":"tm","type":"page","url":"http://localhost:9/x"}}});
        assert_eq!(
            popup_attach_decision(&main_ev, Some("tm"), &guard),
            PopupDecision::Release {
                session_id: "sm".into()
            }
        );
        assert_eq!(
            popup_attach_decision(&json!({"params":{}}), Some("tm"), &guard),
            PopupDecision::Ignore
        );
        assert_eq!(
            popup_attach_decision(&json!({}), Some("tm"), &guard),
            PopupDecision::Ignore
        );
    }

    // BUNDLE-GATE-02: buffered CDP events must expose main-frame
    // navigation signals for post-click/press reconciliation.
    #[test]
    fn nav_signal_reads_main_frame_events_only() {
        let events = vec![
            json!({"method":"Page.frameStartedLoading","sessionId":"s1","params":{"frameId":"F1"}}),
            json!({"method":"Page.frameNavigated","sessionId":"s1","params":{"frame":{"id":"F1","loaderId":"L2","url":"http://localhost/b"}}}),
            json!({"method":"Page.domContentEventFired","sessionId":"s1","params":{"timestamp":1.0}}),
        ];
        let sig = nav_signal_from_events(&events, Some("s1"));
        assert!(sig.started);
        assert!(sig.frame_navigated);
        assert!(sig.dom_content);
        assert_eq!(sig.navigated_loader.as_deref(), Some("L2"));
        assert_eq!(sig.navigated_url.as_deref(), Some("http://localhost/b"));

        // Subframe navigation (parentId present) is not a main-frame signal.
        let sub = vec![
            json!({"method":"Page.frameNavigated","sessionId":"s1","params":{"frame":{"id":"F2","parentId":"F1","loaderId":"L3","url":"http://localhost/sub"}}}),
        ];
        let sig = nav_signal_from_events(&sub, Some("s1"));
        assert!(!sig.frame_navigated);

        // Other sessions are ignored.
        let other = vec![
            json!({"method":"Page.frameNavigated","sessionId":"sX","params":{"frame":{"id":"F1","loaderId":"L9","url":"http://localhost/x"}}}),
        ];
        let sig = nav_signal_from_events(&other, Some("s1"));
        assert!(!sig.frame_navigated);

        let sig = nav_signal_from_events(&[], Some("s1"));
        assert!(!sig.started && !sig.frame_navigated && !sig.dom_content && !sig.load);
    }

    // TRADE-02: pipelined batch — teeno mouse events ek saath bhejo,
    // responses out-of-order aayein toh bhi sahi kram mein milen, aur
    // beech ka event buffer ho, khoye nahi. Sequential roundtrips hi
    // click dispatch ka bottleneck the (10.5ms p50 audit).
    #[test]
    fn call_batch_pipelines_and_orders_responses() {
        let mut fds = [-1 as RawFd; 2];
        assert_eq!(
            unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) },
            0
        );
        let (mine, peer) = (fds[0], fds[1]);
        set_nonblocking(mine).unwrap();
        let peer_thread = std::thread::spawn(move || {
            // 3 frames padho (NUL-delimited), phir event + ulta kram jawab.
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            while buf.iter().filter(|&&b| b == 0).count() < 3 {
                let n =
                    unsafe { libc::read(peer, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len()) };
                assert!(n > 0);
                buf.extend_from_slice(&tmp[..n as usize]);
            }
            let frames: Vec<Value> = buf
                .split(|&b| b == 0)
                .filter(|f| !f.is_empty())
                .map(|f| serde_json::from_slice(f).unwrap())
                .collect();
            assert_eq!(frames.len(), 3);
            let ids: Vec<u64> = frames.iter().map(|f| f["id"].as_u64().unwrap()).collect();
            let mut out = Vec::new();
            out.extend_from_slice(
                br#"{"method":"Page.domContentEventFired","sessionId":"s1","params":{"timestamp":1.0}}"#,
            );
            out.push(0);
            for (i, id) in ids.iter().enumerate().rev() {
                out.extend_from_slice(
                    format!(r#"{{"id":{id},"result":{{"seq":{i}}}}}"#).as_bytes(),
                );
                out.push(0);
            }
            unsafe {
                libc::write(peer, out.as_ptr() as *const libc::c_void, out.len());
                libc::close(peer);
            }
            frames
        });
        // Ek hi socket dono dishaon ke liye; har PipeFd ka apna dup
        // taaki Drop double-close na kare.
        let read_dup = unsafe { libc::dup(mine) };
        let mut chrome = Chrome {
            child: None,
            _proxy_bridge: None,
            egress_gate: None,
            egress_bundle_id: None,
            write_fd: Some(PipeFd(mine)),
            read_fd: Some(PipeFd(read_dup)),
            _temp_dir: None,
            ephemeral_home: None,
            read_buf: Vec::new(),
            next_id: 1,
            session_id: Some("s1".into()),
            events: VecDeque::new(),
            closed: false,
            term_flag: None,
            closing: false,
            fetch_guard: None,
            send_guard: None,
            catch: None,
            paying: false,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
            consent_hold: None,
            light: false,
            light_refused: None,
            target_stats: TargetStats::default(),
        };
        let results = chrome
            .call_batch(
                &[
                    ("Input.dispatchMouseEvent", json!({"type":"mouseMoved"})),
                    ("Input.dispatchMouseEvent", json!({"type":"mousePressed"})),
                    ("Input.dispatchMouseEvent", json!({"type":"mouseReleased"})),
                ],
                5_000,
            )
            .unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0]["seq"], 0);
        assert_eq!(results[1]["seq"], 1);
        assert_eq!(results[2]["seq"], 2);
        assert_eq!(chrome.events.len(), 1, "beech ka event buffer hona chahiye");
        let frames = peer_thread.join().unwrap();
        assert_eq!(frames[0]["params"]["type"], "mouseMoved");
        assert_eq!(frames[2]["params"]["type"], "mouseReleased");
    }

    // FILL-01: detached call (Runtime.releaseObject jaisi safai)
    // jawab ka intezaar nahi karti; uska jawab baad ki call ke
    // read loop mein chup-chaap skip ho jata hai, agli call ko
    // apna hi jawab milta hai.
    #[test]
    fn call_detached_does_not_block_and_response_is_skipped() {
        let mut fds = [-1 as RawFd; 2];
        assert_eq!(
            unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) },
            0
        );
        let (mine, peer) = (fds[0], fds[1]);
        set_nonblocking(mine).unwrap();
        let peer_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            while buf.iter().filter(|&&b| b == 0).count() < 2 {
                let n =
                    unsafe { libc::read(peer, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len()) };
                assert!(n > 0);
                buf.extend_from_slice(&tmp[..n as usize]);
            }
            let frames: Vec<Value> = buf
                .split(|&b| b == 0)
                .filter(|f| !f.is_empty())
                .map(|f| serde_json::from_slice(f).unwrap())
                .collect();
            assert_eq!(frames.len(), 2);
            assert_eq!(frames[0]["method"], "Runtime.releaseObject");
            let mut out = Vec::new();
            for f in &frames {
                let id = f["id"].as_u64().unwrap();
                out.extend_from_slice(
                    format!(
                        r#"{{"id":{id},"result":{{"m":"{}"}}}}"#,
                        f["method"].as_str().unwrap()
                    )
                    .as_bytes(),
                );
                out.push(0);
            }
            unsafe {
                libc::write(peer, out.as_ptr() as *const libc::c_void, out.len());
                libc::close(peer);
            }
        });
        let read_dup = unsafe { libc::dup(mine) };
        let mut chrome = Chrome {
            child: None,
            _proxy_bridge: None,
            egress_gate: None,
            egress_bundle_id: None,
            write_fd: Some(PipeFd(mine)),
            read_fd: Some(PipeFd(read_dup)),
            _temp_dir: None,
            ephemeral_home: None,
            read_buf: Vec::new(),
            next_id: 1,
            session_id: Some("s1".into()),
            events: VecDeque::new(),
            closed: false,
            term_flag: None,
            closing: false,
            fetch_guard: None,
            send_guard: None,
            catch: None,
            paying: false,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
            consent_hold: None,
            light: false,
            light_refused: None,
            target_stats: TargetStats::default(),
        };
        chrome.call_detached("Runtime.releaseObject", json!({"objectId":"x"}));
        let res = chrome.call("Runtime.evaluate", json!({}), 5_000).unwrap();
        assert_eq!(res["m"], "Runtime.evaluate");
        peer_thread.join().unwrap();
    }

    // COLD-03 (Claude page-fork plan Tier 0, Dot adversarial review
    // 2026-12-20): target discovery event-driven ho, 25 ms poll
    // nahi. Poll sirf ablation control ke roop mein bachta hai
    // (NEXUS_TARGET_DISCOVERY=poll), taaki ek hi binary par
    // polling-vs-events naapa ja sake. Discovery on rehne par
    // Target.* chatter bounded event buffer se FENCE-01 lifecycle
    // events ko evict kar sakti hai, isliye acquire ke turant baad
    // discovery band, aur targetCreated sanitize hokar sirf
    // (targetId, type, blank/other) rakhta hai — URL query kabhi
    // buffer mein nahi (POPUP-01 ki wahi wajah).
    fn target_created(id: &str, ty: &str, url: &str) -> Value {
        json!({"method":"Target.targetCreated","params":{"targetInfo":{
            "targetId":id,"type":ty,"url":url,"title":"","attached":false}}})
    }

    #[test]
    fn page_target_created_id_matches_only_page_targets() {
        assert_eq!(
            page_target_created_id(&target_created("T1", "page", "about:blank")).as_deref(),
            Some("T1")
        );
        assert_eq!(
            page_target_created_id(&target_created("T2", "browser_ui", "")),
            None
        );
        assert_eq!(
            page_target_created_id(&target_created("T3", "service_worker", "http://x/sw.js")),
            None
        );
        assert_eq!(
            page_target_created_id(&target_created("", "page", "about:blank")),
            None
        );
        let changed = json!({"method":"Target.targetInfoChanged","params":{"targetInfo":{
            "targetId":"T1","type":"page","url":"about:blank"}}});
        assert_eq!(page_target_created_id(&changed), None);
        assert_eq!(
            page_target_created_id(&json!({"method":"Page.loadEventFired"})),
            None
        );
        assert_eq!(page_target_created_id(&json!({})), None);
    }

    #[test]
    fn choose_page_target_prefers_about_blank() {
        let evs = [
            target_created("T-OTHER", "page", "http://127.0.0.1/fixture"),
            target_created("T-BLANK", "page", "about:blank"),
        ];
        assert_eq!(choose_page_target(evs.iter()).as_deref(), Some("T-BLANK"));
        let evs = [target_created(
            "T-OTHER",
            "page",
            "http://127.0.0.1/fixture",
        )];
        assert_eq!(choose_page_target(evs.iter()).as_deref(), Some("T-OTHER"));
        let evs = [target_created("T-BUI", "browser_ui", "")];
        assert_eq!(choose_page_target(evs.iter()), None);
        let evs: Vec<Value> = vec![];
        assert_eq!(choose_page_target(evs.iter()), None);
    }

    #[test]
    fn sanitize_target_events_strip_urls_and_drop_chatter() {
        let ev = target_created("T1", "page", "https://ex.com/p?token=SECRETVALUE");
        let clean = sanitize_incoming_event(ev).expect("targetCreated rakha jaaye");
        let text = serde_json::to_string(&clean).unwrap();
        assert!(
            !text.contains("SECRETVALUE"),
            "query buffer mein nahi: {text}"
        );
        assert_eq!(clean["params"]["targetInfo"]["targetId"], "T1");
        assert_eq!(clean["params"]["targetInfo"]["type"], "page");
        assert_eq!(clean["params"]["targetInfo"]["url"], "other");

        let ev = target_created("T1", "page", "about:blank");
        let clean = sanitize_incoming_event(ev).unwrap();
        assert_eq!(clean["params"]["targetInfo"]["url"], "about:blank");

        for m in [
            "Target.targetInfoChanged",
            "Target.targetDestroyed",
            "Target.targetCrashed",
        ] {
            let ev = json!({"method":m,"params":{"targetInfo":{
                "targetId":"T1","type":"page","url":"https://ex.com/?token=SECRETVALUE"}}});
            assert!(
                sanitize_incoming_event(ev).is_none(),
                "{m} drop hona chahiye"
            );
        }
        // Baaki events waise ke waise.
        let ev = json!({"method":"Page.loadEventFired","sessionId":"s1","params":{}});
        assert!(sanitize_incoming_event(ev).is_some());
    }

    #[test]
    fn target_discovery_mode_parse() {
        // Default Hybrid hai (pehla naap: shudh event +42.7 ms
        // paired median slow, poll kabhi tick nahi karta).
        assert_eq!(
            target_discovery_from_env_value(None),
            TargetDiscovery::Hybrid
        );
        assert_eq!(
            target_discovery_from_env_value(Some("poll")),
            TargetDiscovery::Poll
        );
        assert_eq!(
            target_discovery_from_env_value(Some(" Poll ")),
            TargetDiscovery::Poll
        );
        assert_eq!(
            target_discovery_from_env_value(Some("event")),
            TargetDiscovery::Event
        );
        assert_eq!(
            target_discovery_from_env_value(Some("hybrid")),
            TargetDiscovery::Hybrid
        );
        assert_eq!(
            target_discovery_from_env_value(Some("bogus")),
            TargetDiscovery::Hybrid
        );
    }

    pub(super) fn init_test_chrome() -> (Chrome, RawFd) {
        let mut fds = [-1 as RawFd; 2];
        assert_eq!(
            unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) },
            0
        );
        let (mine, peer) = (fds[0], fds[1]);
        set_nonblocking(mine).unwrap();
        let read_dup = unsafe { libc::dup(mine) };
        let chrome = Chrome {
            child: None,
            _proxy_bridge: None,
            egress_gate: None,
            egress_bundle_id: None,
            write_fd: Some(PipeFd(mine)),
            read_fd: Some(PipeFd(read_dup)),
            _temp_dir: None,
            ephemeral_home: None,
            read_buf: Vec::new(),
            next_id: 1,
            session_id: None,
            events: VecDeque::new(),
            closed: false,
            term_flag: None,
            closing: false,
            fetch_guard: None,
            send_guard: None,
            catch: None,
            paying: false,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
            consent_hold: None,
            light: false,
            light_refused: None,
            target_stats: TargetStats::default(),
        };
        (chrome, peer)
    }

    pub(super) fn peer_read_frame(peer: RawFd, buf: &mut Vec<u8>) -> Value {
        loop {
            if let Some(pos) = buf.iter().position(|&b| b == 0) {
                let frame: Vec<u8> = buf.drain(..=pos).collect();
                return serde_json::from_slice(&frame[..frame.len() - 1]).unwrap();
            }
            let mut tmp = [0u8; 4096];
            let n = unsafe { libc::read(peer, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len()) };
            assert!(n > 0, "peer read band ho gaya");
            buf.extend_from_slice(&tmp[..n as usize]);
        }
    }

    pub(super) fn peer_write(peer: RawFd, frames: &[Value]) {
        fence_write(peer, frames);
    }

    fn peer_answer_attach_and_enables(peer: RawFd, buf: &mut Vec<u8>, seen: &mut Vec<String>) {
        let f = peer_read_frame(peer, buf);
        seen.push(f["method"].as_str().unwrap().to_string());
        assert_eq!(f["method"], "Target.attachToTarget");
        assert_eq!(f["params"]["targetId"], "T-PAGE");
        peer_write(
            peer,
            &[json!({"id":f["id"],"result":{"sessionId":"sess-1"}})],
        );
        for _ in 0..3 {
            let f = peer_read_frame(peer, buf);
            seen.push(f["method"].as_str().unwrap().to_string());
            peer_write(peer, &[json!({"id":f["id"],"result":{}})]);
        }
    }

    fn run_event_init(event_before_response: bool) {
        let (mut chrome, peer) = init_test_chrome();
        let peer_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            let f = peer_read_frame(peer, &mut buf);
            seen.push(f["method"].as_str().unwrap().to_string());
            assert_eq!(f["method"], "Target.setDiscoverTargets");
            assert_eq!(f["params"]["discover"], true);
            let resp = json!({"id":f["id"],"result":{}});
            let evs = [
                target_created("T-BUI", "browser_ui", ""),
                target_created("T-PAGE", "page", "about:blank"),
            ];
            if event_before_response {
                peer_write(peer, &evs);
                peer_write(peer, &[resp]);
            } else {
                peer_write(peer, &[resp]);
                peer_write(peer, &evs);
            }
            let f = peer_read_frame(peer, &mut buf);
            seen.push(f["method"].as_str().unwrap().to_string());
            assert_eq!(f["method"], "Target.setDiscoverTargets");
            assert_eq!(f["params"]["discover"], false);
            peer_write(peer, &[json!({"id":f["id"],"result":{}})]);
            peer_answer_attach_and_enables(peer, &mut buf, &mut seen);
            unsafe { libc::close(peer) };
            seen
        });
        chrome
            .init_session_with_mode(TargetDiscovery::Event)
            .expect("event init safal hona chahiye");
        assert_eq!(chrome.session_id.as_deref(), Some("sess-1"));
        assert_eq!(chrome.main_target_id.as_deref(), Some("T-PAGE"));
        assert_eq!(chrome.target_stats.mode, Some("event"));
        assert_eq!(chrome.target_stats.get_targets_calls, 0);
        assert!(chrome.target_stats.target_wait_ms.is_some());
        assert!(
            chrome
                .events
                .iter()
                .all(|e| e["method"] != "Target.targetCreated"),
            "acquire ke baad targetCreated buffer mein nahi rehna chahiye"
        );
        let seen = peer_thread.join().unwrap();
        assert!(
            !seen.iter().any(|m| m == "Target.getTargets"),
            "event mode mein getTargets poll nahi hona chahiye: {seen:?}"
        );
    }

    #[test]
    fn init_session_discovers_target_by_event_before_response() {
        run_event_init(true);
    }

    #[test]
    fn init_session_discovers_target_by_event_after_response() {
        run_event_init(false);
    }

    #[test]
    fn init_session_hybrid_fast_path_single_get_targets() {
        // Fast regime: pehla getTargets hi page laata hai — Hybrid
        // wahi ruk jaata hai, discovery on hi nahi hoti.
        let (mut chrome, peer) = init_test_chrome();
        let peer_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            let f = peer_read_frame(peer, &mut buf);
            seen.push(f["method"].as_str().unwrap().to_string());
            assert_eq!(f["method"], "Target.getTargets");
            peer_write(
                peer,
                &[json!({"id":f["id"],"result":{"targetInfos":[
                    {"targetId":"T-PAGE","type":"page","url":"about:blank"}]}})],
            );
            peer_answer_attach_and_enables(peer, &mut buf, &mut seen);
            unsafe { libc::close(peer) };
            seen
        });
        chrome
            .init_session_with_mode(TargetDiscovery::Hybrid)
            .expect("hybrid fast init safal hona chahiye");
        assert_eq!(chrome.target_stats.mode, Some("hybrid"));
        assert_eq!(chrome.target_stats.get_targets_calls, 1);
        let seen = peer_thread.join().unwrap();
        assert!(
            !seen.iter().any(|m| m == "Target.setDiscoverTargets"),
            "fast path par discovery on nahi honi chahiye: {seen:?}"
        );
    }

    #[test]
    fn init_session_hybrid_slow_target_waits_by_event() {
        // Slow-target regime: pehla snapshot khaali, target 120 ms
        // baad aata hai. Hybrid event se jaagta hai (quantization
        // nahi); getTargets sirf 1 baar.
        let (mut chrome, peer) = init_test_chrome();
        let peer_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            let f = peer_read_frame(peer, &mut buf);
            seen.push(f["method"].as_str().unwrap().to_string());
            assert_eq!(f["method"], "Target.getTargets");
            peer_write(peer, &[json!({"id":f["id"],"result":{"targetInfos":[]}})]);
            let f = peer_read_frame(peer, &mut buf);
            seen.push(f["method"].as_str().unwrap().to_string());
            assert_eq!(f["method"], "Target.setDiscoverTargets");
            assert_eq!(f["params"]["discover"], true);
            peer_write(peer, &[json!({"id":f["id"],"result":{}})]);
            std::thread::sleep(Duration::from_millis(120));
            peer_write(peer, &[target_created("T-PAGE", "page", "about:blank")]);
            let f = peer_read_frame(peer, &mut buf);
            seen.push(f["method"].as_str().unwrap().to_string());
            assert_eq!(f["method"], "Target.setDiscoverTargets");
            assert_eq!(f["params"]["discover"], false);
            peer_write(peer, &[json!({"id":f["id"],"result":{}})]);
            peer_answer_attach_and_enables(peer, &mut buf, &mut seen);
            unsafe { libc::close(peer) };
            seen
        });
        let t0 = Instant::now();
        chrome
            .init_session_with_mode(TargetDiscovery::Hybrid)
            .expect("hybrid slow init safal hona chahiye");
        let elapsed = t0.elapsed();
        assert_eq!(chrome.target_stats.mode, Some("hybrid"));
        assert_eq!(chrome.target_stats.get_targets_calls, 1);
        assert!(
            elapsed >= Duration::from_millis(120),
            "target aane se pehle init pura nahi hona chahiye: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(400),
            "event wait quantization-free hona chahiye: {elapsed:?}"
        );
        peer_thread.join().unwrap();
    }

    #[test]
    fn init_session_poll_slow_target_quantizes() {
        // Lab jodi (Hybrid slow test ke saath): wahi 120 ms delayed
        // target Poll par ~5 getTargets ticks leta hai — yahi woh
        // quantization hai jo Hybrid slow regime mein hatata hai.
        // Real Chrome par yeh regime naap mein nahi aaya
        // (getTargetsCalls=1 har run); lab hi iska saboot hai.
        let (mut chrome, peer) = init_test_chrome();
        let peer_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            let t0 = Instant::now();
            loop {
                let f = peer_read_frame(peer, &mut buf);
                seen.push(f["method"].as_str().unwrap().to_string());
                assert_eq!(f["method"], "Target.getTargets");
                if t0.elapsed() >= Duration::from_millis(120) {
                    peer_write(
                        peer,
                        &[json!({"id":f["id"],"result":{"targetInfos":[
                            {"targetId":"T-PAGE","type":"page","url":"about:blank"}]}})],
                    );
                    break;
                }
                peer_write(peer, &[json!({"id":f["id"],"result":{"targetInfos":[]}})]);
            }
            peer_answer_attach_and_enables(peer, &mut buf, &mut seen);
            unsafe { libc::close(peer) };
            seen
        });
        let t0 = Instant::now();
        chrome
            .init_session_with_mode(TargetDiscovery::Poll)
            .expect("poll slow init safal hona chahiye");
        assert!(t0.elapsed() >= Duration::from_millis(120));
        assert!(
            chrome.target_stats.get_targets_calls >= 3,
            "poll ko delayed target par ticks lene chahiye: {}",
            chrome.target_stats.get_targets_calls
        );
        peer_thread.join().unwrap();
    }

    #[test]
    fn init_session_poll_mode_is_ablation_control() {
        let (mut chrome, peer) = init_test_chrome();
        let peer_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            let f = peer_read_frame(peer, &mut buf);
            seen.push(f["method"].as_str().unwrap().to_string());
            assert_eq!(f["method"], "Target.getTargets");
            peer_write(
                peer,
                &[json!({"id":f["id"],"result":{"targetInfos":[
                    {"targetId":"T-BUI","type":"browser_ui","url":""}]}})],
            );
            let f = peer_read_frame(peer, &mut buf);
            seen.push(f["method"].as_str().unwrap().to_string());
            assert_eq!(f["method"], "Target.getTargets");
            peer_write(
                peer,
                &[json!({"id":f["id"],"result":{"targetInfos":[
                    {"targetId":"T-PAGE","type":"page","url":"about:blank"}]}})],
            );
            peer_answer_attach_and_enables(peer, &mut buf, &mut seen);
            unsafe { libc::close(peer) };
            seen
        });
        chrome
            .init_session_with_mode(TargetDiscovery::Poll)
            .expect("poll init safal hona chahiye");
        assert_eq!(chrome.session_id.as_deref(), Some("sess-1"));
        assert_eq!(chrome.target_stats.mode, Some("poll"));
        assert_eq!(chrome.target_stats.get_targets_calls, 2);
        peer_thread.join().unwrap();
    }

    // FENCE-01 (Claude/Dot review 2026-12-19): navigation completion
    // must be fenced to (session, frame, loader). A stale document's
    // load — buffered or arriving late — must never complete the
    // current navigation; a matching event buffered before the
    // navigate response must still be accepted.
    fn fence_chrome(buffered: Vec<Value>) -> (Chrome, RawFd) {
        let mut fds = [-1 as RawFd; 2];
        assert_eq!(
            unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) },
            0
        );
        let (mine, peer) = (fds[0], fds[1]);
        set_nonblocking(mine).unwrap();
        let read_dup = unsafe { libc::dup(mine) };
        let chrome = Chrome {
            child: None,
            _proxy_bridge: None,
            egress_gate: None,
            egress_bundle_id: None,
            write_fd: Some(PipeFd(mine)),
            read_fd: Some(PipeFd(read_dup)),
            _temp_dir: None,
            ephemeral_home: None,
            read_buf: Vec::new(),
            next_id: 1,
            session_id: Some("s1".into()),
            events: buffered.into_iter().collect(),
            closed: false,
            term_flag: None,
            closing: false,
            fetch_guard: None,
            send_guard: None,
            catch: None,
            paying: false,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
            consent_hold: None,
            light: false,
            light_refused: None,
            target_stats: TargetStats::default(),
        };
        (chrome, peer)
    }

    fn fence_write(peer: RawFd, frames: &[Value]) {
        let mut out = Vec::new();
        for f in frames {
            out.extend_from_slice(serde_json::to_string(f).unwrap().as_bytes());
            out.push(0);
        }
        unsafe {
            libc::write(peer, out.as_ptr() as *const libc::c_void, out.len());
        }
    }

    fn lifecycle(session: &str, frame: &str, loader: &str, name: &str) -> Value {
        json!({"method":"Page.lifecycleEvent","sessionId":session,
               "params":{"frameId":frame,"loaderId":loader,"name":name,"timestamp":1.0}})
    }

    #[test]
    fn wait_lifecycle_rejects_stale_loader_and_plain_load_event() {
        let (mut chrome, peer) = fence_chrome(vec![
            lifecycle("s1", "F1", "L1", "load"),
            json!({"method":"Page.loadEventFired","sessionId":"s1","params":{"timestamp":1.0}}),
        ]);
        fence_write(
            peer,
            &[
                lifecycle("s1", "F1", "L1", "load"),
                lifecycle("s2", "F1", "L2", "load"),
                lifecycle("s1", "F9", "L2", "load"),
                lifecycle("s1", "F1", "L2", "DOMContentLoaded"),
                lifecycle("s1", "F1", "L2", "load"),
            ],
        );
        chrome
            .wait_lifecycle(Some("F1"), "L2", "load", 5_000)
            .expect("matching loader load must complete");
        unsafe { libc::close(peer) };
    }

    #[test]
    fn wait_lifecycle_accepts_buffered_matching_event() {
        let (mut chrome, peer) = fence_chrome(vec![lifecycle("s1", "F1", "L2", "load")]);
        chrome
            .wait_lifecycle(Some("F1"), "L2", "load", 300)
            .expect("buffered matching event must complete without I/O");
        unsafe { libc::close(peer) };
    }

    #[test]
    fn wait_lifecycle_stale_only_times_out() {
        let (mut chrome, peer) = fence_chrome(vec![]);
        fence_write(peer, &[lifecycle("s1", "F1", "L1", "load")]);
        assert!(
            chrome
                .wait_lifecycle(Some("F1"), "L2", "load", 300)
                .is_err(),
            "stale loader alone must not complete the wait"
        );
        unsafe { libc::close(peer) };
    }

    #[test]
    fn wait_same_document_requires_frame_and_destination() {
        let (mut chrome, peer) = fence_chrome(vec![]);
        fence_write(
            peer,
            &[
                json!({"method":"Page.navigatedWithinDocument","sessionId":"s1",
                       "params":{"frameId":"F1","url":"http://x.test/a#old","navigationType":"fragment"}}),
                json!({"method":"Page.navigatedWithinDocument","sessionId":"s1",
                       "params":{"frameId":"F9","url":"http://x.test/a#new","navigationType":"fragment"}}),
                json!({"method":"Page.navigatedWithinDocument","sessionId":"s1",
                       "params":{"frameId":"F1","url":"http://x.test/a#new","navigationType":"fragment"}}),
            ],
        );
        chrome
            .wait_same_document(Some("F1"), "http://x.test/a#new", 5_000)
            .expect("same frame + destination must complete");
        unsafe { libc::close(peer) };
    }

    // Dot review 2026-12-19: canonical-URL equivalence is a separate
    // question from stale-event rejection. Pin the current contract:
    // exact string match only. Canonically equivalent spellings do
    // NOT complete the wait (a timeout, never a wrong completion);
    // loosening this needs its own test and decision, not a timeout
    // fix.
    #[test]
    fn same_document_url_match_is_exact_not_canonical() {
        let ev = |url: &str| {
            json!({"method":"Page.navigatedWithinDocument","sessionId":"s1",
                   "params":{"frameId":"F1","url":url,"navigationType":"fragment"}})
        };
        let want = "http://x.test/a#new";
        assert!(super::same_document_event_matches(
            &ev(want),
            Some("s1"),
            Some("F1"),
            want
        ));
        for variant in [
            "http://x.test:80/a#new",
            "http://X.TEST/a#new",
            "http://x.test/a/#new",
            "http://x.test/%61#new",
            "http://x.test/a#new/",
        ] {
            assert!(
                !super::same_document_event_matches(&ev(variant), Some("s1"), Some("F1"), want),
                "canonical variant {variant} must not complete an exact-match wait"
            );
        }
    }

    // Dot review 2026-12-19: clearing the buffer before dispatch is
    // not an attempt fence. Characterisation test pinning the
    // explicitly ambiguous case: a delayed event for the same
    // frame+destination, arriving after the clear, completes the
    // wait even if it belonged to an earlier attempt — the event
    // carries no attempt token, so the two are indistinguishable.
    // If this test ever needs to fail, the fix is a real attempt
    // correlation (or post-event state confirmation), not a
    // stronger claim about clearing.
    #[test]
    fn wait_same_document_delayed_identical_event_is_ambiguous() {
        let (mut chrome, peer) = fence_chrome(vec![]);
        chrome.clear_events();
        fence_write(
            peer,
            &[
                json!({"method":"Page.navigatedWithinDocument","sessionId":"s1",
                     "params":{"frameId":"F1","url":"http://x.test/a#new","navigationType":"fragment"}}),
            ],
        );
        chrome
            .wait_same_document(Some("F1"), "http://x.test/a#new", 5_000)
            .expect("delayed identical event completes: correlation is ambiguous");
        unsafe { libc::close(peer) };
    }

    #[test]
    fn assess_root_blocked_even_when_all_else_ok() {
        let a = super::assess_launchability(&super::LaunchInputs {
            uid: 0,
            euid: 1000,
            chrome_path: Some("/opt/google/chrome/chrome".to_string()),
            chrome_executable: true,
            userns_allowed: Some(true),
            sandbox_helper_ok: Some(true),
            apparmor_restrict_userns: false,
        });
        assert_eq!(a.launchable, "blocked");
        assert!(!a.healthy);
        assert_eq!(a.sandbox_usable, Some(false));
        assert_eq!(a.blockers, vec!["RUNNING_AS_ROOT"]);
        assert!(a.next_step.contains("non-root"));
        assert!(a.next_step.contains("--no-sandbox"));
    }

    #[test]
    fn assess_predicted_unknown_and_sandbox_unavailable() {
        let base = super::LaunchInputs {
            uid: 1000,
            euid: 1000,
            chrome_path: Some("/usr/bin/chromium".to_string()),
            chrome_executable: true,
            userns_allowed: Some(true),
            sandbox_helper_ok: Some(false),
            apparmor_restrict_userns: false,
        };
        let a = super::assess_launchability(&base);
        assert_eq!(a.launchable, "predicted");
        assert!(a.healthy);

        let mut unknown = base.clone();
        unknown.userns_allowed = None;
        unknown.sandbox_helper_ok = None;
        unknown.apparmor_restrict_userns = true;
        let a = super::assess_launchability(&unknown);
        assert_eq!(a.launchable, "unknown");
        assert!(!a.healthy);
        assert_eq!(a.sandbox_usable, None);

        let mut no_sandbox = base.clone();
        no_sandbox.userns_allowed = Some(false);
        no_sandbox.sandbox_helper_ok = Some(false);
        let a = super::assess_launchability(&no_sandbox);
        assert_eq!(a.launchable, "blocked");
        assert_eq!(a.blockers, vec!["SANDBOX_UNAVAILABLE"]);
    }

    fn drain_cdp_frames(peer: RawFd) -> Vec<Value> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let flags = unsafe { libc::fcntl(peer, libc::F_GETFL) };
        unsafe { libc::fcntl(peer, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        loop {
            let n = unsafe { libc::read(peer, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len()) };
            if n > 0 {
                buf.extend_from_slice(&tmp[..n as usize]);
            } else {
                break;
            }
        }
        buf.split(|&b| b == 0)
            .filter(|f| !f.is_empty())
            .map(|f| serde_json::from_slice(f).unwrap())
            .collect()
    }

    #[test]
    fn bundle_args_force_loopback_through_gate() {
        let args = network_args(Some(41234), Some(9999), "localhost;127.0.0.1");
        assert_eq!(
            args,
            vec![
                "--proxy-server=socks5://127.0.0.1:41234",
                "--proxy-bypass-list=<-loopback>",
                "--disable-quic",
                "--webrtc-ip-handling-policy=disable_non_proxied_udp",
            ]
        );
    }

    #[test]
    fn non_bundle_args_unchanged() {
        assert_eq!(
            network_args(None, Some(8888), "localhost;127.0.0.1"),
            vec![
                "--proxy-server=http://127.0.0.1:8888",
                "--proxy-bypass-list=localhost;127.0.0.1",
            ]
        );
        assert!(network_args(None, None, "localhost;127.0.0.1").is_empty());
    }

    #[test]
    fn gate_or_bridge_start_failure_aborts_launch() {
        let guard: crate::proxy::HostGuard = Arc::new(|_, _| true);
        let err = prepare_network(
            Some(guard.clone()),
            Some("bundle-1".into()),
            Ok(None),
            None,
            |_, _, _| Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "busy")),
            |_| unreachable!("bridge must not start when guard is present"),
        )
        .err()
        .unwrap();
        assert_eq!(err, "EGRESS_GATE_FAILED");

        let cfg = crate::proxy::parse_proxy_url("http://127.0.0.1:3128").unwrap();
        let err = prepare_network(
            None,
            None,
            Ok(Some(cfg)),
            None,
            |_, _, _| unreachable!("gate must not start without guard"),
            |_| Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "busy")),
        )
        .err()
        .unwrap();
        assert_eq!(err, "PROXY_BRIDGE_FAILED");

        let err = prepare_network(
            Some(guard),
            Some("bundle-1".into()),
            Err("PROXY_CONFIG_INVALID".to_string()),
            None,
            |_, _, _| unreachable!("gate must not start on invalid proxy env"),
            |_| unreachable!("bridge must not start on invalid proxy env"),
        )
        .err()
        .unwrap();
        assert_eq!(err, "PROXY_CONFIG_INVALID");
    }

    #[test]
    fn worker_decision_matrix() {
        let guard = |url: &str| {
            url == "about:blank"
                || url.starts_with("http://127.0.0.1")
                || url.starts_with("blob:http://127.0.0.1")
        };
        let ev = |ty: &str, url: &str| {
            json!({"method":"Target.attachedToTarget","params":{
                "sessionId":"sw","waitingForDebugger":true,
                "targetInfo":{"targetId":"tw","type":ty,"url":url}}})
        };
        for ty in ["worker", "shared_worker", "service_worker"] {
            for allowed in [
                "http://127.0.0.1:9/w.js",
                "blob:http://127.0.0.1:9/uuid",
                "data:text/javascript,1",
                "",
            ] {
                assert_eq!(
                    popup_attach_decision(&ev(ty, allowed), Some("tm"), &guard),
                    PopupDecision::GuardedRelease {
                        session_id: "sw".into(),
                        target_id: "tw".into(),
                        kind: GuardedKind::Worker,
                    },
                    "ty={ty} url={allowed}"
                );
            }
            for denied in [
                "http://localhost:9/w.js",
                "blob:http://localhost:9/uuid",
                ":::",
            ] {
                assert_eq!(
                    popup_attach_decision(&ev(ty, denied), Some("tm"), &guard),
                    PopupDecision::TerminateWorker {
                        target_id: "tw".into(),
                        url: denied.into(),
                    },
                    "ty={ty} url={denied}"
                );
            }
        }
        assert_eq!(
            blocked_host_label("blob:http://localhost:9/uuid?secret=1"),
            "localhost"
        );
    }

    #[test]
    fn worker_resumes_only_after_fetch_ack_and_unsupported_needs_gate() {
        let (mut chrome, peer) = fence_chrome(vec![]);
        let guard: FetchGuard = Arc::new(|url| url.starts_with("http://127.0.0.1"));
        chrome.set_fetch_guard(guard, Some("F1".into()));
        let ev = json!({"method":"Target.attachedToTarget","params":{
            "sessionId":"sw","waitingForDebugger":true,
            "targetInfo":{"targetId":"tw","type":"worker","url":"http://127.0.0.1:9/w.js"}}});
        chrome.handle_attached(&ev);
        let sent = drain_cdp_frames(peer);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["method"], "Fetch.enable");
        let req_id = sent[0]["id"].as_u64().unwrap();

        // Successful Fetch.enable ack resumes the worker.
        chrome.settle_guarded_release(&json!({"id": req_id, "result": {}}));
        let sent = drain_cdp_frames(peer);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["method"], "Runtime.runIfWaitingForDebugger");
        assert_eq!(sent[0]["sessionId"], "sw");

        // -32601 WITHOUT egress gate must terminate the worker.
        chrome.handle_attached(&ev);
        let req_id = drain_cdp_frames(peer)[0]["id"].as_u64().unwrap();
        chrome.settle_guarded_release(
            &json!({"id": req_id, "error": {"code": -32601, "message": "not found"}}),
        );
        let sent = drain_cdp_frames(peer);
        assert_eq!(sent[0]["method"], "Target.closeTarget");
        assert_eq!(chrome.fetch_blocked.egress, 1);

        // -32601 WITH egress gate resumes gate-only and removes from guarded_sessions.
        chrome.egress_gate =
            Some(crate::proxy::start_egress_gate(Arc::new(|_, _| true), None, None).unwrap());
        chrome.handle_attached(&ev);
        let req_id = drain_cdp_frames(peer)[0]["id"].as_u64().unwrap();
        chrome.settle_guarded_release(
            &json!({"id": req_id, "error": {"code": -32601, "message": "not found"}}),
        );
        let sent = drain_cdp_frames(peer);
        assert_eq!(sent[0]["method"], "Runtime.runIfWaitingForDebugger");
        assert!(!chrome.guarded_sessions.contains_key("sw"));

        // Any other worker error terminates even WITH egress gate.
        chrome.handle_attached(&ev);
        let req_id = drain_cdp_frames(peer)[0]["id"].as_u64().unwrap();
        chrome.settle_guarded_release(
            &json!({"id": req_id, "error": {"code": -32000, "message": "boom"}}),
        );
        let sent = drain_cdp_frames(peer);
        assert_eq!(sent[0]["method"], "Target.closeTarget");
        assert_eq!(chrome.fetch_blocked.egress, 2);
        unsafe { libc::close(peer) };
    }

    #[test]
    fn worker_detach_cleans_guarded_and_pending() {
        let (mut chrome, peer) = fence_chrome(vec![]);
        chrome.set_fetch_guard(Arc::new(|_| true), Some("F1".into()));
        let ev = json!({"method":"Target.attachedToTarget","params":{
            "sessionId":"sw","waitingForDebugger":true,
            "targetInfo":{"targetId":"tw","type":"worker","url":"http://127.0.0.1:9/w.js"}}});
        chrome.handle_attached(&ev);
        assert!(chrome.guarded_sessions.contains_key("sw"));
        assert_eq!(chrome.pending_guarded_release.len(), 1);
        chrome.handle_incoming(json!({
            "method": "Target.detachedFromTarget",
            "params": {"sessionId": "sw"}
        }));
        assert!(!chrome.guarded_sessions.contains_key("sw"));
        assert!(chrome.pending_guarded_release.is_empty());
        unsafe { libc::close(peer) };
    }

    #[test]
    fn worker_block_never_counts_as_main() {
        let (mut chrome, peer) = fence_chrome(vec![]);
        chrome.set_fetch_guard(
            Arc::new(|url| url.starts_with("http://127.0.0.1")),
            Some("F1".into()),
        );
        chrome
            .guarded_sessions
            .insert("sw".into(), (GuardedKind::Worker, "tw".into()));
        for rt in ["Document", "Script", "WebSocket"] {
            chrome.answer_paused(&json!({
                "method": "Fetch.requestPaused",
                "sessionId": "sw",
                "params": {
                    "requestId": format!("r-{rt}"),
                    "frameId": "F1",
                    "resourceType": rt,
                    "request": {"url": "http://localhost:9/evil?secret=x"}
                }
            }));
        }
        assert_eq!(chrome.fetch_blocked.main, 0);
        assert_eq!(chrome.fetch_blocked.popup, 0);
        assert_eq!(chrome.fetch_blocked.egress, 3);
        assert_eq!(chrome.fetch_blocked.last_host.as_deref(), Some("localhost"));
        unsafe { libc::close(peer) };
    }

    // COLD-02: fresh ephemeral HOME makes fontconfig rescan every
    // system font (~930 ms of the ~1150 ms to first CDP response on
    // the reference VM). A seed copy of the fontconfig cache only
    // (no profile, no cookies, no shared writable state) removes it.
    #[test]
    fn fontcache_seed_copies_only_cache_files() {
        // Source home mein cache ke alawa Cookies/subdir ho toh
        // harvest sirf cache files + manifest rakhta hai, aur seed
        // copy manifest ko home mein nahi le jaati.
        let src_home = tempfile::tempdir().unwrap();
        std::fs::create_dir(src_home.path().join("fontconfig")).unwrap();
        std::fs::write(
            src_home.path().join("fontconfig/abc-le64.cache-12"),
            b"cache",
        )
        .unwrap();
        std::fs::write(src_home.path().join("fontconfig/CACHEDIR.TAG"), b"tag").unwrap();
        std::fs::write(src_home.path().join("fontconfig/Cookies"), b"secret").unwrap();
        std::fs::create_dir(src_home.path().join("fontconfig/subdir")).unwrap();
        let parent = tempfile::tempdir().unwrap();
        let seed = parent.path().join("fontconfig-seed");
        assert!(super::harvest_fontcache(src_home.path(), &seed).unwrap());
        assert!(!seed.join("Cookies").exists());
        let home = tempfile::tempdir().unwrap();
        let copied = super::seed_fontcache(&seed, home.path()).unwrap();
        assert_eq!(copied, 2);
        assert!(home.path().join("fontconfig/abc-le64.cache-12").is_file());
        assert!(!home.path().join("fontconfig/Cookies").exists());
        assert!(!home.path().join("fontconfig/subdir").exists());
        assert!(!home.path().join("fontconfig/.nx-seed-manifest").exists());
    }

    #[test]
    fn fontcache_seed_refuses_symlink_and_missing() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            super::seed_fontcache(std::path::Path::new("/nonexistent-nx"), home.path()).unwrap(),
            0
        );
        let real = tempfile::tempdir().unwrap();
        std::fs::write(real.path().join("a-le64.cache-12"), b"x").unwrap();
        let link_parent = tempfile::tempdir().unwrap();
        let link = link_parent.path().join("seed-link");
        std::os::unix::fs::symlink(real.path(), &link).unwrap();
        assert_eq!(super::seed_fontcache(&link, home.path()).unwrap(), 0);
        assert!(!home.path().join("fontconfig").exists());
    }

    #[test]
    fn fontcache_harvest_creates_seed_once() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("fontconfig")).unwrap();
        std::fs::write(home.path().join("fontconfig/a-le64.cache-12"), b"v1").unwrap();
        std::fs::write(home.path().join("fontconfig/junk.txt"), b"no").unwrap();
        let parent = tempfile::tempdir().unwrap();
        let seed = parent.path().join("fontconfig-seed");
        assert!(super::harvest_fontcache(home.path(), &seed).unwrap());
        assert_eq!(std::fs::read(seed.join("a-le64.cache-12")).unwrap(), b"v1");
        assert!(!seed.join("junk.txt").exists());
        // Second harvest never overwrites an existing seed.
        std::fs::write(home.path().join("fontconfig/a-le64.cache-12"), b"v2").unwrap();
        assert!(!super::harvest_fontcache(home.path(), &seed).unwrap());
        assert_eq!(std::fs::read(seed.join("a-le64.cache-12")).unwrap(), b"v1");
    }

    #[test]
    fn fontcache_seed_total_cap_refuses_whole_seed() {
        // COLD-04 hardening: per-file cap ke saath total cap bhi;
        // cap cross ho toh aadha seed chup-chaap copy nahi hota.
        let seed = tempfile::tempdir().unwrap();
        let chunk = vec![0u8; 40 * 1024 * 1024];
        let mut members = Vec::new();
        for name in [
            "a-le64.cache-12",
            "b-le64.cache-12",
            "c-le64.cache-12",
            "d-le64.cache-12",
        ] {
            std::fs::write(seed.path().join(name), &chunk).unwrap();
            let (size, sha256) = super::fontcache_hash_file(
                &seed.path().join(name),
                super::FONTCACHE_MAX_FILE_BYTES,
            )
            .unwrap();
            members.push(super::FontcacheMember {
                name: name.to_string(),
                size,
                sha256,
            });
        }
        // Sahi manifest ke saath bhi total cap (160 MiB > 128 MiB)
        // poora seed refuse karta hai.
        super::write_fontcache_manifest(seed.path(), &members).unwrap();
        let home = tempfile::tempdir().unwrap();
        assert_eq!(super::seed_fontcache(seed.path(), home.path()).unwrap(), 0);
        assert!(!home.path().join("fontconfig").exists());
    }

    #[test]
    fn fontcache_harvest_heals_empty_seed() {
        // COLD-04 self-heal: seed dir hai par khaali/corrupt hai toh
        // harvest hamesha ke liye band nahi rehna chahiye.
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("fontconfig")).unwrap();
        std::fs::write(home.path().join("fontconfig/a-le64.cache-12"), b"v1").unwrap();
        let parent = tempfile::tempdir().unwrap();
        let seed = parent.path().join("fontconfig-seed");
        std::fs::create_dir(&seed).unwrap();
        std::fs::write(seed.join("junk.txt"), b"corrupt").unwrap();
        assert!(super::harvest_fontcache(home.path(), &seed).unwrap());
        assert_eq!(std::fs::read(seed.join("a-le64.cache-12")).unwrap(), b"v1");
        assert!(!seed.join("junk.txt").exists());
    }

    #[test]
    fn fontcache_harvest_heals_symlink_seed_without_touching_target() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("fontconfig")).unwrap();
        std::fs::write(home.path().join("fontconfig/a-le64.cache-12"), b"v1").unwrap();
        let parent = tempfile::tempdir().unwrap();
        let target = parent.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep.txt"), b"keep").unwrap();
        let seed = parent.path().join("fontconfig-seed");
        std::os::unix::fs::symlink(&target, &seed).unwrap();
        assert!(super::harvest_fontcache(home.path(), &seed).unwrap());
        assert_eq!(std::fs::read(seed.join("a-le64.cache-12")).unwrap(), b"v1");
        assert!(!std::fs::symlink_metadata(&seed)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"keep");
        assert!(!target.join("a-le64.cache-12").exists());
    }

    #[test]
    fn fontcache_harvest_cleans_stale_quarantine_orphan() {
        // Dot review 2026-12-21: kill mid-quarantine ke baad seed
        // absent + quarantine orphan reh sakta hai. Agla harvest
        // poori nayi generation banaye aur orphan saaf kare.
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("fontconfig")).unwrap();
        std::fs::write(home.path().join("fontconfig/a-le64.cache-12"), b"v1").unwrap();
        let parent = tempfile::tempdir().unwrap();
        let orphan = parent.path().join(".fontconfig-seed-old-4242-7");
        std::fs::create_dir(&orphan).unwrap();
        std::fs::write(orphan.join("a-le64.cache-12"), b"stale").unwrap();
        let seed = parent.path().join("fontconfig-seed");
        assert!(super::harvest_fontcache(home.path(), &seed).unwrap());
        assert_eq!(std::fs::read(seed.join("a-le64.cache-12")).unwrap(), b"v1");
        assert!(!orphan.exists());
    }

    #[test]
    fn fontcache_concurrent_harvest_one_whole_generation() {
        // Do harvest ek saath: exactly ek jeete, aur seed ki saari
        // files ek hi generation se hon, mixed kabhi nahi.
        let parent = tempfile::tempdir().unwrap();
        let seed = parent.path().join("fontconfig-seed");
        let mut homes = Vec::new();
        for tag in [b"aa".as_slice(), b"bb".as_slice()] {
            let home = tempfile::tempdir().unwrap();
            std::fs::create_dir(home.path().join("fontconfig")).unwrap();
            std::fs::write(home.path().join("fontconfig/a-le64.cache-12"), tag).unwrap();
            std::fs::write(home.path().join("fontconfig/b-le64.cache-12"), tag).unwrap();
            homes.push(home);
        }
        let mut handles = Vec::new();
        for home in &homes {
            let home_path = home.path().to_path_buf();
            let seed_path = seed.clone();
            handles.push(std::thread::spawn(move || {
                super::harvest_fontcache(&home_path, &seed_path).unwrap()
            }));
        }
        let wins: Vec<bool> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(wins.iter().filter(|w| **w).count(), 1);
        let a = std::fs::read(seed.join("a-le64.cache-12")).unwrap();
        let b = std::fs::read(seed.join("b-le64.cache-12")).unwrap();
        assert_eq!(a, b);
        assert!(a == b"aa" || a == b"bb");
    }

    #[test]
    fn fontcache_copy_refuses_over_aggregate_budget() {
        // Enumeration ke baad growth race: copy khud budget se
        // zyada kabhi na likhe, aur dest par kuch na chhode.
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a-le64.cache-12");
        std::fs::write(&src, b"12345").unwrap();
        let dest = dir.path().join("out.cache-12");
        assert!(super::copy_fontcache_file(&src, &dest, 2).is_err());
        assert!(!dest.exists());
        let (bytes, sha256) = super::copy_fontcache_file(&src, &dest, 5).unwrap();
        assert_eq!(bytes, 5);
        assert_eq!(sha256.len(), 64);
        assert_eq!(std::fs::read(&dest).unwrap(), b"12345");
    }

    #[test]
    fn fontcache_seed_copy_waits_for_harvest_swap_lock() {
        // Exclusive (harvest swap) lock held ho toh seed copy rukti
        // hai; lock chhootte hi poori generation copy hoti hai.
        let parent = tempfile::tempdir().unwrap();
        let seed = parent.path().join("fontconfig-seed");
        let src_home = tempfile::tempdir().unwrap();
        std::fs::create_dir(src_home.path().join("fontconfig")).unwrap();
        std::fs::write(src_home.path().join("fontconfig/a-le64.cache-12"), b"v1").unwrap();
        assert!(super::harvest_fontcache(src_home.path(), &seed).unwrap());
        let home = tempfile::tempdir().unwrap();
        let lock = super::fontcache_seed_lock(&seed, true).unwrap();
        let seed_path = seed.clone();
        let home_path = home.path().to_path_buf();
        let handle =
            std::thread::spawn(move || super::seed_fontcache(&seed_path, &home_path).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!handle.is_finished());
        drop(lock);
        assert_eq!(handle.join().unwrap(), 1);
        assert_eq!(
            std::fs::read(home.path().join("fontconfig/a-le64.cache-12")).unwrap(),
            b"v1"
        );
    }

    // Dot review 2026-12-21 11:35 IST: manifest-validate ABBA se
    // pehle. Partial-but-plausible seed (missing/changed/extra
    // member, naam/owner/size sahi) usable nahi hona chahiye:
    // seed copy refuse, harvest poori generation rebuild kare.
    fn harvested_seed() -> (tempfile::TempDir, tempfile::TempDir, std::path::PathBuf) {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("fontconfig")).unwrap();
        std::fs::write(home.path().join("fontconfig/a-le64.cache-12"), b"aaaa").unwrap();
        std::fs::write(home.path().join("fontconfig/b-le64.cache-12"), b"bbbb").unwrap();
        let parent = tempfile::tempdir().unwrap();
        let seed = parent.path().join("fontconfig-seed");
        assert!(super::harvest_fontcache(home.path(), &seed).unwrap());
        (home, parent, seed)
    }

    #[test]
    fn fontcache_manifest_tampered_member_refused_and_rebuilt() {
        let (home, _parent, seed) = harvested_seed();
        // Same size, ek byte badla: size/naam check ise nahi pakadta.
        std::fs::write(seed.join("a-le64.cache-12"), b"aaab").unwrap();
        let dest = tempfile::tempdir().unwrap();
        assert_eq!(super::seed_fontcache(&seed, dest.path()).unwrap(), 0);
        assert!(!dest.path().join("fontconfig").exists());
        // Refuse ke baad rebuild: harvest poori generation wapas laye.
        assert!(super::harvest_fontcache(home.path(), &seed).unwrap());
        assert_eq!(
            std::fs::read(seed.join("a-le64.cache-12")).unwrap(),
            b"aaaa"
        );
        let dest2 = tempfile::tempdir().unwrap();
        assert_eq!(super::seed_fontcache(&seed, dest2.path()).unwrap(), 2);
    }

    #[test]
    fn fontcache_manifest_missing_or_extra_member_refused() {
        let (_home, _parent, seed) = harvested_seed();
        std::fs::remove_file(seed.join("b-le64.cache-12")).unwrap();
        let dest = tempfile::tempdir().unwrap();
        assert_eq!(super::seed_fontcache(&seed, dest.path()).unwrap(), 0);

        let (_home2, _parent2, seed2) = harvested_seed();
        std::fs::write(seed2.join("c-le64.cache-12"), b"extra").unwrap();
        let dest2 = tempfile::tempdir().unwrap();
        assert_eq!(super::seed_fontcache(&seed2, dest2.path()).unwrap(), 0);
        assert!(!dest2.path().join("fontconfig").exists());
    }

    #[test]
    fn fontcache_legacy_seed_without_manifest_refused_and_rebuilt() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("fontconfig")).unwrap();
        std::fs::write(home.path().join("fontconfig/a-le64.cache-12"), b"v1").unwrap();
        let parent = tempfile::tempdir().unwrap();
        let seed = parent.path().join("fontconfig-seed");
        std::fs::create_dir(&seed).unwrap();
        std::fs::write(seed.join("a-le64.cache-12"), b"old").unwrap();
        let dest = tempfile::tempdir().unwrap();
        assert_eq!(super::seed_fontcache(&seed, dest.path()).unwrap(), 0);
        assert!(super::harvest_fontcache(home.path(), &seed).unwrap());
        assert_eq!(std::fs::read(seed.join("a-le64.cache-12")).unwrap(), b"v1");
        let dest2 = tempfile::tempdir().unwrap();
        assert_eq!(super::seed_fontcache(&seed, dest2.path()).unwrap(), 1);
    }

    #[test]
    fn fontcache_symlinked_parent_fails_closed() {
        // Parent-path replacement: seed ka parent symlink ho toh
        // na seed copy, na harvest uske through kuch banaye/mitaye.
        let (home, parent, seed) = harvested_seed();
        let link_parent = tempfile::tempdir().unwrap();
        let link = link_parent.path().join("link");
        std::os::unix::fs::symlink(parent.path(), &link).unwrap();
        let seed_via_link = link.join("fontconfig-seed");
        let dest = tempfile::tempdir().unwrap();
        assert_eq!(
            super::seed_fontcache(&seed_via_link, dest.path()).unwrap(),
            0
        );
        assert!(!super::harvest_fontcache(home.path(), &seed_via_link).unwrap());
        // Asli seed untouched aur ab bhi valid hai.
        let dest2 = tempfile::tempdir().unwrap();
        assert_eq!(super::seed_fontcache(&seed, dest2.path()).unwrap(), 2);
    }

    #[test]
    fn resolve_profile_root_validates_strictly() {
        use std::os::unix::fs::PermissionsExt;
        let uid = unsafe { libc::getuid() };
        let fallback = std::path::PathBuf::from("/tmp");
        let base = tempfile::tempdir().unwrap();

        // Valid: absolute, existing, non-symlink dir, own uid, mode 0700.
        let valid = base.path().join("ok");
        std::fs::create_dir(&valid).unwrap();
        std::fs::set_permissions(&valid, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(super::resolve_profile_root_from(valid.to_str(), uid), valid);

        // Symlink to valid dir => fallback.
        let link = base.path().join("link");
        std::os::unix::fs::symlink(&valid, &link).unwrap();
        assert_eq!(
            super::resolve_profile_root_from(link.to_str(), uid),
            fallback
        );

        // Wrong modes => fallback.
        for bad_mode in [0o755, 0o777, 0o711, 0o1700] {
            let d = base.path().join(format!("m{bad_mode:o}"));
            std::fs::create_dir(&d).unwrap();
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(bad_mode)).unwrap();
            assert_eq!(
                super::resolve_profile_root_from(d.to_str(), uid),
                fallback,
                "mode {bad_mode:o} must fall back"
            );
        }

        // Relative path => fallback.
        assert_eq!(
            super::resolve_profile_root_from(Some("relative/profile-root"), uid),
            fallback
        );

        // Missing, empty, None, file, wrong uid => fallback.
        let missing = base.path().join("does-not-exist");
        assert_eq!(
            super::resolve_profile_root_from(missing.to_str(), uid),
            fallback
        );
        assert_eq!(super::resolve_profile_root_from(Some(""), uid), fallback);
        assert_eq!(super::resolve_profile_root_from(None, uid), fallback);
        let file = base.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            super::resolve_profile_root_from(file.to_str(), uid),
            fallback
        );
        assert_eq!(
            super::resolve_profile_root_from(valid.to_str(), uid.wrapping_add(1)),
            fallback
        );
    }

    #[test]
    fn fontcache_dirfd_cleanup_ancestor_swap_sentinel_untouched() {
        // Dot review 2026-12-21 12:09: check-before-act parent
        // symlink control stable containment nahi hai. Owned root
        // ka dirfd khulne ke baad ancestor symlink se badal jaye
        // toh destructive cleanup sirf dirfd wale asli inode ke
        // andar ho; bahar wala same-name sentinel untouched rahe.
        let root = tempfile::tempdir().unwrap();
        let owned = root.path().join("owned");
        std::fs::create_dir(&owned).unwrap();
        let orphan = owned.join(".fontconfig-seed-old-4242-7");
        std::fs::create_dir(&orphan).unwrap();
        std::fs::write(orphan.join("a-le64.cache-12"), b"stale").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let sentinel_dir = outside.path().join(".fontconfig-seed-old-4242-7");
        std::fs::create_dir(&sentinel_dir).unwrap();
        std::fs::write(sentinel_dir.join("sentinel.txt"), b"keep").unwrap();

        let parent_fd = super::fontcache_open_parent_fd(&owned).unwrap();
        // Ancestor swap: asli owned root side mein, uski jagah
        // outside ki taraf symlink. Path-based cleanup ab
        // sentinel ko mitayegi; dirfd cleanup nahi.
        let owned_real = root.path().join("owned-real");
        std::fs::rename(&owned, &owned_real).unwrap();
        std::os::unix::fs::symlink(outside.path(), &owned).unwrap();

        assert!(super::remove_fontcache_owned_at(
            &parent_fd,
            std::ffi::OsStr::new(".fontconfig-seed-old-4242-7")
        ));
        assert!(!owned_real.join(".fontconfig-seed-old-4242-7").exists());
        assert_eq!(
            std::fs::read(sentinel_dir.join("sentinel.txt")).unwrap(),
            b"keep"
        );

        // Slash wala naam kabhi ek component nahi hai: refuse,
        // sentinel phir bhi untouched.
        assert!(!super::remove_fontcache_owned_at(
            &parent_fd,
            std::ffi::OsStr::new("../sentinel.txt")
        ));
        assert_eq!(
            std::fs::read(sentinel_dir.join("sentinel.txt")).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn fontcache_dirfd_cleanup_symlink_entry_target_untouched() {
        // Orphan ki jagah symlink ho toh link khud hate, target
        // kabhi nahi — dirfd ke andar bhi.
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("keep.txt"), b"keep").unwrap();
        let link = root.path().join(".fontconfig-seed-old-1-2");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        let parent_fd = super::fontcache_open_parent_fd(root.path()).unwrap();
        assert!(super::remove_fontcache_owned_at(
            &parent_fd,
            std::ffi::OsStr::new(".fontconfig-seed-old-1-2")
        ));
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert_eq!(
            std::fs::read(outside.path().join("keep.txt")).unwrap(),
            b"keep"
        );
    }

    // BET1-CONSENT-02: one Fetch owner. The bundle guard decides
    // first (foreign request blocked, never held); an allowed POST is
    // held (no answer written); an allowed GET continues.
    #[test]
    fn consent_hold_coexists_with_bundle_guard() {
        let (mut chrome, peer) = fence_chrome(vec![]);
        chrome.set_fetch_guard(
            Arc::new(|url| url.starts_with("http://127.0.0.1")),
            Some("F1".into()),
        );
        chrome.set_consent_hold(crate::consent_hold::ConsentHold::default());
        let paused = |rid: &str, method: &str, url: &str| {
            json!({
                "method": "Fetch.requestPaused",
                "sessionId": "s1",
                "params": {
                    "requestId": rid,
                    "frameId": "F1",
                    "resourceType": "Fetch",
                    "request": {"method": method, "url": url, "headers": {},
                                "postData": "a=1", "hasPostData": true}
                }
            })
        };
        chrome.answer_paused(&paused("foreign", "POST", "http://evil.example/x"));
        chrome.answer_paused(&paused("held", "POST", "http://127.0.0.1:9/x"));
        chrome.answer_paused(&paused("get", "GET", "http://127.0.0.1:9/y"));
        assert_eq!(chrome.consent_hold().unwrap().held().len(), 1);
        assert_eq!(chrome.fetch_blocked.egress, 1);
        let mut buf = Vec::new();
        let first = peer_read_frame(peer, &mut buf);
        assert_eq!(first["method"], "Fetch.failRequest");
        assert_eq!(first["params"]["requestId"], "foreign");
        let second = peer_read_frame(peer, &mut buf);
        assert_eq!(second["method"], "Fetch.continueRequest");
        assert_eq!(second["params"]["requestId"], "get");
        unsafe { libc::close(peer) };
    }
}
