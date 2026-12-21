//! RPC-style operations for the WDX Git panel. Every public operation from the
//! DSH plugin is implemented with the same parameter and result shapes.

use crate::ai::{
    draft_commit_message, has_conflict_markers, read_model_catalog, resolve_selection,
    suggest_conflict_resolution, AiSelection, ConflictInput, DraftOptions,
};
use crate::config::{normalize_repo_path, AiSettings, COMMIT_PROMPT_KEY};
use crate::git::*;
use crate::repo_templates;
use crate::sync::{integrate, unmerged_files, SyncOptions, SyncResult};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const READ_TIMEOUT: u64 = 30_000;
pub const WRITE_TIMEOUT: u64 = 60_000;
pub const NETWORK_TIMEOUT: u64 = 240_000;
pub const SYNC_TIMEOUT: u64 = 420_000;
pub const AI_TIMEOUT: u64 = 420_000;
pub const RESOLVE_AI_TIMEOUT: u64 = 600_000;
pub const DIFF_MAX_CHARS: usize = 400_000;
pub const COMMIT_PROMPT_MAX: usize = 5000;
pub const BACKGROUND_RESULT_TTL: u64 = 5 * 60 * 1000;
const CONTINUE_STASH_MESSAGE: &str = "wdx-git: auto-stash before continue";

pub const OPS: &[&str] = &[
    "overview", "snapshot", "graph", "commitInfo", "diff", "stage", "unstage", "discard",
    "switchBranch", "createBranch", "deleteBranch", "commit", "fetch", "pull", "push", "sync",
    "stashPush", "stashPop", "stashDrop", "aiCommit", "models", "setCommitPrompt", "conflictInfo",
    "aiResolve", "applyResolution", "takeSide", "markResolved", "abortOperation", "continueOperation",
    "githubRepos", "cloneRepo", "createRepo",
];

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn param_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(|v| v.as_str())
}

fn param_bool(params: &Value, key: &str) -> bool {
    params.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn param_strings(params: &Value, key: &str) -> Vec<String> {
    params
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default()
}

fn param_opt_strings(params: &Value, key: &str) -> Option<Vec<String>> {
    params.get(key).and_then(|v| v.as_array()).map(|arr| {
        arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect()
    })
}

fn to_value<T: serde::Serialize>(value: &T) -> Result<Value, GitError> {
    serde_json::to_value(value).map_err(|e| GitError::new("internal", e.to_string()))
}

fn lock_error_pattern(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "index.lock",
        "another git process",
        "unable to create",
        "lock file already exists",
        "cannot lock ref",
        "ref lock",
        "is locked",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

const LOCK_RETRY_OPS: &[&str] = &[
    "stage", "unstage", "discard", "switchBranch", "createBranch", "deleteBranch", "stashPush",
    "stashPop", "stashDrop", "applyResolution", "takeSide", "markResolved", "commit", "setCommitPrompt",
];

const LOCKED_OPS: &[&str] = &[
    "stage", "unstage", "discard", "switchBranch", "createBranch", "deleteBranch", "commit", "fetch",
    "pull", "push", "sync", "stashPush", "stashPop", "stashDrop", "applyResolution", "takeSide",
    "markResolved", "abortOperation", "continueOperation", "setCommitPrompt",
];

#[derive(Debug, Clone)]
struct BackgroundTask {
    id: String,
    mode: String,
    status: String,
    started_at: u64,
    finished_at: Option<u64>,
    result: Option<SyncResult>,
    error: Option<GitError>,
}

impl BackgroundTask {
    fn summary(&self) -> Value {
        let result = self.result.as_ref();
        json!({
            "id": self.id,
            "mode": self.mode,
            "status": self.status,
            "startedAt": self.started_at,
            "finishedAt": self.finished_at,
            "pushed": result.map(|r| r.pushed).unwrap_or(false),
            "merged": result.and_then(|r| r.merged.clone()),
            "stashed": result.map(|r| r.stashed).unwrap_or(false),
            "conflict": result.map(|r| r.conflict).unwrap_or(false),
            "conflictFiles": result.map(|r| r.conflict_files.clone()).unwrap_or_default(),
            "stashHash": result.and_then(|r| r.stash_hash.clone()),
            "stashRestoreConflict": result.map(|r| r.stash_restore_conflict).unwrap_or(false),
            "stashRestoreFailed": result.map(|r| r.stash_restore_failed).unwrap_or(false),
            "output": result.map(|r| r.output.clone()).unwrap_or_else(|| {
                self.error.as_ref().map(|e| e.message.clone()).unwrap_or_default()
            }),
            "error": self.error.as_ref().map(|e| e.message.clone()),
            "errorCode": self.error.as_ref().map(|e| e.code.clone()),
        })
    }
}

pub struct Operations {
    runner: Arc<ProcessRunner>,
    settings: Arc<RwLock<AiSettings>>,
    repo_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    background: Mutex<HashMap<String, BackgroundTask>>,
    background_seq: AtomicU64,
    pub timeouts: Timeouts,
}

#[derive(Debug, Clone)]
pub struct Timeouts {
    pub read: u64,
    pub write: u64,
    pub network: u64,
    pub sync: u64,
    pub ai: u64,
    pub resolve_ai: u64,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            read: READ_TIMEOUT,
            write: WRITE_TIMEOUT,
            network: NETWORK_TIMEOUT,
            sync: SYNC_TIMEOUT,
            ai: AI_TIMEOUT,
            resolve_ai: RESOLVE_AI_TIMEOUT,
        }
    }
}

impl Operations {
    pub fn new(settings: AiSettings) -> Arc<Self> {
        Arc::new(Self {
            runner: Arc::new(ProcessRunner::new()),
            settings: Arc::new(RwLock::new(settings)),
            repo_locks: Mutex::new(HashMap::new()),
            background: Mutex::new(HashMap::new()),
            background_seq: AtomicU64::new(0),
            timeouts: Timeouts::default(),
        })
    }

    pub fn set_settings(&self, settings: AiSettings) {
        *self.settings.write().unwrap() = settings;
    }

    pub fn settings(&self) -> AiSettings {
        self.settings.read().unwrap().clone()
    }

    pub fn runner(&self) -> Arc<ProcessRunner> {
        self.runner.clone()
    }

    // ------------------------------------------------------------------
    // Git helpers
    // ------------------------------------------------------------------

