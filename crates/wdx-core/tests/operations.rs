//! Integration tests against real temporary Git repositories.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use wdx_core::config::AiSettings;
use wdx_core::operations::Operations;

static SEQ: AtomicU64 = AtomicU64::new(0);
static GIT_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn tmp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env_remove("GIT_CONFIG_COUNT")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("spawn git");
    if !out.status.success() {
        panic!(
            "git {:?} failed: {}\n{}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

struct Repo {
    base: PathBuf,
    repo: PathBuf,
    remote: PathBuf,
}

fn create_repo() -> Repo {
    let base = tmp_dir("wdx-core-test");
    let repo = base.join("repo");
    let remote = base.join("remote.git");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "--bare", "-q", "-b", "main"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test User"]);
    write_file(&repo, "README.md", "# repo\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: initial commit"]);
    git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    Repo { base, repo, remote }
}

fn clone_repo(env: &Repo) -> PathBuf {
    let path = env.base.join("clone");
    git(&env.base, &["clone", "-q", env.remote.to_str().unwrap(), path.to_str().unwrap()]);
    git(&path, &["config", "user.email", "clone@example.com"]);
    git(&path, &["config", "user.name", "Clone User"]);
    path
}

fn call(ops: &std::sync::Arc<Operations>, op: &str, params: Value) -> Result<Value, wdx_core::git::GitError> {
    ops.handle(op, params)
}

#[test]
fn commit_snapshot_graph_and_diff() {
    let env = create_repo();
    let ops = Operations::new(AiSettings::default());
    write_file(&env.repo, "src/a.txt", "hello\n");
    write_file(&env.repo, "b.txt", "world\n");

    let snapshot = call(&ops, "snapshot", json!({"cwd": env.repo})).unwrap();
    assert_eq!(snapshot["repo"]["branch"], "main");
    assert_eq!(snapshot["repo"]["hasRemote"], true);
    assert_eq!(snapshot["status"]["untracked"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["repo"]["upstream"], "origin/main");

    let diff = call(&ops, "diff", json!({"cwd": env.repo, "mode": "untracked", "path": "src/a.txt"})).unwrap();
    assert_eq!(diff["mode"], "untracked");
    assert!(diff["additions"].as_u64().unwrap() >= 1);

    let result = call(
        &ops,
        "commit",
        json!({"cwd": env.repo, "message": "feat: add files", "paths": ["src/a.txt", "b.txt"]}),
    )
    .unwrap();
    assert_eq!(result["subject"], "feat: add files");
    assert_eq!(result["branch"], "main");

    let snapshot = call(&ops, "snapshot", json!({"cwd": env.repo})).unwrap();
    assert_eq!(snapshot["status"]["clean"], true);
    assert_eq!(snapshot["repo"]["ahead"], 1);

    let graph = call(&ops, "graph", json!({"cwd": env.repo, "all": true})).unwrap();
    let commits = graph["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0]["subject"], "feat: add files");
    assert_eq!(commits[0]["lane"], 0);

    let hash = commits[0]["full"].as_str().unwrap();
    let info = call(&ops, "commitInfo", json!({"cwd": env.repo, "hash": hash})).unwrap();
    assert_eq!(info["subject"], "feat: add files");
    let diff = call(&ops, "diff", json!({"cwd": env.repo, "mode": "commit", "hash": hash})).unwrap();
    assert_eq!(diff["files"].as_array().unwrap().len(), 2);

    let log = git(&env.repo, &["log", "-1", "--pretty=%s"]);
    assert_eq!(log.trim(), "feat: add files");
}

#[test]
fn sync_publishes_branch_and_fast_forwards_with_stash() {
    let env = create_repo();
    let clone = clone_repo(&env);
    let ops = Operations::new(AiSettings::default());

    // Create and publish a new branch from the original repo.
    call(&ops, "createBranch", json!({"cwd": env.repo, "name": "feat/publish"})).unwrap();
    write_file(&env.repo, "feature.txt", "feature\n");
    call(&ops, "commit", json!({"cwd": env.repo, "message": "feat: publish me"})).unwrap();
    let result = call(&ops, "sync", json!({"cwd": env.repo})).unwrap();
    assert_eq!(result["pushed"], true);
    assert_eq!(result["hasUpstream"], true);
    assert_eq!(result["upstream"], "origin/feat/publish");

    let snapshot = call(&ops, "snapshot", json!({"cwd": env.repo})).unwrap();
    assert_eq!(snapshot["repo"]["upstream"], "origin/feat/publish");
    assert_eq!(snapshot["repo"]["ahead"], 0);

    // Switch back to main, push a remote commit from the clone, then sync while dirty.
    call(&ops, "switchBranch", json!({"cwd": env.repo, "name": "main"})).unwrap();
    write_file(&clone, "incoming.txt", "from remote\n");
    call(&ops, "commit", json!({"cwd": clone, "message": "feat: incoming"})).unwrap();
    call(&ops, "sync", json!({"cwd": clone})).unwrap();

    write_file(&env.repo, "draft.txt", "local draft\n");
    let result = call(&ops, "sync", json!({"cwd": env.repo})).unwrap();
    assert_eq!(result["conflict"], false);
    assert_eq!(result["stashed"], true);
    assert_eq!(result["merged"], "fast-forward");
    assert_eq!(std::fs::read_to_string(env.repo.join("draft.txt")).unwrap(), "local draft\n");
    assert_eq!(std::fs::read_to_string(env.repo.join("incoming.txt")).unwrap(), "from remote\n");

    let snapshot = call(&ops, "snapshot", json!({"cwd": env.repo})).unwrap();
    assert_eq!(snapshot["repo"]["behind"], 0);
    let untracked: Vec<&str> = snapshot["status"]["untracked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["path"].as_str().unwrap())
        .collect();
    assert_eq!(untracked, vec!["draft.txt"]);
}

#[test]
fn sync_merges_diverged_histories_even_when_ff_only_is_configured() {
    let env = create_repo();
    let clone = clone_repo(&env);
    let ops = Operations::new(AiSettings::default());
    write_file(&clone, "remote.txt", "remote\n");
    call(&ops, "commit", json!({"cwd": clone, "message": "feat: remote side"})).unwrap();
    call(&ops, "sync", json!({"cwd": clone})).unwrap();

    write_file(&env.repo, "local.txt", "local\n");
    call(&ops, "commit", json!({"cwd": env.repo, "message": "feat: local side"})).unwrap();
    git(&env.repo, &["config", "merge.ff", "only"]);

    let result = call(&ops, "sync", json!({"cwd": env.repo})).unwrap();
    assert_eq!(result["conflict"], false);
    assert_eq!(result["merged"], "merge");
    assert_eq!(result["pushed"], true);

    let graph = call(&ops, "graph", json!({"cwd": env.repo, "all": true})).unwrap();
    assert!(graph["commits"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["subject"].as_str().unwrap_or("").contains("Merge")));
}

#[test]
fn conflict_flow_take_side_and_continue() {
    let env = create_repo();
    let clone = clone_repo(&env);
    let ops = Operations::new(AiSettings::default());
    write_file(&clone, "conflict.txt", "remote change\n");
    call(&ops, "commit", json!({"cwd": clone, "message": "feat: remote conflict"})).unwrap();
    call(&ops, "sync", json!({"cwd": clone})).unwrap();

    write_file(&env.repo, "conflict.txt", "local change\n");
    call(&ops, "commit", json!({"cwd": env.repo, "message": "feat: local conflict"})).unwrap();
    let result = call(&ops, "sync", json!({"cwd": env.repo})).unwrap();
    assert_eq!(result["conflict"], true);
    assert_eq!(result["conflictFiles"], json!(["conflict.txt"]));

    let info = call(&ops, "conflictInfo", json!({"cwd": env.repo, "path": "conflict.txt"})).unwrap();
    assert_eq!(info["ours"], "local change\n");
    assert_eq!(info["theirs"], "remote change\n");
    assert_eq!(info["hasBase"], false);

    let marked = call(&ops, "takeSide", json!({"cwd": env.repo, "path": "conflict.txt", "side": "theirs"})).unwrap();
    assert_eq!(marked["unmerged"], 0);
    assert_eq!(std::fs::read_to_string(env.repo.join("conflict.txt")).unwrap(), "remote change\n");

    let cont = call(&ops, "continueOperation", json!({"cwd": env.repo})).unwrap();
    assert_eq!(cont["conflict"], false);
    assert_eq!(cont["stale"], false);
    let snapshot = call(&ops, "snapshot", json!({"cwd": env.repo})).unwrap();
    assert_eq!(snapshot["operation"]["inProgress"], false);
}

#[test]
fn manual_resolution_and_apply_resolution_write_and_stage() {
    let env = create_repo();
    let clone = clone_repo(&env);
    let ops = Operations::new(AiSettings::default());
    write_file(&clone, "note.txt", "base\n");
    call(&ops, "commit", json!({"cwd": clone, "message": "chore: base"})).unwrap();
    call(&ops, "sync", json!({"cwd": clone})).unwrap();
    // Bring base into env.repo
    call(&ops, "sync", json!({"cwd": env.repo})).unwrap();

    write_file(&clone, "note.txt", "remote\n");
    call(&ops, "commit", json!({"cwd": clone, "message": "chore: remote"})).unwrap();
    call(&ops, "sync", json!({"cwd": clone})).unwrap();
    write_file(&env.repo, "note.txt", "local\n");
    call(&ops, "commit", json!({"cwd": env.repo, "message": "chore: local"})).unwrap();
    let result = call(&ops, "sync", json!({"cwd": env.repo})).unwrap();
    assert_eq!(result["conflict"], true);

    // Reject conflict markers.
    let err = call(
        &ops,
        "applyResolution",
        json!({"cwd": env.repo, "path": "note.txt", "content": "<<<<<<< HEAD\nlocal\n=======\nremote\n>>>>>>> x\n"}),
    )
    .unwrap_err();
    assert_eq!(err.code, "invalid-params");

    let applied = call(
        &ops,
        "applyResolution",
        json!({"cwd": env.repo, "path": "note.txt", "content": "merged\n"}),
    )
    .unwrap();
    assert_eq!(applied["resolved"], true);
    assert_eq!(applied["unmerged"], 0);
    assert_eq!(std::fs::read_to_string(env.repo.join("note.txt")).unwrap(), "merged\n");
    call(&ops, "continueOperation", json!({"cwd": env.repo})).unwrap();
    let snapshot = call(&ops, "snapshot", json!({"cwd": env.repo})).unwrap();
    assert_eq!(snapshot["operation"]["inProgress"], false);
}

#[test]
fn stash_push_pop_drop_and_branch_delete_guards() {
    let env = create_repo();
    let ops = Operations::new(AiSettings::default());
    write_file(&env.repo, "draft.txt", "draft\n");
    call(&ops, "stashPush", json!({"cwd": env.repo, "message": "save draft"})).unwrap();
    let snapshot = call(&ops, "snapshot", json!({"cwd": env.repo})).unwrap();
    let stashes = snapshot["stashes"].as_array().unwrap();
    assert_eq!(stashes.len(), 1);
    assert!(stashes[0]["message"].as_str().unwrap().contains("save draft"));
    let popped = call(&ops, "stashPop", json!({"cwd": env.repo, "index": 0})).unwrap();
    assert_eq!(popped["conflict"], false);
    assert_eq!(std::fs::read_to_string(env.repo.join("draft.txt")).unwrap(), "draft\n");
    let missing = call(&ops, "stashPop", json!({"cwd": env.repo, "index": 0})).unwrap_err();
    assert_eq!(missing.code, "git-failed");

    let err = call(&ops, "deleteBranch", json!({"cwd": env.repo, "name": "main"})).unwrap_err();
    assert!(err.message.contains("不能删除当前分支"));
}

#[test]
fn background_sync_survives_and_reports_through_snapshot() {
    let env = create_repo();
    let ops = Operations::new(AiSettings::default());
    write_file(&env.repo, "bg.txt", "bg\n");
    call(&ops, "commit", json!({"cwd": env.repo, "message": "feat: bg"})).unwrap();
    let started = call(&ops, "sync", json!({"cwd": env.repo, "background": true})).unwrap();
    assert_eq!(started["background"], true);
    let task_id = started["task"]["id"].as_str().unwrap().to_string();
    let mut finished = false;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let snapshot = call(&ops, "snapshot", json!({"cwd": env.repo})).unwrap();
        if let Some(bg) = snapshot.get("background").and_then(|b| b.as_object()) {
            if bg.get("id").and_then(|v| v.as_str()) == Some(task_id.as_str())
                && bg.get("status").and_then(|v| v.as_str()) != Some("running")
            {
                assert_eq!(bg["status"], "done");
                assert_eq!(bg["pushed"], true);
                finished = true;
                break;
            }
        }
    }
    assert!(finished, "background sync did not finish");
}

#[test]
fn rejects_invalid_paths_and_unknown_ops() {
    let env = create_repo();
    let ops = Operations::new(AiSettings::default());
    let err = call(&ops, "nope", json!({})).unwrap_err();
    assert_eq!(err.code, "invalid-params");
    let err = call(&ops, "diff", json!({"cwd": env.repo, "mode": "worktree", "path": "../etc/passwd"})).unwrap_err();
    assert_eq!(err.code, "invalid-params");
    let err = call(&ops, "commit", json!({"cwd": env.repo, "message": "x"})).unwrap_err();
    assert_eq!(err.code, "nothing-to-commit");
}

#[test]
fn clone_repo_from_local_remote_and_reports_conflicts() {
    let env = create_repo();
    let ops = Operations::new(AiSettings::default());
    let parent = tmp_dir("wdx-clone-parent");

    let error = call(&ops, "cloneRepo", json!({"url": "-u foo", "parent": parent})).unwrap_err();
    assert_eq!(error.code, "invalid-params");
    let error = call(&ops, "cloneRepo", json!({"url": "not a url", "parent": parent})).unwrap_err();
    assert_eq!(error.code, "invalid-params");
    let error = call(&ops, "cloneRepo", json!({"url": env.remote, "parent": parent.join("missing")})).unwrap_err();
    assert_eq!(error.code, "invalid-params");

    let result = call(&ops, "cloneRepo", json!({"url": env.remote, "parent": parent})).unwrap();
    let dest = PathBuf::from(result["path"].as_str().unwrap());
    assert_eq!(dest, parent.join("remote"));
    assert_eq!(result["name"], "remote");
    assert!(dest.join(".git").is_dir());
    assert_eq!(std::fs::read_to_string(dest.join("README.md")).unwrap(), "# repo\n");
    assert_eq!(git(&dest, &["remote", "get-url", "origin"]).trim(), env.remote.to_str().unwrap());

    // Cloning onto an existing destination must fail cleanly instead of overwriting it.
    let error = call(&ops, "cloneRepo", json!({"url": env.remote, "parent": parent})).unwrap_err();
    assert_eq!(error.code, "already-exists");

    // A failed clone leaves neither a partial destination nor a staging directory behind.
    let bad_parent = tmp_dir("wdx-clone-bad");
    let error = call(&ops, "cloneRepo", json!({"url": parent.join("missing-repo"), "parent": bad_parent})).unwrap_err();
    assert_ne!(error.code, "already-exists");
    let leftovers: Vec<String> = std::fs::read_dir(&bad_parent)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|e| e.file_name().to_string_lossy().to_string()))
        .collect();
    assert!(leftovers.is_empty(), "failed clone left files behind: {leftovers:?}");

    // Absolute local paths with spaces are accepted as clone URLs.
    let spaced_parent = tmp_dir("wdx-clone-spaced");
    let spaced_remote = spaced_parent.join("with space.git");
    std::fs::create_dir_all(&spaced_remote).unwrap();
    git(&spaced_remote, &["init", "--bare", "-q", "-b", "main"]);
    git(&env.repo, &["push", "-q", remote_into(&spaced_remote), "main"]);
    let spaced_target = tmp_dir("wdx-clone-spaced-target");
    let result = call(&ops, "cloneRepo", json!({"url": spaced_remote, "parent": spaced_target})).unwrap();
    assert!(Path::new(result["path"].as_str().unwrap()).join(".git").is_dir());
}

fn remote_into(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn create_repo_writes_templates_and_initial_commit() {
    let _env_guard = GIT_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ops = Operations::new(AiSettings::default());
    let parent = tmp_dir("wdx-create-parent");
    let gitconfig = parent.join("gitconfig");
    std::fs::write(&gitconfig, "[user]\n\tname = Test User\n\temail = test@example.com\n").unwrap();
    let previous = std::env::var_os("GIT_CONFIG_GLOBAL");
    std::env::set_var("GIT_CONFIG_GLOBAL", &gitconfig);

    let result = call(
        &ops,
        "createRepo",
        json!({
            "parent": parent,
            "name": "demo",
            "description": "A demo repository",
            "readme": true,
            "gitignore": "rust",
            "license": "mit",
        }),
    )
    .unwrap();
    let dest = PathBuf::from(result["path"].as_str().unwrap());
    assert_eq!(dest, parent.join("demo"));
    assert_eq!(result["committed"], true);
    assert!(result["commitSkipped"].is_null());
    assert_eq!(result["license"], "MIT");
    let readme = std::fs::read_to_string(dest.join("README.md")).unwrap();
    assert!(readme.contains("# demo"));
    assert!(readme.contains("A demo repository"));
    assert!(readme.contains("## License"));
    assert!(readme.contains("[LICENSE](LICENSE)"));
    let gitignore = std::fs::read_to_string(dest.join(".gitignore")).unwrap();
    assert!(gitignore.contains("target"));
    assert!(gitignore.contains("# Generated by Cargo"));
    let license = std::fs::read_to_string(dest.join("LICENSE")).unwrap();
    assert!(license.contains("MIT License"));
    assert!(license.contains("Test User"));
    assert!(!license.contains("[year]"));
    assert!(!license.contains("[fullname]"));
    assert_eq!(git(&dest, &["log", "-1", "--pretty=%s"]).trim(), "Initial commit");
    assert_eq!(git(&dest, &["status", "--porcelain"]).trim(), "");
    assert_eq!(git(&dest, &["symbolic-ref", "--short", "HEAD"]).trim(), "main");
    let snap = call(&ops, "snapshot", json!({"cwd": dest})).unwrap();
    assert_eq!(snap["repo"]["isRepo"], true);
    assert_eq!(snap["status"]["clean"], true);
    assert_eq!(snap["repo"]["branch"], "main");

    // Same name again is rejected; bad names / template ids are rejected before creating anything.
    let error = call(&ops, "createRepo", json!({"parent": parent, "name": "demo", "readme": true})).unwrap_err();
    assert_eq!(error.code, "already-exists");
    for bad_name in ["", "a/b", "a\\b", "..", "name.", "bad:name"] {
        let error = call(&ops, "createRepo", json!({"parent": parent, "name": bad_name})).unwrap_err();
        assert_eq!(error.code, "invalid-params", "name {bad_name:?}");
    }
    let error = call(&ops, "createRepo", json!({"parent": parent, "name": "x", "gitignore": "unknown"})).unwrap_err();
    assert_eq!(error.code, "invalid-params");
    assert!(!parent.join("x").exists());
    let error = call(&ops, "createRepo", json!({"parent": parent, "name": "y", "license": "unknown"})).unwrap_err();
    assert_eq!(error.code, "invalid-params");
    assert!(!parent.join("y").exists());

    // Without a README no initial commit is attempted.
    let result = call(&ops, "createRepo", json!({"parent": parent, "name": "no-readme", "readme": false, "license": "bsd-3-clause"})).unwrap();
    assert_eq!(result["committed"], false);
    let dest = parent.join("no-readme");
    assert!(dest.join("LICENSE").is_file());
    assert!(!dest.join("README.md").exists());
    let snap = call(&ops, "snapshot", json!({"cwd": dest})).unwrap();
    assert_eq!(snap["repo"]["isRepo"], true);
    assert_eq!(snap["repo"]["initial"], true);
    assert_eq!(snap["status"]["clean"], false);

    // Apache and GPL placeholders are filled in.
    for id in ["apache-2.0", "gpl-3.0", "mpl-2.0"] {
        let result = call(&ops, "createRepo", json!({"parent": parent, "name": format!("lic-{id}"), "readme": false, "license": id})).unwrap();
        let text = std::fs::read_to_string(Path::new(result["path"].as_str().unwrap()).join("LICENSE")).unwrap();
        assert!(text.len() > 1000, "{id} license should be a full text");
        assert!(!text.contains("[yyyy]"), "{id}");
        assert!(!text.contains("[name of copyright owner]"), "{id}");
    }

    match previous {
        Some(value) => std::env::set_var("GIT_CONFIG_GLOBAL", value),
        None => std::env::remove_var("GIT_CONFIG_GLOBAL"),
    }
}

#[test]
fn create_repo_skips_initial_commit_without_git_identity() {
    let _env_guard = GIT_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ops = Operations::new(AiSettings::default());
    let parent = tmp_dir("wdx-create-no-identity");
    let gitconfig = parent.join("empty-gitconfig");
    std::fs::write(&gitconfig, "").unwrap();
    let previous = std::env::var_os("GIT_CONFIG_GLOBAL");
    std::env::set_var("GIT_CONFIG_GLOBAL", &gitconfig);

    let result = call(&ops, "createRepo", json!({"parent": parent, "name": "solo", "readme": true})).unwrap();
    assert_eq!(result["committed"], false);
    assert_eq!(result["commitSkipped"], "identity");
    let dest = Path::new(result["path"].as_str().unwrap());
    assert!(dest.join("README.md").is_file());
    assert!(dest.join(".git").is_dir());
    assert_eq!(git(dest, &["status", "--porcelain"]).trim(), "?? README.md");

    match previous {
        Some(value) => std::env::set_var("GIT_CONFIG_GLOBAL", value),
        None => std::env::remove_var("GIT_CONFIG_GLOBAL"),
    }
}

#[test]
fn map_github_repos_parses_api_items() {
    let body = r#"[
        {"full_name":"octo/demo","clone_url":"https://github.com/octo/demo.git","ssh_url":"git@github.com:octo/demo.git","private":true,"archived":false,"description":"Demo","default_branch":"main"},
        {"full_name":"octo/old","clone_url":"https://github.com/octo/old.git","private":false,"archived":true,"description":null},
        {"full_name":"broken"}
    ]"#;
    let value = wdx_core::operations::map_github_repos(body).unwrap();
    let repos = value["repos"].as_array().unwrap();
    assert_eq!(repos.len(), 2);
    assert_eq!(repos[0]["fullName"], "octo/demo");
    assert_eq!(repos[0]["cloneUrl"], "https://github.com/octo/demo.git");
    assert_eq!(repos[0]["private"], true);
    assert_eq!(repos[0]["archived"], false);
    assert_eq!(repos[0]["description"], "Demo");
    assert_eq!(repos[1]["archived"], true);
    assert_eq!(repos[1]["description"], "");

    let error = wdx_core::operations::map_github_repos("not json").unwrap_err();
    assert_eq!(error.code, "network");
    let error = wdx_core::operations::map_github_repos("{\"message\":\"Bad credentials\"}").unwrap_err();
    assert_eq!(error.code, "network");
}
