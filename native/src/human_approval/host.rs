//! Is a person really behind this root command?
//!
//! The password that sudo asks for is the only thing an agent running as the
//! same user does not have. So the command refuses whenever sudo might not
//! have asked, and whenever another user could have changed this program.

use super::files::User;
use super::keys::trusted_program;
use crate::tradecore::types::Refusal;
use std::ffi::CString;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Groups whose members can become root without a password on many systems.
const ROOT_LIKE_GROUPS: &[&str] = &["docker", "lxd", "incus-admin", "incus", "libvirt", "disk"];

#[derive(Debug)]
pub struct Invoker {
    pub user: User,
    /// Things the person should know; none of them stops the approval.
    pub warnings: Vec<String>,
}

fn sudo_required(detail: &str) -> Refusal {
    Refusal::new("HUMAN_SUDO_REQUIRED", detail)
}

fn argv(pid: i32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(
        raw.split(|b| *b == 0)
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect(),
    )
}

/// `-k` must be the very first option. Further on it could be the value of
/// another option, such as a prompt.
pub(super) fn ignores_cached_password(argv: &[String]) -> bool {
    matches!(
        argv.get(1).map(String::as_str),
        Some("-k" | "--reset-timestamp")
    )
}

/// The sudo program that started this process with `-k`.
fn parent_sudo() -> Result<PathBuf, Refusal> {
    // SAFETY: no preconditions.
    let pid = unsafe { libc::getppid() };
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
        .map_err(|_| sudo_required("cannot see what started this command"))?;
    let is_sudo = matches!(
        exe.file_name().and_then(|n| n.to_str()),
        Some("sudo" | "sudo-rs")
    );
    if !is_sudo || trusted_program(&exe, 0).is_err() {
        return Err(sudo_required("start it directly with: sudo -k nexus ..."));
    }
    if !argv(pid).is_some_and(|a| ignores_cached_password(&a)) {
        return Err(Refusal::new(
            "HUMAN_SUDO_CACHED",
            "sudo may have used a remembered password; put -k right after sudo",
        ));
    }
    Ok(exe)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Probe {
    AsksPassword,
    NoPassword,
    Unknown(String),
}

/// Reads the outcome of `sudo -n -k <harmless command>` run by the user.
pub(super) fn read_probe(success: bool, stderr: &str) -> Probe {
    if success {
        Probe::NoPassword
    } else if stderr.contains("password is required")
        || stderr.contains("authentication is required")
    {
        Probe::AsksPassword
    } else {
        Probe::Unknown(stderr.lines().next().unwrap_or("no answer").to_string())
    }
}

/// All groups of `user`: sudo rules are often written for a group.
fn groups(user: &User) -> io::Result<Vec<libc::gid_t>> {
    let name = CString::new(user.name.as_str())?;
    let mut list = vec![0 as libc::gid_t; 256];
    let mut n = list.len() as libc::c_int;
    // SAFETY: `list` has room for `n` entries and both live for the call.
    let rc = unsafe { libc::getgrouplist(name.as_ptr(), user.gid, list.as_mut_ptr(), &mut n) };
    if rc < 0 {
        return Err(io::Error::other("too many groups"));
    }
    list.truncate(n.max(0) as usize);
    Ok(list)
}

/// A command that starts with exactly the rights of `user`.
fn command_as(user: &User, program: &Path) -> io::Result<Command> {
    let groups = groups(user)?;
    let (uid, gid) = (user.uid, user.gid);
    let mut c = Command::new(program);
    c.env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .current_dir("/")
        .stdin(Stdio::null());
    // SAFETY: the closure makes three system calls on data made before the
    // fork, and allocates nothing.
    unsafe {
        c.pre_exec(move || {
            if libc::setgroups(groups.len() as _, groups.as_ptr()) != 0
                || libc::setgid(gid) != 0
                || libc::setuid(uid) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(c)
}

fn check_sudo(sudo: &Path, me: &Path, user: &User) -> Result<(), Refusal> {
    let me = me.to_string_lossy();
    // The general rule, and rules written for this very program.
    for command in [
        &["/bin/true"][..],
        &[&me, "approve", "probe"],
        &[&me, "trade", "approve", "probe"],
    ] {
        let probe = command_as(user, sudo)
            .and_then(|mut c| {
                c.args(["-n", "-k", "-u", "root", "--"])
                    .args(command)
                    .output()
            })
            .map_or_else(
                |e| Probe::Unknown(e.to_string()),
                |o| read_probe(o.status.success(), &String::from_utf8_lossy(&o.stderr)),
            );
        match probe {
            Probe::AsksPassword => {}
            Probe::NoPassword => {
                return Err(Refusal::new(
                    "HUMAN_SUDO_NOT_PROTECTED",
                    "sudo works without a password here, so an agent could approve for you; \
                     remove NOPASSWD from the sudo rules first",
                ))
            }
            Probe::Unknown(why) => {
                return Err(Refusal::new(
                    "HUMAN_SUDO_CHECK_FAILED",
                    format!("could not find out whether sudo asks for a password: {why}"),
                ))
            }
        }
    }
    Ok(())
}

fn warnings(sudo: &Path, user: &User) -> Vec<String> {
    let mut out = Vec::new();
    let list = Command::new(sudo)
        .env_clear()
        .env("LC_ALL", "C")
        .args(["-n", "-l", "-U", &user.name])
        .stdin(Stdio::null())
        .output();
    match list {
        Ok(o) if o.status.success() => {
            for l in String::from_utf8_lossy(&o.stdout).lines() {
                if l.contains("NOPASSWD") || l.contains("!authenticate") {
                    out.push(format!("sudo needs no password for: {}", l.trim()));
                }
            }
        }
        _ => out.push("could not list this user's sudo rules".into()),
    }
    if let Ok(gids) = groups(user) {
        let known = std::fs::read_to_string("/etc/group").unwrap_or_default();
        for line in known.lines() {
            let mut parts = line.split(':');
            let (name, gid) = (parts.next().unwrap_or(""), parts.nth(1));
            let member = gid
                .and_then(|g| g.parse().ok())
                .is_some_and(|g| gids.contains(&g));
            if member && ROOT_LIKE_GROUPS.contains(&name) {
                out.push(format!(
                    "group {name:?} can often become root without a password"
                ));
            }
        }
    }
    out
}

fn check_binary() -> Result<PathBuf, Refusal> {
    let bad = |why: String| {
        Refusal::new(
            "HUMAN_BINARY_NOT_TRUSTED",
            format!(
                "{why}; install it with: sudo install -o root -g root -m 0755 nexus \
                 /usr/local/bin/nexus"
            ),
        )
    };
    let me = std::fs::read_link("/proc/self/exe").map_err(|e| bad(e.to_string()))?;
    let at_path = trusted_program(&me, 0)
        .and_then(|f| f.metadata().map_err(|e| e.to_string()))
        .map_err(bad)?;
    let running = std::fs::metadata("/proc/self/exe").map_err(|e| bad(e.to_string()))?;
    if (at_path.dev(), at_path.ino()) != (running.dev(), running.ino()) {
        return Err(bad("the program was replaced while running".into()));
    }
    Ok(me)
}

/// Every condition for a root command, or the reason to stop.
pub fn preflight() -> Result<Invoker, Refusal> {
    // SAFETY: no preconditions.
    let (ruid, euid) = unsafe { (libc::getuid(), libc::geteuid()) };
    if ruid != 0 || euid != 0 {
        return Err(Refusal::new(
            "HUMAN_ROOT_REQUIRED",
            "only a person with the sudo password can do this: sudo -k nexus ...",
        ));
    }
    let sudo = parent_sudo()?;
    // Set by sudo itself, whatever the caller had in its environment.
    let user = std::env::var("SUDO_UID")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|uid| *uid != 0)
        .and_then(User::by_uid)
        .ok_or_else(|| sudo_required("run it from your own user, not from a root shell"))?;
    // SAFETY: no preconditions.
    if unsafe { libc::isatty(0) != 1 || libc::isatty(1) != 1 } {
        return Err(Refusal::new(
            "HUMAN_TTY_REQUIRED",
            "input and output must both be a terminal",
        ));
    }
    let me = check_binary()?;
    check_sudo(&sudo, &me, &user)?;
    let warnings = warnings(&sudo, &user);
    Ok(Invoker { user, warnings })
}
