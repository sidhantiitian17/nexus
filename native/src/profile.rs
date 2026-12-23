//! Persistent profile vault for the human sign-in bridge.
//!
//! Some sites (Google) refuse password sign-in from headless automation.
//! The legitimate route: the human signs in once in a headed browser
//! (`--headed --profile <name>`), and Nexus later reuses that same profile
//! headlessly. The profile directory holds session cookies, so it is
//! created owner-only (0700), symlinks are refused, and profile names are
//! restricted to a safe alphabet so a name can never escape the vault.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;

pub fn validate_profile_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("PROFILE_INVALID".to_string());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("PROFILE_INVALID".to_string());
    }
    Ok(())
}

pub fn profile_root() -> PathBuf {
    if let Ok(home) = std::env::var("NEXUS_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("profiles");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nexus").join("profiles")
}

fn ensure_private_dir(path: &PathBuf) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_dir() {
                return Err("PROFILE_INVALID".to_string());
            }
            if md.uid() != unsafe { libc::getuid() } {
                return Err("PROFILE_INVALID".to_string());
            }
        }
        Err(_) => {
            std::fs::create_dir_all(path).map_err(|_| "PROFILE_INVALID".to_string())?;
        }
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .map_err(|_| "PROFILE_INVALID".to_string())?;
    Ok(())
}

/// Resolves and prepares `<vault>/<name>` with a `u` user-data dir and `h`
/// home dir inside, mirroring the ephemeral layout.
pub fn prepare_profile(name: &str) -> Result<(PathBuf, PathBuf), String> {
    validate_profile_name(name)?;
    let root = profile_root();
    ensure_private_dir(&root)?;
    let dir = root.join(name);
    ensure_private_dir(&dir)?;
    let user_data = dir.join("u");
    let home = dir.join("h");
    ensure_private_dir(&user_data)?;
    ensure_private_dir(&home)?;
    Ok((user_data, home))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escaping_names() {
        for bad in [
            "",
            "../etc",
            "a/b",
            "a b",
            ".hidden",
            "a.b",
            &"x".repeat(65),
        ] {
            assert!(validate_profile_name(bad).is_err(), "{bad}");
        }
        for good in ["gemini", "work-1", "a_b", "A9"] {
            assert!(validate_profile_name(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn prepares_private_profile_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("NEXUS_HOME", tmp.path());
        let (u, h) = prepare_profile("gemini").unwrap();
        assert!(u.is_dir() && h.is_dir());
        let mode = std::fs::metadata(&u).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        std::env::remove_var("NEXUS_HOME");
    }
}
