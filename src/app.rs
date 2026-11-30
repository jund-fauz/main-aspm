//! The main window and its dialogs.

use crate::bridge::{self, Bridge, BridgeEvent};
use crate::config::{self, DEFAULT_ARCHIVE_DELETE_DAYS, DEFAULT_AUTO_ARCHIVE_DAYS, DEFAULT_PRESERVED, Project, Settings};
use crate::util::{self, DEFAULT_DIR, Script};
use crate::{clasp, clean};
use eframe::egui::{
    self, Align, Color32, Id, Layout, Modal, RichText, ScrollArea, TextEdit, TextStyle, UserAttentionType, Vec2,
    ViewportCommand,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

const ARCHIVE_CHECK_INTERVAL: Duration = Duration::from_secs(3600);

const BLUE: Color32 = Color32::from_rgb(0x34, 0x98, 0xdb);
const GREEN: Color32 = Color32::from_rgb(0x2e, 0xcc, 0x71);
const RED: Color32 = Color32::from_rgb(0xe7, 0x4c, 0x3c);
const ORANGE: Color32 = Color32::from_rgb(0xf3, 0x9c, 0x12);
const PURPLE: Color32 = Color32::from_rgb(0x8e, 0x44, 0xad);
const WEBSTORM: Color32 = Color32::from_rgb(0x08, 0x7c, 0xfa);
const OK_GREEN: Color32 = Color32::from_rgb(0x27, 0xae, 0x60);
const TEAL: Color32 = Color32::from_rgb(0x16, 0xa0, 0x85);

enum AppEvent {
    Log(String),
    Message(String, String),
    CloneFinished(String), // project path
    Pushed { script_id: String },
    PushPrompt(PushJob, clasp::PushPrompt),
    Fetched { generation: u64, title: String, versions: clasp::Versions },
    Searched { generation: u64, result: Result<Vec<Script>, String> },
    PeerFetched { peer_id: u64, req_id: String, script_id: String, title: String, versions: clasp::Versions },
    PeerSearched { peer_id: u64, req_id: String, result: Result<Vec<Script>, String> },
    AutoArchiveChecked { generation: u64, now: i64, updates: Vec<(String, String, util::InactivityStatus)> },
}

/// Cloneable handle for background threads to talk to the UI.
#[derive(Clone)]
struct Notifier {
    tx: Sender<AppEvent>,
    ctx: egui::Context,
}

impl Notifier {
    fn send(&self, event: AppEvent) {
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }
    fn log(&self, message: impl AsRef<str>) {
        self.send(AppEvent::Log(format!("{} {}\n", util::timestamp(), message.as_ref())));
    }
    #[allow(dead_code)]
    fn message(&self, title: &str, body: impl Into<String>) {
        self.send(AppEvent::Message(title.into(), body.into()));
    }
}

struct ProjectDialog {
    index: Option<usize>,
    input: String,
    busy: Option<&'static str>,
    generation: u64,
    loaded: bool,
    title: String,
    versions: Vec<String>,
    descriptions: HashMap<String, String>,
    version: String,
    path: String,
    keep_saved_path: bool,
    matches: Vec<Script>, // title search results waiting for confirmation (1) or a pick (>1)
    picked: usize,
}

struct RunDialog {
    index: usize,
    functions: Vec<(String, String)>,
    name: String,
    reload: bool,
}

/// One `clasp push` request, kept so it can be re-run after the user answers a prompt.
#[derive(Clone)]
struct PushJob {
    name: String,
    path: PathBuf,
    script_id: String,
}

struct SettingsDialog {
    preserved_text: String,
    auto_archive_enabled: bool,
    auto_archive_days: String,
    auto_delete_archived_enabled: bool,
    auto_delete_archived_days: String,
}

#[derive(Clone, Copy)]
enum RowAction {
    Delete(usize),
    Edit(usize),
    Clone(usize),
    Push(usize),
    Run(usize),
    WebStorm(usize),
    Archive(usize),
    Restore(usize),
    TogglePin(usize),
}

pub struct AspmApp {
    projects: Vec<Project>,
    // Multi-select clone is disabled for now; Clone Ulang is per project row.
    // checked: Vec<bool>,
    settings: Settings,
    log: String,
    notifier: Notifier,
    events: Receiver<AppEvent>,
    bridge: Option<Bridge>,
    bridge_events: Receiver<BridgeEvent>,
    bridge_status: (String, Color32),
    chrome_clients: usize,
    pending_runs: HashMap<String, (String, u64)>, // request id -> (label, client id)
    cloning: HashSet<String>, // paths of projects being re-cloned
    generation: u64,
    archive_generation: u64,
    last_archive_check: Instant,
    project_dialog: Option<ProjectDialog>,
    settings_dialog: Option<SettingsDialog>,
    run_dialog: Option<RunDialog>,
    delete_confirm: Option<usize>,
    push_prompt: Option<(PushJob, clasp::PushPrompt)>,
    messages: VecDeque<(String, String)>,
}

impl AspmApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        ctx.set_theme(egui::ThemePreference::Light);
        ctx.global_style_mut(|style| {
            for (text_style, size) in [(TextStyle::Body, 14.0), (TextStyle::Button, 14.0), (TextStyle::Monospace, 12.5)] {
                if let Some(font) = style.text_styles.get_mut(&text_style) {
                    font.size = size;
                }
            }
            style.spacing.item_spacing = Vec2::new(6.0, 6.0);
        });

        let (tx, events) = mpsc::channel();
        let notifier = Notifier { tx, ctx: ctx.clone() };
        let (bridge_tx, bridge_events) = mpsc::channel();
        let wake_ctx = ctx.clone();

        let mut projects = config::load_projects();
        for p in &mut projects {
            if p.pinned && p.archived {
                p.archived = false;
                p.archived_at = None;
            }
        }
        let mut app = Self {
            // checked: vec![false; projects.len()],
            projects,
            settings: config::load_settings(),
            log: String::new(),
            notifier,
            events,
            bridge: None,
            bridge_events,
            bridge_status: ("Chrome: not connected".into(), Color32::GRAY),
            chrome_clients: 0,
            pending_runs: HashMap::new(),
            cloning: HashSet::new(),
            generation: 0,
            archive_generation: 0,
            last_archive_check: Instant::now(),
            project_dialog: None,
            settings_dialog: None,
            run_dialog: None,
            delete_confirm: None,
            push_prompt: None,
            messages: VecDeque::new(),
        };

        // Local server for the ASPM Bridge Chrome extension
        match Bridge::start(bridge::PORT, bridge_tx, move || wake_ctx.request_repaint()) {
            Ok(bridge) => app.bridge = Some(bridge),
            Err(e) => {
                app.bridge_status = (format!("Chrome bridge off (port {} busy)", bridge::PORT), RED);
                app.notifier.log(format!("Could not start Chrome bridge on port {}: {e}", bridge::PORT));
            }
        }
        app.purge_expired_archived();
        app.schedule_auto_archive_check();
        app
    }

    // ---- events -------------------------------------------------------------------------------

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                AppEvent::Log(line) => {
                    self.log.push_str(&line);
                    if let Some(bridge) = &self.bridge {
                        bridge.broadcast_to_peers(&json!({"type": "log", "line": line}));
                    }
                }
                AppEvent::Message(title, body) => self.messages.push_back((title, body)),
                AppEvent::CloneFinished(path) => {
                    self.cloning.remove(&path);
                    if let Some(bridge) = &self.bridge {
                        bridge.broadcast_to_peers(&json!({"type": "clone_finished", "path": path}));
                    }
                    self.broadcast_state();
                }
                AppEvent::Pushed { script_id } => self.refresh_editor_tabs(&script_id),
                AppEvent::PushPrompt(job, prompt) => {
                    self.push_prompt = Some((job, prompt));
                    if let (Some(bridge), Some(payload)) = (&self.bridge, self.push_prompt_payload()) {
                        bridge.broadcast_to_peers(&payload);
                    }
                }
                AppEvent::Fetched { generation, title, versions } => self.on_fetched(generation, title, versions),
                AppEvent::Searched { generation, result } => self.on_searched(generation, result),
                AppEvent::PeerFetched { peer_id, req_id, script_id, title, versions } => {
                    let suggested_path = suggested_project_path(&title, "latest");
                    self.send_peer(
                        peer_id,
                        &json!({
                            "type": "fetched",
                            "reqId": req_id,
                            "scriptId": script_id,
                            "title": title,
                            "versions": versions.list,
                            "descriptions": versions.descriptions,
                            "suggestedPath": suggested_path,
                        }),
                    );
                }
                AppEvent::PeerSearched { peer_id, req_id, result } => match result {
                    Ok(matches) => self.send_peer(peer_id, &json!({"type": "searched", "reqId": req_id, "matches": matches})),
                    Err(e) => self.send_peer(peer_id, &json!({"type": "searched", "reqId": req_id, "error": e})),
                },
                AppEvent::AutoArchiveChecked { generation, now, updates } => {
                    self.on_auto_archive_checked(generation, now, updates);
                }
            }
        }
        while let Ok(event) = self.bridge_events.try_recv() {
            match event {
                BridgeEvent::Clients(ids) => self.on_bridge_clients(&ids),
                BridgeEvent::Message(msg) => self.on_bridge_message(ctx, &msg),
                BridgeEvent::PeerConnected(peer_id) => self.on_peer_connected(peer_id),
                BridgeEvent::PeerCommand { peer_id, msg } => self.on_peer_command(peer_id, &msg),
            }
        }
    }

    fn save_projects(&mut self) {
        if let Err(e) = config::save_projects(&self.projects) {
            self.messages.push_back(("Error".into(), format!("Could not save the project list:\n{e}")));
        }
        self.broadcast_state();
        // self.checked.resize(self.projects.len(), false);
    }

    // ---- IDE plugin RPC (WebStorm thin client) --------------------------------------------------

    fn send_peer(&self, peer_id: u64, msg: &Value) {
        if let Some(bridge) = &self.bridge {
            bridge.send_to_peer(peer_id, msg);
        }
    }

    fn state_payload(&self) -> Value {
        json!({
            "type": "state",
            "projects": self.projects,
            "settings": self.settings,
            "cloning": self.cloning.iter().collect::<Vec<_>>(),
            "chromeCount": self.chrome_clients,
            "bridgeStatus": self.bridge_status.0,
            "defaultDir": DEFAULT_DIR,
            "defaultPreserved": DEFAULT_PRESERVED,
            "defaultAutoArchiveDays": DEFAULT_AUTO_ARCHIVE_DAYS,
            "defaultArchiveDeleteDays": DEFAULT_ARCHIVE_DELETE_DAYS,
        })
    }

    fn broadcast_state(&self) {
        if let Some(bridge) = &self.bridge {
            bridge.broadcast_to_peers(&self.state_payload());
        }
    }

    fn push_prompt_payload(&self) -> Option<Value> {
        let (job, prompt) = self.push_prompt.as_ref()?;
        let kind = match prompt {
            clasp::PushPrompt::ManifestOverwrite => "manifest_overwrite",
            clasp::PushPrompt::Login => "login",
            clasp::PushPrompt::EnableApi => "enable_api",
        };
        Some(json!({
            "type": "push_prompt",
            "name": job.name,
            "kind": kind,
            "title": prompt.title(),
            "question": prompt.question(),
            "url": if *prompt == clasp::PushPrompt::EnableApi { Some(clasp::APPS_SCRIPT_SETTINGS_URL) } else { None },
        }))
    }

    fn on_peer_connected(&self, peer_id: u64) {
        self.send_peer(peer_id, &self.state_payload());
        let tail = log_tail(&self.log, 65_536);
        self.send_peer(peer_id, &json!({"type": "log_snapshot", "text": tail}));
        if let Some(payload) = self.push_prompt_payload() {
            self.send_peer(peer_id, &payload);
        }
    }

    fn find_project_index(&self, id: &str, path: &str) -> Option<usize> {
        let norm = |p: &str| p.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
        let target_path = norm(path);
        if !id.is_empty() && !target_path.is_empty() {
            if let Some(i) = self.projects.iter().position(|p| p.id == id && norm(&p.path) == target_path) {
                return Some(i);
            }
        }
        if !target_path.is_empty() {
            if let Some(i) = self.projects.iter().position(|p| norm(&p.path) == target_path) {
                return Some(i);
            }
        }
        if !id.is_empty() {
            return self.projects.iter().position(|p| p.id == id);
        }
        None
    }

    fn on_peer_command(&mut self, peer_id: u64, msg: &Value) {
        let cmd = msg["cmd"].as_str().unwrap_or("");
        let req_id = msg["reqId"].as_str().unwrap_or("").to_string();
        let reply = |this: &Self, ok: bool, err: Option<&str>| {
            if !req_id.is_empty() {
                this.send_peer(peer_id, &json!({"type": "cmd_result", "reqId": req_id, "ok": ok, "error": err}));
            }
        };

        match cmd {
            "get_state" => self.on_peer_connected(peer_id),
            "refresh" => {
                self.purge_expired_archived();
                self.schedule_auto_archive_check();
                self.broadcast_state();
                reply(self, true, None);
            }
            "clone" => {
                let Some(i) = self.find_project_index(msg["id"].as_str().unwrap_or(""), msg["path"].as_str().unwrap_or("")) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                self.start_clone(i);
                reply(self, true, None);
            }
            "push" => {
                let Some(i) = self.find_project_index(msg["id"].as_str().unwrap_or(""), msg["path"].as_str().unwrap_or("")) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                let path = PathBuf::from(&self.projects[i].path);
                if !path.join(".clasp.json").is_file() {
                    reply(self, false, Some("No .clasp.json found. Run 'Clone Ulang' first."));
                    return;
                }
                self.touch_project(i);
                let name = util::format_name_from_path(&path.to_string_lossy());
                let job = PushJob { name, path, script_id: self.projects[i].id.clone() };
                spawn_push(self.notifier.clone(), job, false);
                reply(self, true, None);
            }
            "push_prompt_answer" => {
                let yes = msg["answer"].as_bool().unwrap_or(false);
                self.resolve_push_prompt(yes);
                reply(self, true, None);
            }
            "list_functions" => {
                let path = msg["path"].as_str().unwrap_or("");
                let resolved = if !path.is_empty() {
                    PathBuf::from(path)
                } else if let Some(i) = self.find_project_index(msg["id"].as_str().unwrap_or(""), "") {
                    PathBuf::from(&self.projects[i].path)
                } else {
                    PathBuf::new()
                };
                let functions = if resolved.is_dir() { util::list_local_functions(&resolved) } else { Vec::new() };
                self.send_peer(peer_id, &json!({"type": "functions", "reqId": req_id, "functions": functions}));
            }
            "run" => {
                let Some(i) = self.find_project_index(msg["id"].as_str().unwrap_or(""), msg["path"].as_str().unwrap_or("")) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                let fn_name = msg["functionName"].as_str().unwrap_or("").trim();
                if !regex::Regex::new(r"^[A-Za-z_$][\w$]*$").unwrap().is_match(fn_name) {
                    reply(self, false, Some("Enter a valid function name."));
                    return;
                }
                let file_hint = msg["fileHint"].as_str().unwrap_or("");
                let reload = msg["reload"].as_bool().unwrap_or(true);
                let project = self.projects[i].clone();
                match self.dispatch_run(&project, fn_name, file_hint, reload) {
                    Ok(()) => {
                        self.touch_project(i);
                        reply(self, true, None);
                    }
                    Err((_, body)) => reply(self, false, Some(&body)),
                }
            }
            "toggle_pin" => {
                if let Some(i) = self.find_project_index(msg["id"].as_str().unwrap_or(""), msg["path"].as_str().unwrap_or("")) {
                    self.toggle_pin(i);
                    reply(self, true, None);
                } else {
                    reply(self, false, Some("Project not found in ASPM."));
                }
            }
            "archive" => {
                let Some(i) = self.find_project_index(msg["id"].as_str().unwrap_or(""), msg["path"].as_str().unwrap_or("")) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                if self.projects[i].pinned {
                    reply(self, false, Some("Pinned scripts cannot be archived."));
                    return;
                }
                if self.cloning.contains(&self.projects[i].path) {
                    reply(self, false, Some("Cannot archive while cloning."));
                    return;
                }
                self.archive_project(i);
                reply(self, true, None);
            }
            "restore" => {
                if let Some(i) = self.find_project_index(msg["id"].as_str().unwrap_or(""), msg["path"].as_str().unwrap_or("")) {
                    self.restore_project(i);
                    reply(self, true, None);
                } else {
                    reply(self, false, Some("Project not found in ASPM."));
                }
            }
            "delete" => {
                let Some(i) = self.find_project_index(msg["id"].as_str().unwrap_or(""), msg["path"].as_str().unwrap_or("")) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                if self.delete_confirm.is_some() || self.run_dialog.is_some() || self.project_dialog.is_some() {
                    reply(self, false, Some("Close active dialog in ASPM before deleting."));
                    return;
                }
                let name = util::format_name_from_path(&self.projects[i].path);
                self.projects.remove(i);
                self.save_projects();
                self.notifier.log(format!("Deleted project: {name}"));
                reply(self, true, None);
            }
            "fetch_info" => {
                let mut text = msg["input"].as_str().unwrap_or("").trim().to_string();
                if text.is_empty() {
                    reply(self, false, Some("Please enter a Script ID, editor URL or title first."));
                    return;
                }
                if let Some(id) = util::script_id_from_url(&text) {
                    text = id;
                }
                let n = self.notifier.clone();
                if !util::looks_like_script_id(&text) {
                    thread::spawn(move || {
                        let result = clasp::list_scripts().map(|scripts| util::find_scripts_by_title(&text, &scripts));
                        n.send(AppEvent::PeerSearched { peer_id, req_id, result });
                    });
                } else {
                    thread::spawn(move || {
                        let title = clasp::list_scripts()
                            .ok()
                            .and_then(|scripts| scripts.into_iter().find(|s| s.id == text).map(|s| s.name))
                            .unwrap_or_else(|| "New Script".into());
                        let versions = clasp::versions(&text);
                        n.send(AppEvent::PeerFetched { peer_id, req_id, script_id: text, title, versions });
                    });
                }
            }
            "suggest_path" => {
                let title = msg["title"].as_str().unwrap_or("");
                let version = msg["version"].as_str().unwrap_or("latest");
                let path = suggested_project_path(title, version);
                self.send_peer(peer_id, &json!({"type": "suggested_path", "reqId": req_id, "path": path}));
            }
            "add_project" => {
                let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                let mut path = msg["path"].as_str().unwrap_or("").trim().to_string();
                let title = msg["title"].as_str().unwrap_or("").trim();
                let version = msg["version"].as_str().unwrap_or("latest").trim().to_string();
                let version = if version.is_empty() { "latest".into() } else { version };
                if path.is_empty() && !title.is_empty() {
                    path = suggested_project_path(title, &version);
                }
                if id.is_empty() || path.is_empty() {
                    reply(self, false, Some("Script ID and local path are required."));
                    return;
                }
                if let Some(existing_idx) = self.projects.iter().position(|p| p.id == id) {
                    if self.projects[existing_idx].archived {
                        self.restore_project(existing_idx);
                        reply(self, true, None);
                    } else {
                        reply(self, false, Some("Project is already in the ASPM list."));
                    }
                    return;
                }
                let name = util::format_name_from_path(&path);
                self.projects.push(Project {
                    id: id.clone(),
                    path,
                    version,
                    archived: false,
                    archived_at: None,
                    pinned: false,
                    last_touched: Some(util::now_unix()),
                });
                self.save_projects();
                self.notifier.log(format!("Added project: {name} ({id})"));
                reply(self, true, None);
            }
            "edit_project" => {
                let old_id = msg["oldId"].as_str().unwrap_or("");
                let old_path = msg["oldPath"].as_str().unwrap_or("");
                let Some(i) = self.find_project_index(old_id, old_path) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                let path = msg["path"].as_str().unwrap_or("").trim().to_string();
                let version = msg["version"].as_str().unwrap_or("latest").trim().to_string();
                if id.is_empty() || path.is_empty() {
                    reply(self, false, Some("All fields are required."));
                    return;
                }
                let prev = &self.projects[i];
                self.projects[i] = Project {
                    id,
                    path,
                    version: if version.is_empty() { "latest".into() } else { version },
                    archived: prev.archived,
                    archived_at: prev.archived_at,
                    pinned: prev.pinned,
                    last_touched: Some(util::now_unix()),
                };
                self.save_projects();
                reply(self, true, None);
            }
            "save_settings" => {
                let s = &msg["settings"];
                let raw_preserved: Vec<String> = s["preserved"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_else(|| self.settings.preserved.clone());
                let mut entries = Vec::new();
                let mut seen = Vec::new();
                for line in raw_preserved {
                    let entry = line.trim();
                    let key = clean::normalize_entry(entry);
                    if !entry.is_empty() && !seen.contains(&key) {
                        seen.push(key);
                        entries.push(entry.to_string());
                    }
                }
                if seen.contains(&clean::normalize_entry(".clasp.json")) {
                    reply(self, false, Some(".clasp.json can't be kept: clasp clone fails if it already exists."));
                    return;
                }
                let auto_archive_enabled = s["auto_archive_enabled"].as_bool().unwrap_or(self.settings.auto_archive_enabled);
                let auto_archive_days = s["auto_archive_days"].as_u64().unwrap_or(self.settings.auto_archive_days as u64) as u32;
                if auto_archive_enabled && auto_archive_days < 1 {
                    reply(self, false, Some("Auto-archive duration must be at least 1 day."));
                    return;
                }
                let auto_delete_archived_enabled =
                    s["auto_delete_archived_enabled"].as_bool().unwrap_or(self.settings.auto_delete_archived_enabled);
                let auto_delete_archived_days =
                    s["auto_delete_archived_days"].as_u64().unwrap_or(self.settings.auto_delete_archived_days as u64) as u32;
                if auto_delete_archived_enabled && auto_delete_archived_days < 1 {
                    reply(self, false, Some("Auto-delete archive duration must be at least 1 day."));
                    return;
                }
                let new_settings = Settings {
                    preserved: entries,
                    auto_archive_enabled,
                    auto_archive_days: auto_archive_days.max(1),
                    auto_delete_archived_enabled,
                    auto_delete_archived_days: auto_delete_archived_days.max(1),
                };
                match config::save_settings(&new_settings) {
                    Ok(()) => {
                        self.settings = new_settings;
                        self.purge_expired_archived();
                        self.schedule_auto_archive_check();
                        self.broadcast_state();
                        reply(self, true, None);
                    }
                    Err(e) => reply(self, false, Some(&format!("Could not save settings: {e}"))),
                }
            }
            _ => reply(self, false, Some("Unknown command.")),
        }
    }

    fn touch_project(&mut self, index: usize) {
        if let Some(p) = self.projects.get_mut(index) {
            p.last_touched = Some(util::now_unix());
            self.save_projects();
        }
    }

    fn archive_project(&mut self, index: usize) {
        if self.projects[index].pinned {
            return;
        }
        let name = util::format_name_from_path(&self.projects[index].path);
        self.projects[index].archived = true;
        self.projects[index].archived_at = Some(util::now_unix());
        self.save_projects();
        self.notifier.log(format!("Archived project: {name}"));
    }

    fn toggle_pin(&mut self, index: usize) {
        let name = util::format_name_from_path(&self.projects[index].path);
        let pinned = !self.projects[index].pinned;
        self.projects[index].pinned = pinned;
        if pinned {
            self.projects[index].archived = false;
            self.projects[index].archived_at = None;
        }
        self.projects[index].last_touched = Some(util::now_unix());
        self.save_projects();
        let verb = if pinned { "Pinned" } else { "Unpinned" };
        self.notifier.log(format!("{verb} project: {name}"));
    }

    fn restore_project(&mut self, index: usize) {
        let name = util::format_name_from_path(&self.projects[index].path);
        self.projects[index].archived = false;
        self.projects[index].archived_at = None;
        self.projects[index].last_touched = Some(util::now_unix());
        self.save_projects();
        self.notifier.log(format!("Restored project: {name}"));
    }

    fn purge_expired_archived(&mut self) {
        if !self.settings.auto_delete_archived_enabled || self.settings.auto_delete_archived_days == 0 {
            return;
        }
        // Avoid shifting indices while a modal holds an index into `self.projects`.
        if self.delete_confirm.is_some() || self.run_dialog.is_some() || self.project_dialog.is_some() {
            return;
        }
        let now = util::now_unix();
        let max_days = self.settings.auto_delete_archived_days;
        let (removed_names, changed) = purge_expired_archived_projects(&mut self.projects, now, max_days);
        if changed {
            self.save_projects();
        }
        if !removed_names.is_empty() {
            self.notifier.log(format!(
                "Auto-deleted {} archived project(s) from list (>{max_days} days in archive): {}",
                removed_names.len(),
                removed_names.join(", ")
            ));
        }
    }

    fn schedule_auto_archive_check(&mut self) {
        self.last_archive_check = Instant::now();
        if !self.settings.auto_archive_enabled || self.settings.auto_archive_days == 0 {
            return;
        }
        self.archive_generation += 1;
        let generation = self.archive_generation;
        let max_days = self.settings.auto_archive_days;
        let candidates: Vec<(String, String, Option<i64>)> = self
            .projects
            .iter()
            .filter(|p| !p.archived && !p.pinned && !self.cloning.contains(&p.path))
            .map(|p| (p.id.clone(), p.path.clone(), p.last_touched))
            .collect();
        if candidates.is_empty() {
            return;
        }
        let n = self.notifier.clone();
        thread::spawn(move || {
            let now = util::now_unix();
            let mut updates = Vec::new();
            for (id, path, last_touched) in candidates {
                let status = util::evaluate_inactivity(last_touched, Path::new(&path), now, max_days);
                if status != util::InactivityStatus::Active {
                    updates.push((id, path, status));
                }
            }
            if !updates.is_empty() {
                n.send(AppEvent::AutoArchiveChecked { generation, now, updates });
            }
        });
    }

    fn on_auto_archive_checked(
        &mut self,
        generation: u64,
        now: i64,
        updates: Vec<(String, String, util::InactivityStatus)>,
    ) {
        if generation != self.archive_generation || !self.settings.auto_archive_enabled {
            return;
        }
        let mut changed = false;
        let mut archived_names = Vec::new();
        for (id, path, status) in updates {
            let Some(project) = self.projects.iter_mut().find(|p| p.id == id && p.path == path && !p.archived && !p.pinned) else {
                continue;
            };
            if project.last_touched.is_some_and(|t| t >= now) || self.cloning.contains(&project.path) {
                continue;
            }
            match status {
                util::InactivityStatus::ShouldArchive(last_activity) => {
                    project.archived = true;
                    project.archived_at = Some(now);
                    project.last_touched = Some(last_activity);
                    archived_names.push(util::format_name_from_path(&project.path));
                    changed = true;
                }
                util::InactivityStatus::Refreshed(mtime) => {
                    if project.last_touched.is_none_or(|t| mtime > t) {
                        project.last_touched = Some(mtime);
                        changed = true;
                    }
                }
                util::InactivityStatus::SeedNow => {
                    if project.last_touched.is_none() {
                        project.last_touched = Some(now);
                        changed = true;
                    }
                }
                util::InactivityStatus::Active => {}
            }
        }
        if changed {
            self.save_projects();
        }
        if !archived_names.is_empty() {
            self.notifier.log(format!(
                "Auto-archived {} inactive project(s) (>{} days): {}",
                archived_names.len(),
                self.settings.auto_archive_days,
                archived_names.join(", ")
            ));
        }
    }

    // ---- main window --------------------------------------------------------------------------

    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if colored_button(ui, "Add Project", BLUE, 0.0).clicked() {
                self.open_project_dialog(None);
            }
            if ui.button("Settings").clicked() {
                self.settings_dialog = Some(SettingsDialog {
                    preserved_text: self.settings.preserved.join("\n"),
                    auto_archive_enabled: self.settings.auto_archive_enabled,
                    auto_archive_days: self.settings.auto_archive_days.max(1).to_string(),
                    auto_delete_archived_enabled: self.settings.auto_delete_archived_enabled,
                    auto_delete_archived_days: self.settings.auto_delete_archived_days.max(1).to_string(),
                });
            }
            ui.label(RichText::new(&self.bridge_status.0).color(self.bridge_status.1).size(12.5));
            // Multi-select clone, disabled for now (Clone Ulang is on each project row):
            // ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            //     let label = if self.cloning { "Cloning..." } else { "Clone Ulang" };
            //     let button = egui::Button::new(RichText::new(label).color(Color32::WHITE).size(16.0))
            //         .fill(GREEN)
            //         .min_size(Vec2::new(120.0, 32.0));
            //     if ui.add_enabled(!self.cloning, button).clicked() {
            //         self.start_clone();
            //     }
            // });
        });
        ui.add_space(6.0);
    }

    fn project_list(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| ui.heading(RichText::new("Apps Script Project Manager").strong().size(20.0)));
        ui.add_space(4.0);

        // let mut all = !self.checked.is_empty() && self.checked.iter().all(|c| *c);
        // if ui.checkbox(&mut all, RichText::new("Select All").strong()).changed() {
        //     self.checked.iter_mut().for_each(|c| *c = all);
        // }

        let mut action = None;
        let pinned_indices: Vec<usize> =
            self.projects.iter().enumerate().filter(|(_, p)| !p.archived && p.pinned).map(|(i, _)| i).collect();
        let other_indices: Vec<usize> =
            self.projects.iter().enumerate().filter(|(_, p)| !p.archived && !p.pinned).map(|(i, _)| i).collect();
        let archived_indices: Vec<usize> =
            self.projects.iter().enumerate().filter(|(_, p)| p.archived).map(|(i, _)| i).collect();
        let has_active = !pinned_indices.is_empty() || !other_indices.is_empty();

        egui::Frame::group(ui.style()).show(ui, |ui| {
            // ui.label(RichText::new("Select Projects to Clone").weak());
            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0; // rows sit tight against the borders
                if !has_active && !archived_indices.is_empty() {
                    ui.label(RichText::new("No active projects.").weak());
                }

                if !pinned_indices.is_empty() {
                    egui::Frame::group(ui.style())
                        .fill(Color32::from_rgb(0xf2, 0xfa, 0xf8))
                        .stroke(egui::Stroke::new(1.0, Color32::from_rgb(0xb8, 0xe2, 0xd8)))
                        .show(ui, |ui| {
                            let header = RichText::new(format!("Pinned ({})", pinned_indices.len())).strong().color(TEAL);
                            egui::CollapsingHeader::new(header).id_salt("pinned_projects").default_open(true).show(ui, |ui| {
                                for (row_idx, &i) in pinned_indices.iter().enumerate() {
                                    if row_idx > 0 {
                                        ui.add(egui::Separator::default().spacing(2.0));
                                    }
                                    self.active_project_row(ui, i, &mut action);
                                }
                            });
                        });
                    if !other_indices.is_empty() {
                        ui.add_space(6.0);
                        ui.label(RichText::new(format!("Projects ({})", other_indices.len())).strong().weak().small());
                        ui.add_space(2.0);
                    }
                }

                for (row_idx, &i) in other_indices.iter().enumerate() {
                    if row_idx > 0 {
                        ui.add(egui::Separator::default().spacing(2.0)); // horizontal border between scripts
                    }
                    self.active_project_row(ui, i, &mut action);
                }

                if !archived_indices.is_empty() {
                    ui.add_space(8.0);
                    if has_active {
                        ui.add(egui::Separator::default().spacing(6.0));
                    }
                    let header = RichText::new(format!("Archived ({})", archived_indices.len())).strong().weak();
                    egui::CollapsingHeader::new(header).id_salt("archived_projects").default_open(false).show(ui, |ui| {
                        let now = util::now_unix();
                        for (row_idx, &i) in archived_indices.iter().enumerate() {
                            let project = &self.projects[i];
                            if row_idx > 0 {
                                ui.add(egui::Separator::default().spacing(2.0));
                            }
                            let mut name = util::format_name_from_path(&project.path);
                            if project.version != "latest" {
                                name.push_str(&format!(" (v{})", project.version));
                            }
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(name).weak());
                                if let Some(age) = util::format_inactive_age(project.archived_at, now) {
                                    ui.label(RichText::new(format!("[archived {age}]")).small().weak());
                                } else if let Some(age) = util::format_inactive_age(project.last_touched, now) {
                                    ui.label(RichText::new(format!("[{age}]")).small().weak());
                                }
                                let path_width = (ui.available_width() - 160.0).max(40.0);
                                ui.allocate_ui(Vec2::new(path_width, 20.0), |ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new(format!("({})", project.path)).small().weak())
                                            .truncate(),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if colored_button(ui, "Del", RED, 50.0).clicked() {
                                        action = Some(RowAction::Delete(i));
                                    }
                                    if colored_button(ui, "Restore", GREEN, 64.0).clicked() {
                                        action = Some(RowAction::Restore(i));
                                    }
                                });
                            });
                        }
                    });
                }
            });
        });

        match action {
            Some(RowAction::Clone(i)) => self.start_clone(i),
            Some(RowAction::Delete(i)) => self.delete_confirm = Some(i),
            Some(RowAction::Edit(i)) => self.open_project_dialog(Some(i)),
            Some(RowAction::Push(i)) => self.start_push(i),
            Some(RowAction::Run(i)) => self.open_run_dialog(i),
            Some(RowAction::WebStorm(i)) => self.open_in_webstorm(i),
            Some(RowAction::Archive(i)) => self.archive_project(i),
            Some(RowAction::Restore(i)) => self.restore_project(i),
            Some(RowAction::TogglePin(i)) => self.toggle_pin(i),
            None => {}
        }
    }

    fn active_project_row(&self, ui: &mut egui::Ui, i: usize, action: &mut Option<RowAction>) {
        let project = &self.projects[i];
        let mut name = util::format_name_from_path(&project.path);
        if project.version != "latest" {
            name.push_str(&format!(" (v{})", project.version));
        }
        ui.horizontal(|ui| {
            let pin_resp = if project.pinned {
                colored_button(ui, "Pinned", TEAL, 56.0)
                    .on_hover_text("Pinned to top & excluded from archive. Click to unpin.")
            } else {
                ui.add(egui::Button::new("Pin").min_size(Vec2::new(56.0, 24.0)))
                    .on_hover_text("Pin script to top & exclude from archive")
            };
            if pin_resp.clicked() {
                *action = Some(RowAction::TogglePin(i));
            }
            if project.pinned {
                ui.label(RichText::new(name).strong());
            } else {
                ui.label(name);
            }
            let path_width = (ui.available_width() - 510.0).max(40.0);
            ui.allocate_ui(Vec2::new(path_width, 20.0), |ui| {
                ui.add(egui::Label::new(RichText::new(format!("({})", project.path)).small().weak()).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // right-to-left: the last button added sits furthest left
                if colored_button(ui, "WebStorm", WEBSTORM, 82.0).clicked() {
                    *action = Some(RowAction::WebStorm(i));
                }
                if colored_button(ui, "Run", PURPLE, 50.0).clicked() {
                    *action = Some(RowAction::Run(i));
                }
                if colored_button(ui, "Push", ORANGE, 50.0).clicked() {
                    *action = Some(RowAction::Push(i));
                }
                if ui.add(egui::Button::new("Edit").min_size(Vec2::new(50.0, 24.0))).clicked() {
                    *action = Some(RowAction::Edit(i));
                }
                if colored_button(ui, "Del", RED, 50.0).clicked() {
                    *action = Some(RowAction::Delete(i));
                }
                let cloning = self.cloning.contains(&project.path);
                let archive_resp = ui
                    .add_enabled(
                        !cloning && !project.pinned,
                        egui::Button::new("Archive").min_size(Vec2::new(58.0, 24.0)),
                    )
                    .on_disabled_hover_text(if project.pinned {
                        "Pinned scripts cannot be archived"
                    } else {
                        "Cannot archive while cloning"
                    });
                if archive_resp.clicked() {
                    *action = Some(RowAction::Archive(i));
                }
                let label = if cloning { "Cloning..." } else { "Clone Ulang" };
                let button = colored(label, GREEN).min_size(Vec2::new(100.0, 24.0));
                if ui.add_enabled(!cloning, button).clicked() {
                    *action = Some(RowAction::Clone(i));
                }
            });
        });
    }

    fn log_view(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            ui.add(
                TextEdit::multiline(&mut self.log.as_str())
                    .font(TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .desired_rows(8),
            );
        });
    }

    // ---- clone / push / webstorm ----------------------------------------------------------------

    /// Clone Ulang for one project row.
    fn start_clone(&mut self, index: usize) {
        let project = self.projects[index].clone();
        if !self.cloning.insert(project.path.clone()) {
            return;
        }
        self.touch_project(index);
        let preserved = self.settings.preserved.clone();
        let n = self.notifier.clone();
        thread::spawn(move || {
            clone_projects(std::slice::from_ref(&project), &preserved, &n);
            n.send(AppEvent::CloneFinished(project.path.clone()));
        });
    }

    // Multi-select version, disabled together with the checkboxes:
    // fn start_clone(&mut self) {
    //     let selected: Vec<Project> =
    //         self.projects.iter().zip(&self.checked).filter(|(_, c)| **c).map(|(p, _)| p.clone()).collect();
    //     if selected.is_empty() {
    //         self.messages.push_back(("Warning".into(), "No projects selected!".into()));
    //         return;
    //     }
    //     self.cloning = true;
    //     let preserved = self.preserved.clone();
    //     let n = self.notifier.clone();
    //     thread::spawn(move || {
    //         clone_projects(&selected, &preserved, &n);
    //         n.send(AppEvent::CloneFinished);
    //         n.message("Done", "Selected projects processed!");
    //     });
    // }

    fn start_push(&mut self, index: usize) {
        let path = PathBuf::from(&self.projects[index].path);
        // Without its own .clasp.json, clasp searches parent folders and could push to the wrong project
        if !path.join(".clasp.json").is_file() {
            self.messages.push_back((
                "Not a Clasp Project".into(),
                format!("No .clasp.json found in:\n{}\n\nRun 'Clone Ulang' first.", path.display()),
            ));
            return;
        }
        self.touch_project(index);
        let name = util::format_name_from_path(&path.to_string_lossy());
        let job = PushJob { name, path, script_id: self.projects[index].id.clone() };
        spawn_push(self.notifier.clone(), job, false);
    }

    fn open_in_webstorm(&mut self, index: usize) {
        let path = PathBuf::from(&self.projects[index].path);
        if !path.is_dir() {
            self.messages.push_back((
                "Folder Not Found".into(),
                format!("Project folder does not exist yet:\n{}\n\nRun 'Clone Ulang' first.", path.display()),
            ));
            return;
        }
        let Some(webstorm) = util::find_webstorm() else {
            self.messages.push_back(("WebStorm Not Found".into(), "Could not find WebStorm on this computer.".into()));
            return;
        };
        use std::os::windows::process::CommandExt;
        match std::process::Command::new(&webstorm).arg(&path).creation_flags(0x0800_0000).spawn() {
            Ok(_) => {
                self.touch_project(index);
                self.notifier.log(format!("Opening in WebStorm: {}", path.display()));
            }
            Err(e) => self.messages.push_back(("WebStorm Error".into(), e.to_string())),
        }
    }

    // ---- add / edit project ---------------------------------------------------------------------

    fn open_project_dialog(&mut self, index: Option<usize>) {
        let saved = index.map(|i| self.projects[i].clone());
        self.project_dialog = Some(ProjectDialog {
            index,
            input: saved.as_ref().map(|p| p.id.clone()).unwrap_or_default(),
            busy: None,
            generation: 0,
            loaded: false,
            title: String::new(),
            versions: vec!["latest".into()],
            descriptions: HashMap::new(),
            version: "latest".into(),
            path: saved.as_ref().map(|p| p.path.clone()).unwrap_or_default(),
            keep_saved_path: saved.is_some(),
            matches: Vec::new(),
            picked: 0,
        });
        if index.is_some() {
            self.fetch_info(); // editing: load title and versions right away
        }
    }

    fn fetch_info(&mut self) {
        self.generation += 1;
        let generation = self.generation;
        let Some(dialog) = self.project_dialog.as_mut() else { return };
        let mut text = dialog.input.trim().to_string();
        if text.is_empty() {
            self.messages.push_back(("Error".into(), "Please enter a Script ID, editor URL or title first".into()));
            return;
        }
        if let Some(id) = util::script_id_from_url(&text) {
            dialog.input = id.clone();
            text = id;
        }
        dialog.generation = generation;
        let n = self.notifier.clone();

        if !util::looks_like_script_id(&text) {
            dialog.busy = Some("Searching...");
            thread::spawn(move || {
                let result = clasp::list_scripts().map(|scripts| util::find_scripts_by_title(&text, &scripts));
                n.send(AppEvent::Searched { generation, result });
            });
            return;
        }

        dialog.busy = Some("Fetching...");
        thread::spawn(move || {
            let title = clasp::list_scripts()
                .ok()
                .and_then(|scripts| scripts.into_iter().find(|s| s.id == text).map(|s| s.name))
                .unwrap_or_else(|| "New Script".into());
            let versions = clasp::versions(&text);
            n.send(AppEvent::Fetched { generation, title, versions });
        });
    }

    fn on_fetched(&mut self, generation: u64, title: String, versions: clasp::Versions) {
        let saved_version = self.project_dialog.as_ref().and_then(|d| d.index).map(|i| self.projects[i].version.clone());
        let Some(d) = self.project_dialog.as_mut().filter(|d| d.generation == generation) else { return };
        d.busy = None;
        d.loaded = true;
        d.title = title;
        d.version = saved_version.filter(|v| versions.list.contains(v)).unwrap_or_else(|| "latest".into());
        d.versions = versions.list;
        d.descriptions = versions.descriptions;
        if d.keep_saved_path {
            d.keep_saved_path = false; // keep the stored path on the first load of an edit
        } else {
            update_path(d);
        }
    }

    fn on_searched(&mut self, generation: u64, result: Result<Vec<Script>, String>) {
        let Some(d) = self.project_dialog.as_mut().filter(|d| d.generation == generation) else { return };
        d.busy = None;
        match result {
            Ok(matches) if matches.is_empty() => self.messages.push_back((
                "Not Found".into(),
                format!(
                    "No standalone Apps Script project titled \"{}\" found in your Drive.\n\n\
                     Scripts attached to a Spreadsheet/Doc can't be searched by title. \
                     Open the script in the browser and paste its URL (or ID) here instead.",
                    d.input.trim()
                ),
            )),
            Ok(matches) => {
                d.matches = matches;
                d.picked = 0;
            }
            Err(e) => self.messages.push_back(("Search Error".into(), e)),
        }
    }

    fn use_script(&mut self, script: Script) {
        let Some(d) = self.project_dialog.as_mut() else { return };
        d.matches.clear();
        if d.index.is_some() {
            // Editing: swap in the new ID and let the normal fetch fill title/version/path
            d.input = script.id;
            d.keep_saved_path = false;
            self.fetch_info();
            return;
        }
        if let Some(existing_idx) = self.projects.iter().position(|p| p.id == script.id) {
            if self.projects[existing_idx].archived {
                self.restore_project(existing_idx);
                self.project_dialog = None;
            } else {
                self.messages.push_back(("Already Added".into(), format!("\"{}\" is already in the project list.", script.name)));
            }
            return;
        }
        self.projects.push(Project {
            id: script.id.clone(),
            path: Path::new(DEFAULT_DIR).join(util::to_kebab_case(&script.name)).to_string_lossy().into_owned(),
            version: "latest".into(),
            archived: false,
            archived_at: None,
            pinned: false,
            last_touched: Some(util::now_unix()),
        });
        self.save_projects();
        self.notifier.log(format!("Added project: {} ({})", script.name, script.id));
        self.project_dialog = None;
    }

    fn save_project(&mut self) {
        let Some(d) = self.project_dialog.as_ref() else { return };
        let (archived, archived_at, pinned) = d
            .index
            .map(|i| (self.projects[i].archived, self.projects[i].archived_at, self.projects[i].pinned))
            .unwrap_or((false, None, false));
        let project = Project {
            id: d.input.trim().to_string(),
            path: d.path.trim().to_string(),
            version: d.version.clone(),
            archived,
            archived_at,
            pinned,
            last_touched: Some(util::now_unix()),
        };
        if project.id.is_empty() || project.path.is_empty() {
            self.messages.push_back(("Error".into(), "All fields are required".into()));
            return;
        }
        match d.index {
            Some(i) => self.projects[i] = project,
            None => self.projects.push(project),
        }
        self.save_projects();
        self.project_dialog = None;
    }

    fn project_dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(d) = self.project_dialog.as_mut() else { return };
        let title = if d.index.is_some() { "Edit Project" } else { "Add New Project" };
        let (mut fetch, mut save, mut close) = (false, false, false);

        Modal::new(Id::unique("project_dialog")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(title);
            ui.add_space(6.0);
            egui::Grid::new("project_grid").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label("ID / URL / Title:");
                let input = ui.add(TextEdit::singleline(&mut d.input).desired_width(380.0));
                if d.index.is_none() && !d.loaded && d.input.is_empty() {
                    input.request_focus();
                }
                if input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    fetch = true;
                }
                ui.end_row();

                ui.label("");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = d.busy.unwrap_or("Fetch Info");
                    if ui.add_enabled(d.busy.is_none(), colored(label, BLUE)).clicked() {
                        fetch = true;
                    }
                });
                ui.end_row();

                if d.loaded {
                    ui.label("Script Title:");
                    let title_changed = ui.add(TextEdit::singleline(&mut d.title).desired_width(380.0)).changed();
                    ui.end_row();

                    ui.label("Version:");
                    let mut version_changed = false;
                    egui::ComboBox::from_id_salt("version").width(380.0).selected_text(d.version.clone()).show_ui(ui, |ui| {
                        for v in &d.versions {
                            version_changed |= ui.selectable_value(&mut d.version, v.clone(), v).changed();
                        }
                    });
                    ui.end_row();

                    ui.label("Description:");
                    ui.label(RichText::new(describe(d.descriptions.get(&d.version))).weak());
                    ui.end_row();

                    if title_changed || version_changed {
                        update_path(d);
                    }
                    ui.label("Local Path:");
                    ui.add(TextEdit::singleline(&mut d.path).desired_width(380.0));
                    ui.end_row();
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if d.loaded && colored_button(ui, "Save Project", GREEN, 0.0).clicked() {
                        save = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        });

        // Title search results
        let mut chosen = None;
        let mut dismiss = false;
        if d.matches.len() == 1 {
            let script = d.matches[0].clone();
            Modal::new(Id::unique("confirm_project")).show(ctx, |ui| {
                ui.set_width(460.0);
                ui.heading("Confirm Project");
                ui.label("Is this the right project?");
                ui.add_space(4.0);
                ui.label(format!("Title: {}", script.name));
                ui.label(RichText::new(format!("ID: {}", script.id)).monospace().size(11.5));
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if colored_button(ui, "Yes", GREEN, 60.0).clicked() {
                        chosen = Some(script.clone());
                    }
                    if ui.button("No").clicked() {
                        dismiss = true;
                    }
                });
            });
        } else if d.matches.len() > 1 {
            Modal::new(Id::unique("pick_project")).show(ctx, |ui| {
                ui.set_width(560.0);
                ui.heading("Choose Project");
                ui.label(format!("{} projects match. Pick the right one:", d.matches.len()));
                ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for (i, s) in d.matches.iter().enumerate() {
                        let row = ui.selectable_label(i == d.picked, format!("{}  —  {}", s.name, s.id));
                        if row.clicked() {
                            d.picked = i;
                        }
                        if row.double_clicked() {
                            chosen = Some(s.clone());
                        }
                    }
                });
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if colored_button(ui, "Use Selected", GREEN, 0.0).clicked() {
                        chosen = Some(d.matches[d.picked].clone());
                    }
                    if ui.button("Cancel").clicked() {
                        dismiss = true;
                    }
                });
            });
        }
        if dismiss {
            d.matches.clear();
        }

        if let Some(script) = chosen {
            self.use_script(script);
        } else if fetch {
            self.fetch_info();
        } else if save {
            self.save_project();
        } else if close {
            self.project_dialog = None;
        }
    }

    // ---- settings ---------------------------------------------------------------------------------

    fn settings_dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(d) = self.settings_dialog.as_mut() else { return };
        let (mut save, mut close) = (false, false);
        Modal::new(Id::unique("settings")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new("Files/folders to keep on Clone Ulang").strong());
            ui.label(RichText::new("One per line, relative to the project folder.\nExamples: .idea, tsconfig.json, docs/notes.txt").weak().small());
            ui.add(TextEdit::multiline(&mut d.preserved_text).font(TextStyle::Monospace).desired_rows(9).desired_width(f32::INFINITY));

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            ui.label(RichText::new("Auto-Archive").strong());
            ui.horizontal(|ui| {
                ui.checkbox(&mut d.auto_archive_enabled, "Archive untouched scripts after");
                ui.add_enabled(
                    d.auto_archive_enabled,
                    TextEdit::singleline(&mut d.auto_archive_days).desired_width(48.0),
                );
                ui.label("days");
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut d.auto_delete_archived_enabled, "Delete from archive list after");
                ui.add_enabled(
                    d.auto_delete_archived_enabled,
                    TextEdit::singleline(&mut d.auto_delete_archived_days).desired_width(48.0),
                );
                ui.label("days");
            });
            ui.label(
                RichText::new(
                    "Checks ASPM actions and local file modified times. Pinned scripts are excluded. Local folders on disk are never deleted.",
                )
                .weak()
                .small(),
            );

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Reset Default").clicked() {
                    d.preserved_text = DEFAULT_PRESERVED.join("\n");
                    d.auto_archive_enabled = true;
                    d.auto_archive_days = DEFAULT_AUTO_ARCHIVE_DAYS.to_string();
                    d.auto_delete_archived_enabled = true;
                    d.auto_delete_archived_days = DEFAULT_ARCHIVE_DELETE_DAYS.to_string();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if colored_button(ui, "Save", GREEN, 70.0).clicked() {
                        save = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        });

        if save {
            let mut entries: Vec<String> = Vec::new();
            let mut seen = Vec::new();
            for line in d.preserved_text.lines() {
                let entry = line.trim();
                let key = clean::normalize_entry(entry);
                if !entry.is_empty() && !seen.contains(&key) {
                    seen.push(key);
                    entries.push(entry.to_string());
                }
            }
            // clasp clone refuses to run in a folder that still has this file
            if seen.contains(&clean::normalize_entry(".clasp.json")) {
                self.messages.push_back(("Error".into(), ".clasp.json can't be kept: clasp clone fails if it already exists.".into()));
                return;
            }
            let days = match d.auto_archive_days.trim().parse::<u32>() {
                Ok(n) if n >= 1 => n,
                _ if !d.auto_archive_enabled => self.settings.auto_archive_days.max(1),
                _ => {
                    self.messages.push_back((
                        "Error".into(),
                        "Auto-archive duration must be a whole number of at least 1 day.".into(),
                    ));
                    return;
                }
            };
            let delete_days = match d.auto_delete_archived_days.trim().parse::<u32>() {
                Ok(n) if n >= 1 => n,
                _ if !d.auto_delete_archived_enabled => self.settings.auto_delete_archived_days.max(1),
                _ => {
                    self.messages.push_back((
                        "Error".into(),
                        "Auto-delete archive duration must be a whole number of at least 1 day.".into(),
                    ));
                    return;
                }
            };
            let new_settings = Settings {
                preserved: entries,
                auto_archive_enabled: d.auto_archive_enabled,
                auto_archive_days: days,
                auto_delete_archived_enabled: d.auto_delete_archived_enabled,
                auto_delete_archived_days: delete_days,
            };
            match config::save_settings(&new_settings) {
                Ok(()) => {
                    self.settings = new_settings;
                    self.settings_dialog = None;
                    self.purge_expired_archived();
                    self.schedule_auto_archive_check();
                    self.broadcast_state();
                }
                Err(e) => self.messages.push_back(("Error".into(), format!("Could not save settings:\n{e}"))),
            }
        } else if close {
            self.settings_dialog = None;
        }
    }

    // ---- run in Chrome ------------------------------------------------------------------------------

    fn open_run_dialog(&mut self, index: usize) {
        let path = PathBuf::from(&self.projects[index].path);
        let functions = if path.is_dir() { util::list_local_functions(&path) } else { Vec::new() };
        let name = functions.first().map(|(n, _)| n.clone()).unwrap_or_default();
        self.run_dialog = Some(RunDialog { index, functions, name, reload: true });
    }

    fn run_dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(d) = self.run_dialog.as_mut() else { return };
        let project_name = util::format_name_from_path(&self.projects[d.index].path);
        let (mut run, mut close) = (false, false);
        Modal::new(Id::unique("run_dialog")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(format!("Run Function - {project_name}"));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Function:");
                let edit = ui.add(TextEdit::singleline(&mut d.name).desired_width(360.0));
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    run = true;
                }
            });
            let hint = match d.functions.iter().find(|(n, _)| *n == d.name.trim()) {
                Some((_, file)) => format!("in {file}.gs"),
                None => "Not in the local clone: the extension will search every file".into(),
            };
            ui.label(RichText::new(hint).weak().small());

            if !d.functions.is_empty() {
                let filter = d.name.trim().to_lowercase();
                let exact = d.functions.iter().any(|(n, _)| *n == d.name.trim());
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ScrollArea::vertical().max_height(160.0).auto_shrink([false, true]).show(ui, |ui| {
                        for (name, file) in &d.functions {
                            if !exact && !filter.is_empty() && !name.to_lowercase().contains(&filter) {
                                continue;
                            }
                            let row = ui.selectable_label(*name == d.name.trim(), format!("{name}   ({file}.gs)"));
                            if row.clicked() {
                                d.name = name.clone();
                            }
                            if row.double_clicked() {
                                run = true;
                            }
                        }
                    });
                });
            }

            ui.checkbox(&mut d.reload, "Reload the editor tab first (picks up pushed code)");
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if colored_button(ui, "Run in Chrome", PURPLE, 0.0).clicked() {
                    run = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });

        if run {
            let name = d.name.trim().to_string();
            let valid = regex::Regex::new(r"^[A-Za-z_$][\w$]*$").unwrap().is_match(&name);
            if !valid {
                self.messages.push_back(("Error".into(), "Enter a function name".into()));
                return;
            }
            let hint = d.functions.iter().find(|(n, _)| *n == name).map(|(_, f)| f.clone()).unwrap_or_default();
            let (index, reload, project) = (d.index, d.reload, self.projects[d.index].clone());
            if self.run_function(&project, &name, &hint, reload) {
                self.touch_project(index);
                self.run_dialog = None;
            }
        } else if close {
            self.run_dialog = None;
        }
    }

    fn dispatch_run(&mut self, project: &Project, name: &str, file_hint: &str, reload: bool) -> Result<(), (&'static str, String)> {
        let Some(target) = self.bridge.as_ref().and_then(|b| b.pick(&project.id)) else {
            return Err((
                "Chrome Not Connected",
                "No Chrome with the ASPM Bridge extension is connected.\n\n\
                 Load the chrome-extension folder in chrome://extensions (Developer mode > Load unpacked) \
                 and keep Chrome open."
                    .into(),
            ));
        };
        let request_id = format!("{:08x}", rand_u32());
        let label = format!("{} > {name}()", util::format_name_from_path(&project.path));
        let msg = json!({"type": "run", "id": request_id, "scriptId": project.id, "functionName": name,
                         "fileHint": file_hint, "reload": reload});
        if !target.send(&msg) {
            return Err(("Chrome Bridge Error", "Chrome disconnected".into()));
        }
        let where_ = if target.has_tab { "in its open tab" } else { "(opening the editor tab)" };
        self.notifier.log(format!("\n> Running {label} in Chrome {where_}..."));
        self.pending_runs.insert(request_id, (label, target.client_id));
        Ok(())
    }

    fn run_function(&mut self, project: &Project, name: &str, file_hint: &str, reload: bool) -> bool {
        match self.dispatch_run(project, name, file_hint, reload) {
            Ok(()) => true,
            Err((title, body)) => {
                self.messages.push_back((title.into(), body));
                false
            }
        }
    }

    fn on_bridge_clients(&mut self, ids: &[u64]) {
        self.chrome_clients = ids.len();
        self.bridge_status = if ids.is_empty() {
            ("Chrome: not connected".into(), Color32::GRAY)
        } else {
            (format!("Chrome: connected ({})", ids.len()), OK_GREEN)
        };
        // Runs sent to a Chrome that went away will never report back
        let lost: Vec<String> = self.pending_runs.iter().filter(|(_, (_, c))| !ids.contains(c)).map(|(k, _)| k.clone()).collect();
        for id in lost {
            if let Some((label, _)) = self.pending_runs.remove(&id) {
                self.notifier.log(format!("FAILED: {label}: Chrome disconnected before reporting a result."));
            }
        }
        self.broadcast_state();
    }

    /// After a push, editor tabs still show the old code; ask every Chrome to reload them.
    fn refresh_editor_tabs(&mut self, script_id: &str) {
        if let Some(bridge) = &self.bridge {
            bridge.broadcast(&json!({"type": "refresh", "scriptId": script_id}));
        }
    }

    fn on_bridge_message(&mut self, ctx: &egui::Context, msg: &Value) {
        if msg["type"] == "refreshed" {
            let count = msg["count"].as_u64().unwrap_or(0);
            if count > 0 {
                let script_id = msg["scriptId"].as_str().unwrap_or("");
                let name = self.projects.iter().find(|p| p.id == script_id).map(|p| util::format_name_from_path(&p.path));
                let name = name.unwrap_or_else(|| script_id.to_string());
                let tabs = if count == 1 { "tab" } else { "tabs" };
                self.notifier.log(format!("[{name}] Reloaded {count} editor {tabs} in Chrome"));
            }
            return;
        }
        let id = msg["id"].as_str().unwrap_or("");
        let Some((label, _)) = self.pending_runs.get(id).cloned() else { return };
        let text = |key: &str| msg[key].as_str().unwrap_or("").to_string();

        match msg["type"].as_str() {
            Some("progress") => match msg["stage"].as_str().unwrap_or("") {
                "needs_attention" => {
                    let detail = Some(text("message")).filter(|m| !m.is_empty()).unwrap_or("A dialog is waiting in the editor.".into());
                    self.notifier.log(format!("[{label}] Waiting for your confirmation in Chrome: {detail}"));
                    ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(UserAttentionType::Critical));
                    let body = format!(
                        "{label} needs your confirmation in Chrome (e.g. authorizing the script).\n\n{detail}\n\n\
                         The run continues once you confirm there."
                    );
                    if let Some(bridge) = &self.bridge {
                        bridge.broadcast_to_peers(&json!({"type": "notice", "title": "Confirm in Chrome", "body": body}));
                    }
                    self.messages.push_back(("Confirm in Chrome".into(), body));
                }
                "needs_file" => {
                    let detail = text("message");
                    self.notifier.log(format!("[{label}] {detail}"));
                    ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(UserAttentionType::Critical));
                }
                stage => {
                    let text = match stage {
                        "tab_opened" => "Opened the editor tab",
                        "reloading" => "Reloading the editor tab",
                        "selecting" => "Selecting the function",
                        "started" => "Execution started",
                        other => other,
                    };
                    self.notifier.log(format!("[{label}] {text}"));
                }
            },
            Some("result") => {
                self.pending_runs.remove(id);
                for row in msg["logs"].as_array().into_iter().flatten() {
                    let field = |k: &str| row[k].as_str().unwrap_or("").to_string();
                    self.notifier.log(format!("    {}  {}  {}", field("time"), field("level"), field("message")));
                }
                let status = text("status");
                if status == "completed" {
                    self.notifier.log(format!("SUCCESS: {label} completed."));
                } else {
                    let reason = match status.as_str() {
                        "no_tab" => "the project isn't open in Chrome",
                        "busy" => "another function is still running in that tab",
                        "editor_not_loaded" => "the editor didn't load",
                        "function_not_found" => "function not found in the editor",
                        "timeout" => "no result after 7 minutes",
                        "finished" => "finished, but completion wasn't confirmed by the log",
                        other => other,
                    };
                    let detail = text("message");
                    let detail = if detail.is_empty() { String::new() } else { format!(" - {detail}") };
                    self.notifier.log(format!("FAILED: {label}: {reason}{detail}"));
                }
            }
            _ => {}
        }
    }

    // ---- small modals -------------------------------------------------------------------------------

    fn delete_confirm_ui(&mut self, ctx: &egui::Context) {
        let Some(index) = self.delete_confirm else { return };
        let mut answer = None;
        Modal::new(Id::unique("delete_confirm")).show(ctx, |ui| {
            ui.heading("Confirm");
            ui.label(format!("Delete \"{}\" from the list?", util::format_name_from_path(&self.projects[index].path)));
            ui.label(RichText::new("The project folder on disk is not touched.").weak().small());
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if colored_button(ui, "Delete", RED, 70.0).clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });
        if let Some(yes) = answer {
            self.delete_confirm = None;
            if yes {
                self.projects.remove(index);
                // self.checked.remove(index);
                self.save_projects();
            }
        }
    }

    /// A clasp push prompt shown as a dialog; the answer is sent back by re-running clasp.
    fn push_prompt_ui(&mut self, ctx: &egui::Context) {
        let Some((job, prompt)) = &self.push_prompt else { return };
        let prompt = *prompt;
        // (primary button, its color, secondary button)
        let (yes, yes_color, no) = match prompt {
            clasp::PushPrompt::ManifestOverwrite => ("Push & Overwrite", ORANGE, "Skip Push"),
            clasp::PushPrompt::Login => ("Login", BLUE, "Cancel"),
            clasp::PushPrompt::EnableApi => ("Retry Push", ORANGE, "Cancel"),
        };
        let mut answer = None;
        let response = Modal::new(Id::unique("push_prompt")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.heading(prompt.title());
            ui.label(RichText::new(&job.name).strong());
            ui.add_space(4.0);
            ui.label(prompt.question());
            if prompt == clasp::PushPrompt::EnableApi {
                if ui.link(clasp::APPS_SCRIPT_SETTINGS_URL).clicked() {
                    open_url(clasp::APPS_SCRIPT_SETTINGS_URL);
                }
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(colored(yes, yes_color).min_size(Vec2::new(90.0, 24.0))).clicked() {
                    answer = Some(true);
                }
                if ui.add(egui::Button::new(no).min_size(Vec2::new(70.0, 24.0))).clicked() {
                    answer = Some(false);
                }
            });
        });
        if response.should_close() && answer.is_none() {
            answer = Some(false);
        }
        let Some(yes) = answer else { return };
        self.resolve_push_prompt(yes);
    }

    fn resolve_push_prompt(&mut self, yes: bool) {
        let Some((job, prompt)) = self.push_prompt.take() else { return };
        if let Some(bridge) = &self.bridge {
            bridge.broadcast_to_peers(&json!({"type": "push_prompt_cleared"}));
        }
        let n = self.notifier.clone();
        if !yes {
            n.log(format!("Push of {} skipped by user.", job.name));
            return;
        }
        match prompt {
            clasp::PushPrompt::ManifestOverwrite => spawn_push(n, job, true),
            clasp::PushPrompt::EnableApi => spawn_push(n, job, false),
            clasp::PushPrompt::Login => {
                thread::spawn(move || {
                    n.log("> clasp login (finish the Google sign-in in your browser)...");
                    if run_logged(&n, "clasp login", None) {
                        n.log("Logged in. Retrying push...");
                        push_blocking(&n, job, false);
                    } else {
                        n.log("FAILED: clasp login did not complete.");
                    }
                });
            }
        }
    }

    fn message_ui(&mut self, ctx: &egui::Context) {
        let Some((title, body)) = self.messages.front() else { return };
        let mut ok = false;
        let response = Modal::new(Id::unique("message")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.heading(title.as_str());
            ui.add_space(4.0);
            ui.label(body.as_str());
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ok = ui.add(egui::Button::new("OK").min_size(Vec2::new(70.0, 24.0))).clicked();
            });
        });
        if ok || response.should_close() {
            self.messages.pop_front();
        }
    }
}

