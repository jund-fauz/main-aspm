//! Small helpers shared by the UI and the background jobs.

use crate::compat::Ide;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};

/// Default folder for new projects: `D:\PROGRAM\@App-Script`, or `Documents\Apps Script`
/// in the user's profile when there is no drive D:.
pub fn default_dir() -> PathBuf {
    default_dir_in(
        Path::new(r"D:\").is_dir(),
        std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default(),
    )
}

fn default_dir_in(has_drive_d: bool, home: PathBuf) -> PathBuf {
    if has_drive_d {
        PathBuf::from(r"D:\PROGRAM\@App-Script")
    } else {
        home.join("Documents").join("Apps Script")
    }
}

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

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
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

/// The IDEs with an ASPM plugin, in menu order.
pub const IDES: [Ide; 2] = [Ide::OpenIdea, Ide::WebStorm];

pub fn installed_ides() -> Vec<Ide> {
    IDES.into_iter().filter(|ide| find_ide(*ide).is_some()).collect()
}

pub fn find_ide(ide: Ide) -> Option<PathBuf> {
    match ide {
        Ide::OpenIdea => find_openidea(),
        Ide::WebStorm => find_webstorm(),
    }
}

/// The folder its installer recorded (per user, then all users), the default folders, then PATH.
fn find_openidea() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .filter_map(|root| {
            registry_string(root, r"Software\Microsoft\Windows\CurrentVersion\Uninstall\OpenIDEA", "InstallLocation")
        })
        .map(|dir| PathBuf::from(dir.trim_matches('"')))
        .collect();
    for var in ["LOCALAPPDATA", "ProgramFiles"] {
        dirs.extend(std::env::var_os(var).map(|dir| PathBuf::from(dir).join("OpenIDEA")));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    exe_in(dirs, "openidea.exe")
}

fn exe_in(dirs: Vec<PathBuf>, name: &str) -> Option<PathBuf> {
    dirs.into_iter().map(|dir| dir.join(name)).find(|exe| exe.is_absolute() && exe.is_file())
}

fn registry_string(root: HKEY, key: &str, name: &str) -> Option<String> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(key), wide(name));
    let mut buffer = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: the strings are NUL-terminated, and `bytes` is the size of `buffer`.
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    let text = buffer.split(|c| *c == 0).next()?;
    (status == 0 && !text.is_empty()).then(|| String::from_utf16_lossy(text))
}

/// Standard installs first (newest binary wins), then PATH, then the Toolbox script.
fn find_webstorm() -> Option<PathBuf> {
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

pub fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

pub const SECS_PER_DAY: i64 = 86_400;

/// Returns true when `last_activity_unix` is strictly older than `max_days` days.
pub fn is_stale(last_activity_unix: i64, now_unix: i64, max_days: u32) -> bool {
    if max_days == 0 {
        return false;
    }
    now_unix.saturating_sub(last_activity_unix) > i64::from(max_days) * SECS_PER_DAY
}

fn system_time_to_unix(t: SystemTime) -> Option<i64> {
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok(),
        Err(e) => i64::try_from(e.duration().as_secs()).ok().map(|s| -s),
    }
}

/// Latest modified timestamp (Unix seconds) of any regular file in `folder`,
/// skipping hidden directories (`.idea`, `.git`, etc.) and `node_modules`.
/// Falls back to `folder`'s own mtime when the directory exists but contains no regular files.
pub fn latest_project_mtime(folder: &Path) -> Option<i64> {
    if !folder.is_dir() {
        return None;
    }
    let mut latest: Option<i64> = None;
    scan_latest_mtime(folder, &mut latest);
    if latest.is_some() {
        return latest;
    }
    std::fs::metadata(folder).ok().and_then(|m| m.modified().ok()).and_then(system_time_to_unix)
}

