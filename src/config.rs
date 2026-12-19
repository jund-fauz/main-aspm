//! Project list and settings, stored in the same JSON files the Python version used.

use crate::clean::normalize_entry;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
        Ok(bytes) => dedup_projects(serde_json::from_slice(&bytes).unwrap_or_default()),
        Err(_) => Vec::new(),
    }
}

/// Drops later entries with the same id and path, keeping the first one.
///
/// The UI keys each project row by `id:path`; two equal keys crash WinUI at startup
/// (0xC000027B in Microsoft.UI.Xaml.dll). Config files written by older versions can hold such duplicates.
fn dedup_projects(projects: Vec<Project>) -> Vec<Project> {
    let mut out: Vec<Project> = Vec::with_capacity(projects.len());
    for project in projects {
        if !out.iter().any(|p| p.id == project.id && p.path == project.path) {
            out.push(project);
        }
    }
    out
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
    /// Parent folder for new projects; empty means [`crate::util::default_dir`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_dir: String,
}

impl Settings {
    /// Folder that Add Project puts new projects in.
    pub fn project_dir(&self) -> PathBuf {
        effective_project_dir(&self.project_dir)
    }
}

fn effective_project_dir(raw: &str) -> PathBuf {
    match raw.trim() {
        "" => crate::util::default_dir(),
        dir => PathBuf::from(dir),
    }
}

/// Cleans a project folder typed in Settings: empty or the automatic default become "" (follow the default).
pub fn sanitize_project_dir(raw: &str) -> Result<String, String> {
    let dir = raw.trim().trim_end_matches(['\\', '/']);
    // "D:" alone means the current folder on D:, so keep the root's backslash.
    let dir = if dir.len() == 2 && dir.ends_with(':') { format!("{dir}\\") } else { dir.to_string() };
    if dir.is_empty() || Path::new(&dir) == crate::util::default_dir() {
        return Ok(String::new());
    }
    if !Path::new(&dir).is_absolute() {
        return Err(format!("Project folder must be a full path, e.g. D:\\Projects (got \"{dir}\")."));
    }
    Ok(dir)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preserved: default_preserved(),
            auto_archive_enabled: true,
            auto_archive_days: DEFAULT_AUTO_ARCHIVE_DAYS,
            auto_delete_archived_enabled: true,
            auto_delete_archived_days: DEFAULT_ARCHIVE_DELETE_DAYS,
            project_dir: String::new(),
        }
    }
}

/// Splits embedded CR/LF newlines, trims entries, drops empties, and deduplicates by normalized path.
pub fn sanitize_preserved<I, S>(raw: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut entries = Vec::new();
    let mut seen = Vec::new();
    for item in raw {
        for part in item.as_ref().split(['\r', '\n']) {
            let entry = part.trim();
            if entry.is_empty() {
                continue;
            }
            let key = normalize_entry(entry);
            if !seen.contains(&key) {
                seen.push(key);
                entries.push(entry.to_string());
            }
        }
    }
    entries
}

/// App settings (paths preserved on Pull and auto-archive policy); defaults when missing or unreadable.
pub fn load_settings() -> Settings {
    let mut settings = std::fs::read(settings_file())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
        .unwrap_or_default();
    settings.preserved = sanitize_preserved(&settings.preserved);
    settings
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
    fn duplicate_projects_are_dropped_on_load() {
        let raw = r#"[
            {"id":"a","path":"D:\\p\\one","pinned":true},
            {"id":"b","path":"D:\\p\\two"},
            {"id":"a","path":"D:\\p\\one"},
            {"id":"a","path":"D:\\p\\other"}
        ]"#;
        let projects = dedup_projects(serde_json::from_str(raw).unwrap());
        let keys: Vec<_> = projects.iter().map(|p| format!("{}:{}", p.id, p.path)).collect();
        assert_eq!(keys, vec![r"a:D:\p\one", r"b:D:\p\two", r"a:D:\p\other"]);
        assert!(projects[0].pinned, "the first entry wins");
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
        assert_eq!(settings.project_dir, "");
        assert_eq!(settings.project_dir(), crate::util::default_dir());
    }

    #[test]
    fn custom_project_dir_is_used_as_is() {
        assert_eq!(effective_project_dir(r" E:\Scripts "), PathBuf::from(r"E:\Scripts"));
        assert_eq!(effective_project_dir("  "), crate::util::default_dir());
    }

    #[test]
    fn sanitize_project_dir_rules() {
        assert_eq!(sanitize_project_dir("  ").unwrap(), "");
        let default = crate::util::default_dir().to_string_lossy().into_owned();
        assert_eq!(sanitize_project_dir(&format!("{default}\\")).unwrap(), "");
        assert_eq!(sanitize_project_dir(r"E:\Scripts\").unwrap(), r"E:\Scripts");
        assert_eq!(sanitize_project_dir("E:").unwrap(), r"E:\");
        assert!(sanitize_project_dir(r"Scripts\here").is_err());
    }

    #[test]
    fn settings_round_trip() {
        let settings = Settings {
            preserved: vec![".idea".into()],
            auto_archive_enabled: false,
            auto_archive_days: 30,
            auto_delete_archived_enabled: true,
            auto_delete_archived_days: 60,
            project_dir: r"E:\Scripts".into(),
        };
        let json = serde_json::to_string(&settings).unwrap();
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, settings);
    }

    #[test]
    fn sanitize_preserved_splits_cr_lf_and_deduplicates() {
        let cleaned = sanitize_preserved([".idea\r.ua", " .UA \n tsconfig.json ", "", "\r\n.gitignore"]);
        assert_eq!(cleaned, vec![".idea", ".ua", "tsconfig.json", ".gitignore"]);
    }

    #[test]
    fn sanitize_preserved_treats_equivalent_paths_as_duplicates() {
        let cleaned = sanitize_preserved(["docs/notes.txt", r".\Docs\notes.txt", "docs/notes.txt/"]);
        assert_eq!(cleaned, vec!["docs/notes.txt"]);
    }
}
