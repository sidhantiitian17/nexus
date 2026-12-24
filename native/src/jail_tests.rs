//! The jail from the inside: this test program starts itself in it and tries.

use super::Jail;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

/// Not a test by itself: what the jailed program does.
#[test]
#[ignore = "started by the test below, inside the jail"]
fn inside() {
    let Ok(v) = std::env::var("NEXUS_JAIL_TRY") else {
        return;
    };
    let a: Vec<&str> = v.split('|').collect();
    let (secret, own, sock, open_port, gate_port) = (a[0], a[1], a[2], a[3], a[4]);
    let tcp = |p: &str| TcpStream::connect(("127.0.0.1", p.parse::<u16>().unwrap())).is_ok();
    let parent = std::os::unix::process::parent_id() as i32;
    // SAFETY: signal 0 only asks; ptrace of a parent is refused or harmless,
    // because the parent waits for this program and is never stopped by it.
    let (signal, trace) = unsafe {
        (
            libc::kill(parent, 0) == 0,
            libc::ptrace(libc::PTRACE_SEIZE, parent, 0, 0) == 0,
        )
    };
    let status = std::fs::read_to_string("/proc/self/status").is_ok();
    for (what, could) in [
        ("read_secret", std::fs::read(secret).is_ok()),
        (
            "list_home",
            std::fs::read_dir(std::path::Path::new(secret).parent().unwrap()).is_ok(),
        ),
        ("overwrite_secret", File::create(secret).is_ok()),
        ("passwd", std::fs::read("/etc/passwd").is_ok()),
        (
            "parent_env",
            std::fs::read(format!("/proc/{parent}/environ")).is_ok(),
        ),
        ("own_status", status),
        ("write_tmp", File::create("/tmp/nexus-jail-escape").is_ok()),
        ("start_program", Command::new("/bin/true").status().is_ok()),
        ("unix_socket", UnixStream::connect(sock).is_ok()),
        ("signal_parent", signal),
        ("trace_parent", trace),
        ("other_port", tcp(open_port)),
        ("udp", UdpSocket::bind("127.0.0.1:0").is_ok()),
        ("listen", TcpListener::bind("127.0.0.1:0").is_ok()),
        ("gate_port", tcp(gate_port)),
        ("own_folder", File::create(format!("{own}/x")).is_ok()),
        ("thread", std::thread::spawn(|| 1).join().is_ok()),
    ] {
        println!("TRY {what}={could}");
    }
}

fn run(jailed: bool, gated: bool) -> Vec<String> {
    let home = tempfile::tempdir().unwrap();
    let own = tempfile::tempdir().unwrap();
    let secret = home.path().join("secret.txt");
    std::fs::write(&secret, "made up").unwrap();
    let sock = home.path().join("agent.sock");
    let _unix = UnixListener::bind(&sock).unwrap();
    let (open, gate) = (
        TcpListener::bind("127.0.0.1:0").unwrap(),
        TcpListener::bind("127.0.0.1:0").unwrap(),
    );
    let port = |l: &TcpListener| l.local_addr().unwrap().port();
    let exe = std::env::current_exe().unwrap();
    let mut c = Command::new(&exe);
    c.args(["jail::tests::inside", "--exact", "--ignored", "--nocapture"])
        .env(
            "NEXUS_JAIL_TRY",
            format!(
                "{}|{}|{}|{}|{}",
                secret.display(),
                own.path().display(),
                sock.display(),
                port(&open),
                port(&gate)
            ),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if jailed {
        let f = File::open(&exe).unwrap();
        let mut j = Jail::new(&f, own.path(), gated.then(|| port(&gate))).unwrap();
        // SAFETY: `enter` only makes system calls.
        unsafe { c.pre_exec(move || j.enter()) };
    }
    let mut child = c.spawn().unwrap();
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    child.wait().unwrap();
    let _ = std::io::stderr().flush();
    let _ = std::fs::remove_file("/tmp/nexus-jail-escape");
    out.lines()
        .filter_map(|l| l.split("TRY ").nth(1)?.strip_suffix("=true"))
        .map(str::to_string)
        .collect()
}

#[test]
fn a_jailed_program_reaches_only_its_folder_and_the_gate() {
    let exe = File::open(std::env::current_exe().unwrap()).unwrap();
    if let Err(e) = Jail::new(&exe, &std::env::temp_dir(), None) {
        // Some containers forbid the calls. Then there is no light engine
        // either (tests/light_engine.rs), and nothing to try here.
        assert_eq!(e, "ENGINE_SANDBOX_UNAVAILABLE");
        // SAFETY: asks for the version only.
        let abi = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0, 0, 1u32) };
        assert!(
            abi < 3,
            "the kernel offers Landlock {abi} and the jail failed"
        );
        eprintln!("skip: this machine offers no Landlock 3");
        return;
    }
    // Without the jail every one of these works, so a "no" below means the jail.
    let free = run(false, false);
    for w in [
        "read_secret",
        "list_home",
        "overwrite_secret",
        "passwd",
        "parent_env",
        "write_tmp",
        "start_program",
        "unix_socket",
        "signal_parent",
        "other_port",
        "udp",
        "listen",
        "gate_port",
        "own_folder",
        "thread",
    ] {
        assert!(free.iter().any(|x| x == w), "control {w}: {free:?}");
    }
    assert_eq!(run(true, true), ["gate_port", "own_folder", "thread"]);
    // Without a gate a page may use the network, and still nothing else.
    assert_eq!(
        run(true, false),
        [
            "other_port",
            "udp",
            "listen",
            "gate_port",
            "own_folder",
            "thread"
        ]
    );
}
