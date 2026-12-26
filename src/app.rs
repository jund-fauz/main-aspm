//! The main window and its dialogs, built declaratively on WinUI 3 via `windows-reactor`.

use crate::bridge::{self, Bridge, BridgeEvent};
use crate::config::{
    self, DEFAULT_ARCHIVE_DELETE_DAYS, DEFAULT_AUTO_ARCHIVE_DAYS, DEFAULT_PRESERVED, Project,
    Settings,
};
use crate::util::{self, Script};
use crate::{clasp, claspignore, clean, compat, recycle, single_instance, sync};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows_reactor::*;

const ARCHIVE_CHECK_INTERVAL: Duration = Duration::from_secs(3600);
const BG_POLL_TIMEOUT: Duration = Duration::from_millis(250);
/// How often the pump looks for newly installed or removed IDEs.
const IDE_CHECK_INTERVAL: Duration = Duration::from_secs(5);

const BLUE: Color = Color::rgb(0x29, 0x80, 0xb9);
const BLUE_HOVER: Color = Color::rgb(0x34, 0x98, 0xdb);
const BLUE_PRESS: Color = Color::rgb(0x1f, 0x66, 0x94);

const GREEN: Color = Color::rgb(0x27, 0xae, 0x60);
const GREEN_HOVER: Color = Color::rgb(0x2e, 0xcc, 0x71);
const GREEN_PRESS: Color = Color::rgb(0x1e, 0x84, 0x49);

const RED: Color = Color::rgb(0xc0, 0x39, 0x2b);
const RED_HOVER: Color = Color::rgb(0xe7, 0x4c, 0x3c);
const RED_PRESS: Color = Color::rgb(0x96, 0x2d, 0x22);

const ORANGE: Color = Color::rgb(0xd6, 0x89, 0x10);
const ORANGE_HOVER: Color = Color::rgb(0xf3, 0x9c, 0x12);
const ORANGE_PRESS: Color = Color::rgb(0xb9, 0x77, 0x0e);

const PURPLE: Color = Color::rgb(0x8e, 0x44, 0xad);
const PURPLE_HOVER: Color = Color::rgb(0x9b, 0x59, 0xb6);
const PURPLE_PRESS: Color = Color::rgb(0x70, 0x36, 0x88);

const IDE_BLUE: Color = Color::rgb(0x08, 0x7c, 0xfa);
const IDE_BLUE_HOVER: Color = Color::rgb(0x2d, 0x92, 0xff);
const IDE_BLUE_PRESS: Color = Color::rgb(0x06, 0x62, 0xc7);

const TEAL: Color = Color::rgb(0x16, 0xa0, 0x85);
const TEAL_HOVER: Color = Color::rgb(0x1a, 0xbc, 0x9c);
const TEAL_PRESS: Color = Color::rgb(0x11, 0x7a, 0x65);

const OK_GREEN: Color = Color::rgb(0x27, 0xae, 0x60);
const STATUS_GRAY: Color = Color::rgb(0x70, 0x70, 0x70);
const WHITE: Color = Color::rgb(0xff, 0xff, 0xff);

pub(crate) enum BgEvent {
    App(AppEvent),
    Bridge(BridgeEvent),
}

pub(crate) enum AppEvent {
    Log(String),
    Message(String, String),
    CloneFinished(String), // project path
    /// "Also delete folder on disk" finished; the project leaves the list only if it worked
    FolderDeleted { project: Project, result: Result<(), String> },
    Pushed { script_id: String, path: String, then_run: Option<PendingRun> },
    PushPrompt(PushQuestion),
    Setup(clasp::Setup),
    ClaspInstalled(&'static str, bool),
    ClaspLoggedIn(bool),
    Fetched { generation: u64, title: String, versions: clasp::Versions },
    Searched { generation: u64, result: Result<Vec<Script>, String> },
    PeerFetched {
        peer_id: u64,
        req_id: String,
        script_id: String,
        title: String,
        versions: clasp::Versions,
    },
    PeerSearched { peer_id: u64, req_id: String, result: Result<Vec<Script>, String> },
    AutoArchiveChecked {
        generation: u64,
        now: i64,
        updates: Vec<(String, String, util::InactivityStatus)>,
    },
    /// Pull or Push needs a decision (local changes / newer remote code)
    SyncPrompt(SyncPrompt),
    DiffLoaded { generation: u64, result: Result<DiffReport, String> },
    PeerDiff { peer_id: u64, req_id: String, result: Result<DiffReport, String> },
    /// The answer to a peer's command that ran in a thread
    PeerAnswer { peer_id: u64, payload: Value },
    /// The outcome of a sync operation, shown in the Diff dialog when it is open for the project
    SyncNotice { path: String, title: String, text: String, from_peer: bool },
    /// A run whose push didn't happen (conflicts, skipped or cancelled): runs the code already on Google
    RunWithoutPush(PendingRun),
}

/// Git-like operations on a project folder (see `sync.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SyncOp {
    Merge,
    Stash,
    StashPop,
    StashDrop,
    Discard,
    /// Undo the unfinished Merge or Stash Pop (`git merge --abort`)
    AbortMerge,
    /// Resolve a conflicted file with one whole side (`git checkout --ours/--theirs`)
    UseLocal(String),
    UseRemote(String),
}

impl SyncOp {
    /// From a peer command; `path` is the conflicted file for use_local / use_remote.
    fn from_cmd(cmd: &str, file: &str) -> Option<Self> {
        match cmd {
            "merge" => Some(Self::Merge),
            "stash" => Some(Self::Stash),
            "stash_pop" => Some(Self::StashPop),
            "stash_drop" => Some(Self::StashDrop),
            "discard" => Some(Self::Discard),
            "abort_merge" => Some(Self::AbortMerge),
            "use_local" if !file.is_empty() => Some(Self::UseLocal(file.into())),
            "use_remote" if !file.is_empty() => Some(Self::UseRemote(file.into())),
            _ => None,
        }
    }

    fn busy_label(&self) -> &'static str {
        match self {
            Self::Merge | Self::AbortMerge | Self::UseLocal(_) | Self::UseRemote(_) => "Merging...",
            Self::Stash | Self::StashPop | Self::StashDrop => "Stashing...",
            Self::Discard => "Discarding...",
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Merge | Self::UseLocal(_) | Self::UseRemote(_) => "Merge",
            Self::AbortMerge => "Abort Merge",
            Self::Stash | Self::StashPop | Self::StashDrop => "Stash",
            Self::Discard => "Discard",
        }
    }
}

/// What Pull does with local changes it would overwrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PullMode {
    /// Ask first when there are local changes since the last sync
    Check,
    /// Overwrite them
    Discard,
    /// Stash them, then pull
    Stash,
}

/// A push that waits for the user's answer to something clasp asked.
#[derive(Clone)]
pub(crate) struct PushQuestion {
    job: PushJob,
    prompt: clasp::PushPrompt,
    /// What differs in appsscript.json (ManifestOverwrite only; None when Google couldn't be read)
    manifest: Option<sync::ManifestDiff>,
}

