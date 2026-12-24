//! Jobs: what was asked, the plan, what was made, and what waits for whom.
//!
//! One lock holds all jobs and a counter that moves with every change; the
//! page and the agents wait on it. File work happens outside the lock. Each
//! job has its own folder, its own key and its own `Shield`, so jobs that run
//! together cannot reach each other's files or values.

use super::office::Row;
use super::private::{Fact, Shield};
use super::{io_fail, now_ms, private_dir, random_hex, write_private, Fail};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const MAX_FILES: usize = 20;
pub const MAX_RUNNING: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Planning,
    Working,
    /// Files are ready and wait for the person's look.
    Review,
    Done,
    Stopped,
    Failed,
}

impl Status {
    pub fn running(self) -> bool {
        matches!(self, Self::Planning | Self::Working)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InFile {
    pub id: String,
    pub name: String,
    pub size: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Planned,
    Running,
    /// Waits for the person.
    Asking,
    Done,
    Refused,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub action: String,
    /// File id, output name, path or folder, as the plan fixed them.
    pub args: BTreeMap<String, String>,
    /// Written by Nexus from the action and its arguments.
    pub says: String,
    /// The AI's own reason, shown as such.
    pub why: String,
    pub needs_person: bool,
    pub state: StepState,
    pub ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Output {
    pub name: String,
    pub size: usize,
    pub sha256: String,
    pub rows: Vec<Row>,
    pub kept: Vec<String>,
    pub notes: Vec<String>,
    /// What the formulas of an Excel file come to, when they were worked out.
    #[serde(default)]
    pub results: Vec<Row>,
    /// Labels of places the person left empty.
    pub empty: Vec<String>,
    /// Ids of places the AI is not sure about.
    pub unsure: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ask {
    /// The whole plan, when the person wants to see it first.
    Plan,
    Permission {
        step: String,
    },
    /// Values only the person knows. They go into the file, not to the AI.
    Values {
        step: String,
        labels: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub task: String,
    /// Later words of the person, and how many of them the agent has read.
    pub notes: Vec<String>,
    pub notes_read: usize,
    pub files: Vec<InFile>,
    pub agent: String,
    pub plan_first: bool,
    pub status: Status,
    pub title: String,
    pub steps: Vec<Step>,
    pub plans: u32,
    pub ask: Option<Ask>,
    pub outputs: Vec<Output>,
    /// The agent's last words, or why the job ended.
    pub message: String,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// Time inside Nexus commands, apart from waiting for people and AI.
    pub nexus_ms: f64,
    pub calls: u32,
    /// Paths the person said no to in this job.
    pub denied: Vec<String>,
}

/// What must not be written into `job.json`.
pub struct Live {
    pub key: String,
    /// The agent was seen to have no tool but Nexus.
    pub confined: bool,
    pub shield: Shield,
    /// Inputs of steps that wait for the person.
    pub waiting: BTreeMap<String, Value>,
    /// Results of steps, for the agent that waits.
    pub results: BTreeMap<String, Result<Value, Fail>>,
    pub group: Option<i32>,
    /// Counts the runs of the agent, so an old one cannot end a new one.
    pub run: u32,
}

pub struct Entry {
    pub job: Job,
    pub live: Live,
}

pub struct State {
    pub jobs: BTreeMap<String, Entry>,
    pub facts: Vec<Fact>,
    pub version: u64,
}

impl State {
    pub fn entry(&mut self, id: &str) -> Result<&mut Entry, Fail> {
        self.jobs
            .get_mut(id)
            .ok_or_else(|| Fail::new("JOB_UNKNOWN", "There is no such job"))
    }
}

pub struct Store {
    pub root: PathBuf,
    state: Mutex<State>,
    moved: Condvar,
}

fn poisoned<T>(e: std::sync::PoisonError<T>) -> T {
    e.into_inner()
}

impl Store {
    pub fn open(root: &Path) -> Result<Self, Fail> {
        private_dir(&root.join("jobs"))?;
        private_dir(&root.join("inbox"))?;
        let facts = match std::fs::read(root.join("facts.json")) {
            Ok(b) => serde_json::from_slice(&b)
                .map_err(|_| Fail::new("APP_STORAGE", "facts.json is damaged"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(io_fail(e)),
        };
        let mut jobs = BTreeMap::new();
        for dir in std::fs::read_dir(root.join("jobs")).map_err(io_fail)? {
            let dir = dir.map_err(io_fail)?.path();
            let read = std::fs::read(dir.join("job.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Job>(&b).ok());
            let Some(mut job) = read else { continue };
            if job.status.running() {
                job.status = Status::Stopped;
                job.message = "Nexus band ho gaya tha, kaam beech mein ruka".into();
                job.ask = None;
            }
            let shield = std::fs::read(dir.join("private.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            let live = Live {
                key: random_hex()?,
                confined: false,
                shield,
                waiting: BTreeMap::new(),
                results: BTreeMap::new(),
                group: None,
                run: 0,
            };
            jobs.insert(job.id.clone(), Entry { job, live });
        }
        Ok(Self {
            root: root.into(),
            state: Mutex::new(State {
                jobs,
                facts,
                version: 1,
            }),
            moved: Condvar::new(),
        })
    }

    pub fn job_dir(&self, id: &str) -> PathBuf {
        self.root.join("jobs").join(id)
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(poisoned)
    }

    /// Changes the state, saves the job, and wakes everyone who waits.
    pub fn change<T>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Entry) -> Result<T, Fail>,
    ) -> Result<T, Fail> {
        let mut st = self.lock();
        let e = st.entry(id)?;
        let out = f(e)?;
        let dir = self.job_dir(id);
        let json = serde_json::to_vec(&e.job).map_err(|_| io_fail(std::io::Error::other("")))?;
        write_private(&dir.join("job.json"), &json)?;
        let json =
            serde_json::to_vec(&e.live.shield).map_err(|_| io_fail(std::io::Error::other("")))?;
        write_private(&dir.join("private.json"), &json)?;
        st.version += 1;
        drop(st);
        self.moved.notify_all();
        Ok(out)
    }

    pub fn touch(&self) {
        self.lock().version += 1;
        self.moved.notify_all();
    }

    /// Waits until `ready` gives a value or `max` is over.
    pub fn wait<T>(
        &self,
        max: Duration,
        mut ready: impl FnMut(&mut State) -> Option<T>,
    ) -> Option<T> {
        let end = Instant::now() + max;
        let mut st = self.lock();
        loop {
            if let Some(v) = ready(&mut st) {
                return Some(v);
            }
            let left = end.checked_duration_since(Instant::now())?;
            st = self.moved.wait_timeout(st, left).unwrap_or_else(poisoned).0;
        }
    }

    pub fn save_facts(&self, facts: Vec<Fact>) -> Result<(), Fail> {
        for (i, f) in facts.iter().enumerate() {
            super::private::check_fact(f)?;
            let same = |g: &Fact| g.name.trim().eq_ignore_ascii_case(f.name.trim());
            if facts[..i].iter().any(same) {
                return Err(Fail::new("FACT_INVALID", "Ek naam do baar hai"));
            }
        }
        if facts.len() > 300 {
            return Err(Fail::new("FACT_INVALID", "300 se zyada details nahi"));
        }
        let mut st = self.lock();
        let json = serde_json::to_vec(&facts).map_err(|_| io_fail(std::io::Error::other("")))?;
        write_private(&self.root.join("facts.json"), &json)?;
        for e in st.jobs.values_mut().filter(|e| e.job.status.running()) {
            e.live.shield.learn_facts(&facts);
        }
        st.facts = facts;
        st.version += 1;
        drop(st);
        self.moved.notify_all();
        Ok(())
    }

    /// `files`: name and bytes, already checked by the caller.
    pub fn create(
        &self,
        task: String,
        files: Vec<(String, Vec<u8>)>,
        agent: String,
        plan_first: bool,
    ) -> Result<String, Fail> {
        let mut st = self.lock();
        if st.jobs.values().filter(|e| e.job.status.running()).count() >= MAX_RUNNING {
            return Err(Fail::new(
                "TOO_MANY_JOBS",
                format!("Ek saath {MAX_RUNNING} kaam chal rahe hain, ek khatam hone do"),
            ));
        }
        // Ids sort by time, so the newest job is last.
        let id = format!("{:013}-{}", now_ms(), &random_hex()?[..8]);
        let dir = self.job_dir(&id);
        for d in ["in", "out", "agent"] {
            private_dir(&dir.join(d))?;
        }
        let mut listed = Vec::new();
        for (n, (name, bytes)) in files.into_iter().enumerate() {
            let fid = format!("f{}", n + 1);
            write_private(&dir.join("in").join(&fid), &bytes)?;
            listed.push(InFile {
                id: fid,
                name,
                size: bytes.len(),
            });
        }
        let mut shield = Shield::default();
        shield.learn_facts(&st.facts);
        let job = Job {
            id: id.clone(),
            title: String::new(),
            task,
            notes: Vec::new(),
            notes_read: 0,
            files: listed,
            agent,
            plan_first,
            status: Status::Planning,
            steps: Vec::new(),
            plans: 0,
            ask: None,
            outputs: Vec::new(),
            message: String::new(),
            started_ms: now_ms(),
            ended_ms: None,
            nexus_ms: 0.0,
            calls: 0,
            denied: Vec::new(),
        };
        let live = Live {
            key: random_hex()?,
            confined: false,
            shield,
            waiting: BTreeMap::new(),
            results: BTreeMap::new(),
            group: None,
            run: 0,
        };
        st.jobs.insert(id.clone(), Entry { job, live });
        drop(st);
        self.change(&id, |_| Ok(()))?;
        Ok(id)
    }

    /// One line per command: names, codes and times, never a value or a path.
    pub fn log(&self, id: &str, what: &str, step: &str, outcome: &str, ms: f64) {
        let line = json!({"at": now_ms(), "command": what, "step": step, "outcome": outcome,
                          "ms": (ms * 1000.0).round() / 1000.0});
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(self.job_dir(id).join("steps.jsonl"));
        if let Ok(mut f) = file {
            let _ = writeln!(f, "{line}");
        }
    }

    /// What the page shows. It is the person's own screen, so values are in it.
    pub fn page(&self, st: &State, agents: Value) -> Value {
        let jobs: Vec<Value> = st
            .jobs
            .values()
            .rev()
            .take(50)
            .map(|e| {
                let mut v = serde_json::to_value(&e.job).unwrap_or_default();
                v["confined"] = json!(e.live.confined);
                if let Some(Ask::Permission { step }) = &e.job.ask {
                    v["asking"] = json!(e.job.steps.iter().find(|s| s.id == *step));
                }
                v
            })
            .collect();
        json!({"version": st.version, "jobs": jobs, "facts": st.facts, "agents": agents,
               "now": now_ms()})
    }
}
