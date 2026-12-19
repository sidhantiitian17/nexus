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
    /// Host only, never the full URL (query strings can carry secrets).
    pub last_host: Option<String>,
}

/// POPUP-01: a non-main target session the bundle guard watches.
/// `Popup` = new page/webview target; `Iframe` = out-of-process
/// subframe target. Blocked documents count as popup vs sub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuardedKind {
    Popup,
    Iframe,
}

pub struct Chrome {
    child: Option<Child>,
    _proxy_bridge: Option<crate::proxy::ProxyBridge>,
    write_fd: Option<PipeFd>,
    read_fd: Option<PipeFd>,
    _temp_dir: Option<TempDir>,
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
    /// Sessions of declared popups/OOPIFs with Fetch guard armed.
    guarded_sessions: HashMap<String, (GuardedKind, String)>,
    /// Fetch.enable request id -> (session, target) awaiting its
    /// response before the paused target may be released. Release
    /// only on confirmed guard arming; on error the target is
    /// closed instead (fail-closed).
    pending_guarded_release: HashMap<u64, (String, String)>,
}

impl Chrome {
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

    /// Spawns the Chrome process and pipes without CDP session init.
    /// Fast (no browser startup wait); `finish_init` completes launch.
    pub fn spawn(opts: &LaunchOpts) -> Result<Self, String> {
        let eager = opts.eager;
        // Persistent profile (human sign-in bridge) or ephemeral temp dirs.
        let (temp_dir, user_data_dir, home_dir) = match &opts.profile {
            Some(name) => {
                let (u, h) = crate::profile::prepare_profile(name)?;
                (None, u, h)
            }
            None => {
                let temp_dir = tempfile::Builder::new()
                    .prefix("nx-")
                    .tempdir_in("/tmp")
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

        // Secret-blind proxy bridge: if the environment requires an
        // authenticated proxy, Chrome gets a loopback bridge address and
        // never sees the credentials.
        let proxy_bridge = match crate::proxy::proxy_from_env() {
            Some(cfg) => crate::proxy::start_bridge(cfg).ok(),
            None => None,
        };

        let chrome_bin = resolve_chrome().ok_or_else(|| "CHROME_NOT_FOUND".to_string())?;
        let mut cmd = Command::new(chrome_bin);
        // Launcher-only option. This changes page task ordering relative to paint.
        if eager {
            cmd.arg("--disable-features=DeferRendererTasksAfterInput");
        }
        cmd.env_clear()
            .env("HOME", &home_dir)
            .env("TMPDIR", &tmp_root)
            .env("XDG_CONFIG_HOME", &home_dir)
            .env("XDG_CACHE_HOME", &home_dir)
            .env("XDG_DATA_HOME", &home_dir)
            .env("LANG", "C.UTF-8")
            .env("PATH", "/usr/bin:/bin")
            .arg(if opts.headed {
                "--start-maximized"
            } else {
                "--headless=new"
            })
            .arg("--remote-debugging-pipe")
            .arg(user_data_arg)
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-networking")
            .arg("--disable-sync")
            .arg("--disable-default-apps")
            .arg("--disable-extensions")
            .arg("--disable-gpu")
            .arg("--mute-audio")
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let ca_hashes = crate::proxy::env_ca_spki_hashes();
        if !ca_hashes.is_empty() {
            cmd.arg(format!(
                "--ignore-certificate-errors-spki-list={}",
                ca_hashes.join(",")
            ));
        }
        if opts.profile.is_some() {
            // Ceremony Chrome uses --password-store=basic so the cookie
            // encryption key lives in the profile itself, not the OS
            // keyring (which isolated HOME/env cannot reach).
            cmd.arg("--password-store=basic");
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
        if let Some(bridge) = &proxy_bridge {
            cmd.arg(format!("--proxy-server=http://127.0.0.1:{}", bridge.port));
            cmd.arg(format!(
                "--proxy-bypass-list={}",
                crate::proxy::proxy_bypass_list()
            ));
        }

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

                Ok(())
            });
        }

        let child = cmd.spawn().map_err(|_| "CHROME_SPAWN_FAILED".to_string())?;
        drop(to_chrome_r);
        drop(from_chrome_w);

        Ok(Self {
            child: Some(child),
            _proxy_bridge: proxy_bridge,
            write_fd: Some(to_chrome_w),
            read_fd: Some(from_chrome_r),
            _temp_dir: temp_dir,
            read_buf: Vec::with_capacity(8192),
            next_id: 1,
            session_id: None,
            events: VecDeque::with_capacity(64),
            closed: false,
            term_flag: TERM_FLAG.get().cloned(),
            closing: false,
            fetch_guard: None,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
        })
    }

