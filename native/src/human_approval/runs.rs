//! Opens an approved run once, and writes each release down first.
//!
//! `used-runs` and `runs/<run id>.grant` lie in the user's own directory. A
//! program running as that user can delete them, so they protect against
//! mistakes and crashes, not against that user.

use super::files::{self, User};
use super::keys::open_at;
use super::sha256;
use crate::tradecore::grant::{
    Approval, ApprovalVerifier, Caps, Decision, RunGrant, RunPlan, StepRequest, UsedRuns,
};
use crate::tradecore::types::Refusal;
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::AsRawFd as _;

const USED: &str = "used-runs";
const USED_NEW: &str = "used-runs.new";
const LOCK: &str = "used-runs.lock";
const MAX_USED: u64 = 8 << 20;

fn state(detail: impl Into<String>) -> Refusal {
    Refusal::new("HUMAN_RUN_STATE", detail)
}

fn io_err(e: io::Error) -> Refusal {
    state(e.to_string())
}

fn load_used(dir: &File) -> Result<UsedRuns, Refusal> {
    match open_at(dir.as_raw_fd(), USED, libc::O_RDONLY, 0) {
        Ok(f) => {
            let mut text = String::new();
            f.take(MAX_USED).read_to_string(&mut text).map_err(io_err)?;
            UsedRuns::from_record(&text, sha256)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // A lost list would let old approvals open again.
            let open = format!("/proc/self/fd/{}", dir.as_raw_fd());
            let ran_before = std::fs::read_dir(open)
                .map_err(io_err)?
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".grant"));
            if ran_before {
                return Err(state("the list of used runs is missing"));
            }
            Ok(UsedRuns::new(sha256))
        }
        Err(e) => Err(io_err(e)),
    }
}

fn save_used(dir: &File, used: &UsedRuns) -> Result<(), Refusal> {
    files::unlink_at(dir, USED_NEW);
    files::create_new(dir, USED_NEW, used.to_record().as_bytes()).map_err(io_err)?;
    let (from, to) = (CString::new(USED_NEW), CString::new(USED));
    let (Ok(from), Ok(to)) = (from, to) else {
        return Err(state("bad name"));
    };
    let fd = dir.as_raw_fd();
    // SAFETY: both names are live C strings.
    if unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) } != 0 {
        return Err(io_err(io::Error::last_os_error()));
    }
    dir.sync_all().map_err(io_err)
}

/// An approved run and its audit file.
#[derive(Debug)]
pub struct OpenRun {
    grant: RunGrant,
    log: File,
    /// Audit lines already in the file.
    written: usize,
    /// Set when the file could not be written: nothing is released after it.
    broken: bool,
}

impl OpenRun {
    /// Checks the signature, burns the run id on disk, then opens the run.
    /// Every kind of run goes through here, so that one approval cannot open
    /// a trading run and a browser run.
    pub fn open(
        user: &User,
        plan: RunPlan,
        approval: &Approval,
        verifier: &dyn ApprovalVerifier,
        now_ms: u64,
    ) -> Result<Self, Refusal> {
        let dir = files::area(user, files::RUNS, true)?;
        let lock =
            open_at(dir.as_raw_fd(), LOCK, libc::O_RDWR | libc::O_CREAT, 0o600).map_err(io_err)?;
        // Two processes must not both find the run id unused.
        lock.lock().map_err(io_err)?;
        let mut used = load_used(&dir)?;
        let name = format!("{}.grant", plan.run_id);
        let grant = RunGrant::open(plan, approval, verifier, now_ms, &mut used)?;
        save_used(&dir, &used)?;
        let log = files::create_new(&dir, &name, grant.to_record().as_bytes()).map_err(io_err)?;
        Ok(Self {
            written: grant.audit().len(),
            grant,
            log,
            broken: false,
        })
    }

    /// Releases `request` under the first step of the plan that it fits; its
    /// own `step_id` is ignored. The audit line is on disk when this returns
    /// `Released`.
    pub fn release(&mut self, mut request: StepRequest, now_ms: u64) -> Decision {
        if self.broken {
            return Decision::Held {
                code: "HUMAN_RUN_STATE",
            };
        }
        let ids: Vec<String> = self
            .grant
            .plan()
            .steps
            .iter()
            .map(|s| s.step_id.clone())
            .collect();
        let mut nearest = "GRANT_STEP_UNKNOWN";
        for id in ids {
            request.step_id = id;
            let decision = self.grant.release(&request, now_ms);
            if self.save_lines().is_err() {
                self.broken = true;
                self.grant.revoke(now_ms);
                return Decision::Held {
                    code: "HUMAN_RUN_STATE",
                };
            }
            match decision {
                Decision::Released { .. } => return decision,
                Decision::Held { code } => {
                    if nearness(code) >= nearness(nearest) {
                        nearest = code;
                    }
                }
            }
        }
        Decision::Held { code: nearest }
    }

    fn save_lines(&mut self) -> io::Result<()> {
        let new = self.grant.audit().get(self.written..).unwrap_or(&[]);
        if new.is_empty() {
            return Ok(());
        }
        let text: String = new.iter().map(|l| l.text() + "\n").collect();
        self.log.write_all(text.as_bytes())?;
        self.log.sync_data()?;
        self.written = self.grant.audit().len();
        Ok(())
    }

    pub fn revoke(&mut self, now_ms: u64) {
        self.grant.revoke(now_ms);
        // Stopping always works; a line that cannot be saved changes nothing.
        let _ = self.save_lines();
    }

    pub fn finished(&self, now_ms: u64) -> bool {
        self.broken || now_ms >= self.grant.plan().expires_at_ms
    }

    /// Every later write fails, as on a full disk.
    #[cfg(test)]
    pub fn break_log_for_test(&mut self) {
        self.log = File::open("/dev/null").unwrap();
    }

    pub fn plan(&self) -> &RunPlan {
        self.grant.plan()
    }

    pub fn spent(&self) -> Caps {
        self.grant.spent()
    }
}

/// With several steps in a plan, report the refusal that came furthest.
fn nearness(code: &str) -> u8 {
    match code {
        "GRANT_STEP_UNKNOWN" => 0,
        "GRANT_METHOD" => 1,
        "GRANT_ORIGIN" => 2,
        "GRANT_PATH" => 3,
        "GRANT_EXTRA_FIELD" => 4,
        "GRANT_MISSING_FIELD" => 5,
        "GRANT_FIELD_BOUND" => 6,
        "GRANT_DIGEST" => 7,
        _ => 8,
    }
}