impl PushQuestion {
    fn text(&self) -> String {
        match (&self.manifest, self.prompt) {
            (Some(m), clasp::PushPrompt::ManifestOverwrite) => format!(
                "appsscript.json is different in local and on Google.\n\
                 Push & Overwrite replaces the one on Google. Use Google's & Push replaces your local one first.\n\n{}",
                manifest_summary(m)
            ),
            (None, clasp::PushPrompt::ManifestOverwrite) => format!(
                "{}\n\nThe version on Google could not be read, so the differences can't be shown.",
                self.prompt.question()
            ),
            _ => self.prompt.question().to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PushAnswer {
    Yes,
    /// Take Google's appsscript.json into the local project, then push
    UseRemoteManifest,
    No,
}

/// The settings that differ, for a question's text (also shown by plugins without a diff view).
fn manifest_summary(m: &sync::ManifestDiff) -> String {
    let who = match (m.file.local, m.file.remote) {
        (Some(_), Some(_)) => " (changed on both sides since the last sync)",
        (Some(_), None) => " (changed only in local since the last sync)",
        (None, Some(_)) => " (changed only on Google since the last sync)",
        (None, None) => "",
    };
    if !m.valid_json {
        format!("appsscript.json differs{who}, but one side is not valid JSON.")
    } else if m.changes.is_empty() {
        "Only the formatting of appsscript.json differs; every setting is the same.".into()
    } else {
        format!("Differences in appsscript.json{who}:\n{}", list_preview(&m.changes, 12))
    }
}

/// The three texts the plugin's diff viewer needs, or null.
fn manifest_payload(m: Option<&sync::ManifestDiff>) -> Value {
    m.map_or(Value::Null, |m| {
        json!({
            "path": m.file.path,
            "localText": m.file.local_text,
            "remoteText": m.file.remote_text,
            "baseText": m.file.base_text,
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncPromptKind {
    /// Pull would overwrite local changes
    LocalChanges,
    /// Push would overwrite remote changes made since the last sync
    RemoteChanged,
}

/// A question about a Pull or Push, answered with Primary / Secondary / Cancel.
#[derive(Clone)]
pub(crate) struct SyncPrompt {
    kind: SyncPromptKind,
    project: Project,
    job: Option<PushJob>,
    files: Vec<String>,
    /// What differs in appsscript.json, when it is one of `files` (RemoteChanged only)
    manifest: Option<sync::ManifestDiff>,
}

impl SyncPrompt {
    fn title(&self) -> &'static str {
        match self.kind {
            SyncPromptKind::LocalChanges => "Local Changes",
            SyncPromptKind::RemoteChanged => "Remote Has Newer Changes",
        }
    }

    fn question(&self) -> String {
        let files = list_preview(&self.files, 12);
        match self.kind {
            SyncPromptKind::LocalChanges => format!(
                "These files changed locally since the last Pull/Push and would be overwritten:\n{files}\n\n\
                 Stash keeps them so you can bring them back with Diff > Stash Pop."
            ),
            SyncPromptKind::RemoteChanged => format!(
                "Someone changed these files on Google since your last Pull/Push:\n{files}\n\n\
                 Merge brings their changes into your local files first. Force Push overwrites them.{}",
                self.manifest.as_ref().map_or(String::new(), |m| format!("\n\n{}", manifest_summary(m)))
            ),
        }
    }

    fn buttons(&self) -> (&'static str, &'static str) {
        match self.kind {
            SyncPromptKind::LocalChanges => ("Stash & Pull", "Discard & Pull"),
            SyncPromptKind::RemoteChanged => ("Merge", "Force Push"),
        }
    }
}

/// Local vs remote files of one project, for the Diff dialog and the IDE plugin.
#[derive(Clone)]
pub(crate) struct DiffReport {
    has_base: bool,
    files: Vec<sync::FileDiff>,
    stash_count: usize,
    stash_label: Option<String>,
    /// An unfinished Merge/Stash Pop and its files that still have conflict markers
    merge: Option<(sync::MergeState, Vec<String>)>,
}

/// Cloneable handle for background threads to send events to the UI component.
#[derive(Clone)]
struct Notifier {
    tx: Sender<BgEvent>,
}

impl Notifier {
    fn send(&self, event: AppEvent) {
        let _ = self.tx.send(BgEvent::App(event));
    }
    fn log(&self, message: impl AsRef<str>) {
        self.send(AppEvent::Log(format!("{} {}\n", util::timestamp(), message.as_ref())));
    }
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

struct DeleteConfirm {
    index: usize,
    delete_folder: bool,
    /// Why the folder can't be deleted (disables the checkbox)
    blocked: Option<String>,
}

/// A run sent to Chrome that hasn't reported its result yet.
struct ActiveRun {
    label: String,
    client_id: u64,
    script_id: String,
    stopping: bool,
}

/// Function execution queued to run immediately after a `clasp push` succeeds.
#[derive(Clone)]
pub(crate) struct PendingRun {
    project: Project,
    name: String,
    file_hint: String,
    reload: bool,
}

/// One `clasp push` request, kept so it can be re-run after the user answers a prompt.
#[derive(Clone)]
pub(crate) struct PushJob {
    name: String,
    path: PathBuf,
    script_id: String,
    /// The project's version: the remote check only applies to "latest" (HEAD)
    version: String,
    /// Refuse to push over remote changes made since the last sync
    remote_check: bool,
    then_run: Option<PendingRun>,
}

impl PushJob {
    fn new(project: &Project, then_run: Option<PendingRun>) -> Self {
        Self {
            name: util::format_name_from_path(&project.path),
            path: PathBuf::from(&project.path),
            script_id: project.id.clone(),
            version: project.version.clone(),
            remote_check: true,
            then_run,
        }
    }
}

/// The Diff dialog: local vs remote for one project, plus the git-like actions.
struct DiffDialog {
    project: Project,
    generation: u64,
    loading: bool,
    report: Option<DiffReport>,
    error: Option<String>,
    notice: Option<String>,
    selected: usize,
}

struct SettingsDialog {
    preserved: Vec<String>,
    new_entry: String,
    entry_error: Option<String>,
    auto_archive_enabled: bool,
    auto_archive_days: String,
    auto_delete_archived_enabled: bool,
    auto_delete_archived_days: String,
    project_dir: String,
}

/// First-run steps that get clasp installed and logged in.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Onboarding {
    NeedRuntime, // neither Node.js nor Bun
    Checking,
    InstallingRuntime(clasp::Runtime),
    NeedClasp(&'static str), // install command
    Installing(&'static str),
    NeedLogin,
    LoggingIn,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ActiveModal {
    None,
    Message,
    Onboarding,
    PushPrompt,
    SyncPrompt,
    DeleteConfirm,
    CloneConflict,
    SearchMatch,
    Project,
    Settings,
    Run,
    Diff,
}

pub(crate) enum Msg {
    BgBatch(Vec<BgEvent>),
    ArchiveCheckTick,
    PumpStopped,
    ColorSchemeChanged(ColorScheme),

    // Main window
    OpenAddProject,
    OpenSettings,
    ClearLog,
    SetPinnedExpanded(bool),
    SetArchivedExpanded(bool),

    // Per-row actions
    PullProject(usize),
    OpenDiff(usize),
    ArchiveProject(usize),
    RestoreProject(usize),
    RequestDeleteProject(usize),
    EditProject(usize),
    PushProject(usize),
    OpenRunProject(usize),
    StopProject(usize),
    OpenInIde(usize, String),
    IdesChanged(Vec<compat::Ide>),
    TogglePin(usize),

    // Project dialog
    ProjectInputChanged(String),
    ProjectFetchInfo,
    ProjectTitleChanged(String),
    ProjectVersionSelected(Option<usize>),
    ProjectPathChanged(String),
    ProjectDialogClosed(ContentDialogResult),

    // Title search match dialog
    SearchMatchSelected(Option<usize>),
    SearchMatchClosed(ContentDialogResult),

    // Settings dialog
    SettingsEntryChanged(String),
    SettingsEntryAdd,
    SettingsEntryRemove(String),
    SettingsAutoArchiveToggled(bool),
    SettingsAutoArchiveDaysChanged(String),
    SettingsAutoDeleteToggled(bool),
    SettingsAutoDeleteDaysChanged(String),
    SettingsProjectDirChanged(String),
    SettingsResetDefault,
    SettingsDialogClosed(ContentDialogResult),

    // Run dialog
    RunNameChanged(String),
    RunFunctionPicked(Option<usize>),
    RunReloadToggled(bool),
    RunDialogClosed(ContentDialogResult),

    // Diff dialog
    DiffRefresh,
    DiffFileSelected(Option<usize>),
    DiffOp(SyncOp),
    DiffDialogClosed(ContentDialogResult),

    // Small modals
    DeleteFolderToggled(bool),
    DeleteConfirmClosed(ContentDialogResult),
    CloneConflictClosed(ContentDialogResult),
    PushPromptClosed(ContentDialogResult),
    PushPromptOpenUrl,
    SyncPromptClosed(ContentDialogResult),
    MessageClosed,

    // Onboarding (clasp setup)
    OnboardingClosed(ContentDialogResult),
    OnboardingOpenUrl(&'static str),
    OnboardingRecheck,
}

pub(crate) struct AspmApp {
    projects: Vec<Project>,
    settings: Settings,
    log: String,
    notifier: Notifier,
    bg_rx: Arc<Mutex<Receiver<BgEvent>>>,
    bridge: Option<Bridge>,
    bridge_status: (String, Color),
    chrome_clients: usize,
    pending_runs: HashMap<String, ActiveRun>, // request id -> run in progress
    cloning: HashSet<String>,                     // paths of projects being pulled (or merged, stashed...)
    busy_label: HashMap<String, &'static str>,    // row label while a project is busy
    generation: u64,
    archive_generation: u64,
    last_archive_check: Instant,
    color_scheme: ColorScheme,
    pinned_expanded: bool,
    archived_expanded: bool,
    /// Bumped whenever a dialog closes, so every ContentDialog is rebuilt (see `dialogs_view`)
    dialog_serial: u64,
    project_dialog: Option<ProjectDialog>,
    settings_dialog: Option<SettingsDialog>,
    run_dialog: Option<RunDialog>,
    delete_confirm: Option<DeleteConfirm>,
    clone_conflicts: VecDeque<CloneConflict>, // clones waiting for an answer about stray files
    push_prompt: Option<PushQuestion>,
    sync_prompt: Option<SyncPrompt>,
    diff_dialog: Option<DiffDialog>,
    diff_generation: u64,
    /// Outdated plugin/extension versions already warned about this run ("plugin:1.7.0")
    version_warnings: HashSet<String>,
    messages: VecDeque<(String, String)>,
    onboarding: Option<Onboarding>,
    /// IDEs found on this computer, offered by "Open on IDE"
    ides: Vec<compat::Ide>,
}

/// Absolute path of `aspm.ico` for the window icon: next to the exe (MSIX layout), else the source
/// tree (`cargo run`). `None` if neither exists.
fn window_icon_path() -> Option<&'static str> {
    static PATH: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *PATH.get_or_init(|| {
        let beside_exe = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("aspm.ico")));
        let source = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/aspm.ico"));
        beside_exe
            .into_iter()
            .chain([source])
            .find(|path| path.is_file())
            .map(|path| &*Box::leak(path.to_string_lossy().into_owned().into_boxed_str()))
    })
}

impl Component for AspmApp {
    type Input = ();
    type Message = Msg;

    fn create(_input: &(), context: &ComponentContext<Self>) -> Self {
        let (bg_tx, bg_rx) = mpsc::channel::<BgEvent>();
        let notifier = Notifier { tx: bg_tx.clone() };
        let (bridge_tx, bridge_rx) = mpsc::channel::<BridgeEvent>();

        // Forward BridgeEvent into the unified background event channel.
        let bridge_forward_tx = bg_tx;
        thread::spawn(move || {
            while let Ok(ev) = bridge_rx.recv() {
                if bridge_forward_tx.send(BgEvent::Bridge(ev)).is_err() {
                    break;
                }
            }
        });

        let mut projects = config::load_projects();
        for p in &mut projects {
            if p.pinned && p.archived {
                p.archived = false;
                p.archived_at = None;
            }
        }

        let mut app = Self {
            projects,
            settings: config::load_settings(),
            log: String::new(),
            notifier,
            bg_rx: Arc::new(Mutex::new(bg_rx)),
            bridge: None,
            bridge_status: ("Chrome: not connected".into(), STATUS_GRAY),
            chrome_clients: 0,
            pending_runs: HashMap::new(),
            cloning: HashSet::new(),
            busy_label: HashMap::new(),
            generation: 0,
            archive_generation: 0,
            last_archive_check: Instant::now(),
            color_scheme: ColorScheme::Light,
            pinned_expanded: true,
            archived_expanded: false,
            dialog_serial: 0,
            project_dialog: None,
            settings_dialog: None,
            run_dialog: None,
            delete_confirm: None,
            clone_conflicts: VecDeque::new(),
            push_prompt: None,
            sync_prompt: None,
            diff_dialog: None,
            diff_generation: 0,
            version_warnings: HashSet::new(),
            messages: VecDeque::new(),
            onboarding: None,
            ides: util::installed_ides(),
        };

        // Local server for the ASPM Bridge Chrome extension
        match Bridge::start(bridge::PORT, bridge_tx, || {}) {
            Ok(bridge) => app.bridge = Some(bridge),
            Err(e) => {
                app.bridge_status = (format!("Chrome bridge off (port {} busy)", bridge::PORT), RED);
                app.notifier
                    .log(format!("Could not start Chrome bridge on port {}: {e}", bridge::PORT));
            }
        }

        spawn_setup_check(app.notifier.clone());
        app.purge_expired_archived();
        app.schedule_auto_archive_check();
        app.spawn_bg_pump(context);
        app
    }

    fn update(&mut self, message: Msg, context: &ComponentContext<Self>) {
        if matches!(
            message,
            Msg::ProjectDialogClosed(_)
                | Msg::SearchMatchClosed(_)
                | Msg::SettingsDialogClosed(_)
                | Msg::RunDialogClosed(_)
                | Msg::DiffDialogClosed(_)
                | Msg::DeleteConfirmClosed(_)
                | Msg::CloneConflictClosed(_)
                | Msg::PushPromptClosed(_)
                | Msg::SyncPromptClosed(_)
                | Msg::MessageClosed
                | Msg::OnboardingClosed(_)
        ) {
            self.dialog_serial += 1;
        }
        match message {
            Msg::BgBatch(batch) => {
                for ev in batch {
                    match ev {
                        BgEvent::App(app_ev) => self.handle_app_event(app_ev),
                        BgEvent::Bridge(bridge_ev) => self.handle_bridge_event(bridge_ev),
                    }
                }
                self.spawn_bg_pump(context);
            }
            Msg::ArchiveCheckTick => {
                if (self.settings.auto_archive_enabled || self.settings.auto_delete_archived_enabled)
                    && self.last_archive_check.elapsed() >= ARCHIVE_CHECK_INTERVAL
                {
                    self.purge_expired_archived();
                    self.schedule_auto_archive_check();
                }
                self.spawn_bg_pump(context);
            }
            Msg::PumpStopped => {}
            Msg::ColorSchemeChanged(scheme) => self.color_scheme = scheme,

            Msg::OpenAddProject => self.open_project_dialog(None),
            Msg::OpenSettings => {
                self.settings_dialog = Some(SettingsDialog {
                    preserved: self.settings.preserved.clone(),
                    new_entry: String::new(),
                    entry_error: None,
                    auto_archive_enabled: self.settings.auto_archive_enabled,
                    auto_archive_days: self.settings.auto_archive_days.max(1).to_string(),
                    auto_delete_archived_enabled: self.settings.auto_delete_archived_enabled,
                    auto_delete_archived_days: self
                        .settings
                        .auto_delete_archived_days
                        .max(1)
                        .to_string(),
                    project_dir: self.settings.project_dir().to_string_lossy().into_owned(),
                });
            }
            Msg::ClearLog => self.log.clear(),
            Msg::SetPinnedExpanded(expanded) => self.pinned_expanded = expanded,
            Msg::SetArchivedExpanded(expanded) => self.archived_expanded = expanded,

            Msg::PullProject(i) => {
                if i < self.projects.len() {
                    self.start_pull(i, PullMode::Check);
                }
            }
            Msg::OpenDiff(i) => {
                if let Some(project) = self.projects.get(i).cloned() {
                    self.open_diff_dialog(project);
                }
            }
            Msg::ArchiveProject(i) => {
                if i < self.projects.len() {
                    self.archive_project(i);
                }
            }
            Msg::RestoreProject(i) => {
                if i < self.projects.len() {
                    self.restore_project(i);
                }
            }
            Msg::RequestDeleteProject(i) => {
                if i < self.projects.len() {
                    self.delete_confirm = Some(DeleteConfirm {
                        index: i,
                        delete_folder: false,
                        blocked: self.folder_delete_blocked(i),
                    });
                }
            }
            Msg::EditProject(i) => {
                if i < self.projects.len() {
                    self.open_project_dialog(Some(i));
                }
            }
            Msg::PushProject(i) => {
                if i < self.projects.len() {
                    self.start_push(i);
                }
            }
            Msg::OpenRunProject(i) => {
                if i < self.projects.len() {
                    self.open_run_dialog(i);
                }
            }
            Msg::StopProject(i) => {
                if let Some(script_id) = self.projects.get(i).map(|p| p.id.clone()) {
                    if let Err(body) = self.stop_run(&script_id) {
                        self.messages.push_back(("Stop".into(), body));
                    }
                }
            }
            Msg::OpenInIde(i, name) => {
                let ide = util::IDES.into_iter().find(|ide| ide.name() == name);
                if let Some(ide) = ide.filter(|_| i < self.projects.len()) {
                    self.open_in_ide(i, ide);
                }
            }
            Msg::IdesChanged(ides) => {
                self.ides = ides;
                self.spawn_bg_pump(context);
            }
            Msg::TogglePin(i) => {
                if i < self.projects.len() {
                    self.toggle_pin(i);
                }
            }

            // Project dialog
            Msg::ProjectInputChanged(val) => {
                if let Some(d) = self.project_dialog.as_mut() {
                    d.input = val;
                }
            }
            Msg::ProjectFetchInfo => self.fetch_info(),
            Msg::ProjectTitleChanged(val) => {
                let dir = self.settings.project_dir();
                if let Some(d) = self.project_dialog.as_mut() {
                    d.title = val;
                    update_path(d, &dir);
                }
            }
            Msg::ProjectVersionSelected(idx) => {
                let dir = self.settings.project_dir();
                if let (Some(d), Some(idx)) = (self.project_dialog.as_mut(), idx) {
                    if let Some(v) = d.versions.get(idx).cloned() {
                        d.version = v;
                        update_path(d, &dir);
                    }
                }
            }
            Msg::ProjectPathChanged(val) => {
                if let Some(d) = self.project_dialog.as_mut() {
                    d.path = val;
                }
            }
            Msg::ProjectDialogClosed(result) => match result {
                ContentDialogResult::Primary => self.save_project(),
                _ => {
                    self.project_dialog = None;
                }
            },

            // Search match dialog
            Msg::SearchMatchSelected(idx) => {
                if let (Some(d), Some(idx)) = (self.project_dialog.as_mut(), idx) {
                    if idx < d.matches.len() {
                        d.picked = idx;
                    }
                }
            }
            Msg::SearchMatchClosed(result) => {
                let picked_script = if result == ContentDialogResult::Primary {
                    self.project_dialog.as_ref().and_then(|d| {
                        if d.matches.len() == 1 {
                            d.matches.first().cloned()
                        } else {
                            d.matches.get(d.picked).cloned()
                        }
                    })
                } else {
                    None
                };
                if let Some(script) = picked_script {
                    self.use_script(script);
                } else if let Some(d) = self.project_dialog.as_mut() {
                    d.matches.clear();
                }
            }

            // Settings dialog
            Msg::SettingsEntryChanged(val) => {
                if let Some(d) = self.settings_dialog.as_mut() {
                    if d.new_entry != val {
                        d.new_entry = val;
                        d.entry_error = None;
                    }
                }
            }
            Msg::SettingsEntryAdd => {
                if let Some(d) = self.settings_dialog.as_mut() {
                    match add_preserved_entry(&d.preserved, &d.new_entry) {
                        Ok(preserved) => {
                            d.preserved = preserved;
                            d.new_entry.clear();
                            d.entry_error = None;
                        }
                        Err(e) => d.entry_error = Some(e),
                    }
                }
            }
            Msg::SettingsEntryRemove(entry) => {
                if let Some(d) = self.settings_dialog.as_mut() {
                    d.preserved.retain(|e| *e != entry);
                    d.entry_error = None;
                }
            }
            Msg::SettingsAutoArchiveToggled(val) => {
                if let Some(d) = self.settings_dialog.as_mut() {
                    d.auto_archive_enabled = val;
                }
            }
            Msg::SettingsAutoArchiveDaysChanged(val) => {
                if let Some(d) = self.settings_dialog.as_mut() {
                    d.auto_archive_days = val;
                }
            }
            Msg::SettingsAutoDeleteToggled(val) => {
                if let Some(d) = self.settings_dialog.as_mut() {
                    d.auto_delete_archived_enabled = val;
                }
            }
            Msg::SettingsAutoDeleteDaysChanged(val) => {
                if let Some(d) = self.settings_dialog.as_mut() {
                    d.auto_delete_archived_days = val;
                }
            }
            Msg::SettingsProjectDirChanged(val) => {
                if let Some(d) = self.settings_dialog.as_mut() {
                    d.project_dir = val;
                }
            }
            Msg::SettingsResetDefault => {
                if let Some(d) = self.settings_dialog.as_mut() {
                    d.project_dir = util::default_dir().to_string_lossy().into_owned();
                    d.preserved = DEFAULT_PRESERVED.iter().map(|s| s.to_string()).collect();
                    d.new_entry.clear();
                    d.entry_error = None;
                    d.auto_archive_enabled = true;
                    d.auto_archive_days = DEFAULT_AUTO_ARCHIVE_DAYS.to_string();
                    d.auto_delete_archived_enabled = true;
                    d.auto_delete_archived_days = DEFAULT_ARCHIVE_DELETE_DAYS.to_string();
                }
            }
            Msg::SettingsDialogClosed(result) => match result {
                ContentDialogResult::Primary => self.apply_settings_dialog(),
                _ => {
                    self.settings_dialog = None;
                }
            },

            // Run dialog
            Msg::RunNameChanged(val) => {
                if let Some(d) = self.run_dialog.as_mut() {
                    d.name = val;
                }
            }
            Msg::RunFunctionPicked(idx) => {
                if let (Some(d), Some(idx)) = (self.run_dialog.as_mut(), idx) {
                    let filtered = filtered_run_functions(d);
                    if let Some((name, _)) = filtered.get(idx) {
                        d.name = name.clone();
                    }
                }
            }
            Msg::RunReloadToggled(val) => {
                if let Some(d) = self.run_dialog.as_mut() {
                    d.reload = val;
                }
            }
            Msg::RunDialogClosed(result) => match result {
                ContentDialogResult::Primary => self.submit_run_dialog(),
                _ => {
                    self.run_dialog = None;
                }
            },

            // Diff dialog
            Msg::DiffRefresh => self.load_diff(),
            Msg::DiffFileSelected(idx) => {
                if let (Some(d), Some(idx)) = (self.diff_dialog.as_mut(), idx) {
                    d.selected = idx;
                }
            }
            Msg::DiffOp(op) => {
                if let Some(project) = self.diff_dialog.as_ref().map(|d| d.project.clone()) {
                    if let Err(e) = self.start_sync_op(project, op, false, None) {
                        if let Some(d) = self.diff_dialog.as_mut() {
                            d.notice = Some(e);
                        }
                    }
                }
            }
            Msg::DiffDialogClosed(result) => {
                if let Some(d) = self.diff_dialog.take() {
                    let index = self.find_project_index(&d.project.id, &d.project.path);
                    match (result, index) {
                        (ContentDialogResult::Primary, Some(i)) => self.start_push(i),
                        (ContentDialogResult::Secondary, Some(i)) => self.start_pull(i, PullMode::Check),
                        _ => {}
                    }
                }
            }

            // Small modals
            Msg::DeleteFolderToggled(val) => {
                if let Some(d) = self.delete_confirm.as_mut() {
                    d.delete_folder = val;
                }
            }
            Msg::DeleteConfirmClosed(result) => {
                if let Some(d) = self.delete_confirm.take() {
                    if result == ContentDialogResult::Primary && d.index < self.projects.len() {
                        if d.delete_folder {
                            self.delete_project_and_folder(d.index);
                        } else {
                            let name = util::format_name_from_path(&self.projects[d.index].path);
                            self.projects.remove(d.index);
                            self.save_projects();
                            self.notifier.log(format!("Deleted project: {name}"));
                        }
                    }
                }
            }
            Msg::CloneConflictClosed(result) => {
                if let Some(conflict) = self.clone_conflicts.pop_front() {
                    self.resolve_clone_conflict(conflict, result);
                }
            }
            Msg::PushPromptClosed(result) => {
                self.resolve_push_prompt(match result {
                    ContentDialogResult::Primary => PushAnswer::Yes,
                    ContentDialogResult::Secondary => PushAnswer::UseRemoteManifest,
                    _ => PushAnswer::No,
                });
            }
            Msg::PushPromptOpenUrl => {
                open_url(clasp::APPS_SCRIPT_SETTINGS_URL);
            }
            Msg::SyncPromptClosed(result) => self.resolve_sync_prompt(result),
            Msg::MessageClosed => {
                self.messages.pop_front();
            }
            Msg::OnboardingClosed(result) => {
                self.resolve_onboarding(result)
            }
            Msg::OnboardingOpenUrl(url) => open_url(url),
            Msg::OnboardingRecheck => self.recheck_setup(),
        }
    }

    fn view(&self, _input: &(), context: &mut ViewContext<Self>) -> View {
        context.window_title(single_instance::WINDOW_TITLE);
        let visuals = WindowVisuals::new();
        // WinUI 3 does not take the title bar / taskbar icon from the exe's icon resource
        let visuals = match window_icon_path() {
            Some(path) => visuals.icon(path),
            None => visuals,
        };
        context.window_visuals(
            visuals
                .backdrop(WindowBackdrop::Mica)
                .theme(WindowTheme::System)
                .client_size(980.0, 680.0)
                .constraints(WindowConstraints {
                    min_width: Some(800.0),
                    min_height: Some(500.0),
                    max_width: None,
                    max_height: None,
                }),
        );
        context.on_color_scheme(context.callback(Msg::ColorSchemeChanged));

        let active_modal = self.active_modal();

        Grid::new()
            .rows([
                GridLength::Auto,         // Header
                GridLength::STAR,         // Project list
                GridLength::Auto,         // Controls bar
                GridLength::Pixel(200.0), // Log output
            ])
            .row_spacing(8.0)
            .margin(Thickness::uniform(12.0))
            .children((
                self.header_view(),
                self.project_list_view(context),
                self.controls_view(context),
                self.log_view(context),
                self.dialogs_view(context, active_modal),
            ))
    }
}

impl AspmApp {
    /// Native WinUI 3 ContentDialogs (controlled via priority-based single `is_open`).
    ///
    /// windows-reactor only shows a ContentDialog when `is_open` changes from false to true, and a
    /// dialog the user closed still counts as open. A dialog that has to come back right after
    /// closing (the next queued message or Pull conflict, or a dialog whose state outlives its
    /// close) would then stay hidden, and every dialog below it in priority stays blocked: Add
    /// Project and Settings do nothing. Keying the dialogs by `dialog_serial` builds them anew
    /// after each close, so whatever is open in the state is shown again.
    fn dialogs_view(&self, context: &ViewContext<Self>, active_modal: ActiveModal) -> View {
        Grid::new().keyed_children([KeyedView::new(
            format!("dialogs:{}", self.dialog_serial),
            Grid::new().children((
                self.message_dialog_view(context, active_modal == ActiveModal::Message),
                self.onboarding_dialog_view(context, active_modal == ActiveModal::Onboarding),
                self.push_prompt_dialog_view(context, active_modal == ActiveModal::PushPrompt),
                self.sync_prompt_dialog_view(context, active_modal == ActiveModal::SyncPrompt),
                self.delete_confirm_dialog_view(context, active_modal == ActiveModal::DeleteConfirm),
                self.clone_conflict_dialog_view(context, active_modal == ActiveModal::CloneConflict),
                self.search_match_dialog_view(context, active_modal == ActiveModal::SearchMatch),
                self.project_dialog_view(context, active_modal == ActiveModal::Project),
                self.settings_dialog_view(context, active_modal == ActiveModal::Settings),
                self.run_dialog_view(context, active_modal == ActiveModal::Run),
                self.diff_dialog_view(context, active_modal == ActiveModal::Diff),
            )),
        )])
    }
}

impl AspmApp {
    fn spawn_bg_pump(&self, context: &ComponentContext<Self>) {
        let rx = Arc::clone(&self.bg_rx);
        let next_archive = self.last_archive_check + ARCHIVE_CHECK_INTERVAL;
        let archive_enabled =
            self.settings.auto_archive_enabled || self.settings.auto_delete_archived_enabled;
        let ides = self.ides.clone();
        context.spawn_background(move |cancel| {
            let guard = rx.lock().unwrap();
            let mut ides_checked = Instant::now();
            loop {
                if cancel.is_cancelled() {
                    return Msg::PumpStopped;
                }
                match guard.recv_timeout(BG_POLL_TIMEOUT) {
                    Ok(first) => {
                        let mut batch = vec![first];
                        while let Ok(more) = guard.try_recv() {
                            batch.push(more);
                            if batch.len() >= 128 {
                                break;
                            }
                        }
                        return Msg::BgBatch(batch);
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if archive_enabled && Instant::now() >= next_archive {
                            return Msg::ArchiveCheckTick;
                        }
                        if ides_checked.elapsed() >= IDE_CHECK_INTERVAL {
                            ides_checked = Instant::now();
                            let now = util::installed_ides();
                            if now != ides {
                                return Msg::IdesChanged(now);
                            }
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => return Msg::PumpStopped,
                }
            }
        });
    }

    fn active_modal(&self) -> ActiveModal {
        if !self.messages.is_empty() {
            ActiveModal::Message
        } else if self.onboarding.is_some() {
            ActiveModal::Onboarding
        } else if self.push_prompt.is_some() {
            ActiveModal::PushPrompt
        } else if self.sync_prompt.is_some() {
            ActiveModal::SyncPrompt
        } else if self.delete_confirm.is_some() {
            ActiveModal::DeleteConfirm
        } else if !self.clone_conflicts.is_empty() {
            ActiveModal::CloneConflict
        } else if self.project_dialog.as_ref().is_some_and(|d| !d.matches.is_empty()) {
            ActiveModal::SearchMatch
        } else if self.project_dialog.is_some() {
            ActiveModal::Project
        } else if self.settings_dialog.is_some() {
            ActiveModal::Settings
        } else if self.run_dialog.is_some() {
            ActiveModal::Run
        } else if self.diff_dialog.is_some() {
            ActiveModal::Diff
        } else {
            ActiveModal::None
        }
    }

    // ---- events -------------------------------------------------------------------------------

    fn handle_app_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::Log(line) => {
                self.log.push_str(&line);
                if let Some(bridge) = &self.bridge {
                    bridge.broadcast_to_peers(&json!({"type": "log", "line": line}));
                }
            }
            AppEvent::Message(title, body) => self.messages.push_back((title, body)),
            AppEvent::Setup(setup) => {
                self.onboarding = match setup {
                    clasp::Setup::Ready => {
                        if self.onboarding.is_some() {
                            self.notifier.log("clasp found.");
                        }
                        None
                    }
                    clasp::Setup::NeedRuntime => Some(Onboarding::NeedRuntime),
                    clasp::Setup::NeedClasp(command) => Some(Onboarding::NeedClasp(command)),
                };
            }
            AppEvent::ClaspInstalled(command, ok) => {
                self.onboarding = if !ok {
                    Some(Onboarding::NeedClasp(command))
                } else if clasp::is_logged_in() {
                    None
                } else {
                    Some(Onboarding::NeedLogin)
                };
            }
            AppEvent::ClaspLoggedIn(ok) => {
                self.onboarding = if ok { None } else { Some(Onboarding::NeedLogin) };
            }
            AppEvent::CloneFinished(path) => {
                self.cloning.remove(&path);
                self.busy_label.remove(&path);
                if self.diff_dialog.as_ref().is_some_and(|d| d.project.path == path) {
                    self.load_diff();
                }
                if let Some(bridge) = &self.bridge {
                    bridge.broadcast_to_peers(&json!({"type": "clone_finished", "path": path}));
                }
                self.broadcast_state();
            }
            AppEvent::FolderDeleted { project, result } => {
                // Not CloneFinished: that would tell the IDE plugins a pull finished
                self.cloning.remove(&project.path);
                self.busy_label.remove(&project.path);
                self.on_folder_deleted(&project, result);
                self.broadcast_state();
            }
            AppEvent::Pushed { script_id, path, then_run } => {
                if let Some(bridge) = &self.bridge {
                    bridge.broadcast_to_peers(&json!({"type": "sync_changed", "path": path}));
                }
                if let Some(run) = then_run {
                    self.dispatch_queued_run(run);
                } else {
                    self.refresh_editor_tabs(&script_id);
                }
                if self.diff_dialog.as_ref().is_some_and(|d| d.project.id == script_id) {
                    self.load_diff();
                }
            }
            AppEvent::PushPrompt(question) => {
                self.push_prompt = Some(question);
                if let (Some(bridge), Some(payload)) = (&self.bridge, self.push_prompt_payload()) {
                    bridge.broadcast_to_peers(&payload);
                }
            }
            AppEvent::Fetched { generation, title, versions } => {
                self.on_fetched(generation, title, versions)
            }
            AppEvent::Searched { generation, result } => self.on_searched(generation, result),
            AppEvent::PeerFetched { peer_id, req_id, script_id, title, versions } => {
                let suggested_path = suggested_project_path(&self.settings.project_dir(), &title, "latest");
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
                Ok(matches) => self.send_peer(
                    peer_id,
                    &json!({"type": "searched", "reqId": req_id, "matches": matches}),
                ),
                Err(e) => {
                    self.send_peer(peer_id, &json!({"type": "searched", "reqId": req_id, "error": e}))
                }
            },
            AppEvent::AutoArchiveChecked { generation, now, updates } => {
                self.on_auto_archive_checked(generation, now, updates);
            }
            AppEvent::SyncPrompt(prompt) => {
                self.sync_prompt = Some(prompt);
                if let (Some(bridge), Some(payload)) = (&self.bridge, self.sync_prompt_payload()) {
                    bridge.broadcast_to_peers(&payload);
                }
            }
            AppEvent::DiffLoaded { generation, result } => {
                if let Some(d) = self.diff_dialog.as_mut().filter(|d| d.generation == generation) {
                    d.loading = false;
                    match result {
                        Ok(report) => {
                            d.selected = d.selected.min(report.files.len().saturating_sub(1));
                            d.report = Some(report);
                            d.error = None;
                        }
                        Err(e) => d.error = Some(e),
                    }
                }
            }
            AppEvent::PeerDiff { peer_id, req_id, result } => {
                self.send_peer(peer_id, &diff_payload(&req_id, &result));
            }
            AppEvent::PeerAnswer { peer_id, payload } => self.send_peer(peer_id, &payload),
            AppEvent::SyncNotice { path, title, text, from_peer } => {
                if let Some(bridge) = &self.bridge {
                    let name = util::format_name_from_path(&path);
                    bridge.broadcast_to_peers(&json!({"type": "notice", "title": format!("{title}: {name}"), "body": text}));
                }
                if let Some(d) = self.diff_dialog.as_mut().filter(|d| d.project.path == path) {
                    d.notice = Some(text);
                } else if !from_peer {
                    self.messages.push_back((title, text));
                }
            }
            AppEvent::RunWithoutPush(run) => self.run_without_push(run),
        }
    }

    /// Runs a function that was queued behind a push.
    fn dispatch_queued_run(&mut self, run: PendingRun) {
        if let Err((_, body)) = self.dispatch_run(&run.project, &run.name, &run.file_hint, run.reload) {
            let label = format!("{} > {}()", util::format_name_from_path(&run.project.path), run.name);
            self.notifier.log(format!("FAILED: {label}: {body}"));
        }
    }

    /// A run queued behind a push that didn't happen still runs, with the code already on Google.
    fn run_without_push(&mut self, run: PendingRun) {
        self.notifier.log(format!(
            "{} > {}(): local changes not pushed; running the code already on Google.",
            util::format_name_from_path(&run.project.path),
            run.name
        ));
        self.dispatch_queued_run(run);
    }

    fn handle_bridge_event(&mut self, event: BridgeEvent) {
        match event {
            BridgeEvent::Clients(ids) => self.on_bridge_clients(&ids),
            BridgeEvent::Message(msg) => self.on_bridge_message(&msg),
            BridgeEvent::PeerConnected(peer_id) => self.on_peer_connected(peer_id),
            BridgeEvent::PeerCommand { peer_id, msg } => self.on_peer_command(peer_id, &msg),
        }
    }

    fn save_projects(&mut self) {
        if let Err(e) = config::save_projects(&self.projects) {
            self.messages
                .push_back(("Error".into(), format!("Could not save the project list:\n{e}")));
        }
        self.broadcast_state();
    }

    // ---- IDE plugin RPC (WebStorm and OpenIDEA thin clients) --------------------------------------------------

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
            "running": self.pending_runs.values().map(|r| &r.script_id).collect::<HashSet<_>>(),
            "stopping": self.pending_runs.values().filter(|r| r.stopping).map(|r| &r.script_id).collect::<HashSet<_>>(),
            "chromeCount": self.chrome_clients,
            "bridgeStatus": self.bridge_status.0,
            "defaultDir": self.settings.project_dir().to_string_lossy(),
            "defaultPreserved": DEFAULT_PRESERVED,
            "defaultAutoArchiveDays": DEFAULT_AUTO_ARCHIVE_DAYS,
            "defaultArchiveDeleteDays": DEFAULT_ARCHIVE_DELETE_DAYS,
            "appVersion": compat::APP_VERSION,
            "appPublicVersion": compat::APP_PUBLIC_VERSION,
            "features": compat::APP_FEATURES,
            "minPluginVersion": compat::MIN_PLUGIN_VERSION,
            "minPluginPublicVersion": compat::MIN_PLUGIN_PUBLIC_VERSION,
            "minOpenideaPluginVersion": compat::MIN_OPENIDEA_PLUGIN_VERSION,
        })
    }

    fn broadcast_state(&self) {
        if let Some(bridge) = &self.bridge {
            bridge.broadcast_to_peers(&self.state_payload());
        }
    }

    fn push_prompt_payload(&self) -> Option<Value> {
        let question = self.push_prompt.as_ref()?;
        let PushQuestion { job, prompt, manifest } = question;
        let kind = match prompt {
            clasp::PushPrompt::ManifestOverwrite => "manifest_overwrite",
            clasp::PushPrompt::Login => "login",
            clasp::PushPrompt::EnableApi => "enable_api",
        };
        Some(json!({
            "type": "push_prompt",
            "name": job.name,
            "projectPath": job.path.to_string_lossy(),
            "kind": kind,
            "title": prompt.title(),
            "question": question.text(),
            "manifest": manifest_payload(manifest.as_ref()),
            "url": if *prompt == clasp::PushPrompt::EnableApi {
                Some(clasp::APPS_SCRIPT_SETTINGS_URL)
            } else {
                None
            },
        }))
    }

    fn on_peer_connected(&mut self, peer_id: u64) {
        let version = self.bridge.as_ref().map(|b| b.peer_version(peer_id)).unwrap_or_default();
        let ide = self.bridge.as_ref().map(|b| b.peer_ide(peer_id)).unwrap_or_default();
        if let Some(warning) = compat::plugin_warning(ide, &version) {
            // Plugins too old to read minPluginVersion still show "notice" as a balloon
            self.send_peer(peer_id, &json!({"type": "notice", "title": "Update the ASPM plugin", "body": warning}));
            let key = format!("plugin:{}:{}", ide.name(), version.build.unwrap_or_default());
            self.warn_version_once(key, &format!("Update the {} Plugin", ide.name()), warning);
        }
        self.send_peer(peer_id, &self.state_payload());
        let tail = log_tail(&self.log, 65_536);
        self.send_peer(peer_id, &json!({"type": "log_snapshot", "text": tail}));
        if let Some(payload) = self.push_prompt_payload() {
            self.send_peer(peer_id, &payload);
        }
        if let Some(payload) = self.sync_prompt_payload() {
            self.send_peer(peer_id, &payload);
        }
    }

    fn find_project_index(&self, id: &str, path: &str) -> Option<usize> {
        find_project(&self.projects, id, path)
    }

    /// Warns when the project just saved at `index` shares its folder with other entries: in the
    /// IDE that sent the command (`peer`), or in a dialog here.
    fn warn_shared_folder(&mut self, index: usize, peer: Option<u64>) {
        let Some(body) = shared_folder_warning(&self.projects, index) else {
            return;
        };
        self.notifier.log(format!("WARNING: {}", body.replace('\n', " ")));
        match peer {
            Some(id) => self.send_peer(id, &json!({"type": "notice", "title": SHARED_FOLDER_TITLE, "body": body})),
            None => self.messages.push_back((SHARED_FOLDER_TITLE.into(), body)),
        }
    }

    fn on_peer_command(&mut self, peer_id: u64, msg: &Value) {
        let cmd = msg["cmd"].as_str().unwrap_or("");
        let req_id = msg["reqId"].as_str().unwrap_or("").to_string();
        let reply = |this: &Self, ok: bool, err: Option<&str>| {
            if !req_id.is_empty() {
                this.send_peer(
                    peer_id,
                    &json!({"type": "cmd_result", "reqId": req_id, "ok": ok, "error": err}),
                );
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
            // "clone" is the old name of "pull", kept for older plugins
            "pull" | "clone" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                self.start_pull(i, PullMode::Check);
                reply(self, true, None);
            }
            "diff" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                let project = self.projects[i].clone();
                let n = self.notifier.clone();
                thread::spawn(move || {
                    let result = build_diff_report(&project);
                    n.send(AppEvent::PeerDiff { peer_id, req_id, result });
                });
            }
            // Any script the user can view, such as a library: it needn't be in the list
            "script_versions" | "compare_versions" => {
                let text = |key: &str| msg[key].as_str().unwrap_or("").trim().to_string();
                let (script, from, to) = (text("script"), text("from"), text("to"));
                if !util::looks_like_script_id(&script) {
                    reply(self, false, Some("This isn't a valid Script ID."));
                    return;
                }
                let compare = cmd == "compare_versions";
                if compare && !(is_version(&from) && is_version(&to)) {
                    reply(self, false, Some("Choose two versions."));
                    return;
                }
                let n = self.notifier.clone();
                thread::spawn(move || {
                    let payload = if compare {
                        // One after the other: both may refresh clasp's login
                        let trees = sync::fetch_remote(&script, &from)
                            .and_then(|from| Ok((from.tree, sync::fetch_remote(&script, &to)?.tree)));
                        version_diff_payload(&req_id, trees)
                    } else {
                        versions_payload(&req_id, clasp::try_versions(&script))
                    };
                    n.send(AppEvent::PeerAnswer { peer_id, payload });
                });
            }
            "merge" | "stash" | "stash_pop" | "stash_drop" | "discard" | "abort_merge" | "use_local" | "use_remote" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                let Some(op) = SyncOp::from_cmd(cmd, msg["file"].as_str().unwrap_or("")) else {
                    reply(self, false, Some("Choose a conflicted file."));
                    return;
                };
                match self.start_sync_op(self.projects[i].clone(), op, true, None) {
                    Ok(()) => reply(self, true, None),
                    Err(e) => reply(self, false, Some(&e)),
                }
            }
            "sync_prompt_answer" => {
                let result = match msg["answer"].as_str().unwrap_or("") {
                    "primary" => ContentDialogResult::Primary,
                    "secondary" => ContentDialogResult::Secondary,
                    _ => ContentDialogResult::None,
                };
                self.resolve_sync_prompt(result);
                reply(self, true, None);
            }
            "push" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                let path = PathBuf::from(&self.projects[i].path);
                if !path.join(".clasp.json").is_file() {
                    reply(self, false, Some("No .clasp.json found. Run 'Pull' first."));
                    return;
                }
                self.touch_project(i);
                let job = PushJob::new(&self.projects[i], None);
                spawn_push(self.notifier.clone(), job, false);
                reply(self, true, None);
            }
            "push_prompt_answer" => {
                // "choice" came with 2.14.0; older plugins only send the yes/no "answer"
                let answer = match (msg["choice"].as_str(), msg["answer"].as_bool()) {
                    (Some("use_remote"), _) => PushAnswer::UseRemoteManifest,
                    (_, Some(true)) => PushAnswer::Yes,
                    _ => PushAnswer::No,
                };
                self.resolve_push_prompt(answer);
                reply(self, true, None);
            }
            "list_functions" => {
                let path = msg["path"].as_str().unwrap_or("");
                let resolved = if !path.is_empty() {
                    PathBuf::from(path)
                } else if let Some(i) =
                    self.find_project_index(msg["id"].as_str().unwrap_or(""), "")
                {
                    PathBuf::from(&self.projects[i].path)
                } else {
                    PathBuf::new()
                };
                let functions =
                    if resolved.is_dir() { util::list_local_functions(&resolved) } else { Vec::new() };
                self.send_peer(
                    peer_id,
                    &json!({"type": "functions", "reqId": req_id, "functions": functions}),
                );
            }
            "get_claspignore" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                match claspignore_payload(&self.projects[i], &self.settings.preserved, &req_id) {
                    Ok(payload) => self.send_peer(peer_id, &payload),
                    Err(e) => reply(self, false, Some(&e)),
                }
            }
            "save_claspignore" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                match self.save_claspignore(i, msg) {
                    Ok(()) => reply(self, true, None),
                    Err(e) => reply(self, false, Some(&e)),
                }
            }
            "run" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                let fn_name = msg["functionName"].as_str().unwrap_or("").trim();
                if !regex::Regex::new(r"^[A-Za-z_$][\w$]*$").unwrap().is_match(fn_name) {
                    reply(self, false, Some("Enter a valid function name."));
                    return;
                }
                let file_hint = msg["fileHint"].as_str().unwrap_or("");
                let push_first = msg["pushFirst"].as_bool().unwrap_or(false);
                let reload = push_first || msg["reload"].as_bool().unwrap_or(true);
                let project = self.projects[i].clone();
                if push_first {
                    let path = PathBuf::from(&project.path);
                    if !path.join(".clasp.json").is_file() {
                        reply(self, false, Some("No .clasp.json found. Run 'Pull' first."));
                        return;
                    }
                    if self.bridge.as_ref().and_then(|b| b.pick(&project.id)).is_none() {
                        reply(self, false, Some(NO_CHROME_ERROR));
                        return;
                    }
                    self.touch_project(i);
                    let job = PushJob::new(
                        &project,
                        Some(PendingRun {
                            project: project.clone(),
                            name: fn_name.to_string(),
                            file_hint: file_hint.to_string(),
                            reload,
                        }),
                    );
                    spawn_push(self.notifier.clone(), job, false);
                    reply(self, true, None);
                    return;
                }
                match self.dispatch_run(&project, fn_name, file_hint, reload) {
                    Ok(()) => {
                        self.touch_project(i);
                        reply(self, true, None);
                    }
                    Err((_, body)) => reply(self, false, Some(&body)),
                }
            }
            "stop" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                let script_id = self.projects[i].id.clone();
                match self.stop_run(&script_id) {
                    Ok(()) => reply(self, true, None),
                    Err(body) => reply(self, false, Some(&body)),
                }
            }
            "toggle_pin" => {
                if let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) {
                    self.toggle_pin(i);
                    reply(self, true, None);
                } else {
                    reply(self, false, Some("Project not found in ASPM."));
                }
            }
            "archive" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                if self.projects[i].pinned {
                    reply(self, false, Some("Pinned scripts cannot be archived."));
                    return;
                }
                if self.cloning.contains(&self.projects[i].path) {
                    reply(self, false, Some("Cannot archive while the project is busy."));
                    return;
                }
                self.archive_project(i);
                reply(self, true, None);
            }
            "restore" => {
                if let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) {
                    self.restore_project(i);
                    reply(self, true, None);
                } else {
                    reply(self, false, Some("Project not found in ASPM."));
                }
            }
            "delete" => {
                let Some(i) = self.find_project_index(
                    msg["id"].as_str().unwrap_or(""),
                    msg["path"].as_str().unwrap_or(""),
                ) else {
                    reply(self, false, Some("Project not found in ASPM."));
                    return;
                };
                if self.delete_confirm.is_some()
                    || self.run_dialog.is_some()
                    || self.project_dialog.is_some()
                {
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
                        let result = clasp::list_scripts()
                            .map(|scripts| util::find_scripts_by_title(&text, &scripts));
                        n.send(AppEvent::PeerSearched { peer_id, req_id, result });
                    });
                } else {
                    thread::spawn(move || {
                        let title = clasp::list_scripts()
                            .ok()
                            .and_then(|scripts| {
                                scripts.into_iter().find(|s| s.id == text).map(|s| s.name)
                            })
                            .unwrap_or_else(|| "New Script".into());
                        let versions = clasp::versions(&text);
                        n.send(AppEvent::PeerFetched {
                            peer_id,
                            req_id,
                            script_id: text,
                            title,
                            versions,
                        });
                    });
                }
            }
            "suggest_path" => {
                let title = msg["title"].as_str().unwrap_or("");
                let version = msg["version"].as_str().unwrap_or("latest");
                let path = suggested_project_path(&self.settings.project_dir(), title, version);
                self.send_peer(
                    peer_id,
                    &json!({"type": "suggested_path", "reqId": req_id, "path": path}),
                );
            }
            "add_project" => {
                let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                let mut path = msg["path"].as_str().unwrap_or("").trim().to_string();
                let title = msg["title"].as_str().unwrap_or("").trim();
                let version = msg["version"].as_str().unwrap_or("latest").trim().to_string();
                let version = if version.is_empty() { "latest".into() } else { version };
                if path.is_empty() && !title.is_empty() {
                    path = suggested_project_path(&self.settings.project_dir(), title, &version);
                }
                if id.is_empty() || path.is_empty() {
                    reply(self, false, Some("Script ID and local path are required."));
                    return;
                }
                if let Some(existing_idx) = self.projects.iter().position(|p| p.id == id) {
                    if self.projects[existing_idx].archived {
                        self.restore_project(existing_idx);
                        reply(self, true, None);
                        self.warn_shared_folder(existing_idx, Some(peer_id));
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
                self.warn_shared_folder(self.projects.len() - 1, Some(peer_id));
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
                let moved = normalize_path(&prev.path) != normalize_path(&path);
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
                if moved {
                    self.warn_shared_folder(i, Some(peer_id));
                }
            }
            "save_settings" => {
                let s = &msg["settings"];
                let raw_preserved: Vec<String> = s["preserved"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_else(|| self.settings.preserved.clone());
                let entries = config::sanitize_preserved(raw_preserved);
                if entries.iter().any(|e| is_clasp_json(e)) {
                    reply(self, false, Some(CLASP_JSON_ERROR));
                    return;
                }
                let auto_archive_enabled = s["auto_archive_enabled"]
                    .as_bool()
                    .unwrap_or(self.settings.auto_archive_enabled);
                let auto_archive_days = s["auto_archive_days"]
                    .as_u64()
                    .unwrap_or(self.settings.auto_archive_days as u64)
                    as u32;
                if auto_archive_enabled && auto_archive_days < 1 {
                    reply(self, false, Some("Auto-archive duration must be at least 1 day."));
                    return;
                }
                let auto_delete_archived_enabled = s["auto_delete_archived_enabled"]
                    .as_bool()
                    .unwrap_or(self.settings.auto_delete_archived_enabled);
                let auto_delete_archived_days = s["auto_delete_archived_days"]
                    .as_u64()
                    .unwrap_or(self.settings.auto_delete_archived_days as u64)
                    as u32;
                if auto_delete_archived_enabled && auto_delete_archived_days < 1 {
                    reply(
                        self,
                        false,
                        Some("Auto-delete archive duration must be at least 1 day."),
                    );
                    return;
                }
                let project_dir = match s["project_dir"].as_str() {
                    Some(raw) => match config::sanitize_project_dir(raw) {
                        Ok(dir) => dir,
                        Err(e) => {
                            reply(self, false, Some(&e));
                            return;
                        }
                    },
                    None => self.settings.project_dir.clone(),
                };
                let new_settings = Settings {
                    preserved: entries,
                    auto_archive_enabled,
                    auto_archive_days: auto_archive_days.max(1),
                    auto_delete_archived_enabled,
                    auto_delete_archived_days: auto_delete_archived_days.max(1),
                    project_dir,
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
        if self.projects[index].pinned || self.cloning.contains(&self.projects[index].path) {
            return;
        }
        let name = util::format_name_from_path(&self.projects[index].path);
        self.projects[index].archived = true;
        self.projects[index].archived_at = Some(util::now_unix());
        self.save_projects();
        self.notifier.log(format!("Archived project: {name}"));
    }

    /// Handles `save_claspignore`: writes the rules and, if asked, updates whether Pull
    /// keeps the file.
    fn save_claspignore(&mut self, index: usize, msg: &Value) -> Result<(), String> {
        let project = &self.projects[index];
        let root = PathBuf::from(&project.path);
        if self.cloning.contains(&project.path) {
            return Err("This project is being pulled. Try again when it finishes.".into());
        }
        if !root.is_dir() {
            return Err(MISSING_FOLDER_ERROR.into());
        }
        // A missing list must not be read as "remove every rule".
        let raw = msg["entries"].as_array().ok_or("No .claspignore rules were sent.")?;
        let rules = claspignore::clean_rules(raw.iter().filter_map(Value::as_str));
        claspignore::write(&root, &rules).map_err(|e| format!("Could not save .claspignore: {e}"))?;
        let name = util::format_name_from_path(&root.to_string_lossy());
        self.touch_project(index);
        self.notifier.log(format!("Saved .claspignore: {name} ({} rules)", rules.len()));

        if let Some(keep) = msg["keepOnClone"].as_bool() {
            let preserved = with_preserved(&self.settings.preserved, claspignore::FILE_NAME, keep);
            if preserved != self.settings.preserved {
                let settings = Settings { preserved, ..self.settings.clone() };
                config::save_settings(&settings).map_err(|e| {
                    format!(".claspignore was saved, but the settings could not be updated: {e}")
                })?;
                self.settings = settings;
            }
        }
        self.broadcast_state();
        Ok(())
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

    /// Why the folder of this project can't be deleted from disk, or `None` when it can.
    fn folder_delete_blocked(&self, index: usize) -> Option<String> {
        let project = &self.projects[index];
        if self.cloning.contains(&project.path) {
            return Some("The project is busy. Try again when it finishes.".into());
        }
        let mut keep: Vec<PathBuf> = self
            .projects
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .map(|(_, p)| PathBuf::from(&p.path))
            .collect();
        keep.push(self.settings.project_dir());
        recycle::blocked_reason(Path::new(&project.path), &keep)
    }

    /// Moves the folder to the Recycle Bin in the background; `on_folder_deleted` does the rest.
    fn delete_project_and_folder(&mut self, index: usize) {
        let project = self.projects[index].clone();
        // Checked again: the disk or the list may have changed while the dialog was open
        if let Some(reason) = self.folder_delete_blocked(index) {
            self.on_folder_deleted(&project, Err(reason));
            return;
        }
        self.cloning.insert(project.path.clone());
        self.busy_label.insert(project.path.clone(), "Deleting...");
        self.broadcast_state();
        let n = self.notifier.clone();
        thread::spawn(move || {
            let result = recycle::move_to_recycle_bin(Path::new(&project.path));
            n.send(AppEvent::FolderDeleted { project, result });
        });
    }

    fn on_folder_deleted(&mut self, project: &Project, result: Result<(), String>) {
        let name = util::format_name_from_path(&project.path);
        if let Err(e) = result {
            self.notifier.log(format!("ERROR: could not delete the folder of {name}: {e}"));
            self.messages.push_back((
                "Delete Error".into(),
                format!("The project folder was not deleted:\n{}\n\n{e}\n\n\"{name}\" stays in the list.", project.path),
            ));
            return;
        }
        self.notifier.log(format!("Moved to the Recycle Bin: {}", project.path));
        // The row may have moved, or be gone already, while the folder was being deleted
        let Some(index) = self.projects.iter().position(|p| p.id == project.id && p.path == project.path) else {
            return;
        };
        self.projects.remove(index);
        // Open dialogs hold an index into the list
        self.delete_confirm.take_if(|d| d.index == index);
        self.run_dialog.take_if(|d| d.index == index);
        self.project_dialog.take_if(|d| d.index == Some(index));
        self.diff_dialog.take_if(|d| d.project.path == project.path);
        let held = [
            self.delete_confirm.as_mut().map(|d| &mut d.index),
            self.run_dialog.as_mut().map(|d| &mut d.index),
            self.project_dialog.as_mut().and_then(|d| d.index.as_mut()),
        ];
        for i in held.into_iter().flatten().filter(|i| **i > index) {
            *i -= 1;
        }
        self.save_projects();
        self.notifier.log(format!("Deleted project: {name}"));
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
        if !self.settings.auto_delete_archived_enabled
            || self.settings.auto_delete_archived_days == 0
        {
            return;
        }
        // Avoid shifting indices while a modal holds an index into `self.projects`.
        if self.delete_confirm.is_some()
            || self.run_dialog.is_some()
            || self.project_dialog.is_some()
        {
            return;
        }
        let now = util::now_unix();
        let max_days = self.settings.auto_delete_archived_days;
        let (removed_names, changed) =
            purge_expired_archived_projects(&mut self.projects, now, max_days);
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
            let Some(project) = self
                .projects
                .iter_mut()
                .find(|p| p.id == id && p.path == path && !p.archived && !p.pinned)
            else {
                continue;
            };
            if project.last_touched.is_some_and(|t| t >= now)
                || self.cloning.contains(&project.path)
            {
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

    // ---- main window views --------------------------------------------------------------------

    fn muted_color(&self) -> Color {
        match self.color_scheme {
            ColorScheme::Light => Color::rgb(0x66, 0x66, 0x66),
            ColorScheme::Dark => Color::rgb(0xaa, 0xaa, 0xaa),
        }
    }

    fn divider_color(&self) -> Color {
        match self.color_scheme {
            ColorScheme::Light => Color::argb(0x22, 0x00, 0x00, 0x00),
            ColorScheme::Dark => Color::argb(0x28, 0xff, 0xff, 0xff),
        }
    }

    fn pinned_surface(&self) -> (Color, Color) {
        match self.color_scheme {
            ColorScheme::Light => (Color::rgb(0xf2, 0xfa, 0xf8), Color::rgb(0xb8, 0xe2, 0xd8)),
            ColorScheme::Dark => (Color::rgb(0x16, 0x2a, 0x26), Color::rgb(0x23, 0x5c, 0x50)),
        }
    }

    fn header_view(&self) -> View {
        TextBlock::new()
            .text("Apps Script Project Manager")
            .font_size(20.0)
            .font_weight(FontWeight::SEMI_BOLD)
            .horizontal_alignment(HorizontalAlignment::Center)
            .grid_row(0)
            .into()
    }

    fn controls_view(&self, context: &ViewContext<Self>) -> View {
        Grid::new()
            .columns([GridLength::Auto, GridLength::Auto, GridLength::STAR, GridLength::Auto])
            .column_spacing(8.0)
            .grid_row(2)
            .children((
                colored_btn(
                    BLUE,
                    BLUE_HOVER,
                    BLUE_PRESS,
                    None,
                    true,
                    on_click(context, || Msg::OpenAddProject),
                )
                .grid_column(0)
                .content("Add Project"),
                compact_btn(None, true, on_click(context, || Msg::OpenSettings))
                    .grid_column(1)
                    .content("Settings"),
                TextBlock::new()
                    .text(&self.bridge_status.0)
                    .font_size(12.5)
                    .foreground(self.bridge_status.1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .margin(Thickness::new(4.0, 0.0, 0.0, 0.0))
                    .grid_column(2),
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .is_enabled(!self.log.is_empty())
                    .on_click(on_click(context, || Msg::ClearLog))
                    .grid_column(3)
                    .content("Clear Log"),
            ))
    }

    fn project_list_view(&self, context: &ViewContext<Self>) -> View {
        let pinned_indices: Vec<usize> = self
            .projects
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.archived && p.pinned)
            .map(|(i, _)| i)
            .collect();
        let other_indices: Vec<usize> = self
            .projects
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.archived && !p.pinned)
            .map(|(i, _)| i)
            .collect();
        let archived_indices: Vec<usize> = self
            .projects
            .iter()
            .enumerate()
            .filter(|(_, p)| p.archived)
            .map(|(i, _)| i)
            .collect();
        let has_active = !pinned_indices.is_empty() || !other_indices.is_empty();

        let mut sections: Vec<KeyedView> = Vec::new();

        if !has_active && archived_indices.is_empty() {
            sections.push(KeyedView::new(
                "empty_all",
                TextBlock::new()
                    .text("No projects yet. Click \"Add Project\" to get started.")
                    .foreground(self.muted_color())
                    .margin(Thickness::uniform(8.0)),
            ));
        } else if !has_active {
            sections.push(KeyedView::new(
                "empty_active",
                TextBlock::new()
                    .text("No active projects.")
                    .foreground(self.muted_color())
                    .margin(Thickness::uniform(4.0)),
            ));
        }

        if !pinned_indices.is_empty() {
            let (bg, border) = self.pinned_surface();
            let mut pinned_rows = Vec::with_capacity(pinned_indices.len() * 2);
            for (row_idx, &i) in pinned_indices.iter().enumerate() {
                if row_idx > 0 {
                    pinned_rows.push(KeyedView::new(
                        format!("pin_sep:{i}"),
                        self.row_separator(),
                    ));
                }
                pinned_rows.push(KeyedView::new(
                    format!("pin_row:{}:{}", self.projects[i].id, self.projects[i].path),
                    self.active_project_row(context, i),
                ));
            }
            let expander = Expander::new()
                .is_expanded(self.pinned_expanded)
                .on_is_expanded_changed(context.callback(Msg::SetPinnedExpanded))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .slots([
                    SlotView::new(
                        ExpanderSlot::Header,
                        TextBlock::new()
                            .text(format!("Pinned ({})", pinned_indices.len()))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .foreground(TEAL),
                    ),
                    SlotView::new(
                        ExpanderSlot::Content,
                        StackPanel::new()
                            .spacing(4.0)
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .keyed_children(pinned_rows),
                    ),
                ]);
            sections.push(KeyedView::new(
                "pinned_card",
                Border::new()
                    .background(bg)
                    .border_brush(border)
                    .border_thickness(Thickness::uniform(1.0))
                    .corner_radius(CornerRadius::uniform(6.0))
                    .padding(Thickness::uniform(4.0))
                    .content(expander),
            ));

            if !other_indices.is_empty() {
                sections.push(KeyedView::new(
                    "other_header",
                    TextBlock::new()
                        .text(format!("Projects ({})", other_indices.len()))
                        .font_size(12.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .foreground(self.muted_color())
                        .margin(Thickness::new(2.0, 6.0, 0.0, 2.0)),
                ));
            }
        }

        for (row_idx, &i) in other_indices.iter().enumerate() {
            if row_idx > 0 {
                sections.push(KeyedView::new(format!("act_sep:{i}"), self.row_separator()));
            }
            sections.push(KeyedView::new(
                format!("act_row:{}:{}", self.projects[i].id, self.projects[i].path),
                self.active_project_row(context, i),
            ));
        }

        if !archived_indices.is_empty() {
            if has_active {
                sections.push(KeyedView::new(
                    "arch_divider",
                    Rectangle::new()
                        .height(1.0)
                        .fill(self.divider_color())
                        .margin(Thickness::xy(0.0, 6.0)),
                ));
            }
            let now = util::now_unix();
            let mut archived_rows = Vec::with_capacity(archived_indices.len() * 2);
            for (row_idx, &i) in archived_indices.iter().enumerate() {
                if row_idx > 0 {
                    archived_rows.push(KeyedView::new(
                        format!("arch_sep:{i}"),
                        self.row_separator(),
                    ));
                }
                archived_rows.push(KeyedView::new(
                    format!("arch_row:{}:{}", self.projects[i].id, self.projects[i].path),
                    self.archived_project_row(context, i, now),
                ));
            }
            let expander = Expander::new()
                .is_expanded(self.archived_expanded)
                .on_is_expanded_changed(context.callback(Msg::SetArchivedExpanded))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .slots([
                    SlotView::new(
                        ExpanderSlot::Header,
                        TextBlock::new()
                            .text(format!("Archived ({})", archived_indices.len()))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .foreground(self.muted_color()),
                    ),
                    SlotView::new(
                        ExpanderSlot::Content,
                        StackPanel::new()
                            .spacing(4.0)
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .keyed_children(archived_rows),
                    ),
                ]);
            sections.push(KeyedView::new("archived_section", expander));
        }

        Border::new()
            .background(ThemeBrush::CardBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::uniform(1.0))
            .corner_radius(CornerRadius::uniform(8.0))
            .padding(Thickness::uniform(8.0))
            .grid_row(1)
            .content(
                ScrollViewer::new()
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .content(StackPanel::new().spacing(4.0).keyed_children(sections)),
            )
    }

    fn row_separator(&self) -> View {
        Rectangle::new()
            .height(1.0)
            .fill(self.divider_color())
            .margin(Thickness::xy(0.0, 2.0))
            .into()
    }

    fn active_project_row(&self, context: &ViewContext<Self>, i: usize) -> View {
        let project = &self.projects[i];
        let mut name = util::format_name_from_path(&project.path);
        if project.version != "latest" {
            name.push_str(&format!(" (v{})", project.version));
        }
        let cloning = self.cloning.contains(&project.path);

        let pin_btn: View = if project.pinned {
            colored_btn(
                TEAL,
                TEAL_HOVER,
                TEAL_PRESS,
                Some(64.0),
                true,
                on_click(context, move || Msg::TogglePin(i)),
            )
            .grid_column(0)
            .content("Pinned")
            .tooltip("Pinned to top & excluded from archive. Click to unpin.")
        } else {
            compact_btn(Some(64.0), true, on_click(context, move || Msg::TogglePin(i)))
                .grid_column(0)
                .content("Pin")
                .tooltip("Pin script to top & exclude from archive")
        };

        let name_block = TextBlock::new()
            .text(name)
            .font_size(13.5)
            .font_weight(if project.pinned { FontWeight::SEMI_BOLD } else { FontWeight::NORMAL })
            .vertical_alignment(VerticalAlignment::Center);

        let path_block = TextBlock::new()
            .text(format!("({})", project.path))
            .font_size(11.5)
            .foreground(self.muted_color())
            .text_trimming(TextTrimming::CharacterEllipsis)
            .max_lines(1)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(1)
            .tooltip(project.path.clone());

        let info_grid = Grid::new()
            .columns([GridLength::Auto, GridLength::STAR])
            .column_spacing(6.0)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(1)
            .children((name_block.grid_column(0), path_block));

        let pull_label =
            if cloning { self.busy_label.get(&project.path).copied().unwrap_or("Pulling...") } else { "Pull" };
        let runs: Vec<&ActiveRun> =
            self.pending_runs.values().filter(|r| r.script_id == project.id).collect();
        let stopping = !runs.is_empty() && runs.iter().all(|r| r.stopping);
        let stop_tip = if runs.is_empty() {
            "Stop a function running in this project's editor tab in Chrome"
        } else {
            "Stop the running function"
        };
        let archive_tip = if project.pinned {
            "Pinned scripts cannot be archived"
        } else if cloning {
            "Cannot archive while the project is busy"
        } else {
            "Move project to Archived list"
        };

        let actions = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(4.0)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(2)
            .children((
                colored_btn(
                    GREEN,
                    GREEN_HOVER,
                    GREEN_PRESS,
                    Some(88.0),
                    !cloning,
                    on_click(context, move || Msg::PullProject(i)),
                )
                .content(pull_label)
                .tooltip("Replace local files with the code on Google (keeps the files listed in Settings)"),
                colored_btn(
                    BLUE,
                    BLUE_HOVER,
                    BLUE_PRESS,
                    Some(48.0),
                    true,
                    on_click(context, move || Msg::OpenDiff(i)),
                )
                .content("Diff")
                .tooltip("Compare local files with Google; Merge, Stash, Pull or Push from there"),
                compact_btn(
                    Some(64.0),
                    !cloning && !project.pinned,
                    on_click(context, move || Msg::ArchiveProject(i)),
                )
                .content("Archive")
                .tooltip(archive_tip),
                colored_btn(
                    RED,
                    RED_HOVER,
                    RED_PRESS,
                    Some(46.0),
                    true,
                    on_click(context, move || Msg::RequestDeleteProject(i)),
                )
                .content("Del"),
                compact_btn(Some(48.0), true, on_click(context, move || Msg::EditProject(i)))
                    .content("Edit"),
                colored_btn(
                    ORANGE,
                    ORANGE_HOVER,
                    ORANGE_PRESS,
                    Some(52.0),
                    true,
                    on_click(context, move || Msg::PushProject(i)),
                )
                .content("Push"),
                colored_btn(
                    PURPLE,
                    PURPLE_HOVER,
                    PURPLE_PRESS,
                    Some(48.0),
                    true,
                    on_click(context, move || Msg::OpenRunProject(i)),
                )
                .content(if runs.is_empty() { "Run" } else { "Running..." }),
                colored_btn(
                    RED,
                    RED_HOVER,
                    RED_PRESS,
                    Some(52.0),
                    !stopping,
                    on_click(context, move || Msg::StopProject(i)),
                )
                .content(if stopping { "Stopping..." } else { "Stop" })
                .tooltip(stop_tip),
                self.open_on_ide_button(context, i),
            ));

        Grid::new()
            .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
            .column_spacing(8.0)
            .margin(Thickness::xy(2.0, 2.0))
            .children((pin_btn, info_grid, actions))
    }

    /// A button with a menu of the installed IDEs; disabled when there is none.
    fn open_on_ide_button(&self, context: &ViewContext<Self>, i: usize) -> View {
        const LABEL: &str = "Open on IDE \u{25BE}";
        if self.ides.is_empty() {
            return compact_btn(Some(104.0), false, Callback::new(|()| {})).content(LABEL);
        }
        let items = self.ides.iter().map(|ide| MenuItem::item(ide.name(), ide.name()));
        colored_btn(
            IDE_BLUE,
            IDE_BLUE_HOVER,
            IDE_BLUE_PRESS,
            Some(104.0),
            true,
            Callback::new(|()| {}),
        )
        .content(LABEL)
        .menu(Menu::new(items, context.callback(move |name: String| Msg::OpenInIde(i, name))))
    }

    fn archived_project_row(&self, context: &ViewContext<Self>, i: usize, now: i64) -> View {
        let project = &self.projects[i];
        let mut name = util::format_name_from_path(&project.path);
        if project.version != "latest" {
            name.push_str(&format!(" (v{})", project.version));
        }
        let age_badge = if let Some(age) = util::format_inactive_age(project.archived_at, now) {
            format!("[archived {age}]")
        } else if let Some(age) = util::format_inactive_age(project.last_touched, now) {
            format!("[{age}]")
        } else {
            String::new()
        };

        let left_info = Grid::new()
            .columns([GridLength::Auto, GridLength::Auto, GridLength::STAR])
            .column_spacing(6.0)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(0)
            .children((
                TextBlock::new()
                    .text(name)
                    .font_size(13.5)
                    .foreground(self.muted_color())
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(0),
                TextBlock::new()
                    .text(age_badge)
                    .font_size(11.5)
                    .foreground(self.muted_color())
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1),
                TextBlock::new()
                    .text(format!("({})", project.path))
                    .font_size(11.5)
                    .foreground(self.muted_color())
                    .text_trimming(TextTrimming::CharacterEllipsis)
                    .max_lines(1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(2)
                    .tooltip(project.path.clone()),
            ));

        let actions = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(4.0)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(1)
            .children((
                colored_btn(
                    GREEN,
                    GREEN_HOVER,
                    GREEN_PRESS,
                    Some(68.0),
                    true,
                    on_click(context, move || Msg::RestoreProject(i)),
                )
                .content("Restore"),
                colored_btn(
                    RED,
                    RED_HOVER,
                    RED_PRESS,
                    Some(46.0),
                    true,
                    on_click(context, move || Msg::RequestDeleteProject(i)),
                )
                .content("Del"),
            ));

        Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(8.0)
            .margin(Thickness::xy(2.0, 2.0))
            .children((left_info, actions))
    }

    fn log_view(&self, _context: &ViewContext<Self>) -> View {
        let display_log = if self.log.is_empty() {
            "Ready."
        } else {
            log_tail(&self.log, 65_536)
        };

        Border::new()
            .background(ThemeBrush::CardBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::uniform(1.0))
            .corner_radius(CornerRadius::uniform(8.0))
            .padding(Thickness::uniform(8.0))
            .grid_row(3)
            .content(
                ScrollViewer::new()
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .content(
                        TextBlock::new()
                            .text(display_log)
                            .font_size(12.0)
                            .text_wrapping(TextWrapping::Wrap)
                            .is_text_selection_enabled(true),
                    ),
            )
    }

    // ---- dialogs ------------------------------------------------------------------------------

    fn project_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(d) = self.project_dialog.as_ref() else {
            return ContentDialog::new().is_open(false).into();
        };
        let title = if d.index.is_some() { "Edit Project" } else { "Add New Project" };
        let fetch_label = d.busy.unwrap_or("Fetch Info");

        let fetch_row = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .horizontal_alignment(HorizontalAlignment::Right)
            .children((
                ProgressRing::new()
                    .width(20.0)
                    .height(20.0)
                    .is_active(d.busy.is_some())
                    .vertical_alignment(VerticalAlignment::Center),
                colored_btn(
                    BLUE,
                    BLUE_HOVER,
                    BLUE_PRESS,
                    None,
                    d.busy.is_none(),
                    on_click(context, || Msg::ProjectFetchInfo),
                )
                .content(fetch_label),
            ));

        let mut rows: Vec<KeyedView> = vec![
            KeyedView::new(
                "input_row",
                StackPanel::new().spacing(4.0).children((
                    TextBlock::new().text("ID / URL / Title:").font_size(12.5),
                    TextBox::new()
                        .text(&d.input)
                        .placeholder_text("Script ID, Apps Script editor URL, or standalone title")
                        .on_text_changed(context.callback(Msg::ProjectInputChanged)),
                )),
            ),
            KeyedView::new("fetch_row", fetch_row),
        ];

        if d.loaded {
            let selected_ver = d.versions.iter().position(|v| v == &d.version).or(Some(0));
            rows.push(KeyedView::new(
                "title_row",
                StackPanel::new().spacing(4.0).children((
                    TextBlock::new().text("Script Title:").font_size(12.5),
                    TextBox::new()
                        .text(&d.title)
                        .on_text_changed(context.callback(Msg::ProjectTitleChanged)),
                )),
            ));
            rows.push(KeyedView::new(
                "version_row",
                StackPanel::new().spacing(4.0).children((
                    TextBlock::new().text("Version:").font_size(12.5),
                    ComboBox::new()
                        .items_source(d.versions.iter().map(String::as_str))
                        .selected_index(selected_ver)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .on_selection_changed(context.callback(Msg::ProjectVersionSelected)),
                )),
            ));
            rows.push(KeyedView::new(
                "desc_row",
                StackPanel::new().spacing(2.0).children((
                    TextBlock::new().text("Description:").font_size(12.5),
                    TextBlock::new()
                        .text(describe(d.descriptions.get(&d.version)))
                        .font_size(12.0)
                        .foreground(self.muted_color())
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ));
            rows.push(KeyedView::new(
                "path_row",
                StackPanel::new().spacing(4.0).children((
                    TextBlock::new().text("Local Path:").font_size(12.5),
                    TextBox::new()
                        .text(&d.path)
                        .on_text_changed(context.callback(Msg::ProjectPathChanged)),
                )),
            ));
        }

        let mut dialog = ContentDialog::new()
            .is_open(open)
            .title(title)
            .close_button_text("Cancel")
            .on_closed(context.callback(Msg::ProjectDialogClosed));
        if d.loaded {
            dialog = dialog.primary_button_text("Save Project").is_primary_button_enabled(true);
        }

        dialog.content(
            StackPanel::new()
                .spacing(10.0)
                .min_width(440.0)
                .keyed_children(rows),
        )
    }

    fn search_match_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(d) = self.project_dialog.as_ref().filter(|d| !d.matches.is_empty()) else {
            return ContentDialog::new().is_open(false).into();
        };

        if d.matches.len() == 1 {
            let script = &d.matches[0];
            ContentDialog::new()
                .is_open(open)
                .title("Confirm Project")
                .primary_button_text("Yes")
                .close_button_text("No")
                .on_closed(context.callback(Msg::SearchMatchClosed))
                .content(StackPanel::new().spacing(6.0).min_width(420.0).children((
                    TextBlock::new().text("Is this the right project?"),
                    TextBlock::new()
                        .text(format!("Title: {}", script.name))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .text_wrapping(TextWrapping::Wrap),
                    TextBlock::new()
                        .text(format!("ID: {}", script.id))
                        .font_size(12.0)
                        .foreground(self.muted_color())
                        .is_text_selection_enabled(true),
                )))
        } else {
            let items = d.matches.iter().enumerate().map(|(i, s)| {
                KeyedView::new(
                    format!("match:{i}:{}", s.id),
                    ListViewItem::new().tag(s.id.clone()).content(
                        TextBlock::new()
                            .text(format!("{}  —  {}", s.name, s.id))
                            .text_trimming(TextTrimming::CharacterEllipsis),
                    ),
                )
            });

            ContentDialog::new()
                .is_open(open)
                .title("Choose Project")
                .primary_button_text("Use Selected")
                .close_button_text("Cancel")
                .on_closed(context.callback(Msg::SearchMatchClosed))
                .content(StackPanel::new().spacing(8.0).min_width(480.0).children((
                    TextBlock::new()
                        .text(format!("{} projects match. Pick the right one:", d.matches.len())),
                    ListView::new()
                        .selection_mode(ListViewSelectionMode::Single)
                        .selected_index(Some(d.picked))
                        .max_height(260.0)
                        .on_selection_changed(context.callback(Msg::SearchMatchSelected))
                        .collection_slot(ListViewSlot::Items, items),
                )))
        }
    }

    fn settings_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(d) = self.settings_dialog.as_ref() else {
            return ContentDialog::new().is_open(false).into();
        };

        let entry_rows: Vec<KeyedView> = if d.preserved.is_empty() {
            vec![KeyedView::new(
                "empty",
                TextBlock::new()
                    .text("No entries: Pull removes everything.")
                    .font_size(12.0)
                    .foreground(self.muted_color())
                    .text_wrapping(TextWrapping::Wrap),
            )]
        } else {
            d.preserved
                .iter()
                .map(|entry| {
                    let removed = entry.clone();
                    KeyedView::new(
                        format!("entry:{entry}"),
                        Grid::new()
                            .columns([GridLength::STAR, GridLength::Auto])
                            .column_spacing(8.0)
                            .children((
                                TextBlock::new()
                                    .text(entry.as_str())
                                    // Wrap rather than trim: a tooltip here faults the reactor.
                                    .text_wrapping(TextWrapping::Wrap)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .grid_column(0),
                                compact_btn(
                                    None,
                                    true,
                                    on_click(context, move || {
                                        Msg::SettingsEntryRemove(removed.clone())
                                    }),
                                )
                                .grid_column(1)
                                .automation_name(format!("Remove {entry}"))
                                .content("Remove"),
                            )),
                    )
                })
                .collect()
        };

        let entry_list = Border::new()
            .background(ThemeBrush::CardBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::uniform(1.0))
            .corner_radius(CornerRadius::uniform(4.0))
            .content(
                ScrollViewer::new()
                    .height(140.0)
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .content(
                        StackPanel::new()
                            .spacing(4.0)
                            // Right inset keeps the scroll bar off the Remove buttons.
                            .margin(Thickness::new(8.0, 6.0, 16.0, 6.0))
                            .keyed_children(entry_rows),
                    ),
            );

        // Enter adds the typed entry; the dialog itself has no default button.
        let add_row = Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(8.0)
            .key_accelerators(KeyAccelerators::new([KeyAccelerator::new(
                AcceleratorKey::Enter,
                AcceleratorModifiers::None,
                on_click(context, || Msg::SettingsEntryAdd),
            )]))
            .children((
                TextBox::new()
                    .text(&d.new_entry)
                    .placeholder_text("e.g. docs/notes.txt")
                    .grid_column(0)
                    .on_text_changed(context.callback(Msg::SettingsEntryChanged)),
                compact_btn(
                    Some(64.0),
                    !d.new_entry.trim().is_empty(),
                    on_click(context, || Msg::SettingsEntryAdd),
                )
                .grid_column(1)
                .content("Add"),
            ));

        let (entry_hint, entry_hint_color) = match &d.entry_error {
            Some(error) => (error.as_str(), RED),
            None => ("Paths are relative to the project folder.", self.muted_color()),
        };

        let auto_archive_row = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                CheckBox::new()
                    .is_checked(d.auto_archive_enabled)
                    .on_is_checked_changed(context.callback(Msg::SettingsAutoArchiveToggled))
                    .vertical_alignment(VerticalAlignment::Center)
                    .content("Archive untouched scripts after"),
                TextBox::new()
                    .text(&d.auto_archive_days)
                    .is_enabled(d.auto_archive_enabled)
                    .width(64.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .on_text_changed(context.callback(Msg::SettingsAutoArchiveDaysChanged)),
                TextBlock::new()
                    .text("days")
                    .vertical_alignment(VerticalAlignment::Center),
            ));

        let auto_delete_row = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                CheckBox::new()
                    .is_checked(d.auto_delete_archived_enabled)
                    .on_is_checked_changed(context.callback(Msg::SettingsAutoDeleteToggled))
                    .vertical_alignment(VerticalAlignment::Center)
                    .content("Delete from archive list after"),
                TextBox::new()
                    .text(&d.auto_delete_archived_days)
                    .is_enabled(d.auto_delete_archived_enabled)
                    .width(64.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .on_text_changed(context.callback(Msg::SettingsAutoDeleteDaysChanged)),
                TextBlock::new()
                    .text("days")
                    .vertical_alignment(VerticalAlignment::Center),
            ));

        let project_dir_box = TextBox::new()
            .text(&d.project_dir)
            .placeholder_text(util::default_dir().to_string_lossy().into_owned())
            .on_text_changed(context.callback(Msg::SettingsProjectDirChanged));

        ContentDialog::new()
            .is_open(open)
            .title("Settings")
            .primary_button_text("Save")
            .close_button_text("Cancel")
            .on_closed(context.callback(Msg::SettingsDialogClosed))
            .content(StackPanel::new().spacing(8.0).min_width(440.0).children((
                TextBlock::new()
                    .text("Project folder")
                    .font_weight(FontWeight::SEMI_BOLD),
                project_dir_box,
                TextBlock::new()
                    .text(r"Add Project creates new projects inside this folder. Empty = default: D:\PROGRAM\@App-Script, or Documents\Apps Script when there is no drive D:.")
                    .font_size(12.0)
                    .foreground(self.muted_color())
                    .text_wrapping(TextWrapping::Wrap),
                Rectangle::new()
                    .height(1.0)
                    .fill(self.divider_color())
                    .margin(Thickness::xy(0.0, 4.0)),
                TextBlock::new()
                    .text("Files/folders to keep on Pull")
                    .font_weight(FontWeight::SEMI_BOLD),
                entry_list,
                add_row,
                TextBlock::new()
                    .text(entry_hint)
                    .font_size(12.0)
                    .foreground(entry_hint_color)
                    .text_wrapping(TextWrapping::Wrap),
                Rectangle::new()
                    .height(1.0)
                    .fill(self.divider_color())
                    .margin(Thickness::xy(0.0, 4.0)),
                TextBlock::new()
                    .text("Auto-Archive")
                    .font_weight(FontWeight::SEMI_BOLD),
                auto_archive_row,
                auto_delete_row,
                TextBlock::new()
                    .text("Checks ASPM actions and local file modified times. Pinned scripts are excluded. Local folders on disk are never deleted.")
                    .font_size(12.0)
                    .foreground(self.muted_color())
                    .text_wrapping(TextWrapping::Wrap),
                Button::new()
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .margin(Thickness::new(0.0, 4.0, 0.0, 0.0))
                    .on_click(on_click(context, || Msg::SettingsResetDefault))
                    .content("Reset Default"),
            )))
    }

    fn run_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(d) = self.run_dialog.as_ref() else {
            return ContentDialog::new().is_open(false).into();
        };
        let project_name = self
            .projects
            .get(d.index)
            .map(|p| util::format_name_from_path(&p.path))
            .unwrap_or_default();

        let hint = match d.functions.iter().find(|(n, _)| *n == d.name.trim()) {
            Some((_, file)) => format!("in {file}.gs"),
            None => "Not in the local clone: the extension will search every file".into(),
        };

        let filtered = filtered_run_functions(d);
        let selected_idx = filtered.iter().position(|(n, _)| *n == d.name.trim());

        let mut children: Vec<KeyedView> = vec![
            KeyedView::new(
                "fn_input",
                StackPanel::new().spacing(4.0).children((
                    TextBlock::new().text("Function:").font_size(12.5),
                    TextBox::new()
                        .text(&d.name)
                        .placeholder_text("Enter or pick a function name")
                        .on_text_changed(context.callback(Msg::RunNameChanged)),
                    TextBlock::new()
                        .text(hint)
                        .font_size(12.0)
                        .foreground(self.muted_color())
                        .text_wrapping(TextWrapping::Wrap),
                )),
            ),
        ];

        if !d.functions.is_empty() {
            let list_items = filtered.iter().map(|(name, file)| {
                KeyedView::new(
                    format!("fn:{name}:{file}"),
                    ListViewItem::new()
                        .tag(name.clone())
                        .content(TextBlock::new().text(format!("{name}   ({file}.gs)"))),
                )
            });
            children.push(KeyedView::new(
                "fn_list",
                Border::new()
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(Thickness::uniform(1.0))
                    .corner_radius(CornerRadius::uniform(4.0))
                    .content(
                        ListView::new()
                            .selection_mode(ListViewSelectionMode::Single)
                            .selected_index(selected_idx)
                            .max_height(180.0)
                            .on_selection_changed(context.callback(Msg::RunFunctionPicked))
                            .collection_slot(ListViewSlot::Items, list_items),
                    ),
            ));
        }

        children.push(KeyedView::new(
            "reload_cb",
            CheckBox::new()
                .is_checked(d.reload)
                .on_is_checked_changed(context.callback(Msg::RunReloadToggled))
                .content("Reload the editor tab first (picks up pushed code)"),
        ));

        ContentDialog::new()
            .is_open(open)
            .title(format!("Run Function - {project_name}"))
            .primary_button_text("Run in Chrome")
            .close_button_text("Cancel")
            .on_closed(context.callback(Msg::RunDialogClosed))
            .content(StackPanel::new().spacing(8.0).min_width(440.0).keyed_children(children))
    }

    fn delete_confirm_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(d) = self.delete_confirm.as_ref().filter(|d| d.index < self.projects.len()) else {
            return ContentDialog::new().is_open(false).into();
        };
        let path = &self.projects[d.index].path;
        let name = util::format_name_from_path(path);
        let note = match &d.blocked {
            Some(reason) => format!("The folder on disk can't be deleted from here. {reason}"),
            None if d.delete_folder => format!("This folder and everything in it moves to the Recycle Bin:\n{path}"),
            None => format!("The project folder on disk is not touched:\n{path}"),
        };
        ContentDialog::new()
            .is_open(open)
            .title("Confirm")
            .primary_button_text("Delete")
            .close_button_text("Cancel")
            .on_closed(context.callback(Msg::DeleteConfirmClosed))
            .content(StackPanel::new().spacing(6.0).children((
                TextBlock::new()
                    .text(format!("Delete \"{name}\" from the list?"))
                    .text_wrapping(TextWrapping::Wrap),
                CheckBox::new()
                    .is_checked(d.delete_folder)
                    .is_enabled(d.blocked.is_none())
                    .on_is_checked_changed(context.callback(Msg::DeleteFolderToggled))
                    .content("Also delete folder on disk"),
                TextBlock::new()
                    .text(note)
                    .text_wrapping(TextWrapping::Wrap)
                    .font_size(12.0)
                    .foreground(self.muted_color()),
            )))
    }

    fn clone_conflict_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(conflict) = self.clone_conflicts.front() else {
            return ContentDialog::new().is_open(false).into();
        };
        let name = util::format_name_from_path(&conflict.project.path);
        let files: Vec<String> = conflict.files.iter().map(|f| f.display().to_string()).collect();
        ContentDialog::new()
            .is_open(open)
            .title("Conflicting .clasp.json")
            .primary_button_text("Delete & Pull")
            .secondary_button_text("Keep & Pull")
            .close_button_text("Cancel")
            .on_closed(context.callback(Msg::CloneConflictClosed))
            .content(StackPanel::new().spacing(8.0).min_width(400.0).children((
                TextBlock::new()
                    .text(format!(
                        "These files are outside \"{name}\" and can make clasp pull into the wrong folder:"
                    ))
                    .text_wrapping(TextWrapping::Wrap),
                TextBlock::new()
                    .text(files.join("\n"))
                    .text_wrapping(TextWrapping::Wrap)
                    .is_text_selection_enabled(true),
                TextBlock::new()
                    .text("Deleting them is permanent. Keep them if another project uses them.")
                    .text_wrapping(TextWrapping::Wrap)
                    .font_size(12.0)
                    .foreground(self.muted_color()),
            )))
    }

    fn push_prompt_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(question) = &self.push_prompt else {
            return ContentDialog::new().is_open(false).into();
        };
        let PushQuestion { job, manifest, .. } = question;
        let prompt = question.prompt;
        let (yes, no) = match prompt {
            clasp::PushPrompt::ManifestOverwrite => ("Push & Overwrite", "Skip Push"),
            clasp::PushPrompt::Login => ("Login", "Cancel"),
            clasp::PushPrompt::EnableApi => ("Retry Push", "Cancel"),
        };

        let mut items: Vec<KeyedView> = vec![
            KeyedView::new(
                "name",
                TextBlock::new().text(&job.name).font_weight(FontWeight::SEMI_BOLD),
            ),
            KeyedView::new(
                "question",
                TextBlock::new()
                    .text(question.text())
                    .text_wrapping(TextWrapping::Wrap)
                    .is_text_selection_enabled(true),
            ),
        ];
        if let Some(m) = manifest {
            items.extend(self.manifest_diff_rows(m));
        }
        if prompt == clasp::PushPrompt::EnableApi {
            items.push(KeyedView::new(
                "api_link",
                HyperlinkButton::new()
                    .on_click(on_click(context, || Msg::PushPromptOpenUrl))
                    .content(clasp::APPS_SCRIPT_SETTINGS_URL),
            ));
        }

        ContentDialog::new()
            .is_open(open)
            .title(prompt.title())
            .primary_button_text(yes)
            // An empty text hides the button
            .secondary_button_text(if manifest.is_some() { "Use Google's & Push" } else { "" })
            .close_button_text(no)
            .on_closed(context.callback(Msg::PushPromptClosed))
            .content(StackPanel::new().spacing(8.0).min_width(400.0).keyed_children(items))
    }

    /// The legend and text diff of appsscript.json, for the push questions.
    fn manifest_diff_rows(&self, m: &sync::ManifestDiff) -> Vec<KeyedView> {
        vec![
            KeyedView::new(
                "manifest_legend",
                TextBlock::new()
                    .text("appsscript.json:   - Google (remote)    + local")
                    .font_size(11.5)
                    .foreground(self.muted_color()),
            ),
            KeyedView::new(
                "manifest_diff",
                Border::new()
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(Thickness::uniform(1.0))
                    .corner_radius(CornerRadius::uniform(4.0))
                    .content(
                        ScrollViewer::new()
                            .height(220.0)
                            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                            .content(self.diff_text_view(&m.file)),
                    ),
            ),
        ]
    }

    fn sync_prompt_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(prompt) = &self.sync_prompt else {
            return ContentDialog::new().is_open(false).into();
        };
        let (primary, secondary) = prompt.buttons();
        let mut items: Vec<KeyedView> = vec![
            KeyedView::new(
                "name",
                TextBlock::new()
                    .text(util::format_name_from_path(&prompt.project.path))
                    .font_weight(FontWeight::SEMI_BOLD),
            ),
            KeyedView::new(
                "question",
                TextBlock::new()
                    .text(prompt.question())
                    .text_wrapping(TextWrapping::Wrap)
                    .is_text_selection_enabled(true),
            ),
        ];
        if let Some(m) = &prompt.manifest {
            items.extend(self.manifest_diff_rows(m));
        }
        ContentDialog::new()
            .is_open(open)
            .title(prompt.title())
            .primary_button_text(primary)
            .secondary_button_text(secondary)
            .close_button_text("Cancel")
            .on_closed(context.callback(Msg::SyncPromptClosed))
            .content(StackPanel::new().spacing(8.0).min_width(400.0).keyed_children(items))
    }

    fn diff_colors(&self) -> [(Color, Color); 4] {
        // (background, foreground) for header, context, removed, added
        match self.color_scheme {
            ColorScheme::Light => [
                (Color::rgb(0xee, 0xf2, 0xf7), Color::rgb(0x55, 0x66, 0x88)),
                (Color::argb(0x00, 0, 0, 0), Color::rgb(0x33, 0x33, 0x33)),
                (Color::rgb(0xfd, 0xe8, 0xe8), Color::rgb(0xa1, 0x26, 0x1a)),
                (Color::rgb(0xe6, 0xf6, 0xea), Color::rgb(0x1b, 0x6e, 0x35)),
            ],
            ColorScheme::Dark => [
                (Color::rgb(0x26, 0x2c, 0x38), Color::rgb(0x9a, 0xaa, 0xc8)),
                (Color::argb(0x00, 0, 0, 0), Color::rgb(0xcc, 0xcc, 0xcc)),
                (Color::rgb(0x45, 0x1e, 0x1e), Color::rgb(0xff, 0xa1, 0x98)),
                (Color::rgb(0x1a, 0x3b, 0x25), Color::rgb(0x8e, 0xe0, 0xa4)),
            ],
        }
    }

    /// Unified diff of one file, remote -> local, as colored blocks of lines.
    fn diff_text_view(&self, file: &sync::FileDiff) -> View {
        const MAX_LINES: usize = 1500;
        let empty = String::new();
        let old = file.remote_text.as_ref().unwrap_or(&empty);
        let new = file.local_text.as_ref().unwrap_or(&empty);
        let lines = sync::unified(old, new, 3);
        let colors = self.diff_colors();
        let mut blocks: Vec<KeyedView> = Vec::new();
        let mut shown = 0;
        let mut i = 0;
        while i < lines.len() && shown < MAX_LINES {
            let kind = lines[i].0;
            let mut text = String::new();
            while i < lines.len() && lines[i].0 == kind && shown < MAX_LINES {
                let prefix = match kind {
                    sync::LineKind::Header => "",
                    sync::LineKind::Context => "  ",
                    sync::LineKind::Removed => "- ",
                    sync::LineKind::Added => "+ ",
                };
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(prefix);
                text.push_str(&lines[i].1);
                i += 1;
                shown += 1;
            }
            let (bg, fg) = colors[match kind {
                sync::LineKind::Header => 0,
                sync::LineKind::Context => 1,
                sync::LineKind::Removed => 2,
                sync::LineKind::Added => 3,
            }];
            blocks.push(KeyedView::new(
                format!("blk:{}", blocks.len()),
                Border::new().background(bg).padding(Thickness::xy(6.0, 1.0)).content(
                    TextBlock::new()
                        .text(text)
                        .font_size(12.0)
                        .foreground(fg)
                        .text_wrapping(TextWrapping::Wrap)
                        .is_text_selection_enabled(true),
                ),
            ));
        }
        if lines.is_empty() {
            blocks.push(KeyedView::new(
                "blk:same",
                TextBlock::new()
                    .text("Only whitespace or JSON formatting differs.")
                    .font_size(12.0)
                    .foreground(self.muted_color()),
            ));
        } else if i < lines.len() {
            blocks.push(KeyedView::new(
                "blk:more",
                TextBlock::new()
                    .text(format!("... {} more lines not shown", lines.len() - i))
                    .font_size(12.0)
                    .foreground(self.muted_color()),
            ));
        }
        StackPanel::new().keyed_children(blocks).into()
    }

    fn diff_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(d) = self.diff_dialog.as_ref() else {
            return ContentDialog::new().is_open(false).into();
        };
        let name = util::format_name_from_path(&d.project.path);
        let busy = d.loading || self.cloning.contains(&d.project.path);
        let report = d.report.as_ref();
        let has_base = report.is_some_and(|r| r.has_base);
        let local_changes = report.is_some_and(|r| r.files.iter().any(|f| f.local.is_some()));
        let remote_changes = report.is_some_and(|r| r.files.iter().any(|f| f.remote.is_some()));
        let stash_count = report.map_or(0, |r| r.stash_count);

        let (status, status_color) = if let Some(e) = &d.error {
            (e.clone(), RED)
        } else if d.loading && report.is_none() {
            ("Reading local files and fetching from Google...".to_string(), self.muted_color())
        } else if let Some(r) = report {
            let mut text = if r.files.is_empty() {
                "Local files match Google.".to_string()
            } else {
                format!("{} file(s) differ between local and Google.", r.files.len())
            };
            if !r.has_base {
                text.push_str(" No sync base yet: Pull or Push once to enable Merge, Stash and Discard.");
            }
            if let Some(label) = &r.stash_label {
                text.push_str(&format!(" Newest stash: {label}."));
            }
            (text, self.muted_color())
        } else {
            (String::new(), self.muted_color())
        };

        let mut rows: Vec<KeyedView> = vec![KeyedView::new(
            "status",
            StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                ProgressRing::new().width(18.0).height(18.0).is_active(busy).vertical_alignment(VerticalAlignment::Center),
                TextBlock::new()
                    .text(status)
                    .font_size(12.5)
                    .foreground(status_color)
                    .text_wrapping(TextWrapping::Wrap)
                    .max_width(470.0)
                    .vertical_alignment(VerticalAlignment::Center),
            )),
        )];

        if let Some(notice) = &d.notice {
            rows.push(KeyedView::new(
                "notice",
                Border::new()
                    .background(ThemeBrush::CardBackground)
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(Thickness::uniform(1.0))
                    .corner_radius(CornerRadius::uniform(4.0))
                    .padding(Thickness::xy(8.0, 6.0))
                    .content(
                        TextBlock::new()
                            .text(notice.as_str())
                            .font_size(12.0)
                            .text_wrapping(TextWrapping::Wrap)
                            .is_text_selection_enabled(true),
                    ),
            ));
        }

        // No tooltips in this dialog: windows-reactor 0.100 fails with StructureUnsupported when a
        // ContentDialog with tooltips re-renders, which closes the whole app (notes/gotchas.md).
        let action = |label: &'static str, enabled: bool, op: SyncOp| -> View {
            compact_btn(None, enabled && !busy, on_click(context, move || Msg::DiffOp(op.clone()))).content(label).into()
        };
        rows.push(KeyedView::new(
            "actions",
            StackPanel::new().orientation(Orientation::Horizontal).spacing(4.0).children((
                compact_btn(None, !busy, on_click(context, || Msg::DiffRefresh)).content("Refresh"),
                action("Merge", has_base && remote_changes, SyncOp::Merge),
                action("Stash", has_base && local_changes, SyncOp::Stash),
                compact_btn(None, stash_count > 0 && !busy, on_click(context, || Msg::DiffOp(SyncOp::StashPop)))
                    .content(if stash_count > 0 { format!("Stash Pop ({stash_count})") } else { "Stash Pop".into() }),
                action("Drop Stash", stash_count > 0, SyncOp::StashDrop),
                action("Discard", has_base && local_changes, SyncOp::Discard),
            )),
        ));

        if let Some((state, unresolved)) = report.and_then(|r| r.merge.as_ref()) {
            let theirs = if state.theirs_label == "STASH" { "Stash" } else { "Google" };
            let selected_path = report
                .filter(|r| !r.files.is_empty())
                .map(|r| r.files[d.selected.min(r.files.len() - 1)].path.clone())
                .filter(|p| unresolved.contains(p));
            let file_btn = |label: String, op: Option<SyncOp>| -> View {
                let enabled = op.is_some() && !busy;
                compact_btn(None, enabled, on_click(context, move || match &op {
                    Some(op) => Msg::DiffOp(op.clone()),
                    None => Msg::DiffRefresh,
                }))
                .content(label)
                .into()
            };
            rows.push(KeyedView::new(
                "merge",
                Border::new()
                    .background(ThemeBrush::CardBackground)
                    .border_brush(ORANGE)
                    .border_thickness(Thickness::uniform(1.0))
                    .corner_radius(CornerRadius::uniform(4.0))
                    .padding(Thickness::xy(8.0, 6.0))
                    .content(StackPanel::new().spacing(6.0).children((
                        TextBlock::new()
                            .text(format!(
                                "Merge in progress: {} file(s) still in conflict: {}\n{}",
                                unresolved.len(),
                                unresolved.join(", "),
                                match &selected_path {
                                    Some(p) => format!(
                                        "Use Local / Use {theirs} keeps one whole version of {p}. \
                                         Abort Merge puts every file back as it was before the merge."
                                    ),
                                    None => "Select a conflicted file to keep one whole version of it. \
                                             Abort Merge puts every file back as it was before the merge."
                                        .to_string(),
                                }
                            ))
                            .font_size(12.0)
                            .text_wrapping(TextWrapping::Wrap),
                        StackPanel::new().orientation(Orientation::Horizontal).spacing(4.0).children((
                            file_btn(
                                "Use Local".into(),
                                selected_path.clone().map(SyncOp::UseLocal),
                            ),
                            file_btn(
                                format!("Use {theirs}"),
                                selected_path.clone().map(SyncOp::UseRemote),
                            ),
                            file_btn(
                                "Abort Merge".into(),
                                Some(SyncOp::AbortMerge),
                            ),
                        )),
                    ))),
            ));
        }

        if let Some(r) = report.filter(|r| !r.files.is_empty()) {
            let selected = d.selected.min(r.files.len() - 1);
            let items = r.files.iter().map(|f| {
                KeyedView::new(
                    format!("file:{}", f.path),
                    ListViewItem::new().tag(f.path.clone()).content(
                        TextBlock::new()
                            .text(format!("{}   —   {}", f.path, f.summary(r.has_base)))
                            .text_trimming(TextTrimming::CharacterEllipsis),
                    ),
                )
            });
            rows.push(KeyedView::new(
                "files",
                Border::new()
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(Thickness::uniform(1.0))
                    .corner_radius(CornerRadius::uniform(4.0))
                    .content(
                        ListView::new()
                            .selection_mode(ListViewSelectionMode::Single)
                            .selected_index(Some(selected))
                            .max_height(130.0)
                            .on_selection_changed(context.callback(Msg::DiffFileSelected))
                            .collection_slot(ListViewSlot::Items, items),
                    ),
            ));
            rows.push(KeyedView::new(
                "legend",
                TextBlock::new()
                    .text("- Google (remote)    + local")
                    .font_size(11.5)
                    .foreground(self.muted_color()),
            ));
            let file = &r.files[selected];
            rows.push(KeyedView::new(
                format!("diff:{}", file.path),
                Border::new()
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(Thickness::uniform(1.0))
                    .corner_radius(CornerRadius::uniform(4.0))
                    .content(
                        ScrollViewer::new()
                            .height(280.0)
                            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                            .content(self.diff_text_view(file)),
                    ),
            ));
        }

        let cloning = self.cloning.contains(&d.project.path);
        ContentDialog::new()
            .is_open(open)
            .title(format!("Diff - {name}"))
            .primary_button_text("Push")
            .secondary_button_text("Pull")
            .close_button_text("Close")
            .is_primary_button_enabled(!cloning)
            .is_secondary_button_enabled(!cloning)
            .on_closed(context.callback(Msg::DiffDialogClosed))
            .content(StackPanel::new().spacing(8.0).width(500.0).keyed_children(rows))
    }

    fn onboarding_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some(step) = self.onboarding else {
            return ContentDialog::new().is_open(false).into();
        };
        let installing_runtime;
        let (title, body, primary, secondary, close) = match step {
            Onboarding::NeedRuntime => (
                "Install a JavaScript runtime",
                "ASPM clones, pushes and runs projects with Google's clasp, which needs Node.js or Bun. \
                 Neither was found.\n\nPick one and ASPM installs it with winget, then installs clasp. \
                 Node.js is what clasp supports officially; Bun is smaller and runs clasp as well.\n\n\
                 Or install one yourself, then click Check again:",
                Some("Install Node.js"),
                Some("Install Bun"),
                "Later",
            ),
            Onboarding::Checking => ("Install a JavaScript runtime", "Looking for Node.js, Bun and clasp...", None, None, "Hide"),
            Onboarding::InstallingRuntime(runtime) => {
                installing_runtime = format!(
                    "Installing {} with winget. Windows may ask for permission. Its output appears in the log.",
                    runtime.name()
                );
                ("Installing runtime", installing_runtime.as_str(), None, None, "Hide")
            }
            Onboarding::NeedClasp(_) => (
                "Install clasp",
                "ASPM clones, pushes and runs projects with Google's clasp, which is not installed yet.\n\n\
                 Install it now? ASPM runs:",
                Some("Install clasp"),
                None,
                "Later",
            ),
            Onboarding::Installing(_) => (
                "Installing clasp",
                "Running the command below. Its output appears in the log.",
                None,
                None,
                "Hide",
            ),
            Onboarding::NeedLogin => (
                "Log in to clasp",
                "clasp is installed. Log in with your Google account so ASPM can reach your \
                 Apps Script projects. A browser window opens for sign-in.\n\n\
                 Also switch on \"Google Apps Script API\" in your Apps Script settings:",
                Some("Log In"),
                None,
                "Later",
            ),
            Onboarding::LoggingIn => (
                "Log in to clasp",
                "Finish the Google sign-in in your browser...",
                None,
                None,
                "Hide",
            ),
        };

        let mut items: Vec<KeyedView> = vec![KeyedView::new(
            "body",
            TextBlock::new().text(body).text_wrapping(TextWrapping::Wrap).max_width(440.0),
        )];
        let link = |key: &str, text: &str, msg: fn() -> Msg| {
            KeyedView::new(key, HyperlinkButton::new().on_click(on_click(context, msg)).content(text))
        };
        let busy = || {
            KeyedView::new(
                "busy",
                ProgressRing::new()
                    .width(24.0)
                    .height(24.0)
                    .is_active(true)
                    .horizontal_alignment(HorizontalAlignment::Left),
            )
        };
        match step {
            Onboarding::NeedRuntime => {
                items.push(link("node", "Download Node.js", || {
                    Msg::OnboardingOpenUrl(clasp::Runtime::Node.download_url())
                }));
                items.push(link("bun", "Install Bun", || {
                    Msg::OnboardingOpenUrl(clasp::Runtime::Bun.download_url())
                }));
                items.push(link("recheck", "Check again", || Msg::OnboardingRecheck));
            }
            Onboarding::NeedClasp(command) | Onboarding::Installing(command) => items.push(KeyedView::new(
                "command",
                TextBlock::new()
                    .text(command)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .is_text_selection_enabled(true),
            )),
            Onboarding::NeedLogin => items.push(link("link", clasp::APPS_SCRIPT_SETTINGS_URL, || {
                Msg::PushPromptOpenUrl
            })),
            Onboarding::Checking | Onboarding::InstallingRuntime(_) | Onboarding::LoggingIn => {
                items.push(busy())
            }
        }

        let mut dialog = ContentDialog::new()
            .is_open(open)
            .title(title)
            .close_button_text(close)
            .on_closed(context.callback(Msg::OnboardingClosed));
        if let Some(primary) = primary {
            dialog = dialog.primary_button_text(primary);
        }
        if let Some(secondary) = secondary {
            dialog = dialog.secondary_button_text(secondary);
        }
        dialog.content(StackPanel::new().spacing(8.0).min_width(400.0).keyed_children(items))
    }

    /// Looks for a runtime and clasp again, keeping the dialog open while it does.
    fn recheck_setup(&mut self) {
        self.onboarding = Some(Onboarding::Checking);
        spawn_setup_check(self.notifier.clone());
    }

    /// Acts on the onboarding dialog's buttons. "Later"/"Hide" just closes it; a running
    /// install or login carries on and reopens the dialog when it finishes.
    fn resolve_onboarding(&mut self, result: ContentDialogResult) {
        let Some(step) = self.onboarding.take() else {
            return;
        };
        let choice = match result {
            ContentDialogResult::Primary => 1,
            ContentDialogResult::Secondary => 2,
            _ => 0,
        };
        if choice == 0 {
            if matches!(step, Onboarding::NeedRuntime | Onboarding::NeedClasp(_) | Onboarding::NeedLogin) {
                self.notifier.log("clasp setup skipped. It is offered again the next time ASPM starts.");
            }
            return;
        }
        let n = self.notifier.clone();
        match step {
            Onboarding::NeedRuntime => {
                let runtime = if choice == 1 { clasp::Runtime::Node } else { clasp::Runtime::Bun };
                self.onboarding = Some(Onboarding::InstallingRuntime(runtime));
                thread::spawn(move || {
                    let command = runtime.install_command();
                    n.log(format!("\n> {command}"));
                    run_logged(&n, command, None);
                    let setup = clasp::check_setup();
                    if setup == clasp::Setup::NeedRuntime {
                        n.log(format!(
                            "FAILED: {} was not installed. Opening its download page; install it, then click Check again.",
                            runtime.name()
                        ));
                        open_url(runtime.download_url());
                    } else {
                        n.log(format!("SUCCESS: {} installed.", runtime.name()));
                    }
                    n.send(AppEvent::Setup(setup));
                });
            }
            Onboarding::NeedClasp(command) => {
                self.onboarding = Some(Onboarding::Installing(command));
                thread::spawn(move || {
                    n.log(format!("\n> {command}"));
                    let ran = run_logged(&n, command, None);
                    let ok = ran && clasp::check_setup() == clasp::Setup::Ready;
                    n.log(if ok { "SUCCESS: clasp installed." } else { "FAILED: clasp was not installed. Check log above." });
                    n.send(AppEvent::ClaspInstalled(command, ok));
                });
            }
            Onboarding::NeedLogin => {
                self.onboarding = Some(Onboarding::LoggingIn);
                thread::spawn(move || {
                    n.log("> clasp login (finish the Google sign-in in your browser)...");
                    let ok = run_logged(&n, "clasp login", None) && clasp::is_logged_in();
                    n.log(if ok { "SUCCESS: clasp logged in." } else { "FAILED: clasp login did not complete." });
                    n.send(AppEvent::ClaspLoggedIn(ok));
                });
            }
            Onboarding::Checking | Onboarding::InstallingRuntime(_) | Onboarding::Installing(_) | Onboarding::LoggingIn => {}
        }
    }

    fn message_dialog_view(&self, context: &ViewContext<Self>, open: bool) -> View {
        let Some((title, body)) = self.messages.front() else {
            return ContentDialog::new().is_open(false).into();
        };
        ContentDialog::new()
            .is_open(open)
            .title(title.as_str())
            .close_button_text("OK")
            .on_closed(context.callback(|_| Msg::MessageClosed))
            .content(
                TextBlock::new()
                    .text(body.as_str())
                    .text_wrapping(TextWrapping::Wrap)
                    .is_text_selection_enabled(true)
                    .max_width(440.0),
            )
    }

    // ---- clone / push / open on IDE --------------------------------------------------------------

    /// Pull (formerly "Clone Ulang") for one project row.
    fn start_pull(&mut self, index: usize, mode: PullMode) {
        let project = self.projects[index].clone();
        if !self.cloning.insert(project.path.clone()) {
            return;
        }
        self.busy_label.insert(project.path.clone(), "Pulling...");
        self.touch_project(index);
        let files = stray_clasp_files(&stray_clasp_locations(), Path::new(&project.path));
        if files.is_empty() {
            self.spawn_pull(project, Vec::new(), mode);
        } else {
            let name = util::format_name_from_path(&project.path);
            self.notifier.log(format!("WAITING: pull of {name} needs your answer in the ASPM window."));
            self.clone_conflicts.push_back(CloneConflict { project, files, mode });
        }
    }

    fn resolve_clone_conflict(&mut self, conflict: CloneConflict, result: ContentDialogResult) {
        let CloneConflict { project, files, mode } = conflict;
        match result {
            ContentDialogResult::Primary => self.spawn_pull(project, files, mode),
            ContentDialogResult::Secondary => self.spawn_pull(project, Vec::new(), mode),
            _ => {
                let name = util::format_name_from_path(&project.path);
                self.notifier.log(format!("Pull of {name} cancelled."));
                self.notifier.send(AppEvent::CloneFinished(project.path));
            }
        }
    }

    /// Deletes `remove_first` (files the user agreed to delete), then pulls the project.
    fn spawn_pull(&self, project: Project, remove_first: Vec<PathBuf>, mode: PullMode) {
        let preserved = self.settings.preserved.clone();
        let n = self.notifier.clone();
        thread::spawn(move || {
            for file in &remove_first {
                match std::fs::remove_file(file) {
                    Ok(()) => n.log(format!("Deleted {}", file.display())),
                    Err(e) => n.log(format!("Could not delete {}: {e}", file.display())),
                }
            }
            pull_project(&project, &preserved, mode, &n);
            n.send(AppEvent::CloneFinished(project.path.clone()));
        });
    }

    // ---- diff / merge / stash -------------------------------------------------------------------

    fn open_diff_dialog(&mut self, project: Project) {
        if !Path::new(&project.path).join(".clasp.json").is_file() {
            self.messages.push_back((
                "Not a Clasp Project".into(),
                format!("No .clasp.json found in:\n{}\n\nRun 'Pull' first.", project.path),
            ));
            return;
        }
        self.diff_dialog = Some(DiffDialog {
            project,
            generation: 0,
            loading: false,
            report: None,
            error: None,
            notice: None,
            selected: 0,
        });
        self.load_diff();
    }

    /// (Re)loads the Diff dialog: reads local files and fetches the remote in the background.
    fn load_diff(&mut self) {
        self.diff_generation += 1;
        let generation = self.diff_generation;
        let Some(d) = self.diff_dialog.as_mut() else {
            return;
        };
        d.generation = generation;
        d.loading = true;
        d.error = None;
        let project = d.project.clone();
        let n = self.notifier.clone();
        thread::spawn(move || {
            let result = build_diff_report(&project);
            n.send(AppEvent::DiffLoaded { generation, result });
        });
    }

    /// Runs Merge / Stash / Stash Pop / Drop Stash / Discard on a project in the background.
    /// `then_push`: a push (with its queued run) to continue once a Merge is done; the run goes on
    /// even when the merge fails or leaves conflicts, with the code already on Google.
    fn start_sync_op(
        &mut self,
        project: Project,
        op: SyncOp,
        from_peer: bool,
        then_push: Option<PushJob>,
    ) -> Result<(), String> {
        if !Path::new(&project.path).join(".clasp.json").is_file() {
            return Err("No .clasp.json found. Run 'Pull' first.".into());
        }
        if !self.cloning.insert(project.path.clone()) {
            return Err("This project is busy. Try again when it finishes.".into());
        }
        self.busy_label.insert(project.path.clone(), op.busy_label());
        if let Some(d) = self.diff_dialog.as_mut().filter(|d| d.project.path == project.path) {
            d.loading = true;
            d.notice = None;
        }
        self.broadcast_state();
        let n = self.notifier.clone();
        thread::spawn(move || {
            let title = op.title();
            let (mut text, ok) = match run_sync_op(&project, op, &n) {
                Ok(text) => (text, true),
                Err(e) => {
                    let name = util::format_name_from_path(&project.path);
                    n.log(format!("FAILED: {name} {}: {e}", title.to_lowercase()));
                    (e, false)
                }
            };
            // Pushes after the merge when it left no conflicts; otherwise runs what Google has
            let next = then_push.map(|job| {
                let clean = ok
                    && sync::read_local(Path::new(&project.path))
                        .is_ok_and(|local| sync::conflicted_files(&local).is_empty());
                (job, clean)
            });
            if let Some((job, clean)) = &next {
                if let Some(run) = &job.then_run {
                    text.push_str(&if *clean {
                        format!("\n\nPushing, then running {}().", run.name)
                    } else {
                        format!(
                            "\n\nRunning {}() with the code already on Google: your changes are pushed once \
                             you resolve the merge and push again.",
                            run.name
                        )
                    });
                }
            }
            n.send(AppEvent::SyncNotice { path: project.path.clone(), title: title.into(), text, from_peer });
            match next {
                Some((job, true)) => push_blocking(&n, job, false),
                Some((job, false)) => {
                    if let Some(run) = job.then_run {
                        n.send(AppEvent::RunWithoutPush(run));
                    }
                }
                None => {}
            }
            n.send(AppEvent::CloneFinished(project.path));
        });
        Ok(())
    }

    fn sync_prompt_payload(&self) -> Option<Value> {
        let prompt = self.sync_prompt.as_ref()?;
        let (primary, secondary) = prompt.buttons();
        Some(json!({
            "type": "sync_prompt",
            "kind": match prompt.kind {
                SyncPromptKind::LocalChanges => "local_changes",
                SyncPromptKind::RemoteChanged => "remote_changed",
            },
            "name": util::format_name_from_path(&prompt.project.path),
            "title": prompt.title(),
            "question": prompt.question(),
            "primary": primary,
            "secondary": secondary,
            "files": prompt.files,
            "projectPath": prompt.project.path,
            "manifest": manifest_payload(prompt.manifest.as_ref()),
        }))
    }

    fn resolve_sync_prompt(&mut self, result: ContentDialogResult) {
        let Some(prompt) = self.sync_prompt.take() else {
            return;
        };
        if let Some(bridge) = &self.bridge {
            bridge.broadcast_to_peers(&json!({"type": "sync_prompt_cleared"}));
        }
        let name = util::format_name_from_path(&prompt.project.path);
        let index = self.find_project_index(&prompt.project.id, &prompt.project.path);
        match (prompt.kind, result) {
            (SyncPromptKind::LocalChanges, ContentDialogResult::Primary | ContentDialogResult::Secondary) => {
                let mode = if result == ContentDialogResult::Primary { PullMode::Stash } else { PullMode::Discard };
                match index {
                    Some(i) => self.start_pull(i, mode),
                    None => self.notifier.log(format!("Pull of {name} cancelled: project not in the list.")),
                }
            }
            (SyncPromptKind::RemoteChanged, ContentDialogResult::Primary) => {
                // A queued run goes on after the merge: push and run, or run Google's code on conflicts
                let job = prompt.job.filter(|j| j.then_run.is_some());
                let run = job.as_ref().and_then(|j| j.then_run.clone());
                if let Err(e) = self.start_sync_op(prompt.project, SyncOp::Merge, false, job) {
                    self.messages.push_back(("Merge".into(), e));
                    if let Some(run) = run {
                        self.run_without_push(run);
                    }
                }
            }
            (SyncPromptKind::RemoteChanged, ContentDialogResult::Secondary) => {
                if let Some(mut job) = prompt.job {
                    job.remote_check = false;
                    spawn_push(self.notifier.clone(), job, false);
                }
            }
            (SyncPromptKind::LocalChanges, _) => self.notifier.log(format!("Pull of {name} cancelled.")),
            (SyncPromptKind::RemoteChanged, _) => {
                self.notifier.log(format!("Push of {name} cancelled."));
                if let Some(run) = prompt.job.and_then(|j| j.then_run) {
                    self.run_without_push(run);
                }
            }
        }
    }

    fn start_push(&mut self, index: usize) {
        let path = PathBuf::from(&self.projects[index].path);
        // Without its own .clasp.json, clasp searches parent folders and could push to the wrong project
        if !path.join(".clasp.json").is_file() {
            self.messages.push_back((
                "Not a Clasp Project".into(),
                format!("No .clasp.json found in:\n{}\n\nRun 'Pull' first.", path.display()),
            ));
            return;
        }
        self.touch_project(index);
        let job = PushJob::new(&self.projects[index], None);
        spawn_push(self.notifier.clone(), job, false);
    }

    fn open_in_ide(&mut self, index: usize, ide: compat::Ide) {
        let path = PathBuf::from(&self.projects[index].path);
        if !path.is_dir() {
            self.messages.push_back((
                "Folder Not Found".into(),
                format!(
                    "Project folder does not exist yet:\n{}\n\nRun 'Pull' first.",
                    path.display()
                ),
            ));
            return;
        }
        let Some(exe) = util::find_ide(ide) else {
            self.messages.push_back((
                format!("{} Not Found", ide.name()),
                format!("Could not find {} on this computer.", ide.name()),
            ));
            return;
        };
        use std::os::windows::process::CommandExt;
        match std::process::Command::new(&exe)
            .arg(&path)
            .creation_flags(0x0800_0000)
            .spawn()
        {
            Ok(_) => {
                self.touch_project(index);
                self.notifier.log(format!("Opening in {}: {}", ide.name(), path.display()));
            }
            Err(e) => self.messages.push_back((format!("{} Error", ide.name()), e.to_string())),
        }
    }

    // ---- add / edit project -------------------------------------------------------------------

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
        let Some(dialog) = self.project_dialog.as_mut() else {
            return;
        };
        let mut text = dialog.input.trim().to_string();
        if text.is_empty() {
            self.messages.push_back((
                "Error".into(),
                "Please enter a Script ID, editor URL or title first".into(),
            ));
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
                let result =
                    clasp::list_scripts().map(|scripts| util::find_scripts_by_title(&text, &scripts));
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
        let saved_version = self
            .project_dialog
            .as_ref()
            .and_then(|d| d.index)
            .and_then(|i| self.projects.get(i))
            .map(|p| p.version.clone());
        let dir = self.settings.project_dir();
        let Some(d) = self.project_dialog.as_mut().filter(|d| d.generation == generation) else {
            return;
        };
        d.busy = None;
        d.loaded = true;
        d.title = title;
        d.version =
            saved_version.filter(|v| versions.list.contains(v)).unwrap_or_else(|| "latest".into());
        d.versions = versions.list;
        d.descriptions = versions.descriptions;
        if d.keep_saved_path {
            d.keep_saved_path = false; // keep the stored path on the first load of an edit
        } else {
            update_path(d, &dir);
        }
    }

    fn on_searched(&mut self, generation: u64, result: Result<Vec<Script>, String>) {
        let Some(d) = self.project_dialog.as_mut().filter(|d| d.generation == generation) else {
            return;
        };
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
        let Some(d) = self.project_dialog.as_mut() else {
            return;
        };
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
                self.warn_shared_folder(existing_idx, None);
            } else {
                self.messages.push_back((
                    "Already Added".into(),
                    format!("\"{}\" is already in the project list.", script.name),
                ));
            }
            return;
        }
        self.projects.push(Project {
            id: script.id.clone(),
            path: self
                .settings
                .project_dir()
                .join(util::to_kebab_case(&script.name))
                .to_string_lossy()
                .into_owned(),
            version: "latest".into(),
            archived: false,
            archived_at: None,
            pinned: false,
            last_touched: Some(util::now_unix()),
        });
        self.save_projects();
        self.notifier.log(format!("Added project: {} ({})", script.name, script.id));
        self.project_dialog = None;
        self.warn_shared_folder(self.projects.len() - 1, None);
    }

    fn save_project(&mut self) {
        let Some(d) = self.project_dialog.as_ref() else {
            return;
        };
        let (archived, archived_at, pinned) = d
            .index
            .and_then(|i| self.projects.get(i))
            .map(|p| (p.archived, p.archived_at, p.pinned))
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
        let (index, moved) = match d.index {
            Some(i) if i < self.projects.len() => {
                let moved = normalize_path(&self.projects[i].path) != normalize_path(&project.path);
                self.projects[i] = project;
                (i, moved)
            }
            _ => {
                self.projects.push(project);
                (self.projects.len() - 1, true)
            }
        };
        self.save_projects();
        self.project_dialog = None;
        if moved {
            self.warn_shared_folder(index, None);
        }
    }

    // ---- settings -----------------------------------------------------------------------------

    fn apply_settings_dialog(&mut self) {
        let Some(d) = self.settings_dialog.as_ref() else {
            return;
        };
        // Text still sitting in the input counts too, so Save never drops it silently.
        let entries = match add_preserved_entry(&d.preserved, &d.new_entry) {
            Ok(entries) => entries,
            Err(e) => {
                self.messages.push_back(("Error".into(), e));
                return;
            }
        };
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
        let project_dir = match config::sanitize_project_dir(&d.project_dir) {
            Ok(dir) => dir,
            Err(e) => {
                self.messages.push_back(("Error".into(), e));
                return;
            }
        };
        let new_settings = Settings {
            preserved: entries,
            auto_archive_enabled: d.auto_archive_enabled,
            auto_archive_days: days,
            auto_delete_archived_enabled: d.auto_delete_archived_enabled,
            auto_delete_archived_days: delete_days,
            project_dir,
        };
        match config::save_settings(&new_settings) {
            Ok(()) => {
                self.settings = new_settings;
                self.settings_dialog = None;
                self.purge_expired_archived();
                self.schedule_auto_archive_check();
                self.broadcast_state();
            }
            Err(e) => self
                .messages
                .push_back(("Error".into(), format!("Could not save settings:\n{e}"))),
        }
    }

    // ---- run in Chrome ------------------------------------------------------------------------

    fn open_run_dialog(&mut self, index: usize) {
        let path = PathBuf::from(&self.projects[index].path);
        let functions = if path.is_dir() { util::list_local_functions(&path) } else { Vec::new() };
        let name = functions.first().map(|(n, _)| n.clone()).unwrap_or_default();
        self.run_dialog = Some(RunDialog { index, functions, name, reload: true });
    }

    fn submit_run_dialog(&mut self) {
        let Some(d) = self.run_dialog.as_ref() else {
            return;
        };
        let name = d.name.trim().to_string();
        let valid = regex::Regex::new(r"^[A-Za-z_$][\w$]*$").unwrap().is_match(&name);
        if !valid {
            self.messages.push_back(("Error".into(), "Enter a function name".into()));
            return;
        }
        let hint = d
            .functions
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, f)| f.clone())
            .unwrap_or_default();
        let Some(project) = self.projects.get(d.index).cloned() else {
            self.run_dialog = None;
            return;
        };
        let (index, reload) = (d.index, d.reload);
        if self.run_function(&project, &name, &hint, reload) {
            self.touch_project(index);
            self.run_dialog = None;
        }
    }

    fn dispatch_run(
        &mut self,
        project: &Project,
        name: &str,
        file_hint: &str,
        reload: bool,
    ) -> Result<(), (&'static str, String)> {
        let Some(target) = self.bridge.as_ref().and_then(|b| b.pick(&project.id)) else {
            return Err(("Chrome Not Connected", NO_CHROME_ERROR.into()));
        };
        let request_id = format!("{:08x}", rand_u32());
        let label = format!("{} > {name}()", util::format_name_from_path(&project.path));
        let msg = json!({
            "type": "run",
            "id": request_id,
            "scriptId": project.id,
            "functionName": name,
            "fileHint": file_hint,
            "reload": reload
        });
        if !target.send(&msg) {
            return Err(("Chrome Bridge Error", "Chrome disconnected".into()));
        }
        let where_ = if target.has_tab { "in its open tab" } else { "(opening the editor tab)" };
        self.notifier.log(format!("\n> Running {label} in Chrome {where_}..."));
        self.pending_runs.insert(
            request_id,
            ActiveRun { label, client_id: target.client_id, script_id: project.id.clone(), stopping: false },
        );
        self.broadcast_state();
        Ok(())
    }

    /// Asks Chrome to stop the project's runs. With none tracked (e.g. started before ASPM
    /// restarted, or by hand in the editor), every Chrome presses Stop in that project's tabs.
    fn stop_run(&mut self, script_id: &str) -> Result<(), String> {
        let Some(bridge) = self.bridge.clone() else {
            return Err(NO_CHROME_ERROR.into());
        };
        let mut sent = 0;
        for (id, run) in self.pending_runs.iter_mut().filter(|(_, r)| r.script_id == script_id) {
            if bridge.send_to_client(run.client_id, &json!({"type": "stop", "id": id, "scriptId": script_id})) {
                run.stopping = true;
                sent += 1;
                self.notifier.log(format!("[{}] Stopping...", run.label));
            }
        }
        if sent == 0 {
            if bridge.broadcast(&json!({"type": "stop", "scriptId": script_id})) == 0 {
                return Err(NO_CHROME_ERROR.into());
            }
            let name = self.project_name(script_id);
            self.notifier.log(format!("\n> Stopping the running function of {name} in Chrome..."));
        }
        self.broadcast_state();
        Ok(())
    }

    fn project_name(&self, script_id: &str) -> String {
        self.projects
            .iter()
            .find(|p| p.id == script_id)
            .map(|p| util::format_name_from_path(&p.path))
            .unwrap_or_else(|| script_id.to_string())
    }

    fn run_function(
        &mut self,
        project: &Project,
        name: &str,
        file_hint: &str,
        reload: bool,
    ) -> bool {
        match self.dispatch_run(project, name, file_hint, reload) {
            Ok(()) => true,
            Err((title, body)) => {
                self.messages.push_back((title.into(), body));
                false
            }
        }
    }

    /// Logs a version warning and shows it once per app run.
    fn warn_version_once(&mut self, key: String, title: &str, warning: String) {
        if self.version_warnings.insert(key) {
            self.notifier.log(format!("WARNING: {warning}"));
            self.messages.push_back((title.into(), warning));
        }
    }

    /// Chrome status, flagging extensions too old for this app.
    fn update_bridge_status(&mut self) {
        let versions = self.bridge.as_ref().map(|b| b.client_versions()).unwrap_or_default();
        // A version only counts once the extension's "hello" has arrived
        let count = versions.len();
        let outdated: Vec<compat::ClientVersion> = versions
            .into_iter()
            .map(|(_, v)| v)
            .filter(|v| v.build.is_some() && v.is_older(compat::MIN_EXTENSION_VERSION))
            .collect();
        self.bridge_status = if count == 0 {
            ("Chrome: not connected".into(), STATUS_GRAY)
        } else if !outdated.is_empty() {
            (format!("Chrome: connected ({count}) - update the ASPM Bridge extension"), ORANGE)
        } else {
            (format!("Chrome: connected ({count})"), OK_GREEN)
        };
        for v in outdated {
            if let Some(warning) = compat::extension_warning(&v) {
                let key = format!("extension:{}", v.build.as_deref().unwrap_or_default());
                self.warn_version_once(key, "Update the Chrome Extension", warning);
            }
        }
    }

    fn on_bridge_clients(&mut self, ids: &[u64]) {
        self.update_bridge_status();
        self.chrome_clients = ids.len();
        // Runs sent to a Chrome that went away will never report back
        let lost: Vec<String> = self
            .pending_runs
            .iter()
            .filter(|(_, r)| !ids.contains(&r.client_id))
            .map(|(k, _)| k.clone())
            .collect();
        for id in lost {
            if let Some(run) = self.pending_runs.remove(&id) {
                self.notifier.log(format!(
                    "FAILED: {}: Chrome disconnected before reporting a result.",
                    run.label
                ));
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

    fn on_bridge_message(&mut self, msg: &Value) {
        if msg["type"] == "hello" {
            // Extensions before 1.1 send no version at all
            if msg["version"].as_str().is_none() {
                if let Some(warning) = compat::extension_warning(&compat::ClientVersion::default()) {
                    self.warn_version_once("extension:".into(), "Update the Chrome Extension", warning);
                }
            }
            self.update_bridge_status();
            self.broadcast_state();
            return;
        }
        if msg["type"] == "refreshed" {
            let count = msg["count"].as_u64().unwrap_or(0);
            if count > 0 {
                let name = self.project_name(msg["scriptId"].as_str().unwrap_or(""));
                let tabs = if count == 1 { "tab" } else { "tabs" };
                self.notifier.log(format!("[{name}] Reloaded {count} editor {tabs} in Chrome"));
            }
            return;
        }
        if msg["type"] == "stop_result" {
            self.on_stop_result(msg);
            return;
        }
        let id = msg["id"].as_str().unwrap_or("");
        let Some(label) = self.pending_runs.get(id).map(|r| r.label.clone()) else {
            return;
        };
        let text = |key: &str| msg[key].as_str().unwrap_or("").to_string();

        match msg["type"].as_str() {
            Some("progress") => match msg["stage"].as_str().unwrap_or("") {
                "needs_attention" => {
                    let detail = Some(text("message"))
                        .filter(|m| !m.is_empty())
                        .unwrap_or_else(|| "A dialog is waiting in the editor.".into());
                    self.notifier.log(format!(
                        "[{label}] Waiting for your confirmation in Chrome: {detail}"
                    ));
                    single_instance::request_user_attention();
                    let body = format!(
                        "{label} needs your confirmation in Chrome (e.g. authorizing the script).\n\n{detail}\n\n\
                         The run continues once you confirm there."
                    );
                    if let Some(bridge) = &self.bridge {
                        bridge.broadcast_to_peers(
                            &json!({"type": "notice", "title": "Confirm in Chrome", "body": body}),
                        );
                    }
                    self.messages.push_back(("Confirm in Chrome".into(), body));
                }
                "needs_file" => {
                    let detail = text("message");
                    self.notifier.log(format!("[{label}] {detail}"));
                    single_instance::request_user_attention();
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
                self.broadcast_state();
                for row in msg["logs"].as_array().into_iter().flatten() {
                    let field = |k: &str| row[k].as_str().unwrap_or("").to_string();
                    self.notifier.log(format!(
                        "    {}  {}  {}",
                        field("time"),
                        field("level"),
                        field("message")
                    ));
                }
                let status = text("status");
                if status == "completed" {
                    self.notifier.log(format!("SUCCESS: {label} completed."));
                } else if status == "stopped" {
                    let detail = text("message");
                    let detail =
                        if detail.is_empty() { String::new() } else { format!(" - {detail}") };
                    self.notifier.log(format!("STOPPED: {label}{detail}"));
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
                    let detail =
                        if detail.is_empty() { String::new() } else { format!(" - {detail}") };
                    self.notifier.log(format!("FAILED: {label}: {reason}{detail}"));
                }
            }
            _ => {}
        }
    }

    fn on_stop_result(&mut self, msg: &Value) {
        let script_id = msg["scriptId"].as_str().unwrap_or("");
        let id = msg["id"].as_str().unwrap_or("");
        let status = msg["status"].as_str().unwrap_or("");
        let detail = msg["message"].as_str().unwrap_or("");
        let label = match self.pending_runs.get(id) {
            Some(run) => run.label.clone(),
            None => self.project_name(script_id),
        };
        match status {
            "stopping" => self.notifier.log(format!("[{label}] {detail}")),
            // Every Chrome answers an untracked stop; only the one with an open tab matters
            "not_running" if id.is_empty() => {}
            _ => {
                if let Some(run) = self.pending_runs.get_mut(id) {
                    run.stopping = false;
                }
                let detail = if detail.is_empty() { status } else { detail };
                self.notifier.log(format!("STOP FAILED: {label}: {detail}"));
                self.broadcast_state();
            }
        }
    }

    fn resolve_push_prompt(&mut self, answer: PushAnswer) {
        let Some(PushQuestion { job, prompt, manifest }) = self.push_prompt.take() else {
            return;
        };
        if let Some(bridge) = &self.bridge {
            bridge.broadcast_to_peers(&json!({"type": "push_prompt_cleared"}));
        }
        let n = self.notifier.clone();
        // Without Google's manifest there is nothing to take, so that answer pushes nothing
        let take_remote = match (answer, manifest) {
            (PushAnswer::UseRemoteManifest, Some(m)) => Some(m.file),
            _ => None,
        };
        let mut yes = answer == PushAnswer::Yes;
        if let Some(file) = take_remote {
            let write = std::collections::BTreeMap::from([(file.path.clone(), file.remote_text)]);
            match sync::apply_writes(&job.path, &write) {
                Ok(()) => {
                    n.log(format!("Took Google's {} into {}.", file.path, job.name));
                    if let Some(bridge) = &self.bridge {
                        let path = job.path.to_string_lossy();
                        bridge.broadcast_to_peers(&json!({"type": "sync_changed", "path": path}));
                    }
                    yes = true;
                }
                Err(e) => {
                    n.log(format!("FAILED: could not write {e}"));
                    self.messages.push_back(("Push".into(), format!("Could not replace appsscript.json:\n{e}")));
                }
            }
        }
        if !yes {
            n.log(format!("Push of {} skipped by user.", job.name));
            if let Some(run) = job.then_run {
                self.run_without_push(run);
            }
            return;
        }
        // The remote was already checked before clasp asked
        let mut job = job;
        job.remote_check = false;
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
}

// ---- UI helpers -------------------------------------------------------------------------------

const MISSING_FOLDER_ERROR: &str = "Project folder not found. Run 'Pull' first.";
const NO_CHROME_ERROR: &str = "No Chrome with the ASPM Bridge extension is connected.\n\n\
    Load the chrome-extension folder in chrome://extensions (Developer mode > Load unpacked) \
    and keep Chrome open.";

fn is_preserved(preserved: &[String], path: &str) -> bool {
    let target = clean::normalize_entry(path);
    preserved.iter().any(|e| clean::normalize_entry(e) == target)
}

/// The preserved list with `path` added or removed; unchanged if it is already that way.
fn with_preserved(preserved: &[String], path: &str, keep: bool) -> Vec<String> {
    let mut out = preserved.to_vec();
    if !keep {
        let target = clean::normalize_entry(path);
        out.retain(|e| clean::normalize_entry(e) != target);
    } else if !is_preserved(preserved, path) {
        out.push(path.to_string());
    }
    out
}

/// Reply to `get_claspignore`: the rules clasp currently applies to this project.
fn claspignore_payload(project: &Project, preserved: &[String], req_id: &str) -> Result<Value, String> {
    let root = Path::new(&project.path);
    if !root.is_dir() {
        return Err(MISSING_FOLDER_ERROR.into());
    }
    let file = claspignore::read(root).map_err(|e| format!("Could not read .claspignore: {e}"))?;
    Ok(json!({
        "type": "claspignore",
        "reqId": req_id,
        "exists": file.is_some(),
        "entries": file.unwrap_or_else(|| claspignore::DEFAULT_RULES.map(String::from).to_vec()),
        "defaults": claspignore::DEFAULT_RULES,
        "keptOnClone": is_preserved(preserved, claspignore::FILE_NAME),
    }))
}

const CLASP_JSON_ERROR: &str = ".clasp.json can't be kept: clasp clone fails if it already exists.";

/// clasp clone refuses to run in a folder that still has this file.
fn is_clasp_json(entry: &str) -> bool {
    clean::normalize_entry(entry) == clean::normalize_entry(".clasp.json")
}

/// The preserved list with `input` appended; blank input and duplicates leave it unchanged.
fn add_preserved_entry(preserved: &[String], input: &str) -> Result<Vec<String>, String> {
    let entries = config::sanitize_preserved(preserved.iter().map(String::as_str).chain([input]));
    if entries.iter().any(|e| is_clasp_json(e)) {
        return Err(CLASP_JSON_ERROR.into());
    }
    Ok(entries)
}

fn on_click(context: &ViewContext<AspmApp>, make: impl Fn() -> Msg + 'static) -> Callback<()> {
    context.callback(move |()| make())
}

fn colored_btn(
    bg: Color,
    hover: Color,
    pressed: Color,
    min_width: Option<f64>,
    enabled: bool,
    on_click: Callback<()>,
) -> Button {
    let overrides = ResourceOverrides::new()
        .set("ButtonBackground", bg)
        .set("ButtonBackgroundPointerOver", hover)
        .set("ButtonBackgroundPressed", pressed)
        .set("ButtonForeground", WHITE)
        .set("ButtonForegroundPointerOver", WHITE)
        .set("ButtonForegroundPressed", WHITE)
        .set("ButtonBorderBrush", bg)
        .set("ButtonBorderBrushPointerOver", hover)
        .set("ButtonBorderBrushPressed", pressed)
        .set("ButtonPadding", Thickness::xy(8.0, 4.0));
    let mut btn = Button::new()
        .resource_overrides(overrides)
        .is_enabled(enabled)
        .on_click(on_click);
    if let Some(w) = min_width {
        btn = btn.min_width(w);
    }
    btn
}

fn compact_btn(min_width: Option<f64>, enabled: bool, on_click: Callback<()>) -> Button {
    let overrides = ResourceOverrides::new().set("ButtonPadding", Thickness::xy(8.0, 4.0));
    let mut btn = Button::new()
        .resource_overrides(overrides)
        .is_enabled(enabled)
        .on_click(on_click);
    if let Some(w) = min_width {
        btn = btn.min_width(w);
    }
    btn
}

fn filtered_run_functions(d: &RunDialog) -> Vec<(String, String)> {
    let filter = d.name.trim().to_lowercase();
    let exact = d.functions.iter().any(|(n, _)| *n == d.name.trim());
    d.functions
        .iter()
        .filter(|(name, _)| exact || filter.is_empty() || name.to_lowercase().contains(&filter))
        .cloned()
        .collect()
}

// ---- domain helpers ---------------------------------------------------------------------------

const SHARED_FOLDER_TITLE: &str = "Folder Already in Use";

/// Paths compare without case, separator style or trailing separator.
fn normalize_path(path: &str) -> String {
    path.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase()
}

/// The entry with this ID and path, else one at this path, else one with this ID. Several entries
/// may share a folder: active ones go before archived ones.
fn find_project(projects: &[Project], id: &str, path: &str) -> Option<usize> {
    let target = normalize_path(path);
    let find = |matches: &dyn Fn(&Project) -> bool| {
        let active = projects.iter().position(|p| !p.archived && matches(p));
        active.or_else(|| projects.iter().position(matches))
    };
    let same_id = |p: &Project| p.id == id;
    let same_path = |p: &Project| normalize_path(&p.path) == target;
    match (id.is_empty(), target.is_empty()) {
        (true, true) => None,
        (false, true) => find(&same_id),
        (true, false) => find(&same_path),
        (false, false) => find(&|p| same_id(p) && same_path(p))
            .or_else(|| find(&same_path))
            .or_else(|| find(&same_id)),
    }
}

/// Names the other entries that use the folder of the project at `index`, if there are any.
fn shared_folder_warning(projects: &[Project], index: usize) -> Option<String> {
    let project = projects.get(index)?;
    let folder = normalize_path(&project.path);
    let others: Vec<String> = projects
        .iter()
        .enumerate()
        .filter(|(i, p)| *i != index && normalize_path(&p.path) == folder)
        .map(|(_, p)| {
            let state = if p.archived { "archived" } else { "active" };
            format!("- {} ({state}), Script ID {}", util::format_name_from_path(&p.path), p.id)
        })
        .collect();
    if others.is_empty() {
        return None;
    }
    Some(format!(
        "The project was saved, but its folder is also used by:\n{}\n\nFolder: {}\n\nDelete the entry you don't use from the ASPM list (keep the folder on disk).",
        others.join("\n"),
        project.path
    ))
}

/// Removes archived (non-pinned) projects that have remained in the archive list strictly longer than `max_days`.
/// Legacy archived projects lacking `archived_at` are seeded with `now` rather than deleted immediately.
fn purge_expired_archived_projects(
    projects: &mut Vec<Project>,
    now: i64,
    max_days: u32,
) -> (Vec<String>, bool) {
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

fn suggested_project_path(dir: &Path, title: &str, version: &str) -> String {
    if title.trim().is_empty() {
        return String::new();
    }
    let mut folder = util::to_kebab_case(title);
    if !version.is_empty() && version != "latest" {
        folder.push_str(&format!("-v{version}"));
    }
    dir.join(folder).to_string_lossy().into_owned()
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

fn update_path(d: &mut ProjectDialog, dir: &Path) {
    let suggested = suggested_project_path(dir, &d.title, &d.version);
    if !suggested.is_empty() {
        d.path = suggested;
    }
}

/// Version descriptions as one bullet per sentence.
fn describe(raw: Option<&String>) -> String {
    let raw = raw.map(String::as_str).unwrap_or("Latest version from Google Apps Script");
    let sentences: Vec<String> = raw
        .split('.')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("• {s}."))
        .collect();
    if sentences.is_empty() { raw.to_string() } else { sentences.join("\n") }
}

fn rand_u32() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    h.finish() as u32
}

fn spawn_push(n: Notifier, job: PushJob, force: bool) {
    thread::spawn(move || push_blocking(&n, job, force));
}

/// Runs `clasp push`; if clasp hit a prompt it can't ask without a terminal, hands it to the UI.
fn push_blocking(n: &Notifier, job: PushJob, force: bool) {
    let name = &job.name.clone();
    n.log(format!("\n> Pushing {name}...{}", if force { " (--force)" } else { "" }));
    let store = sync::Store::for_project(&job.path.to_string_lossy());
    let local = match sync::read_local(&job.path) {
        Ok(tree) => Some(tree),
        Err(e) => {
            n.log(format!("Could not list tracked files ({e}); pushing without sync checks."));
            None
        }
    };
    // Kept from the check below, so a question about the manifest needn't fetch it again
    let mut remote_tree = None;
    if let Some(local) = &local {
        let conflicted = sync::conflicted_files(local);
        if !conflicted.is_empty() {
            let files = list_preview(&conflicted, 12);
            n.log(format!("FAILED: {name} push blocked: unresolved merge conflicts in {}.", conflicted.join(", ")));
            n.message(
                "Unresolved Conflicts",
                format!(
                    "{name} still has merge conflict markers in:\n{files}\n\nResolve them in Diff (Use Local / Use Google, \
                     or the merge tool in WebStorm) or edit the <<<<<<< / ======= / >>>>>>> blocks, then push again. \
                     Abort Merge puts your files back as they were before the merge.{}",
                    match &job.then_run {
                        Some(run) => format!("\n\nRunning {}() with the code already on Google.", run.name),
                        None => String::new(),
                    }
                ),
            );
            if let Some(run) = job.then_run {
                n.send(AppEvent::RunWithoutPush(run));
            }
            return;
        }
        if job.remote_check && job.version == "latest" {
            if let Some(base) = store.load_base() {
                n.log("Checking Google for newer changes...");
                match sync::fetch_remote(&job.script_id, "latest") {
                    Ok(remote) => {
                        // Remote edits since the last sync that the local files don't already have
                        let behind: Vec<String> = sync::changed_paths(&base, &remote.tree)
                            .into_iter()
                            .filter(|p| !sync::same(p, local.get(p), remote.tree.get(p)))
                            .collect();
                        if !behind.is_empty() {
                            n.log(format!("WAITING: {name} has newer changes on Google ({}).", behind.join(", ")));
                            let project = Project {
                                id: job.script_id.clone(),
                                path: job.path.to_string_lossy().into_owned(),
                                version: job.version.clone(),
                                archived: false,
                                archived_at: None,
                                pinned: false,
                                last_touched: None,
                            };
                            let manifest = behind
                                .iter()
                                .any(|p| p == sync::MANIFEST || p.ends_with("/appsscript.json"))
                                .then(|| sync::manifest_diff(Some(&base), local, &remote.tree))
                                .flatten();
                            n.send(AppEvent::SyncPrompt(SyncPrompt {
                                kind: SyncPromptKind::RemoteChanged,
                                manifest,
                                project,
                                job: Some(job),
                                files: behind,
                            }));
                            return;
                        }
                        remote_tree = Some(remote.tree);
                    }
                    Err(e) => n.log(format!("Could not check Google for changes ({e}); pushing anyway.")),
                }
            }
        }
    }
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
            (out.success, format!("{stdout}\n{stderr}"))
        }
        Err(e) => {
            n.log(format!("Process Exception: {e}"));
            n.log(format!("FAILED: {name} push failed. Check log above."));
            return;
        }
    };
    // A prompt can't apply again once its answer was given (--force), so don't loop on it.
    match clasp::PushPrompt::detect(&output)
        .filter(|p| !(force && *p == clasp::PushPrompt::ManifestOverwrite))
    {
        Some(prompt) => {
            let manifest = match (&local, prompt) {
                (Some(local), clasp::PushPrompt::ManifestOverwrite) => {
                    let remote = remote_tree.map_or_else(
                        || {
                            n.log("Reading appsscript.json from Google to compare...");
                            sync::fetch_remote(&job.script_id, "latest").map(|r| r.tree)
                        },
                        Ok,
                    );
                    match remote {
                        Ok(remote) => sync::manifest_diff(store.load_base().as_ref(), local, &remote),
                        Err(e) => {
                            n.log(format!("Could not read Google's appsscript.json: {e}"));
                            None
                        }
                    }
                }
                _ => None,
            };
            if let Some(m) = &manifest {
                n.log(manifest_summary(m));
            }
            n.log(format!("WAITING: {name} needs your answer ({}).", prompt.title()));
            n.send(AppEvent::PushPrompt(PushQuestion { job, prompt, manifest }));
        }
        None if ok => {
            n.log(format!("SUCCESS: {name} pushed."));
            // Google now has the local files: they are the new common base
            if let Some(local) = &local {
                if let Err(e) = store.save_base(&job.script_id, local) {
                    n.log(format!("Could not save the sync base: {e}"));
                }
                let _ = store.clear_merge();
            }
            n.send(AppEvent::Pushed {
                script_id: job.script_id,
                path: job.path.to_string_lossy().into_owned(),
                then_run: job.then_run,
            });
        }
        None => n.log(format!("FAILED: {name} push failed. Check log above.")),
    }
}

/// Checks for clasp (and Node.js) off the UI thread; the result opens onboarding if needed.
fn spawn_setup_check(n: Notifier) {
    thread::spawn(move || {
        let setup = clasp::check_setup();
        match setup {
            clasp::Setup::Ready => {}
            clasp::Setup::NeedRuntime => n.log("clasp not found, and neither Node.js nor Bun to install it with."),
            clasp::Setup::NeedClasp(_) => n.log("clasp not found."),
        }
        n.send(AppEvent::Setup(setup));
    });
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

/// A clone on hold until the user decides what to do with stray .clasp.json files.
struct CloneConflict {
    project: Project,
    files: Vec<PathBuf>,
    mode: PullMode,
}

/// Places where a stray .clasp.json makes clasp clone into the wrong folder.
fn stray_clasp_locations() -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from(r"D:\"), PathBuf::from(r"C:\")];
    if let Some(home) = std::env::var_os("USERPROFILE") {
        dirs.insert(0, PathBuf::from(home));
    }
    dirs
}

/// Existing .clasp.json files in `dirs`, except the project's own.
fn stray_clasp_files(dirs: &[PathBuf], project: &Path) -> Vec<PathBuf> {
    dirs.iter()
        .filter(|dir| dir.as_path() != project)
        .map(|dir| dir.join(".clasp.json"))
        .filter(|file| file.is_file())
        .collect()
}

/// Pull: fetch the script into a temp folder, then empty the project folder (keeping the
/// preserved paths) and write the fetched files. Fetching first leaves the folder untouched when
/// Google can't be reached. Local changes since the last sync are asked about first (`Check`).
fn pull_project(project: &Project, preserved: &[String], mode: PullMode, n: &Notifier) {
    let path = PathBuf::from(project.path.trim_end_matches(['\\', '/']));
    let name = util::format_name_from_path(&project.path);
    let version_str = if project.version != "latest" { format!(" (v{})", project.version) } else { String::new() };
    n.log(format!("\n> Pulling {name}{version_str}..."));
    let store = sync::Store::for_project(&project.path);

    // 1. Local changes since the last sync would be lost
    if mode != PullMode::Discard && path.join(".clasp.json").is_file() {
        if let Some(base) = store.load_base() {
            match sync::read_local(&path) {
                Ok(local) => {
                    let changed = sync::changed_paths(&base, &local);
                    if !changed.is_empty() && mode == PullMode::Check {
                        n.log(format!("WAITING: {name} has local changes; answer in the ASPM window."));
                        n.send(AppEvent::SyncPrompt(SyncPrompt {
                            kind: SyncPromptKind::LocalChanges,
                            manifest: None,
                            project: project.clone(),
                            job: None,
                            files: changed,
                        }));
                        return;
                    }
                    if !changed.is_empty() {
                        let message = format!("Before pull {}", util::timestamp());
                        match sync::stash(&path, &store, &base, &local, &message) {
                            Ok(paths) => n.log(format!("Stashed {} file(s): {}", paths.len(), paths.join(", "))),
                            Err(e) => {
                                n.log(format!("FAILED: {name} pull stopped, could not stash: {e}"));
                                return;
                            }
                        }
                    }
                }
                Err(e) => n.log(format!("Could not check local changes ({e}).")),
            }
        }
    }

    // 2. Fetch from Google
    n.log("Fetching from Google...");
    let remote = match sync::fetch_remote(&project.id, &project.version) {
        Ok(remote) => remote,
        Err(e) => {
            n.log(e);
            n.log(format!("FAILED: {name} pull failed. Local files were not changed."));
            return;
        }
    };

    // 3. Clean everything except the preserved files/folders
    if let Err(e) = std::fs::create_dir_all(&path) {
        n.log(format!("FAILED to create directory: {e}"));
        return;
    }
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
            return;
        }
    }

    // 4. Write the fetched files and remember them as the sync base
    let written = sync::apply_writes(&path, &sync::as_sides(&remote.tree))
        .and_then(|()| std::fs::write(path.join(".clasp.json"), &remote.clasp_json).map_err(|e| format!(".clasp.json: {e}")));
    if let Err(e) = written {
        n.log(format!("FAILED: {name} pull failed while writing files: {e}"));
        return;
    }
    if let Err(e) = store.save_base(&project.id, &remote.tree) {
        n.log(format!("Could not save the sync base: {e}"));
    }
    // Pull replaced every file, so an unfinished merge is gone too
    let _ = store.clear_merge();
    let stashes = store.stashes().len();
    let stash_note = if stashes > 0 { format!(" {stashes} stash(es) saved: use Diff > Stash Pop.") } else { String::new() };
    n.log(format!("SUCCESS: {name} updated. ({} files){stash_note}", remote.tree.len()));
}

/// Local vs remote for the Diff dialog and the IDE plugin.
fn build_diff_report(project: &Project) -> Result<DiffReport, String> {
    let root = Path::new(&project.path);
    let store = sync::Store::for_project(&project.path);
    let local = sync::read_local(root)?;
    let remote = sync::fetch_remote(&project.id, &project.version)?;
    let base = store.load_base();
    let files = sync::compare(base.as_ref(), &local, &remote.tree);
    let stashes = store.stashes();
    let merge = sync::active_merge(&store, &local);
    Ok(DiffReport {
        merge,
        has_base: base.is_some(),
        files,
        stash_count: stashes.len(),
        stash_label: stashes.last().map(|s| format!("{} ({} file{})", s.message, s.files.len(), if s.files.len() == 1 { "" } else { "s" })),
    })
}

fn diff_payload(req_id: &str, result: &Result<DiffReport, String>) -> Value {
    match result {
        Ok(report) => json!({
            "type": "diff",
            "reqId": req_id,
            "hasBase": report.has_base,
            "stashCount": report.stash_count,
            "stashLabel": report.stash_label,
            // Unfinished Merge/Stash Pop: the three sides of each file still in conflict
            "merge": report.merge.as_ref().map(|(state, unresolved)| json!({
                "theirsLabel": state.theirs_label,
                "files": unresolved.iter().filter_map(|p| state.files.get(p).map(|s| json!({
                    "path": p,
                    "base": s.base,
                    "local": s.ours,
                    "theirs": s.theirs,
                }))).collect::<Vec<_>>(),
            })),
            "files": report.files.iter().map(|f| json!({
                "path": f.path,
                "summary": f.summary(report.has_base),
                "local": f.local,
                "remote": f.remote,
                "localText": f.local_text,
                "remoteText": f.remote_text,
                "baseText": f.base_text,
            })).collect::<Vec<_>>(),
        }),
        Err(e) => json!({"type": "diff", "reqId": req_id, "error": e}),
    }
}

/// "latest" or a version number. It becomes part of a clasp command, so nothing else may pass.
fn is_version(version: &str) -> bool {
    version == "latest" || (!version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()))
}

