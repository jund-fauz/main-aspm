//! Runs the `clasp` CLI (an npm .cmd shim, so it goes through cmd.exe) without a console window.

use crate::util::Script;
use regex::Regex;
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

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
    let out = cmd.output()?;
    Ok(Output {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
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

pub fn versions(script_id: &str) -> Versions {
    let mut descriptions = HashMap::from([("latest".to_string(), "Latest version from Google Apps Script".to_string())]);
    let mut numbers: Vec<u64> = Vec::new();
    if let Ok(out) = run(&format!("clasp versions \"{script_id}\""), None) {
        let re = Regex::new(r"(?m)^(\d+)\s+-\s+(.*?)\r?$").unwrap();
        for cap in re.captures_iter(&out.stdout) {
            if let Ok(n) = cap[1].parse() {
                numbers.push(n);
                descriptions.insert(cap[1].to_string(), cap[2].to_string());
            }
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
    use super::PushPrompt;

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
