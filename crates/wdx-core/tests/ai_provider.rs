//! AI provider integration tests with a local mock HTTP endpoint.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use wdx_core::config::AiSettings;
use wdx_core::operations::Operations;

fn tmp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(cwd: &Path, args: &[&str]) {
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
    assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
}

fn repo_with_changes() -> PathBuf {
    let dir = tmp_dir("wdx-ai-test");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test User"]);
    std::fs::write(repo.join("README.md"), "# demo\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: initial commit"]);
    std::fs::write(repo.join("alpha.txt"), "alpha\n").unwrap();
    std::fs::write(repo.join("beta.txt"), "beta\n").unwrap();
    repo
}

fn start_mock_server(content: &'static str) -> (String, std::thread::JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let mut requests = 0usize;
        // Serve the single expected request, then stop.
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < deadline && requests < 1 {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        match stream.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(n) => {
                                buf.extend_from_slice(&chunk[..n]);
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                                    let len = head
                                        .lines()
                                        .find_map(|l| l.strip_prefix("content-length:"))
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                        .unwrap_or(0);
                                    if buf.len() >= pos + 4 + len {
                                        break;
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let body = json!({
                        "id": "chatcmpl-mock",
                        "object": "chat.completion",
                        "choices": [{
                            "index": 0,
                            "message": {"role": "assistant", "content": content},
                            "finish_reason": "stop"
                        }]
                    });
                    let payload = body.to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                    requests += 1;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        requests
    });
    (format!("http://{}", addr), handle)
}

#[test]
fn ai_commit_uses_openai_compatible_endpoint() {
    let repo = repo_with_changes();
    let content = "feat: add alpha and beta files\n\nAdds two small text files to exercise the AI commit flow.\n\n- Create alpha.txt and beta.txt\n- Keep the existing README unchanged";
    let (base, server) = start_mock_server(content);
    let settings = AiSettings {
        provider: "openai".into(),
        openai_base_url: base,
        openai_api_key: "test-key".into(),
        openai_model: "mock-model".into(),
        ..AiSettings::default()
    };
    let ops = Operations::new(settings);
    let out = ops
        .handle(
            "aiCommit",
            json!({"cwd": repo, "paths": ["alpha.txt", "beta.txt"], "hint": ""}),
        )
        .expect("aiCommit");
    assert_eq!(out["subject"], "feat: add alpha and beta files");
    assert_eq!(out["fallback"], false);
    assert_eq!(out["model"], "openai/mock-model");
    assert!(out["body"].as_str().unwrap().contains("Create alpha.txt"));
    let served = server.join().unwrap();
    assert!(served >= 1);
    // The operation must never commit on the user's behalf.
    let log = Command::new("git")
        .args(["log", "-1", "--pretty=%s"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "chore: initial commit");
}

#[test]
fn ai_commit_falls_back_when_provider_is_unavailable() {
    // Point at a closed local port so the provider cannot answer.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let repo = repo_with_changes();
    let settings = AiSettings {
        provider: "openai".into(),
        openai_base_url: format!("http://{}", addr),
        openai_api_key: "test-key".into(),
        openai_model: "mock-model".into(),
        ..AiSettings::default()
    };
    let ops = Operations::new(settings);
    let out: Value = ops
        .handle("aiCommit", json!({"cwd": repo, "paths": ["alpha.txt", "beta.txt"]}))
        .expect("fallback response");
    assert_eq!(out["fallback"], true);
    assert!(out["subject"].as_str().unwrap().starts_with("chore:"));
}

#[cfg(unix)]
#[test]
fn ai_commit_can_use_a_logged_in_local_cli() {
    use std::os::unix::fs::PermissionsExt;
    let repo = repo_with_changes();
    let bin = tmp_dir("wdx-cli-bin");
    let script = bin.join("claude");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' 'feat: add alpha and beta files' '' 'Adds two small text files to exercise the CLI provider.' '' '- Create alpha.txt and beta.txt' '- Keep README unchanged'\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let old_path = std::env::var("PATH").unwrap_or_default();
    std::env::set_var("PATH", format!("{}:{}", bin.display(), old_path));
    let mut settings = AiSettings::default();
    settings.provider = "claude".into();
    settings.model = "default".into();
    let ops = Operations::new(settings);
    let result = ops.handle("aiCommit", json!({"cwd": repo, "paths": ["alpha.txt", "beta.txt"]}));
    std::env::set_var("PATH", old_path);
    let out = result.expect("cli aiCommit");
    assert_eq!(out["subject"], "feat: add alpha and beta files");
    assert_eq!(out["fallback"], false);
}


#[test]
fn ai_resolve_writes_merged_content_for_a_conflict() {
    let env = tmp_dir("wdx-ai-conflict");
    let repo = env.join("repo");
    let clone = env.join("clone");
    let remote = env.join("remote.git");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "--bare", "-q", "-b", "main"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test User"]);
    std::fs::write(repo.join("note.txt"), "base\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "chore: base"]);
    git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    git(&env, &["clone", "-q", remote.to_str().unwrap(), clone.to_str().unwrap()]);
    git(&clone, &["config", "user.email", "clone@example.com"]);
    git(&clone, &["config", "user.name", "Clone User"]);

    std::fs::write(clone.join("note.txt"), "remote\n").unwrap();
    git(&clone, &["commit", "-qam", "feat: remote side"]);
    git(&clone, &["push", "-q"]);
    std::fs::write(repo.join("note.txt"), "local\n").unwrap();
    git(&repo, &["commit", "-qam", "feat: local side"]);

    let (base_url, server) = start_mock_server("merged from ai\n");
    let settings = AiSettings {
        provider: "openai".into(),
        openai_base_url: base_url,
        openai_api_key: "test-key".into(),
        openai_model: "mock-model".into(),
        ..AiSettings::default()
    };
    let ops = Operations::new(settings);
    let sync = ops.handle("sync", json!({"cwd": repo})).unwrap();
    assert_eq!(sync["conflict"], true);

    // Preview does not write anything.
    let preview = ops
        .handle("aiResolve", json!({"cwd": repo, "path": "note.txt", "apply": false}))
        .unwrap();
    assert_eq!(preview["suggested"], "merged from ai\n");
    assert!(std::fs::read_to_string(repo.join("note.txt")).unwrap().contains("<<<<<<<"));
    server.join().unwrap();

    // A fresh mock serves the apply call.
    let (base_url, server) = start_mock_server("merged from ai\n");
    let mut settings = AiSettings::default();
    settings.provider = "openai".into();
    settings.openai_base_url = base_url;
    settings.openai_api_key = "test-key".into();
    settings.openai_model = "mock-model".into();
    ops.set_settings(settings);
    let applied = ops
        .handle("aiResolve", json!({"cwd": repo, "path": "note.txt", "apply": true}))
        .unwrap();
    assert_eq!(applied["resolved"], true);
    assert_eq!(applied["unmerged"], 0);
    assert_eq!(std::fs::read_to_string(repo.join("note.txt")).unwrap(), "merged from ai\n");
    server.join().unwrap();
    let cont = ops.handle("continueOperation", json!({"cwd": repo})).unwrap();
    assert_eq!(cont["conflict"], false);
}