fn versions_payload(req_id: &str, result: Result<clasp::Versions, String>) -> Value {
    match result {
        Ok(v) => json!({"type": "script_versions", "reqId": req_id, "versions": v.list, "descriptions": v.descriptions}),
        Err(e) => json!({"type": "script_versions", "reqId": req_id, "error": e}),
    }
}

/// What changed between two versions of a script, given as (from, to).
fn version_diff_payload(req_id: &str, trees: Result<(sync::Tree, sync::Tree), String>) -> Value {
    match trees {
        Ok((from, to)) => json!({
            "type": "version_diff",
            "reqId": req_id,
            "files": sync::compare(None, &to, &from).iter().map(|f| json!({
                "path": f.path,
                "change": match (&f.remote_text, &f.local_text) {
                    (None, _) => "added",
                    (_, None) => "deleted",
                    _ => "modified",
                },
                "fromText": f.remote_text,
                "toText": f.local_text,
            })).collect::<Vec<_>>(),
        }),
        Err(e) => json!({"type": "version_diff", "reqId": req_id, "error": e}),
    }
}

const NO_BASE_ERROR: &str = "ASPM doesn't know yet what the files looked like at your last sync. \
    Pull (or Push) once with this version of ASPM; after that Merge, Stash and Discard work.";

/// Runs one git-like operation; returns a summary for the user.
fn run_sync_op(project: &Project, op: SyncOp, n: &Notifier) -> Result<String, String> {
    let root = Path::new(&project.path);
    let name = util::format_name_from_path(&project.path);
    let store = sync::Store::for_project(&project.path);
    match &op {
        SyncOp::Merge => {
            n.log(format!("\n> Merging changes from Google into {name}..."));
            let base = store.load_base().ok_or(NO_BASE_ERROR)?;
            let local = sync::read_local(root)?;
            let remote = sync::fetch_remote(&project.id, &project.version)?;
            let paths = base.keys().chain(local.keys()).chain(remote.tree.keys()).cloned().collect();
            let outcome = sync::merge_trees(&sync::as_sides(&base), &local, &sync::as_sides(&remote.tree), &paths, sync::LOCAL_REMOTE);
            sync::apply_writes(root, &outcome.writes)?;
            store.save_base(&project.id, &remote.tree)?;
            sync::record_merge(&store, &project.id, sync::LOCAL_REMOTE.theirs, Some(base), &local, &outcome)?;
            let mut text = if outcome.updated.is_empty() && outcome.conflicts.is_empty() {
                "Already up to date: Google has no changes you don't have.".to_string()
            } else {
                format!("Merged {} file(s) from Google.", outcome.updated.len())
            };
            if !outcome.updated.is_empty() {
                n.log(format!("Merged: {}", outcome.updated.join(", ")));
            }
            if outcome.conflicts.is_empty() {
                n.log(format!("SUCCESS: {name} merged. Push to send your changes."));
            } else {
                n.log(format!("CONFLICT: {name}: {}", outcome.conflicts.join("; ")));
                text.push_str(&format!(
                    "\n\nConflicts:\n{}\n\nResolve each file: Use Local / Use Google here, the merge tool in WebStorm, \
                     or edit the <<<<<<< LOCAL / ======= / >>>>>>> REMOTE blocks. Then Push. \
                     Abort Merge puts everything back as it was before the merge.",
                    list_preview(&outcome.conflicts, 12)
                ));
            }
            Ok(text)
        }
        SyncOp::Stash => {
            let base = store.load_base().ok_or(NO_BASE_ERROR)?;
            let local = sync::read_local(root)?;
            let paths = sync::stash(root, &store, &base, &local, &format!("Stash {}", util::timestamp()))?;
            if paths.is_empty() {
                return Ok("No local changes to stash.".into());
            }
            n.log(format!("Stashed {} file(s) of {name}: {}", paths.len(), paths.join(", ")));
            Ok(format!("Stashed {} file(s); local files are back at the last sync.\n{}", paths.len(), list_preview(&paths, 12)))
        }
        SyncOp::StashPop => {
            let local = sync::read_local(root)?;
            let Some((entry, outcome)) = sync::stash_pop(root, &store, &local)? else {
                return Ok("There is no stash to apply.".into());
            };
            n.log(format!("Applied stash \"{}\" to {name}.", entry.message));
            if outcome.conflicts.is_empty() {
                Ok(format!("Applied \"{}\" ({} file(s)) and dropped it.", entry.message, entry.files.len()))
            } else {
                n.log(format!("CONFLICT: {name}: {}", outcome.conflicts.join("; ")));
                Ok(format!(
                    "Applied \"{}\" with conflicts:\n{}\n\nResolve each file (Use Local / Use Stash, or edit the \
                     <<<<<<< LOCAL / ======= / >>>>>>> STASH blocks). The stash was kept: Drop Stash when you are \
                     done, or Abort Merge to undo the pop.",
                    entry.message,
                    list_preview(&outcome.conflicts, 12)
                ))
            }
        }
        SyncOp::StashDrop => {
            let mut stashes = store.stashes();
            let Some(entry) = stashes.pop() else {
                return Ok("There is no stash to drop.".into());
            };
            store.save_stashes(&stashes)?;
            n.log(format!("Dropped stash \"{}\" of {name}.", entry.message));
            Ok(format!("Dropped \"{}\".", entry.message))
        }
        SyncOp::AbortMerge => {
            let Some(restored) = sync::abort_merge(root, &store)? else {
                return Ok("No merge is in progress.".into());
            };
            n.log(format!("Aborted the merge of {name}: restored {}", restored.join(", ")));
            Ok(format!("Merge aborted: {} file(s) are back as they were before it.\n{}", restored.len(), list_preview(&restored, 12)))
        }
        SyncOp::UseLocal(file) | SyncOp::UseRemote(file) => {
            let theirs = matches!(op, SyncOp::UseRemote(_));
            sync::take_side(root, &store, file, theirs)?;
            let label = store.load_merge().map(|m| m.theirs_label).unwrap_or_default();
            let side = if !theirs { "local" } else if label == "STASH" { "stash" } else { "Google" };
            n.log(format!("[{name}] Resolved {file} with the {side} version."));
            let local = sync::read_local(root)?;
            Ok(match sync::active_merge(&store, &local) {
                Some((_, left)) => format!("{file}: kept the {side} version. Still in conflict:\n{}", list_preview(&left, 12)),
                None => format!("{file}: kept the {side} version. All conflicts are resolved: Push when ready."),
            })
        }
        SyncOp::Discard => {
            let base = store.load_base().ok_or(NO_BASE_ERROR)?;
            let local = sync::read_local(root)?;
            let (restored, added) = sync::discard(root, &base, &local)?;
            n.log(format!("Discarded local changes of {name}: {}", restored.join(", ")));
            let mut text = if restored.is_empty() {
                "No changed files to restore.".to_string()
            } else {
                format!("Restored {} file(s) to the last sync.", restored.len())
            };
            if !added.is_empty() {
                text.push_str(&format!("\nNew local files were left alone:\n{}", list_preview(&added, 12)));
            }
            Ok(text)
        }
    }
}

