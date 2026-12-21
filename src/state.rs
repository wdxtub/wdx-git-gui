//! Application state, background actions and event application.
//!
//! Every operation runs on Rune's task pool through `Shared::call`; the result
//! is pushed into a queue and delivered to `poll` through the Rune waker. This
//! keeps git/AI work off the UI thread while the view stays a pure function of
//! state.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use wdx_core::config::{clear_external_ai_cache, external_ai, normalize_repo_path, Config, CustomProvider};
use wdx_core::git::GitError;
use wdx_core::operations::Operations;

pub use crate::update::UpdateState;
use crate::update::{self, UpdateInfo};

pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Commit,
    Changes,
    History,
    Repo,
}

impl Tab {
    pub fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Tab::Commit, true) => "提交",
            (Tab::Commit, false) => "Commit",
            (Tab::Changes, true) => "变更",
            (Tab::Changes, false) => "Changes",
            (Tab::History, true) => "历史",
            (Tab::History, false) => "History",
            (Tab::Repo, true) => "仓库",
            (Tab::Repo, false) => "Repository",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffSel {
    pub mode: String,
    pub path: String,
    pub hash: Option<String>,
    pub origin: Tab,
}

#[derive(Clone, Debug)]
pub struct AiPreview {
    pub subject: String,
    pub body: String,
    pub model: String,
    pub fallback: bool,
    pub attempts: u64,
    pub warning: String,
}

#[derive(Clone, Debug, Default)]
pub struct RepoOperationState {
    pub busy: Option<String>,
    pub target: Option<u32>,
}

/// Per-repository commit-message editor and AI generation state, kept for
/// repositories that are not currently selected.
#[derive(Clone, Debug, Default)]
pub struct RepoAiState {
    pub commit_summary: String,
    pub commit_body: String,
    pub commit_hint: String,
    pub preview: Option<AiPreview>,
    pub ai_editing: bool,
    pub message_edited: bool,
    pub ai_busy: bool,
    pub ai_error: String,
    pub ai_replace_undo: Option<(String, String)>,
    pub replace_prompt: bool,
    pub pending_replace_undo: Option<(String, String)>,
}

/// Per-repository conflict resolution workflow and notification state for
/// repositories that are not currently selected.
#[derive(Clone, Debug, Default)]
pub struct RepoSessionState {
    pub conflict: Option<ConflictModal>,
    pub conflict_hint: String,
    pub conflict_content: String,
    pub resolve_queue: Vec<String>,
    pub resolve_all_active: bool,
    pub resolve_failures: Vec<String>,
    pub resolve_then_push: bool,
    pub finish_flow: FinishFlow,
    pub last_bg_status: Option<String>,
    pub last_bg_mode: Option<String>,
    pub last_fetch_at: Option<u64>,
    pub prompt_text: String,
    pub prompt_saving: bool,
    pub last_toast: Option<Toast>,
}

#[derive(Clone, Debug, Default)]
pub struct FinishFlow {
    pub push_intent: bool,
    pub stash_hash: Option<String>,
    /// True when a stash pop produced conflicts: after resolving, drop that entry.
    pub stash_in_pop: bool,
}

#[derive(Clone, Debug)]
pub struct ConflictModal {
    pub path: String,
    pub info: Option<Value>,
    pub loading: bool,
    pub hint: String,
    pub content_empty: bool,
    pub content_len: usize,
    pub preview: Option<Value>,
    pub preview_model: String,
    pub warning: String,
    pub busy: Option<String>,
    pub then_push: bool,
}

#[derive(Clone, Debug)]
pub struct GithubRepo {
    pub full_name: String,
    pub clone_url: String,
    pub private: bool,
    pub archived: bool,
    pub description: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneTab {
    GitHub,
    Url,
}

#[derive(Clone, Debug)]
pub struct CloneDialog {
    pub tab: CloneTab,
    pub selected: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CreateDialog {
    pub readme: bool,
    pub gitignore: String,
    pub license: String,
    /// Open dropdown inside the dialog: "gitignore" or "license".
    pub menu: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum AddDialog {
    Clone(CloneDialog),
    Create(CreateDialog),
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub kind: String,
    pub text: String,
    pub output: String,
    pub show_details: bool,
    pub retry: Option<Retry>,
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug)]
pub enum Retry {
    Fetch { repo: String },
    Sync { mode: String, repo: String },
    AiCommit { repo: String },
}

fn parse_ai_preview(value: &Value) -> (String, String, AiPreview, String) {
    let subject = value.get("subject").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let body = value.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let warning = value.get("warning").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let model = value.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let fallback = value.get("fallback").and_then(|v| v.as_bool()).unwrap_or(false);
    let attempts = value.get("attempts").and_then(|v| v.as_u64()).unwrap_or(0);
    let preview = AiPreview {
        subject: subject.clone(),
        body: body.clone(),
        model,
        fallback,
        attempts,
        warning: warning.clone(),
    };
    (subject, body, preview, warning)
}

#[derive(Clone, Debug)]
pub enum Action {
    Snapshot { manual: bool, with_graph: bool },
    Overview { manual: bool },
    Graph { all: bool },
    CommitInfo { hash: String },
    Diff { selection: DiffSel },
    CommitDiff { hash: String },
    Commit { paths: Vec<String>, exclude: Vec<String>, push_after: bool },
    Sync { mode: String, push_intent: bool },
    Fetch,
    AbortOp,
    ContinueOp { push_intent: bool },
    StashPop { auto_flow: bool },
    StashDrop { auto_flow: bool },
    StashPush,
    Discard,
    SwitchBranch,
    CreateBranch,
    DeleteBranch,
    SetCommitPrompt,
    AiCommit { paths: Vec<String>, hint: String, replaced: Option<(String, String)> },
    Models,
    ConflictInfo { path: String, then_push: bool },
    ConflictInfoReload,
    AiResolve { path: String, apply: bool, from_all: bool, then_push: bool },
    ApplyResolution { path: String },
    TakeSide { path: String },
    MarkResolved { path: String },
    UpdateCheck,
    UpdateInstall,
    GithubRepos,
    CloneRepo { parent: String },
    CreateRepo { name: String, parent: String },
}

#[derive(Clone, Debug)]
pub struct Event {
    pub action: Action,
    pub repo: String,
    pub result: Result<Value, GitError>,
}

#[derive(Clone)]
pub struct Shared {
    pub ops: Arc<Operations>,
    pub queue: Arc<Mutex<VecDeque<Event>>>,
    pub waker: Arc<Mutex<Option<Waker>>>,
}

impl Shared {
    pub fn emit(&self, event: Event) {
        self.queue.lock().unwrap().push_back(event);
        let waker = self.waker.lock().unwrap().clone();
        if let Some(wake) = waker {
            wake();
        }
    }

    pub fn call(&self, action: Action, repo: String, op: &'static str, params: Value) {
        let shared = self.clone();
        let _ = rune::task::spawn("wdx-git", move || {
            let result = shared.ops.handle(op, params);
            shared.emit(Event { action, repo, result });
        });
    }
}

pub struct AppState {
    pub shared: Shared,
    pub cfg: Config,
    /// Reopened settings form fields (kept in sync with `cfg` on save).
    pub settings_open: bool,
    pub settings_category: String,
    pub settings_query: rune::TextEdit,
    pub settings_menu: Option<String>,
    pub models_filter: rune::TextEdit,
    pub set_provider: String,
    pub set_effort: String,
    pub custom_name_edit: rune::TextEdit,
    pub custom_base: rune::TextEdit,
    pub custom_key: rune::TextEdit,
    pub custom_model: rune::TextEdit,
    /// Custom provider currently loaded into the form editors.
    pub custom_editing: String,
    pub show_keys: bool,
    pub prompt_edit: rune::TextEdit,
    pub prompt_dirty: bool,
    pub prompt_saving: bool,
    pub set_model_choice: String,

    pub repo_overviews: HashMap<String, Value>,
    pub overview_at: u64,
    pub overview_inflight: bool,
    pub overview_manual_pending: bool,
    pub sidebar_refreshing: bool,
    pub sidebar_status: String,
    pub sidebar_status_ok: bool,
    pub highlight_until: HashMap<String, u64>,
    pub branch_menu_open: bool,
    pub branch_menu_filter: rune::TextEdit,

    /// Add-repository dropdown and its Clone / Create modals.
    pub add_menu_open: bool,
    pub add_dialog: Option<AddDialog>,
    pub github_repos: Vec<GithubRepo>,
    pub github_loaded: bool,
    pub github_loading: bool,
    pub github_error: Option<String>,
    pub github_auth_required: bool,
    pub clone_filter: rune::TextEdit,
    pub clone_url: rune::TextEdit,
    pub clone_parent: rune::TextEdit,
    pub create_name: rune::TextEdit,
    pub create_description: rune::TextEdit,
    pub create_parent: rune::TextEdit,

    pub selected: Option<String>,
    pub snapshot: Option<Value>,
    pub snapshot_inflight: bool,
    pub snapshot_manual: bool,
    pub next_poll_at: f64,
    pub next_overview_at: f64,
    pub last_fetch_at: Option<u64>,

    pub tab: Tab,
    pub changes_filter: rune::TextEdit,
    pub excluded: HashSet<String>,
    pub diff_sel: Option<DiffSel>,
    pub diff: Option<Value>,
    pub diff_loading: bool,

    pub commit_summary: rune::TextEdit,
    pub commit_body: rune::TextEdit,
    pub commit_hint: rune::TextEdit,
    pub preview: Option<AiPreview>,
    pub ai_editing: bool,
    /// Whether the full file list is expanded on the commit page.
    pub commit_files_expanded: bool,
    pub message_edited: bool,
    pub ai_busy: bool,
    pub ai_error: String,
    pub ai_replace_undo: Option<(String, String)>,
    pub replace_prompt: bool,
    pub pending_replace_undo: Option<(String, String)>,

    pub history: Vec<Value>,
    pub history_loaded: bool,
    pub history_loading: bool,
    pub graph_all: bool,
    pub graph_filter: rune::TextEdit,
    pub repo_filter: rune::TextEdit,
    pub history_repo: Option<String>,
    pub selected_commit: Option<String>,
    pub commit_info: Option<Value>,
    pub commit_diff: Option<Value>,
    pub commit_diff_loading: bool,
    pub selected_commit_file: Option<String>,
    pub commit_diff_hash: Option<String>,

    pub new_branch_open: bool,
    pub new_branch_name: rune::TextEdit,
    pub new_branch_from: rune::TextEdit,
    pub stash_message: rune::TextEdit,
    pub delete_branch_confirm: Option<String>,
    pub discard_confirm: Option<(Vec<String>, String)>,
    pub abort_confirm: bool,
    pub stash_drop_confirm: Option<u32>,

    pub conflict: Option<ConflictModal>,
    pub conflict_hint: rune::TextEdit,
    pub conflict_content: rune::TextEdit,
    pub resolve_queue: Vec<String>,
    pub resolve_all_active: bool,
    pub resolve_failures: Vec<String>,
    pub resolve_then_push: bool,
    pub finish_flow: FinishFlow,
    pub auto_resolved_bg: HashSet<String>,
    pub seen_bg_done: HashSet<String>,
    pub last_bg_status: Option<String>,
    pub last_bg_mode: Option<String>,

    pub toast: Option<Toast>,
    pub models: Option<Value>,
    pub models_loading: bool,
    /// In-app updater status (GitHub Releases feed).
    pub update: UpdateState,
    pub update_auto_checked: bool,
    pub quit_after_update: bool,
    pub models_at: u64,
    pub operation_busy: Option<String>,
    /// Optional stash index associated with the current stash operation.
    pub operation_target: Option<u32>,
    /// Per-repository busy state for repositories other than the selected one.
    pub repo_operations: HashMap<String, RepoOperationState>,
    /// Per-repository AI/commit-message state for repositories other than the selected one.
    pub repo_ai_states: HashMap<String, RepoAiState>,
    /// Per-repository conflict workflow and toast state for repositories other than the selected one.
    pub repo_sessions: HashMap<String, RepoSessionState>,
    pub last_commit_toast: u64,
    /// Set by `apply_event`; when false `poll` can skip scheduling a redraw.
    pub event_changed: bool,
}

impl AppState {
    pub fn new() -> Self {
        let cfg = Config::load();
        Self::with_config(cfg)
    }

    pub fn with_config(mut cfg: Config) -> Self {
        cfg.ai.migrate_legacy();
        let ops = Operations::new(cfg.ai.clone());
        let shared = Shared {
            ops,
            queue: Arc::new(Mutex::new(VecDeque::new())),
            waker: Arc::new(Mutex::new(None)),
        };
        let mut state = Self {
            shared,
            set_provider: cfg.ai.provider.clone(),
            set_effort: cfg.ai.effort.clone(),
            custom_name_edit: rune::TextEdit::default(),
            custom_base: rune::TextEdit::default(),
            custom_key: rune::TextEdit::default(),
            custom_model: rune::TextEdit::default(),
            custom_editing: String::new(),
            show_keys: false,
            prompt_edit: rune::TextEdit::default(),
            prompt_dirty: false,
            prompt_saving: false,
            set_model_choice: cfg.ai.selected_model(),
            settings_open: false,
            settings_category: "general".into(),
            settings_query: rune::TextEdit::default(),
            settings_menu: None,
            models_filter: rune::TextEdit::default(),
            cfg,
            repo_overviews: HashMap::new(),
            overview_at: 0,
            overview_inflight: false,
            overview_manual_pending: false,
            sidebar_refreshing: false,
            sidebar_status: String::new(),
            sidebar_status_ok: true,
            highlight_until: HashMap::new(),
            branch_menu_open: false,
            branch_menu_filter: rune::TextEdit::default(),
            add_menu_open: false,
            add_dialog: None,
            github_repos: Vec::new(),
            github_loaded: false,
            github_loading: false,
            github_error: None,
            github_auth_required: false,
            clone_filter: rune::TextEdit::default(),
            clone_url: rune::TextEdit::default(),
            clone_parent: rune::TextEdit::default(),
            create_name: rune::TextEdit::default(),
            create_description: rune::TextEdit::default(),
            create_parent: rune::TextEdit::default(),
            selected: None,
            snapshot: None,
            snapshot_inflight: false,
            snapshot_manual: false,
            next_poll_at: 0.0,
            next_overview_at: 0.0,
            last_fetch_at: None,
            tab: Tab::Commit,
            changes_filter: rune::TextEdit::default(),
            excluded: HashSet::new(),
            diff_sel: None,
            diff: None,
            diff_loading: false,
            commit_summary: rune::TextEdit::default(),
            commit_body: rune::TextEdit::default(),
            commit_hint: rune::TextEdit::default(),
            preview: None,
            ai_editing: false,
            commit_files_expanded: false,
            message_edited: false,
            ai_busy: false,
            ai_error: String::new(),
            ai_replace_undo: None,
            replace_prompt: false,
            pending_replace_undo: None,
            history: Vec::new(),
            history_loaded: false,
            history_loading: false,
            graph_all: true,
            graph_filter: rune::TextEdit::default(),
            repo_filter: rune::TextEdit::default(),
            history_repo: None,
            selected_commit: None,
            commit_info: None,
            commit_diff: None,
            commit_diff_loading: false,
            selected_commit_file: None,
            commit_diff_hash: None,
            new_branch_open: false,
            new_branch_name: rune::TextEdit::default(),
            new_branch_from: rune::TextEdit::default(),
            stash_message: rune::TextEdit::default(),
            delete_branch_confirm: None,
            discard_confirm: None,
            abort_confirm: false,
            stash_drop_confirm: None,
            conflict: None,
            conflict_hint: rune::TextEdit::default(),
            conflict_content: rune::TextEdit::default(),
            resolve_queue: Vec::new(),
            resolve_all_active: false,
            resolve_failures: Vec::new(),
            resolve_then_push: false,
            finish_flow: FinishFlow::default(),
            auto_resolved_bg: HashSet::new(),
            seen_bg_done: HashSet::new(),
            last_bg_status: None,
            last_bg_mode: None,
            toast: None,
            models: None,
            models_loading: false,
            update: UpdateState::Idle,
            update_auto_checked: false,
            quit_after_update: false,
            models_at: 0,
            operation_busy: None,
            operation_target: None,
            repo_operations: HashMap::new(),
            repo_ai_states: HashMap::new(),
            repo_sessions: HashMap::new(),
            last_commit_toast: 0,
            event_changed: true,
        };
        if let Some(sel) = state.cfg.selected_repo.clone() {
            if state.cfg.repos.iter().any(|r| r == &sel) {
                state.selected = Some(sel);
            }
        }
        if state.selected.is_none() {
            state.selected = state.cfg.repos.first().cloned();
        }
        state
    }