impl eframe::App for AspmApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain_events(&ctx);
        if (self.settings.auto_archive_enabled || self.settings.auto_delete_archived_enabled)
            && self.last_archive_check.elapsed() >= ARCHIVE_CHECK_INTERVAL
        {
            self.purge_expired_archived();
            self.schedule_auto_archive_check();
        }

        egui::Panel::bottom("log").resizable(true).default_size(190.0).min_size(80.0).show(ui, |ui| self.log_view(ui));
        egui::Panel::bottom("controls").show(ui, |ui| self.controls(ui));
        egui::CentralPanel::default().show(ui, |ui| self.project_list(ui));

        self.project_dialog_ui(&ctx);
        self.settings_dialog_ui(&ctx);
        self.run_dialog_ui(&ctx);
        self.delete_confirm_ui(&ctx);
        self.push_prompt_ui(&ctx);
        self.message_ui(&ctx); // last, so messages sit on top of other dialogs
    }
}

// ---- helpers -----------------------------------------------------------------------------------------

/// Removes archived (non-pinned) projects that have remained in the archive list strictly longer than `max_days`.
/// Legacy archived projects lacking `archived_at` are seeded with `now` rather than deleted immediately.
fn purge_expired_archived_projects(projects: &mut Vec<Project>, now: i64, max_days: u32) -> (Vec<String>, bool) {
    if max_days == 0 {
        return (Vec::new(), false);
    }
    let mut removed_names = Vec::new();
    let mut changed = false;
    projects.retain_mut(|p| {
        if !p.archived || p.pinned {
            return true;
        }
        match p.archived_at {
            Some(ts) if util::is_stale(ts, now, max_days) => {
                removed_names.push(util::format_name_from_path(&p.path));
                changed = true;
                false
            }
            Some(_) => true,
            None => {
                p.archived_at = Some(now);
                changed = true;
                true
            }
        }
    });
    (removed_names, changed)
}

