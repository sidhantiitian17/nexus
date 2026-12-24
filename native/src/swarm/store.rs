//! What was read for one question, one owner-only file per page, so that a
//! page is not read again and every quote can be checked later.

use super::{page::Link, Plan};
use crate::ledger;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Page {
    pub url: String,
    pub ts: u64,
    pub hash: String,
    pub title: String,
    pub text: String,
    pub links: Vec<Link>,
    pub canonical: Option<String>,
    pub bytes: u64,
    /// The page moved here.
    pub to: Option<String>,
    /// Why nothing on this page is evidence.
    pub refused: Option<String>,
}

fn dir_of(plan: &Plan) -> Result<PathBuf, String> {
    let home = plan.ledger.parent().ok_or("SWARM_STORE")?;
    Ok(home.join("swarm").join(plan.key()?))
}

pub fn path_of(plan: &Plan, url: &str) -> Result<PathBuf, String> {
    let key = ledger::scope_key(url, None)?;
    Ok(dir_of(plan)?.join(format!("{}.json", ledger::extract_hash(&key))))
}

pub fn load(plan: &Plan, url: &str) -> Option<Page> {
    serde_json::from_slice(&std::fs::read(path_of(plan, url).ok()?).ok()?).ok()
}

pub fn save(plan: &Plan, page: &Page) -> Result<(), String> {
    let bad = |_| "SWARM_STORE".to_string();
    let dir = dir_of(plan)?;
    std::fs::create_dir_all(&dir).map_err(bad)?;
    for d in [Some(dir.as_path()), dir.parent()].into_iter().flatten() {
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).map_err(bad)?;
    }
    let raw = serde_json::to_vec(page).map_err(|_| "SWARM_STORE")?;
    let mut f = tempfile::NamedTempFile::new_in(&dir).map_err(bad)?;
    f.write_all(&raw).map_err(bad)?;
    f.persist(path_of(plan, &page.url)?)
        .map_err(|_| "SWARM_STORE")?;
    Ok(())
}
