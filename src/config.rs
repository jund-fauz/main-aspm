//! Project list and settings, stored in the same JSON files the Python version used.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_PRESERVED: [&str; 5] = [".idea", ".gitignore", "global.d.ts", "index.d.ts", "tsconfig.json"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: String,
    pub path: String,
    #[serde(default = "latest")]
    pub version: String,
}

fn latest() -> String {
    "latest".into()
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

#[derive(Serialize, Deserialize)]
struct Settings {
    preserved: Vec<String>,
}

/// Files/folders kept on "Clone Ulang"; defaults when the file is missing or unreadable.
pub fn load_preserved() -> Vec<String> {
    std::fs::read(settings_file())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
        .map(|s| s.preserved)
        .unwrap_or_else(|| DEFAULT_PRESERVED.iter().map(|s| s.to_string()).collect())
}

pub fn save_preserved(preserved: &[String]) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(&Settings { preserved: preserved.to_vec() }).expect("settings serialize");
    std::fs::write(settings_file(), json)
}
