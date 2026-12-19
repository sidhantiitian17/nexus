use std::collections::VecDeque;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::RawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tempfile::TempDir;

const CHROME_BIN: &str = "/opt/google/chrome/chrome";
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

pub struct Chrome {
    child: Option<Child>,
    pid: u32,
    write_fd: Option<PipeFd>,
    read_fd: Option<PipeFd>,
    _temp_dir: TempDir,
    read_buf: Vec<u8>,
    next_id: u64,
    session_id: Option<String>,
    events: VecDeque<Value>,
    closed: bool,
}

impl Chrome {
    pub fn launch(eager: bool) -> Result<Self, String> {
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

        let (to_chrome_r, to_chrome_w) = create_cloexec_pipe()?;
        let (from_chrome_r, from_chrome_w) = create_cloexec_pipe()?;

        set_nonblocking(to_chrome_w.as_raw())?;
        set_nonblocking(from_chrome_r.as_raw())?;

        let child_in_fd = to_chrome_r.as_raw();
        let child_out_fd = from_chrome_w.as_raw();
        let parent_pid = unsafe { libc::getpid() };

        let mut user_data_arg = OsString::from("--user-data-dir=");
        user_data_arg.push(user_data_dir.as_os_str());

        let mut cmd = Command::new(CHROME_BIN);
        // Launcher-only option. This changes page task ordering relative to paint.
        if eager {
            cmd.arg("--disable-features=DeferRendererTasksAfterInput");
        }
        cmd.env_clear()
            .env("HOME", &home_dir)
            .env("TMPDIR", temp_dir.path())
            .env("XDG_CONFIG_HOME", &home_dir)
            .env("XDG_CACHE_HOME", &home_dir)
            .env("XDG_DATA_HOME", &home_dir)
            .env("LANG", "C.UTF-8")
            .env("PATH", "/usr/bin:/bin")
            .arg("--headless=new")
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

        let pid = child.id();
        let mut chrome = Self {
            child: Some(child),
            pid,
            write_fd: Some(to_chrome_w),
            read_fd: Some(from_chrome_r),
            _temp_dir: temp_dir,
            read_buf: Vec::with_capacity(8192),
            next_id: 1,
            session_id: None,
            events: VecDeque::with_capacity(64),
            closed: false,
        };

        if let Err(err) = chrome.init_session() {
            chrome.close();
            return Err(err);
        }

        Ok(chrome)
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

    pub fn browser_call(
        &mut self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        self.send_command(method, params, None, timeout_ms)
    }

    pub fn pid(&self) -> u32 {
        self.pid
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
                if let Some(ev) = sanitize_incoming_event(msg) {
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

    pub fn clear_events(&mut self) {
        self.events.clear();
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
        self.closed = true;
        self.write_fd = None;
        self.read_fd = None;

        if let Some(mut child) = self.child.take() {
            let pid = child.id() as libc::pid_t;
            match child.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    unsafe {
                        libc::kill(-pid, libc::SIGTERM);
                    }
                    let deadline = Instant::now() + Duration::from_millis(150);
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
                if let Some(ev) = sanitize_incoming_event(msg) {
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
            let timeout = poll_timeout_ms(deadline)?;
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
                return parsed.map_err(|_| "CDP_PROTOCOL_ERROR".to_string());
            }
            scanned = self.read_buf.len();

            let timeout = poll_timeout_ms(deadline)?;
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

fn sanitize_incoming_event(msg: Value) -> Option<Value> {
    #[cfg(test)]
    if msg["method"] == "Tracing.dataCollected" {
        crate::engine::timeline::events(&msg["params"]["value"]);
        return None;
    }
    let method = msg.get("method").and_then(Value::as_str)?;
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
