//! Safe discovery and manifest validation for Android SlotBound mods.
//!
//! This first-stage loader only discovers unpacked mod directories. It never
//! executes a mod's Lua code. Execution and ZIP extraction are separate,
//! explicit follow-up stages.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

const MANIFEST_NAME: &str = "mod.json";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    /// Relative path to a future Lua entry point. Discovery validates it but
    /// deliberately does not execute it.
    #[serde(default)]
    pub entry: Option<String>,
    /// Mods are opt-in. A manifest cannot silently enable executable code.
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DiscoveredMod {
    pub manifest: ModManifest,
    pub directory: String,
    pub entry_valid: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RejectedMod {
    pub directory: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ModScanReport {
    pub root: String,
    pub root_exists: bool,
    pub discovered: Vec<DiscoveredMod>,
    pub rejected: Vec<RejectedMod>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

fn safe_relative_path(value: &str) -> bool {
    if value.is_empty() || value.len() > 240 || value.contains('\\') {
        return false;
    }
    let path = Path::new(value);
    path.components().all(|part| matches!(part, Component::Normal(_)))
}

fn inspect_mod(directory: &Path) -> Result<DiscoveredMod, String> {
    let manifest_path = directory.join(MANIFEST_NAME);
    let metadata = fs::metadata(&manifest_path)
        .map_err(|e| format!("cannot read mod.json: {e}"))?;
    if !metadata.is_file() {
        return Err("mod.json is not a regular file".into());
    }
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err("mod.json exceeds 64 KiB".into());
    }

    let bytes = fs::read(&manifest_path).map_err(|e| format!("cannot read mod.json: {e}"))?;
    let manifest: ModManifest = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid mod.json: {e}"))?;

    if !valid_id(&manifest.id) {
        return Err("id must be 1-64 ASCII letters, digits, '.', '_' or '-'".into());
    }
    if manifest.name.trim().is_empty() || manifest.name.len() > 100 {
        return Err("name must contain 1-100 characters".into());
    }
    if manifest.version.trim().is_empty() || manifest.version.len() > 40 {
        return Err("version must contain 1-40 characters".into());
    }
    if manifest.description.len() > 2_000 || manifest.author.len() > 100 {
        return Err("description or author is too long".into());
    }

    let entry_valid = if let Some(entry) = manifest.entry.as_deref() {
        if !safe_relative_path(entry) {
            return Err("entry must be a safe relative path without '..' or absolute components".into());
        }
        let canonical_root = directory.canonicalize()
            .map_err(|e| format!("cannot resolve mod directory: {e}"))?;
        let candidate = directory.join(entry);
        let canonical_entry = candidate.canonicalize()
            .map_err(|_| format!("entry file does not exist: {entry}"))?;
        if !canonical_entry.starts_with(&canonical_root) || !canonical_entry.is_file() {
            return Err("entry resolves outside the mod directory or is not a file".into());
        }
        true
    } else {
        false
    };

    Ok(DiscoveredMod {
        manifest,
        directory: directory.to_string_lossy().into_owned(),
        entry_valid,
    })
}

/// Scan immediate child directories of Download/slotbound. Folder names do
/// not determine mod identity; the validated manifest ID does.
pub fn scan_mods(root: &Path) -> ModScanReport {
    let mut report = ModScanReport {
        root: root.to_string_lossy().into_owned(),
        root_exists: root.is_dir(),
        discovered: Vec::new(),
        rejected: Vec::new(),
    };

    if !report.root_exists {
        return report;
    }

    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) => {
            report.rejected.push(RejectedMod {
                directory: root.to_string_lossy().into_owned(),
                reason: format!("cannot list mod folder: {e}"),
            });
            return report;
        }
    };

    let mut directories = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            if kind.is_dir() { Some(entry.path()) } else { None }
        })
        .collect::<Vec<PathBuf>>();
    directories.sort();

    let mut ids = HashSet::new();
    for directory in directories {
        match inspect_mod(&directory) {
            Ok(found) if ids.insert(found.manifest.id.clone()) => report.discovered.push(found),
            Ok(found) => report.rejected.push(RejectedMod {
                directory: directory.to_string_lossy().into_owned(),
                reason: format!("duplicate mod id: {}", found.manifest.id),
            }),
            Err(reason) => report.rejected.push(RejectedMod {
                directory: directory.to_string_lossy().into_owned(),
                reason,
            }),
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> PathBuf {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("slotbound-mods-{label}-{nonce}"));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn discovers_valid_mod_and_keeps_it_disabled_by_default() {
        let root = temp_root("valid");
        let dir = root.join("first");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("main.lua"), "return true").unwrap();
        fs::write(dir.join("mod.json"), r#"{"id":"example.first","name":"First Mod","version":"1.0","entry":"main.lua"}"#).unwrap();

        let report = scan_mods(&root);
        assert_eq!(report.discovered.len(), 1);
        assert!(report.discovered[0].entry_valid);
        assert!(!report.discovered[0].manifest.enabled);
        assert!(report.rejected.is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_parent_traversal_entry() {
        let root = temp_root("traversal");
        let dir = root.join("bad");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mod.json"), r#"{"id":"bad.mod","name":"Bad","version":"1","entry":"../outside.lua"}"#).unwrap();

        let report = scan_mods(&root);
        assert!(report.discovered.is_empty());
        assert!(report.rejected[0].reason.contains("safe relative path"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reports_missing_root_without_failing() {
        let root = temp_root("missing").join("not-created");
        let report = scan_mods(&root);
        assert!(!report.root_exists);
        assert!(report.discovered.is_empty());
        assert!(report.rejected.is_empty());
    }
}