fn scan_latest_mtime(dir: &Path, latest: &mut Option<i64>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with('.') && name != "node_modules" {
                scan_latest_mtime(&entry.path(), latest);
            }
        } else if kind.is_file() {
            if let Some(ts) = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(system_time_to_unix) {
                *latest = Some(latest.map_or(ts, |cur| cur.max(ts)));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InactivityStatus {
    /// Still active (no change needed).
    Active,
    /// Active due to newer local files; caller may cache this timestamp in `last_touched`.
    Refreshed(i64),
    /// Neither `last_touched` nor local folder exists yet; seed `last_touched` to `now`.
    SeedNow,
    /// Untouched for strictly longer than `max_days`; archive and record `last_activity`.
    ShouldArchive(i64),
}

/// Evaluates whether a project should be auto-archived using ASPM `last_touched` + local folder mtime.
/// Short-circuits without disk I/O when `last_touched` is already within `max_days`.
pub fn evaluate_inactivity(last_touched: Option<i64>, folder: &Path, now: i64, max_days: u32) -> InactivityStatus {
    if max_days == 0 {
        return InactivityStatus::Active;
    }
    if let Some(ts) = last_touched {
        if !is_stale(ts, now, max_days) {
            return InactivityStatus::Active;
        }
        let effective = latest_project_mtime(folder).map_or(ts, |m| m.max(ts));
        if is_stale(effective, now, max_days) {
            InactivityStatus::ShouldArchive(effective)
        } else {
            InactivityStatus::Refreshed(effective)
        }
    } else if let Some(mtime) = latest_project_mtime(folder) {
        if is_stale(mtime, now, max_days) {
            InactivityStatus::ShouldArchive(mtime)
        } else {
            InactivityStatus::Refreshed(mtime)
        }
    } else {
        InactivityStatus::SeedNow
    }
}

pub fn format_inactive_age(last_touched: Option<i64>, now: i64) -> Option<String> {
    let ts = last_touched?;
    let days = now.saturating_sub(ts) / SECS_PER_DAY;
    Some(if days <= 0 { "<1d ago".into() } else { format!("{days}d ago") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_is_taken_from_the_first_folder_that_has_it() {
        let root = std::env::temp_dir().join(format!("aspm-ide-{}", std::process::id()));
        let (empty, installed) = (root.join("empty"), root.join("installed"));
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("ide.exe"), "").unwrap();
        let found = exe_in(vec![PathBuf::new(), empty.clone(), installed.clone()], "ide.exe");
        let missing = exe_in(vec![empty], "ide.exe");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, Some(installed.join("ide.exe")));
        assert_eq!(missing, None);
    }

    #[test]
    fn registry_strings() {
        let key = r"Software\Microsoft\Windows NT\CurrentVersion";
        assert!(registry_string(HKEY_LOCAL_MACHINE, key, "ProductName").is_some_and(|s| s.starts_with("Windows")));
        assert_eq!(registry_string(HKEY_LOCAL_MACHINE, key, "aspm-no-such-value"), None);
    }

    #[test]
    fn default_dir_prefers_drive_d() {
        assert_eq!(
            default_dir_in(true, PathBuf::from(r"C:\Users\me")),
            PathBuf::from(r"D:\PROGRAM\@App-Script")
        );
    }

    #[test]
    fn default_dir_falls_back_to_documents_without_drive_d() {
        assert_eq!(
            default_dir_in(false, PathBuf::from(r"C:\Users\me")),
            PathBuf::from(r"C:\Users\me\Documents\Apps Script")
        );
    }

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

    #[test]
    fn stale_boundary() {
        let now = 10_000_000;
        let fourteen_days = 14 * SECS_PER_DAY;
        assert!(!is_stale(now - fourteen_days, now, 14)); // exactly 14 days -> not > 14
        assert!(is_stale(now - fourteen_days - 1, now, 14)); // 14 days + 1 sec -> stale
        assert!(!is_stale(now - 30 * SECS_PER_DAY, now, 0)); // 0 disables
    }

    #[test]
    fn inactivity_evaluation_and_dotdir_filtering() {
        let root = std::env::temp_dir().join(format!("aspm-inactivity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".idea")).unwrap();
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        std::fs::write(root.join("Code.gs"), b"function a() {}").unwrap();
        std::fs::write(root.join(".idea/workspace.xml"), b"<xml/>").unwrap();
        std::fs::write(root.join("node_modules/pkg.js"), b"x").unwrap();

        let now = now_unix();
        let mtime = latest_project_mtime(&root).expect("folder has Code.gs");
        assert!((now - mtime).abs() < 60);

        // Fresh last_touched -> Active without needing disk mtime
        let missing = root.join("does-not-exist");
        assert_eq!(evaluate_inactivity(Some(now - 5 * SECS_PER_DAY), &missing, now, 14), InactivityStatus::Active);

        // Stale last_touched + missing folder -> ShouldArchive
        let old = now - 20 * SECS_PER_DAY;
        assert_eq!(evaluate_inactivity(Some(old), &missing, now, 14), InactivityStatus::ShouldArchive(old));

        // Stale last_touched + fresh local file -> Refreshed(mtime)
        assert_eq!(evaluate_inactivity(Some(old), &root, now, 14), InactivityStatus::Refreshed(mtime));

        // None + missing folder -> SeedNow
        assert_eq!(evaluate_inactivity(None, &missing, now, 14), InactivityStatus::SeedNow);

        // None + fresh local folder -> Refreshed(mtime)
        assert_eq!(evaluate_inactivity(None, &root, now, 14), InactivityStatus::Refreshed(mtime));

        // None + folder with old mtime -> ShouldArchive (simulated by advancing `now` 20 days ahead)
        assert_eq!(
            evaluate_inactivity(None, &root, mtime + 20 * SECS_PER_DAY, 14),
            InactivityStatus::ShouldArchive(mtime)
        );

        assert_eq!(format_inactive_age(Some(now - 15 * SECS_PER_DAY), now).as_deref(), Some("15d ago"));
        assert_eq!(format_inactive_age(Some(now - 100), now).as_deref(), Some("<1d ago"));
        assert_eq!(format_inactive_age(None, now), None);

        std::fs::remove_dir_all(&root).unwrap();
    }
}