    /// CDP session init for a spawned Chrome: waits for the page
    /// target, attaches, enables Page/Runtime. This is the slow part
    /// of launch and is safe to run on a background thread.
    pub fn finish_init(&mut self) -> Result<(), String> {
        self.init_session()
    }

    fn init_session(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_millis(LAUNCH_TIMEOUT_MS);
        let mut target_id: Option<String> = None;

        while Instant::now() < deadline {
            let rem = remaining_ms(deadline);
            if rem == 0 {
                break;
            }
            let res = self.browser_call("Target.getTargets", json!({}), rem)?;
            if let Some(infos) = res.get("targetInfos").and_then(|v| v.as_array()) {
                let mut fallback: Option<String> = None;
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
                        target_id = Some(tid.to_string());
                        break;
                    }
                    if fallback.is_none() {
                        fallback = Some(tid.to_string());
                    }
                }
                if target_id.is_none() {
                    target_id = fallback;
                }
                if target_id.is_some() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let target_id = target_id.ok_or_else(|| "CDP_NO_TARGET".to_string())?;
        self.main_target_id = Some(target_id.clone());

        let rem = remaining_ms(deadline);
        if rem == 0 {
            return Err("CDP_TIMEOUT".to_string());
        }
        let attach = self.browser_call(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
            rem,
        )?;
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
        self.call("Page.enable", json!({}), rem)?;
        // FENCE-01: loader-fenced lifecycle completion events.
        let rem = remaining_ms(deadline);
        if rem == 0 {
            return Err("CDP_TIMEOUT".to_string());
        }
        self.call(
            "Page.setLifecycleEventsEnabled",
            json!({ "enabled": true }),
            rem,
        )?;

        let rem = remaining_ms(deadline);
        if rem == 0 {
            return Err("CDP_TIMEOUT".to_string());
        }
        self.call("Runtime.enable", json!({}), rem)?;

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

    pub fn fetch_blocked(&self) -> FetchBlocked {
        self.fetch_blocked.clone()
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
                        "patterns": [{
                            "urlPattern": "*",
                            "resourceType": "Document",
                            "requestStage": "Request"
                        }],
                        "handleAuthRequests": false
                    }),
                    Some(&session_id),
                );
                match armed {
                    Some(id) => {
                        self.pending_guarded_release
                            .insert(id, (session_id, target_id));
                    }
                    None => {
                        // Could not even ask: close, never release
                        // an unguarded declared popup.
                        self.guarded_sessions.remove(&session_id);
                        self.fetch_blocked.popup += 1;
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

    /// POPUP-01: a Fetch.enable response for a paused popup/OOPIF
    /// surfaced in a read loop. Confirmed arming releases the
    /// target; an error closes it — an unguarded popup never runs.
    fn settle_guarded_release(&mut self, msg: &Value) {
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some((session_id, target_id)) = self.pending_guarded_release.remove(&id) else {
            return;
        };
        if msg.get("error").is_some_and(|e| !e.is_null()) {
            self.guarded_sessions.remove(&session_id);
            self.fetch_blocked.popup += 1;
            self.write_detached("Target.closeTarget", json!({ "targetId": target_id }), None);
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
        let Some((request_id, url, frame_id, resource_type)) = fetch_paused_parts(msg) else {
            return;
        };
        // Patterns only pause Documents; anything else continues
        // untouched (assets are not bundle territory).
        let allow = resource_type != "Document" || guard(&url);
        if !allow {
            match kind.as_ref().map(|(k, _)| *k) {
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
        let (method, params) = if allow {
            ("Fetch.continueRequest", json!({ "requestId": request_id }))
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
        // stay inside territory are left alone.)
        if !allow {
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
    /// Declared page/iframe: arm Fetch guard, then release.
    GuardedRelease {
        session_id: String,
        target_id: String,
        kind: GuardedKind,
    },
    /// Main target itself, workers, internal targets: just release.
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
        _ => PopupDecision::Release {
            session_id: session_id.to_string(),
        },
    }
}

/// Extract (requestId, url, frameId, resourceType) from a
/// `Fetch.requestPaused` event. None when the event is malformed —
/// an unanswerable pause stays paused (contained).
fn fetch_paused_parts(msg: &Value) -> Option<(String, String, Option<String>, String)> {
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
    Some((request_id, url, frame_id, resource_type))
}

/// Host label for blocked stats: host only, never path/query.
fn blocked_host_label(url: &str) -> String {
    match url::Url::parse(url) {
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
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn chrome_override_file_is_found() {
        let _guard = ENV_LOCK.lock().unwrap();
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
        let _guard = ENV_LOCK.lock().unwrap();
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
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("chrome");
        std::fs::write(&fake, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("NEXUS_CHROME_PATH", &fake);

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
            "request":{"url":"http://localhost:9/foreign?token=secret","method":"GET"}}});
        let (rid, url, fid, rt) = fetch_paused_parts(&msg).unwrap();
        assert_eq!(rid, "r1");
        assert_eq!(fid.as_deref(), Some("F1"));
        assert_eq!(rt, "Document");
        assert_eq!(blocked_host_label(&url), "localhost");
        assert_eq!(blocked_host_label("data:text/html,hi"), "data");
        assert_eq!(blocked_host_label(":::"), "unparseable");
        // Malformed pauses are unanswerable, never guessed.
        assert!(fetch_paused_parts(&json!({"params":{}})).is_none());
        assert!(fetch_paused_parts(&json!({})).is_none());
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
            PopupDecision::Release {
                session_id: "sp".into()
            }
        );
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
            write_fd: Some(PipeFd(mine)),
            read_fd: Some(PipeFd(read_dup)),
            _temp_dir: None,
            read_buf: Vec::new(),
            next_id: 1,
            session_id: Some("s1".into()),
            events: VecDeque::new(),
            closed: false,
            term_flag: None,
            closing: false,
            fetch_guard: None,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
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
            write_fd: Some(PipeFd(mine)),
            read_fd: Some(PipeFd(read_dup)),
            _temp_dir: None,
            read_buf: Vec::new(),
            next_id: 1,
            session_id: Some("s1".into()),
            events: VecDeque::new(),
            closed: false,
            term_flag: None,
            closing: false,
            fetch_guard: None,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
        };
        chrome.call_detached("Runtime.releaseObject", json!({"objectId":"x"}));
        let res = chrome.call("Runtime.evaluate", json!({}), 5_000).unwrap();
        assert_eq!(res["m"], "Runtime.evaluate");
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
            write_fd: Some(PipeFd(mine)),
            read_fd: Some(PipeFd(read_dup)),
            _temp_dir: None,
            read_buf: Vec::new(),
            next_id: 1,
            session_id: Some("s1".into()),
            events: buffered.into_iter().collect(),
            closed: false,
            term_flag: None,
            closing: false,
            fetch_guard: None,
            main_frame_id: None,
            fetch_blocked: FetchBlocked::default(),
            main_target_id: None,
            guarded_sessions: HashMap::new(),
            pending_guarded_release: HashMap::new(),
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
}
