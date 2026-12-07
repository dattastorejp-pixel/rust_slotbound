//! Safe discovery and validation for Android SlotBound mods and custom characters.
//!
//! Character packages are data-only in this milestone. The scanner validates
//! character definitions and their assets; it does not execute mod Lua or
//! register characters with the original game's LuaJIT data tables yet.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

const MANIFEST_NAME: &str = "mod.json";
const CHARACTER_NAME: &str = "character.json";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_CHARACTER_BYTES: u64 = 128 * 1024;
const MAX_CHARACTER_ASSET_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    /// Relative path to a future Lua entry point. It is validated, never run.
    #[serde(default)]
    pub entry: Option<String>,
    /// Mods are opt-in. A manifest cannot silently enable executable code.
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterDefinition {
    pub schema_version: u32,
    /// Globally unique character ID, independent of the containing mod ID.
    pub id: String,
    pub name: String,
    pub class: String,
    pub rarity: String,
    pub stats: CharacterStats,
    pub attack: CharacterAttack,
    pub assets: CharacterAssets,
    /// Reserved for the data-driven ability registry; unknown abilities are rejected.
    #[serde(default)]
    pub abilities: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterStats {
    pub health: f32,
    pub attack: f32,
    pub attack_speed: f32,
    pub range: f32,
    pub cost: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterAttack {
    pub kind: String,
    pub cooldown: f32,
    #[serde(default = "default_projectile_speed")]
    pub projectile_speed: f32,
}

fn default_projectile_speed() -> f32 { 0.0 }

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CharacterAssets {
    pub battle_sprite: String,
    pub portrait: String,
    #[serde(default)]
    pub projectile: Option<String>,
    #[serde(default)]
    pub skill_icon: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DiscoveredMod {
    pub manifest: ModManifest,
    pub directory: String,
    pub entry_valid: bool,
    pub character: Option<CharacterDefinition>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RejectedMod {
    pub directory: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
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
    Path::new(value).components().all(|part| matches!(part, Component::Normal(_)))
}

fn validate_asset(directory: &Path, root: &Path, value: &str) -> Result<(), String> {
    if !safe_relative_path(value) {
        return Err(format!("asset path must be safe and relative: {value}"));
    }
    let candidate = directory.join(value);
    let canonical = candidate.canonicalize()
        .map_err(|_| format!("character asset does not exist: {value}"))?;
    if !canonical.starts_with(root) || !canonical.is_file() {
        return Err(format!("character asset escapes mod directory or is not a file: {value}"));
    }
    let metadata = fs::metadata(&canonical)
        .map_err(|e| format!("cannot inspect character asset {value}: {e}"))?;
    if metadata.len() == 0 || metadata.len() > MAX_CHARACTER_ASSET_BYTES {
        return Err(format!("character asset must be 1 byte to 32 MiB: {value}"));
    }
    Ok(())
}

fn inspect_character(directory: &Path) -> Result<Option<CharacterDefinition>, String> {
    let path = directory.join(CHARACTER_NAME);
    if !path.exists() { return Ok(None); }
    let metadata = fs::metadata(&path)
        .map_err(|e| format!("cannot inspect character.json: {e}"))?;
    if !metadata.is_file() { return Err("character.json is not a regular file".into()); }
    if metadata.len() > MAX_CHARACTER_BYTES { return Err("character.json exceeds 128 KiB".into()); }

    let bytes = fs::read(&path).map_err(|e| format!("cannot read character.json: {e}"))?;
    let character: CharacterDefinition = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid character.json: {e}"))?;

    if character.schema_version != 1 { return Err("unsupported character schema_version (expected 1)".into()); }
    if !valid_id(&character.id) { return Err("character id must be 1-64 ASCII letters, digits, '.', '_' or '-'".into()); }
    if character.name.trim().is_empty() || character.name.len() > 100 { return Err("character name must contain 1-100 characters".into()); }
    if !["warrior", "archer", "spear", "horse", "mage", "jester", "duelist"].contains(&character.class.as_str()) {
        return Err(format!("unsupported character class: {}", character.class));
    }
    if !["normal", "advance", "rare", "legend", "prism"].contains(&character.rarity.as_str()) {
        return Err(format!("unsupported character rarity: {}", character.rarity));
    }
    let s = &character.stats;
    if !s.health.is_finite() || !(1.0..=1_000_000.0).contains(&s.health)
        || !s.attack.is_finite() || !(0.0..=1_000_000.0).contains(&s.attack)
        || !s.attack_speed.is_finite() || !(0.05..=20.0).contains(&s.attack_speed)
        || !s.range.is_finite() || !(0.0..=10_000.0).contains(&s.range)
        || s.cost > 10_000 {
        return Err("character stats are outside supported safe ranges".into());
    }
    if !["melee", "projectile"].contains(&character.attack.kind.as_str()) {
        return Err(format!("unsupported attack kind: {}", character.attack.kind));
    }
    if !character.attack.cooldown.is_finite() || !(0.05..=120.0).contains(&character.attack.cooldown)
        || !character.attack.projectile_speed.is_finite()
        || !(0.0..=100_000.0).contains(&character.attack.projectile_speed) {
        return Err("attack cooldown or projectile_speed is outside supported safe ranges".into());
    }
    if character.attack.kind == "projectile" && character.attack.projectile_speed <= 0.0 {
        return Err("projectile attacks require projectile_speed greater than zero".into());
    }
    if character.abilities.len() > 8 || character.abilities.iter().any(|id| !valid_id(id)) {
        return Err("abilities must contain at most 8 valid ability IDs".into());
    }

    let root = directory.canonicalize()
        .map_err(|e| format!("cannot resolve mod directory: {e}"))?;
    validate_asset(directory, &root, &character.assets.battle_sprite)?;
    validate_asset(directory, &root, &character.assets.portrait)?;
    for optional in [&character.assets.projectile, &character.assets.skill_icon].into_iter().flatten() {
        validate_asset(directory, &root, optional)?;
    }
    Ok(Some(character))
}

fn inspect_mod(directory: &Path) -> Result<DiscoveredMod, String> {
    let manifest_path = directory.join(MANIFEST_NAME);
    let metadata = fs::metadata(&manifest_path)
        .map_err(|e| format!("cannot read mod.json: {e}"))?;
    if !metadata.is_file() { return Err("mod.json is not a regular file".into()); }
    if metadata.len() > MAX_MANIFEST_BYTES { return Err("mod.json exceeds 64 KiB".into()); }

    let bytes = fs::read(&manifest_path).map_err(|e| format!("cannot read mod.json: {e}"))?;
    let manifest: ModManifest = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid mod.json: {e}"))?;

    if !valid_id(&manifest.id) { return Err("id must be 1-64 ASCII letters, digits, '.', '_' or '-'".into()); }
    if manifest.name.trim().is_empty() || manifest.name.len() > 100 { return Err("name must contain 1-100 characters".into()); }
    if manifest.version.trim().is_empty() || manifest.version.len() > 40 { return Err("version must contain 1-40 characters".into()); }
    if manifest.description.len() > 2_000 || manifest.author.len() > 100 { return Err("description or author is too long".into()); }

    let entry_valid = if let Some(entry) = manifest.entry.as_deref() {
        if !safe_relative_path(entry) { return Err("entry must be a safe relative path without '..' or absolute components".into()); }
        let canonical_root = directory.canonicalize()
            .map_err(|e| format!("cannot resolve mod directory: {e}"))?;
        let canonical_entry = directory.join(entry).canonicalize()
            .map_err(|_| format!("entry file does not exist: {entry}"))?;
        if !canonical_entry.starts_with(&canonical_root) || !canonical_entry.is_file() {
            return Err("entry resolves outside the mod directory or is not a file".into());
        }
        true
    } else { false };

    let character = inspect_character(directory)?;
    Ok(DiscoveredMod {
        manifest,
        directory: directory.to_string_lossy().into_owned(),
        entry_valid,
        character,
    })
}

/// Scan immediate child directories of Download/slotbound. Folder names do
/// not determine mod or character identity; validated manifest IDs do.
pub fn scan_mods(root: &Path) -> ModScanReport {
    let mut report = ModScanReport {
        root: root.to_string_lossy().into_owned(),
        root_exists: root.is_dir(),
        discovered: Vec::new(),
        rejected: Vec::new(),
    };
    if !report.root_exists { return report; }
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) => {
            report.rejected.push(RejectedMod { directory: root.to_string_lossy().into_owned(), reason: format!("cannot list mod folder: {e}") });
            return report;
        }
    };
    let mut directories = entries.filter_map(Result::ok).filter_map(|entry| {
        let kind = entry.file_type().ok()?;
        if kind.is_dir() { Some(entry.path()) } else { None }
    }).collect::<Vec<PathBuf>>();
    directories.sort();

    let mut ids = HashSet::new();
    let mut character_ids = HashSet::new();
    for directory in directories {
        match inspect_mod(&directory) {
            Ok(found) if !ids.insert(found.manifest.id.clone()) => report.rejected.push(RejectedMod {
                directory: directory.to_string_lossy().into_owned(),
                reason: format!("duplicate mod id: {}", found.manifest.id),
            }),
            Ok(found) if found.character.as_ref().is_some_and(|c| character_ids.contains(&c.id)) => report.rejected.push(RejectedMod {
                directory: directory.to_string_lossy().into_owned(),
                reason: format!("duplicate character id: {}", found.character.as_ref().unwrap().id),
            }),
            Ok(found) => {
                if let Some(character) = &found.character { character_ids.insert(character.id.clone()); }
                report.discovered.push(found);
            }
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
        assert!(report.discovered[0].character.is_none());
        assert!(report.rejected.is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn validates_data_only_custom_character_and_assets() {
        let root = temp_root("character");
        let dir = root.join("new-hero");
        fs::create_dir_all(dir.join("assets")).unwrap();
        fs::write(dir.join("assets/battle.png"), b"battle").unwrap();
        fs::write(dir.join("assets/portrait.png"), b"portrait").unwrap();
        fs::write(dir.join("mod.json"), r#"{"id":"example.hero","name":"Hero Pack","version":"1.0"}"#).unwrap();
        fs::write(dir.join("character.json"), r#"{
          "schema_version":1,"id":"example.hero.knight","name":"Aster",
          "class":"warrior","rarity":"rare",
          "stats":{"health":120.0,"attack":18.0,"attack_speed":1.2,"range":48.0,"cost":3},
          "attack":{"kind":"melee","cooldown":0.8},
          "assets":{"battle_sprite":"assets/battle.png","portrait":"assets/portrait.png"}
        }"#).unwrap();
        let report = scan_mods(&root);
        assert_eq!(report.discovered.len(), 1, "{:?}", report.rejected);
        assert_eq!(report.discovered[0].character.as_ref().unwrap().id, "example.hero.knight");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_character_asset_path_traversal() {
        let root = temp_root("character-traversal");
        let dir = root.join("bad");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mod.json"), r#"{"id":"bad.mod","name":"Bad","version":"1"}"#).unwrap();
        fs::write(dir.join("character.json"), r#"{
          "schema_version":1,"id":"bad.hero","name":"Bad Hero","class":"warrior","rarity":"rare",
          "stats":{"health":10,"attack":2,"attack_speed":1,"range":1,"cost":1},
          "attack":{"kind":"melee","cooldown":1},
          "assets":{"battle_sprite":"../escape.png","portrait":"portrait.png"}
        }"#).unwrap();
        let report = scan_mods(&root);
        assert!(report.discovered.is_empty());
        assert!(report.rejected[0].reason.contains("safe and relative"));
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
