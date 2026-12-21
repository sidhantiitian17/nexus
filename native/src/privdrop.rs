//! BROWSER-CLIENT-01: root par client ke liye browser khule, bina
//! sandbox band kiye. Chrome root ke saath sandbox refuse karta hai,
//! isliye ephemeral browser modes (jsonl/interactive/replay/
//! sandbox-probe) root par shuru hote hi privilege drop karke
//! non-root user (nobody) ke roop mein khud ko re-exec karte hain.
//! Profile/headed root par saaf refuse hote hain: signed-in profile
//! cookies shared nobody uid ko kabhi nahi jayengi. `--no-sandbox`
//! kabhi nahi lagta. Koi step fail = fail-closed structured error,
//! Chrome launch ki koshish hi nahi hoti.

use std::ffi::{CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropDecision {
    RunAsIs,
    DropAndReexec,
    RefuseRoot,
}

/// Pure decision, unit-testable on any machine.
pub fn decide(
    uid: u32,
    euid: u32,
    browser_mode: bool,
    has_profile: bool,
    headed: bool,
    already_dropped: bool,
) -> DropDecision {
    if uid != 0 && euid != 0 {
        return DropDecision::RunAsIs;
    }
    if !browser_mode {
        return DropDecision::RunAsIs;
    }
    if has_profile || headed || already_dropped {
        return DropDecision::RefuseRoot;
    }
    DropDecision::DropAndReexec
}

fn nobody_ids() -> Option<(u32, u32)> {
    let name = CString::new("nobody").ok()?;
    let pw = unsafe { libc::getpwnam(name.as_ptr()) };
    if pw.is_null() {
        return None;
    }
    let (uid, gid) = unsafe { ((*pw).pw_uid, (*pw).pw_gid) };
    if uid == 0 {
        return None;
    }
    Some((uid, gid))
}

/// True when every path component is other-executable and the file
/// itself is other-executable, so nobody can exec it after the drop.
fn other_executable(path: &std::path::Path) -> bool {
    let mut cur = std::path::PathBuf::new();
    for comp in path.components() {
        cur.push(comp);
        match std::fs::metadata(&cur) {
            Ok(m) => {
                if m.permissions().mode() & 0o001 == 0 {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o001 != 0)
        .unwrap_or(false)
}

/// True when nobody can read this file (other-read + traversable).
pub fn other_readable(path: &std::path::Path) -> bool {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(d) => d.join(path),
            Err(_) => return false,
        }
    };
    let mut cur = std::path::PathBuf::new();
    let comps: Vec<_> = abs.components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        cur.push(comp);
        match std::fs::metadata(&cur) {
            Ok(m) => {
                let last = idx + 1 == comps.len();
                let need = if last { 0o004 } else { 0o001 };
                if m.permissions().mode() & need == 0 {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    true
}

pub enum DropOutcome {
    /// Not root / not a browser mode: continue normally.
    RunAsIs,
    /// Root but refuse: caller prints structured error, exit 1.
    Refuse(&'static str),
}

/// Called from main() before browser modes start. On DropAndReexec
/// this never returns on success (exec replaces the process); any
/// failure is a refusal, never a root Chrome launch.
pub fn maybe_drop_privileges(
    browser_mode: bool,
    has_profile: bool,
    headed: bool,
    replay_file: Option<&str>,
) -> DropOutcome {
    let uid = unsafe { libc::getuid() };
    let euid = unsafe { libc::geteuid() };
    let already = std::env::var_os("NEXUS_PRIVILEGE_DROPPED").is_some();
    match decide(uid, euid, browser_mode, has_profile, headed, already) {
        DropDecision::RunAsIs => DropOutcome::RunAsIs,
        DropDecision::RefuseRoot => DropOutcome::Refuse(
            "Chrome root user ke saath sandbox mein nahi chal sakta. Profile/headed mode normal (non-root) user se chalao.",
        ),
        DropDecision::DropAndReexec => match drop_and_reexec(replay_file) {
            Ok(never) => match never {},
            Err(msg) => DropOutcome::Refuse(msg),
        },
    }
}

fn drop_and_reexec(replay_file: Option<&str>) -> Result<std::convert::Infallible, &'static str> {
    let (target_uid, target_gid) =
        nobody_ids().ok_or("Non-root user 'nobody' nahi mila; Nexus ko normal user se chalao.")?;
    let exe = std::env::current_exe()
        .map_err(|_| "Apna binary path nahi mila; Nexus ko normal user se chalao.")?;
    if !other_executable(&exe) {
        return Err(
            "Nexus binary non-root user ke liye executable jagah par nahi hai. Binary ko 0755 traversable jagah install karo ya Nexus ko normal user se chalao.",
        );
    }
    if let Some(file) = replay_file {
        if !other_readable(std::path::Path::new(file)) {
            return Err(
                "Replay file non-root user ke liye readable nahi hai. File ko readable jagah rakho ya Nexus ko normal user se chalao.",
            );
        }
    }
    // Private HOME/TMPDIR for the dropped process, owned by nobody.
    let home = std::env::temp_dir().join(format!("nexus-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir(&home).map_err(|_| "Private home directory nahi bani.")?;
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))
        .map_err(|_| "Private home directory surakshit nahi bani.")?;
    let home_c =
        CString::new(home.as_os_str().as_bytes()).map_err(|_| "Private home path invalid hai.")?;
    if unsafe { libc::chown(home_c.as_ptr(), target_uid, target_gid) } != 0 {
        return Err("Private home directory ka owner nahi badla.");
    }

    // Scrub environment: keep only what the browser path needs.
    // Proxy credentials stay (secret-blind bridge reads them in the
    // dropped process, Chrome never sees them); loader hooks go.
    let keep = [
        "PATH",
        "LANG",
        "NEXUS_CHROME_PATH",
        "NEXUS_LATENCY_PROFILE",
        "SSL_CERT_FILE",
        "http_proxy",
        "https_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "no_proxy",
        "NO_PROXY",
    ];
    let mut env_pairs: Vec<(String, String)> = Vec::new();
    for key in keep {
        if let Ok(v) = std::env::var(key) {
            env_pairs.push((key.to_string(), v));
        }
    }
    env_pairs.push(("HOME".to_string(), home.to_string_lossy().into_owned()));
    env_pairs.push(("TMPDIR".to_string(), home.to_string_lossy().into_owned()));
    env_pairs.push((
        "NEXUS_HOME".to_string(),
        home.join(".nexus").to_string_lossy().into_owned(),
    ));
    env_pairs.push(("NEXUS_PRIVILEGE_DROPPED".to_string(), "1".to_string()));

    let args: Vec<CString> = std::env::args_os()
        .map(|a| CString::new(a.as_os_str().as_bytes()).unwrap_or_default())
        .collect();
    let exe_c = CString::new(exe.as_os_str().as_bytes()).map_err(|_| "Binary path invalid hai.")?;

    unsafe {
        if libc::setgroups(0, std::ptr::null()) != 0 {
            return Err("Privilege drop fail hua (groups).");
        }
        if libc::setgid(target_gid) != 0 {
            return Err("Privilege drop fail hua (gid).");
        }
        if libc::setuid(target_uid) != 0 {
            return Err("Privilege drop fail hua (uid).");
        }
        if libc::getuid() == 0 || libc::geteuid() == 0 || libc::getgid() == 0 {
            return Err("Privilege drop verify nahi hua.");
        }
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    }

    eprintln!(
        "nexus: root par browser sandbox nahi chalta; non-root user mein privilege drop karke dobara shuru ho raha hai (sandbox on rahega)."
    );

    // Replace environment, then exec self with the same argv.
    for (k, _) in std::env::vars_os().collect::<Vec<_>>() {
        std::env::remove_var(&k);
    }
    for (k, v) in &env_pairs {
        std::env::set_var(k, v);
    }
    let mut argv: Vec<*const libc::c_char> = args.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());
    unsafe {
        libc::execv(exe_c.as_ptr(), argv.as_ptr());
    }
    Err("Privilege drop ke baad re-exec fail hua.")
}

/// CStr import guard for platforms where it is otherwise unused.
#[allow(dead_code)]
fn _cstr_marker(_: &CStr) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_matrix() {
        // Non-root: hamesha as-is.
        assert_eq!(
            decide(1000, 1000, true, false, false, false),
            DropDecision::RunAsIs
        );
        // Root ephemeral browser: drop.
        assert_eq!(
            decide(0, 0, true, false, false, false),
            DropDecision::DropAndReexec
        );
        // Euid root (setuid) bhi drop.
        assert_eq!(
            decide(1000, 0, true, false, false, false),
            DropDecision::DropAndReexec
        );
        // Root profile/headed: refuse, cookies shared uid ko nahi.
        assert_eq!(
            decide(0, 0, true, true, false, false),
            DropDecision::RefuseRoot
        );
        assert_eq!(
            decide(0, 0, true, false, true, false),
            DropDecision::RefuseRoot
        );
        // Drop ke baad bhi root dikhe toh loop nahi, refuse.
        assert_eq!(
            decide(0, 0, true, false, false, true),
            DropDecision::RefuseRoot
        );
        // Non-browser mode root par blanket rok nahi.
        assert_eq!(
            decide(0, 0, false, false, false, false),
            DropDecision::RunAsIs
        );
    }
}
