//! Frictionless integration engine: fetch, fast-forward or merge, auto-stash,
//! push with retry. Never force-pushes and never rewrites history.

use crate::git::{brief, command_failure, GitError, RunOptions, RunResult};
use serde::{Deserialize, Serialize};

pub const NETWORK_TIMEOUT: u64 = 240_000;
pub const AUTO_STASH_MESSAGE: &str = "wdx-git: auto-stash before sync";
const PUSH_ATTEMPTS: usize = 4;

pub type Runner<'a> = dyn Fn(&[String], &RunOptions) -> Result<RunResult, GitError> + 'a;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncStep {
    pub id: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncResult {
    pub mode: String,
    pub branch: String,
    pub remote: String,
    pub upstream: Option<String>,
    pub ahead: i64,
    pub behind: i64,
    pub has_upstream: bool,
    pub merged: Option<String>,
    pub pushed: bool,
    pub stashed: bool,
    pub conflict: bool,
    pub conflict_files: Vec<String>,
    pub stash_hash: Option<String>,
    pub stash_restore_conflict: bool,
    pub stash_restore_failed: bool,
    pub steps: Vec<SyncStep>,
    pub output: String,
}

#[derive(Debug, Clone, Default)]
pub struct SyncOptions {
    pub mode: String,
    pub cwd: String,
    pub remote: Option<String>,
    pub branch: Option<String>,
    pub auto_stash: bool,
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub timeout_ms: u64,
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn run_any(
    run: &Runner<'_>,
    items: &[&str],
    cwd: &str,
    timeout_ms: u64,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<RunResult, GitError> {
    run(
        &args(items),
        &RunOptions {
            cwd: cwd.to_string(),
            allow_failure: true,
            timeout_ms,
            cancel,
        },
    )
}

fn finish_output(steps: &[SyncStep]) -> String {
    steps
        .iter()
        .map(|s| s.detail.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn remote_of_ref(reference: &str) -> String {
    match reference.find('/') {
        Some(idx) if idx > 0 => reference[..idx].to_string(),
        _ => String::new(),
    }
}

fn list_remotes(run: &Runner<'_>, cwd: &str, opts: &SyncOptions) -> Result<Vec<String>, GitError> {
    let result = run_any(run, &["remote"], cwd, 30_000, opts.cancel.clone())?;
    Ok(result
        .stdout
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.to_string())
        .collect())
}

fn newest_stash_hash(run: &Runner<'_>, cwd: &str, opts: &SyncOptions) -> Result<String, GitError> {
    let result = run_any(
        run,
        &["rev-parse", "--verify", "--quiet", "refs/stash"],
        cwd,
        30_000,
        opts.cancel.clone(),
    )?;
    if result.success() {
        Ok(result.stdout.trim().to_string())
    } else {
        Ok(String::new())
    }
}

pub fn unmerged_files(
    run: &Runner<'_>,
    cwd: &str,
    timeout_ms: u64,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<Vec<String>, GitError> {
    let result = run_any(
        run,
        &["diff", "--name-only", "--diff-filter=U", "-z"],
        cwd,
        timeout_ms,
        cancel,
    )?;
    Ok(result.stdout.split('\0').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect())
}

#[derive(Debug, Clone)]
struct Upstream {
    has_upstream: bool,
    upstream_ref: String,
    upstream_remote: String,
    remote_ref: String,
    remote_ref_exists: bool,
}

fn parse_ref_args(upstream: &Upstream) -> Vec<String> {
    vec![
        "rev-list".into(),
        "--left-right".into(),
        "--count".into(),
        format!("HEAD...{}", upstream.upstream_ref),
    ]
}

fn resolve_upstream(
    run: &Runner<'_>,
    cwd: &str,
    branch: &str,
    remote: &str,
    opts: &SyncOptions,
) -> Result<Upstream, GitError> {
    let tracked = run_any(
        run,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"],
        cwd,
        30_000,
        opts.cancel.clone(),
    )?;
    let mut upstream_ref = if tracked.success() { tracked.stdout.trim().to_string() } else { String::new() };
    if !upstream_ref.is_empty() {
        let exists = run_any(
            run,
            &["rev-parse", "--verify", "--quiet", &upstream_ref],
            cwd,
            30_000,
            opts.cancel.clone(),
        )?;
        if !exists.success() {
            upstream_ref.clear();
        }
    }
    let remote_ref = format!("{remote}/{branch}");
    let refspec = format!("refs/remotes/{remote_ref}");
    let remote_ref_exists = run_any(
        run,
        &["rev-parse", "--verify", "--quiet", &refspec],
        cwd,
        30_000,
        opts.cancel.clone(),
    )?
    .success();
    if upstream_ref.is_empty() && remote_ref_exists {
        let set = run_any(
            run,
            &["branch", &format!("--set-upstream-to={remote_ref}"), branch],
            cwd,
            30_000,
            opts.cancel.clone(),
        )?;
        if set.success() {
            upstream_ref = remote_ref.clone();
        }
    }
    Ok(Upstream {
        has_upstream: !upstream_ref.is_empty(),
        upstream_remote: {
            let r = remote_of_ref(&upstream_ref);
            if r.is_empty() { remote.to_string() } else { r }
        },
        upstream_ref,
        remote_ref,
        remote_ref_exists,
    })
}

fn tracking_counts(run: &Runner<'_>, cwd: &str, upstream: &Upstream, opts: &SyncOptions) -> Result<(i64, i64), GitError> {
    if !upstream.has_upstream {
        let ahead = run_any(run, &["rev-list", "--count", "HEAD"], cwd, 30_000, opts.cancel.clone())?;
        let count = if ahead.success() { ahead.stdout.trim().parse().unwrap_or(0) } else { 0 };
        return Ok((count, 0));
    }
    let mut argv = parse_ref_args(upstream);
    let out = run(&argv, &RunOptions {
        cwd: cwd.to_string(),
        allow_failure: true,
        timeout_ms: 30_000,
        cancel: opts.cancel.clone(),
    })?;
    argv.clear();
    if !out.success() {
        return Ok((0, 0));
    }
    let parts: Vec<&str> = out.stdout.trim().split_whitespace().collect();
    let ahead = parts.first().and_then(|v| v.parse().ok()).unwrap_or(0);
    let behind = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    Ok((ahead, behind))
}

#[derive(Debug, Clone, Default)]
struct IntegrateRemoteResult {
    conflict: bool,
    conflict_files: Vec<String>,
    stashed: bool,
    stash_hash: Option<String>,
    stash_restore_conflict: bool,
    stash_restore_failed: bool,
    merged: Option<String>,
    output: String,
}

struct Steps<'a> {
    items: Vec<SyncStep>,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl Steps<'_> {
    fn note(&mut self, id: &str, detail: &str) {
        self.items.push(SyncStep { id: id.to_string(), detail: detail.to_string() });
    }
}

#[allow(unused_assignments)]
fn integrate_remote(
    run: &Runner<'_>,
    cwd: &str,
    upstream: &str,
    auto_stash: bool,
    steps: &mut Steps<'_>,
    opts: &SyncOptions,
) -> Result<IntegrateRemoteResult, GitError> {
    let status = run_any(
        run,
        &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
        cwd,
        30_000,
        opts.cancel.clone(),
    )?;
    let dirty = status.success() && !status.stdout.is_empty();
    let mut stashed = false;
    let mut stash_hash = String::new();
    let mut output = String::new();
    if dirty && auto_stash {
        let stash = run_any(
            run,
            &["stash", "push", "-u", "-m", AUTO_STASH_MESSAGE],
            cwd,
            120_000,
            opts.cancel.clone(),
        )?;
        if !stash.success() {
            return Err(command_failure(&args(&["stash", "push", "-u"]), &stash.as_exec()));
        }
        stashed = true;
        stash_hash = newest_stash_hash(run, cwd, opts)?;
        steps.note("stash", "本地改动已暂存到 stash");
        output.push_str(&stash.stdout);
        output.push('\n');
    } else if dirty {
        return Err(GitError::new(
            "dirty",
            "工作区有未提交的改动，自动 stash 已关闭，无法安全合并远端提交。",
        ));
    }

    let fast_forward = run_any(run, &["merge", "--ff-only", upstream], cwd, 120_000, opts.cancel.clone())?;
    let mut merged: Option<String> = None;
    if fast_forward.success() {
        merged = Some("fast-forward".into());
        steps.note("merge", "快进合并完成");
        output.push_str(&fast_forward.stdout);
        output.push('\n');
    } else {
        let merged_result = run_any(
            run,
            &["-c", "merge.ff=false", "merge", "--no-edit", upstream],
            cwd,
            120_000,
            opts.cancel.clone(),
        )?;
        output.push_str(&merged_result.stdout);
        output.push('\n');
        output.push_str(&merged_result.stderr);
        output.push('\n');
        if !merged_result.success() {
            let conflict_files = unmerged_files(run, cwd, 30_000, opts.cancel.clone())?;
            if !conflict_files.is_empty() {
                return Ok(IntegrateRemoteResult {
                    conflict: true,
                    conflict_files,
                    stashed,
                    stash_hash: if stash_hash.is_empty() { None } else { Some(stash_hash) },
                    merged: None,
                    output,
                    ..Default::default()
                });
            }
            let _ = run_any(run, &["merge", "--abort"], cwd, 30_000, opts.cancel.clone());
            if stashed {
                let _ = run_any(run, &["stash", "pop"], cwd, 120_000, opts.cancel.clone());
            }
            return Err(command_failure(
                &args(&["merge", "--no-edit", upstream]),
                &merged_result.as_exec(),
            ));
        }
        merged = Some("merge".into());
        steps.note("merge", "已创建合并提交");
    }

    if stashed {
        let pop = run_any(run, &["stash", "pop"], cwd, 120_000, opts.cancel.clone())?;
        output.push_str(&pop.stdout);
        output.push('\n');
        output.push_str(&pop.stderr);
        output.push('\n');
        if !pop.success() {
            let conflict_files = unmerged_files(run, cwd, 30_000, opts.cancel.clone())?;
            if !conflict_files.is_empty() {
                return Ok(IntegrateRemoteResult {
                    conflict: true,
                    conflict_files,
                    stashed: true,
                    stash_hash: Some(stash_hash),
                    stash_restore_conflict: true,
                    merged,
                    output,
                    ..Default::default()
                });
            }
            steps.note("stash-restore-failed", "本地改动未能自动恢复，仍保存在 stash");
            return Ok(IntegrateRemoteResult {
                conflict: false,
                stashed: true,
                stash_hash: Some(stash_hash),
                stash_restore_failed: true,
                merged,
                output,
                ..Default::default()
            });
        }
        steps.note("stash-restore", "草稿改动已恢复");
    }
    Ok(IntegrateRemoteResult {
        conflict: false,
        merged,
        stashed,
        stash_hash: None,
        conflict_files: Vec::new(),
        stash_restore_conflict: false,
        stash_restore_failed: false,
        output,
    })
}

fn is_rejected_push(result: &RunResult) -> bool {
    let text = format!("{}\n{}", result.stderr, result.stdout).to_lowercase();
    [
        "non-fast-forward",
        "fetch first",
        "rejected",
        "failed to push some refs",
        "updates were rejected",
        "no such ref was fetched",
        "no upstream branch",
        "has no upstream branch",
    ]
    .iter()
    .any(|pattern| text.contains(pattern))
}

fn push_once(
    run: &Runner<'_>,
    cwd: &str,
    branch: &str,
    upstream: &Upstream,
    opts: &SyncOptions,
) -> Result<RunResult, GitError> {
    if upstream.has_upstream {
        run_any(run, &["push"], cwd, NETWORK_TIMEOUT, opts.cancel.clone())
    } else {
        run_any(run, &["push", "-u", &upstream.upstream_remote, branch], cwd, NETWORK_TIMEOUT, opts.cancel.clone())
    }
}

fn push_tags(run: &Runner<'_>, cwd: &str, opts: &SyncOptions) -> Result<Option<RunResult>, GitError> {
    let listed = run_any(run, &["tag", "-l"], cwd, 30_000, opts.cancel.clone())?;
    if !listed.success() || listed.stdout.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(run_any(run, &["push", "--follow-tags"], cwd, NETWORK_TIMEOUT, opts.cancel.clone())?))
}

fn push_with_retry(
    run: &Runner<'_>,
    cwd: &str,
    branch: &str,
    remote: &str,
    steps: &mut Steps<'_>,
    opts: &SyncOptions,
) -> Result<SyncResult, GitError> {
    let mut upstream = resolve_upstream(run, cwd, branch, remote, opts)?;
    let fetch_remote = upstream.upstream_remote.clone();
    let mut merge_kind: Option<String> = None;
    let mut stash_restore_failed = false;
    let mut pending_stash_hash: Option<String> = None;
    let mut last_result: Option<RunResult> = None;
    for attempt in 0..PUSH_ATTEMPTS {
        let result = push_once(run, cwd, branch, &upstream, opts)?;
        if result.success() {
            steps.note("push", &brief(&result.stderr, 400));
            if let Some(tags) = push_tags(run, cwd, opts)? {
                if !tags.success() {
                    let detail = if tags.stderr.trim().is_empty() { &tags.stdout } else { &tags.stderr };
                    steps.note("tags", &brief(detail, 400));
                }
            }
            let final_upstream = resolve_upstream(run, cwd, branch, remote, opts)?;
            return Ok(SyncResult {
                mode: "push".into(),
                branch: branch.to_string(),
                remote: fetch_remote,
                upstream: if final_upstream.upstream_ref.is_empty() { None } else { Some(final_upstream.upstream_ref) },
                ahead: 0,
                behind: 0,
                has_upstream: final_upstream.has_upstream,
                merged: merge_kind,
                pushed: true,
                stashed: false,
                conflict: false,
                conflict_files: Vec::new(),
                stash_hash: pending_stash_hash,
                stash_restore_conflict: false,
                stash_restore_failed,
                steps: steps.items.clone(),
                output: result.stderr.clone(),
            });
        }
        if !is_rejected_push(&result) {
            return Err(command_failure(&args(&["push"]), &result.as_exec()));
        }
        last_result = Some(result);
        if attempt == PUSH_ATTEMPTS - 1 {
            break;
        }
        steps.note(
            "push-retry",
            if attempt == 0 {
                "远端有新提交，先合并再推送"
            } else {
                "远端又更新了，继续合并后重试推送"
            },
        );
        let fetch = run_any(run, &["fetch", &fetch_remote, "--prune"], cwd, NETWORK_TIMEOUT, opts.cancel.clone())?;
        if !fetch.success() {
            return Err(command_failure(&args(&["fetch", &fetch_remote, "--prune"]), &fetch.as_exec()));
        }
        upstream = resolve_upstream(run, cwd, branch, remote, opts)?;
        let (_ahead, behind) = tracking_counts(run, cwd, &upstream, opts)?;
        if behind > 0 {
            let target = if upstream.has_upstream { upstream.upstream_ref.clone() } else { upstream.remote_ref.clone() };
            let merged = integrate_remote(run, cwd, &target, true, steps, opts)?;
            if merged.conflict {
                return Ok(SyncResult {
                    mode: "push".into(),
                    branch: branch.to_string(),
                    remote: fetch_remote,
                    upstream: if upstream.upstream_ref.is_empty() { None } else { Some(upstream.upstream_ref.clone()) },
                    ahead: 0,
                    behind,
                    has_upstream: upstream.has_upstream,
                    merged: None,
                    pushed: false,
                    stashed: merged.stashed,
                    conflict: true,
                    conflict_files: merged.conflict_files,
                    stash_hash: merged.stash_hash,
                    stash_restore_conflict: merged.stash_restore_conflict,
                    stash_restore_failed: merged.stash_restore_failed,
                    steps: steps.items.clone(),
                    output: merged.output,
                });
            }
            if merged.merged.is_some() {
                merge_kind = merged.merged;
            }
            if merged.stash_restore_failed {
                stash_restore_failed = true;
                pending_stash_hash = merged.stash_hash;
            }
        }
    }
    Err(command_failure(&args(&["push"]), &last_result.unwrap_or_default().as_exec()))
}

#[allow(unused_assignments)]
pub fn integrate(run: &Runner<'_>, options: &SyncOptions) -> Result<SyncResult, GitError> {
    let cwd = &options.cwd;
    let mode = if options.mode == "pull" || options.mode == "push" { options.mode.as_str() } else { "sync" };
    let mut steps = Steps { items: Vec::new(), _marker: std::marker::PhantomData };
    let mut stash_restore_failed = false;
    let mut pending_stash_hash: Option<String> = None;

    let branch_result = run_any(run, &["rev-parse", "--abbrev-ref", "HEAD"], cwd, 30_000, options.cancel.clone())?;
    let mut branch = if branch_result.success() { branch_result.stdout.trim().to_string() } else { String::new() };
    if branch.is_empty() || branch == "HEAD" {
        let symbolic = run_any(run, &["symbolic-ref", "--short", "HEAD"], cwd, 30_000, options.cancel.clone())?;
        branch = if symbolic.success() { symbolic.stdout.trim().to_string() } else { String::new() };
    }
    if branch.is_empty() || branch == "HEAD" {
        return Err(GitError::new("detached", "当前是游离 HEAD，无法同步。请先切换到一个分支。"));
    }
    let remotes = list_remotes(run, cwd, options)?;
    if remotes.is_empty() {
        return Err(GitError::new(
            "no-remote",
            "这个仓库还没有配置远端（remote），所以无法同步。请先添加 origin。",
        ));
    }
    let remote = options
        .remote
        .clone()
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| {
            if remotes.iter().any(|r| r == "origin") { "origin".into() } else { remotes[0].clone() }
        });

    if mode == "push" {
        return push_with_retry(run, cwd, &branch, &remote, &mut steps, options);
    }

    let tracked = run_any(
        run,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"],
        cwd,
        30_000,
        options.cancel.clone(),
    )?;
    let tracked_ref = if tracked.success() { tracked.stdout.trim().to_string() } else { String::new() };
    let tracked_remote = remote_of_ref(&tracked_ref);
    let fetch_remote = options
        .remote
        .clone()
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| if tracked_remote.is_empty() { remote.clone() } else { tracked_remote });
    let fetch = run_any(run, &["fetch", &fetch_remote, "--prune"], cwd, NETWORK_TIMEOUT, options.cancel.clone())?;
    if !fetch.success() {
        return Err(command_failure(&args(&["fetch", &fetch_remote, "--prune"]), &fetch.as_exec()));
    }
    steps.note("fetch", &brief(&fetch.stderr, 400));

    let upstream = resolve_upstream(run, cwd, &branch, &remote, options)?;
    if !upstream.has_upstream {
        steps.note(
            "upstream",
            &if upstream.remote_ref_exists {
                format!("已设置上游 {}", upstream.remote_ref)
            } else {
                "远端尚无同名分支".into()
            },
        );
    }

    let (mut ahead, mut behind) = tracking_counts(run, cwd, &upstream, options)?;
    let mut merged_kind: Option<String> = None;
    if behind > 0 {
        let result = integrate_remote(
            run,
            cwd,
            if upstream.has_upstream { &upstream.upstream_ref } else { &upstream.remote_ref },
            options.auto_stash,
            &mut steps,
            options,
        )?;
        if result.conflict {
            let (after_ahead, after_behind) = tracking_counts(run, cwd, &upstream, options)?;
            return Ok(SyncResult {
                mode: mode.to_string(),
                branch: branch.clone(),
                remote: fetch_remote,
                upstream: if upstream.has_upstream { Some(upstream.upstream_ref.clone()) } else { None },
                ahead: after_ahead,
                behind: after_behind,
                has_upstream: upstream.has_upstream,
                merged: None,
                pushed: false,
                stashed: result.stashed,
                conflict: true,
                conflict_files: result.conflict_files,
                stash_hash: result.stash_hash,
                stash_restore_conflict: result.stash_restore_conflict,
                stash_restore_failed: result.stash_restore_failed,
                steps: steps.items.clone(),
                output: result.output,
            });
        }
        merged_kind = result.merged;
        if result.stash_restore_failed {
            stash_restore_failed = true;
            pending_stash_hash = result.stash_hash;
        }
        let (a, b) = tracking_counts(run, cwd, &upstream, options)?;
        ahead = a;
        behind = b;
    }

    let head_check = run_any(run, &["rev-parse", "--verify", "--quiet", "HEAD"], cwd, 30_000, options.cancel.clone())?;
    let has_head = head_check.success();
    let mut pushed = false;
    if mode == "sync" && (ahead > 0 || (!upstream.has_upstream && has_head)) {
        let push_result = push_with_retry(run, cwd, &branch, &remote, &mut steps, options)?;
        pushed = push_result.pushed;
        if push_result.conflict {
            return Ok(SyncResult {
                mode: mode.to_string(),
                merged: merged_kind,
                ..push_result
            });
        }
        ahead = 0;
        behind = 0;
    }

    let current_upstream = resolve_upstream(run, cwd, &branch, &remote, options)?;
    let (final_ahead, final_behind) = tracking_counts(run, cwd, &current_upstream, options)?;
    let final_upstream = if !current_upstream.upstream_ref.is_empty() {
        Some(current_upstream.upstream_ref.clone())
    } else if !upstream.upstream_ref.is_empty() {
        Some(upstream.upstream_ref.clone())
    } else if !upstream.remote_ref.is_empty() {
        Some(upstream.remote_ref.clone())
    } else {
        None
    };
    let stashed = steps.items.iter().any(|s| s.id == "stash");
    Ok(SyncResult {
        mode: mode.to_string(),
        branch,
        remote: fetch_remote,
        upstream: final_upstream,
        ahead: final_ahead,
        behind: final_behind,
        has_upstream: current_upstream.has_upstream,
        merged: merged_kind,
        pushed,
        stashed,
        conflict: false,
        conflict_files: Vec::new(),
        stash_hash: pending_stash_hash,
        stash_restore_conflict: false,
        stash_restore_failed,
        output: finish_output(&steps.items),
        steps: steps.items,
    })
}