    pub fn set_waker(&self, waker: Waker) {
        *self.shared.waker.lock().unwrap() = Some(waker);
    }

    pub fn zh(&self) -> bool {
        self.cfg.prefers_zh()
    }

    pub fn save_config(&self) {
        let _ = self.cfg.save();
    }

    // ------------------------------------------------------------------
    // Derived repo helpers
    // ------------------------------------------------------------------

    pub fn repo(&self) -> Option<RepoInfo> {
        let snapshot = self.snapshot.as_ref()?;
        let repo = snapshot.get("repo")?;
        Some(RepoInfo::from_value(repo))
    }

    pub fn changes(&self) -> Vec<ChangeEntry> {
        let Some(snapshot) = &self.snapshot else { return Vec::new() };
        let Some(status) = snapshot.get("status").and_then(|v| v.as_object()) else { return Vec::new() };
        let mut out: Vec<ChangeEntry> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for (group, key) in [("conflict", "conflicted"), ("untracked", "untracked"), ("unstaged", "unstaged"), ("staged", "staged")] {
            if let Some(arr) = status.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    let path = item.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if path.is_empty() || !seen.insert(path.clone()) {
                        continue;
                    }
                    out.push(ChangeEntry {
                        path,
                        old_path: item.get("oldPath").and_then(|v| v.as_str()).map(|s| s.to_string()),
                        status: item.get("status").and_then(|v| v.as_str()).unwrap_or("M").to_string(),
                        x: item.get("x").and_then(|v| v.as_str()).unwrap_or(".").to_string(),
                        y: item.get("y").and_then(|v| v.as_str()).unwrap_or(".").to_string(),
                        group: group.to_string(),
                    });
                }
            }
        }
        out
    }

    pub fn all_change_paths(&self) -> Vec<String> {
        self.changes().into_iter().map(|c| c.path).collect()
    }

    pub fn selected_paths(&self) -> Vec<String> {
        self.all_change_paths()
            .into_iter()
            .filter(|p| !self.excluded.contains(p))
            .collect()
    }

    pub fn conflicts(&self) -> Vec<String> {
        self.changes()
            .into_iter()
            .filter(|c| c.group == "conflict")
            .map(|c| c.path)
            .collect()
    }

