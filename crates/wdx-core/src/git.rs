//! Git plumbing: child-process environment, errors, path/ref validation and pure parsers.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub stderr: String,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl GitError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            stderr: String::new(),
            stdout: String::new(),
            exit_code: None,
            data: None,
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid-params", message)
    }
    pub fn with_output(mut self, code: Option<i32>, stdout: String, stderr: String) -> Self {
        self.code = if self.code == "git-failed" { self.code.clone() } else { self.code };
        self.exit_code = code;
        self.stdout = stdout;
        self.stderr = stderr;
        self
    }
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
    pub fn display(&self) -> String {
        self.message.clone()
    }
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for GitError {}

#[derive(Debug, Clone, Default)]
pub struct ExecResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl ExecResult {
    pub fn ok(code: i32, stdout: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self { code: Some(code), stdout: stdout.into(), stderr: stderr.into() }
    }
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

pub fn brief(text: &str, max: usize) -> String {
    let value = text.trim();
    if value.chars().count() <= max {
        value.to_string()
    } else {
        let mut out: String = value.chars().take(max).collect();
        out.push('…');
        out
    }
}

pub fn command_failure(args: &[String], result: &ExecResult) -> GitError {
    let detail = [result.stderr.as_str(), result.stdout.as_str()]
        .iter()
        .filter(|v| !v.trim().is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    let shown = if detail.trim().is_empty() { "无输出".to_string() } else { brief(&detail, 2400) };
    GitError {
        code: "git-failed".into(),
        message: format!("git {} 失败：{}", args.join(" "), shown),
        stderr: result.stderr.clone(),
        stdout: result.stdout.clone(),
        exit_code: result.code,
        data: None,
    }
}

pub fn join_output(values: &[&str]) -> String {
    values
        .iter()
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Build the environment handed to git subprocesses.
pub fn clean_git_env(source: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = source
        .iter()
        .filter(|(k, _)| {
            !(k.as_str() == "GIT_CONFIG_COUNT"
                || k.starts_with("GIT_CONFIG_KEY_")
                || k.starts_with("GIT_CONFIG_VALUE_"))
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    env.retain(|(k, _)| {
        k != "GIT_TERMINAL_PROMPT"
            && k != "GIT_PAGER"
            && k != "GIT_OPTIONAL_LOCKS"
            && k != "GIT_EDITOR"
            && k != "GIT_MERGE_AUTOEDIT"
            && k != "LC_ALL"
            && k != "LANG"
            && k != "GIT_TERMINAL_PROMPT"
    });
    for (k, v) in [
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_PAGER", "cat"),
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_EDITOR", "true"),
        ("GIT_MERGE_AUTOEDIT", "no"),
        ("LC_ALL", "C"),
        ("LANG", "C"),
    ] {
        env.push((k.to_string(), v.to_string()));
    }
    env
}

pub fn process_env() -> HashMap<String, String> {
    std::env::vars().collect()
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct ProxyConfig {
    pub http: ProxySide,
    pub https: ProxySide,
    pub socks: ProxySide,
    pub exceptions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct ProxySide {
    pub enabled: bool,
    pub host: String,
    pub port: String,
}

pub fn parse_scutil_proxy(text: &str) -> ProxyConfig {
    let mut values: HashMap<String, String> = HashMap::new();
    let mut exceptions = Vec::new();
    let mut in_exceptions = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("ExceptionsList") && line.contains(':') {
            in_exceptions = true;
            continue;
        }
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, item)) = line.split_once(':') {
                let item = item.trim();
                if !item.is_empty() && item.chars().all(|c| !c.is_whitespace()) {
                    exceptions.push(item.to_string());
                }
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic()) {
                values.insert(key.to_string(), v.trim().to_string());
            }
        }
    }
    let group = |prefix: &str| ProxySide {
        enabled: values.get(&format!("{prefix}Enable")).map(|v| v == "1").unwrap_or(false),
        host: values.get(&format!("{prefix}Proxy")).cloned().unwrap_or_default(),
        port: values.get(&format!("{prefix}Port")).cloned().unwrap_or_default(),
    };
    ProxyConfig {
        http: group("HTTP"),
        https: group("HTTPS"),
        socks: group("SOCKS"),
        exceptions,
    }
}

fn normalize_proxy_exception(raw: &str) -> String {
    let value = raw.trim();
    if value.is_empty() {
        return String::new();
    }
    if let Some(rest) = value.strip_prefix("*.") {
        return format!(".{rest}");
    }
    if let Some(rest) = value.strip_prefix('*') {
        return rest.to_string();
    }
    if let Some(prefix) = value.strip_suffix(".*") {
        return match prefix {
            "127" => "127.0.0.1".to_string(),
            "10" => "10.0.0.0/8".to_string(),
            "192.168" => "192.168.0.0/16".to_string(),
            p if p.starts_with("172.")
                && p[4..].split('.').all(|part| part.parse::<u8>().is_ok())
                && (16..=31).contains(&p[4..].split('.').next().unwrap_or("0").parse::<u8>().unwrap_or(0)) =>
            {
                "172.16.0.0/12".to_string()
            }
            _ => String::new(),
        };
    }
    if value.contains('*') {
        return String::new();
    }
    value.to_string()
}

fn merge_no_proxy(existing: &str, exceptions: &[String]) -> String {
    let mut values: Vec<String> = Vec::new();
    let mut push = |value: &str| {
        let trimmed = value.trim();
        if !trimmed.is_empty() && !values.iter().any(|v| v == trimmed) {
            values.push(trimmed.to_string());
        }
    };
    for item in existing.split(',') {
        push(item);
    }
    for item in ["localhost", "127.0.0.1", "::1", ".local"] {
        push(item);
    }
    for item in exceptions {
        push(&normalize_proxy_exception(item));
    }
    values.join(",")
}

pub fn proxy_env_from_scutil(text: &str, source: &HashMap<String, String>) -> HashMap<String, String> {
    let has = |keys: &[&str]| keys.iter().any(|k| source.get(*k).map(|v| !v.is_empty()).unwrap_or(false));
    if has(&["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]) {
        return HashMap::new();
    }
    let no_proxy = source.get("NO_PROXY").or_else(|| source.get("no_proxy")).cloned().unwrap_or_default();
    if no_proxy.split(',').any(|item| item.trim() == "*") {
        return HashMap::new();
    }
    let config = parse_scutil_proxy(text);
    let mut result = HashMap::new();
    let http = if config.http.enabled && !config.http.host.is_empty() && !config.http.port.is_empty() {
        format!("http://{}:{}", config.http.host, config.http.port)
    } else {
        String::new()
    };
    let https = if config.https.enabled && !config.https.host.is_empty() && !config.https.port.is_empty() {
        format!("http://{}:{}", config.https.host, config.https.port)
    } else {
        String::new()
    };
    if !https.is_empty() {
        result.insert("HTTPS_PROXY".into(), https.clone());
        result.insert("https_proxy".into(), https.clone());
    }
    if !http.is_empty() {
        result.insert("HTTP_PROXY".into(), http.clone());
        result.insert("http_proxy".into(), http.clone());
    }
    if https.is_empty()
        && http.is_empty()
        && config.socks.enabled
        && !config.socks.host.is_empty()
        && !config.socks.port.is_empty()
    {
        let socks = format!("socks5://{}:{}", config.socks.host, config.socks.port);
        result.insert("ALL_PROXY".into(), socks.clone());
        result.insert("all_proxy".into(), socks);
    }
    if result.is_empty() {
        return result;
    }
    let merged = merge_no_proxy(&no_proxy, &config.exceptions);
    if !merged.is_empty() {
        result.insert("NO_PROXY".into(), merged.clone());
        result.insert("no_proxy".into(), merged);
    }
    result
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn is_absolute_path(value: &str) -> bool {
    Path::new(value).is_absolute() || value.starts_with('/') || value.starts_with('\\')
}

pub fn assert_cwd(value: &str) -> Result<String, GitError> {
    if value.trim().is_empty() {
        return Err(GitError::invalid("缺少 cwd 参数"));
    }
    if !is_absolute_path(value) {
        return Err(GitError::invalid(format!("cwd 必须是绝对路径：{value}")));
    }
    if value.contains('\0') {
        return Err(GitError::invalid("cwd 含非法字符"));
    }
    Ok(value.to_string())
}

pub fn assert_paths(paths: &[String]) -> Result<Vec<String>, GitError> {
    if paths.is_empty() {
        return Err(GitError::invalid("paths 不能为空"));
    }
    let mut out = Vec::new();
    for path in paths {
        if path.is_empty() || path.contains('\0') {
            return Err(GitError::invalid("paths 含非法条目"));
        }
        if is_absolute_path(path) {
            return Err(GitError::invalid(format!("path 必须是仓库内相对路径：{path}")));
        }
        let segments: Vec<&str> = path
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect();
        if segments.contains(&"..") {
            return Err(GitError::invalid(format!("path 不能包含 ..：{path}")));
        }
        if segments.is_empty() {
            return Err(GitError::invalid("path 非法"));
        }
        out.push(segments.join("/"));
    }
    Ok(out)
}

pub fn assert_rel_path(value: &str) -> Result<String, GitError> {
    Ok(assert_paths(&[value.to_string()])?.remove(0))
}

pub fn assert_ref(value: &str, label: &str) -> Result<String, GitError> {
    if value.trim().is_empty() {
        return Err(GitError::invalid(format!("缺少 {label} 参数")));
    }
    if value.starts_with('-') || value.contains('\0') || value.contains(' ') {
        return Err(GitError::invalid(format!("{label} 非法：{value}")));
    }
    let re = Regex::new(r"^[\p{L}\p{N}._/-]+$").unwrap();
    if !re.is_match(value) {
        return Err(GitError::invalid(format!("{label} 含非法字符：{value}")));
    }
    Ok(value.to_string())
}

pub fn assert_hash(value: &str) -> Result<String, GitError> {
    let re = Regex::new(r"^[0-9a-f]{4,40}$").unwrap();
    if !re.is_match(value) {
        return Err(GitError::invalid(format!("hash 非法：{value}")));
    }
    Ok(value.to_string())
}

// ---------------------------------------------------------------------------
// Status parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StatusBranch {
    pub oid: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: i64,
    pub behind: i64,
    pub initial: bool,
    pub detached: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusEntry {
    pub path: String,
    pub status: String,
    pub x: String,
    pub y: String,
    #[serde(default)]
    pub old_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StatusChanges {
    pub staged: Vec<StatusEntry>,
    pub unstaged: Vec<StatusEntry>,
    pub untracked: Vec<StatusEntry>,
    pub conflicted: Vec<StatusEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedStatus {
    pub branch: StatusBranch,
    pub entries: Vec<RawStatusEntry>,
    pub changes: StatusChanges,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawStatusEntry {
    pub kind: String,
    pub path: String,
    pub old_path: Option<String>,
    pub x: String,
    pub y: String,
}

pub fn parse_status_v2(raw: &str) -> ParsedStatus {
    let records: Vec<&str> = raw.split('\0').collect();
    let mut branch = StatusBranch::default();
    let mut entries = Vec::new();
    let mut index = 0usize;
    while index < records.len() {
        let record = records[index];
        index += 1;
        if record.is_empty() {
            continue;
        }
        if let Some(body) = record.strip_prefix("# ") {
            if let Some(value) = body.strip_prefix("branch.oid ") {
                let value = value.trim();
                branch.initial = value == "(initial)";
                branch.oid = if branch.initial { None } else { Some(value.to_string()) };
            } else if let Some(value) = body.strip_prefix("branch.head ") {
                let value = value.trim();
                branch.detached = value == "(detached)";
                branch.head = if branch.detached { None } else { Some(value.to_string()) };
            } else if let Some(value) = body.strip_prefix("branch.upstream ") {
                let value = value.trim();
                branch.upstream = if value.is_empty() { None } else { Some(value.to_string()) };
            } else if let Some(body) = body.strip_prefix("branch.ab ") {
                let re = Regex::new(r"\+(\d+)\s+-(\d+)").unwrap();
                if let Some(c) = re.captures(body) {
                    branch.ahead = c[1].parse().unwrap_or(0);
                    branch.behind = c[2].parse().unwrap_or(0);
                }
            }
            continue;
        }
        if let Some(path) = record.strip_prefix("? ") {
            entries.push(RawStatusEntry {
                kind: "untracked".into(),
                path: path.to_string(),
                old_path: None,
                x: "?".into(),
                y: "?".into(),
            });
            continue;
        }
        if record.starts_with("! ") {
            continue;
        }
        if let Some(rest) = record.strip_prefix("1 ") {
            if let Some((xy, path)) = split_status_record(rest, 6) {
                entries.push(RawStatusEntry {
                    kind: "ordinary".into(),
                    path: path.to_string(),
                    old_path: None,
                    x: xy.chars().next().unwrap_or('.').to_string(),
                    y: xy.chars().nth(1).unwrap_or('.').to_string(),
                });
            }
            continue;
        }
        if let Some(rest) = record.strip_prefix("2 ") {
            if let Some((xy, path)) = split_status_record(rest, 7) {
                let old_path = records.get(index).map(|s| s.to_string());
                index += 1;
                entries.push(RawStatusEntry {
                    kind: "renamed".into(),
                    path: path.to_string(),
                    old_path,
                    x: xy.chars().next().unwrap_or('.').to_string(),
                    y: xy.chars().nth(1).unwrap_or('.').to_string(),
                });
            }
            continue;
        }
        if let Some(rest) = record.strip_prefix("u ") {
            if let Some((xy, path)) = split_status_record(rest, 8) {
                entries.push(RawStatusEntry {
                    kind: "conflict".into(),
                    path: path.to_string(),
                    old_path: None,
                    x: xy.chars().next().unwrap_or('.').to_string(),
                    y: xy.chars().nth(1).unwrap_or('.').to_string(),
                });
            }
        }
    }
    let changes = classify_entries(&entries);
    ParsedStatus { branch, entries, changes }
}

/// Split a porcelain v2 record after the kind: `XY <n fields> <path>`.
fn split_status_record<'a>(rest: &'a str, n_fields: usize) -> Option<(&'a str, &'a str)> {
    let mut iter = rest.splitn(n_fields + 2, ' ');
    let xy = iter.next()?;
    for _ in 0..n_fields {
        iter.next()?;
    }
    let path = iter.next().unwrap_or("");
    if xy.chars().count() != 2 || path.is_empty() {
        return None;
    }
    Some((xy, path))
}

pub fn classify_entries(entries: &[RawStatusEntry]) -> StatusChanges {
    let mut changes = StatusChanges::default();
    for entry in entries {
        if entry.kind == "conflict" {
            changes.conflicted.push(StatusEntry {
                path: entry.path.clone(),
                status: format!("{}{}", entry.x, entry.y),
                x: entry.x.clone(),
                y: entry.y.clone(),
                old_path: entry.old_path.clone(),
            });
            continue;
        }
        if entry.kind == "untracked" {
            changes.untracked.push(StatusEntry {
                path: entry.path.clone(),
                status: "?".into(),
                x: "?".into(),
                y: "?".into(),
                old_path: None,
            });
            continue;
        }
        if entry.x != "." {
            changes.staged.push(StatusEntry {
                path: entry.path.clone(),
                status: entry.x.clone(),
                x: entry.x.clone(),
                y: entry.y.clone(),
                old_path: entry.old_path.clone(),
            });
        }
        if entry.y != "." {
            changes.unstaged.push(StatusEntry {
                path: entry.path.clone(),
                status: entry.y.clone(),
                x: entry.x.clone(),
                y: entry.y.clone(),
                old_path: entry.old_path.clone(),
            });
        }
    }
    changes
}

// ---------------------------------------------------------------------------
// Branches, remotes, stashes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    pub name: String,
    pub kind: String,
    pub current: bool,
    pub upstream: Option<String>,
    pub ahead: i64,
    pub behind: i64,
    pub gone: bool,
    pub commit: String,
    pub subject: String,
    pub date: String,
}

pub fn parse_track(track: &str) -> (i64, i64, bool) {
    let re_ahead = Regex::new(r"ahead (\d+)").unwrap();
    let re_behind = Regex::new(r"behind (\d+)").unwrap();
    let ahead = re_ahead.captures(track).and_then(|c| c[1].parse().ok()).unwrap_or(0);
    let behind = re_behind.captures(track).and_then(|c| c[1].parse().ok()).unwrap_or(0);
    (ahead, behind, track.contains("gone"))
}

pub fn parse_branches(raw: &str) -> Vec<Branch> {
    let mut branches = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\0').collect();
        if fields.len() < 7 {
            continue;
        }
        let (refname, name, commit, upstream, track, date) =
            (fields[0], fields[1], fields[2], fields[3], fields[4], fields[5]);
        if refname.is_empty() || name.is_empty() {
            continue;
        }
        let kind = if refname.starts_with("refs/heads/") {
            "local"
        } else if refname.starts_with("refs/remotes/") {
            "remote"
        } else {
            continue;
        };
        if kind == "remote" && (name.ends_with("/HEAD") || !name.contains('/')) {
            continue;
        }
        let (ahead, behind, gone) = parse_track(track);
        let subject = fields[6..].join("\0");
        branches.push(Branch {
            name: name.to_string(),
            kind: kind.to_string(),
            current: false,
            upstream: if upstream.is_empty() { None } else { Some(upstream.to_string()) },
            ahead,
            behind,
            gone,
            commit: commit.to_string(),
            subject: subject.trim().to_string(),
            date: date.to_string(),
        });
    }
    branches
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Remote {
    pub name: String,
    pub url: String,
}

pub fn parse_remotes(raw: &str) -> Vec<Remote> {
    let re = Regex::new(r"^(\S+)\s+(\S+)\s+\((fetch|push)\)$").unwrap();
    let mut seen: Vec<(String, String)> = Vec::new();
    for line in raw.lines() {
        if let Some(c) = re.captures(line.trim()) {
            let name = c[1].to_string();
            if !seen.iter().any(|(n, _)| n == &name) {
                seen.push((name, c[2].to_string()));
            }
        }
    }
    seen.into_iter().map(|(name, url)| Remote { name, url }).collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stash {
    pub index: u32,
    pub message: String,
}

pub fn parse_stashes(raw: &str) -> Vec<Stash> {
    let re = Regex::new(r"^stash@\{(\d+)\}$").unwrap();
    let mut stashes = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, '\0');
        let reference = parts.next().unwrap_or("").trim();
        let message = parts.next().unwrap_or("").trim();
        if let Some(c) = re.captures(reference) {
            if let Ok(index) = c[1].parse::<u32>() {
                stashes.push(Stash { index, message: message.to_string() });
            }
        }
    }
    stashes
}

// ---------------------------------------------------------------------------
// Graph
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphTrail {
    pub from: usize,
    pub to: usize,
    pub color: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphJoin {
    pub from: usize,
    pub to: usize,
    pub color: usize,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphCommit {
    pub full: String,
    pub short: String,
    pub author: String,
    pub date: String,
    pub refs: Vec<String>,
    pub subject: String,
    pub lane: usize,
    pub color: usize,
    pub from_above: bool,
    /// First parent stays in the same lane, so the vertical line continues below the node.
    #[serde(default)]
    pub to_below: bool,
    pub width: usize,
    pub trails: Vec<GraphTrail>,
    pub joins: Vec<GraphJoin>,
}

pub const GRAPH_COLORS: usize = 8;

#[derive(Debug, Clone)]
struct RawCommit {
    full: String,
    short: String,
    parents: Vec<String>,
    author: String,
    date: String,
    refs: Vec<String>,
    subject: String,
}

#[derive(Debug, Clone)]
struct Slot {
    hash: String,
    color: usize,
}

fn pick_lane_color(slots: &[Option<Slot>]) -> usize {
    let mut counts = [0usize; GRAPH_COLORS];
    for slot in slots.iter().flatten() {
        if slot.color < GRAPH_COLORS {
            counts[slot.color] += 1;
        }
    }
    let mut best = 0;
    for color in 1..GRAPH_COLORS {
        if counts[color] < counts[best] {
            best = color;
        }
    }
    best
}

fn find_lane(slots: &[Option<Slot>], around: usize) -> Option<usize> {
    for offset in 1..=slots.len() + 1 {
        let right = around + offset;
        if right >= slots.len() {
            break;
        }
        if slots[right].is_none() {
            return Some(right);
        }
        if offset <= around {
            let left = around - offset;
            if slots[left].is_none() {
                return Some(left);
            }
        }
    }
    None
}

pub fn parse_graph(raw: &str) -> Vec<GraphCommit> {
    let re_ref_head = Regex::new(r"^[^/\s]+/HEAD(?:\s|$)").unwrap();
    let full_re = Regex::new(r"^[0-9a-f]{40}$").unwrap();
    let mut commits = Vec::new();
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\x1f').collect();
        if fields.len() < 7 {
            continue;
        }
        let full = fields[0];
        if !full_re.is_match(full) {
            continue;
        }
        let parents = if fields[1].is_empty() {
            Vec::new()
        } else {
            fields[1].split(' ').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect()
        };
        let refs = if fields[5].is_empty() {
            Vec::new()
        } else {
            fields[5]
                .split(',')
                .map(|r| r.trim())
                .filter(|r| !r.is_empty() && !re_ref_head.is_match(r))
                .map(|r| r.to_string())
                .collect()
        };
        commits.push(RawCommit {
            full: full.to_string(),
            short: if fields[2].is_empty() { full[..7.min(full.len())].to_string() } else { fields[2].to_string() },
            parents,
            author: fields[3].to_string(),
            date: fields[4].to_string(),
            refs,
            subject: fields[6..].join("\x1f"),
        });
    }
    decorate_graph(&commits)
}

fn decorate_graph(commits: &[RawCommit]) -> Vec<GraphCommit> {
    let mut slots: Vec<Option<Slot>> = Vec::new();
    let mut rows = Vec::new();
    for commit in commits {
        let found_node = slots.iter().position(|slot| slot.as_ref().map(|s| s.hash == commit.full).unwrap_or(false));
        let node_from_above = found_node.is_some();
        let node = match found_node {
            Some(n) => n,
            None => {
                let n = slots.iter().position(|s| s.is_none()).unwrap_or_else(|| {
                    slots.push(None);
                    slots.len() - 1
                });
                let color = pick_lane_color(&slots);
                slots[n] = Some(Slot { hash: commit.full.clone(), color });
                n
            }
        };
        let node_color = slots[node].as_ref().map(|s| s.color).unwrap_or(0);
        let mut trails = Vec::new();
        let mut joins = Vec::new();
        for lane in 0..slots.len() {
            let slot = match &slots[lane] {
                Some(s) => s.clone(),
                None => continue,
            };
            if lane == node {
                continue;
            }
            if slot.hash == commit.full {
                joins.push(GraphJoin { from: lane, to: node, color: slot.color, kind: "converge".into() });
                slots[lane] = None;
            } else {
                trails.push(GraphTrail { from: lane, to: lane, color: slot.color });
            }
        }
        let mut to_below = false;
        if commit.parents.is_empty() {
            slots[node] = None;
        } else {
            for (parent_index, parent) in commit.parents.iter().enumerate() {
                let existing = slots.iter().position(|slot| {
                    slot.as_ref().map(|s| s.hash == *parent).unwrap_or(false)
                });
                if let Some(existing_lane) = existing {
                    if existing_lane != node {
                        if parent_index == 0 {
                            slots[node] = None;
                        }
                        let color = if parent_index == 0 {
                            node_color
                        } else {
                            slots[existing_lane].as_ref().map(|s| s.color).unwrap_or(node_color)
                        };
                        joins.push(GraphJoin {
                            from: node,
                            to: existing_lane,
                            color,
                            kind: if parent_index == 0 { "parent" } else { "branch" }.into(),
                        });
                        continue;
                    }
                }
                if parent_index == 0 {
                    slots[node] = Some(Slot { hash: parent.clone(), color: node_color });
                    to_below = true;
                } else {
                    let lane = match find_lane(&slots, node) {
                        Some(l) => l,
                        None => {
                            slots.push(None);
                            slots.len() - 1
                        }
                    };
                    let color = pick_lane_color(&slots);
                    slots[lane] = Some(Slot { hash: parent.clone(), color });
                    joins.push(GraphJoin { from: node, to: lane, color, kind: "branch".into() });
                }
            }
        }
        let mut width = node + 1;
        for trail in &trails {
            width = width.max(trail.from + 1);
        }
        for join in &joins {
            width = width.max(join.from + 1).max(join.to + 1);
        }
        for (lane, slot) in slots.iter().enumerate() {
            if slot.is_some() {
                width = width.max(lane + 1);
            }
        }
        rows.push(GraphCommit {
            full: commit.full.clone(),
            short: commit.short.clone(),
            author: commit.author.clone(),
            date: commit.date.clone(),
            refs: commit.refs.clone(),
            subject: commit.subject.clone(),
            lane: node,
            color: node_color,
            from_above: node_from_above,
            to_below,
            width,
            trails,
            joins,
        });
        while slots.last().map(|s| s.is_none()).unwrap_or(false) {
            slots.pop();
        }
    }
    rows
}

// ---------------------------------------------------------------------------
// Diff parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InlineFragment {
    pub text: String,
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline: Option<Vec<InlineFragment>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffHunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    pub path: String,
    pub old_path: String,
    pub status: String,
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<DiffHunk>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ParsedDiff {
    pub files: Vec<DiffFile>,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
}

pub fn unquote_git_path(value: &str) -> String {
    let mut path = value.trim().to_string();
    if path.len() >= 2 && path.starts_with('"') && path.ends_with('"') {
        let body: Vec<char> = path[1..path.len() - 1].chars().collect();
        let mut output = String::new();
        let mut i = 0;
        while i < body.len() {
            let ch = body[i];
            if ch != '\\' {
                output.push(ch);
                i += 1;
                continue;
            }
            i += 1;
            if i >= body.len() {
                break;
            }
            let next = body[i];
            i += 1;
            match next {
                't' => output.push('\t'),
                'n' => output.push('\n'),
                'r' => output.push('\r'),
                '"' | '\\' => output.push(next),
                '0'..='7' => {
                    let mut oct = String::new();
                    oct.push(next);
                    for _ in 0..2 {
                        if i < body.len() && ('0'..='7').contains(&body[i]) {
                            oct.push(body[i]);
                            i += 1;
                        }
                    }
                    if let Ok(code) = u32::from_str_radix(&oct, 8) {
                        if let Some(c) = char::from_u32(code) {
                            output.push(c);
                        }
                    }
                }
                other => output.push(other),
            }
        }
        return output;
    }
    if let Some(tab) = path.find('\t') {
        path.truncate(tab);
    }
    path
}

fn normalize_diff_path(value: &str) -> Option<String> {
    let mut path = value.trim().to_string();
    if path == "/dev/null" {
        return None;
    }
    if let Some(tab) = path.find('\t') {
        path.truncate(tab);
    }
    let mut path = unquote_git_path(&path);
    if path.starts_with("a/") || path.starts_with("b/") {
        path = path[2..].to_string();
    }
    if path.is_empty() {
        None
    } else {
        Some(path)
    }
}

fn split_diff_header(line: &str) -> (String, String) {
    let rest = line.strip_prefix("diff --git ").unwrap_or("");
    if let Some(sep) = rest.rfind(" b/") {
        let old = unquote_git_path(&rest[2..sep]);
        let new = unquote_git_path(&rest[sep + 3..]);
        (old, new)
    } else {
        (String::new(), String::new())
    }
}

pub fn diff_words(before: &str, after: &str) -> (Vec<InlineFragment>, Vec<InlineFragment>) {
    let left = tokenize(before);
    let right = tokenize(after);
    if left.is_empty() || right.is_empty() || left.len() + right.len() > 420 {
        return (
            vec![InlineFragment { text: left.concat(), changed: !left.is_empty() }],
            vec![InlineFragment { text: right.concat(), changed: !right.is_empty() }],
        );
    }
    let n = left.len();
    let m = right.len();
    let mut table = vec![vec![0u16; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[i][j] = if left[i] == right[j] {
                table[i + 1][j + 1] + 1
            } else {
                table[i + 1][j].max(table[i][j + 1])
            };
        }
    }
    let mut left_matched = HashSet::new();
    let mut right_matched = HashSet::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if left[i] == right[j] {
            left_matched.insert(i);
            right_matched.insert(j);
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let merge = |tokens: &[String], matched: &HashSet<usize>| -> Vec<InlineFragment> {
        let mut out: Vec<InlineFragment> = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            let changed = !matched.contains(&index);
            if let Some(last) = out.last_mut() {
                if last.changed == changed {
                    last.text.push_str(token);
                    continue;
                }
            }
            out.push(InlineFragment { text: token.clone(), changed });
        }
        out
    };
    (merge(&left, &left_matched), merge(&right, &right_matched))
}

fn is_wide_character(code: u32) -> bool {
    (0x3040..=0x30ff).contains(&code)
        || (0x3400..=0x4dbf).contains(&code)
        || (0x4e00..=0x9fff).contains(&code)
        || (0xf900..=0xfaff).contains(&code)
        || (0xff00..=0xffef).contains(&code)
        || (0xac00..=0xd7af).contains(&code)
}

fn token_class(ch: char) -> &'static str {
    if ch.is_whitespace() {
        "space"
    } else if is_wide_character(ch as u32) {
        "wide"
    } else if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' {
        "word"
    } else {
        "punct"
    }
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut buffer = String::new();
    let mut kind = "";
    for ch in text.chars() {
        let next = token_class(ch);
        if next == "wide" {
            if !buffer.is_empty() {
                tokens.push(std::mem::take(&mut buffer));
            }
            kind = "";
            tokens.push(ch.to_string());
            continue;
        }
        if next == kind {
            buffer.push(ch);
            continue;
        }
        if !buffer.is_empty() {
            tokens.push(std::mem::take(&mut buffer));
        }
        buffer.push(ch);
        kind = next;
    }
    if !buffer.is_empty() {
        tokens.push(buffer);
    }
    tokens
}

fn add_inline_fragments(lines: Vec<DiffLine>) -> Vec<DiffLine> {
    let mut output = lines;
    let mut index = 0usize;
    while index < output.len() {
        if output[index].kind != "del" {
            index += 1;
            continue;
        }
        let mut del_end = index;
        while del_end < output.len() && output[del_end].kind == "del" {
            del_end += 1;
        }
        let mut add_end = del_end;
        while add_end < output.len() && output[add_end].kind == "add" {
            add_end += 1;
        }
        let paired = (del_end - index).min(add_end - del_end);
        for offset in 0..paired {
            let (before, after) = diff_words(&output[index + offset].text, &output[del_end + offset].text);
            let interesting = before.len() > 1 || after.len() > 1;
            if interesting {
                output[index + offset].inline = Some(before);
                output[del_end + offset].inline = Some(after);
            }
        }
        index = add_end;
    }
    output
}

pub fn parse_diff(raw: &str) -> ParsedDiff {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut current: Option<DiffFile> = None;
    let mut in_hunk = false;
    let mut old_line: u32 = 0;
    let mut new_line: u32 = 0;

    let finish = |current: &mut Option<DiffFile>, files: &mut Vec<DiffFile>, in_hunk: &mut bool| {
        if let Some(mut file) = current.take() {
            if file.path.is_empty() && !file.old_path.is_empty() {
                file.path = std::mem::take(&mut file.old_path);
            }
            if file.old_path == file.path {
                file.old_path.clear();
            }
            for item in file.hunks.iter_mut() {
                let lines = std::mem::take(&mut item.lines);
                item.lines = add_inline_fragments(lines);
            }
            files.push(file);
        }
        *in_hunk = false;
    };

    let re_header = Regex::new(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(.*)$").unwrap();
    let re_binary = Regex::new(r"^Binary files (.+) and (.+) differ$").unwrap();

    for line in raw.split('\n') {
        if line.starts_with("diff --git ") {
            finish(&mut current, &mut files, &mut in_hunk);
            let (old_path, new_path) = split_diff_header(line);
            current = Some(DiffFile {
                path: new_path,
                old_path,
                status: "M".into(),
                binary: false,
                additions: 0,
                deletions: 0,
                hunks: Vec::new(),
            });
            continue;
        }
        let file = match current.as_mut() {
            Some(f) => f,
            None => continue,
        };
        if line.starts_with("new file mode ") {
            file.status = "A".into();
            continue;
        }
        if line.starts_with("deleted file mode ") {
            file.status = "D".into();
            continue;
        }
        if let Some(rest) = line.strip_prefix("rename from ") {
            file.old_path = unquote_git_path(rest);
            file.status = "R".into();
            continue;
        }
        if let Some(rest) = line.strip_prefix("rename to ") {
            file.path = unquote_git_path(rest);
            file.status = "R".into();
            continue;
        }
        if let Some(rest) = line.strip_prefix("--- ") {
            match normalize_diff_path(rest) {
                None => {
                    file.status = "A".into();
                    file.old_path.clear();
                }
                Some(p) => file.old_path = p,
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("+++ ") {
            match normalize_diff_path(rest) {
                None => {
                    file.status = "D".into();
                    file.path.clear();
                }
                Some(p) => file.path = p,
            }
            continue;
        }
        if let Some(c) = re_binary.captures(line) {
            file.binary = true;
            if file.old_path.is_empty() {
                file.old_path = normalize_diff_path(&c[1]).unwrap_or_default();
            }
            if file.path.is_empty() {
                file.path = normalize_diff_path(&c[2]).unwrap_or_default();
            }
            continue;
        }
        if line == "GIT binary patch" {
            file.binary = true;
            continue;
        }
        if let Some(c) = re_header.captures(line) {
            old_line = c[1].parse().unwrap_or(0);
            new_line = c[3].parse().unwrap_or(0);
            let new_hunk = DiffHunk { header: line.to_string(), lines: Vec::new() };
            file.hunks.push(new_hunk);
            in_hunk = true;
            continue;
        }
        if !in_hunk {
            continue;
        }
        let Some(h) = file.hunks.last_mut() else { continue };
        // Unified diff context lines always carry a leading space; a completely
        // empty line is the trailing newline artifact from splitting the raw diff.
        if line.is_empty() {
            continue;
        }
        let marker = line.chars().next().unwrap();
        let text = line[marker.len_utf8()..].to_string();
        match marker {
            '+' => {
                h.lines.push(DiffLine {
                    kind: "add".into(),
                    text,
                    old: None,
                    new: Some(new_line),
                    inline: None,
                });
                file.additions += 1;
                new_line += 1;
            }
            '-' => {
                h.lines.push(DiffLine {
                    kind: "del".into(),
                    text,
                    old: Some(old_line),
                    new: None,
                    inline: None,
                });
                file.deletions += 1;
                old_line += 1;
            }
            ' ' => {
                h.lines.push(DiffLine {
                    kind: "ctx".into(),
                    text,
                    old: Some(old_line),
                    new: Some(new_line),
                    inline: None,
                });
                old_line += 1;
                new_line += 1;
            }
            '\\' => {
                h.lines.push(DiffLine {
                    kind: "meta".into(),
                    text: line.to_string(),
                    old: None,
                    new: None,
                    inline: None,
                });
            }
            _ => {}
        }
    }
    finish(&mut current, &mut files, &mut in_hunk);
    let additions = files.iter().map(|f| f.additions).sum();
    let deletions = files.iter().map(|f| f.deletions).sum();
    let binary = files.iter().any(|f| f.binary);
    ParsedDiff { files, additions, deletions, binary }
}

// ---------------------------------------------------------------------------
// Commit info
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitInfo {
    pub full: String,
    pub short: String,
    pub author: String,
    pub email: String,
    pub timestamp: i64,
    pub relative: String,
    pub refs: Vec<String>,
    pub parents: Vec<String>,
    pub subject: String,
    pub body: String,
}

pub fn parse_commit_info(raw: &str) -> Option<CommitInfo> {
    let fields: Vec<&str> = raw.split('\x1f').collect();
    if fields.len() < 9 {
        return None;
    }
    let body = fields[8..].join("\x1f");
    let mut lines = body.split('\n');
    let subject = lines.next().unwrap_or("").trim().to_string();
    let rest = lines.collect::<Vec<_>>().join("\n");
    let rest = rest.trim_start_matches('\n').trim_end().to_string();
    Some(CommitInfo {
        full: fields[0].to_string(),
        short: fields[1].to_string(),
        author: fields[2].to_string(),
        email: fields[3].to_string(),
        timestamp: fields[4].parse::<i64>().unwrap_or(0) * 1000,
        relative: fields[5].to_string(),
        refs: if fields[6].is_empty() {
            Vec::new()
        } else {
            fields[6].split(',').map(|r| r.trim()).filter(|r| !r.is_empty()).map(|r| r.to_string()).collect()
        },
        parents: if fields[7].is_empty() {
            Vec::new()
        } else {
            fields[7].split(' ').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect()
        },
        subject,
        body: rest,
    })
}

// ---------------------------------------------------------------------------
// Process runner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub cwd: String,
    pub allow_failure: bool,
    pub timeout_ms: u64,
    pub cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl RunOptions {
    pub fn new(cwd: impl Into<String>) -> Self {
        Self { cwd: cwd.into(), allow_failure: false, timeout_ms: 30_000, cancel: None }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl RunResult {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
    pub fn as_exec(&self) -> ExecResult {
        ExecResult { code: self.code, stdout: self.stdout.clone(), stderr: self.stderr.clone() }
    }
}

/// Runs `git` subprocesses with a clean environment and macOS system proxy support.
pub struct ProcessRunner {
    proxy_cache: Mutex<Option<(Instant, HashMap<String, String>)>>,
}

impl Default for ProcessRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessRunner {
    pub fn new() -> Self {
        Self { proxy_cache: Mutex::new(None) }
    }

    pub fn git_env(&self) -> Vec<(String, String)> {
        let source = process_env();
        let mut env_map: HashMap<String, String> = clean_git_env(&source).into_iter().collect();
        if cfg!(target_os = "macos") {
            let explicit = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
                .iter()
                .any(|k| source.get(*k).map(|v| !v.is_empty()).unwrap_or(false));
            if !explicit {
                let cached = {
                    let guard = self.proxy_cache.lock().unwrap();
                    guard.as_ref().and_then(|(at, env)| {
                        if at.elapsed() < Duration::from_secs(60) { Some(env.clone()) } else { None }
                    })
                };
                let proxy = match cached {
                    Some(env) => env,
                    None => {
                        let text = run_capture_quick("/usr/sbin/scutil", &["--proxy"], 1800).unwrap_or_default();
                        let env = if text.is_empty() {
                            HashMap::new()
                        } else {
                            proxy_env_from_scutil(&text, &source)
                        };
                        *self.proxy_cache.lock().unwrap() = Some((Instant::now(), env.clone()));
                        env
                    }
                };
                for (k, v) in proxy {
                    env_map.insert(k, v);
                }
            }
        }
        env_map.into_iter().collect()
    }

    /// Run `git <args>` in the configured cwd.
    pub fn run(&self, args: &[String], options: &RunOptions) -> Result<RunResult, GitError> {
        let env = self.git_env();
        let timeout = Duration::from_millis(options.timeout_ms.max(100));
        let started = Instant::now();
        let mut command = Command::new("git");
        command.args(args);
        command.current_dir(&options.cwd);
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        command.env_clear();
        for (k, v) in &env {
            command.env(k, v);
        }
        hide_console_window(&mut command);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let message = error.to_string();
                let missing_cwd = error.kind() == std::io::ErrorKind::NotFound;
                return Err(GitError::new(
                    if missing_cwd { "cwd-unavailable" } else { "internal" },
                    if missing_cwd {
                        format!("无法访问工作目录或 git 可执行文件（{}）：{message}", options.cwd)
                    } else {
                        format!("无法执行 git {}：{message}", args.join(" "))
                    },
                ));
            }
        };
        // Pipe readers on helper threads so verbose git output never deadlocks.
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_handle = std::thread::spawn(move || read_all(stdout_pipe, 16 * 1024 * 1024));
        let stderr_handle = std::thread::spawn(move || read_all(stderr_pipe, 2 * 1024 * 1024));
        let mut status = None;
        let mut timed_out = false;
        loop {
            match child.try_wait() {
                Ok(Some(s)) => {
                    status = Some(s);
                    break;
                }
                Ok(None) => {
                    let cancelled = options
                        .cancel
                        .as_ref()
                        .map(|c| c.load(std::sync::atomic::Ordering::SeqCst))
                        .unwrap_or(false);
                    if cancelled || started.elapsed() > timeout {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(error) => {
                    return Err(GitError::new("internal", format!("等待 git 进程失败：{error}")));
                }
            }
        }
        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        if timed_out {
            return Ok(RunResult {
                code: None,
                stdout,
                stderr,
                timed_out: true,
            });
        }
        Ok(RunResult {
            code: status.and_then(|s| s.code()),
            stdout,
            stderr,
            timed_out: false,
        })
    }
}

#[cfg(windows)]
pub fn hide_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x08000000);
}

#[cfg(not(windows))]
pub fn hide_console_window(_command: &mut Command) {}

fn read_all<R: std::io::Read + Send + 'static>(pipe: Option<R>, max_bytes: usize) -> String {
    let Some(mut reader) = pipe else { return String::new() };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let remain = max_bytes - buf.len();
                    buf.extend_from_slice(&chunk[..n.min(remain)]);
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).to_string()
}

fn run_capture_quick(program: &str, args: &[&str], timeout_ms: u64) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    if let Some(out) = child.stdout.take() {
        let handle = std::thread::spawn(move || read_all(Some(out), 64 * 1024));
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    return Some(handle.join().unwrap_or_default());
                }
                Ok(None) if started.elapsed() > Duration::from_millis(timeout_ms) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(15)),
                Err(_) => return None,
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_v2_status() {
        let raw = "# branch.oid 1234567890abcdef\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\01 M. N... 100644 100644 100644 aaa bbb src/a.rs\0? new.txt\0";
        let parsed = parse_status_v2(raw);
        assert_eq!(parsed.branch.head.as_deref(), Some("main"));
        assert_eq!(parsed.branch.ahead, 2);
        assert_eq!(parsed.branch.behind, 1);
        assert_eq!(parsed.changes.staged.len(), 1);
        assert_eq!(parsed.changes.staged[0].path, "src/a.rs");
        assert_eq!(parsed.changes.untracked[0].path, "new.txt");
    }

    #[test]
    fn parse_diff_ignores_trailing_blank_line() {
        let raw = "diff --git a/feature.txt b/feature.txt\nnew file mode 100644\n--- /dev/null\n+++ b/feature.txt\n@@ -0,0 +1 @@\n+feature\n";
        let parsed = parse_diff(raw);
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.additions, 1);
        assert_eq!(parsed.deletions, 0);
        assert_eq!(parsed.files[0].hunks[0].lines.len(), 1);
        assert_eq!(parsed.files[0].hunks[0].lines[0].kind, "add");
    }

    #[test]
    fn parses_diff_with_word_inline() {
        let raw = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n context\n-old value\n+new value\n";
        let parsed = parse_diff(raw);
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.files[0].additions, 1);
        assert_eq!(parsed.files[0].deletions, 1);
        let lines = &parsed.files[0].hunks[0].lines;
        let del = lines.iter().find(|l| l.kind == "del").unwrap();
        let inline = del.inline.as_ref().unwrap();
        assert!(inline.iter().any(|f| f.changed && f.text.contains("old")));
        assert_eq!(inline.iter().map(|f| f.text.as_str()).collect::<String>(), "old value");
    }

    #[test]
    fn parses_graph_with_branch_and_merge() {
        let raw = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\x1fbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\x1faaaaaaa\x1fWen\x1f1 hour ago\x1fHEAD -> main\x1fmerge branch\nbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\x1f\x1fbbbbbbb\x1fWen\x1f2 hours ago\x1f\x1ffirst";
        let rows = parse_graph(raw);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].lane, 0);
        assert_eq!(rows[0].refs, vec!["HEAD -> main"]);
        assert_eq!(rows[1].from_above, true);
    }

    #[test]
    fn parses_scutil_proxy() {
        let text = "<dictionary> {\n  HTTPEnable : 1\n  HTTPProxy : 127.0.0.1\n  HTTPPort : 7890\n  HTTPSEnable : 1\n  HTTPSProxy : 127.0.0.1\n  HTTPSPort : 7890\n  ExceptionsList : <array> {\n    0 : *.local\n    1 : 127.0.0.1\n  }\n}\n";
        let env = proxy_env_from_scutil(text, &HashMap::new());
        assert_eq!(env.get("HTTPS_PROXY").map(String::as_str), Some("http://127.0.0.1:7890"));
        assert!(env.get("NO_PROXY").unwrap().contains(".local"));
        let mut explicit = HashMap::new();
        explicit.insert("HTTPS_PROXY".to_string(), "http://other".to_string());
        assert!(proxy_env_from_scutil(text, &explicit).is_empty());
    }

    #[test]
    fn validates_paths_and_refs() {
        assert!(assert_paths(&["../etc".into()]).is_err());
        assert!(assert_paths(&["/abs".into()]).is_err());
        assert_eq!(assert_rel_path("src/a.rs").unwrap(), "src/a.rs");
        assert!(assert_ref("-bad", "branch").is_err());
        assert!(assert_hash("xyz").is_err());
        assert!(assert_hash("1a2b3c4").is_ok());
    }
}