fn colored(text: &str, fill: Color32) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(fill)
}

fn colored_button(ui: &mut egui::Ui, text: &str, fill: Color32, width: f32) -> egui::Response {
    ui.add(colored(text, fill).min_size(Vec2::new(width, 24.0)))
}

fn suggested_project_path(title: &str, version: &str) -> String {
    if title.trim().is_empty() {
        return String::new();
    }
    let mut folder = util::to_kebab_case(title);
    if !version.is_empty() && version != "latest" {
        folder.push_str(&format!("-v{version}"));
    }
    Path::new(DEFAULT_DIR).join(folder).to_string_lossy().into_owned()
}

fn log_tail(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn update_path(d: &mut ProjectDialog) {
    let suggested = suggested_project_path(&d.title, &d.version);
    if !suggested.is_empty() {
        d.path = suggested;
    }
}

/// Version descriptions as one bullet per sentence.
fn describe(raw: Option<&String>) -> String {
    let raw = raw.map(String::as_str).unwrap_or("Latest version from Google Apps Script");
    let sentences: Vec<String> = raw.split('.').map(str::trim).filter(|s| !s.is_empty()).map(|s| format!("• {s}.")).collect();
    if sentences.is_empty() { raw.to_string() } else { sentences.join("\n") }
}

fn rand_u32() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    h.finish() as u32
}

