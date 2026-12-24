//! The separate copy: only the changed files, kept outside the project.
//!
//! The project's own files are written in one place, `accept`, and only when
//! each still reads as it did when its first change was made.

pub use super::edit::Op;
use super::project::Project;
use super::{edit, io_fail, Fail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const MAX_CHANGES: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Change {
    pub file: String,
    pub before: String,
    pub after: String,
    /// The person's request that this came from; none when made by hand.
    pub ask: Option<u64>,
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    /// Each changed file as it stood in the project.
    base: BTreeMap<String, String>,
    now: BTreeMap<String, String>,
    changes: Vec<Change>,
    /// The last accepted set, (before, after), for taking it back.
    accepted: BTreeMap<String, (String, String)>,
}

pub struct Draft {
    pub project: Project,
    file: PathBuf,
    kept: Kept,
    version: u64,
}

pub fn private_dir(path: &Path) -> Result<(), Fail> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(io_fail)
}

/// Write beside, then rename: a reader sees the old file or the new one.
fn replace_file(path: &Path, bytes: &[u8], mode: u32) -> Result<(), Fail> {
    let dir = path
        .parent()
        .ok_or_else(|| Fail::new("FILE_FAILED", "Folder nahi hai"))?;
    let mut t = tempfile::Builder::new()
        .prefix(".nexus-")
        .tempfile_in(dir)
        .map_err(io_fail)?;
    t.write_all(bytes).map_err(io_fail)?;
    t.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))
        .map_err(io_fail)?;
    t.as_file().sync_all().map_err(io_fail)?;
    t.persist(path).map_err(|e| io_fail(e.error))?;
    Ok(())
}

impl Draft {
    pub fn open(project: Project, state: &Path) -> Result<Self, Fail> {
        private_dir(state)?;
        let file = state.join("draft.json");
        let kept = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice(&b).map_err(|_| {
                Fail::new(
                    "DRAFT_UNREADABLE",
                    format!(
                        "Pichli copy padhi nahi gayi, use dekhein ya hatayein: {}",
                        file.display()
                    ),
                )
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Kept::default(),
            Err(e) => return Err(io_fail(e)),
        };
        Ok(Self {
            project,
            file,
            kept,
            version: 1,
        })
    }

    pub fn version(&self) -> u64 {
        self.version
    }
    pub fn changes(&self) -> &[Change] {
        &self.kept.changes
    }
    pub fn can_take_back(&self) -> bool {
        !self.kept.accepted.is_empty()
    }
    pub fn changed(&self, file: &str) -> Option<&str> {
        self.kept.now.get(file).map(String::as_str)
    }
    pub fn read(&self, file: &str) -> Result<String, Fail> {
        self.changed(file)
            .map_or_else(|| self.project.read(file), |s| Ok(s.into()))
    }

    fn save(&mut self) -> Result<(), Fail> {
        self.version += 1;
        let bytes = serde_json::to_vec(&self.kept)
            .map_err(|_| Fail::new("FILE_FAILED", "Copy save nahi hui"))?;
        let mut f = std::fs::OpenOptions::new();
        // Made private before anything is in it.
        f.create(true)
            .append(true)
            .mode(0o600)
            .open(&self.file)
            .map_err(io_fail)?;
        replace_file(&self.file, &bytes, 0o600)
    }

    pub fn change(&mut self, file: &str, op: &Op, ask: Option<u64>) -> Result<(), Fail> {
        self.project.editable(file)?;
        if self.kept.changes.len() >= MAX_CHANGES {
            return Err(Fail::new(
                "DRAFT_FULL",
                "Bahut badlaav ho gaye, pehle inhe lagayein ya hatayein",
            ));
        }
        let before = self.read(file)?;
        let after = edit::apply(&before, file, op)?;
        if after == before {
            return Err(Fail::new("NOTHING_CHANGED", "Isse kuch nahi badla"));
        }
        if !self.kept.base.contains_key(file) {
            self.kept.base.insert(file.into(), before.clone());
        }
        self.kept.now.insert(file.into(), after.clone());
        self.kept.changes.push(Change {
            file: file.into(),
            before,
            after,
            ask,
        });
        self.save()
    }

    pub fn undo(&mut self) -> Result<(), Fail> {
        let last = self
            .kept
            .changes
            .pop()
            .ok_or_else(|| Fail::new("NOTHING_TO_UNDO", "Wapas lene ko kuch nahi hai"))?;
        if self.kept.base.get(&last.file) == Some(&last.before) {
            self.kept.base.remove(&last.file);
            self.kept.now.remove(&last.file);
        } else {
            self.kept.now.insert(last.file, last.before);
        }
        self.save()
    }

    pub fn drop_all(&mut self) -> Result<(), Fail> {
        self.kept.base.clear();
        self.kept.now.clear();
        self.kept.changes.clear();
        self.save()
    }

    /// All files or none: (expected now, to write) for each.
    fn write(&self, set: &BTreeMap<String, (String, String)>) -> Result<(), Fail> {
        let mut ready = Vec::new();
        for (file, (old, new)) in set {
            let path = self.project.editable(file)?;
            if self.project.read(file)? != *old {
                return Err(Fail::new(
                    "STALE_FILE",
                    format!("{file} kisi aur ne badal di hai, isliye kuch nahi likha"),
                ));
            }
            let mode = path.metadata().map_err(io_fail)?.permissions().mode() & 0o777;
            ready.push((path, mode, old, new));
        }
        for (i, (path, mode, _, new)) in ready.iter().enumerate() {
            if let Err(e) = replace_file(path, new.as_bytes(), *mode) {
                for (path, mode, old, _) in &ready[..i] {
                    replace_file(path, old.as_bytes(), *mode)?;
                }
                return Err(e);
            }
        }
        Ok(())
    }

    /// Put the copy into the project. `seen` is the version that the person
    /// had on the screen: a change after it is not theirs yet.
    pub fn accept(&mut self, seen: u64) -> Result<(), Fail> {
        if seen != self.version {
            return Err(Fail::new(
                "DRAFT_CHANGED",
                "Copy abhi abhi badli hai, dobara dekh kar haan karein",
            ));
        }
        if self.kept.changes.is_empty() {
            return Err(Fail::new(
                "NOTHING_CHANGED",
                "Lagane ko koi badlaav nahi hai",
            ));
        }
        let mut set = BTreeMap::new();
        for (f, old) in &self.kept.base {
            set.insert(f.clone(), (old.clone(), self.kept.now[f].clone()));
        }
        self.write(&set)?;
        self.kept.accepted = set;
        self.drop_all()
    }

    pub fn take_back(&mut self) -> Result<(), Fail> {
        if self.kept.accepted.is_empty() {
            return Err(Fail::new("NOTHING_TO_UNDO", "Wapas lene ko kuch nahi hai"));
        }
        if !self.kept.changes.is_empty() {
            return Err(Fail::new(
                "DRAFT_NOT_EMPTY",
                "Pehle naye badlaav lagayein ya hatayein",
            ));
        }
        let back = self
            .kept
            .accepted
            .iter()
            .map(|(f, (old, new))| (f.clone(), (new.clone(), old.clone())))
            .collect();
        self.write(&back)?;
        self.kept.accepted.clear();
        self.save()
    }
}
