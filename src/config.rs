//! Project list and settings, stored in the same JSON files the Python version used.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_PRESERVED: [&str; 5] = [".idea", ".gitignore", "global.d.ts", "index.d.ts", "tsconfig.json"];
pub const DEFAULT_AUTO_ARCHIVE_DAYS: u32 = 14;
pub const DEFAULT_ARCHIVE_DELETE_DAYS: u32 = 30;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: String,
    pub path: String,
    #[serde(default = "latest")]
    pub version: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    /// Unix timestamp (seconds) when the project was moved into the archive list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// Unix timestamp (seconds) of the last interaction in ASPM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_touched: Option<i64>,
}

fn latest() -> String {
    "latest".into()
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn default_true() -> bool {
    true
}

fn default_preserved() -> Vec<String> {
    DEFAULT_PRESERVED.iter().map(|s| s.to_string()).collect()
}

fn default_auto_archive_days() -> u32 {
    DEFAULT_AUTO_ARCHIVE_DAYS
}

fn default_archive_delete_days() -> u32 {
    DEFAULT_ARCHIVE_DELETE_DAYS
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_file() -> PathBuf {
    home().join(".clasp_automator_config.json")
}

pub fn settings_file() -> PathBuf {
    home().join(".clasp_automator_settings.json")
}

pub fn load_projects() -> Vec<Project> {
    match std::fs::read(config_file()) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

pub fn save_projects(projects: &[Project]) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(projects).expect("projects serialize");
    std::fs::write(config_file(), json)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    #[serde(default = "default_preserved")]
    pub preserved: Vec<String>,
    #[serde(default = "default_true")]
    pub auto_archive_enabled: bool,
    #[serde(default = "default_auto_archive_days")]
    pub auto_archive_days: u32,
    #[serde(default = "default_true")]
    pub auto_delete_archived_enabled: bool,
    #[serde(default = "default_archive_delete_days")]
    pub auto_delete_archived_days: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preserved: default_preserved(),
            auto_archive_enabled: true,
            auto_archive_days: DEFAULT_AUTO_ARCHIVE_DAYS,
            auto_delete_archived_enabled: true,
            auto_delete_archived_days: DEFAULT_ARCHIVE_DELETE_DAYS,
        }
    }
}

/// App settings (preserved Clone Ulang paths and auto-archive policy); defaults when missing or unreadable.
pub fn load_settings() -> Settings {
    std::fs::read(settings_file())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &Settings) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(settings).expect("settings serialize");
    std::fs::write(settings_file(), json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_project_json_deserializes() {
        let raw = r#"[{"id":"abc","path":"D:\\p\\demo"}]"#;
        let projects: Vec<Project> = serde_json::from_str(raw).unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].version, "latest");
        assert!(!projects[0].archived);
        assert_eq!(projects[0].archived_at, None);
        assert!(!projects[0].pinned);
        assert_eq!(projects[0].last_touched, None);
    }

    #[test]
    fn pinned_project_round_trip() {
        let project = Project {
            id: "abc".into(),
            path: r"D:\p\demo".into(),
            version: "latest".into(),
            archived: false,
            archived_at: None,
            pinned: true,
            last_touched: Some(1_700_000_000),
        };
        let json = serde_json::to_string(&project).unwrap();
        assert!(json.contains(r#""pinned":true"#));
        assert!(!json.contains("archived"));
        let parsed: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, project);
    }

    #[test]
    fn legacy_settings_json_keeps_preserved_and_defaults_archive() {
        let raw = r#"{"preserved":[".idea","custom.json"]}"#;
        let settings: Settings = serde_json::from_str(raw).unwrap();
        assert_eq!(settings.preserved, vec![".idea", "custom.json"]);
        assert!(settings.auto_archive_enabled);
        assert_eq!(settings.auto_archive_days, DEFAULT_AUTO_ARCHIVE_DAYS);
        assert!(settings.auto_delete_archived_enabled);
        assert_eq!(settings.auto_delete_archived_days, DEFAULT_ARCHIVE_DELETE_DAYS);
    }

    #[test]
    fn settings_round_trip() {
        let settings = Settings {
            preserved: vec![".idea".into()],
            auto_archive_enabled: false,
            auto_archive_days: 30,
            auto_delete_archived_enabled: true,
            auto_delete_archived_days: 60,
        };
        let json = serde_json::to_string(&settings).unwrap();
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, settings);
    }
}
