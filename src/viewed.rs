//! Remembers which files you've marked viewed, between sessions.
//!
//! A file is keyed by its blob id, so a mark goes away by itself when new commits change
//! that file. Stored as JSON in `$XDG_STATE_HOME/rcc/viewed.json`.

use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Default)]
pub struct ViewedStore {
    path: Option<PathBuf>,
    /// "repo#pr" → file path → version key
    data: HashMap<String, HashMap<String, String>>,
}

impl ViewedStore {
    pub fn load() -> Self {
        let path = dirs::state_dir()
            .or_else(dirs::data_local_dir)
            .map(|d| d.join("rcc").join("viewed.json"));
        let data = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { path, data }
    }

    #[cfg(test)]
    pub fn at(path: PathBuf) -> Self {
        let mut s = Self {
            path: Some(path),
            data: HashMap::new(),
        };
        if let Some(d) = std::fs::read(s.path.as_ref().unwrap())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
        {
            s.data = d;
        }
        s
    }

    fn key(repo: &str, pr: &str) -> String {
        format!("{repo}#{pr}")
    }

    pub fn is_viewed(&self, repo: &str, pr: &str, file: &str, version: &str) -> bool {
        self.data
            .get(&Self::key(repo, pr))
            .and_then(|m| m.get(file))
            .is_some_and(|v| v == version)
    }

    pub fn set(&mut self, repo: &str, pr: &str, file: &str, version: &str, viewed: bool) {
        let entry = self.data.entry(Self::key(repo, pr)).or_default();
        if viewed {
            entry.insert(file.to_string(), version.to_string());
        } else {
            entry.remove(file);
        }
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(json) = serde_json::to_vec_pretty(&self.data) else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Write then rename, so a crash never leaves a half-written file.
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_and_resets_on_new_version() {
        let dir = std::env::temp_dir().join(format!("rcc-test-{}", std::process::id()));
        let path = dir.join("viewed.json");
        let mut s = ViewedStore::at(path.clone());
        s.set("repo", "1", "a.rs", "blob1", true);
        let s2 = ViewedStore::at(path);
        assert!(s2.is_viewed("repo", "1", "a.rs", "blob1"));
        assert!(!s2.is_viewed("repo", "1", "a.rs", "blob2"));
        assert!(!s2.is_viewed("repo", "2", "a.rs", "blob1"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
