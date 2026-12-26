//! Runs the `clasp` CLI (an npm .cmd shim, so it goes through cmd.exe) without a console window.

use crate::util::Script;
use regex::Regex;
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// `command` is passed to `cmd /C` as-is. stdin is closed so a clasp prompt fails
/// instead of waiting forever for input.
pub fn run(command: &str, cwd: Option<&Path>) -> std::io::Result<Output> {
    let mut cmd = Command::new("cmd");
    cmd.raw_arg(format!("/C {command}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    if let Some(path) = FRESH_PATH.lock().unwrap().as_deref() {
        cmd.env("PATH", path);
    }
    let out = cmd.output()?;
    Ok(Output {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// PATH as the registry holds it now. Set once Node.js or clasp may have been installed after
/// ASPM started, so commands find them without restarting the app.
static FRESH_PATH: Mutex<Option<String>> = Mutex::new(None);

/// A JavaScript runtime clasp can be installed with. Node.js is what clasp supports
/// officially; Bun runs it too (its shim falls back to Bun when Node.js is absent).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runtime {
    Node,
    Bun,
}

impl Runtime {
    pub fn name(self) -> &'static str {
        match self {
            Self::Node => "Node.js",
            Self::Bun => "Bun",
        }
    }

    /// Installs the runtime for the current user with winget (Node.js asks for admin rights).
    pub fn install_command(self) -> &'static str {
        match self {
            Self::Node => {
                "winget install -e --id OpenJS.NodeJS.LTS --accept-source-agreements --accept-package-agreements --disable-interactivity"
            }
            Self::Bun => {
                "winget install -e --id Oven-sh.Bun --accept-source-agreements --accept-package-agreements --disable-interactivity"
            }
        }
    }

    pub fn download_url(self) -> &'static str {
        match self {
            Self::Node => "https://nodejs.org/en/download",
            Self::Bun => "https://bun.com/docs/installation",
        }
    }
}
const NPM_INSTALL: &str = "npm install -g @google/clasp";
const BUN_INSTALL: &str = "bun add -g @google/clasp";

/// What is missing before ASPM can use clasp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    Ready,
    /// Neither npm nor bun on PATH, so clasp can't be installed yet
    NeedRuntime,
    /// clasp is missing; the command that installs it
    NeedClasp(&'static str),
}

/// Looks for clasp, then npm or bun. When either is missing it re-reads PATH from the registry and
/// looks once more, in case it was installed while ASPM was open.
pub fn check_setup() -> Setup {
    let setup = detect_setup();
    if setup == Setup::Ready {
        return setup;
    }
    match registry_path() {
        Some(path) => {
            *FRESH_PATH.lock().unwrap() = Some(path);
            detect_setup()
        }
        None => setup,
    }
}

fn detect_setup() -> Setup {
    let found = |name: &str| run(&format!("where {name}"), None).is_ok_and(|o| o.success);
    if found("clasp") {
        Setup::Ready
    } else if found("npm") {
        Setup::NeedClasp(NPM_INSTALL)
    } else if found("bun") {
        Setup::NeedClasp(BUN_INSTALL)
    } else {
        Setup::NeedRuntime
    }
}

/// Machine PATH + user PATH, with %VARIABLES% expanded.
fn registry_path() -> Option<String> {
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && path.len() > 1).then_some(path)
}

/// clasp keeps its login in ~/.clasprc.json.
pub fn is_logged_in() -> bool {
    std::env::var_os("USERPROFILE")
        .is_some_and(|home| Path::new(&home).join(".clasprc.json").is_file())
}

/// clasp draws trees with box characters; keep the log plain ASCII like before.
pub fn clean_text(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii() && *c != '\r').collect::<String>().trim().to_string()
}

/// A question clasp would ask in a terminal (or a fix it needs from the user) during `clasp push`.
///
/// clasp only prompts when stdout is a TTY. ASPM pipes stdout, so clasp silently takes the
/// default answer (e.g. "No" -> "Skipping push."). We recognise that outcome in the output,
/// ask the user in the UI, and re-run clasp with the matching answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushPrompt {
    /// "Manifest file has been updated. Do you want to push and overwrite? (y/N)" -> `clasp push --force`
    ManifestOverwrite,
    /// No/expired credentials -> `clasp login`, then push again
    Login,
    /// "User has not enabled the Apps Script API" -> open the user settings page, then push again
    EnableApi,
}

pub const APPS_SCRIPT_SETTINGS_URL: &str = "https://script.google.com/home/usersettings";

