//! A sandbox that Nexus puts round a program before it starts (Linux).
//!
//! Chrome brings its own sandbox. A small engine that runs page scripts, the
//! network and the disk in one process has none, so a hole in it would open
//! all that the user can open. Here the kernel holds the line instead:
//!
//! * Landlock: read only system libraries, fonts and certificates; write only
//!   the run's own folder; start no other program; with a gate, connect to
//!   that one port; signal nobody outside.
//! * seccomp: no way to look into other processes, no local sockets (keys and
//!   containers listen there), no mounts, no kernel interfaces a page needs not.
//!
//! All of it is built before the fork. The child only makes system calls, and
//! if one of them fails the program does not start.

#[cfg(target_os = "linux")]
pub use linux::Jail;

#[cfg(not(target_os = "linux"))]
pub struct Jail;
#[cfg(not(target_os = "linux"))]
impl Jail {
    pub fn new(_: &std::fs::File, _: &std::path::Path, _: Option<u16>) -> Result<Self, String> {
        Err("ENGINE_SANDBOX_UNAVAILABLE".into())
    }
    pub fn enter(&mut self) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    const UNAVAILABLE: &str = "ENGINE_SANDBOX_UNAVAILABLE";

    // linux/landlock.h
    const EXECUTE: u64 = 1;
    const WRITE_FILE: u64 = 1 << 1;
    const READ_FILE: u64 = 1 << 2;
    const READ_DIR: u64 = 1 << 3;
    const TRUNCATE: u64 = 1 << 14;
    const FS_V3: u64 = (1 << 15) - 1;
    const IOCTL_DEV: u64 = 1 << 15;
    const NET_BIND_CONNECT: u64 = 3;
    const NET_CONNECT: u64 = 2;
    const SCOPES: u64 = 3;

    #[repr(C)]
    struct Ruleset {
        fs: u64,
        net: u64,
        scoped: u64,
    }
    #[repr(C, packed)]
    struct PathRule {
        access: u64,
        fd: i32,
    }
    #[repr(C)]
    struct PortRule {
        access: u64,
        port: u64,
    }

    /// What a browser engine reads from the system. Nothing under a home
    /// folder, `/etc` file by file, and of `/proc` only what names nobody.
    const READABLE: &[&str] = &[
        "/lib",
        "/lib64",
        "/usr/lib",
        "/usr/lib64",
        "/usr/local/lib",
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        "/usr/share/fontconfig",
        "/usr/share/zoneinfo",
        "/usr/share/locale",
        "/usr/share/ca-certificates",
        "/etc/fonts",
        "/etc/ssl/certs",
        "/etc/ssl/openssl.cnf",
        "/etc/pki/tls/certs",
        "/etc/pki/ca-trust/extracted",
        "/etc/ca-certificates/extracted",
        "/etc/resolv.conf",
        "/etc/hosts",
        "/etc/nsswitch.conf",
        "/etc/host.conf",
        "/etc/gai.conf",
        "/etc/localtime",
        "/etc/ld.so.cache",
        "/etc/ld.so.preload",
        "/dev/zero",
        "/dev/random",
        "/dev/urandom",
        "/proc/cpuinfo",
        "/proc/meminfo",
        "/sys/devices/system/cpu",
    ];
    const LOADERS: &[&str] = &[
        "/lib64/ld-linux-x86-64.so.2",
        "/lib/ld-linux-aarch64.so.1",
        "/lib/ld-linux-armhf.so.3",
    ];

    pub struct Jail {
        rules: OwnedFd,
        filter: Vec<libc::sock_filter>,
        /// Places in `filter` that must hold the program's own process id.
        own_pid: Vec<usize>,
    }

