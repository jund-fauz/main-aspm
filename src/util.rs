//! Small helpers shared by the UI and the background jobs.

use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

pub const DEFAULT_DIR: &str = r"D:\PROGRAM\@App-Script";

/// "Spreadsheet's Cell Manipulation" -> "spreadsheets-cell-manipulation"
pub fn to_kebab_case(text: &str) -> String {
    let mut out = String::new();
    let mut separator = false;
    for c in text.chars() {
        if c.is_whitespace() || c == '-' {
            separator = true;
        } else if c.is_ascii_alphanumeric() {
            if separator && !out.is_empty() {
                out.push('-');
            }
            separator = false;
            out.push(c.to_ascii_lowercase());
        }
        // anything else (punctuation, '_', non-ASCII) is dropped
    }
    out
}

/// Last folder name, dashes/underscores as spaces, Title Cased: "ru-lm-cekbrix" -> "Ru Lm Cekbrix"
pub fn format_name_from_path(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let folder = Path::new(trimmed).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = String::new();
    let mut prev_letter = false;
    for c in folder.chars() {
        let c = if c == '-' || c == '_' { ' ' } else { c };
        if c.is_alphabetic() {
            if prev_letter {
                out.extend(c.to_lowercase());
            } else {
                out.extend(c.to_uppercase());
            }
            prev_letter = true;
        } else {
            out.push(c);
            prev_letter = false;
        }
    }
    out
}

/// Script IDs are ~57 chars of letters, digits, '-' and '_'; titles are shorter or have spaces.
pub fn looks_like_script_id(text: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{30,}$").unwrap());
    RE.is_match(text)
}

/// Editor URLs: script.google.com/u/0/home/projects/<ID>/edit or script.google.com/d/<ID>/edit
pub fn script_id_from_url(text: &str) -> Option<String> {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"script\.google\.com/(?:.*?/)?(?:projects|d)/([A-Za-z0-9_-]{30,})").unwrap());
    RE.captures(text).map(|c| c[1].to_string())
}

/// "Spreadsheet's Cell Manipulation" and "spreadsheets cell manipulation" compare equal.
pub fn squash(text: &str) -> String {
    text.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct Script {
    pub id: String,
    pub name: String,
}

/// Exact (squashed) title matches win; otherwise every title containing the query.
pub fn find_scripts_by_title(title: &str, scripts: &[Script]) -> Vec<Script> {
    let query = squash(title);
    let exact: Vec<Script> = scripts.iter().filter(|s| squash(&s.name) == query).cloned().collect();
    if !exact.is_empty() {
        return exact;
    }
    scripts.iter().filter(|s| squash(&s.name).contains(&query)).cloned().collect()
}

/// Top-level functions in a cloned project as (name, file without extension), in file order.
/// Names ending in '_' are private in Apps Script and can't be run from the editor.
pub fn list_local_functions(folder: &Path) -> Vec<(String, String)> {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^(?:async\s+)?function\s+([A-Za-z_$][\w$]*)\s*\(").unwrap());
    let mut files = Vec::new();
    collect_sources(folder, &mut files);
    let mut out: Vec<(String, String)> = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read(&path) else { continue };
        let text = String::from_utf8_lossy(&text);
        let rel = path.strip_prefix(folder).unwrap_or(&path).with_extension("");
        let rel = rel.to_string_lossy().replace('\\', "/");
        for cap in RE.captures_iter(&text) {
            let name = &cap[1];
            if !name.ends_with('_') && !out.iter().any(|(n, _)| n == name) {
                out.push((name.to_string(), rel.clone()));
            }
        }
    }
    out
}

fn collect_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if !name.starts_with('.') && name != "node_modules" {
                dirs.push(entry.path());
            }
        } else if (name.ends_with(".js") || name.ends_with(".gs") || name.ends_with(".ts")) && !name.ends_with(".d.ts") {
            files.push(entry.path());
        }
    }
    out.extend(files);
    for d in dirs {
        collect_sources(&d, out);
    }
}

/// Standard installs first (newest binary wins), then PATH, then the Toolbox script.
pub fn find_webstorm() -> Option<PathBuf> {
    let mut roots = Vec::new();
    roots.push(PathBuf::from(std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into())).join("JetBrains"));
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Programs"));
    }
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        let newest = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("WebStorm"))
            .map(|e| e.path().join("bin").join("webstorm64.exe"))
            .filter(|p| p.is_file())
            .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH));
        if newest.is_some() {
            return newest;
        }
    }

    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for name in ["webstorm64.exe", "webstorm.exe", "webstorm.cmd", "webstorm.bat"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    let toolbox = PathBuf::from(std::env::var("LOCALAPPDATA").ok()?).join(r"JetBrains\Toolbox\scripts\webstorm.cmd");
    toolbox.is_file().then_some(toolbox)
}

pub fn timestamp() -> String {
    chrono::Local::now().format("[%Y-%m-%d %H:%M:%S]").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kebab() {
        assert_eq!(to_kebab_case("BUYBACK - PENAMPUNG -> BULANAN"), "buyback-penampung-bulanan");
        assert_eq!(to_kebab_case("Spreadsheet's Cell Manipulation"), "spreadsheets-cell-manipulation");
        assert_eq!(to_kebab_case("SHEET GENERATOR"), "sheet-generator");
        assert_eq!(to_kebab_case("Auto_Lock"), "autolock");
        assert_eq!(to_kebab_case("  --x  "), "x");
    }

    #[test]
    fn names() {
        assert_eq!(format_name_from_path(r"D:\PROGRAM\@App-Script\ru-lm-cekbrix"), "Ru Lm Cekbrix");
        assert_eq!(format_name_from_path(r"D:\x\spreadsheets-cell-manipulation\"), "Spreadsheets Cell Manipulation");
        assert_eq!(format_name_from_path(r"D:\x\eceran-v12"), "Eceran V12");
        assert_eq!(format_name_from_path(r"D:\x\abc1def"), "Abc1Def");
    }

    #[test]
    fn ids_and_urls() {
        let id = "1aDGVzaDWg3eoh6pKUR1LKwPTsldeppQjCLM6mZjjTkImDaCkwrSu3oIy";
        assert!(looks_like_script_id(id));
        assert!(!looks_like_script_id("auto-lock"));
        assert!(!looks_like_script_id("Sheet Generator"));
        for url in [
            format!("https://script.google.com/u/0/home/projects/{id}/edit"),
            format!("script.google.com/home/projects/{id}/edit?x=1"),
            format!("https://script.google.com/d/{id}/edit"),
            format!("https://script.google.com/macros/d/{id}/edit"),
        ] {
            assert_eq!(script_id_from_url(&url).as_deref(), Some(id), "{url}");
        }
        assert_eq!(script_id_from_url("TRANSAKSI GADAI"), None);
        assert_eq!(script_id_from_url(id), None);
    }

    #[test]
    fn title_search() {
        let s = |name: &str| Script { id: name.into(), name: name.into() };
        let scripts = vec![s("Spreadsheet's Cell Manipulation"), s("SHEET GENERATOR"), s("Sheet")];
        assert_eq!(find_scripts_by_title("spreadsheets cell manipulation", &scripts).len(), 1);
        assert_eq!(find_scripts_by_title("sheet", &scripts)[0].name, "Sheet"); // exact wins
        assert_eq!(find_scripts_by_title("sheet gen", &scripts)[0].name, "SHEET GENERATOR");
        assert_eq!(find_scripts_by_title("eet", &scripts).len(), 3);
        assert!(find_scripts_by_title("zzz", &scripts).is_empty());
    }
}