impl PushPrompt {
    /// Looks for a known prompt in the combined stdout+stderr of a `clasp push`.
    pub fn detect(output: &str) -> Option<Self> {
        let text = output.to_lowercase();
        if text.contains("manifest file has been updated") || text.contains("skipping push") {
            Some(Self::ManifestOverwrite)
        } else if text.contains("has not enabled the apps script api") || text.contains("script.google.com/home/usersettings") {
            Some(Self::EnableApi)
        } else if [
            "no credentials found",
            "invalid_grant",
            "invalid authentication credentials",
            "unauthenticated",
            "login required",
            "clasp login",
            "token has been expired or revoked",
        ]
        .iter()
        .any(|p| text.contains(p))
        {
            Some(Self::Login)
        } else {
            None
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::ManifestOverwrite => "Manifest Updated",
            Self::Login => "clasp Login Required",
            Self::EnableApi => "Apps Script API Disabled",
        }
    }

    pub fn question(self) -> &'static str {
        match self {
            Self::ManifestOverwrite => "Manifest file (appsscript.json) has been updated.\nDo you want to push and overwrite?",
            Self::Login => "clasp is not logged in, or its login has expired.\nLog in now? A browser window opens for Google sign-in, then the push is retried.",
            Self::EnableApi => {
                "The Apps Script API is turned off for your account.\nOpen the settings page, switch \"Google Apps Script API\" on, then retry the push."
            }
        }
    }
}

/// The standalone Apps Script projects in your Drive (clasp uses the Drive API).
pub fn list_scripts() -> Result<Vec<Script>, String> {
    let out = run("clasp list --json --noShorten", None).map_err(|e| e.to_string())?;
    serde_json::from_str(&out.stdout).map_err(|_| {
        let msg = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
        if msg.is_empty() { "clasp list returned no data".to_string() } else { clean_text(msg) }
    })
}

pub struct Versions {
    /// "latest" first, then version numbers, newest first
    pub list: Vec<String>,
    pub descriptions: HashMap<String, String>,
}

/// The versions of a script; only "latest" when clasp can't list them.
pub fn versions(script_id: &str) -> Versions {
    try_versions(script_id).unwrap_or_else(|_| parse_versions(""))
}

/// Like [`versions`], but tells why clasp can't list them (no access, not logged in).
pub fn try_versions(script_id: &str) -> Result<Versions, String> {
    let out = run(&format!("clasp versions \"{script_id}\""), None).map_err(|e| e.to_string())?;
    if !out.success {
        let text = clean_text(&format!("{}\n{}", out.stdout, out.stderr));
        return Err(if text.is_empty() { "clasp versions failed".into() } else { format!("clasp versions failed: {text}") });
    }
    Ok(parse_versions(&out.stdout))
}

fn parse_versions(stdout: &str) -> Versions {
    let mut descriptions = HashMap::from([("latest".to_string(), "Latest version from Google Apps Script".to_string())]);
    let mut numbers: Vec<u64> = Vec::new();
    let re = Regex::new(r"(?m)^(\d+)\s+-\s+(.*?)\r?$").unwrap();
    for cap in re.captures_iter(stdout) {
        if let Ok(n) = cap[1].parse() {
            numbers.push(n);
            descriptions.insert(cap[1].to_string(), cap[2].to_string());
        }
    }
    numbers.sort_unstable_by(|a, b| b.cmp(a));
    numbers.dedup();
    let mut list = vec!["latest".to_string()];
    list.extend(numbers.iter().map(|n| n.to_string()));
    Versions { list, descriptions }
}

#[cfg(test)]
mod tests {
    use super::{PushPrompt, parse_versions};

    #[test]
    fn versions_are_listed_newest_first() {
        let v = parse_versions("Found 2 versions.\r\n3 - first\r\n10 - STOK - 300\r\n");
        assert_eq!(v.list, ["latest", "10", "3"]);
        assert_eq!(v.descriptions["10"], "STOK - 300");
        assert_eq!(parse_versions("No deployed versions of script.").list, ["latest"]);
    }

    #[test]
    fn detects_push_prompts() {
        assert_eq!(PushPrompt::detect("Skipping push."), Some(PushPrompt::ManifestOverwrite));
        assert_eq!(
            PushPrompt::detect("? Manifest file has been updated. Do you want to push and overwrite? (y/N)"),
            Some(PushPrompt::ManifestOverwrite)
        );
        assert_eq!(PushPrompt::detect("Error: No credentials found."), Some(PushPrompt::Login));
        assert_eq!(PushPrompt::detect("invalid_grant"), Some(PushPrompt::Login));
        assert_eq!(
            PushPrompt::detect("User has not enabled the Apps Script API. Enable it by visiting https://script.google.com/home/usersettings"),
            Some(PushPrompt::EnableApi)
        );
        assert_eq!(PushPrompt::detect("Pushed 3 files at 13:16:44."), None);
        assert_eq!(PushPrompt::detect("Script is already up to date."), None);
    }
}