    fn open_path(p: &Path) -> Option<File> {
        File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_CLOEXEC)
            .open(p)
            .ok()
    }

    impl Jail {
        /// `exe`: the only program that may start. `own`: the only folder it
        /// may write. `gate`: the only local port it may connect to.
        pub fn new(exe: &File, own: &Path, gate: Option<u16>) -> Result<Self, String> {
            let no = |_| UNAVAILABLE.to_string();
            // SAFETY: asks for the version only.
            let abi =
                unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0usize, 0usize, 1u32) };
            // Version 3 is the first that also stops truncating a file.
            if abi < 3 {
                return Err(UNAVAILABLE.into());
            }
            let fs = FS_V3 | if abi >= 5 { IOCTL_DEV } else { 0 };
            let net = if gate.is_some() && abi >= 4 {
                NET_BIND_CONNECT
            } else {
                0
            };
            let set = Ruleset {
                fs,
                net,
                scoped: if abi >= 6 { SCOPES } else { 0 },
            };
            let size = match abi {
                3 => 8usize,
                4 | 5 => 16,
                _ => 24,
            };
            // SAFETY: `set` lives through the call and `size` is within it.
            let fd = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, &set, size, 0u32) };
            if fd < 0 {
                return Err(UNAVAILABLE.into());
            }
            // SAFETY: the kernel just gave us this descriptor.
            let rules = unsafe { OwnedFd::from_raw_fd(fd as i32) };
            let allow = |f: &File, mut access: u64| -> io::Result<()> {
                if !f.metadata()?.is_dir() {
                    access &= EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE | IOCTL_DEV;
                }
                let r = PathRule {
                    access: access & fs,
                    fd: f.as_raw_fd(),
                };
                // SAFETY: `r` and both descriptors live through the call.
                let rc = unsafe {
                    libc::syscall(libc::SYS_landlock_add_rule, rules.as_raw_fd(), 1, &r, 0u32)
                };
                if rc == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            };
            allow(exe, READ_FILE | EXECUTE).map_err(no)?;
            let own = open_path(own).ok_or(UNAVAILABLE)?;
            allow(&own, fs & !EXECUTE).map_err(no)?;
            for p in READABLE {
                if let Some(f) = open_path(Path::new(p)) {
                    allow(&f, READ_FILE | READ_DIR).map_err(no)?;
                }
            }
            for p in LOADERS {
                if let Some(f) = open_path(Path::new(p)) {
                    allow(&f, READ_FILE | EXECUTE).map_err(no)?;
                }
            }
            if let Some(f) = open_path(Path::new("/dev/null")) {
                allow(&f, READ_FILE | WRITE_FILE).map_err(no)?;
            }
            if let (Some(port), true) = (gate, net != 0) {
                let r = PortRule {
                    access: NET_CONNECT,
                    port: u64::from(port),
                };
                // SAFETY: `r` and the descriptor live through the call.
                let rc = unsafe {
                    libc::syscall(libc::SYS_landlock_add_rule, rules.as_raw_fd(), 2, &r, 0u32)
                };
                if rc != 0 {
                    return Err(UNAVAILABLE.into());
                }
            }
            let (filter, own_pid) = filter(gate.is_some()).ok_or(UNAVAILABLE)?;
            Ok(Self {
                rules,
                filter,
                own_pid,
            })
        }

        /// Runs in the child between fork and exec: system calls only.
        pub fn enter(&mut self) -> io::Result<()> {
            // SAFETY: plain system calls on memory that the fork copied.
            unsafe {
                let pid = libc::getpid() as u32;
                for i in &self.own_pid {
                    self.filter[*i].k = pid;
                }
                let prog = libc::sock_fprog {
                    len: self.filter.len() as u16,
                    filter: self.filter.as_mut_ptr(),
                };
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                    || libc::syscall(
                        libc::SYS_landlock_restrict_self,
                        self.rules.as_raw_fd(),
                        0u32,
                    ) != 0
                    || libc::prctl(
                        libc::PR_SET_SECCOMP,
                        libc::SECCOMP_MODE_FILTER as libc::c_ulong,
                        &prog,
                        0,
                        0,
                    ) != 0
                {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        }
    }

    const DENIED: &[libc::c_long] = &[
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_kcmp,
        libc::SYS_pidfd_open,
        libc::SYS_pidfd_getfd,
        libc::SYS_pidfd_send_signal,
        libc::SYS_rt_sigqueueinfo,
        libc::SYS_rt_tgsigqueueinfo,
        libc::SYS_tkill,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_pivot_root,
        libc::SYS_chroot,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_open_by_handle_at,
        libc::SYS_name_to_handle_at,
        libc::SYS_init_module,
        libc::SYS_finit_module,
        libc::SYS_delete_module,
        libc::SYS_kexec_load,
        libc::SYS_reboot,
        libc::SYS_swapon,
        libc::SYS_swapoff,
        libc::SYS_acct,
        libc::SYS_quotactl,
        libc::SYS_personality,
        libc::SYS_mq_open,
        libc::SYS_shmget,
        libc::SYS_shmat,
        libc::SYS_msgget,
        libc::SYS_semget,
    ];

    fn filter(gated: bool) -> Option<(Vec<libc::sock_filter>, Vec<usize>)> {
        let arch: u32 = if cfg!(target_arch = "x86_64") {
            0xC000_003E
        } else if cfg!(target_arch = "aarch64") {
            0xC000_00B7
        } else {
            return None;
        };
        const LD: u16 = 0x20;
        const JEQ: u16 = 0x15;
        const JGE: u16 = 0x35;
        const AND: u16 = 0x54;
        const RET: u16 = 0x06;
        const ALLOW: u32 = 0x7fff_0000;
        const EPERM: u32 = 0x0005_0001;
        const KILL: u32 = 0x8000_0000;
        let op = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
        // Low half of argument n (both machines are little endian).
        let arg = |n: u32| 16 + 8 * n;
        let mut f = vec![
            op(LD, 0, 0, 4),
            op(JEQ, 1, 0, arch),
            op(RET, 0, 0, KILL),
            op(LD, 0, 0, 0),
            // x86-64 also answers a second set of numbers.
            op(JGE, 0, 1, 0x4000_0000),
            op(RET, 0, 0, EPERM),
        ];
        for nr in DENIED {
            f.push(op(JEQ, 0, 1, *nr as u32));
            f.push(op(RET, 0, 0, EPERM));
        }
        let mut own = Vec::new();
        // Signals only to itself.
        for nr in [libc::SYS_kill, libc::SYS_tgkill] {
            f.push(op(JEQ, 0, 4, nr as u32));
            f.push(op(LD, 0, 0, arg(0)));
            own.push(f.len());
            f.push(op(JEQ, 0, 1, 0));
            f.push(op(RET, 0, 0, ALLOW));
            f.push(op(RET, 0, 0, EPERM));
        }
        // Sockets: internet, and the kernel's own address list for lookups.
        // Behind a gate there is no UDP either, so no way round by name lookup.
        f.push(op(JEQ, 1, 0, libc::SYS_socket as u32));
        f.push(op(RET, 0, 0, ALLOW));
        f.push(op(LD, 0, 0, arg(0)));
        f.push(op(JEQ, 0, 1, libc::AF_NETLINK as u32));
        f.push(op(RET, 0, 0, ALLOW));
        f.push(op(JEQ, 2, 0, libc::AF_INET as u32));
        f.push(op(JEQ, 1, 0, libc::AF_INET6 as u32));
        f.push(op(RET, 0, 0, EPERM));
        if gated {
            f.push(op(LD, 0, 0, arg(1)));
            f.push(op(AND, 0, 0, 0xf));
            f.push(op(JEQ, 1, 0, libc::SOCK_STREAM as u32));
            f.push(op(RET, 0, 0, EPERM));
        }
        f.push(op(RET, 0, 0, ALLOW));
        Some((f, own))
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "jail_tests.rs"]
mod tests;