    fn run_git_inner(
        &self,
        args: &[String],
        root: &str,
        allow_failure: bool,
        timeout_ms: u64,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<RunResult, GitError> {
        let options = RunOptions {
            cwd: root.to_string(),
            allow_failure,
            timeout_ms,
            cancel,
        };
        let result = self.runner.run(args, &options)?;
        if result.timed_out {
            return Err(GitError::new(
                "timeout",
                format!("git 命令超时或被取消：{}", args.join(" ")),
            ));
        }
        if !result.success() && !allow_failure {
            return Err(command_failure(args, &result.as_exec()));
        }
        Ok(result)
    }

    fn run_allow(
        &self,
        args: &[&str],
        root: &str,
        timeout_ms: u64,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<RunResult, GitError> {
        let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        self.run_git_inner(&argv, root, true, timeout_ms, cancel)
    }

    fn run_required(
        &self,
        args: &[&str],
        root: &str,
        timeout_ms: u64,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<RunResult, GitError> {
        let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        self.run_git_inner(&argv, root, false, timeout_ms, cancel)
    }

    fn repo_root(&self, cwd: &str, cancel: Option<Arc<AtomicBool>>) -> Result<(Option<String>, Option<String>), GitError> {
        let result = self.run_allow(&["rev-parse", "--show-toplevel"], cwd, READ_TIMEOUT, cancel)?;
        if result.success() {
            let root = result.stdout.trim();
            Ok((if root.is_empty() { None } else { Some(root.to_string()) }, None))
        } else {
            let detail = join_output(&[&result.stderr, &result.stdout]);
            let message = if detail.is_empty() {
                format!("git rev-parse --show-toplevel 退出码 {:?}", result.code)
            } else {
                detail
            };
            Ok((None, Some(message)))
        }
    }

    fn require_repo(&self, cwd: &str, cancel: Option<Arc<AtomicBool>>) -> Result<String, GitError> {
        let (root, error) = self.repo_root(cwd, cancel)?;
        match root {
            Some(root) => Ok(root),
            None => Err(GitError::new(
                "not-a-repo",
                format!(
                    "当前目录不是 Git 仓库：{cwd}{}",
                    error.map(|e| format!("（{}）", brief(&e, 500))).unwrap_or_default()
                ),
            )),
        }
    }

    fn current_branch(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Result<Option<String>, GitError> {
        let result = self.run_allow(&["rev-parse", "--abbrev-ref", "HEAD"], root, READ_TIMEOUT, cancel.clone())?;
        let name = if result.success() { result.stdout.trim().to_string() } else { String::new() };
        if !name.is_empty() && name != "HEAD" {
            return Ok(Some(name));
        }
        let symbolic = self.run_allow(&["symbolic-ref", "--short", "HEAD"], root, READ_TIMEOUT, cancel)?;
        if !symbolic.success() {
            return Ok(None);
        }
        let fallback = symbolic.stdout.trim().to_string();
        if fallback.is_empty() || fallback == "HEAD" {
            Ok(None)
        } else {
            Ok(Some(fallback))
        }
    }

    fn read_status(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Result<ParsedStatus, GitError> {
        let result = self.run_required(
            &["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"],
            root,
            READ_TIMEOUT,
            cancel,
        )?;
        Ok(parse_status_v2(&result.stdout))
    }

    fn rebase_in_progress(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Result<bool, GitError> {
        for directory in ["rebase-merge", "rebase-apply"] {
            let result = self.run_allow(&["rev-parse", "--git-path", directory], root, READ_TIMEOUT, cancel.clone())?;
            if !result.success() {
                continue;
            }
            let git_path = result.stdout.trim();
            if git_path.is_empty() {
                continue;
            }
            let path = if Path::new(git_path).is_absolute() {
                PathBuf::from(git_path)
            } else {
                Path::new(root).join(git_path)
            };
            if let Ok(meta) = std::fs::metadata(path) {
                if meta.is_dir() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn operation_state(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let status = self.run_allow(&["diff", "--name-only", "--diff-filter=U", "-z"], root, READ_TIMEOUT, cancel.clone())?;
        let merge = self.run_allow(&["rev-parse", "--verify", "--quiet", "MERGE_HEAD"], root, READ_TIMEOUT, cancel.clone())?;
        let rebasing = self.rebase_in_progress(root, cancel.clone())?;
        let cherry = self.run_allow(&["rev-parse", "--verify", "--quiet", "CHERRY_PICK_HEAD"], root, READ_TIMEOUT, cancel.clone())?;
        let revert = self.run_allow(&["rev-parse", "--verify", "--quiet", "REVERT_HEAD"], root, READ_TIMEOUT, cancel)?;
        let conflicted = status.stdout.split('\0').filter(|s| !s.is_empty()).count();
        Ok(json!({
            "merge": merge.success(),
            "rebase": rebasing,
            "cherryPick": cherry.success(),
            "revert": revert.success(),
            "conflicted": conflicted,
            "inProgress": merge.success() || rebasing || cherry.success() || revert.success(),
        }))
    }

    fn conflict_stage_hashes(&self, root: &str, path: &str, cancel: Option<Arc<AtomicBool>>) -> Result<HashMap<u8, String>, GitError> {
        let result = self.run_allow(&["ls-files", "-u", "-z", "--", path], root, READ_TIMEOUT, cancel)?;
        let mut stages = HashMap::new();
        for record in result.stdout.split('\0') {
            if record.is_empty() {
                continue;
            }
            let Some(tab) = record.find('\t') else { continue };
            let fields: Vec<&str> = record[..tab].split(' ').collect();
            if fields.len() < 3 {
                continue;
            }
            let hash = fields[1];
            let Ok(stage) = fields[2].parse::<u8>() else { continue };
            if (1..=3).contains(&stage) && !hash.is_empty() {
                stages.insert(stage, hash.to_string());
            }
        }
        Ok(stages)
    }

    fn read_blob(&self, root: &str, hash: &str, cancel: Option<Arc<AtomicBool>>) -> Result<Option<String>, GitError> {
        let result = self.run_allow(&["cat-file", "-p", hash], root, READ_TIMEOUT, cancel)?;
        if result.success() {
            Ok(Some(result.stdout))
        } else {
            Ok(None)
        }
    }

    fn load_conflict(&self, root: &str, path: &str, cancel: Option<Arc<AtomicBool>>) -> Result<(HashMap<u8, String>, Option<String>, String, String), GitError> {
        let stages = self.conflict_stage_hashes(root, path, cancel.clone())?;
        if stages.is_empty() {
            return Err(GitError::invalid(format!("该文件没有未解决的冲突：{path}")));
        }
        let base = match stages.get(&1) {
            Some(h) => self.read_blob(root, h, cancel.clone())?,
            None => None,
        };
        let ours = match stages.get(&2) {
            Some(h) => self.read_blob(root, h, cancel.clone())?.unwrap_or_default(),
            None => String::new(),
        };
        let theirs = match stages.get(&3) {
            Some(h) => self.read_blob(root, h, cancel)?.unwrap_or_default(),
            None => String::new(),
        };
        Ok((stages, base, ours, theirs))
    }

    fn incoming_ref(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Result<Option<String>, GitError> {
        let mut refs = vec!["MERGE_HEAD"];
        if self.rebase_in_progress(root, cancel.clone())? {
            refs.push("REBASE_HEAD");
        }
        for reference in refs {
            let exists = self.run_allow(&["rev-parse", "--verify", "--quiet", reference], root, READ_TIMEOUT, cancel.clone())?;
            if !exists.success() {
                continue;
            }
            let name = self.run_allow(&["name-rev", "--name-only", reference], root, READ_TIMEOUT, cancel.clone())?;
            if name.success() && !name.stdout.trim().is_empty() {
                return Ok(Some(name.stdout.trim().to_string()));
            }
            let subject = self.run_allow(&["log", "-1", "--pretty=%s", reference], root, READ_TIMEOUT, cancel.clone())?;
            if subject.success() && !subject.stdout.trim().is_empty() {
                return Ok(Some(subject.stdout.trim().to_string()));
            }
        }
        Ok(None)
    }

    // ------------------------------------------------------------------
    // Overview / snapshot / graph / commitInfo / diff
    // ------------------------------------------------------------------

    fn git_config_entries(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Vec<(String, String)> {
        let result = self.run_allow(&["config", "--list", "--null"], root, READ_TIMEOUT, cancel);
        match result {
            Ok(run) => run
                .stdout
                .split('\0')
                .filter_map(|record| {
                    let record = record.trim_start_matches('\n');
                    if record.is_empty() {
                        return None;
                    }
                    let (key, value) = record.split_once('\n').unwrap_or((record, ""));
                    Some((key.to_string(), value.to_string()))
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    fn git_dir_for(root: &str) -> PathBuf {
        let dot = Path::new(root).join(".git");
        if dot.is_dir() {
            return dot;
        }
        if let Ok(text) = std::fs::read_to_string(&dot) {
            if let Some(rest) = text.trim().strip_prefix("gitdir:") {
                let path = PathBuf::from(rest.trim());
                return if path.is_absolute() {
                    path
                } else {
                    Path::new(root).join(path)
                };
            }
        }
        dot
    }

    fn operation_state_from(root: &str, status: &ParsedStatus) -> Value {
        let dir = Operations::git_dir_for(root);
        let merge = dir.join("MERGE_HEAD").exists();
        let rebasing = dir.join("rebase-merge").is_dir() || dir.join("rebase-apply").is_dir();
        let cherry = dir.join("CHERRY_PICK_HEAD").exists();
        let revert = dir.join("REVERT_HEAD").exists();
        json!({
            "merge": merge,
            "rebase": rebasing,
            "cherryPick": cherry,
            "revert": revert,
            "conflicted": status.changes.conflicted.len(),
            "inProgress": merge || rebasing || cherry || revert,
        })
    }

    fn remotes_from_config(entries: &[(String, String)]) -> Vec<Remote> {
        let mut seen: Vec<(String, String)> = Vec::new();
        for (key, value) in entries {
            let lower = key.to_lowercase();
            if lower.starts_with("remote.") && lower.ends_with(".url") {
                let name = &key["remote.".len()..key.len() - ".url".len()];
                if !name.is_empty() && !seen.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
                    seen.push((name.to_string(), value.trim().to_string()));
                }
            }
        }
        seen.into_iter().map(|(name, url)| Remote { name, url }).collect()
    }

    fn config_value<'a>(entries: &'a [(String, String)], key: &str) -> &'a str {
        entries
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }

    fn repo_overview(&self, path: &str, cancel: Option<Arc<AtomicBool>>) -> Value {
        let resolved = match self.repo_root(path, cancel.clone()) {
            Ok(r) => r,
            Err(error) => {
                return json!({"path": path, "isRepo": false, "error": brief(&error.message, 300), "code": error.code});
            }
        };
        let (root, error) = resolved;
        let Some(root) = root else {
            return json!({"path": path, "isRepo": false, "error": error.map(|e| brief(&e, 300))});
        };
        match self.read_status(&root, cancel.clone()) {
            Ok(status) => {
                let mut unique: HashSet<String> = HashSet::new();
                for group in [&status.changes.staged, &status.changes.unstaged, &status.changes.untracked, &status.changes.conflicted] {
                    for entry in group {
                        unique.insert(entry.path.clone());
                    }
                }
                let name = Path::new(&root).file_name().and_then(|s| s.to_str()).unwrap_or(&root).to_string();
                json!({
                    "path": path,
                    "isRepo": true,
                    "root": root,
                    "name": name,
                    "branch": status.branch.head,
                    "detached": status.branch.detached,
                    "initial": status.branch.initial,
                    "upstream": status.branch.upstream,
                    "ahead": status.branch.ahead,
                    "behind": status.branch.behind,
                    "changed": unique.len(),
                    "clean": unique.is_empty(),
                    "staged": status.changes.staged.len(),
                    "unstaged": status.changes.unstaged.len(),
                    "untracked": status.changes.untracked.len(),
                    "conflicted": status.changes.conflicted.len(),
                    "error": Value::Null,
                })
            }
            Err(error) => json!({
                "path": path, "isRepo": true, "root": root, "error": brief(&error.message, 300), "code": error.code
            }),
        }
    }

    pub fn overview_typed(&self, paths: &[String]) -> Vec<Value> {
        paths.iter().map(|p| self.repo_overview(p, None)).collect()
    }

    fn op_overview(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let raw = param_strings(params, "paths");
        if raw.is_empty() {
            return Err(GitError::invalid("paths 不能为空"));
        }
        if raw.len() > 128 {
            return Err(GitError::invalid(format!("一次最多查询 128 个工作区，收到 {} 个", raw.len())));
        }
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for entry in &raw {
            let path = assert_cwd(entry)?;
            if seen.insert(path.clone()) {
                paths.push(path);
            }
        }
        let repos: Vec<Value> = paths.iter().map(|p| self.repo_overview(p, cancel.clone())).collect();
        Ok(json!({"repos": repos, "at": now_ms()}))
    }

    fn op_snapshot(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let (root, error) = self.repo_root(&cwd, cancel.clone())?;
        let Some(root) = root else {
            return Ok(json!({
                "repo": {"isRepo": false, "error": error},
                "branches": [], "remotes": [], "stashes": [], "status": null,
                "operation": null, "user": null, "commitPrompt": "", "background": null,
            }));
        };
        let status = self.read_status(&root, cancel.clone())?;
        let branches_raw = self.run_allow(
            &[
                "for-each-ref", "refs/heads", "refs/remotes",
                "--format=%(refname)%00%(refname:short)%00%(objectname:short)%00%(upstream:short)%00%(upstream:track)%00%(committerdate:relative)%00%(subject)",
            ],
            &root, READ_TIMEOUT, cancel.clone(),
        )?;
        // One config pass replaces eight separate `git config` / `git remote` spawns.
        let config_entries = self.git_config_entries(&root, cancel.clone());
        let stash_raw = self.run_allow(&["stash", "list", "--format=%gd%x00%s"], &root, READ_TIMEOUT, cancel.clone())?;
        let op_state = Operations::operation_state_from(&root, &status);

        let mut branches = parse_branches(&branches_raw.stdout);
        for branch in branches.iter_mut() {
            if branch.kind == "local" && Some(&branch.name) == status.branch.head.as_ref() {
                branch.current = true;
            }
        }
        let remotes = Operations::remotes_from_config(&config_entries);
        let current = branches.iter().find(|b| b.current);
        let origin_url = Operations::config_value(&config_entries, "remote.origin.url").trim().to_string();
        let remote_url = if !origin_url.is_empty() {
            origin_url
        } else {
            remotes.first().map(|r| r.url.clone()).unwrap_or_default()
        };
        let head = status
            .branch
            .oid
            .as_deref()
            .map(|oid| oid.chars().take(7).collect::<String>());
        let name = Path::new(&root).file_name().and_then(|s| s.to_str()).unwrap_or(&root).to_string();
        let repo = json!({
            "isRepo": true,
            "root": root,
            "name": name,
            "branch": status.branch.head,
            "detached": status.branch.detached,
            "initial": status.branch.initial,
            "head": head,
            "upstream": status.branch.upstream,
            "upstreamGone": current.map(|b| b.gone).unwrap_or(false),
            "ahead": status.branch.ahead,
            "behind": status.branch.behind,
            "remoteUrl": if remote_url.is_empty() { None } else { Some(remote_url) },
            "hasRemote": !remotes.is_empty(),
            "remoteName": if remotes.iter().any(|r| r.name == "origin") {
                Some("origin".to_string())
            } else {
                remotes.first().map(|r| r.name.clone())
            },
        });
        let clean = status.changes.staged.len()
            + status.changes.unstaged.len()
            + status.changes.untracked.len()
            + status.changes.conflicted.len()
            == 0;
        let background = {
            let guard = self.background.lock().unwrap();
            guard.get(&root).map(|task| task.summary()).unwrap_or(Value::Null)
        };
        Ok(json!({
            "repo": repo,
            "branches": branches,
            "remotes": remotes,
            "status": {
                "clean": clean,
                "staged": status.changes.staged,
                "unstaged": status.changes.unstaged,
                "untracked": status.changes.untracked,
                "conflicted": status.changes.conflicted,
            },
            "stashes": parse_stashes(&stash_raw.stdout),
            "operation": op_state,
            "user": {
                "name": Operations::config_value(&config_entries, "user.name").trim().to_string(),
                "email": Operations::config_value(&config_entries, "user.email").trim().to_string(),
            },
            "commitPrompt": Operations::config_value(&config_entries, COMMIT_PROMPT_KEY).trim().to_string(),
            "background": background,
        }))
    }

    fn op_graph(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let limit = params
            .get("limit")
            .and_then(|v| v.as_i64())
            .map(|n| n.clamp(20, 300))
            .unwrap_or(120);
        let all = params.get("all").and_then(|v| v.as_bool()).unwrap_or(true);
        let mut args: Vec<String> = vec![
            "log".into(), "--date=relative".into(),
            "--pretty=format:%H%x1f%P%x1f%h%x1f%an%x1f%ar%x1f%D%x1f%s".into(),
            "-n".into(), limit.to_string(),
        ];
        if all {
            args.push("--exclude=refs/stash".into());
            args.push("--all".into());
        } else {
            args.push("HEAD".into());
        }
        let result = self.run_git_inner(&args, &root, true, READ_TIMEOUT, cancel)?;
        if !result.success() {
            let lower = format!("{}\n{}", result.stderr, result.stdout).to_lowercase();
            if lower.contains("does not have any commits yet")
                || lower.contains("unknown revision")
                || lower.contains("bad default revision")
                || lower.contains("bad revision")
            {
                return Ok(json!({"commits": [], "all": all}));
            }
            return Err(command_failure(&args, &result.as_exec()));
        }
        let commits = parse_graph(&result.stdout);
        Ok(json!({"commits": commits, "all": all}))
    }

    fn op_commit_info(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let hash = assert_hash(param_str(params, "hash").unwrap_or(""))?;
        let result = self.run_required(
            &["show", "-s", "--format=%H%x1f%h%x1f%an%x1f%ae%x1f%at%x1f%ar%x1f%D%x1f%P%x1f%B", &hash],
            &root, READ_TIMEOUT, cancel,
        )?;
        let info = parse_commit_info(&result.stdout)
            .ok_or_else(|| GitError::new("git-failed", "无法解析提交信息"))?;
        to_value(&info)
    }

    fn finish_diff(&self, mode: &str, path: &str, raw: &str) -> Value {
        let chars: Vec<char> = raw.chars().collect();
        let truncated = chars.len() > DIFF_MAX_CHARS;
        let text: String = if truncated { chars[..DIFF_MAX_CHARS].iter().collect() } else { raw.to_string() };
        let parsed = parse_diff(&text);
        json!({
            "mode": mode,
            "path": path,
            "files": parsed.files,
            "additions": parsed.additions,
            "deletions": parsed.deletions,
            "binary": parsed.binary,
            "truncated": truncated,
            "raw": text,
        })
    }

    fn op_diff(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let mode = param_str(params, "mode").unwrap_or("");
        if !["worktree", "staged", "commit", "untracked"].contains(&mode) {
            return Err(GitError::invalid(format!("未知的 diff 模式：{mode}")));
        }
        let path = match param_str(params, "path").filter(|p| !p.is_empty()) {
            Some(p) => assert_rel_path(p)?,
            None => String::new(),
        };
        if mode == "worktree" && !path.is_empty() {
            let stages = self.conflict_stage_hashes(&root, &path, cancel.clone())?;
            if !stages.is_empty() {
                return self.conflict_diff(&root, &path, &stages, cancel);
            }
        }
        let mut args: Vec<String> = Vec::new();
        match mode {
            "worktree" => {
                args.push("diff".into());
                args.push("--no-color".into());
                if !path.is_empty() {
                    args.push("--".into());
                    args.push(path.clone());
                }
            }
            "staged" => {
                args.push("diff".into());
                args.push("--no-color".into());
                args.push("--cached".into());
                if !path.is_empty() {
                    args.push("--".into());
                    args.push(path.clone());
                }
            }
            "commit" => {
                let hash = assert_hash(param_str(params, "hash").unwrap_or(""))?;
                args.extend(["show".into(), "--no-color".into(), "--format=".into(), "--patch".into(), hash]);
                if !path.is_empty() {
                    args.push("--".into());
                    args.push(path.clone());
                }
            }
            "untracked" => {
                if path.is_empty() {
                    return Err(GitError::invalid("查看未跟踪文件差异需要 path"));
                }
                args.extend([
                    "diff".into(), "--no-color".into(), "--no-index".into(), "--".into(),
                    "/dev/null".into(), path.clone(),
                ]);
            }
            _ => {}
        }
        let result = self.run_git_inner(&args, &root, true, READ_TIMEOUT, cancel)?;
        if !result.success() && result.code != Some(1) {
            return Err(command_failure(&args, &result.as_exec()));
        }
        Ok(self.finish_diff(mode, &path, &result.stdout))
    }

    fn conflict_diff(
        &self,
        root: &str,
        path: &str,
        stages: &HashMap<u8, String>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Value, GitError> {
        let ours = stages.get(&2);
        let theirs = stages.get(&3);
        let mut base = json!({
            "mode": "conflict", "path": path, "conflict": true,
            "oursExists": ours.is_some(), "theirsExists": theirs.is_some(),
            "files": [], "additions": 0, "deletions": 0, "binary": false,
            "truncated": false, "raw": "",
        });
        let (Some(ours), Some(theirs)) = (ours, theirs) else {
            return Ok(base);
        };
        let result = self.run_allow(&["diff", "--no-color", ours, theirs], root, READ_TIMEOUT, cancel)?;
        if !result.success() && result.code != Some(1) {
            return Err(command_failure(
                &["diff".into(), "--no-color".into(), ours.clone(), theirs.clone()],
                &result.as_exec(),
            ));
        }
        let parsed = self.finish_diff("conflict", path, &result.stdout);
        if let (Some(base_obj), Some(parsed_obj)) = (base.as_object_mut(), parsed.as_object()) {
            for (k, v) in parsed_obj {
                base_obj.insert(k.clone(), v.clone());
            }
            base_obj.insert("mode".into(), json!("conflict"));
            base_obj.insert("path".into(), json!(path));
            base_obj.insert("conflict".into(), json!(true));
        }
        Ok(base)
    }

    // ------------------------------------------------------------------
    // Mutating operations
    // ------------------------------------------------------------------

    fn op_stage(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let all = param_bool(params, "all");
        if all {
            let unmerged = self.unmerged(&root, cancel.clone())?;
            if !unmerged.is_empty() {
                return Err(GitError::new("conflict", "还有未解决冲突，不能全部暂存；请先逐个解决冲突")
                    .with_data(json!({"unmerged": unmerged})));
            }
        }
        let args: Vec<String> = if all {
            vec!["add".into(), "-A".into()]
        } else {
            let mut a = vec!["add".into(), "--".into()];
            a.extend(assert_paths(&param_strings(params, "paths"))?);
            a
        };
        let result = self.run_git_inner(&args, &root, false, WRITE_TIMEOUT, cancel)?;
        Ok(json!({"output": join_output(&[&result.stdout, &result.stderr])}))
    }

    fn unmerged(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Result<Vec<String>, GitError> {
        unmerged_files(
            &|args, opts| {
                let result = self.runner.run(args, opts)?;
                if result.timed_out {
                    return Err(GitError::new("timeout", format!("git 命令超时或被取消：{}", args.join(" "))));
                }
                Ok(result)
            },
            root,
            WRITE_TIMEOUT,
            cancel,
        )
    }

    fn op_unstage(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let unmerged = self.unmerged(&root, cancel.clone())?;
        let all = param_bool(params, "all");
        if all && !unmerged.is_empty() {
            return Err(GitError::new("conflict", "还有未解决冲突，不能全部取消暂存")
                .with_data(json!({"unmerged": unmerged})));
        }
        let paths = if !all {
            let paths = assert_paths(&param_strings(params, "paths"))?;
            if paths.iter().any(|p| unmerged.contains(p)) {
                return Err(GitError::new("conflict", "冲突文件不能直接取消暂存，请先用「解决冲突」处理")
                    .with_data(json!({"unmerged": unmerged})));
            }
            Some(paths)
        } else {
            None
        };
        let head = self.run_allow(&["rev-parse", "--verify", "--quiet", "HEAD"], &root, READ_TIMEOUT, cancel.clone())?;
        let has_head = head.success();
        let args: Vec<String> = if all {
            if has_head {
                vec!["reset".into(), "-q".into()]
            } else {
                vec!["rm".into(), "-r".into(), "--cached".into(), "--ignore-unmatch".into(), ".".into()]
            }
        } else if has_head {
            let mut a = vec!["restore".into(), "--staged".into(), "--".into()];
            a.extend(paths.unwrap());
            a
        } else {
            let mut a = vec!["rm".into(), "--cached".into(), "--ignore-unmatch".into(), "--".into()];
            a.extend(paths.unwrap());
            a
        };
        let result = self.run_git_inner(&args, &root, false, WRITE_TIMEOUT, cancel)?;
        Ok(json!({"output": join_output(&[&result.stdout, &result.stderr])}))
    }

    fn op_discard(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let mode = param_str(params, "mode").unwrap_or("");
        if !["worktree", "untracked", "all"].contains(&mode) {
            return Err(GitError::invalid(format!("未知的丢弃模式：{mode}")));
        }
        let paths = assert_paths(&param_strings(params, "paths"))?;
        let unmerged = self.unmerged(&root, cancel.clone())?;
        if paths.iter().any(|p| unmerged.contains(p)) {
            return Err(GitError::new("conflict", "冲突文件不能丢弃，请先用「解决冲突」处理")
                .with_data(json!({"unmerged": unmerged})));
        }
        let head = self.run_allow(&["rev-parse", "--verify", "--quiet", "HEAD"], &root, READ_TIMEOUT, cancel.clone())?;
        if mode != "untracked" && !head.success() {
            let mut outputs: Vec<String> = Vec::new();
            if mode == "all" {
                let mut args = vec!["rm".to_string(), "--cached".into(), "--ignore-unmatch".into(), "--".into()];
                args.extend(paths.clone());
                let removed = self.run_git_inner(&args, &root, true, WRITE_TIMEOUT, cancel.clone())?;
                outputs.push(join_output(&[&removed.stdout, &removed.stderr]));
                let mut cleaned_args = vec!["clean".to_string(), "-f".into(), "-d".into(), "--".into()];
                cleaned_args.extend(paths.clone());
                let cleaned = self.run_git_inner(&cleaned_args, &root, false, WRITE_TIMEOUT, cancel)?;
                outputs.push(join_output(&[&cleaned.stdout, &cleaned.stderr]));
            } else {
                let mut args = vec!["checkout".to_string(), "--".into()];
                args.extend(paths.clone());
                let restored = self.run_git_inner(&args, &root, false, WRITE_TIMEOUT, cancel)?;
                outputs.push(join_output(&[&restored.stdout, &restored.stderr]));
            }
            return Ok(json!({"output": outputs.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n")}));
        }
        let mut args: Vec<String> = match mode {
            "untracked" => vec!["clean".into(), "-f".into(), "-d".into(), "--".into()],
            "all" => vec!["restore".into(), "--staged".into(), "--worktree".into(), "--".into()],
            _ => vec!["restore".into(), "--worktree".into(), "--".into()],
        };
        args.extend(paths);
        let result = self.run_git_inner(&args, &root, false, WRITE_TIMEOUT, cancel)?;
        Ok(json!({"output": join_output(&[&result.stdout, &result.stderr])}))
    }

    fn op_switch_branch(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let name = assert_ref(param_str(params, "name").unwrap_or(""), "name")?;
        let locals_raw = self.run_allow(&["for-each-ref", "--format=%(refname:short)", "refs/heads"], &root, READ_TIMEOUT, cancel.clone())?;
        let remotes_raw = self.run_allow(&["for-each-ref", "--format=%(refname:short)", "refs/remotes"], &root, READ_TIMEOUT, cancel.clone())?;
        let locals: Vec<String> = locals_raw.stdout.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        let remotes: Vec<String> = remotes_raw.stdout.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        let args: Vec<String> = if !locals.contains(&name) && remotes.contains(&name) {
            let local_name = name.splitn(2, '/').nth(1).unwrap_or(&name).to_string();
            if locals.contains(&local_name) {
                vec!["switch".into(), local_name]
            } else {
                vec!["switch".into(), "-c".into(), local_name, "--track".into(), name.clone()]
            }
        } else {
            vec!["switch".into(), name.clone()]
        };
        let result = self.run_git_inner(&args, &root, false, WRITE_TIMEOUT, cancel.clone())?;
        Ok(json!({
            "branch": self.current_branch(&root, cancel)?,
            "output": join_output(&[&result.stdout, &result.stderr]),
        }))
    }

    fn op_create_branch(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let name = assert_ref(param_str(params, "name").unwrap_or(""), "name")?;
        let check = self.run_allow(&["check-ref-format", "--branch", &name], &root, READ_TIMEOUT, cancel.clone())?;
        if !check.success() {
            return Err(GitError::invalid(format!("非法分支名：{name}")));
        }
        let mut args: Vec<String> = vec!["switch".into(), "-c".into(), name];
        if let Some(from) = param_str(params, "from").filter(|s| !s.trim().is_empty()) {
            args.push(assert_ref(from.trim(), "from")?);
        }
        let result = self.run_git_inner(&args, &root, false, WRITE_TIMEOUT, cancel.clone())?;
        Ok(json!({
            "branch": self.current_branch(&root, cancel)?,
            "output": join_output(&[&result.stdout, &result.stderr]),
        }))
    }

    fn op_delete_branch(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let name = assert_ref(param_str(params, "name").unwrap_or(""), "name")?;
        let branch = self.current_branch(&root, cancel.clone())?;
        if branch.as_deref() == Some(name.as_str()) {
            return Err(GitError::new("git-failed", "不能删除当前分支"));
        }
        let flag = if param_bool(params, "force") { "-D" } else { "-d" };
        let result = self.run_required(&["branch", flag, &name], &root, WRITE_TIMEOUT, cancel)?;
        Ok(json!({"output": join_output(&[&result.stdout, &result.stderr])}))
    }

    fn op_commit(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let message = param_str(params, "message").unwrap_or("").trim().to_string();
        if message.is_empty() {
            return Err(GitError::invalid("提交信息不能为空"));
        }
        if message.chars().count() > 5000 {
            return Err(GitError::invalid("提交信息过长（上限 5000 字）"));
        }
        let unmerged = self.unmerged(&root, cancel.clone())?;
        if !unmerged.is_empty() {
            return Err(GitError::new(
                "conflict",
                format!("还有 {} 个文件存在冲突，解决后才能提交", unmerged.len()),
            )
            .with_data(json!({"unmerged": unmerged})));
        }
        let explicit_paths = param_opt_strings(params, "paths");
        let exclude_paths = param_opt_strings(params, "exclude").unwrap_or_default();
        if let Some(paths) = explicit_paths {
            let dedup: Vec<String> = paths.into_iter().collect::<HashSet<_>>().into_iter().collect();
            if dedup.is_empty() {
                return Err(GitError::new("nothing-to-commit", "没有选中任何改动"));
            }
            let dedup = assert_paths(&dedup)?;
            let mut args = vec!["add".to_string(), "-A".into(), "--".into()];
            args.extend(dedup);
            self.run_git_inner(&args, &root, false, WRITE_TIMEOUT, cancel.clone())?;
            if !exclude_paths.is_empty() {
                let head = self.run_allow(&["rev-parse", "--verify", "--quiet", "HEAD"], &root, READ_TIMEOUT, cancel.clone())?;
                let excludes = assert_paths(&exclude_paths)?;
                let args: Vec<String> = if head.success() {
                    let mut a = vec!["restore".to_string(), "--staged".into(), "--".into()];
                    a.extend(excludes);
                    a
                } else {
                    let mut a = vec!["rm".to_string(), "--cached".into(), "--ignore-unmatch".into(), "--".into()];
                    a.extend(excludes);
                    a
                };
                let _ = self.run_git_inner(&args, &root, true, WRITE_TIMEOUT, cancel.clone())?;
            }
        } else if params.get("autoStage").and_then(|v| v.as_bool()) != Some(false) {
            self.run_required(&["add", "-A"], &root, WRITE_TIMEOUT, cancel.clone())?;
        }
        let staged = self.run_allow(&["diff", "--cached", "--name-only", "-z"], &root, READ_TIMEOUT, cancel.clone())?;
        if staged.stdout.split('\0').all(|s| s.is_empty()) {
            return Err(GitError::new("nothing-to-commit", "没有可提交的改动"));
        }
        let result = self.run_required(&["commit", "-m", &message], &root, WRITE_TIMEOUT, cancel.clone())?;
        let hash_result = self.run_allow(&["rev-parse", "--short", "HEAD"], &root, READ_TIMEOUT, cancel.clone())?;
        let subject_result = self.run_allow(&["log", "-1", "--pretty=format:%s"], &root, READ_TIMEOUT, cancel.clone())?;
        Ok(json!({
            "hash": if hash_result.success() { Some(hash_result.stdout.trim().to_string()) } else { None },
            "subject": if subject_result.success() { subject_result.stdout.trim().to_string() } else { message },
            "branch": self.current_branch(&root, cancel)?,
            "output": join_output(&[&result.stdout, &result.stderr]),
        }))
    }

    fn op_fetch(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let result = if let Some(remote) = param_str(params, "remote").filter(|s| !s.is_empty()) {
            let remote = assert_ref(remote, "remote")?;
            self.run_required(&["fetch", &remote, "--prune"], &root, NETWORK_TIMEOUT, cancel)?
        } else {
            self.run_required(&["fetch", "--all", "--prune"], &root, NETWORK_TIMEOUT, cancel)?
        };
        Ok(json!({"output": join_output(&[&result.stdout, &result.stderr]), "at": now_ms()}))
    }

    fn sync_core(&self, root: &str, params: &Value, mode: &str, cancel: Option<Arc<AtomicBool>>) -> Result<SyncResult, GitError> {
        let remote = match param_str(params, "remote").filter(|s| !s.is_empty()) {
            Some(r) => Some(assert_ref(r, "remote")?),
            None => None,
        };
        let branch = match param_str(params, "branch").filter(|s| !s.is_empty()) {
            Some(b) => Some(assert_ref(b, "branch")?),
            None => None,
        };
        let auto_stash = params.get("autoStash").and_then(|v| v.as_bool()).unwrap_or(true);
        let runner = self.runner.clone();
        let opts = SyncOptions {
            mode: mode.to_string(),
            cwd: root.to_string(),
            remote,
            branch,
            auto_stash,
            cancel: cancel.clone(),
            timeout_ms: SYNC_TIMEOUT,
        };
        let run_closure = |args: &[String], options: &RunOptions| -> Result<RunResult, GitError> {
            let result = runner.run(args, options)?;
            if result.timed_out {
                return Err(GitError::new("timeout", format!("git 命令超时或被取消：{}", args.join(" "))));
            }
            if !result.success() && !options.allow_failure {
                return Err(command_failure(args, &result.as_exec()));
            }
            Ok(result)
        };
        integrate(&run_closure, &opts).map_err(|mut error| {
            if error.code == "git-failed" {
                let message = error.message.clone();
                error.code = if message.contains("没有配置远端") {
                    "no-remote"
                } else if message.contains("游离 HEAD") {
                    "detached"
                } else if message.contains("未提交的改动") {
                    "dirty"
                } else {
                    "git-failed"
                }.into();
            }
            error
        })
    }

    fn op_sync(&self, op: &str, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let mode = if op == "pull" {
            "pull"
        } else if op == "push" {
            "push"
        } else {
            match param_str(params, "mode") {
                Some("pull") => "pull",
                Some("push") => "push",
                _ => "sync",
            }
        };
        let result = self.sync_core(&root, params, mode, cancel)?;
        to_value(&result)
    }

    fn start_background(self: &Arc<Self>, op: &str, params: &Value) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, None)?;
        {
            let mut guard = self.background.lock().unwrap();
            if let Some(task) = guard.get(&root) {
                if task.status == "running" {
                    return Ok(json!({"background": true, "task": task.summary()}));
                }
            }
            let now = now_ms();
            guard.retain(|_, t| {
                t.status == "running"
                    || t.finished_at.map(|f| now.saturating_sub(f) <= BACKGROUND_RESULT_TTL).unwrap_or(true)
            });
        }
        let mode = if op == "pull" {
            "pull"
        } else if op == "push" {
            "push"
        } else {
            match param_str(params, "mode") {
                Some("pull") => "pull",
                Some("push") => "push",
                _ => "sync",
            }
        };
        let id = format!("task-{}", self.background_seq.fetch_add(1, Ordering::SeqCst) + 1);
        let task = BackgroundTask {
            id: id.clone(),
            mode: mode.to_string(),
            status: "running".into(),
            started_at: now_ms(),
            finished_at: None,
            result: None,
            error: None,
        };
        let summary = task.summary();
        self.background.lock().unwrap().insert(root.clone(), task);
        let this = self.clone();
        let params = params.clone();
        let root_for_thread = root.clone();
        let mode_owned = mode.to_string();
        std::thread::spawn(move || {
            let lock = this.repo_lock(&root_for_thread);
            let _guard = lock.lock().unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let cancel_for_timer = cancel.clone();
            let done = Arc::new(AtomicBool::new(false));
            let done_for_timer = done.clone();
            let timer = std::thread::spawn(move || {
                let started = std::time::Instant::now();
                while !done_for_timer.load(Ordering::SeqCst) {
                    if started.elapsed() > Duration::from_millis(SYNC_TIMEOUT) {
                        cancel_for_timer.store(true, Ordering::SeqCst);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let outcome = this.sync_core(&root_for_thread, &params, &mode_owned, Some(cancel));
            done.store(true, Ordering::SeqCst);
            let _ = timer.join();
            let mut guard = this.background.lock().unwrap();
            if let Some(task) = guard.get_mut(&root_for_thread) {
                match outcome {
                    Ok(result) => {
                        task.status = if result.conflict { "conflict".into() } else { "done".into() };
                        task.result = Some(result);
                    }
                    Err(error) => {
                        task.status = "failed".into();
                        task.error = Some(error);
                    }
                }
                task.finished_at = Some(now_ms());
            }
        });
        Ok(json!({"background": true, "task": summary}))
    }

    fn op_stash_push(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let mut args: Vec<String> = vec!["stash".into(), "push".into()];
        if params.get("includeUntracked").and_then(|v| v.as_bool()) != Some(false) {
            args.push("-u".into());
        }
        let message: String = param_str(params, "message").unwrap_or("").trim().chars().take(200).collect();
        if !message.is_empty() {
            args.extend(["-m".into(), message]);
        }
        let result = self.run_git_inner(&args, &root, false, WRITE_TIMEOUT, cancel)?;
        Ok(json!({"output": join_output(&[&result.stdout, &result.stderr])}))
    }

    fn assert_stash_index(value: Option<&Value>) -> Result<u32, GitError> {
        let index = value.and_then(|v| v.as_u64()).unwrap_or(0);
        if index > 999 {
            return Err(GitError::invalid(format!("stash 索引非法：{index}")));
        }
        Ok(index as u32)
    }

    fn newest_stash_hash(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Result<String, GitError> {
        let result = self.run_allow(&["rev-parse", "--verify", "--quiet", "refs/stash"], root, READ_TIMEOUT, cancel)?;
        Ok(if result.success() { result.stdout.trim().to_string() } else { String::new() })
    }

    fn stash_index_by_hash(&self, root: &str, hash: &str, cancel: Option<Arc<AtomicBool>>) -> Result<Option<u32>, GitError> {
        let listed = self.run_allow(&["stash", "list", "--format=%H"], root, READ_TIMEOUT, cancel)?;
        if !listed.success() {
            return Ok(None);
        }
        Ok(listed
            .stdout
            .lines()
            .map(|l| l.trim())
            .position(|l| l == hash)
            .map(|i| i as u32))
    }

    fn stash_target(&self, root: &str, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<(Option<String>, Option<u32>), GitError> {
        if let Some(hash) = param_str(params, "hash").map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let re = Regex::new(r"^[0-9a-f]{4,40}$").unwrap();
            if !re.is_match(hash) {
                return Err(GitError::invalid(format!("stash 哈希非法：{hash}")));
            }
            let index = self.stash_index_by_hash(root, hash, cancel)?;
            return Ok((Some(hash.to_string()), index));
        }
        Ok((None, Some(Self::assert_stash_index(params.get("index"))?)))
    }

    fn op_stash_pop(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let (hash, index) = self.stash_target(&root, params, cancel.clone())?;
        if hash.is_some() && index.is_none() {
            return Ok(json!({"missing": true, "conflict": false, "conflictFiles": [], "output": "", "index": null}));
        }
        let idx = index.unwrap();
        let reference = format!("stash@{{{idx}}}");
        let result = self.run_allow(&["stash", "pop", &reference], &root, WRITE_TIMEOUT, cancel.clone())?;
        let output = join_output(&[&result.stdout, &result.stderr]);
        if !result.success() {
            let conflict_files = self.unmerged(&root, cancel)?;
            if !conflict_files.is_empty() {
                return Ok(json!({
                    "missing": false, "conflict": true, "conflictFiles": conflict_files,
                    "output": output, "index": idx, "hash": hash,
                }));
            }
            return Err(command_failure(&["stash".into(), "pop".into(), reference], &result.as_exec()));
        }
        Ok(json!({
            "missing": false, "conflict": false, "conflictFiles": [], "output": output,
            "index": idx, "hash": hash,
        }))
    }

    fn op_stash_drop(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let (hash, index) = self.stash_target(&root, params, cancel.clone())?;
        if hash.is_some() && index.is_none() {
            return Ok(json!({"missing": true, "dropped": false, "output": "", "index": null}));
        }
        let idx = index.unwrap();
        let result = self.run_required(&["stash", "drop", &format!("stash@{{{idx}}}")], &root, WRITE_TIMEOUT, cancel)?;
        Ok(json!({
            "missing": false, "dropped": true,
            "output": join_output(&[&result.stdout, &result.stderr]), "index": idx,
        }))
    }

    fn op_set_commit_prompt(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let raw = param_str(params, "prompt").unwrap_or("");
        if raw.chars().count() > COMMIT_PROMPT_MAX {
            return Err(GitError::invalid(format!("提示词过长（上限 {COMMIT_PROMPT_MAX} 字）")));
        }
        let value = raw.trim();
        if value.is_empty() {
            let _ = self.run_allow(&["config", "--local", "--unset", COMMIT_PROMPT_KEY], &root, WRITE_TIMEOUT, cancel.clone())?;
        } else {
            self.run_required(&["config", "--local", COMMIT_PROMPT_KEY, value], &root, WRITE_TIMEOUT, cancel.clone())?;
        }
        let read = self.run_allow(&["config", "--get", COMMIT_PROMPT_KEY], &root, READ_TIMEOUT, cancel)?;
        Ok(json!({"prompt": if read.success() { read.stdout.trim().to_string() } else { String::new() }}))
    }

    // ------------------------------------------------------------------
    // AI operations
    // ------------------------------------------------------------------

    fn selection_from_params(&self, params: &Value, effort: &str) -> Result<(AiSelection, String), GitError> {
        let settings = self.settings();
        let selection = params.get("selection");
        let provider = selection
            .and_then(|s| s.get("provider"))
            .and_then(|v| v.as_str())
            .or_else(|| param_str(params, "provider"));
        let model = selection
            .and_then(|s| s.get("model"))
            .and_then(|v| v.as_str())
            .or_else(|| param_str(params, "model"));
        let explicit_effort = selection
            .and_then(|s| s.get("reasoningEffort"))
            .and_then(|v| v.as_str());
        if provider.is_some() && model.is_some() {
            if let Ok((sel, warning)) = resolve_selection(&settings, provider, model, explicit_effort, effort) {
                return Ok((sel, warning));
            }
            let (sel, _) = resolve_selection(&settings, None, None, explicit_effort, effort)?;
            return Ok((
                sel,
                "所选模型不可用，已改用设置里的默认模型".to_string(),
            ));
        }
        resolve_selection(&settings, None, None, explicit_effort, effort)
    }

    fn op_models(&self, params: &Value) -> Result<Value, GitError> {
        let settings = self.settings();
        let force = param_bool(params, "force");
        Ok(read_model_catalog(&settings, force))
    }

    fn chinese_history(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Result<bool, GitError> {
        let result = self.run_allow(&["log", "-8", "--pretty=format:%s"], root, READ_TIMEOUT, cancel)?;
        let joined = result.stdout;
        if joined.is_empty() {
            return Ok(false);
        }
        let cjk = joined.chars().filter(|c| (0x3400..=0x9fff).contains(&(*c as u32))).count();
        let total = joined.chars().count();
        Ok(cjk >= 1.max(total / 5))
    }

    fn op_ai_commit(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let hint: String = param_str(params, "hint").unwrap_or("").chars().take(500).collect();
        let selected_paths = match param_opt_strings(params, "paths") {
            Some(paths) => Some(assert_paths(&paths)?),
            None => None,
        };
        let prompt_raw = self.run_allow(&["config", "--get", COMMIT_PROMPT_KEY], &root, READ_TIMEOUT, cancel.clone())?;
        let custom_prompt = if prompt_raw.success() { prompt_raw.stdout.clone() } else { String::new() };
        let branch = self.current_branch(&root, cancel.clone())?;
        let effort_pref = param_str(params, "effort").unwrap_or("auto");
        let settings = self.settings();
        let provider_for_fallback = settings.provider.clone();
        let model_for_fallback = settings.selected_model();
        match (|| -> Result<Value, GitError> {
            let (selection, warning) = self.selection_from_params(params, effort_pref)?;
            if param_bool(params, "stageFirst") {
                self.run_required(&["add", "-A"], &root, WRITE_TIMEOUT, cancel.clone())?;
            }
            let runner = self.runner.clone();
            let run_closure = |args: &[String], options: &RunOptions| -> Result<RunResult, GitError> {
                let mut opts = options.clone();
                opts.cwd = root.clone();
                let result = runner.run(args, &opts)?;
                if result.timed_out {
                    return Err(GitError::new("timeout", format!("git 命令超时或被取消：{}", args.join(" "))));
                }
                if !result.success() && !options.allow_failure {
                    return Err(command_failure(args, &result.as_exec()));
                }
                Ok(result)
            };
            let options = DraftOptions {
                root: &root,
                branch: branch.clone(),
                selection: selection.clone(),
                settings: &settings,
                hint: hint.clone(),
                paths: selected_paths.clone(),
                custom_prompt: custom_prompt.clone(),
                cancel: cancel.clone(),
                timeout_ms: AI_TIMEOUT,
            };
            let result = draft_commit_message(&run_closure, &options)?;
            let mut value = to_value(&result)?;
            let combined_warning = [warning, result.warning]
                .into_iter()
                .filter(|w| !w.trim().is_empty())
                .collect::<Vec<_>>()
                .join("；");
            if let Some(obj) = value.as_object_mut() {
                obj.insert("effort".into(), json!(selection.reasoning_effort));
                obj.insert("warning".into(), json!(combined_warning));
            }
            Ok(value)
        })() {
            Ok(value) => Ok(value),
            Err(error) if error.code == "ai-unavailable" => {
                let status = self.read_status(&root, cancel.clone())?;
                let mut files = HashSet::new();
                for entry in status.changes.staged.iter().chain(status.changes.unstaged.iter()).chain(status.changes.untracked.iter()) {
                    files.insert(entry.path.clone());
                }
                let chinese = self.chinese_history(&root, cancel)?;
                let count = files.len();
                let subject = if chinese {
                    if count == 0 { "chore: 无文件变更".to_string() } else { format!("chore: 更新 {count} 个文件") }
                } else if count == 0 {
                    "chore: no file changes".to_string()
                } else if count == 1 {
                    "chore: update 1 file".to_string()
                } else {
                    format!("chore: update {count} files")
                };
                Ok(json!({
                    "subject": subject,
                    "body": "",
                    "message": subject,
                    "model": Value::Null,
                    "fallback": true,
                    "truncated": false,
                    "attempts": 0,
                    "effort": Value::Null,
                    "reason": "unavailable",
                    "warning": format!("AI 不可用，已生成降级文案：{}（provider: {provider_for_fallback}, model: {model_for_fallback}）", brief(&error.message, 300)),
                }))
            }
            Err(error) => Err(error),
        }
    }

    // ------------------------------------------------------------------
    // Conflict operations
    // ------------------------------------------------------------------

    fn op_conflict_info(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let path = assert_rel_path(param_str(params, "path").unwrap_or(""))?;
        let (stages, base, ours, theirs) = self.load_conflict(&root, &path, cancel.clone())?;
        let clip = |s: &str| -> String { s.chars().take(DIFF_MAX_CHARS).collect() };
        Ok(json!({
            "path": path,
            "branch": self.current_branch(&root, cancel.clone())?,
            "incoming": self.incoming_ref(&root, cancel)?,
            "hasBase": base.is_some(),
            "oursExists": stages.contains_key(&2),
            "theirsExists": stages.contains_key(&3),
            "ours": clip(&ours),
            "theirs": clip(&theirs),
            "base": clip(base.as_deref().unwrap_or("")),
        }))
    }

    fn unmerged_count(&self, root: &str, cancel: Option<Arc<AtomicBool>>) -> Result<usize, GitError> {
        Ok(self.unmerged(root, cancel)?.len())
    }

    fn delete_conflict_file(&self, root: &str, path: &str, cancel: Option<Arc<AtomicBool>>) -> Result<(), GitError> {
        let _ = self.run_allow(&["rm", "-f", "--ignore-unmatch", "--", path], root, WRITE_TIMEOUT, cancel)?;
        Ok(())
    }

    fn write_resolution(&self, root: &str, path: &str, content: &str, cancel: Option<Arc<AtomicBool>>) -> Result<(), GitError> {
        if content.trim().is_empty() {
            return Err(GitError::invalid("content 不能为空"));
        }
        if content.chars().count() > DIFF_MAX_CHARS {
            return Err(GitError::invalid(format!("content 过长（{} 字符）", content.chars().count())));
        }
        if has_conflict_markers(content) {
            return Err(GitError::invalid("解决结果仍包含冲突标记，拒绝写入"));
        }
        let root_path = Path::new(root);
        let absolute = root_path.join(path);
        let rel = absolute.strip_prefix(root_path).map_err(|_| GitError::invalid("path 超出仓库范围"))?;
        if rel.as_os_str().is_empty() || rel.components().any(|c| c.as_os_str() == "..") {
            return Err(GitError::invalid("path 超出仓库范围"));
        }
        match std::fs::symlink_metadata(&absolute) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(GitError::invalid(
                    "该冲突是符号链接，无法写入合并内容；请用「取一侧」选择 ours 或 theirs",
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(GitError::new("internal", format!("无法检查目标路径：{}", brief(&e.to_string(), 400))));
            }
        }
        std::fs::write(&absolute, content).map_err(|e| {
            GitError::new("internal", format!("无法写入冲突文件：{}", brief(&e.to_string(), 400)))
        })?;
        self.run_required(&["add", "--", path], root, WRITE_TIMEOUT, cancel)?;
        Ok(())
    }

    fn op_ai_resolve(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let path = assert_rel_path(param_str(params, "path").unwrap_or(""))?;
        let apply = param_bool(params, "apply");
        let hint: String = param_str(params, "hint").unwrap_or("").chars().take(500).collect();
        let (stages, base, ours, theirs) = self.load_conflict(&root, &path, cancel.clone())?;
        let ours_deleted = !stages.contains_key(&2);
        let theirs_deleted = !stages.contains_key(&3);
        let has_base = base.is_some();
        let unchanged = |text: &str| has_base && base.as_deref() == Some(text);
        let delete_only = (ours_deleted && theirs_deleted)
            || (theirs_deleted && unchanged(&ours))
            || (ours_deleted && unchanged(&theirs));
        if delete_only {
            if apply {
                self.delete_conflict_file(&root, &path, cancel.clone())?;
                return Ok(json!({
                    "path": path, "resolved": true, "deleted": true, "deterministic": true,
                    "model": Value::Null, "route": "deterministic",
                    "unmerged": self.unmerged_count(&root, cancel)?,
                }));
            }
            return Ok(json!({
                "path": path, "suggested": Value::Null, "delete": true, "deterministic": true,
                "model": Value::Null, "hasBase": has_base, "oursExists": !ours_deleted,
                "theirsExists": !theirs_deleted,
            }));
        }
        let mut merged = String::new();
        let absolute = Path::new(&root).join(&path);
        if let Ok(meta) = std::fs::symlink_metadata(&absolute) {
            if meta.is_file() {
                if let Ok(bytes) = std::fs::read(&absolute) {
                    if !bytes.contains(&0) {
                        merged = String::from_utf8_lossy(&bytes).to_string();
                    }
                }
            }
        }
        let effort = param_str(params, "effort").unwrap_or("auto");
        let (selection, warning) = self.selection_from_params(params, effort)?;
        let settings = self.settings();
        let input = ConflictInput {
            path: path.clone(),
            base: base.clone(),
            ours: ours.clone(),
            theirs: theirs.clone(),
            merged,
            ours_deleted,
            theirs_deleted,
            branch: self.current_branch(&root, cancel.clone())?.unwrap_or_default(),
            incoming: self.incoming_ref(&root, cancel.clone())?.unwrap_or_default(),
            hint,
        };
        let result = suggest_conflict_resolution(
            &input,
            &selection,
            &settings,
            Some(&root),
            cancel.clone(),
            RESOLVE_AI_TIMEOUT,
        )?;
        if apply {
            if result.delete {
                self.delete_conflict_file(&root, &path, cancel.clone())?;
            } else if let Some(content) = &result.content {
                self.write_resolution(&root, &path, content, cancel.clone())?;
            }
            let mut value = json!({
                "path": path, "resolved": true, "deleted": result.delete,
                "deterministic": false, "model": result.model, "route": result.route,
                "warning": warning,
                "unmerged": self.unmerged_count(&root, cancel)?,
            });
            if let Some(hunks) = result.hunks {
                value["hunks"] = json!(hunks);
            }
            return Ok(value);
        }
        let mut value = json!({
            "path": path, "suggested": result.content, "delete": result.delete,
            "deterministic": false, "model": result.model, "route": result.route,
            "hasBase": has_base, "oursExists": !ours_deleted, "theirsExists": !theirs_deleted,
            "warning": warning,
        });
        if let Some(hunks) = result.hunks {
            value["hunks"] = json!(hunks);
        }
        Ok(value)
    }

    fn op_apply_resolution(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let path = assert_rel_path(param_str(params, "path").unwrap_or(""))?;
        self.load_conflict(&root, &path, cancel.clone())?;
        if param_bool(params, "delete") {
            self.delete_conflict_file(&root, &path, cancel.clone())?;
            return Ok(json!({
                "path": path, "resolved": true, "deleted": true,
                "unmerged": self.unmerged_count(&root, cancel)?,
            }));
        }
        let content = param_str(params, "content").unwrap_or("");
        self.write_resolution(&root, &path, content, cancel.clone())?;
        Ok(json!({
            "path": path, "resolved": true, "deleted": false,
            "unmerged": self.unmerged_count(&root, cancel)?,
        }))
    }

    fn op_mark_resolved(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let path = assert_rel_path(param_str(params, "path").unwrap_or(""))?;
        self.load_conflict(&root, &path, cancel.clone())?;
        let absolute = Path::new(&root).join(&path);
        match std::fs::symlink_metadata(&absolute) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(GitError::invalid("该冲突是符号链接，请用「取一侧」选择 ours 或 theirs"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(GitError::new("internal", format!("无法检查冲突文件：{}", brief(&e.to_string(), 400))));
            }
        }
        let content = match std::fs::read(&absolute) {
            Ok(bytes) => Some(String::from_utf8_lossy(&bytes).to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(GitError::new("internal", format!("无法读取冲突文件：{}", brief(&e.to_string(), 400))));
            }
        };
        if let Some(text) = &content {
            if has_conflict_markers(text) {
                return Err(GitError::invalid("文件里仍有冲突标记，请先清理后再标记为已解决"));
            }
        }
        self.run_required(&["add", "--", &path], &root, WRITE_TIMEOUT, cancel.clone())?;
        Ok(json!({
            "path": path, "resolved": true, "deleted": content.is_none(),
            "unmerged": self.unmerged_count(&root, cancel)?,
        }))
    }

    fn op_take_side(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let path = assert_rel_path(param_str(params, "path").unwrap_or(""))?;
        let side = param_str(params, "side").unwrap_or("");
        if side != "ours" && side != "theirs" {
            return Err(GitError::invalid(format!("side 只能是 ours 或 theirs：{side}")));
        }
        let (stages, _, _, _) = self.load_conflict(&root, &path, cancel.clone())?;
        let deleted = !stages.contains_key(&(if side == "ours" { 2 } else { 3 }));
        if deleted {
            self.delete_conflict_file(&root, &path, cancel.clone())?;
        } else {
            let flag = if side == "ours" { "--ours" } else { "--theirs" };
            self.run_required(&["checkout", flag, "--", &path], &root, WRITE_TIMEOUT, cancel.clone())?;
            self.run_required(&["add", "--", &path], &root, WRITE_TIMEOUT, cancel.clone())?;
        }
        Ok(json!({
            "path": path, "side": side, "deleted": deleted, "resolved": true,
            "unmerged": self.unmerged_count(&root, cancel)?,
        }))
    }

    fn reports_no_operation(text: &str) -> bool {
        let lower = text.to_lowercase();
        [
            "no rebase in progress",
            "no cherry-pick or revert in progress",
            "no cherry-pick in progress",
            "no revert in progress",
            "no merge in progress",
        ]
        .iter()
        .any(|p| lower.contains(p))
    }

    fn continue_args(op: &Value) -> Option<Vec<String>> {
        let flag = |key: &str| op.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
        if flag("rebase") {
            return Some(vec!["-c".into(), "core.editor=true".into(), "rebase".into(), "--continue".into()]);
        }
        if flag("cherryPick") {
            return Some(vec!["-c".into(), "core.editor=true".into(), "cherry-pick".into(), "--continue".into()]);
        }
        if flag("revert") {
            return Some(vec!["-c".into(), "core.editor=true".into(), "revert".into(), "--continue".into()]);
        }
        if flag("merge") {
            return Some(vec!["-c".into(), "core.editor=true".into(), "commit".into(), "--no-edit".into()]);
        }
        None
    }

    fn op_abort_operation(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let op = self.operation_state(&root, cancel.clone())?;
        let mut commands: Vec<Vec<&str>> = Vec::new();
        if op.get("merge").and_then(|v| v.as_bool()).unwrap_or(false) {
            commands.push(vec!["merge", "--abort"]);
        }
        if op.get("rebase").and_then(|v| v.as_bool()).unwrap_or(false) {
            commands.push(vec!["rebase", "--abort"]);
        }
        if op.get("cherryPick").and_then(|v| v.as_bool()).unwrap_or(false) {
            commands.push(vec!["cherry-pick", "--abort"]);
        }
        if op.get("revert").and_then(|v| v.as_bool()).unwrap_or(false) {
            commands.push(vec!["revert", "--abort"]);
        }
        if commands.is_empty() {
            return Ok(json!({"output": "", "operation": op, "stale": true}));
        }
        let mut outputs: Vec<String> = Vec::new();
        let mut stale = false;
        for command in commands {
            let result = self.run_allow(&command, &root, WRITE_TIMEOUT, cancel.clone())?;
            let joined = join_output(&[&result.stdout, &result.stderr]);
            outputs.push(joined.clone());
            if result.success() {
                continue;
            }
            if Self::reports_no_operation(&joined) {
                stale = true;
                continue;
            }
            return Err(command_failure(
                &command.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                &result.as_exec(),
            ));
        }
        Ok(json!({
            "output": outputs.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n"),
            "operation": self.operation_state(&root, cancel)?,
            "stale": stale,
        }))
    }

    fn op_continue_operation(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let cwd = assert_cwd(param_str(params, "cwd").unwrap_or(""))?;
        let root = self.require_repo(&cwd, cancel.clone())?;
        let op = self.operation_state(&root, cancel.clone())?;
        let conflicted = op.get("conflicted").and_then(|v| v.as_u64()).unwrap_or(0);
        if conflicted > 0 {
            return Err(GitError::new("conflict", format!("还有 {conflicted} 个冲突文件未解决")));
        }
        let Some(args) = Self::continue_args(&op) else {
            return Ok(json!({
                "output": "", "operation": op, "conflict": false, "stale": true, "stashHash": null,
            }));
        };
        let is_merge = op.get("merge").and_then(|v| v.as_bool()).unwrap_or(false);
        let mut continue_stash: Option<String> = None;
        if !is_merge {
            let unstaged = self.run_allow(&["diff", "--name-only", "-z"], &root, READ_TIMEOUT, cancel.clone())?;
            let changed: Vec<&str> = unstaged.stdout.split('\0').filter(|s| !s.is_empty()).collect();
            if !changed.is_empty() {
                let stash = self.run_allow(
                    &["stash", "push", "--keep-index", "-m", CONTINUE_STASH_MESSAGE],
                    &root, WRITE_TIMEOUT, cancel.clone(),
                )?;
                if !stash.success() {
                    return Err(command_failure(
                        &[
                            "stash".into(), "push".into(), "--keep-index".into(), "-m".into(),
                            CONTINUE_STASH_MESSAGE.into(),
                        ],
                        &stash.as_exec(),
                    ));
                }
                let hash = self.newest_stash_hash(&root, cancel.clone())?;
                if !hash.is_empty() {
                    continue_stash = Some(hash);
                }
            }
        }
        let result = self.run_git_inner(&args, &root, true, WRITE_TIMEOUT, cancel.clone())?;
        let output = join_output(&[&result.stdout, &result.stderr]);
        if result.success() {
            return Ok(json!({
                "output": output,
                "operation": self.operation_state(&root, cancel)?,
                "conflict": false, "stale": false, "stashHash": continue_stash,
            }));
        }
        let next = self.operation_state(&root, cancel.clone())?;
        let next_conflicted = next.get("conflicted").and_then(|v| v.as_u64()).unwrap_or(0);
        if next_conflicted > 0 {
            return Ok(json!({
                "output": output, "operation": next, "conflict": true, "stale": false,
                "stashHash": continue_stash,
            }));
        }
        let lower = output.to_lowercase();
        let empty_skipped = lower.contains("the previous cherry-pick is now empty")
            || lower.contains("the previous revert is now empty");
        let is_cherry = op.get("cherryPick").and_then(|v| v.as_bool()).unwrap_or(false);
        let is_revert = op.get("revert").and_then(|v| v.as_bool()).unwrap_or(false);
        if (is_cherry || is_revert) && empty_skipped {
            let skip_args = if is_cherry {
                vec!["-c".to_string(), "core.editor=true".into(), "cherry-pick".into(), "--skip".into()]
            } else {
                vec!["-c".to_string(), "core.editor=true".into(), "revert".into(), "--skip".into()]
            };
            let skipped = self.run_git_inner(&skip_args, &root, true, WRITE_TIMEOUT, cancel.clone())?;
            if skipped.success() {
                return Ok(json!({
                    "output": join_output(&[&output, &skipped.stdout, &skipped.stderr]),
                    "operation": self.operation_state(&root, cancel)?,
                    "conflict": false, "stale": false, "skipped": true,
                    "stashHash": continue_stash,
                }));
            }
        }
        let in_progress = next.get("inProgress").and_then(|v| v.as_bool()).unwrap_or(false);
        if Self::reports_no_operation(&output) || !in_progress {
            return Ok(json!({
                "output": output, "operation": next, "conflict": false, "stale": true,
                "stashHash": continue_stash,
            }));
        }
        if let Some(hash) = continue_stash.clone() {
            if let Some(index) = self.stash_index_by_hash(&root, &hash, cancel.clone())? {
                let restore = self.run_allow(
                    &["stash", "pop", &format!("stash@{{{index}}}")],
                    &root, WRITE_TIMEOUT, cancel.clone(),
                )?;
                if !restore.success() {
                    let conflicts = self.unmerged(&root, cancel.clone())?;
                    if !conflicts.is_empty() {
                        return Ok(json!({
                            "output": join_output(&[&output, &restore.stdout, &restore.stderr]),
                            "operation": self.operation_state(&root, cancel)?,
                            "conflict": true, "stale": false, "stashHash": continue_stash,
                            "stashApplied": true,
                        }));
                    }
                }
            }
        }
        Err(command_failure(&args, &result.as_exec()))
    }

    // ------------------------------------------------------------------
    // Repository onboarding: GitHub list / clone / create
    // ------------------------------------------------------------------

    fn op_github_repos(&self, _params: &Value, _cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let token = github_token_from_env()
            .or_else(github_token_from_gh)
            .or_else(github_token_from_git_credential)
            .ok_or_else(|| {
                GitError::new(
                    "github-auth",
                    "未找到 GitHub 凭据。请先运行 `gh auth login`，或设置 GH_TOKEN / GITHUB_TOKEN 环境变量。",
                )
            })?;
        let response = github_agent()
            .get("https://api.github.com/user/repos?per_page=100&sort=updated&affiliation=owner,collaborator,organization_member")
            .set("Authorization", &format!("Bearer {token}"))
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28")
            .set("User-Agent", "WDX-Git")
            .call();
        match response {
            Ok(resp) => {
                let body = resp
                    .into_string()
                    .map_err(|e| GitError::new("network", format!("读取 GitHub 响应失败：{e}")))?;
                map_github_repos(&body)
            }
            Err(ureq::Error::Status(code, resp)) => {
                let detail = resp.into_string().unwrap_or_default().to_lowercase();
                if code == 403 && detail.contains("rate limit") {
                    Err(GitError::new(
                        "network",
                        "GitHub API 请求过于频繁（rate limit），请稍后再试",
                    ))
                } else if code == 401 || code == 403 || code == 404 {
                    Err(GitError::new(
                        "github-auth",
                        "GitHub 凭据无效或已过期，请重新登录 GitHub CLI 或更新 GH_TOKEN",
                    ))
                } else {
                    Err(GitError::new("network", format!("GitHub API 返回 {code}")))
                }
            }
            Err(ureq::Error::Transport(transport)) => {
                Err(GitError::new("network", format!("无法连接 GitHub：{transport}")))
            }
        }
    }

    fn op_clone_repo(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let url = normalize_clone_url(param_str(params, "url").unwrap_or(""))?;
        let parent_raw = expand_local_path(param_str(params, "parent").unwrap_or(""));
        let parent = assert_cwd(parent_raw.trim())?;
        let parent_path = Path::new(&parent);
        if !parent_path.is_dir() {
            return Err(GitError::invalid(format!("本地路径不存在或不是文件夹：{parent}")));
        }
        let name = repo_name_from_url(&url)?;
        let dest = parent_path.join(&name);
        if dest.exists() {
            return Err(GitError::new(
                "already-exists",
                format!("目标目录已存在：{}", dest.display()),
            ));
        }
        let dest_text = dest.to_string_lossy().to_string();
        // Clone into a hidden staging directory and move it into place only after it
        // succeeds, so a failed attempt never leaves a partial destination behind and
        // can never clobber a directory another process created concurrently.
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let staging = parent_path.join(format!(".wdx-clone-{}-{unique}", std::process::id()));
        let staging_text = staging.to_string_lossy().to_string();
        let args = vec!["clone".to_string(), "--".to_string(), url.clone(), staging_text.clone()];
        let result = match self.run_git_inner(&args, &parent, true, self.timeouts.sync, cancel) {
            Ok(result) => result,
            Err(error) => {
                if staging.exists() {
                    let _ = std::fs::remove_dir_all(&staging);
                }
                return Err(error);
            }
        };
        let output = join_output(&[&result.stdout, &result.stderr]);
        if !result.success() {
            if staging.exists() {
                let _ = std::fs::remove_dir_all(&staging);
            }
            return Err(command_failure(&args, &result.as_exec()));
        }
        if dest.exists() {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(GitError::new(
                "already-exists",
                format!("目标目录已存在：{}", dest.display()),
            ));
        }
        if let Err(error) = std::fs::rename(&staging, &dest) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(GitError::new("io", format!("无法移动克隆的仓库到目标目录：{error}")));
        }
        Ok(json!({
            "path": normalize_repo_path(&dest_text),
            "name": name,
            "url": url,
            "output": output,
        }))
    }

    fn op_create_repo(&self, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        let parent_raw = expand_local_path(param_str(params, "parent").unwrap_or(""));
        let parent = assert_cwd(parent_raw.trim())?;
        let parent_path = Path::new(&parent);
        if !parent_path.is_dir() {
            return Err(GitError::invalid(format!("本地路径不存在或不是文件夹：{parent}")));
        }
        let name = param_str(params, "name").unwrap_or("").trim().to_string();
        validate_repo_name(&name)?;
        let description = param_str(params, "description").unwrap_or("").trim().to_string();
        let readme = param_bool(params, "readme");
        let gitignore_id = param_str(params, "gitignore").unwrap_or("").trim().to_lowercase();
        let gitignore_body = if gitignore_id.is_empty() || gitignore_id == "none" {
            None
        } else {
            Some(repo_templates::gitignore_body(&gitignore_id).ok_or_else(|| {
                GitError::invalid(format!("未知的 .gitignore 模板：{gitignore_id}"))
            })?)
        };
        let license_id = param_str(params, "license").unwrap_or("").trim().to_lowercase();
        let license_label = if license_id.is_empty() || license_id == "none" {
            None
        } else {
            Some(repo_templates::license_label(&license_id).ok_or_else(|| {
                GitError::invalid(format!("未知的许可证：{license_id}"))
            })?)
        };
        let dest = parent_path.join(&name);
        if dest.exists() {
            return Err(GitError::new(
                "already-exists",
                format!("目标目录已存在：{}", dest.display()),
            ));
        }
        if let Err(error) = std::fs::create_dir(&dest) {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                return Err(GitError::new(
                    "already-exists",
                    format!("目标目录已存在：{}", dest.display()),
                ));
            }
            return Err(GitError::new("io", format!("无法创建目录：{error}")));
        }
        let dest_text = dest.to_string_lossy().to_string();
        let cleanup = |dest: &Path| {
            let _ = std::fs::remove_dir_all(dest);
        };
        let init = match self.run_git_inner(
            &["init".to_string(), "-q".to_string(), "-b".to_string(), "main".to_string()],
            &dest_text,
            true,
            WRITE_TIMEOUT,
            cancel.clone(),
        ) {
            Ok(result) => result,
            Err(error) => {
                cleanup(&dest);
                return Err(error);
            }
        };
        if !init.success() {
            let error = command_failure(
                &["init".into(), "-q".into(), "-b".into(), "main".into()],
                &init.as_exec(),
            );
            cleanup(&dest);
            return Err(error);
        }

        let git_name = self
            .run_allow(&["config", "--get", "user.name"], &dest_text, READ_TIMEOUT, cancel.clone())
            .ok()
            .filter(|r| r.success())
            .map(|r| r.stdout.trim().to_string())
            .unwrap_or_default();
        let git_email = self
            .run_allow(&["config", "--get", "user.email"], &dest_text, READ_TIMEOUT, cancel.clone())
            .ok()
            .filter(|r| r.success())
            .map(|r| r.stdout.trim().to_string())
            .unwrap_or_default();
        let env_user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        let holder = if git_name.trim().is_empty() { env_user } else { git_name.clone() };

        if readme {
            let mut content = format!("# {name}\n");
            if !description.is_empty() {
                content.push_str(&format!("\n{description}\n"));
            }
            if let Some(label) = license_label {
                content.push_str(&format!("\n## License\n\n{label} — see [LICENSE](LICENSE).\n"));
            }
            if let Err(error) = std::fs::write(dest.join("README.md"), content) {
                cleanup(&dest);
                return Err(GitError::new("io", format!("无法写入 README.md：{error}")));
            }
        }
        if let Some(body) = gitignore_body {
            if let Err(error) = std::fs::write(dest.join(".gitignore"), body) {
                cleanup(&dest);
                return Err(GitError::new("io", format!("无法写入 .gitignore：{error}")));
            }
        }
        if license_label.is_some() {
            if let Some(text) = repo_templates::license_text(&license_id, current_year(), &holder) {
                if let Err(error) = std::fs::write(dest.join("LICENSE"), text) {
                    cleanup(&dest);
                    return Err(GitError::new("io", format!("无法写入 LICENSE：{error}")));
                }
            }
        }

        let mut committed = false;
        let mut commit_skipped: Option<&str> = None;
        if readme {
            if git_name.trim().is_empty() || git_email.trim().is_empty() {
                commit_skipped = Some("identity");
            } else {
                let added = self.run_allow(&["add", "-A"], &dest_text, WRITE_TIMEOUT, cancel.clone());
                let add_ok = added.map(|r| r.success()).unwrap_or(false);
                let commit_ok = if add_ok {
                    self.run_allow(
                        &["commit", "-q", "-m", "Initial commit"],
                        &dest_text,
                        WRITE_TIMEOUT,
                        cancel.clone(),
                    )
                    .map(|r| r.success())
                    .unwrap_or(false)
                } else {
                    false
                };
                if commit_ok {
                    committed = true;
                } else {
                    commit_skipped = Some("failed");
                }
            }
        }

        Ok(json!({
            "path": normalize_repo_path(&dest_text),
            "name": name,
            "committed": committed,
            "commitSkipped": commit_skipped,
            "gitignore": gitignore_id,
            "license": license_label.unwrap_or(""),
        }))
    }

    // ------------------------------------------------------------------
    // Dispatch
    // ------------------------------------------------------------------

    fn repo_lock(&self, key: &str) -> Arc<Mutex<()>> {
        let mut guard = self.repo_locks.lock().unwrap();
        guard.entry(key.to_string()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn dispatch(&self, op: &str, params: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, GitError> {
        match op {
            "overview" => self.op_overview(params, cancel),
            "snapshot" => self.op_snapshot(params, cancel),
            "graph" => self.op_graph(params, cancel),
            "commitInfo" => self.op_commit_info(params, cancel),
            "diff" => self.op_diff(params, cancel),
            "stage" => self.op_stage(params, cancel),
            "unstage" => self.op_unstage(params, cancel),
            "discard" => self.op_discard(params, cancel),
            "switchBranch" => self.op_switch_branch(params, cancel),
            "createBranch" => self.op_create_branch(params, cancel),
            "deleteBranch" => self.op_delete_branch(params, cancel),
            "commit" => self.op_commit(params, cancel),
            "fetch" => self.op_fetch(params, cancel),
            "pull" | "push" | "sync" => self.op_sync(op, params, cancel),
            "stashPush" => self.op_stash_push(params, cancel),
            "stashPop" => self.op_stash_pop(params, cancel),
            "stashDrop" => self.op_stash_drop(params, cancel),
            "setCommitPrompt" => self.op_set_commit_prompt(params, cancel),
            "aiCommit" => self.op_ai_commit(params, cancel),
            "models" => self.op_models(params),
            "conflictInfo" => self.op_conflict_info(params, cancel),
            "aiResolve" => self.op_ai_resolve(params, cancel),
            "applyResolution" => self.op_apply_resolution(params, cancel),
            "takeSide" => self.op_take_side(params, cancel),
            "markResolved" => self.op_mark_resolved(params, cancel),
            "abortOperation" => self.op_abort_operation(params, cancel),
            "continueOperation" => self.op_continue_operation(params, cancel),
            "githubRepos" => self.op_github_repos(params, cancel),
            "cloneRepo" => self.op_clone_repo(params, cancel),
            "createRepo" => self.op_create_repo(params, cancel),
            _ => Err(GitError::invalid(format!("未知操作：{op}"))),
        }
    }

    /// Dispatch one RPC request. Mirrors the DSH host's `handle(op, params)`.
    pub fn handle(self: &Arc<Self>, op: &str, params: Value) -> Result<Value, GitError> {
        if !OPS.contains(&op) {
            return Err(GitError::invalid(format!("未知操作：{op}")));
        }
        if !params.is_object() {
            return Err(GitError::invalid("参数必须是 JSON 对象"));
        }
        if matches!(op, "sync" | "push" | "pull") && param_bool(&params, "background") {
            return self.start_background(op, &params);
        }
        let timeout = match op {
            "sync" | "pull" | "push" | "cloneRepo" => self.timeouts.sync,
            "fetch" | "githubRepos" => self.timeouts.network,
            "aiCommit" => self.timeouts.ai,
            "aiResolve" => self.timeouts.resolve_ai,
            "stage" | "unstage" | "discard" | "commit" | "switchBranch" | "createBranch"
            | "deleteBranch" | "stashPush" | "stashPop" | "stashDrop" | "applyResolution"
            | "takeSide" | "markResolved" | "abortOperation" | "continueOperation"
            | "setCommitPrompt" | "createRepo" => self.timeouts.write,
            _ => self.timeouts.read,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        {
            let cancel = cancel.clone();
            let done = done.clone();
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                while !done.load(Ordering::SeqCst) {
                    if started.elapsed() > Duration::from_millis(timeout) {
                        cancel.store(true, Ordering::SeqCst);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
        }
        let execute = || -> Result<Value, GitError> {
            let task = || -> Result<Value, GitError> {
                match self.dispatch(op, &params, Some(cancel.clone())) {
                    Ok(v) => Ok(v),
                    Err(mut error) => {
                        if error.code != "invalid-params" && !matches!(error.code.as_str(), "conflict" | "nothing-to-commit" | "not-a-repo" | "ai-unavailable" | "ai-truncated" | "locked" | "no-remote" | "dirty" | "detached" | "cwd-unavailable") {
                            if lock_error_pattern(&format!("{}\n{}\n{}", error.stderr, error.stdout, error.message)) {
                                error.code = "locked".into();
                                error.message = "仓库正在被另一个 git 进程使用（index.lock），请关闭它或稍后再试（已自动等待并重试）".into();
                                return Err(error);
                            }
                        }
                        if error.code == "timeout" {
                            return Err(GitError::new(
                                "timeout",
                                format!("git {op} 超时（{timeout}ms）或被取消"),
                            ));
                        }
                        Err(error)
                    }
                }
            };
            if LOCK_RETRY_OPS.contains(&op) {
                let mut attempt = 0;
                loop {
                    attempt += 1;
                    match task() {
                        Ok(v) => return Ok(v),
                        Err(error) => {
                            let text = format!("{}\n{}\n{}", error.stderr, error.stdout, error.message);
                            if attempt >= 4 || cancel.load(Ordering::SeqCst) || !lock_error_pattern(&text) {
                                return Err(error);
                            }
                            std::thread::sleep(Duration::from_millis(300 * attempt as u64));
                        }
                    }
                }
            } else {
                task()
            }
        };
        let result = if LOCKED_OPS.contains(&op) {
            if let Some(cwd) = param_str(&params, "cwd") {
                if Path::new(cwd).is_absolute() {
                    let (root, _) = self.repo_root(cwd, None)?;
                    let key = root.unwrap_or_else(|| format!("path:{cwd}"));
                    let lock = self.repo_lock(&key);
                    let _guard = lock.lock().unwrap();
                    execute()
                } else {
                    execute()
                }
            } else {
                execute()
            }
        } else {
            execute()
        };
        done.store(true, Ordering::SeqCst);
        let result = result?;
        // Convert snake_case keys from Rust structs into camelCase for old clients.
        Ok(normalize_json(result))
    }
}

// ---------------------------------------------------------------------------
// Repository onboarding helpers
// ---------------------------------------------------------------------------

fn github_token_from_env() -> Option<String> {
    for key in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim().to_string();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn run_capture_with_timeout(mut command: Command, input: Option<&str>, timeout: Duration) -> Option<std::process::Output> {
    command
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_console_window(&mut command);
    let mut child = command.spawn().ok()?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let _ = stdin.write_all(text.as_bytes());
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) => {
                if started.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return None,
        }
    }
}

fn github_token_from_gh() -> Option<String> {
    let mut command = Command::new("gh");
    command
        .args(["auth", "token"])
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1");
    let output = run_capture_with_timeout(command, None, Duration::from_secs(5))?;
    if !output.status.success() {
        return None;
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if token.is_empty() { None } else { Some(token) }
}

fn github_token_from_git_credential() -> Option<String> {
    let mut command = Command::new("git");
    command
        .args(["credential", "fill"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "true")
        .env("SSH_ASKPASS", "true");
    let output = run_capture_with_timeout(command, Some("protocol=https\nhost=github.com\n\n"), Duration::from_secs(5))?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut username = String::new();
    let mut password = String::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("username=") {
            username = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("password=") {
            password = value.trim().to_string();
        }
    }
    if username.is_empty() || password.is_empty() {
        None
    } else {
        Some(password)
    }
}

fn github_agent() -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new().timeout(Duration::from_secs(20));
    let proxy = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(proxy) = proxy {
        if let Ok(proxy) = ureq::Proxy::new(&proxy) {
            builder = builder.proxy(proxy);
        }
    }
    builder.build()
}

/// Convert the GitHub `/user/repos` JSON body into the UI's repository list shape.
pub fn map_github_repos(body: &str) -> Result<Value, GitError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|e| GitError::new("network", format!("GitHub 响应不是有效 JSON：{e}")))?;
    let items = value
        .as_array()
        .ok_or_else(|| GitError::new("network", "GitHub 响应格式异常"))?;
    let mut repos = Vec::new();
    for item in items {
        let full_name = item.get("full_name").and_then(|v| v.as_str()).unwrap_or("");
        let clone_url = item.get("clone_url").and_then(|v| v.as_str()).unwrap_or("");
        if full_name.is_empty() || clone_url.is_empty() {
            continue;
        }
        repos.push(json!({
            "fullName": full_name,
            "cloneUrl": clone_url,
            "sshUrl": item.get("ssh_url").and_then(|v| v.as_str()).unwrap_or(""),
            "private": item.get("private").and_then(|v| v.as_bool()).unwrap_or(false),
            "archived": item.get("archived").and_then(|v| v.as_bool()).unwrap_or(false),
            "description": item.get("description").and_then(|v| v.as_str()).unwrap_or(""),
            "defaultBranch": item.get("default_branch").and_then(|v| v.as_str()).unwrap_or(""),
        }));
    }
    Ok(json!({ "repos": repos }))
}

fn current_year() -> i32 {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds / 86_400;
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (year + if month <= 2 { 1 } else { 0 }) as i32
}

fn expand_local_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let home = || {
        std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_default()
    };
    if trimmed == "~" {
        return home();
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        let home = home();
        if !home.is_empty() {
            return Path::new(&home).join(rest).to_string_lossy().to_string();
        }
    }
    trimmed.to_string()
}

fn normalize_clone_url(raw: &str) -> Result<String, GitError> {
    let url = raw.trim();
    if url.is_empty() {
        return Err(GitError::invalid("请输入仓库地址"));
    }
    if url.len() > 2048 {
        return Err(GitError::invalid("仓库地址过长"));
    }
    if url.starts_with('-') || url.contains('\0') || url.chars().any(|c| c.is_control()) {
        return Err(GitError::invalid(format!("仓库地址非法：{url}")));
    }
    if Path::new(url).is_absolute() {
        return Ok(url.to_string());
    }
    if url.chars().any(|c| c.is_whitespace()) {
        return Err(GitError::invalid(format!("仓库地址非法：{url}")));
    }
    let lower = url.to_lowercase();
    if lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("ssh://")
        || lower.starts_with("git://")
        || lower.starts_with("file://")
        || lower.starts_with("git@")
    {
        return Ok(url.to_string());
    }
    let shorthand = Regex::new(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$").unwrap();
    if shorthand.is_match(url) && !url.contains("..") {
        let repo = url.trim_end_matches(".git");
        return Ok(format!("https://github.com/{repo}.git"));
    }
    Err(GitError::invalid(format!("仓库地址格式无法识别：{url}")))
}

fn repo_name_from_url(url: &str) -> Result<String, GitError> {
    let trimmed = url.trim_end_matches(['/', '\\']);
    let tail = trimmed.rsplit(['/', '\\', ':']).next().unwrap_or("");
    let name = tail.strip_suffix(".git").unwrap_or(tail);
    validate_repo_name(name)
}

fn validate_repo_name(name: &str) -> Result<String, GitError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(GitError::invalid("仓库名称不能为空"));
    }
    if name.len() > 128
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.chars().any(|c| c == '/' || c == '\\' || c == ':' || c.is_control() || c == '\0')
    {
        return Err(GitError::invalid(format!("仓库名称非法：{name}")));
    }
    Ok(name.to_string())
}

/// Rune-facing convenience: convert internal snake_case keys to camelCase.
pub fn normalize_json(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(camel_case(&k), normalize_json(v));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(normalize_json).collect()),
        other => other,
    }
}

pub fn camel_case(key: &str) -> String {
    if !key.contains('_') {
        return key.to_string();
    }
    let mut out = String::new();
    let mut upper = false;
    for ch in key.chars() {
        if ch == '_' {
            upper = true;
        } else if upper {
            out.extend(ch.to_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Convenience for the UI: append a repository after resolving its root.
pub fn canonical_repo(path: &str) -> String {
    path.trim().trim_end_matches(['/', '\\']).to_string()
}