/// Up to `max` items, one per line, with a count of the rest.
fn list_preview(items: &[String], max: usize) -> String {
    let mut lines: Vec<String> = items.iter().take(max).map(|i| format!("  {i}")).collect();
    if items.len() > max {
        lines.push(format!("  ...and {} more", items.len() - max));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn diff_payload_carries_the_merge_sides() {
        let state = sync::MergeState {
            script_id: "S".into(),
            created: 0,
            theirs_label: "REMOTE".into(),
            restore: std::collections::BTreeMap::new(),
            prev_base: None,
            files: std::collections::BTreeMap::from([
                ("A.js".to_string(), sync::MergeSides { base: "b".into(), ours: "o".into(), theirs: "t".into() }),
                ("Done.js".to_string(), sync::MergeSides { base: "".into(), ours: "".into(), theirs: "".into() }),
            ]),
        };
        let report = DiffReport { has_base: true, files: vec![], stash_count: 0, stash_label: None, merge: Some((state, vec!["A.js".into()])) };
        let v = diff_payload("r", &Ok(report));
        assert_eq!(v["merge"]["theirsLabel"], "REMOTE");
        // Only files still in conflict, with the field names the plugin's MergeFile reads
        assert_eq!(v["merge"]["files"], json!([{"path": "A.js", "base": "b", "local": "o", "theirs": "t"}]));
        let none = DiffReport { has_base: true, files: vec![], stash_count: 0, stash_label: None, merge: None };
        assert!(diff_payload("r", &Ok(none))["merge"].is_null());
    }

    #[test]
    fn push_question_tells_what_differs_in_the_manifest() {
        let tree = |s: &str| sync::Tree::from([("appsscript.json".to_string(), s.to_string())]);
        let manifest = sync::manifest_diff(None, &tree(r#"{"timeZone":"A"}"#), &tree(r#"{"timeZone":"B"}"#));
        let project = Project {
            id: "S".into(),
            path: r"C:\x\demo".into(),
            version: "latest".into(),
            archived: false,
            archived_at: None,
            pinned: false,
            last_touched: None,
        };
        let mut q = PushQuestion {
            job: PushJob::new(&project, None),
            prompt: clasp::PushPrompt::ManifestOverwrite,
            manifest,
        };
        assert!(q.text().contains(r#"timeZone: "A" in local, "B" on Google"#), "{}", q.text());
        // The field names the plugin's DiffFile reads
        let v = manifest_payload(q.manifest.as_ref());
        assert_eq!(v, json!({"path": "appsscript.json", "localText": r#"{"timeZone":"A"}"#,
            "remoteText": r#"{"timeZone":"B"}"#, "baseText": null}));
        q.manifest = None;
        assert!(q.text().contains("could not be read"));
        assert!(manifest_payload(None).is_null());
    }

    #[test]
    fn stray_clasp_files_reports_without_deleting() {
        let root = std::env::temp_dir().join(format!("aspm-stray-{}", std::process::id()));
        let (with, without) = (root.join("with"), root.join("without"));
        std::fs::create_dir_all(&with).unwrap();
        std::fs::create_dir_all(&without).unwrap();
        let stray = with.join(".clasp.json");
        std::fs::write(&stray, "{}").unwrap();

        let dirs = [with.clone(), without.clone()];
        assert_eq!(stray_clasp_files(&dirs, &without.join("project")), vec![stray.clone()]);
        assert!(stray_clasp_files(&dirs, &with).is_empty()); // the project's own file
        assert!(stray.is_file());

        std::fs::remove_dir_all(&root).unwrap();
    }

    fn entry(id: &str, path: &str, archived: bool) -> Project {
        Project {
            id: id.into(),
            path: path.into(),
            version: "latest".into(),
            archived,
            archived_at: None,
            pinned: false,
            last_touched: None,
        }
    }

    #[test]
    fn find_project_prefers_the_exact_entry_then_active_ones() {
        let projects = [
            entry("OLD", r"D:\x\eceran", true),
            entry("NEW", r"D:\x\eceran", false),
            entry("ARCHIVED", r"D:\x\other", true),
        ];
        assert_eq!(find_project(&projects, "OLD", r"D:\x\eceran"), Some(0));
        assert_eq!(find_project(&projects, "NEW", "d:/X/Eceran/"), Some(1));
        assert_eq!(find_project(&projects, "", r"D:\x\eceran"), Some(1));
        assert_eq!(find_project(&projects, "GONE", r"D:\x\eceran"), Some(1));
        assert_eq!(find_project(&projects, "", r"D:\x\other"), Some(2));
        assert_eq!(find_project(&projects, "OLD", r"D:\x\moved"), Some(0));
        assert_eq!(find_project(&projects, "OLD", ""), Some(0));
        assert_eq!(find_project(&projects, "", ""), None);
        assert_eq!(find_project(&projects, "GONE", r"D:\x\gone"), None);
    }

    #[test]
    fn shared_folder_warning_names_the_other_entries() {
        let projects = [
            entry("OLD", r"D:\x\eceran", true),
            entry("NEW", "d:/X/Eceran/", false),
            entry("ALONE", r"D:\x\eceran-2", false),
        ];
        let text = shared_folder_warning(&projects, 1).unwrap();
        assert!(text.contains("- Eceran (archived), Script ID OLD"), "{text}");
        assert!(!text.contains("NEW"), "{text}");
        assert!(shared_folder_warning(&projects, 0).unwrap().contains("(active), Script ID NEW"));
        assert_eq!(shared_folder_warning(&projects, 2), None);
        assert_eq!(shared_folder_warning(&projects, 9), None);
    }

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
        assert_eq!(
            remaining,
            vec!["active-old", "pinned-corrupt", "archived-fresh", "archived-exact", "archived-legacy"]
        );
        // Legacy archived item was seeded with `now`
        assert_eq!(projects.last().unwrap().archived_at, Some(now));

        // 0 disables purging
        let (removed0, changed0) =
            purge_expired_archived_projects(&mut projects, now + 100 * day, 0);
        assert!(removed0.is_empty());
        assert!(!changed0);
    }

    #[test]
    fn add_preserved_entry_appends_dedupes_and_rejects_clasp_json() {
        let base = vec![".idea".to_string()];
        assert_eq!(add_preserved_entry(&base, "  .ua ").unwrap(), vec![".idea", ".ua"]);
        assert_eq!(add_preserved_entry(&base, "   ").unwrap(), base);
        assert_eq!(add_preserved_entry(&base, r".\.IDEA/").unwrap(), base);
        assert_eq!(add_preserved_entry(&base, r".\.clasp.json"), Err(CLASP_JSON_ERROR.into()));
    }

    #[test]
    fn version_diff_tells_what_the_newer_version_changed() {
        let tree = |files: &[(&str, &str)]| files.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect();
        let from = tree(&[("A.js", "1"), ("Gone.js", "x"), ("Same.js", "s")]);
        let to = tree(&[("A.js", "2"), ("New.js", "n"), ("Same.js", "s\n")]);
        let v = version_diff_payload("r", Ok((from, to)));
        assert_eq!(v["files"], json!([
            {"path": "A.js", "change": "modified", "fromText": "1", "toText": "2"},
            {"path": "Gone.js", "change": "deleted", "fromText": "x", "toText": null},
            {"path": "New.js", "change": "added", "fromText": null, "toText": "n"},
        ]));
        assert_eq!(version_diff_payload("r", Err("no access".into()))["error"], "no access");
        assert!(is_version("latest") && is_version("60"));
        assert!(!is_version("") && !is_version("6 & calc") && !is_version("-P"));
    }

    /// Real clasp: needs `clasp login` and ASPM_TEST_LIBRARY, a script with versions.
    /// cargo test live_versions -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_versions() {
        let id = std::env::var("ASPM_TEST_LIBRARY").expect("ASPM_TEST_LIBRARY");
        let versions = clasp::try_versions(&id).expect("versions");
        let [to, from] = [&versions.list[1], &versions.list[2]];
        let trees = sync::fetch_remote(&id, from).and_then(|f| Ok((f.tree, sync::fetch_remote(&id, to)?.tree)));
        let v = version_diff_payload("r", trees);
        assert!(v["error"].is_null(), "{}", v["error"]);
        for f in v["files"].as_array().unwrap() {
            println!("{from} -> {to}: {} {}", f["path"], f["change"]);
        }
        assert!(clasp::try_versions(&"a".repeat(57)).is_err());
    }

    #[test]
    fn with_preserved_adds_and_removes_by_normalized_path() {
        let base = vec![".idea".to_string(), r".\.ClaspIgnore".to_string()];
        assert_eq!(with_preserved(&base, ".claspignore", true), base);
        assert_eq!(with_preserved(&base, ".claspignore", false), vec![".idea"]);
        assert_eq!(with_preserved(&base[..1], ".claspignore", true), vec![".idea", ".claspignore"]);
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

        let dir = std::env::temp_dir()
            .join(format!("aspm-live-{}", std::process::id()))
            .join("cell-manipulation");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        std::fs::create_dir_all(dir.join(".idea")).unwrap();
        for f in ["tsconfig.json", "stale.js", ".idea/workspace.xml"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }

        let (tx, rx) = mpsc::channel();
        let n = Notifier { tx };
        let project = Project {
            id: id.into(),
            path: dir.to_string_lossy().into_owned(),
            version: "latest".into(),
            archived: false,
            archived_at: None,
            pinned: false,
            last_touched: None,
        };
        let project_for_diff = project.clone();
        pull_project(&project, &config::DEFAULT_PRESERVED.map(String::from), PullMode::Discard, &n);

        let log: String = rx
            .try_iter()
            .filter_map(|e| {
                if let BgEvent::App(AppEvent::Log(l)) = e { Some(l) } else { None }
            })
            .collect();
        print!("{log}");
        assert!(log.contains("SUCCESS: Cell Manipulation updated."), "clone failed");
        assert!(log.contains("Kept: .idea, tsconfig.json"));
        assert!(!dir.join("stale.js").exists());
        for f in [".clasp.json", "appsscript.json", "Edit.js", "tsconfig.json", ".idea/workspace.xml"]
        {
            assert!(dir.join(f).exists(), "{f} missing");
        }
        let functions = util::list_local_functions(&dir);
        assert!(functions.iter().any(|(n, _)| n == "tambahCustomer"), "{functions:?}");

        // The pull saved a sync base: nothing differs, then a local edit shows up as local-only
        let project = Project { last_touched: None, ..project_for_diff };
        let report = build_diff_report(&project).expect("diff");
        assert!(report.has_base);
        assert!(report.files.is_empty(), "{:?}", report.files.iter().map(|f| &f.path).collect::<Vec<_>>());
        let edit = dir.join("Edit.js");
        let text = std::fs::read_to_string(&edit).unwrap();
        std::fs::write(&edit, format!("{text}\n// local change\n")).unwrap();
        let report = build_diff_report(&project).expect("diff");
        assert_eq!(report.files.len(), 1);
        assert_eq!(report.files[0].path, "Edit.js");
        assert_eq!(report.files[0].local, Some(sync::Change::Modified));
        assert_eq!(report.files[0].remote, None);

        let _ = std::fs::remove_dir_all(sync::Store::for_project(&project.path).dir());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