fn spawn_push(n: Notifier, job: PushJob, force: bool) {
    thread::spawn(move || push_blocking(&n, job, force));
}

/// Runs `clasp push`; if clasp hit a prompt it can't ask without a terminal, hands it to the UI.
fn push_blocking(n: &Notifier, job: PushJob, force: bool) {
    let name = &job.name;
    n.log(format!("
> Pushing {name}...{}", if force { " (--force)" } else { "" }));
    let command = if force { "clasp push --force" } else { "clasp push" };
    let (ok, output) = match clasp::run(command, Some(&job.path)) {
        Ok(out) => {
            let stdout = clasp::clean_text(&out.stdout);
            let stderr = clasp::clean_text(&out.stderr);
            for text in [&stdout, &stderr] {
                if !text.is_empty() {
                    n.log(text);
                }
            }
            (out.success, format!("{stdout}
{stderr}"))
        }
        Err(e) => {
            n.log(format!("Process Exception: {e}"));
            n.log(format!("FAILED: {name} push failed. Check log above."));
            return;
        }
    };
    // A prompt can't apply again once its answer was given (--force), so don't loop on it.
    match clasp::PushPrompt::detect(&output).filter(|p| !(force && *p == clasp::PushPrompt::ManifestOverwrite)) {
        Some(prompt) => {
            n.log(format!("WAITING: {name} needs your answer ({}).", prompt.title()));
            n.send(AppEvent::PushPrompt(job, prompt));
        }
        None if ok => {
            n.log(format!("SUCCESS: {name} pushed."));
            n.send(AppEvent::Pushed { script_id: job.script_id });
        }
        None => n.log(format!("FAILED: {name} push failed. Check log above.")),
    }
}

fn open_url(url: &str) {
    let _ = std::process::Command::new("explorer").arg(url).spawn();
}

/// Runs a clasp command, logs its output, and reports success.
fn run_logged(n: &Notifier, command: &str, cwd: Option<&Path>) -> bool {
    match clasp::run(command, cwd) {
        Ok(out) => {
            let stdout = clasp::clean_text(&out.stdout);
            let stderr = clasp::clean_text(&out.stderr);
            if !stdout.is_empty() {
                n.log(&stdout);
            }
            if !stderr.is_empty() {
                n.log(&stderr);
            }
            // clasp sometimes exits 0 on failure; "already exists" means the clean clone failed
            !format!("{stdout}{stderr}").to_lowercase().contains("already exists") && out.success
        }
        Err(e) => {
            n.log(format!("Process Exception: {e}"));
            false
        }
    }
}

fn clone_projects(projects: &[Project], preserved: &[String], n: &Notifier) {
    n.log("=== Starting Automation ===");

    // Stray .clasp.json files in these places make clasp clone into the wrong folder
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    for conflict in [format!(r"{home}\.clasp.json"), r"D:\.clasp.json".into(), r"C:\.clasp.json".into()] {
        if Path::new(&conflict).exists() {
            n.log(format!("Removing conflict file: {conflict}"));
            let _ = std::fs::remove_file(&conflict);
        }
    }

    for project in projects {
        let path = PathBuf::from(project.path.trim_end_matches(['\\', '/']));
        let name = util::format_name_from_path(&project.path);
        let version_str = if project.version != "latest" { format!(" (v{})", project.version) } else { String::new() };
        n.log(format!("\n> Processing {name}{version_str}..."));

        // 1. Make sure the folder exists
        if let Err(e) = std::fs::create_dir_all(&path) {
            n.log(format!("FAILED to create directory: {e}"));
            continue;
        }

        // 2. Clean everything except the preserved files/folders
        n.log(format!("Cleaning: {}", path.display()));
        match clean::clean_project_folder(&path, preserved) {
            Ok((kept, failed)) => {
                if !kept.is_empty() {
                    n.log(format!("Kept: {}", kept.join(", ")));
                }
                for (file, error) in failed {
                    n.log(format!("Could not delete {file}: {error}"));
                }
            }
            Err(e) => {
                n.log(format!("FAILED to clean folder: {e}"));
                continue;
            }
        }

        // 3. Clone with the folder as working directory
        n.log("Cloning from Google...");
        let mut args = format!("\"{}\"", project.id);
        if project.version != "latest" {
            args.push_str(&format!(" {}", project.version));
        }
        if run_logged(n, &format!("clasp clone {args} --rootDir ."), Some(&path)) {
            n.log(format!("SUCCESS: {name} updated."));
        } else {
            n.log(format!("FAILED: {name} clone failed. Check log above."));
        }
    }
    n.log("\n=== Finished ===");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purge_expired_archived_respects_duration_pins_and_legacy_seed() {
        let now = 10_000_000;
        let day = util::SECS_PER_DAY;
        let mk = |name: &str, archived: bool, pinned: bool, archived_at: Option<i64>| Project {
            id: name.into(),
            path: format!(r"D:\p\{name}"),
            version: "latest".into(),
            archived,
            archived_at,
            pinned,
            last_touched: Some(now - 60 * day),
        };
        let mut projects = vec![
            mk("active-old", false, false, None),
            mk("pinned-corrupt", true, true, Some(now - 90 * day)),
            mk("archived-fresh", true, false, Some(now - 10 * day)),
            mk("archived-exact", true, false, Some(now - 30 * day)),
            mk("archived-expired", true, false, Some(now - 30 * day - 1)),
            mk("archived-legacy", true, false, None),
        ];

        let (removed, changed) = purge_expired_archived_projects(&mut projects, now, 30);
        assert!(changed);
        assert_eq!(removed, vec!["Archived Expired"]);
        let remaining: Vec<&str> = projects.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(remaining, vec!["active-old", "pinned-corrupt", "archived-fresh", "archived-exact", "archived-legacy"]);
        // Legacy archived item was seeded with `now`
        assert_eq!(projects.last().unwrap().archived_at, Some(now));

        // 0 disables purging
        let (removed0, changed0) = purge_expired_archived_projects(&mut projects, now + 100 * day, 0);
        assert!(removed0.is_empty());
        assert!(!changed0);
    }

    /// Real clasp: needs `clasp login`. cargo test live_clone -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_clone() {
        let id = "1aDGVzaDWg3eoh6pKUR1LKwPTsldeppQjCLM6mZjjTkImDaCkwrSu3oIy"; // Spreadsheet's Cell Manipulation
        let scripts = clasp::list_scripts().expect("clasp list");
        assert!(scripts.iter().any(|s| s.id == id), "{} scripts, test project missing", scripts.len());
        let versions = clasp::versions(id);
        assert_eq!(versions.list[0], "latest");
        println!("{} scripts, versions {:?}", scripts.len(), versions.list);

        let dir = std::env::temp_dir().join(format!("aspm-live-{}", std::process::id())).join("cell-manipulation");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        std::fs::create_dir_all(dir.join(".idea")).unwrap();
        for f in ["tsconfig.json", "stale.js", ".idea/workspace.xml"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }

        let (tx, rx) = mpsc::channel();
        let n = Notifier { tx, ctx: egui::Context::default() };
        let project = Project {
            id: id.into(),
            path: dir.to_string_lossy().into_owned(),
            version: "latest".into(),
            archived: false,
            archived_at: None,
            pinned: false,
            last_touched: None,
        };
        clone_projects(&[project], &config::DEFAULT_PRESERVED.map(String::from), &n);

        let log: String = rx.try_iter().filter_map(|e| if let AppEvent::Log(l) = e { Some(l) } else { None }).collect();
        print!("{log}");
        assert!(log.contains("SUCCESS: Cell Manipulation updated."), "clone failed");
        assert!(log.contains("Kept: .idea, tsconfig.json"));
        assert!(!dir.join("stale.js").exists());
        for f in [".clasp.json", "appsscript.json", "Edit.js", "tsconfig.json", ".idea/workspace.xml"] {
            assert!(dir.join(f).exists(), "{f} missing");
        }
        let functions = util::list_local_functions(&dir);
        assert!(functions.iter().any(|(n, f)| n == "tambahCustomer" && f == "Edit"), "{functions:?}");
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