    pub fn operation_in_progress(&self) -> bool {
        self.snapshot
            .as_ref()
            .and_then(|s| s.get("operation"))
            .and_then(|o| o.get("inProgress"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    pub fn background_running(&self) -> bool {
        self.snapshot
            .as_ref()
            .and_then(|s| s.get("background"))
            .and_then(|b| b.get("status"))
            .and_then(|v| v.as_str())
            .map(|s| s == "running")
            .unwrap_or(false)
    }

    pub fn background_mode(&self) -> Option<String> {
        self.snapshot
            .as_ref()
            .and_then(|s| s.get("background"))
            .filter(|b| b.get("status").and_then(|v| v.as_str()) == Some("running"))
            .and_then(|b| b.get("mode"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }

    pub fn toast(&mut self, kind: &str, text: impl Into<String>, output: impl Into<String>, retry: Option<Retry>) {
        let text = text.into();
        let output = output.into();
        self.toast = Some(Toast {
            kind: kind.to_string(),
            text,
            output,
            show_details: false,
            retry,
            expires_at: if kind == "success" { Some(now_ms() + 6500) } else { None },
        });
    }

    pub fn clear_toast(&mut self) {
        self.toast = None;
    }

    pub fn select_repo(&mut self, path: String) {
        if self.selected.as_deref() == Some(path.as_str()) {
            return;
        }
        self.flush_prompt();
        self.save_current_repo_state();
        self.selected = Some(path.clone());
        self.cfg.selected_repo = Some(path.clone());
        self.save_config();
        self.reset_repo_state();
        self.restore_repo_state(&path);
        self.branch_menu_open = false;
        self.next_poll_at = 0.0;
        self.apply_default_tab();
        self.ensure_current_tab_data();
        self.request_snapshot(true, false);
    }

    fn ensure_current_tab_data(&mut self) {
        if self.tab == Tab::History && self.history_repo != self.selected {
            self.request_graph(self.graph_all);
        }
    }

    fn capture_ai_state(&self) -> RepoAiState {
        RepoAiState {
            commit_summary: self.commit_summary.text.clone(),
            commit_body: self.commit_body.text.clone(),
            commit_hint: self.commit_hint.text.clone(),
            preview: self.preview.clone(),
            ai_editing: self.ai_editing,
            message_edited: self.message_edited,
            ai_busy: self.ai_busy,
            ai_error: self.ai_error.clone(),
            ai_replace_undo: self.ai_replace_undo.clone(),
            replace_prompt: self.replace_prompt,
            pending_replace_undo: self.pending_replace_undo.clone(),
        }
    }

    fn apply_ai_state(&mut self, state: RepoAiState) {
        self.commit_summary.replace_text(state.commit_summary);
        self.commit_body.replace_text(state.commit_body);
        self.commit_hint.replace_text(state.commit_hint);
        self.preview = state.preview;
        self.ai_editing = state.ai_editing;
        self.message_edited = state.message_edited;
        self.ai_busy = state.ai_busy;
        self.ai_error = state.ai_error;
        self.ai_replace_undo = state.ai_replace_undo;
        self.replace_prompt = state.replace_prompt;
        self.pending_replace_undo = state.pending_replace_undo;
    }

    /// Stash the selected repository's in-progress UI state before switching away.
    fn save_current_repo_state(&mut self) {
        let Some(repo) = self.selected.clone() else { return };
        // A background task can still be running even if no live busy flag was
        // set yet (for example after a snapshot reported it as running).
        let busy = self.operation_busy.clone().or_else(|| {
            if self.background_running() {
                Some(self.background_mode().unwrap_or_else(|| "sync".into()))
            } else {
                None
            }
        });
        if busy.is_some() || self.operation_target.is_some() {
            self.repo_operations.insert(
                repo.clone(),
                RepoOperationState { busy, target: self.operation_target },
            );
        } else {
            self.repo_operations.remove(&repo);
        }
        let ai = self.capture_ai_state();
        self.repo_ai_states.insert(repo.clone(), ai);
        let session = self.capture_session_state();
        self.repo_sessions.insert(repo, session);
    }

    fn is_tracked_repo(&self, repo: &str) -> bool {
        self.cfg.repos.iter().any(|r| r == repo)
    }

    fn capture_session_state(&self) -> RepoSessionState {
        RepoSessionState {
            conflict: self.conflict.clone(),
            conflict_hint: self.conflict_hint.text.clone(),
            conflict_content: self.conflict_content.text.clone(),
            resolve_queue: self.resolve_queue.clone(),
            resolve_all_active: self.resolve_all_active,
            resolve_failures: self.resolve_failures.clone(),
            resolve_then_push: self.resolve_then_push,
            finish_flow: self.finish_flow.clone(),
            last_bg_status: self.last_bg_status.clone(),
            last_bg_mode: self.last_bg_mode.clone(),
            last_fetch_at: self.last_fetch_at,
            prompt_text: self.prompt_edit.text.clone(),
            prompt_saving: self.prompt_saving,
            last_toast: self.toast.clone(),
        }
    }

    fn apply_session_state(&mut self, state: RepoSessionState) {
        self.conflict = state.conflict;
        self.conflict_hint.replace_text(state.conflict_hint);
        self.conflict_content.replace_text(state.conflict_content);
        self.resolve_queue = state.resolve_queue;
        self.resolve_all_active = state.resolve_all_active;
        self.resolve_failures = state.resolve_failures;
        self.resolve_then_push = state.resolve_then_push;
        self.finish_flow = state.finish_flow;
        self.last_bg_status = state.last_bg_status;
        self.last_bg_mode = state.last_bg_mode;
        self.last_fetch_at = state.last_fetch_at;
        self.prompt_edit.replace_text(state.prompt_text);
        self.prompt_saving = state.prompt_saving;
        self.toast = state.last_toast.filter(|toast| {
            toast.expires_at.map(|expires_at| now_ms() <= expires_at).unwrap_or(true)
        });
    }

    /// Queue feedback for a repository without touching the currently selected
    /// repository's toast. It is shown when the user switches to that repository.
    fn toast_for_repo(&mut self, repo: &str, kind: &str, text: impl Into<String>, output: impl Into<String>, retry: Option<Retry>) {
        if repo.is_empty() || self.selected.as_deref() == Some(repo) {
            self.toast(kind, text, output, retry);
            return;
        }
        if !self.is_tracked_repo(repo) {
            return;
        }
        let text = text.into();
        let output = output.into();
        let toast = Toast {
            kind: kind.to_string(),
            text,
            output,
            show_details: false,
            retry,
            expires_at: if kind == "success" { Some(now_ms() + 6500) } else { None },
        };
        self.repo_sessions.entry(repo.to_string()).or_default().last_toast = Some(toast);
    }

    fn restore_repo_state(&mut self, repo: &str) {
        match self.repo_operations.remove(repo) {
            Some(op) => {
                self.operation_busy = op.busy;
                self.operation_target = op.target;
            }
            None => {
                self.operation_busy = None;
                self.operation_target = None;
            }
        }
        if let Some(ai) = self.repo_ai_states.remove(repo) {
            self.apply_ai_state(ai);
        }
        if let Some(session) = self.repo_sessions.remove(repo) {
            self.apply_session_state(session);
        }
    }

    pub fn set_repo_operation(&mut self, repo: &str, busy: Option<String>, target: Option<u32>) {
        if self.selected.as_deref() == Some(repo) {
            self.operation_busy = busy;
            self.operation_target = target;
            self.repo_operations.remove(repo);
        } else if busy.is_some() || target.is_some() {
            self.repo_operations.insert(repo.to_string(), RepoOperationState { busy, target });
        } else {
            self.repo_operations.remove(repo);
        }
    }

    pub fn clear_repo_operation(&mut self, repo: &str) {
        if self.selected.as_deref() == Some(repo) {
            self.operation_busy = None;
            self.operation_target = None;
        }
        self.repo_operations.remove(repo);
    }

    pub fn repo_operation_busy(&self, repo: &str) -> bool {
        if self.selected.as_deref() == Some(repo) {
            self.operation_busy.is_some() || self.background_running()
        } else {
            self.repo_operations.get(repo).map(|op| op.busy.is_some()).unwrap_or(false)
        }
    }

    /// Switch to the tab chosen in Settings → General (defaults to Commit).
    pub fn apply_default_tab(&mut self) {
        let tab = match self.cfg.default_tab.as_str() {
            "changes" => Tab::Changes,
            "history" => Tab::History,
            "repo" => Tab::Repo,
            _ => Tab::Commit,
        };
        if self.tab != tab {
            self.switch_tab(tab);
        }
    }

    pub fn reset_repo_state(&mut self) {
        self.snapshot = None;
        self.excluded.clear();
        self.diff_sel = None;
        self.diff = None;
        self.diff_loading = false;
        self.history.clear();
        self.history_loaded = false;
        self.history_loading = false;
        self.history_repo = None;
        self.selected_commit = None;
        self.commit_info = None;
        self.commit_diff = None;
        self.selected_commit_file = None;
        self.commit_diff_hash = None;
        self.preview = None;
        self.ai_editing = false;
        self.message_edited = false;
        self.ai_busy = false;
        self.ai_error.clear();
        self.ai_replace_undo = None;
        self.replace_prompt = false;
        self.pending_replace_undo = None;
        self.commit_summary.replace_text("");
        self.commit_body.replace_text("");
        self.commit_hint.replace_text("");
        self.conflict = None;
        self.conflict_hint.replace_text("");
        self.conflict_content.replace_text("");
        self.resolve_queue.clear();
        self.resolve_all_active = false;
        self.resolve_failures.clear();
        self.resolve_then_push = false;
        self.finish_flow = FinishFlow::default();
        self.last_bg_status = None;
        self.last_bg_mode = None;
        self.last_fetch_at = None;
        self.new_branch_open = false;
        self.branch_menu_open = false;
        self.branch_menu_filter.replace_text("");
        self.changes_filter.replace_text("");
        self.graph_filter.replace_text("");
        self.delete_branch_confirm = None;
        self.discard_confirm = None;
        self.abort_confirm = false;
        self.stash_drop_confirm = None;
        self.prompt_dirty = false;
        self.prompt_saving = false;
        self.operation_busy = None;
        self.operation_target = None;
        self.prompt_edit.replace_text("");
        self.stash_message.replace_text("");
        self.new_branch_name.replace_text("");
        self.new_branch_from.replace_text("");
        self.toast = None;
    }

    pub fn add_repo(&mut self, path: String) {
        let normalized = normalize_repo_path(&path);
        if normalized.is_empty() {
            return;
        }
        let added = self.cfg.ensure_repo(&normalized);
        if added || self.selected.as_deref() != Some(normalized.as_str()) {
            self.flush_prompt();
            self.save_current_repo_state();
            self.cfg.selected_repo = Some(normalized.clone());
            self.save_config();
            self.selected = Some(normalized.clone());
            self.reset_repo_state();
            self.restore_repo_state(&normalized);
            self.next_poll_at = 0.0;
            self.next_overview_at = 0.0;
            self.ensure_current_tab_data();
            self.request_snapshot(true, false);
            self.request_overview(false);
        }
    }

    // ------------------------------------------------------------------
    // Add repository: Clone / Create / Add existing
    // ------------------------------------------------------------------

    pub fn open_add_menu(&mut self) {
        if self.add_dialog.is_some() {
            return;
        }
        self.add_menu_open = true;
        self.branch_menu_open = false;
    }

    pub fn add_dialog_busy(&self) -> bool {
        match &self.add_dialog {
            Some(AddDialog::Clone(dialog)) => dialog.busy,
            Some(AddDialog::Create(dialog)) => dialog.busy,
            None => false,
        }
    }

    pub fn close_add_dialog(&mut self) {
        if !self.add_dialog_busy() {
            self.add_dialog = None;
        }
    }

    pub fn open_clone_dialog(&mut self) {
        if self.add_dialog_busy() {
            return;
        }
        self.add_menu_open = false;
        self.branch_menu_open = false;
        let parent = self
            .cfg
            .last_clone_path
            .as_deref()
            .map(expand_local_path)
            .filter(|p| Path::new(p).is_dir())
            .unwrap_or_else(default_parent_dir);
        self.clone_filter.replace_text("");
        self.clone_url.replace_text("");
        self.clone_parent.replace_text(parent);
        self.add_dialog = Some(AddDialog::Clone(CloneDialog {
            tab: CloneTab::GitHub,
            selected: None,
            busy: false,
            error: None,
        }));
        self.github_error = None;
        self.github_auth_required = false;
        self.request_github_repos(false);
    }

    pub fn open_create_dialog(&mut self) {
        if self.add_dialog_busy() {
            return;
        }
        self.add_menu_open = false;
        self.branch_menu_open = false;
        let parent = self
            .cfg
            .last_create_path
            .as_deref()
            .map(expand_local_path)
            .filter(|p| Path::new(p).is_dir())
            .unwrap_or_else(default_parent_dir);
        self.create_name.replace_text("");
        self.create_description.replace_text("");
        self.create_parent.replace_text(parent);
        self.add_dialog = Some(AddDialog::Create(CreateDialog {
            readme: true,
            gitignore: String::new(),
            license: String::new(),
            menu: None,
            busy: false,
            error: None,
        }));
    }

    pub fn request_github_repos(&mut self, force: bool) {
        if self.github_loading || (self.github_loaded && !force) {
            return;
        }
        self.github_loading = true;
        self.github_error = None;
        self.github_auth_required = false;
        let shared = self.shared.clone();
        shared.call(Action::GithubRepos, String::new(), "githubRepos", json!({}));
    }

    pub fn set_clone_tab(&mut self, tab: CloneTab) {
        if let Some(AddDialog::Clone(dialog)) = self.add_dialog.as_mut() {
            dialog.tab = tab;
            dialog.error = None;
        }
    }

    pub fn pick_github_repo(&mut self, full_name: &str) {
        if let Some(AddDialog::Clone(dialog)) = self.add_dialog.as_mut() {
            dialog.selected = Some(full_name.to_string());
            dialog.error = None;
        }
    }

    /// Clone URL implied by the current dialog tab (empty when invalid / nothing selected).
    pub fn clone_url(&self) -> String {
        match &self.add_dialog {
            Some(AddDialog::Clone(dialog)) => match dialog.tab {
                CloneTab::GitHub => dialog
                    .selected
                    .as_ref()
                    .and_then(|name| self.github_repos.iter().find(|r| &r.full_name == name))
                    .map(|r| r.clone_url.clone())
                    .unwrap_or_default(),
                CloneTab::Url => normalize_clone_input(&self.clone_url.text),
            },
            _ => String::new(),
        }
    }

    pub fn clone_destination(&self) -> String {
        let Some(AddDialog::Clone(_)) = self.add_dialog.as_ref() else {
            return String::new();
        };
        let name = repo_name_from_url(&self.clone_url());
        let parent = expand_local_path(&self.clone_parent.text);
        if name.is_empty() || parent.is_empty() {
            return String::new();
        }
        Path::new(&parent).join(name).to_string_lossy().to_string()
    }

    pub fn clone_ready(&self) -> bool {
        let Some(AddDialog::Clone(dialog)) = self.add_dialog.as_ref() else {
            return false;
        };
        !dialog.busy
            && !self.clone_url().is_empty()
            && Path::new(&expand_local_path(&self.clone_parent.text)).is_absolute()
    }

    pub fn create_ready(&self) -> bool {
        let Some(AddDialog::Create(dialog)) = self.add_dialog.as_ref() else {
            return false;
        };
        !dialog.busy
            && valid_repo_dir_name(self.create_name.text.trim()).is_ok()
            && Path::new(&expand_local_path(&self.create_parent.text)).is_absolute()
    }

    pub fn submit_clone(&mut self) {
        if !self.clone_ready() {
            return;
        }
        let url = self.clone_url();
        let parent = expand_local_path(&self.clone_parent.text);
        let Some(AddDialog::Clone(dialog)) = self.add_dialog.as_mut() else {
            return;
        };
        dialog.busy = true;
        dialog.error = None;
        let shared = self.shared.clone();
        shared.call(
            Action::CloneRepo { parent: parent.clone() },
            String::new(),
            "cloneRepo",
            json!({"url": url, "parent": parent}),
        );
    }

    pub fn submit_create(&mut self) {
        if !self.create_ready() {
            return;
        }
        let Some(AddDialog::Create(dialog)) = self.add_dialog.as_mut() else {
            return;
        };
        let name = self.create_name.text.trim().to_string();
        let description = self.create_description.text.trim().to_string();
        let parent = expand_local_path(&self.create_parent.text);
        let readme = dialog.readme;
        let gitignore = dialog.gitignore.clone();
        let license = dialog.license.clone();
        dialog.busy = true;
        dialog.error = None;
        let shared = self.shared.clone();
        shared.call(
            Action::CreateRepo { name: name.clone(), parent: parent.clone() },
            String::new(),
            "createRepo",
            json!({
                "name": name,
                "parent": parent,
                "description": description,
                "readme": readme,
                "gitignore": gitignore,
                "license": license,
            }),
        );
    }

    pub fn remove_repo(&mut self, path: &str) {
        self.cfg.remove_repo(path);
        self.repo_overviews.remove(path);
        self.repo_operations.remove(path);
        self.repo_ai_states.remove(path);
        self.repo_sessions.remove(path);
        self.save_config();
        if self.selected.as_deref() == Some(path) {
            let next = self.cfg.repos.first().cloned();
            self.selected = next.clone();
            self.reset_repo_state();
            if let Some(repo) = next {
                self.restore_repo_state(&repo);
            }
            self.next_poll_at = 0.0;
            self.ensure_current_tab_data();
            self.request_snapshot(false, false);
        }
    }

    pub fn switch_tab(&mut self, tab: Tab) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.diff_sel = None;
        self.diff = None;
        if tab == Tab::History {
            if !self.history_loaded || self.history_repo != self.selected {
                self.request_graph(self.graph_all);
            }
            if let Some(hash) = self.selected_commit.clone() {
                if self.commit_info.is_none() {
                    self.request_commit_info(&hash);
                }
            }
        }
    }

    pub fn toast_err(&mut self, error: GitError) {
        let code = error.code.clone();
        self.toast("error", error.message, error.stderr, None);
        let _ = code;
    }

    pub fn require_busy_free(&mut self) -> bool {
        let background = self.background_running();
        if background || self.operation_busy.is_some() {
            let zh = self.zh();
            let text = if background {
                if zh { "后台同步进行中，请等待它完成" } else { "A background sync is running — wait for it to finish" }
            } else if zh {
                "有操作正在进行中，请等待它完成"
            } else {
                "An operation is in progress — wait for it to finish"
            };
            self.toast("info", text, "", None);
            return false;
        }
        true
    }

    // ------------------------------------------------------------------
    // Dispatching
    // ------------------------------------------------------------------

    pub fn request_snapshot(&mut self, manual: bool, with_graph: bool) {
        let Some(repo) = self.selected.clone() else { return };
        let shared = self.shared.clone();
        let action = Action::Snapshot { manual, with_graph };
        self.snapshot_inflight = true;
        if manual {
            self.snapshot_manual = true;
        }
        shared.call(action, repo.clone(), "snapshot", json!({"cwd": repo}));
    }

    pub fn request_overview(&mut self, manual: bool) {
        let paths: Vec<String> = self.cfg.repos.clone();
        if paths.is_empty() {
            self.overview_manual_pending = false;
            return;
        }
        if self.overview_inflight {
            if manual {
                self.overview_manual_pending = true;
            }
            return;
        }
        self.overview_inflight = true;
        self.sidebar_refreshing = true;
        let shared = self.shared.clone();
        let repo = self.selected.clone().unwrap_or_default();
        shared.call(Action::Overview { manual }, repo, "overview", json!({"paths": paths}));
    }

    pub fn request_graph(&mut self, all: bool) {
        let Some(repo) = self.selected.clone() else { return };
        self.graph_all = all;
        self.history_loading = true;
        self.history_repo = Some(repo.clone());
        let shared = self.shared.clone();
        shared.call(
            Action::Graph { all },
            repo.clone(),
            "graph",
            json!({"cwd": repo, "all": all, "limit": 150}),
        );
    }

    pub fn request_commit_info(&mut self, hash: &str) {
        let Some(repo) = self.selected.clone() else { return };
        let shared = self.shared.clone();
        shared.call(
            Action::CommitInfo { hash: hash.to_string() },
            repo.clone(),
            "commitInfo",
            json!({"cwd": repo, "hash": hash}),
        );
    }

    pub fn request_commit_diff(&mut self, hash: &str) {
        let Some(repo) = self.selected.clone() else { return };
        self.commit_diff_loading = true;
        self.commit_diff_hash = Some(hash.to_string());
        let shared = self.shared.clone();
        shared.call(
            Action::CommitDiff { hash: hash.to_string() },
            repo.clone(),
            "diff",
            json!({"cwd": repo, "mode": "commit", "hash": hash}),
        );
    }

    pub fn request_diff(&mut self, selection: DiffSel) {
        let Some(repo) = self.selected.clone() else { return };
        let mut params = json!({"cwd": repo, "mode": selection.mode, "path": selection.path});
        if let Some(hash) = &selection.hash {
            params["hash"] = json!(hash);
        }
        self.diff_sel = Some(selection.clone());
        self.diff_loading = true;
        self.diff = None;
        let shared = self.shared.clone();
        shared.call(Action::Diff { selection }, repo, "diff", params);
    }

    fn start_sync_for_repo(&mut self, repo: &str, mode: &str, push_intent: bool) {
        let busy = match mode {
            "pull" => "pull",
            "push" => "push",
            _ => "sync",
        };
        self.set_repo_operation(repo, Some(busy.to_string()), None);
        let shared = self.shared.clone();
        shared.call(
            Action::Sync { mode: mode.to_string(), push_intent },
            repo.to_string(),
            "sync",
            json!({"cwd": repo, "mode": mode, "background": true, "autoStash": self.cfg.auto_stash}),
        );
    }

    pub fn start_sync(&mut self, mode: &str, push_intent: bool) {
        let Some(repo) = self.selected.clone() else { return };
        if !self.require_busy_free() {
            return;
        }
        self.start_sync_for_repo(&repo, mode, push_intent);
    }

    fn start_fetch_for_repo(&mut self, repo: &str) {
        self.set_repo_operation(repo, Some("fetch".to_string()), None);
        let shared = self.shared.clone();
        shared.call(Action::Fetch, repo.to_string(), "fetch", json!({"cwd": repo}));
    }

    pub fn start_fetch(&mut self) {
        let Some(repo) = self.selected.clone() else { return };
        if !self.require_busy_free() {
            return;
        }
        self.start_fetch_for_repo(&repo);
    }

    pub fn retry_sync(&mut self, repo: String, mode: String) {
        if self.selected.as_deref() == Some(repo.as_str()) {
            if !self.require_busy_free() {
                return;
            }
        } else if self.repo_operation_busy(&repo) {
            let zh = self.zh();
            let text = if zh { "该项目有操作正在进行中，请等待完成" } else { "An operation is already running for that repository" };
            self.toast("info", text, "", None);
            return;
        }
        self.start_sync_for_repo(&repo, &mode, mode != "pull");
    }

    pub fn retry_fetch(&mut self, repo: String) {
        if self.selected.as_deref() == Some(repo.as_str()) {
            if !self.require_busy_free() {
                return;
            }
        } else if self.repo_operation_busy(&repo) {
            let zh = self.zh();
            let text = if zh { "该项目有操作正在进行中，请等待完成" } else { "An operation is already running for that repository" };
            self.toast("info", text, "", None);
            return;
        }
        self.start_fetch_for_repo(&repo);
    }

    pub fn retry_ai_commit(&mut self, repo: String) {
        if self.selected.as_deref() == Some(repo.as_str()) {
            self.start_ai_commit();
            return;
        }
        let zh = self.zh();
        let text = if zh { "请先切换到该项目再重试" } else { "Switch to that repository to retry" };
        self.toast("info", text, "", None);
    }

    pub fn start_ai_commit(&mut self) {
        let Some(repo) = self.selected.clone() else { return };
        if self.ai_busy {
            return;
        }
        self.ai_busy = true;
        self.ai_error.clear();
        self.replace_prompt = false;
        let paths = self.selected_paths();
        let hint = self.commit_hint.text.trim().to_string();
        let replaced = self.pending_replace_undo.take();
        let shared = self.shared.clone();
        shared.call(
            Action::AiCommit { paths: paths.clone(), hint: hint.clone(), replaced },
            repo.clone(),
            "aiCommit",
            json!({"cwd": repo, "hint": hint, "paths": paths, "effort": "auto"}),
        );
    }

    pub fn request_ai_commit_with_replace_confirm(&mut self) {
        if self.ai_busy {
            return;
        }
        let has_manual = self.message_edited
            || !self.commit_summary.text.trim().is_empty()
            || !self.commit_body.text.trim().is_empty();
        if has_manual && (self.preview.is_some() || self.ai_editing || self.preview.is_none()) {
            // If there is any hand-written content, confirm before replacing it.
            if !self.commit_summary.text.trim().is_empty() || !self.commit_body.text.trim().is_empty() {
                self.pending_replace_undo = Some((self.commit_summary.text.clone(), self.commit_body.text.clone()));
                self.replace_prompt = true;
                return;
            }
        }
        self.start_ai_commit();
    }

    pub fn confirm_replace(&mut self) {
        self.replace_prompt = false;
        self.start_ai_commit();
    }

    pub fn cancel_replace(&mut self) {
        self.replace_prompt = false;
        self.pending_replace_undo = None;
    }

    pub fn undo_ai_replace(&mut self) {
        if let Some((subject, body)) = self.ai_replace_undo.take() {
            self.commit_summary.replace_text(subject.clone());
            self.commit_body.replace_text(body.clone());
            if let Some(preview) = self.preview.as_mut() {
                preview.subject = subject;
                preview.body = body;
            }
            self.ai_editing = true;
            self.message_edited = true;
        }
    }

    pub fn commit_now(&mut self) {
        let Some(repo) = self.selected.clone() else { return };
        if !self.require_busy_free() {
            return;
        }
        if self.operation_in_progress() {
            return;
        }
        if !self.conflicts().is_empty() {
            return;
        }
        let message = self.commit_message();
        if message.trim().is_empty() {
            return;
        }
        let selected = self.selected_paths();
        if selected.is_empty() {
            return;
        }
        let selected_set: HashSet<String> = selected.iter().cloned().collect();
        let exclude: Vec<String> = self.all_change_paths().into_iter().filter(|p| !selected_set.contains(p)).collect();
        self.set_repo_operation(&repo, Some("commit".into()), None);
        let push_after = self.cfg.push_after_commit;
        let shared = self.shared.clone();
        shared.call(
            Action::Commit { paths: selected.clone(), exclude: exclude.clone(), push_after },
            repo.clone(),
            "commit",
            json!({"cwd": repo, "message": message, "paths": selected, "exclude": exclude}),
        );
    }

    pub fn commit_message(&self) -> String {
        let subject = self.commit_summary.text.trim();
        let body = self.commit_body.text.trim();
        if body.is_empty() {
            subject.to_string()
        } else if subject.is_empty() {
            body.to_string()
        } else {
            format!("{subject}\n\n{body}")
        }
    }

    pub fn open_conflict(&mut self, path: String, then_push: bool) {
        let Some(repo) = self.selected.clone() else { return };
        self.conflict_hint.replace_text("");
        self.conflict_content.replace_text("");
        self.conflict = Some(ConflictModal {
            path: path.clone(),
            info: None,
            loading: true,
            hint: String::new(),
            content_empty: true,
            content_len: 0,
            preview: None,
            preview_model: String::new(),
            warning: String::new(),
            busy: None,
            then_push,
        });
        let shared = self.shared.clone();
        shared.call(
            Action::ConflictInfo { path: path.clone(), then_push },
            repo.clone(),
            "conflictInfo",
            json!({"cwd": repo, "path": path}),
        );
    }

    pub fn start_resolve_all(&mut self, paths: Vec<String>, then_push: bool) {
        if paths.is_empty() || self.resolve_all_active {
            return;
        }
        self.resolve_all_active = true;
        self.resolve_then_push = then_push;
        self.resolve_failures.clear();
        self.resolve_queue = paths;
        self.resolve_modal_next(None);
    }

    fn resolve_modal_next(&mut self, first: Option<String>) {
        let had_first = first.is_some();
        let next = first.or_else(|| self.resolve_queue.first().cloned());
        let Some(path) = next else {
            self.resolve_all_active = false;
            let failures = self.resolve_failures.clone();
            let zh = self.zh();
            if failures.is_empty() {
                let text = if zh { "AI 已解决全部冲突" } else { "AI resolved all conflicts" };
                self.toast("success", text, "", None);
            } else {
                let text = if zh {
                    format!("AI 解决部分冲突失败：{}", failures.join("；"))
                } else {
                    format!("AI could not resolve: {}", failures.join("; "))
                };
                self.toast("error", text, "", None);
            }
            self.request_snapshot(false, false);
            self.maybe_finish_after_conflicts(self.resolve_then_push);
            return;
        };
        if !had_first && !self.resolve_queue.is_empty() {
            self.resolve_queue.remove(0);
        }
        let Some(repo) = self.selected.clone() else { return };
        self.set_repo_operation(&repo, Some("aiResolve".into()), None);
        let hint = self.conflict.as_ref().map(|c| c.hint.clone()).unwrap_or_default();
        let shared = self.shared.clone();
        let from_all = true;
        let then_push = self.resolve_then_push;
        shared.call(
            Action::AiResolve { path: path.clone(), apply: true, from_all, then_push },
            repo.clone(),
            "aiResolve",
            json!({"cwd": repo, "path": path, "apply": true, "hint": hint}),
        );
    }

    pub fn maybe_finish_after_conflicts(&mut self, then_push: bool) {
        if then_push {
            self.finish_flow.push_intent = true;
        }
        let flow = self.finish_flow.clone();
        let Some(repo) = self.selected.clone() else { return };
        if flow.stash_in_pop {
            if let Some(hash) = flow.stash_hash.clone() {
                self.set_repo_operation(&repo, Some("finish".into()), None);
                let shared = self.shared.clone();
                shared.call(
                    Action::StashDrop { auto_flow: true },
                    repo.clone(),
                    "stashDrop",
                    json!({"cwd": repo, "hash": hash}),
                );
                return;
            }
        }
        if self.operation_in_progress() || flow.stash_hash.is_some() || flow.push_intent {
            self.set_repo_operation(&repo, Some("continue".into()), None);
            let shared = self.shared.clone();
            shared.call(
                Action::ContinueOp { push_intent: flow.push_intent },
                repo.clone(),
                "continueOperation",
                json!({"cwd": repo}),
            );
            return;
        }
        self.request_snapshot(false, false);
    }

    pub fn after_continue_result(&mut self, repo: &str, result: &Value) {
        let conflict = result.get("conflict").and_then(|v| v.as_bool()).unwrap_or(false);
        if conflict {
            let zh = self.zh();
            let text = if zh { "还有冲突需要解决" } else { "More conflicts need resolving" };
            self.toast("info", text, "", None);
            self.request_snapshot(false, false);
            return;
        }
        if let Some(hash) = result.get("stashHash").and_then(|v| v.as_str()).filter(|h| !h.is_empty()) {
            self.finish_flow.stash_hash = Some(hash.to_string());
            self.finish_flow.stash_in_pop = false;
        }
        let flow = self.finish_flow.clone();
        if let Some(hash) = flow.stash_hash.clone() {
            self.set_repo_operation(repo, Some("stashPop".into()), None);
            let shared = self.shared.clone();
            shared.call(
                Action::StashPop { auto_flow: true },
                repo.to_string(),
                "stashPop",
                json!({"cwd": repo, "hash": hash}),
            );
            return;
        }
        if flow.push_intent {
            self.finish_flow = FinishFlow::default();
            self.start_sync("push", false);
            return;
        }
        self.finish_flow = FinishFlow::default();
        self.request_snapshot(false, false);
    }

    pub fn after_stash_auto_result(&mut self, repo: &str, result: &Value, is_pop: bool) {
        if is_pop {
            let conflict = result.get("conflict").and_then(|v| v.as_bool()).unwrap_or(false);
            let missing = result.get("missing").and_then(|v| v.as_bool()).unwrap_or(false);
            if conflict {
                self.finish_flow.stash_in_pop = true;
                let zh = self.zh();
                let text = if zh { "恢复 stash 时产生冲突，请解决" } else { "Restoring the stash produced conflicts — resolve them" };
                self.toast("error", text, "", None);
                self.request_snapshot(false, false);
                return;
            }
            if missing || result.get("conflict").is_none() {
                self.finish_flow.stash_hash = None;
                self.finish_flow.stash_in_pop = false;
            }
        } else {
            // stash drop completed
            self.finish_flow.stash_hash = None;
            self.finish_flow.stash_in_pop = false;
        }
        let flow = self.finish_flow.clone();
        if flow.push_intent {
            self.finish_flow = FinishFlow::default();
            self.start_sync("push", false);
            return;
        }
        self.finish_flow = FinishFlow::default();
        self.request_snapshot(false, false);
        let _ = repo;
    }

    pub fn open_settings(&mut self) {
        self.cfg.ai.migrate_legacy();
        let ai = &self.cfg.ai;
        self.set_provider = match ai.provider.as_str() {
            "magpie" => "magpie".to_string(),
            p if p.starts_with("custom:") => p.to_string(),
            _ => ai
                .custom_providers
                .first()
                .map(|p| format!("custom:{}", p.id))
                .unwrap_or_else(|| "magpie".into()),
        };
        self.set_effort = ai.effort.clone();
        self.set_model_choice = ai.selected_model();
        self.show_keys = false;
        let id = self
            .set_provider
            .strip_prefix("custom:")
            .map(str::to_string)
            .or_else(|| ai.custom_providers.first().map(|p| p.id.clone()))
            .unwrap_or_default();
        let prompt = self
            .snapshot
            .as_ref()
            .and_then(|s| s.get("commitPrompt"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        self.prompt_edit.replace_text(prompt);
        self.prompt_dirty = false;
        self.settings_open = true;
        self.settings_category = "general".into();
        self.settings_query.replace_text("");
        self.settings_menu = None;
        self.branch_menu_open = false;
        self.add_menu_open = false;
        self.load_custom_editor(&id);
        if self.models.is_none() && !self.models_loading {
            self.request_models(false);
        }
    }

    /// Load a custom provider's saved values into the form editors.
    pub fn load_custom_editor(&mut self, id: &str) {
        self.custom_editing = id.to_string();
        if let Some(cp) = self.cfg.ai.custom_provider(&format!("custom:{id}")).cloned() {
            self.custom_name_edit.replace_text(cp.name);
            self.custom_base.replace_text(cp.base_url);
            self.custom_key.replace_text("");
            self.custom_model.replace_text(cp.model);
        }
    }

    pub fn close_settings(&mut self, tx: &mut rune::Tx) {
        self.save_settings();
        self.settings_open = false;
        tx.focus("tab-commit", true);
    }

    pub fn save_settings(&mut self) {
        let provider = self.set_provider.clone();
        self.cfg.ai.provider = provider.clone();
        self.cfg.ai.effort = self.set_effort.clone();
        let editing = self.custom_editing.clone();
        if !editing.is_empty() {
            let name = self.custom_name_edit.text.trim().to_string();
            let base = self.custom_base.text.trim().to_string();
            let key = self.custom_key.text.trim().to_string();
            let model = self.custom_model.text.trim().to_string();
            if let Some(cp) = self.cfg.ai.custom_provider_mut(&editing) {
                cp.name = name;
                cp.base_url = base;
                if !key.is_empty() {
                    cp.api_key = key;
                }
                cp.model = model;
            }
        }
        self.cfg.ai.model = self.set_model_choice.clone();
        if provider == "magpie" && (self.cfg.ai.model.is_empty() || self.cfg.ai.model == "default") {
            self.cfg.ai.model = external_ai()
                .map(|ext| ext.model)
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_default();
        }
        if provider.starts_with("custom:") && self.cfg.ai.model.is_empty() {
            self.cfg.ai.model = self.cfg.ai.model_for(&provider);
        }
        self.shared.ops.set_settings(self.cfg.ai.clone());
        self.save_config();
    }

    pub fn choose_provider(&mut self, provider: &str) {
        self.set_provider = provider.to_string();
        self.cfg.ai.provider = provider.to_string();
        self.settings_menu = None;
        if let Some(id) = provider.strip_prefix("custom:") {
            let id = id.to_string();
            self.cfg.ai.active_custom = id.clone();
            self.load_custom_editor(&id);
            self.set_model_choice = self.cfg.ai.model_for(provider);
            if self.set_model_choice.is_empty() {
                self.set_model_choice = "default".into();
            }
            self.cfg.ai.model = self.set_model_choice.clone();
        } else {
            self.cfg.ai.model = String::new();
            self.set_model_choice = external_ai()
                .map(|ext| ext.model)
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| "auto/deepseek-v4.1-flash".into());
            self.cfg.ai.model = self.set_model_choice.clone();
        }
        self.save_settings();
    }

    /// Append a new blank custom API provider and select it.
    pub fn add_custom_provider(&mut self) {
        let mut n = self.cfg.ai.custom_providers.len() + 1;
        let mut id = format!("custom-{n}");
        while self.cfg.ai.custom_provider(&format!("custom:{id}")).is_some() {
            n += 1;
            id = format!("custom-{n}");
        }
        self.cfg.ai.custom_providers.push(CustomProvider {
            id: id.clone(),
            name: format!("自定义 API {n}"),
            format: "openai".into(),
            base_url: "https://api.openai.com/v1".into(),
            api_key: String::new(),
            model: "gpt-4o-mini".into(),
        });
        self.choose_provider(&format!("custom:{id}"));
    }

    pub fn remove_custom_provider(&mut self, id: &str) {
        self.cfg.ai.custom_providers.retain(|p| p.id != id);
        if self.set_provider == format!("custom:{id}") {
            if let Some(next) = self.cfg.ai.custom_providers.first().map(|p| format!("custom:{}", p.id)) {
                self.choose_provider(&next);
            } else {
                self.choose_provider("magpie");
            }
        } else {
            self.save_settings();
        }
    }

    /// Pick a model from the catalogue on the Models page.
    pub fn choose_catalog_model(&mut self, group_id: &str, model_id: &str) {
        self.set_model_choice = model_id.to_string();
        self.cfg.ai.model = model_id.to_string();
        if let Some(id) = group_id.strip_prefix("custom:") {
            let id = id.to_string();
            if let Some(cp) = self.cfg.ai.custom_provider_mut(&id) {
                cp.model = model_id.to_string();
            }
            self.cfg.ai.provider = group_id.to_string();
            self.cfg.ai.active_custom = id.clone();
            self.set_provider = group_id.to_string();
            self.load_custom_editor(&id);
        } else {
            self.cfg.ai.provider = group_id.to_string();
            self.set_provider = group_id.to_string();
        }
        self.save_settings();
    }

    pub fn set_custom_format(&mut self, format: &str) {
        let id = self.custom_editing.clone();
        if let Some(cp) = self.cfg.ai.custom_provider_mut(&id) {
            cp.format = if format == "anthropic" { "anthropic".into() } else { "openai".into() };
        }
        self.save_settings();
    }

    fn update_error(message: String) -> GitError {
        GitError {
            code: "update".into(),
            message,
            stderr: String::new(),
            stdout: String::new(),
            exit_code: None,
            data: None,
        }
    }

    /// Query GitHub Releases in the background; results arrive as `Action::UpdateCheck`.
    pub fn check_updates(&mut self) {
        if matches!(self.update, UpdateState::Checking | UpdateState::Installing(_)) {
            return;
        }
        self.update = UpdateState::Checking;
        let shared = self.shared.clone();
        let _ = rune::task::spawn("wdx-update", move || {
            let result = update::latest()
                .map(|info| info.to_value())
                .map_err(Self::update_error);
            shared.emit(Event { action: Action::UpdateCheck, repo: String::new(), result });
        });
    }

    /// Download and stage the available update. On success the app quits and the staged
    /// bundle replaces the installed one before relaunching.
    pub fn install_update(&mut self) {
        let UpdateState::Available(info) = self.update.clone() else { return };
        if !info.can_auto_install() {
            return;
        }
        self.update = UpdateState::Installing(info.clone());
        let shared = self.shared.clone();
        let _ = rune::task::spawn("wdx-update", move || {
            let result = update::install(&info)
                .map(|_| json!({}))
                .map_err(Self::update_error);
            shared.emit(Event {
                action: Action::UpdateInstall,
                repo: String::new(),
                result,
            });
        });
    }

    pub fn request_models(&mut self, force: bool) {
        if self.models_loading {
            return;
        }
        if force {
            clear_external_ai_cache();
        }
        self.models_loading = true;
        let shared = self.shared.clone();
        let repo = self.selected.clone().unwrap_or_default();
        shared.call(Action::Models, repo, "models", json!({"force": force}));
    }

    pub fn flush_prompt(&mut self) {
        if !self.prompt_dirty {
            return;
        }
        if let Some(repo) = self.selected.clone() {
            let prompt = self.prompt_edit.text.trim().to_string();
            self.prompt_dirty = false;
            self.prompt_saving = true;
            let shared = self.shared.clone();
            shared.call(
                Action::SetCommitPrompt,
                repo.clone(),
                "setCommitPrompt",
                json!({"cwd": repo, "prompt": prompt}),
            );
        }
    }

    pub fn save_prompt(&mut self) {
        if self.prompt_saving {
            return;
        }
        if let Some(repo) = self.selected.clone() {
            let prompt = self.prompt_edit.text.trim().to_string();
            self.prompt_dirty = false;
            self.prompt_saving = true;
            let shared = self.shared.clone();
            shared.call(
                Action::SetCommitPrompt,
                repo.clone(),
                "setCommitPrompt",
                json!({"cwd": repo, "prompt": prompt}),
            );
        }
    }

    fn apply_ai_success_current(&mut self, value: &Value, replaced: Option<(String, String)>) {
        let (subject, body, preview, warning) = parse_ai_preview(value);
        if let Some((old_subject, old_body)) = replaced {
            self.ai_replace_undo = Some((old_subject, old_body));
        }
        self.commit_summary.replace_text(subject);
        self.commit_body.replace_text(body);
        self.preview = Some(preview);
        self.ai_editing = false;
        self.message_edited = false;
        self.ai_error.clear();
        if !warning.is_empty() {
            self.toast("info", warning, "", None);
        }
    }

    fn apply_ai_success_stored(&mut self, repo: &str, value: &Value, replaced: Option<(String, String)>) -> String {
        let (subject, body, preview, warning) = parse_ai_preview(value);
        let state = self.repo_ai_states.entry(repo.to_string()).or_default();
        if let Some((old_subject, old_body)) = replaced {
            state.ai_replace_undo = Some((old_subject, old_body));
        }
        state.commit_summary = subject;
        state.commit_body = body;
        state.preview = Some(preview);
        state.ai_editing = false;
        state.message_edited = false;
        state.ai_error.clear();
        state.ai_busy = false;
        warning
    }

    fn conflict_info_reload_for_repo(&self, repo: &str, path: &str) {
        let shared = self.shared.clone();
        shared.call(
            Action::ConflictInfoReload,
            repo.to_string(),
            "conflictInfo",
            json!({"cwd": repo, "path": path}),
        );
    }

    fn maybe_finish_after_conflicts_for_repo(&mut self, repo: &str, then_push: bool) {
        if self.selected.as_deref() == Some(repo) {
            self.maybe_finish_after_conflicts(then_push);
            return;
        }
        if !self.is_tracked_repo(repo) {
            return;
        }
        let flow = {
            let session = self.repo_sessions.entry(repo.to_string()).or_default();
            if then_push {
                session.finish_flow.push_intent = true;
            }
            session.finish_flow.clone()
        };
        if flow.stash_in_pop {
            if let Some(hash) = flow.stash_hash.clone() {
                self.set_repo_operation(repo, Some("finish".into()), None);
                let shared = self.shared.clone();
                shared.call(
                    Action::StashDrop { auto_flow: true },
                    repo.to_string(),
                    "stashDrop",
                    json!({"cwd": repo, "hash": hash}),
                );
                return;
            }
        }
        if flow.stash_hash.is_some() || flow.push_intent {
            self.set_repo_operation(repo, Some("continue".into()), None);
            let shared = self.shared.clone();
            shared.call(
                Action::ContinueOp { push_intent: flow.push_intent },
                repo.to_string(),
                "continueOperation",
                json!({"cwd": repo}),
            );
        }
    }

    fn resolve_modal_next_for_repo(&mut self, repo: &str) {
        if !self.is_tracked_repo(repo) {
            return;
        }
        let next_path = {
            let session = self.repo_sessions.entry(repo.to_string()).or_default();
            let next = session.resolve_queue.first().cloned();
            if next.is_some() {
                session.resolve_queue.remove(0);
            }
            next
        };
        if let Some(path) = next_path {
            let (hint, then_push) = {
                let session = self.repo_sessions.entry(repo.to_string()).or_default();
                (
                    session.conflict.as_ref().map(|c| c.hint.clone()).unwrap_or_default(),
                    session.resolve_then_push,
                )
            };
            self.set_repo_operation(repo, Some("aiResolve".into()), None);
            let shared = self.shared.clone();
            shared.call(
                Action::AiResolve {
                    path: path.clone(),
                    apply: true,
                    from_all: true,
                    then_push,
                },
                repo.to_string(),
                "aiResolve",
                json!({"cwd": repo, "path": path, "apply": true, "hint": hint}),
            );
            return;
        }
        let (failures, then_push) = {
            let session = self.repo_sessions.entry(repo.to_string()).or_default();
            session.resolve_all_active = false;
            (session.resolve_failures.clone(), session.resolve_then_push)
        };
        let zh = self.zh();
        if failures.is_empty() {
            let text = if zh { "AI 已解决全部冲突" } else { "AI resolved all conflicts" };
            self.toast_for_repo(repo, "success", text, "", None);
        } else {
            let text = if zh {
                format!("AI 解决部分冲突失败：{}", failures.join("；"))
            } else {
                format!("AI could not resolve: {}", failures.join("; "))
            };
            self.toast_for_repo(repo, "error", text, "", None);
        }
        self.maybe_finish_after_conflicts_for_repo(repo, then_push);
    }

    fn apply_resolution_stored(
        &mut self,
        repo: &str,
        path: &str,
        result: Result<Value, GitError>,
        success: String,
    ) {
        if !self.is_tracked_repo(repo) {
            return;
        }
        match result {
            Ok(value) => {
                let unmerged = value.get("unmerged").and_then(|v| v.as_u64()).unwrap_or(1);
                self.toast_for_repo(repo, "success", success, "", None);
                let has_conflict = self
                    .repo_sessions
                    .get(repo)
                    .map(|s| s.conflict.is_some())
                    .unwrap_or(false);
                let then_push = self
                    .repo_sessions
                    .get(repo)
                    .and_then(|s| s.conflict.as_ref())
                    .map(|c| c.then_push)
                    .unwrap_or(false);
                if unmerged == 0 {
                    if let Some(session) = self.repo_sessions.get_mut(repo) {
                        session.conflict = None;
                    }
                    self.maybe_finish_after_conflicts_for_repo(repo, then_push);
                } else if has_conflict {
                    if let Some(session) = self.repo_sessions.get_mut(repo) {
                        if let Some(conflict) = session.conflict.as_mut() {
                            conflict.info = None;
                            conflict.loading = true;
                            conflict.busy = None;
                            conflict.preview = None;
                            conflict.warning.clear();
                            conflict.content_empty = true;
                            conflict.content_len = 0;
                        }
                        session.conflict_content.clear();
                    }
                    self.conflict_info_reload_for_repo(repo, path);
                }
            }
            Err(error) => {
                if let Some(session) = self.repo_sessions.get_mut(repo) {
                    if let Some(conflict) = session.conflict.as_mut() {
                        conflict.busy = None;
                        conflict.warning = error.message.clone();
                    }
                }
                self.toast_for_repo(repo, "error", error.message, error.stderr, None);
            }
        }
    }

    fn handle_ai_resolve_stored(
        &mut self,
        repo: &str,
        path: &str,
        apply: bool,
        from_all: bool,
        then_push: bool,
        result: Result<Value, GitError>,
    ) {
        if !self.is_tracked_repo(repo) {
            if apply {
                self.clear_repo_operation(repo);
            }
            return;
        }
        if !apply {
            let mut set_content: Option<String> = None;
            let mut error_toast: Option<(String, String)> = None;
            {
                let session = self.repo_sessions.entry(repo.to_string()).or_default();
                if let Some(conflict) = session.conflict.as_mut() {
                    if conflict.path == path {
                        conflict.loading = false;
                        conflict.busy = None;
                        match result {
                            Ok(value) => {
                                let suggested = value.get("suggested").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                let delete = value.get("delete").and_then(|v| v.as_bool()).unwrap_or(false);
                                conflict.preview_model = value.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                conflict.warning = value.get("warning").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                conflict.preview = Some(value);
                                if !suggested.is_empty() {
                                    conflict.content_empty = false;
                                    conflict.content_len = suggested.chars().count();
                                    set_content = Some(suggested);
                                } else if delete {
                                    conflict.content_empty = false;
                                    conflict.content_len = 0;
                                }
                            }
                            Err(error) => {
                                conflict.warning = error.message.clone();
                                error_toast = Some((error.message, error.stderr));
                            }
                        }
                    }
                }
            }
            if let Some(content) = set_content {
                self.repo_sessions.entry(repo.to_string()).or_default().conflict_content = content;
            }
            if let Some((message, stderr)) = error_toast {
                let zh = self.zh();
                let text = if zh { format!("AI 建议失败：{}", message) } else { format!("AI suggestion failed: {}", message) };
                self.toast_for_repo(repo, "error", text, stderr, None);
            }
            return;
        }
        self.clear_repo_operation(repo);
        if from_all {
            match result {
                Ok(value) => {
                    let unmerged = value.get("unmerged").and_then(|v| v.as_u64()).unwrap_or(1);
                    if unmerged == 0 {
                        if let Some(session) = self.repo_sessions.get_mut(repo) {
                            session.resolve_queue.clear();
                            session.resolve_all_active = false;
                            session.finish_flow.push_intent = session.finish_flow.push_intent || then_push;
                            if session.conflict.as_ref().map(|c| c.path == path).unwrap_or(false) {
                                session.conflict = None;
                            }
                        }
                        let zh = self.zh();
                        let text = if zh { "AI 已解决全部冲突" } else { "AI resolved all conflicts" };
                        self.toast_for_repo(repo, "success", text, "", None);
                        self.maybe_finish_after_conflicts_for_repo(repo, then_push);
                    } else {
                        self.resolve_modal_next_for_repo(repo);
                    }
                }
                Err(error) => {
                    let zh = self.zh();
                    let failure = if zh {
                        format!("{}：{}", path, error.message)
                    } else {
                        format!("{}: {}", path, error.message)
                    };
                    self.repo_sessions
                        .entry(repo.to_string())
                        .or_default()
                        .resolve_failures
                        .push(failure);
                    self.resolve_modal_next_for_repo(repo);
                }
            }
            return;
        }
        let matches = self
            .repo_sessions
            .get(repo)
            .and_then(|s| s.conflict.as_ref())
            .map(|c| c.path == path)
            .unwrap_or(false);
        if !matches {
            return;
        }
        let Some(mut conflict) = self
            .repo_sessions
            .get_mut(repo)
            .and_then(|s| s.conflict.take())
        else {
            return;
        };
        conflict.loading = false;
        conflict.busy = None;
        match result {
            Ok(value) => {
                let unmerged = value.get("unmerged").and_then(|v| v.as_u64()).unwrap_or(1);
                let warning = value.get("warning").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let zh = self.zh();
                let text = if zh { format!("已解决 {path}") } else { format!("Resolved {path}") };
                self.toast_for_repo(repo, "success", text, warning, None);
                if unmerged == 0 {
                    self.maybe_finish_after_conflicts_for_repo(repo, then_push);
                } else {
                    conflict.info = None;
                    conflict.loading = true;
                    conflict.preview = None;
                    conflict.warning.clear();
                    conflict.content_empty = true;
                    conflict.content_len = 0;
                    if let Some(session) = self.repo_sessions.get_mut(repo) {
                        session.conflict = Some(conflict);
                        session.conflict_content.clear();
                    }
                    self.conflict_info_reload_for_repo(repo, path);
                }
            }
            Err(error) => {
                conflict.warning = error.message.clone();
                if let Some(session) = self.repo_sessions.get_mut(repo) {
                    session.conflict = Some(conflict);
                }
                let zh = self.zh();
                let text = if zh { format!("AI 解决失败：{}", error.message) } else { format!("AI resolution failed: {}", error.message) };
                self.toast_for_repo(repo, "error", text, error.stderr, None);
            }
        }
    }

    fn after_continue_result_for_repo(&mut self, repo: &str, result: &Value) {
        if self.selected.as_deref() == Some(repo) {
            self.after_continue_result(repo, result);
            return;
        }
        if !self.is_tracked_repo(repo) {
            return;
        }
        let conflict = result.get("conflict").and_then(|v| v.as_bool()).unwrap_or(false);
        if conflict {
            let zh = self.zh();
            let text = if zh { "还有冲突需要解决" } else { "More conflicts need resolving" };
            self.toast_for_repo(repo, "info", text, "", None);
            return;
        }
        let flow = {
            let session = self.repo_sessions.entry(repo.to_string()).or_default();
            if let Some(hash) = result.get("stashHash").and_then(|v| v.as_str()).filter(|h| !h.is_empty()) {
                session.finish_flow.stash_hash = Some(hash.to_string());
                session.finish_flow.stash_in_pop = false;
            }
            session.finish_flow.clone()
        };
        if let Some(hash) = flow.stash_hash.clone() {
            self.set_repo_operation(repo, Some("stashPop".into()), None);
            let shared = self.shared.clone();
            shared.call(
                Action::StashPop { auto_flow: true },
                repo.to_string(),
                "stashPop",
                json!({"cwd": repo, "hash": hash}),
            );
            return;
        }
        if let Some(session) = self.repo_sessions.get_mut(repo) {
            session.finish_flow = FinishFlow::default();
        }
        if flow.push_intent {
            self.start_sync_for_repo(repo, "push", false);
        }
    }

    fn after_stash_auto_result_for_repo(&mut self, repo: &str, result: &Value, is_pop: bool) {
        if self.selected.as_deref() == Some(repo) {
            self.after_stash_auto_result(repo, result, is_pop);
            return;
        }
        if !self.is_tracked_repo(repo) {
            return;
        }
        if is_pop {
            let conflict = result.get("conflict").and_then(|v| v.as_bool()).unwrap_or(false);
            let missing = result.get("missing").and_then(|v| v.as_bool()).unwrap_or(false);
            if conflict {
                self.repo_sessions
                    .entry(repo.to_string())
                    .or_default()
                    .finish_flow
                    .stash_in_pop = true;
                let zh = self.zh();
                let text = if zh { "恢复 stash 时产生冲突，请解决" } else { "Restoring the stash produced conflicts — resolve them" };
                self.toast_for_repo(repo, "error", text, "", None);
                return;
            }
            if missing || result.get("conflict").is_none() {
                let session = self.repo_sessions.entry(repo.to_string()).or_default();
                session.finish_flow.stash_hash = None;
                session.finish_flow.stash_in_pop = false;
            }
        } else {
            let session = self.repo_sessions.entry(repo.to_string()).or_default();
            session.finish_flow.stash_hash = None;
            session.finish_flow.stash_in_pop = false;
        }
        let flow = {
            let session = self.repo_sessions.entry(repo.to_string()).or_default();
            session.finish_flow.clone()
        };
        if let Some(session) = self.repo_sessions.get_mut(repo) {
            session.finish_flow = FinishFlow::default();
        }
        if flow.push_intent {
            self.start_sync_for_repo(repo, "push", false);
        }
    }

    // ------------------------------------------------------------------
    // Event / poll application
    // ------------------------------------------------------------------

    pub fn apply_event(&mut self, event: Event, tx: &mut rune::Tx) {
        let Event { action, repo, result } = event;
        let is_current = self.selected.as_deref() == Some(repo.as_str());
        match &action {
            Action::UpdateCheck => {
                match result {
                    Ok(value) => {
                        let info = UpdateInfo::from_value(&value);
                        self.update = if update::is_newer(&info.version, update::CURRENT_VERSION) {
                            UpdateState::Available(info)
                        } else {
                            UpdateState::UpToDate
                        };
                    }
                    Err(error) => {
                        self.update = UpdateState::Failed(error.message);
                    }
                }
                return;
            }
            Action::UpdateInstall => {
                match result {
                    Ok(_) => {
                        if matches!(self.update, UpdateState::Installing(_)) {
                            self.quit_after_update = true;
                        }
                    }
                    Err(error) => {
                        self.update = UpdateState::Failed(error.message);
                    }
                }
                return;
            }
            _ => {}
        }
        match action {
            Action::Snapshot { manual, with_graph } => {
                if !is_current {
                    return;
                }
                self.snapshot_inflight = false;
                if manual {
                    self.snapshot_manual = false;
                }
                match result {
                    Ok(value) => {
                        // Polling returns the same snapshot most of the time; skip the
                        // whole state update and redraw when nothing actually changed.
                        if self.snapshot.as_ref() == Some(&value) {
                            self.event_changed = false;
                            if with_graph && self.tab == Tab::History {
                                self.event_changed = true;
                                self.request_graph(self.graph_all);
                            }
                            return;
                        }
                        let previous_bg = self.last_bg_status.clone();
                        self.snapshot = Some(value);
                        // Drop excluded/diff selections for paths that no longer exist.
                        let paths: HashSet<String> = self.all_change_paths().into_iter().collect();
                        self.excluded.retain(|p| paths.contains(p));
                        if let Some(sel) = self.diff_sel.clone() {
                            if sel.origin == Tab::Changes && !paths.contains(&sel.path) {
                                self.diff_sel = None;
                                self.diff = None;
                            }
                        }
                        let prefill_prompt = self
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.get("commitPrompt"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if !self.prompt_dirty && self.prompt_edit.text != prefill_prompt {
                            self.prompt_edit.replace_text(prefill_prompt);
                        }
                        let bg_status = self
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.get("background"))
                            .and_then(|b| b.get("status"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        let bg_id = self
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.get("background"))
                            .and_then(|b| b.get("id"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        let bg_mode = self
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.get("background"))
                            .and_then(|b| b.get("mode"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        if bg_status.as_deref() == Some("running") {
                            self.set_repo_operation(&repo, Some(bg_mode.clone().unwrap_or_else(|| "sync".into())), None);
                        } else if matches!(self.operation_busy.as_deref(), Some("sync") | Some("pull") | Some("push")) {
                            self.clear_repo_operation(&repo);
                        }
                        let became_finished = previous_bg.as_deref() == Some("running")
                            && bg_status.as_deref() != Some("running");
                        if let Some(id) = &bg_id {
                            if bg_status.as_deref() != Some("running")
                                && !self.seen_bg_done.contains(id)
                                && (became_finished || self.last_bg_status.is_none())
                            {
                                self.seen_bg_done.insert(id.clone());
                                self.handle_background_finished(id, bg_status.as_deref().unwrap_or("done"), bg_mode.as_deref().unwrap_or("sync"));
                            }
                        }
                        self.last_bg_status = bg_status;
                        self.last_bg_mode = bg_mode;
                        // Update the overview row for this repo immediately.
                        if let Some(root) = self.repo().map(|r| r.root).or_else(|| self.selected.clone()) {
                            self.update_overview_from_snapshot(&root);
                        }
                        if with_graph && self.tab == Tab::History {
                            self.request_graph(self.graph_all);
                        }
                    }
                    Err(error) => {
                        if manual {
                            self.toast_err(error);
                        }
                    }
                }
            }
            Action::Overview { manual } => {
                self.overview_inflight = false;
                self.sidebar_refreshing = false;
                match result {
                    Ok(value) => {
                        let changed = self.merge_overviews(&value);
                        self.overview_at = now_ms();
                        if manual {
                            let zh = self.zh();
                            let text = if self.overview_at > 0 {
                                if changed > 0 {
                                    if zh {
                                        format!("已刷新 · {changed} 个工作区状态有变化")
                                    } else {
                                        format!("Refreshed · {changed} workspace(s) changed")
                                    }
                                } else if zh {
                                    "已刷新 · 状态无变化".into()
                                } else {
                                    "Refreshed · no changes".into()
                                }
                            } else {
                                String::new()
                            };
                            self.sidebar_status = text;
                            self.sidebar_status_ok = true;
                        }
                    }
                    Err(error) => {
                        if manual {
                            self.sidebar_status = error.message.clone();
                            self.sidebar_status_ok = false;
                            self.toast_for_repo(&repo, "error", error.message, error.stderr, None);
                        }
                    }
                }
                if self.overview_manual_pending {
                    self.overview_manual_pending = false;
                    self.request_overview(true);
                }
            }
            Action::Graph { all } => {
                if !is_current {
                    return;
                }
                self.history_loading = false;
                let _ = all;
                match result {
                    Ok(value) => {
                        self.history_loaded = true;
                        self.history = value
                            .get("commits")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                        if self.selected_commit.is_none() {
                            let first_hash = self
                                .history
                                .first()
                                .and_then(|c| c.get("full"))
                                .and_then(|h| h.as_str())
                                .map(|h| h.to_string());
                            if let Some(hash) = first_hash {
                                self.selected_commit = Some(hash.clone());
                                self.request_commit_info(&hash);
                                self.request_commit_diff(&hash);
                            }
                        }
                    }
                    Err(error) => {
                        self.history_loaded = true;
                        self.history.clear();
                        self.toast_err(error);
                    }
                }
            }
            Action::CommitInfo { hash } => {
                if !is_current {
                    return;
                }
                if self.selected_commit.as_deref() != Some(hash.as_str()) {
                    return;
                }
                match result {
                    Ok(value) => {
                        self.commit_info = Some(value);
                    }
                    Err(error) => self.toast_err(error),
                }
            }
            Action::CommitDiff { hash } => {
                if !is_current {
                    return;
                }
                self.commit_diff_loading = false;
                if self.selected_commit.as_deref() != Some(hash.as_str()) {
                    return;
                }
                match result {
                    Ok(value) => {
                        self.commit_diff = Some(value);
                        self.selected_commit_file = None;
                    }
                    Err(error) => {
                        self.commit_diff = None;
                        self.toast_err(error);
                    }
                }
            }
            Action::Diff { selection } => {
                if !is_current {
                    return;
                }
                self.diff_loading = false;
                if self.diff_sel.as_ref() != Some(&selection) {
                    return;
                }
                match result {
                    Ok(value) => {
                        self.diff = Some(value);
                    }
                    Err(error) => {
                        self.diff = None;
                        self.toast_err(error);
                    }
                }
            }
            Action::Commit { paths, exclude, push_after, .. } => {
                self.clear_repo_operation(&repo);
                let _ = (paths, exclude);
                if !is_current {
                    match result {
                        Ok(value) => {
                            self.repo_ai_states.remove(&repo);
                            let branch = value.get("branch").and_then(|v| v.as_str()).unwrap_or("");
                            let hash = value.get("hash").and_then(|v| v.as_str()).unwrap_or("");
                            let zh = self.zh();
                            let text = if zh {
                                format!("已提交 {hash} 到 {branch}")
                            } else {
                                format!("Committed {hash} to {branch}")
                            };
                            self.toast_for_repo(&repo, "success", text, "", None);
                            if push_after && self.is_tracked_repo(&repo) {
                                self.start_sync_for_repo(&repo, "sync", true);
                            }
                        }
                        Err(error) => self.toast_for_repo(&repo, "error", error.message, error.stderr, None),
                    }
                    return;
                }
                match result {
                    Ok(value) => {
                        let branch = value.get("branch").and_then(|v| v.as_str()).unwrap_or("");
                        let hash = value.get("hash").and_then(|v| v.as_str()).unwrap_or("");
                        let zh = self.zh();
                        let text = if zh {
                            format!("已提交 {hash} 到 {branch}")
                        } else {
                            format!("Committed {hash} to {branch}")
                        };
                        self.toast("success", text, "", None);
                        self.last_commit_toast = now_ms();
                        self.commit_summary.replace_text("");
                        self.commit_body.replace_text("");
                        self.commit_hint.replace_text("");
                        self.preview = None;
                        self.ai_editing = false;
                        self.message_edited = false;
                        self.ai_error.clear();
                        self.ai_replace_undo = None;
                        self.excluded.clear();
                        self.request_snapshot(false, self.tab == Tab::History);
                        self.request_overview(false);
                        if self.tab == Tab::History {
                            self.history_loaded = false;
                            self.request_graph(self.graph_all);
                        }
                        if push_after {
                            self.start_sync("sync", true);
                        }
                    }
                    Err(error) => self.toast_err(error),
                }
            }
            Action::Sync { mode, push_intent } => {
                match result {
                    Ok(value) => {
                        let task = value.get("task");
                        let running = task
                            .and_then(|t| t.get("status"))
                            .and_then(|v| v.as_str())
                            .map(|s| s == "running")
                            .unwrap_or(true);
                        if running {
                            if is_current {
                                self.last_bg_status = Some("running".into());
                                self.last_bg_mode = Some(
                                    task.and_then(|t| t.get("mode")).and_then(|m| m.as_str()).unwrap_or(&mode).to_string(),
                                );
                                if let Some(id) = task.and_then(|t| t.get("id")).and_then(|v| v.as_str()) {
                                    if !self.auto_resolved_bg.contains(id) && self.cfg.auto_resolve_conflicts {
                                        // handled when the task settles
                                    }
                                }
                                self.set_repo_operation(&repo, Some(mode.clone()), None);
                                self.next_poll_at = 0.0;
                            } else if self.is_tracked_repo(&repo) {
                                self.set_repo_operation(&repo, Some(mode.clone()), None);
                            } else {
                                self.clear_repo_operation(&repo);
                            }
                        } else {
                            self.clear_repo_operation(&repo);
                        }
                        if is_current {
                            self.next_poll_at = 0.0;
                            self.request_snapshot(false, false);
                        }
                    }
                    Err(error) => {
                        self.clear_repo_operation(&repo);
                        let zh = self.zh();
                        let retry = Retry::Sync { mode: mode.clone(), repo: repo.clone() };
                        let text = if zh {
                            format!("同步失败：{}", error.message)
                        } else {
                            format!("Sync failed: {}", error.message)
                        };
                        self.toast_for_repo(&repo, "error", text, error.stderr, Some(retry));
                    }
                }
                let _ = push_intent;
            }
            Action::Fetch => {
                self.clear_repo_operation(&repo);
                let zh = self.zh();
                match result {
                    Ok(value) => {
                        let now = now_ms();
                        if is_current {
                            self.last_fetch_at = Some(now);
                        } else if self.is_tracked_repo(&repo) {
                            self.repo_sessions.entry(repo.clone()).or_default().last_fetch_at = Some(now);
                        }
                        let out = value.get("output").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let text = if zh { "已获取远端更新" } else { "Fetched from remote" };
                        self.toast_for_repo(&repo, "success", text, out, None);
                        if is_current {
                            self.request_snapshot(false, false);
                            self.request_overview(false);
                        }
                    }
                    Err(error) => {
                        let retry = Retry::Fetch { repo: repo.clone() };
                        let text = format!(
                            "{}: {}",
                            if zh { "获取失败" } else { "Fetch failed" },
                            error.message
                        );
                        self.toast_for_repo(&repo, "error", text, error.stderr, Some(retry));
                    }
                }
            }
            Action::AbortOp => {
                self.clear_repo_operation(&repo);
                let zh = self.zh();
                match result {
                    Ok(value) => {
                        let stale = value.get("stale").and_then(|v| v.as_bool()).unwrap_or(false);
                        let text = if stale {
                            if zh { "操作已在别处结束" } else { "The operation already ended elsewhere" }
                        } else if zh { "已中止当前操作" } else { "Aborted the operation" };
                        self.toast_for_repo(
                            &repo,
                            "success",
                            text,
                            value.get("output").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            None,
                        );
                        if is_current {
                            self.finish_flow = FinishFlow::default();
                            self.request_snapshot(false, false);
                        } else if let Some(session) = self.repo_sessions.get_mut(&repo) {
                            session.finish_flow = FinishFlow::default();
                        }
                    }
                    Err(error) => {
                        let text = if zh { format!("中止失败：{}", error.message) } else { format!("Abort failed: {}", error.message) };
                        self.toast_for_repo(&repo, "error", text, error.stderr, None);
                    }
                }
            }
            Action::ContinueOp { push_intent } => {
                self.clear_repo_operation(&repo);
                match result {
                    Ok(value) => {
                        if push_intent {
                            if is_current {
                                self.finish_flow.push_intent = true;
                            } else if let Some(session) = self.repo_sessions.get_mut(&repo) {
                                session.finish_flow.push_intent = true;
                            }
                        }
                        self.after_continue_result_for_repo(&repo, &value);
                    }
                    Err(error) => {
                        let zh = self.zh();
                        let text = if zh { format!("继续操作失败：{}", error.message) } else { format!("Continue failed: {}", error.message) };
                        self.toast_for_repo(&repo, "error", text, error.stderr, None);
                        if is_current {
                            self.request_snapshot(false, false);
                        }
                    }
                }
            }
            Action::StashPop { auto_flow } => {
                self.clear_repo_operation(&repo);
                if auto_flow {
                    match result {
                        Ok(value) => self.after_stash_auto_result_for_repo(&repo, &value, true),
                        Err(error) => {
                            if is_current {
                                self.finish_flow.stash_hash = None;
                                self.finish_flow.stash_in_pop = false;
                            } else if let Some(session) = self.repo_sessions.get_mut(&repo) {
                                session.finish_flow.stash_hash = None;
                                session.finish_flow.stash_in_pop = false;
                            }
                            self.toast_for_repo(&repo, "error", error.message, error.stderr, None);
                            if is_current {
                                self.request_snapshot(false, false);
                            }
                        }
                    }
                } else {
                    match result {
                        Ok(value) => {
                            let conflict = value.get("conflict").and_then(|v| v.as_bool()).unwrap_or(false);
                            let zh = self.zh();
                            let (kind, text) = if conflict {
                                (
                                    "error",
                                    if zh { "恢复 stash 产生冲突，请在冲突中心解决" } else { "Stash pop conflicts — resolve in the conflict centre" },
                                )
                            } else {
                                ("success", if zh { "已恢复 stash" } else { "Stash popped" })
                            };
                            self.toast_for_repo(
                                &repo,
                                kind,
                                text,
                                value.get("output").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                                None,
                            );
                            if is_current {
                                self.request_snapshot(false, false);
                            }
                        }
                        Err(error) => self.toast_for_repo(&repo, "error", error.message, error.stderr, None),
                    }
                }
            }
            Action::StashDrop { auto_flow } => {
                self.clear_repo_operation(&repo);
                if auto_flow {
                    match result {
                        Ok(value) => self.after_stash_auto_result_for_repo(&repo, &value, false),
                        Err(error) => {
                            if is_current {
                                self.finish_flow.stash_hash = None;
                                self.finish_flow.stash_in_pop = false;
                            } else if let Some(session) = self.repo_sessions.get_mut(&repo) {
                                session.finish_flow.stash_hash = None;
                                session.finish_flow.stash_in_pop = false;
                            }
                            self.toast_for_repo(&repo, "error", error.message, error.stderr, None);
                            if is_current {
                                self.request_snapshot(false, false);
                            }
                        }
                    }
                } else {
                    match result {
                        Ok(value) => {
                            let zh = self.zh();
                            let dropped = value.get("dropped").and_then(|v| v.as_bool()).unwrap_or(false);
                            let text = if dropped {
                                if zh { "已删除 stash" } else { "Stash dropped" }
                            } else if zh { "stash 已不存在" } else { "Stash already gone" };
                            self.toast_for_repo(&repo, "success", text, "", None);
                            if is_current {
                                self.request_snapshot(false, false);
                            }
                        }
                        Err(error) => self.toast_for_repo(&repo, "error", error.message, error.stderr, None),
                    }
                }
            }
            Action::StashPush => {
                self.clear_repo_operation(&repo);
                match result {
                    Ok(value) => {
                        let zh = self.zh();
                        let text = if zh { "已保存到 stash" } else { "Saved to stash" };
                        self.toast_for_repo(
                            &repo,
                            "success",
                            text,
                            value.get("output").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            None,
                        );
                        if is_current {
                            self.stash_message.replace_text("");
                            self.request_snapshot(false, false);
                        }
                    }
                    Err(error) => self.toast_for_repo(&repo, "error", error.message, error.stderr, None),
                }
            }
            Action::Discard => {
                self.clear_repo_operation(&repo);
                match result {
                    Ok(_) => {
                        let zh = self.zh();
                        let text = if zh { "已丢弃改动" } else { "Changes discarded" };
                        self.toast_for_repo(&repo, "success", text, "", None);
                        if is_current {
                            self.request_snapshot(false, false);
                        }
                    }
                    Err(error) => self.toast_for_repo(&repo, "error", error.message, error.stderr, None),
                }
            }
            Action::SwitchBranch => {
                self.clear_repo_operation(&repo);
                match result {
                    Ok(value) => {
                        let branch = value.get("branch").and_then(|v| v.as_str()).unwrap_or("");
                        let zh = self.zh();
                        let text = if zh { format!("已切换到 {branch}") } else { format!("Switched to {branch}") };
                        self.toast_for_repo(&repo, "success", text, "", None);
                        if is_current {
                            self.branch_menu_open = false;
                            self.history_loaded = false;
                            self.request_snapshot(false, self.tab == Tab::History);
                            self.request_overview(false);
                        }
                    }
                    Err(error) => self.toast_for_repo(&repo, "error", error.message, error.stderr, None),
                }
            }
            Action::CreateBranch => {
                self.clear_repo_operation(&repo);
                match result {
                    Ok(value) => {
                        let branch = value.get("branch").and_then(|v| v.as_str()).unwrap_or("");
                        let zh = self.zh();
                        let text = if zh { format!("已创建并切换到 {branch}") } else { format!("Created and switched to {branch}") };
                        self.toast_for_repo(&repo, "success", text, "", None);
                        if is_current {
                            self.new_branch_open = false;
                            self.new_branch_name.replace_text("");
                            self.new_branch_from.replace_text("");
                            self.branch_menu_open = false;
                            self.history_loaded = false;
                            self.request_snapshot(false, false);
                            self.request_overview(false);
                        }
                    }
                    Err(error) => self.toast_for_repo(&repo, "error", error.message, error.stderr, None),
                }
            }
            Action::DeleteBranch => {
                self.clear_repo_operation(&repo);
                if is_current {
                    self.delete_branch_confirm = None;
                }
                match result {
                    Ok(_) => {
                        let zh = self.zh();
                        let text = if zh { "已删除分支" } else { "Branch deleted" };
                        self.toast_for_repo(&repo, "success", text, "", None);
                        if is_current {
                            self.request_snapshot(false, false);
                        }
                    }
                    Err(error) => self.toast_for_repo(&repo, "error", error.message, error.stderr, None),
                }
            }
            Action::SetCommitPrompt => {
                if is_current {
                    self.prompt_saving = false;
                } else if self.is_tracked_repo(&repo) {
                    self.repo_sessions.entry(repo.clone()).or_default().prompt_saving = false;
                }
                match result {
                    Ok(value) => {
                        let prompt = value.get("prompt").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        if is_current {
                            if let Some(snapshot) = self.snapshot.as_mut() {
                                snapshot["commitPrompt"] = json!(prompt);
                            }
                            if !self.prompt_dirty && self.prompt_edit.text != prompt {
                                self.prompt_edit.replace_text(prompt);
                            }
                        } else if let Some(session) = self.repo_sessions.get_mut(&repo) {
                            session.prompt_text = prompt;
                        }
                        let zh = self.zh();
                        let text = if zh { "已保存仓库提交提示词" } else { "Repository commit prompt saved" };
                        self.toast_for_repo(&repo, "success", text, "", None);
                    }
                    Err(error) => self.toast_for_repo(&repo, "error", error.message, error.stderr, None),
                }
            }
            Action::AiCommit { paths, hint, replaced } => {
                let _ = (paths, hint);
                if is_current {
                    self.ai_busy = false;
                    match result {
                        Ok(value) => self.apply_ai_success_current(&value, replaced),
                        Err(error) => {
                            self.ai_error = error.message.clone();
                            let zh = self.zh();
                            let text = if zh { format!("AI 生成失败：{}", error.message) } else { format!("AI generation failed: {}", error.message) };
                            let retry = Retry::AiCommit { repo: repo.clone() };
                            self.toast("error", text, error.stderr, Some(retry));
                        }
                    }
                } else if self.is_tracked_repo(&repo) {
                    match result {
                        Ok(value) => {
                            let warning = self.apply_ai_success_stored(&repo, &value, replaced);
                            if !warning.is_empty() {
                                self.toast_for_repo(&repo, "info", warning, "", None);
                            }
                        }
                        Err(error) => {
                            let state = self.repo_ai_states.entry(repo.clone()).or_default();
                            state.ai_busy = false;
                            state.ai_error = error.message.clone();
                            let zh = self.zh();
                            let text = if zh { format!("AI 生成失败：{}", error.message) } else { format!("AI generation failed: {}", error.message) };
                            let retry = Retry::AiCommit { repo: repo.clone() };
                            self.toast_for_repo(&repo, "error", text, error.stderr, Some(retry));
                        }
                    }
                } else {
                    self.repo_ai_states.remove(&repo);
                }
            }
            Action::Models => {
                self.models_loading = false;
                match result {
                    Ok(value) => {
                        self.models = Some(value);
                        self.models_at = now_ms();
                    }
                    Err(error) => {
                        self.toast_for_repo(&repo, "error", error.message, error.stderr, None);
                    }
                }
            }
            Action::ConflictInfo { path, then_push } => {
                if !is_current {
                    if self.is_tracked_repo(&repo) {
                        match result {
                            Ok(value) => {
                                if let Some(session) = self.repo_sessions.get_mut(&repo) {
                                    if let Some(conflict) = session.conflict.as_mut() {
                                        if conflict.path == path {
                                            conflict.info = Some(value);
                                            conflict.loading = false;
                                        }
                                    }
                                }
                            }
                            Err(error) => {
                                if let Some(session) = self.repo_sessions.get_mut(&repo) {
                                    if let Some(conflict) = session.conflict.as_mut() {
                                        if conflict.path == path {
                                            conflict.loading = false;
                                            conflict.warning = error.message.clone();
                                        }
                                    }
                                }
                                let zh = self.zh();
                                let text = if zh { format!("无法读取冲突：{}", error.message) } else { format!("Cannot read conflict: {}", error.message) };
                                self.toast_for_repo(&repo, "error", text, error.stderr, None);
                            }
                        }
                    }
                    return;
                }
                match result {
                    Ok(value) => {
                        if let Some(conflict) = self.conflict.as_mut() {
                            if conflict.path == path {
                                conflict.info = Some(value);
                                conflict.loading = false;
                            }
                        }
                    }
                    Err(error) => {
                        let zh = self.zh();
                        let text = if zh { format!("无法读取冲突：{}", error.message) } else { format!("Cannot read conflict: {}", error.message) };
                        self.toast("error", text, error.stderr, None);
                        if let Some(conflict) = self.conflict.as_mut() {
                            if conflict.path == path {
                                conflict.loading = false;
                                conflict.warning = error.message;
                            }
                        }
                        if self.operation_in_progress() {
                            self.maybe_finish_after_conflicts(then_push);
                        }
                    }
                }
            }
            Action::ConflictInfoReload => {
                if !is_current {
                    if self.is_tracked_repo(&repo) {
                        match result {
                            Ok(value) => {
                                if let Some(session) = self.repo_sessions.get_mut(&repo) {
                                    if let Some(conflict) = session.conflict.as_mut() {
                                        conflict.info = Some(value);
                                        conflict.loading = false;
                                    }
                                }
                            }
                            Err(error) => {
                                if let Some(session) = self.repo_sessions.get_mut(&repo) {
                                    if let Some(conflict) = session.conflict.as_mut() {
                                        conflict.loading = false;
                                        conflict.warning = error.message.clone();
                                    }
                                }
                                self.toast_for_repo(&repo, "error", error.message, error.stderr, None);
                            }
                        }
                    }
                    return;
                }
                match result {
                    Ok(value) => {
                        if let Some(conflict) = self.conflict.as_mut() {
                            conflict.info = Some(value);
                            conflict.loading = false;
                        }
                    }
                    Err(error) => {
                        if let Some(conflict) = self.conflict.as_mut() {
                            conflict.loading = false;
                            conflict.warning = error.message.clone();
                        }
                        self.toast_err(error);
                    }
                }
            }
            Action::AiResolve { path, apply, from_all, then_push } => {
                if !is_current {
                    self.handle_ai_resolve_stored(&repo, &path, apply, from_all, then_push, result);
                    return;
                }
                if !apply {
                    if let Some(conflict) = self.conflict.as_mut() {
                        if conflict.path == path {
                            conflict.loading = false;
                            conflict.busy = None;
                            match result {
                                Ok(value) => {
                                    let suggested = value.get("suggested").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    let delete = value.get("delete").and_then(|v| v.as_bool()).unwrap_or(false);
                                    conflict.preview_model = value.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    conflict.warning = value.get("warning").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    conflict.preview = Some(value);
                                    if !suggested.is_empty() {
                                        conflict.content_empty = false;
                                        conflict.content_len = suggested.chars().count();
                                        self.conflict_content.replace_text(suggested);
                                    } else if delete {
                                        conflict.content_empty = false;
                                        conflict.content_len = 0;
                                    }
                                }
                                Err(error) => {
                                    conflict.warning = error.message.clone();
                                    let zh = self.zh();
                                    let text = if zh { format!("AI 建议失败：{}", error.message) } else { format!("AI suggestion failed: {}", error.message) };
                                    self.toast("error", text, error.stderr, None);
                                }
                            }
                        }
                    }
                    return;
                }
                self.clear_repo_operation(&repo);
                if from_all {
                    match result {
                        Ok(value) => {
                            let zh = self.zh();
                            let name = path.clone();
                            let text = if zh { format!("已用 AI 解决 {name}") } else { format!("Resolved {name} with AI") };
                            let _ = text;
                            let unmerged = value.get("unmerged").and_then(|v| v.as_u64()).unwrap_or(1);
                            if unmerged == 0 {
                                // Drain remaining queue entries for already-resolved paths.
                                self.resolve_queue.clear();
                                self.resolve_all_active = false;
                                self.finish_flow.push_intent = self.finish_flow.push_intent || then_push;
                                if let Some(conflict) = self.conflict.as_mut() {
                                    if conflict.path == name {
                                        self.conflict = None;
                                    }
                                }
                                let zh = self.zh();
                                let text = if zh { "AI 已解决全部冲突" } else { "AI resolved all conflicts" };
                                self.toast("success", text, "", None);
                                self.request_snapshot(false, false);
                                self.maybe_finish_after_conflicts(then_push);
                            } else {
                                self.resolve_modal_next(None);
                            }
                        }
                        Err(error) => {
                            let zh = self.zh();
                            let failure = if zh {
                                format!("{}：{}", path, error.message)
                            } else {
                                format!("{}: {}", path, error.message)
                            };
                            self.resolve_failures.push(failure);
                            self.resolve_modal_next(None);
                        }
                    }
                    return;
                }
                let matches = self.conflict.as_ref().map(|c| c.path == path).unwrap_or(false);
                if matches {
                    let mut conflict = self.conflict.take().unwrap();
                    conflict.loading = false;
                    conflict.busy = None;
                    match result {
                        Ok(value) => {
                            let unmerged = value.get("unmerged").and_then(|v| v.as_u64()).unwrap_or(1);
                            let zh = self.zh();
                            let text = if zh { format!("已解决 {path}") } else { format!("Resolved {path}") };
                            self.toast("success", text, value.get("warning").and_then(|v| v.as_str()).unwrap_or("").to_string(), None);
                            if unmerged == 0 {
                                self.conflict = None;
                                self.request_snapshot(false, false);
                                self.maybe_finish_after_conflicts(then_push);
                            } else {
                                conflict.info = None;
                                conflict.loading = true;
                                conflict.preview = None;
                                conflict.warning.clear();
                                self.conflict_content.replace_text("");
                                conflict.content_empty = true;
                                conflict.content_len = 0;
                                self.conflict = Some(conflict);
                                if let Some(repo) = self.selected.clone() {
                                    let shared = self.shared.clone();
                                    shared.call(
                                        Action::ConflictInfoReload,
                                        repo.clone(),
                                        "conflictInfo",
                                        json!({"cwd": repo, "path": path}),
                                    );
                                }
                            }
                        }
                        Err(error) => {
                            conflict.warning = error.message.clone();
                            self.conflict = Some(conflict);
                            let zh = self.zh();
                            let text = if zh { format!("AI 解决失败：{}", error.message) } else { format!("AI resolution failed: {}", error.message) };
                            self.toast("error", text, error.stderr, None);
                        }
                    }
                }
            }
            Action::ApplyResolution { path } => {
                self.clear_repo_operation(&repo);
                if !is_current {
                    let zh = self.zh();
                    let text = if zh { format!("已解决 {path}") } else { format!("Resolved {path}") };
                    self.apply_resolution_stored(&repo, &path, result, text);
                    return;
                }
                match result {
                    Ok(value) => {
                        let unmerged = value.get("unmerged").and_then(|v| v.as_u64()).unwrap_or(1);
                        let zh = self.zh();
                        let text = if zh { format!("已解决 {path}") } else { format!("Resolved {path}") };
                        self.toast("success", text, "", None);
                        let then_push = self.conflict.as_ref().map(|c| c.then_push).unwrap_or(false);
                        if unmerged == 0 {
                            self.conflict = None;
                            self.request_snapshot(false, false);
                            self.maybe_finish_after_conflicts(then_push);
                        } else if let Some(conflict) = self.conflict.as_mut() {
                            conflict.info = None;
                            conflict.loading = true;
                            conflict.busy = None;
                            conflict.preview = None;
                            conflict.warning.clear();
                            self.conflict_content.replace_text("");
                            conflict.content_empty = true;
                            conflict.content_len = 0;
                            if let Some(repo) = self.selected.clone() {
                                let shared = self.shared.clone();
                                shared.call(
                                    Action::ConflictInfoReload,
                                    repo.clone(),
                                    "conflictInfo",
                                    json!({"cwd": repo, "path": path}),
                                );
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(conflict) = self.conflict.as_mut() {
                            conflict.busy = None;
                            conflict.warning = error.message.clone();
                        }
                        self.toast_err(error);
                    }
                }
            }
            Action::TakeSide { path } => {
                self.clear_repo_operation(&repo);
                if !is_current {
                    let zh = self.zh();
                    let text = if zh { format!("已采用一侧解决 {path}") } else { format!("Resolved {path} by taking a side") };
                    self.apply_resolution_stored(&repo, &path, result, text);
                    return;
                }
                match result {
                    Ok(value) => {
                        let unmerged = value.get("unmerged").and_then(|v| v.as_u64()).unwrap_or(1);
                        let zh = self.zh();
                        let text = if zh { format!("已采用一侧解决 {path}") } else { format!("Resolved {path} by taking a side") };
                        self.toast("success", text, "", None);
                        let then_push = self.conflict.as_ref().map(|c| c.then_push).unwrap_or(false);
                        if unmerged == 0 {
                            self.conflict = None;
                            self.request_snapshot(false, false);
                            self.maybe_finish_after_conflicts(then_push);
                        } else if let Some(conflict) = self.conflict.as_mut() {
                            conflict.info = None;
                            conflict.loading = true;
                            conflict.busy = None;
                            conflict.preview = None;
                            conflict.warning.clear();
                            self.conflict_content.replace_text("");
                            conflict.content_empty = true;
                            conflict.content_len = 0;
                            if let Some(repo) = self.selected.clone() {
                                let shared = self.shared.clone();
                                shared.call(
                                    Action::ConflictInfoReload,
                                    repo.clone(),
                                    "conflictInfo",
                                    json!({"cwd": repo, "path": path}),
                                );
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(conflict) = self.conflict.as_mut() {
                            conflict.busy = None;
                            conflict.warning = error.message.clone();
                        }
                        self.toast_err(error);
                    }
                }
            }
            Action::MarkResolved { path } => {
                self.clear_repo_operation(&repo);
                if !is_current {
                    let zh = self.zh();
                    let text = if zh { format!("已标记 {path} 为已解决") } else { format!("Marked {path} resolved") };
                    self.apply_resolution_stored(&repo, &path, result, text);
                    return;
                }
                match result {
                    Ok(value) => {
                        let unmerged = value.get("unmerged").and_then(|v| v.as_u64()).unwrap_or(1);
                        let zh = self.zh();
                        let text = if zh { format!("已标记 {path} 为已解决") } else { format!("Marked {path} resolved") };
                        self.toast("success", text, "", None);
                        let then_push = self.conflict.as_ref().map(|c| c.then_push).unwrap_or(false);
                        if unmerged == 0 {
                            self.conflict = None;
                            self.request_snapshot(false, false);
                            self.maybe_finish_after_conflicts(then_push);
                        } else if let Some(conflict) = self.conflict.as_mut() {
                            conflict.info = None;
                            conflict.loading = true;
                            conflict.busy = None;
                            conflict.preview = None;
                            conflict.warning.clear();
                            self.conflict_content.replace_text("");
                            conflict.content_empty = true;
                            conflict.content_len = 0;
                            if let Some(repo) = self.selected.clone() {
                                let shared = self.shared.clone();
                                shared.call(
                                    Action::ConflictInfoReload,
                                    repo.clone(),
                                    "conflictInfo",
                                    json!({"cwd": repo, "path": path}),
                                );
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(conflict) = self.conflict.as_mut() {
                            conflict.busy = None;
                            conflict.warning = error.message.clone();
                        }
                        self.toast_err(error);
                    }
                }
            }
            Action::GithubRepos => {
                self.github_loading = false;
                match result {
                    Ok(value) => {
                        self.github_repos = parse_github_repos(&value);
                        self.github_loaded = true;
                        self.github_error = None;
                        self.github_auth_required = false;
                    }
                    Err(error) => {
                        self.github_error = Some(error.message.clone());
                        self.github_auth_required = error.code == "github-auth";
                        self.github_loaded = false;
                    }
                }
            }
            Action::CloneRepo { parent } => {
                if let Some(AddDialog::Clone(dialog)) = self.add_dialog.as_mut() {
                    dialog.busy = false;
                }
                match result {
                    Ok(value) => {
                        let path = value.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let zh = self.zh();
                        self.add_dialog = None;
                        if !path.is_empty() {
                            self.cfg.last_clone_path = Some(parent.clone());
                            self.save_config();
                            self.add_repo(path);
                            tx.focus("tab-commit", true);
                            self.toast("success", if zh { "仓库已克隆" } else { "Repository cloned" }, "", None);
                        }
                    }
                    Err(error) => {
                        if let Some(AddDialog::Clone(dialog)) = self.add_dialog.as_mut() {
                            dialog.error = Some(error.message);
                        } else {
                            self.toast_err(error);
                        }
                    }
                }
            }
            Action::CreateRepo { parent, name } => {
                if let Some(AddDialog::Create(dialog)) = self.add_dialog.as_mut() {
                    dialog.busy = false;
                }
                match result {
                    Ok(value) => {
                        let path = value.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let committed = value.get("committed").and_then(|v| v.as_bool()).unwrap_or(false);
                        let skipped = value.get("commitSkipped").and_then(|v| v.as_str()).unwrap_or("");
                        let zh = self.zh();
                        self.add_dialog = None;
                        if !path.is_empty() {
                            self.cfg.last_create_path = Some(parent.clone());
                            self.save_config();
                            self.add_repo(path);
                            tx.focus("tab-commit", true);
                            let mut text = if zh {
                                format!("已创建仓库 {name}")
                            } else {
                                format!("Created repository {name}")
                            };
                            let mut kind = "success";
                            if !committed && skipped == "identity" {
                                kind = "info";
                                text.push_str(if zh {
                                    "（未配置 git 用户名/邮箱，已跳过初始提交）"
                                } else {
                                    " (skipped initial commit: git user.name/user.email not set)"
                                });
                            } else if !committed && skipped == "failed" {
                                kind = "info";
                                text.push_str(if zh {
                                    "（初始提交失败，请检查 git 配置）"
                                } else {
                                    " (initial commit failed; check git config)"
                                });
                            }
                            self.toast(kind, text, "", None);
                        }
                    }
                    Err(error) => {
                        if let Some(AddDialog::Create(dialog)) = self.add_dialog.as_mut() {
                            dialog.error = Some(error.message);
                        } else {
                            self.toast_err(error);
                        }
                    }
                }
            }
            Action::UpdateCheck | Action::UpdateInstall => {}
        }
        let _ = tx;
    }

    fn handle_background_finished(&mut self, id: &str, status: &str, mode: &str) {
        let Some(bg) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.get("background"))
            .cloned()
        else {
            return;
        };
        let zh = self.zh();
        match status {
            "done" => {
                let pushed = bg.get("pushed").and_then(|v| v.as_bool()).unwrap_or(false);
                let merged = bg.get("merged").and_then(|v| v.as_str());
                let stashed = bg.get("stashed").and_then(|v| v.as_bool()).unwrap_or(false);
                let mut parts: Vec<String> = Vec::new();
                if let Some(kind) = merged {
                    parts.push(if zh { format!("已{}", if kind == "fast-forward" { "快进合并" } else { "创建合并提交" }) } else { kind.to_string() });
                }
                if pushed {
                    parts.push(if zh { "已推送".into() } else { "pushed".into() });
                }
                if stashed {
                    parts.push(if zh { "已恢复自动 stash".into() } else { "auto-stash restored".into() });
                }
                let text = if parts.is_empty() {
                    if zh { "同步完成".into() } else { "Sync complete".into() }
                } else {
                    parts.join(if zh { "，" } else { ", " })
                };
                self.toast("success", text, bg.get("output").and_then(|v| v.as_str()).unwrap_or("").to_string(), None);
                self.request_snapshot(false, self.tab == Tab::History);
                self.request_overview(false);
                if self.tab == Tab::History {
                    self.history_loaded = false;
                    self.request_graph(self.graph_all);
                }
            }
            "conflict" => {
                let mode = bg.get("mode").and_then(|v| v.as_str()).unwrap_or(mode);
                let push_intent = mode != "pull";
                self.finish_flow.push_intent = push_intent;
                if let Some(hash) = bg.get("stashHash").and_then(|v| v.as_str()).filter(|h| !h.is_empty()) {
                    self.finish_flow.stash_hash = Some(hash.to_string());
                    self.finish_flow.stash_in_pop = bg.get("stashRestoreConflict").and_then(|v| v.as_bool()).unwrap_or(false);
                }
                let files: Vec<String> = bg
                    .get("conflictFiles")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
                    .unwrap_or_default();
                let file_count = files.len();
                if self.cfg.auto_resolve_conflicts && !self.auto_resolved_bg.contains(id) {
                    self.auto_resolved_bg.insert(id.to_string());
                    let paths = if files.is_empty() { self.conflicts() } else { files.clone() };
                    if !paths.is_empty() {
                        self.start_resolve_all(paths, push_intent);
                        return;
                    }
                }
                let text = if zh {
                    format!("同步遇到冲突，请解决 {file_count} 个文件")
                } else {
                    format!("Sync stopped on conflicts — resolve {file_count} file(s)")
                };
                let retry = Retry::Sync { mode: mode.to_string(), repo: self.selected.clone().unwrap_or_default() };
                self.toast("error", text, bg.get("output").and_then(|v| v.as_str()).unwrap_or("").to_string(), Some(retry));
                self.tab = Tab::Changes;
                self.request_snapshot(false, false);
            }
            "failed" => {
                let message = bg.get("error").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let text = if zh { format!("后台任务失败：{message}") } else { format!("Background task failed: {message}") };
                let retry = Retry::Sync { mode: mode.to_string(), repo: self.selected.clone().unwrap_or_default() };
                self.toast("error", text, bg.get("output").and_then(|v| v.as_str()).unwrap_or("").to_string(), Some(retry));
                self.request_snapshot(false, false);
            }
            _ => {}
        }
    }

    fn merge_overviews(&mut self, value: &Value) -> usize {
        let mut changed = 0usize;
        let now = now_ms();
        if let Some(repos) = value.get("repos").and_then(|v| v.as_array()) {
            for row in repos {
                let Some(path) = row.get("path").and_then(|v| v.as_str()) else { continue };
                let fingerprint = |v: &Value| {
                    format!(
                        "{}|{}|{}|{}|{}|{}",
                        v.get("branch").and_then(|x| x.as_str()).unwrap_or(""),
                        v.get("ahead").and_then(|x| x.as_i64()).unwrap_or(0),
                        v.get("behind").and_then(|x| x.as_i64()).unwrap_or(0),
                        v.get("changed").and_then(|x| x.as_i64()).unwrap_or(0),
                        v.get("isRepo").and_then(|x| x.as_bool()).unwrap_or(false),
                        v.get("error").and_then(|x| x.as_str()).unwrap_or(""),
                    )
                };
                if let Some(previous) = self.repo_overviews.get(path) {
                    if fingerprint(previous) != fingerprint(row) {
                        changed += 1;
                        self.highlight_until.insert(path.to_string(), now + 1500);
                    }
                }
                self.repo_overviews.insert(path.to_string(), row.clone());
            }
        }
        changed
    }

    fn update_overview_from_snapshot(&mut self, path: &str) {
        let Some(repo) = self.repo() else { return };
        if !repo.is_repo {
            return;
        }
        let changes = self.changes();
        let unique: HashSet<String> = changes.iter().map(|c| c.path.clone()).collect();
        let row = json!({
            "path": path,
            "isRepo": true,
            "root": repo.root,
            "name": repo.name,
            "branch": repo.branch,
            "detached": repo.detached,
            "initial": repo.initial,
            "upstream": repo.upstream,
            "ahead": repo.ahead,
            "behind": repo.behind,
            "changed": unique.len(),
            "clean": unique.is_empty(),
            "error": Value::Null,
        });
        self.repo_overviews.insert(path.to_string(), row);
    }

    pub fn set_excluded(&mut self, path: &str, excluded: bool) {
        if excluded {
            self.excluded.insert(path.to_string());
        } else {
            self.excluded.remove(path);
        }
    }

    pub fn set_theme(&mut self, theme: &str, tx: &mut rune::Tx) {
        self.cfg.theme = theme.to_string();
        let scheme = match theme {
            "light" => rune::ColorScheme::Light,
            "dark" => rune::ColorScheme::Dark,
            _ => rune::ColorScheme::System,
        };
        tx.set_color_scheme(scheme);
        self.save_config();
    }

    pub fn effective_dark(&self, system_dark: bool) -> bool {
        match self.cfg.theme.as_str() {
            "light" => false,
            "dark" => true,
            _ => system_dark,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RepoInfo {
    pub is_repo: bool,
    pub root: String,
    pub name: String,
    pub branch: Option<String>,
    pub detached: bool,
    pub initial: bool,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub upstream_gone: bool,
    pub ahead: i64,
    pub behind: i64,
    pub remote_url: Option<String>,
    pub has_remote: bool,
    pub remote_name: Option<String>,
    pub error: Option<String>,
}

impl RepoInfo {
    pub fn from_value(value: &Value) -> Self {
        let s = |key: &str| value.get(key).and_then(|v| v.as_str()).map(|v| v.to_string());
        Self {
            is_repo: value.get("isRepo").and_then(|v| v.as_bool()).unwrap_or(false),
            root: s("root").unwrap_or_default(),
            name: s("name").unwrap_or_default(),
            branch: s("branch"),
            detached: value.get("detached").and_then(|v| v.as_bool()).unwrap_or(false),
            initial: value.get("initial").and_then(|v| v.as_bool()).unwrap_or(false),
            head: s("head"),
            upstream: s("upstream"),
            upstream_gone: value.get("upstreamGone").and_then(|v| v.as_bool()).unwrap_or(false),
            ahead: value.get("ahead").and_then(|v| v.as_i64()).unwrap_or(0),
            behind: value.get("behind").and_then(|v| v.as_i64()).unwrap_or(0),
            remote_url: s("remoteUrl"),
            has_remote: value.get("hasRemote").and_then(|v| v.as_bool()).unwrap_or(false),
            remote_name: s("remoteName"),
            error: s("error"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChangeEntry {
    pub path: String,
    pub old_path: Option<String>,
    pub status: String,
    pub x: String,
    pub y: String,
    pub group: String,
}

impl ChangeEntry {
    pub fn display_letter(&self) -> &str {
        if self.group == "conflict" {
            return "U";
        }
        if self.group == "untracked" {
            return "A";
        }
        let s = self.status.as_str();
        if s.is_empty() || s == "." || s == "?" {
            if self.y != "." && self.y != "?" { self.y.as_str() } else { self.x.as_str() }
        } else {
            s
        }
    }
}

fn home_dir_string() -> String {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default()
}

/// Expand a leading `~` / `~/` in a user-entered path so Local Path fields accept it.
pub fn expand_local_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home_dir_string();
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        let home = home_dir_string();
        if !home.is_empty() {
            return Path::new(&home).join(rest).to_string_lossy().to_string();
        }
    }
    trimmed.to_string()
}

/// Default parent directory for Clone / Create when nothing was used before:
/// `~/Documents/GitHub` when it exists, otherwise the home directory.
pub fn default_parent_dir() -> String {
    let home = home_dir_string();
    if home.trim().is_empty() {
        return String::new();
    }
    let github = Path::new(&home).join("Documents").join("GitHub");
    if github.is_dir() {
        github.to_string_lossy().to_string()
    } else {
        home
    }
}

/// Turn what the user typed in the URL tab into a clone URL, or `""` when it is not valid.
/// Accepts full URLs (https / ssh / git / file / `git@host:path`), absolute local paths and
/// the `owner/repo` GitHub shorthand.
pub fn normalize_clone_input(raw: &str) -> String {
    let url = raw.trim();
    if url.is_empty() || url.starts_with('-') || url.chars().any(|c| c.is_control()) {
        return String::new();
    }
    if Path::new(url).is_absolute() {
        return url.to_string();
    }
    if url.chars().any(|c| c.is_whitespace()) {
        return String::new();
    }
    let lower = url.to_lowercase();
    if lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("ssh://")
        || lower.starts_with("git://")
        || lower.starts_with("file://")
        || lower.starts_with("git@")
    {
        return url.to_string();
    }
    let parts: Vec<&str> = url.split('/').collect();
    if parts.len() == 2
        && !parts[0].is_empty()
        && !parts[1].is_empty()
        && !url.contains("..")
        && parts
            .iter()
            .all(|part| part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
    {
        return format!("https://github.com/{}.git", url.trim_end_matches(".git"));
    }
    String::new()
}

pub fn repo_name_from_url(url: &str) -> String {
    let trimmed = url.trim_end_matches(['/', '\\']);
    let tail = trimmed.rsplit(['/', '\\', ':']).next().unwrap_or("");
    let name = tail.strip_suffix(".git").unwrap_or(tail);
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.chars().any(|c| c == '/' || c == '\\' || c.is_control())
    {
        String::new()
    } else {
        name.to_string()
    }
}

pub fn valid_repo_dir_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("请输入仓库名称");
    }
    if name.len() > 128 {
        return Err("仓库名称过长");
    }
    if name == "."
        || name == ".."
        || name.ends_with('.')
        || name.chars().any(|c| c == '/' || c == '\\' || c == ':' || c.is_control())
    {
        return Err("名称不能包含 / \\ : 等字符，也不能以 . 结尾");
    }
    Ok(())
}

fn parse_github_repos(value: &Value) -> Vec<GithubRepo> {
    value
        .get("repos")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let full_name = item.get("fullName").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let clone_url = item.get("cloneUrl").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if full_name.is_empty() || clone_url.is_empty() {
                        return None;
                    }
                    Some(GithubRepo {
                        full_name,
                        clone_url,
                        private: item.get("private").and_then(|v| v.as_bool()).unwrap_or(false),
                        archived: item.get("archived").and_then(|v| v.as_bool()).unwrap_or(false),
                        description: item.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn sync_button_text(repo: &RepoInfo, zh: bool) -> (String, String, bool) {
    if !repo.is_repo {
        return (String::new(), String::new(), false);
    }
    let (label, sub, enabled): (&str, String, bool) = if !repo.has_remote {
        (if zh { "未配置远端" } else { "No remote" }, if zh { "先添加 origin 远端" } else { "Add an origin remote first" }.to_string(), false)
    } else if repo.detached {
        (if zh { "获取远端更新" } else { "Fetch origin" }, if zh { "游离 HEAD：仅获取" } else { "Detached HEAD: fetch only" }.to_string(), true)
    } else if repo.upstream_gone {
        (if zh { "重新发布分支" } else { "Republish branch" }, if zh { "上游分支已删除" } else { "Upstream branch was deleted" }.to_string(), true)
    } else if repo.upstream.is_none() {
        (if zh { "发布当前分支" } else { "Publish branch" }, if zh { "把当前分支推送到远端" } else { "Publish this branch to the remote" }.to_string(), true)
    } else if repo.behind > 0 && repo.ahead > 0 {
        (if zh { "同步远端" } else { "Sync" }, if zh { format!("将拉取 {}、推送 {}", repo.behind, repo.ahead) } else { format!("Pull {} and push {}", repo.behind, repo.ahead) }, true)
    } else if repo.behind > 0 {
        (if zh { "拉取远端更新" } else { "Pull origin" }, if zh { format!("将拉取 {} 个提交", repo.behind) } else { format!("Pull {} commit(s)", repo.behind) }, true)
    } else if repo.ahead > 0 {
        (if zh { "推送本地提交" } else { "Push origin" }, if zh { format!("将推送 {} 个提交", repo.ahead) } else { format!("Push {} commit(s)", repo.ahead) }, true)
    } else {
        (if zh { "获取远端更新" } else { "Fetch origin" }, if zh { "已与远端同步" } else { "Up to date with remote" }.to_string(), true)
    };
    (label.to_string(), sub, enabled)
}
