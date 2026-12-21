//! WDX Git — a native Git panel for any AI harness, built with Rune.

#![forbid(unsafe_code)]

mod icons;
mod state;
mod update;
mod view;

use rune::{App, AppSpec, ColorScheme, CpuFirst, MenuItem, Tx};

/// Bundled UI font: Inter (built into Rune) is replaced with a subset of Noto Sans SC
/// (SIL Open Font License) covering ASCII, GB2312, CJK punctuation and the UI symbols.
/// Keeping CJK glyphs in an app-owned font avoids loading Apple's 78 MB PingFang collection
/// (and falling back to system fonts) at startup, which otherwise dominates the process
/// memory footprint.
const APP_FONTS: &[&[u8]] = &[include_bytes!("../assets/NotoSansSC-ui-subset.ttf")];
const APP_FAMILIES: (&str, &str) = ("Noto Sans SC", "ui-monospace");
use state::{AppState, Event, now_ms};
use wdx_core::config::Config;

fn app_init() -> AppState {
    AppState::new()
}

fn setup(s: &mut AppState, waker: rune::Waker) {
    s.set_waker(waker);
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    loop {
        let event: Option<Event> = {
            let mut queue = s.shared.queue.lock().unwrap();
            queue.pop_front()
        };
        let Some(event) = event else { break };
        s.event_changed = true;
        s.apply_event(event, tx);
        if s.event_changed {
            changed = true;
        }
    }

    if s.quit_after_update {
        tx.quit();
        return false;
    }

    // Check GitHub Releases once shortly after launch (never in snapshots/CI).
    if !s.update_auto_checked && !update::headless() && now >= 3.0 {
        s.update_auto_checked = true;
        if s.cfg.auto_check_updates && matches!(s.update, state::UpdateState::Idle) {
            s.check_updates();
            changed = true;
        }
    }

    // Auto-dismiss toasts with a TTL.
    if let Some(toast) = &s.toast {
        if let Some(expires_at) = toast.expires_at {
            if now_ms() >= expires_at {
                s.toast = None;
                changed = true;
            }
        }
    }

    // Scheduled polling: selected repository snapshot (8s idle, 1.5s while a
    // background sync runs) and repository overviews (30s).
    if now >= s.next_poll_at {
        if s.selected.is_some() && !s.snapshot_inflight {
            let fast = s.background_running();
            s.request_snapshot(false, false);
            s.next_poll_at = now + if fast { 1.5 } else { 8.0 };
        } else if s.selected.is_none() {
            s.next_poll_at = now + 8.0;
        } else {
            // A snapshot is in flight; its completion wakes us, and this is
            // only a safety net in case the wake was missed.
            s.next_poll_at = now + 0.4;
        }
    }
    if s.cfg.repos.is_empty() {
        s.next_overview_at = now + 30.0;
    } else if now >= s.next_overview_at {
        if !s.overview_inflight {
            s.request_overview(false);
            s.next_overview_at = now + 30.0;
        } else {
            s.next_overview_at = now + 0.5;
        }
    }

    // Always arm the next timer wake, even on frames where state changed; a
    // changed frame redraws once and would otherwise leave later refreshes and
    // toast expiry asleep.
    let mut wake = f64::INFINITY;
    if s.selected.is_some() {
        wake = wake.min(s.next_poll_at);
    }
    if !s.cfg.repos.is_empty() {
        wake = wake.min(s.next_overview_at);
    }
    if let Some(toast) = &s.toast {
        if let Some(expires_at) = toast.expires_at {
            let remaining = (expires_at.saturating_sub(now_ms()) as f64) / 1000.0;
            wake = wake.min(now + remaining.max(0.1));
        }
    }
    if wake.is_finite() {
        tx.wake_at(wake);
    }
    if changed {
        tx.instant();
        true
    } else {
        false
    }
}
fn about(s: &mut AppState, _: &mut Tx) {
    s.open_settings();
}

fn open_add_dialog(tx: &mut Tx) {
    tx.open_folder(
        rune::FileDialogOptions { title: "Add existing repository".into(), ..Default::default() },
        |s: &mut AppState, res, tx| match res {
            Ok(Some(path)) => {
                s.add_repo(path.to_string_lossy().to_string());
                tx.focus("tab-commit", true);
            }
            Ok(None) => {}
            Err(error) => {
                let zh = s.zh();
                let text = if zh {
                    format!("无法打开文件夹选择窗口：{}", error.0)
                } else {
                    format!("Could not open the folder picker: {}", error.0)
                };
                s.toast("error", text, "", None);
            }
        },
    );
}

fn menu_items(zh: bool) -> Vec<MenuItem<AppState>> {
    let file_items: Vec<MenuItem<AppState>> = vec![
        MenuItem::new(if zh { "克隆仓库…" } else { "Clone Repository…" }, |s: &mut AppState, _: &mut Tx| {
            s.open_clone_dialog();
        })
        .id("menu-clone-repo")
        .key_equivalent("cmd+shift+o".parse().expect("cmd+shift+o")),
        MenuItem::new(if zh { "新建仓库…" } else { "New Repository…" }, |s: &mut AppState, _: &mut Tx| {
            s.open_create_dialog();
        })
        .id("menu-new-repo")
        .key_equivalent("cmd+n".parse().expect("cmd+n")),
        MenuItem::new(if zh { "添加已有仓库…" } else { "Add Existing Repository…" }, |s: &mut AppState, tx: &mut Tx| {
            if s.add_dialog.is_some() || s.settings_open || s.conflict.is_some() {
                return;
            }
            open_add_dialog(tx);
        })
        .id("menu-add-repo")
        .key_equivalent("cmd+o".parse().expect("cmd+o")),
        MenuItem::new(if zh { "设置…" } else { "Settings…" }, |s: &mut AppState, _: &mut Tx| s.open_settings())
            .id("menu-settings")
            .key_equivalent("cmd+,".parse().expect("cmd+,")),
        MenuItem::separator(),
        MenuItem::new(if zh { "退出 WDX Git" } else { "Quit WDX Git" }, |_, tx| tx.quit())
            .id("menu-quit")
            .key_equivalent("cmd+q".parse().expect("cmd+q")),
    ];
    let view_items: Vec<MenuItem<AppState>> = vec![
        MenuItem::with_action(if zh { "提交" } else { "Commit" }, |s: &mut AppState, _: &mut Tx| s.switch_tab(state::Tab::Commit)).id("menu-tab-commit"),
        MenuItem::with_action(if zh { "变更" } else { "Changes" }, |s: &mut AppState, _: &mut Tx| s.switch_tab(state::Tab::Changes)).id("menu-tab-changes"),
        MenuItem::with_action(if zh { "历史" } else { "History" }, |s: &mut AppState, _: &mut Tx| s.switch_tab(state::Tab::History)).id("menu-tab-history"),
        MenuItem::with_action(if zh { "仓库" } else { "Repository" }, |s: &mut AppState, _: &mut Tx| s.switch_tab(state::Tab::Repo)).id("menu-tab-repo"),
        MenuItem::separator(),
        MenuItem::with_action(if zh { "刷新" } else { "Refresh" }, |s: &mut AppState, _: &mut Tx| {
            s.request_snapshot(true, true);
            s.request_graph(s.graph_all);
            s.request_overview(true);
        })
        .id("menu-refresh")
        .key_equivalent("cmd+r".parse().expect("cmd+r")),
    ];
    let repo_items: Vec<MenuItem<AppState>> = vec![
        MenuItem::with_action(if zh { "同步" } else { "Sync" }, |s: &mut AppState, _: &mut Tx| s.start_sync("sync", true)).id("menu-sync"),
        MenuItem::with_action(if zh { "获取远端更新" } else { "Fetch" }, |s: &mut AppState, _: &mut Tx| s.start_fetch()).id("menu-fetch"),
        MenuItem::with_action(if zh { "推送" } else { "Push" }, |s: &mut AppState, _: &mut Tx| s.start_sync("push", true)).id("menu-push"),
        MenuItem::with_action(if zh { "拉取" } else { "Pull" }, |s: &mut AppState, _: &mut Tx| s.start_sync("pull", false)).id("menu-pull"),
    ];
    vec![
        MenuItem::about(if zh { "关于 WDX Git" } else { "About WDX Git" }, about).id("menu-about"),
        MenuItem::submenu(if zh { "文件" } else { "File" }, file_items).id("menu-file"),
        MenuItem::submenu(if zh { "视图" } else { "View" }, view_items).id("menu-view"),
        MenuItem::submenu(if zh { "仓库" } else { "Repository" }, repo_items).id("menu-repository"),
    ]
}
fn main() {
    rune::set_app_id("com.wdxtub.wdx-git-gui");
    if !rune::is_headless() && !rune::single_instance("com.wdxtub.wdx-git-gui") {
        return;
    }
    let mut cfg = Config::load();
    // `wdx-git-gui <path>` or `--repo <path>`: open (and remember) a repository
    // without clicking through the folder picker.
    let args = rune::extra_args();
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let candidate = if arg == "--repo" {
            iter.next().cloned()
        } else if let Some(rest) = arg.strip_prefix("--repo=") {
            Some(rest.to_string())
        } else if !arg.starts_with('-') {
            Some(arg.clone())
        } else {
            None
        };
        if let Some(path) = candidate {
            let path = std::path::Path::new(&path);
            if path.is_dir() {
                let normalized = wdx_core::config::normalize_repo_path(&path.to_string_lossy());
                cfg.ensure_repo(&normalized);
                cfg.selected_repo = Some(normalized);
            }
        }
    }
    let scheme = match cfg.theme.as_str() {
        "light" => ColorScheme::Light,
        "dark" => ColorScheme::Dark,
        _ => ColorScheme::System,
    };
    let spec = AppSpec::<AppState> {
        min_size: Some((760.0, 520.0)),
        scenes: &[
            ("default", |_| {}),
            ("welcome", |s| {
                s.cfg.repos.clear();
                s.cfg.selected_repo = None;
                s.selected = None;
                s.snapshot = None;
            }),
            ("settings", |s| s.open_settings()),
            ("dark", |s| s.cfg.theme = "dark".into()),
            ("light", |s| s.cfg.theme = "light".into()),
        ],
        setup: Some(setup),
        poll: Some(poll),
        fonts: APP_FONTS,
        families: APP_FAMILIES,
        ..AppSpec::new("WDX Git", (1180.0, 780.0), app_init, view::view)
    };
    // Dock / taskbar icon, also embedded in bundles via rune.toml.
    let _ = rune::set_app_icon(include_bytes!("../assets/icon.png").to_vec());
    // The UI redraws only on input and periodic data refreshes, so a CPU-painted window
    // stays responsive while avoiding the Metal device and IOSurface backbuffers (~45 MB).
    let base = App::new(spec)
        .color_scheme(scheme)
        .cpu_first(CpuFirst::Only);
    let zh = cfg.prefers_zh();
    let app = menu_items(zh).into_iter().fold(base, App::menu_item);
    let init_cfg = cfg.clone();
    app.init(move || AppState::with_config(init_cfg))
        .on_ready(|_| {})
        .run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Action, Event, Retry, Tab};
    use rune::{Env, Runtime};
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Once;
    use std::time::Duration;
    use wdx_core::operations::Operations;

    fn isolate_config() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let dir = tmp_dir("wdx-gui-config");
            std::env::set_var("WDX_CONFIG_DIR", dir);
        });
    }

    fn test_state() -> AppState {
        isolate_config();
        let mut cfg = Config::default();
        cfg.repos.clear();
        cfg.selected_repo = None;
        cfg.language = "en".into();
        cfg.theme = "light".into();
        AppState::with_config(cfg)
    }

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
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    struct RemoteRepo {
        _base: PathBuf,
        repo: PathBuf,
        remote: PathBuf,
    }

    fn create_remote_repo() -> RemoteRepo {
        let base = tmp_dir("wdx-gui-remote");
        let repo = base.join("repo");
        let remote = base.join("remote.git");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "--bare", "-q", "-b", "main"]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Test User"]);
        std::fs::write(repo.join("README.md"), "# demo\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "chore: initial commit"]);
        git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        RemoteRepo { _base: base, repo, remote }
    }

    fn clone_repo(env: &RemoteRepo) -> PathBuf {
        let path = tmp_dir("wdx-gui-clone");
        let path = path.join("clone");
        git(env._base.as_path(), &["clone", "-q", env.remote.to_str().unwrap(), path.to_str().unwrap()]);
        git(&path, &["config", "user.email", "clone@example.com"]);
        git(&path, &["config", "user.name", "Clone User"]);
        path
    }

    fn state_for_repo(repo: &Path) -> AppState {
        isolate_config();
        let mut cfg = Config::default();
        cfg.repos = vec![repo.to_string_lossy().to_string()];
        cfg.selected_repo = Some(repo.to_string_lossy().to_string());
        cfg.language = "en".into();
        cfg.theme = "light".into();
        cfg.push_after_commit = false;
        cfg.auto_resolve_conflicts = false;
        let mut state = AppState::with_config(cfg);
        let snapshot = state.shared.ops.handle("snapshot", json!({"cwd": repo})).unwrap();
        state.snapshot = Some(snapshot);
        state
    }

    fn pump_until(
        rt: &mut Runtime<AppState>,
        timeout_ms: u64,
        mut done: impl FnMut(&AppState, &Path) -> bool,
        repo: &Path,
    ) {
        let start = std::time::Instant::now();
        let mut virtual_now = 0.0f64;
        loop {
            virtual_now += 0.4;
            rt.update(|s, tx| {
                let _ = poll(s, virtual_now, tx);
            });
            rt.frame(0.0);
            if done(&rt.state, repo) {
                return;
            }
            if start.elapsed() > Duration::from_millis(timeout_ms) {
                panic!("timed out waiting for UI state; snapshot={:?}", rt.state.snapshot.as_ref().map(|v| v["repo"].clone()));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn repo_state() -> (AppState, PathBuf) {
        isolate_config();
        let dir = tmp_dir("wdx-gui-test");
        let repo = dir.join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Test User"]);
        std::fs::write(repo.join("README.md"), "# demo\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "chore: initial commit"]);
        std::fs::write(repo.join("src/a.txt"), "one\ntwo\n").unwrap();
        let mut cfg = Config::default();
        cfg.repos = vec![repo.to_string_lossy().to_string()];
        cfg.selected_repo = Some(repo.to_string_lossy().to_string());
        cfg.language = "en".into();
        cfg.theme = "light".into();
        let mut state = AppState::with_config(cfg.clone());
        let snapshot = state
            .shared
            .ops
            .handle("snapshot", json!({"cwd": repo}))
            .unwrap();
        state.snapshot = Some(snapshot);
        (state, repo)
    }

    fn pump(rt: &mut Runtime<AppState>) {
        rt.update(|s, tx| {
            loop {
                let event: Option<Event> = s.shared.queue.lock().unwrap().pop_front();
                let Some(event) = event else { break };
                s.apply_event(event, tx);
            }
        });
        rt.frame(0.0);
    }

    #[test]
    fn welcome_screen_renders_without_repositories() {
        let mut rt = Runtime::new(test_state(), view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("welcome").is_some());
        assert!(rt.find("welcome-add").is_some());
        assert!(rt.find("sidebar").is_some());
    }

    #[test]
    fn settings_open_and_escape_closes() {
        let mut rt = Runtime::new(test_state(), view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("settings-btn").expect("settings button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.settings_open);
        assert!(rt.find("settings-dialog").is_some());
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() });
        rt.frame(0.0);
        assert!(!rt.state.settings_open);
    }

    #[test]
    fn settings_pages_navigate_theme_and_search() {
        let mut rt = Runtime::new(test_state(), view::view, (1440.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| {
            s.selected = Some("/nonexistent".into());
            s.open_settings();
        });
        rt.frame(0.0);
        assert_eq!(rt.state.settings_category, "general");
        // Model configuration lives in its own pages.
        let (x, y) = rt.find("settings-nav-models").expect("models nav");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.settings_category, "models");
        assert!(rt.find("models-filter").is_some());
        assert!(rt.find("repo-commit-prompt").is_some());

        let (x, y) = rt.find("settings-nav-providers").expect("providers nav");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.settings_category, "providers");
        assert!(rt.find("provider-magpie").is_some());
        assert!(rt.find("provider-add-custom").is_some());
        let first_id = rt.state.cfg.ai.custom_providers[0].id.clone();
        assert_eq!(rt.state.set_provider, format!("custom:{first_id}"));
        assert!(rt.find("custom-name").is_some());
        assert!(rt.find("custom-format-openai").is_some());
        assert!(rt.find("custom-format-anthropic").is_some());
        // Switching the format keeps the same custom provider.
        let (x, y) = rt.find("custom-format-anthropic").expect("anthropic format tab");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.set_provider, format!("custom:{first_id}"));
        assert_eq!(rt.state.cfg.ai.custom_providers[0].format, "anthropic");
        let (x, y) = rt.find("custom-format-openai").expect("openai format tab");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.cfg.ai.custom_providers[0].format, "openai");
        assert!(rt.find("custom-base").is_some());
        assert!(rt.find("custom-key-reveal").is_some());

        // Multiple custom providers can coexist and be selected independently.
        let (x, y) = rt.find("provider-add-custom").expect("add custom provider");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.cfg.ai.custom_providers.len(), 2);
        let second_id = rt.state.cfg.ai.custom_providers[1].id.clone();
        assert_eq!(rt.state.set_provider, format!("custom:{second_id}"));
        let (x, y) = rt.find(&format!("provider-{first_id}")).expect("first provider option");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.set_provider, format!("custom:{first_id}"));
        let (x, y) = rt.find(&format!("provider-remove-{second_id}")).expect("remove provider");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.cfg.ai.custom_providers.len(), 1);

        // Appearance uses preview tiles that apply the theme immediately.
        let (x, y) = rt.find("settings-nav-appearance").expect("appearance nav");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let (x, y) = rt.find("theme-dark").expect("dark theme tile");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.cfg.theme, "dark");

        // Sidebar search jumps straight to the matching page.
        rt.update(|s, _| s.settings_query.replace_text("主题"));
        rt.frame(0.0);
        assert!(rt.find("settings-hit-appearance-0").is_some());
        let (x, y) = rt.find("settings-hit-appearance-0").expect("search hit");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.settings_category, "appearance");
        assert!(rt.state.settings_query.text.is_empty());
    }

    #[test]
    fn updater_state_handles_newer_older_and_failure() {
        let mut rt = Runtime::new(test_state(), view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let release = |version: &str| {
            serde_json::json!({
                "version": version,
                "url": "https://github.com/wdxtub/wdx-git-gui/releases",
                "assetUrl": "https://example.test/WDX-Git-macos.zip",
                "assetName": "WDX-Git-macos.zip",
                "notes": "- fixes"
            })
        };
        let ok = release("99.0.0");
        rt.update(|s, tx| {
            s.apply_event(
                crate::state::Event {
                    action: crate::state::Action::UpdateCheck,
                    repo: String::new(),
                    result: Ok(ok),
                },
                tx,
            );
        });
        match &rt.state.update {
            crate::state::UpdateState::Available(info) => assert_eq!(info.version, "99.0.0"),
            other => panic!("expected available update, got {other:?}"),
        }
        // The About page shows the update status and install button.
        rt.update(|s, _| {
            s.open_settings();
            s.settings_category = "about".into();
        });
        rt.frame(0.0);
        assert!(rt.find("settings-update-status").is_some());
        assert!(rt.find("update-release-page").is_some());

        let old = release("0.0.1");
        rt.update(|s, tx| {
            s.apply_event(
                crate::state::Event {
                    action: crate::state::Action::UpdateCheck,
                    repo: String::new(),
                    result: Ok(old),
                },
                tx,
            );
        });
        assert_eq!(rt.state.update, crate::state::UpdateState::UpToDate);
        rt.frame(0.0);
        assert!(rt.find("update-check").is_some());

        rt.update(|s, tx| {
            s.apply_event(
                crate::state::Event {
                    action: crate::state::Action::UpdateCheck,
                    repo: String::new(),
                    result: Err(wdx_core::git::GitError {
                        code: "update".into(),
                        message: "network down".into(),
                        stderr: String::new(),
                        stdout: String::new(),
                        exit_code: None,
                        data: None,
                    }),
                },
                tx,
            );
        });
        assert_eq!(rt.state.update, crate::state::UpdateState::Failed("network down".into()));
    }

    #[test]
    fn default_tab_preference_is_applied() {
        let mut rt = Runtime::new(test_state(), view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| {
            s.cfg.default_tab = "history".into();
            s.apply_default_tab();
        });
        assert_eq!(rt.state.tab, Tab::History);
        rt.update(|s, _| {
            s.cfg.default_tab = "changes".into();
            s.apply_default_tab();
        });
        assert_eq!(rt.state.tab, Tab::Changes);
    }

    #[test]
    fn tab_buttons_switch_tabs() {
        let mut rt = Runtime::new(test_state(), view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| s.selected = Some("/nonexistent".into()));
        rt.frame(0.0);
        assert_eq!(rt.state.tab, Tab::Commit);
    }

    #[test]
    fn commit_tab_lists_changes_checked_by_default_and_commits_from_ui() {
        let (state, repo) = repo_state();
        let mut rt = Runtime::new(state, view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("ai-card").is_some());
        assert!(rt.find("write-myself").is_some());
        assert!(rt.find("commit-file-src/a.txt").is_some());
        assert_eq!(rt.state.selected_paths(), vec!["src/a.txt".to_string()]);
        assert!(rt.find("commit-summary").is_none());

        // Checkbox toggles commit selection without hiding the file.
        let (cx, cy) = rt.find("commit-check-src/a.txt").expect("checkbox");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(rt.state.selected_paths().is_empty());
        let (cx, cy) = rt.find("commit-check-src/a.txt").expect("checkbox");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert_eq!(rt.state.selected_paths(), vec!["src/a.txt".to_string()]);

        let (wx, wy) = rt.find("write-myself").expect("write myself");
        rt.pointer_down(wx, wy);
        rt.pointer_up(wx, wy);
        rt.frame(0.0);
        assert!(rt.state.ai_editing);
        assert!(rt.find("commit-summary").is_some());

        rt.update(|s, _| {
            s.commit_summary.replace_text("feat: add source file");
            s.message_edited = true;
        });
        rt.frame(0.0);
        let (bx, by) = rt.find("commit-btn").expect("commit button");
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(50));
            pump(&mut rt);
            let log = git(&repo, &["log", "-1", "--pretty=%s"]);
            if log.trim() == "feat: add source file" {
                break;
            }
        }
        assert_eq!(git(&repo, &["log", "-1", "--pretty=%s"]).trim(), "feat: add source file");
        assert!(!git(&repo, &["status", "--porcelain"]).contains("src/a.txt"));
    }

    #[test]
    fn changes_history_and_branches_render_with_real_repository() {
        let (mut state, repo) = repo_state();
        let snapshot = state.snapshot.clone().unwrap();
        let graph = state.shared.ops.handle("graph", json!({"cwd": repo, "all": true})).unwrap();
        let first_hash = graph["commits"][0]["full"].as_str().unwrap().to_string();
        let info = state
            .shared
            .ops
            .handle("commitInfo", json!({"cwd": repo, "hash": first_hash}))
            .unwrap();
        let diff = state
            .shared
            .ops
            .handle("diff", json!({"cwd": repo, "mode": "commit", "hash": first_hash}))
            .unwrap();
        state.history = graph["commits"].as_array().unwrap().clone();
        state.history_loaded = true;
        state.selected_commit = Some(first_hash.clone());
        state.commit_info = Some(info);
        state.commit_diff = Some(diff);
        state.tab = Tab::History;
        let mut rt = Runtime::new(state, view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 120.0);
        rt.frame(1.0 / 120.0);
        assert!(rt.find(&format!("history-row-{first_hash}")).is_some());
        assert!(rt.find("history-detail").is_some());

        rt.update(|s, _| {
            s.tab = Tab::Changes;
            s.snapshot = Some(snapshot.clone());
        });
        rt.frame(0.0);
        assert!(rt.find("change-row-src/a.txt").is_some());
        assert!(rt.find("changes-filter").is_some());

        rt.update(|s, _| s.tab = Tab::Repo);
        rt.frame(0.0);
        assert!(rt.find("stash-message").is_some());
        // The repository commit prompt now lives in Settings → Models.
        let (px, py) = rt.find("open-model-settings").expect("model settings link");
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);
        assert!(rt.state.settings_open);
        assert_eq!(rt.state.settings_category, "models");
        assert!(rt.find("repo-commit-prompt").is_some());
        rt.update(|s, tx| s.close_settings(tx));
        rt.frame(0.0);

        // Branch switching, creation and deletion live in the current-branch dropdown.
        rt.update(|s, _| s.tab = Tab::Commit);
        rt.frame(0.0);
        let (bx, by) = rt.find("branch-menu-btn").expect("branch menu button");
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert!(rt.state.branch_menu_open);
        assert!(rt.find("branch-menu").is_some());
        assert!(rt.find("branch-filter").is_some());
        assert!(rt.find("branch-option-main").is_some());
        assert!(rt.find("new-branch-toggle").is_some());
    }

    #[test]
    fn ai_preview_is_read_only_until_edit_and_discard_requires_confirmation() {
        let (mut state, _repo) = repo_state();
        state.preview = Some(crate::state::AiPreview {
            subject: "feat: add source file".into(),
            body: "Adds a small text file.\n\n- Create src/a.txt".into(),
            model: "openai/test".into(),
            fallback: false,
            attempts: 1,
            warning: String::new(),
        });
        state.commit_summary.replace_text("feat: add source file");
        state.commit_body.replace_text("Adds a small text file.\n\n- Create src/a.txt");
        let mut rt = Runtime::new(state, view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("preview-subject").is_some());
        assert!(rt.find("commit-summary").is_none());
        let (ex, ey) = rt.find("preview-edit").expect("edit preview");
        rt.pointer_down(ex, ey);
        rt.pointer_up(ex, ey);
        rt.frame(0.0);
        assert!(rt.state.ai_editing);
        assert!(rt.find("commit-summary").is_some());

        // Go to Changes and click Discard: confirmation dialog must appear first.
        rt.update(|s, _| s.tab = Tab::Changes);
        rt.frame(0.0);
        let (dx, dy) = rt.find("discard-src/a.txt").expect("discard button");
        rt.pointer_down(dx, dy);
        rt.pointer_up(dx, dy);
        rt.frame(0.0);
        assert!(rt.state.discard_confirm.is_some());
        assert!(rt.find("discard-dialog").is_some());
    }

    #[test]
    fn sync_button_runs_background_sync_and_updates_snapshot() {
        let env = create_remote_repo();
        std::fs::write(env.repo.join("sync.txt"), "sync me\n").unwrap();
        git(&env.repo, &["add", "-A"]);
        git(&env.repo, &["commit", "-q", "-m", "feat: sync from ui"]);
        let head = git(&env.repo, &["rev-parse", "HEAD"]).trim().to_string();

        let state = state_for_repo(&env.repo);
        assert_eq!(state.repo().unwrap().ahead, 1);
        let mut rt = Runtime::new(state, view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("sync-btn").expect("sync button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.operation_busy.as_deref(), Some("sync"));

        pump_until(&mut rt, 12_000, |s, _| {
            s.snapshot
                .as_ref()
                .map(|v| {
                    v["repo"]["ahead"].as_i64() == Some(0)
                        && v["background"]["status"].as_str() != Some("running")
                        && s.toast.is_some()
                })
                .unwrap_or(false)
        }, &env.repo);
        let remote_head = git(&env.repo, &["--git-dir", env.remote.to_str().unwrap(), "rev-parse", "refs/heads/main"]).trim().to_string();
        assert_eq!(remote_head, head);
        // Sync completion is surfaced as a toast.
        let toast = rt.state.toast.as_ref().expect("sync toast");
        assert_eq!(toast.kind, "success");
        assert!(rt.find("sync-btn").is_some());
    }

    #[test]
    fn fetch_button_shows_busy_state_and_finishes_with_toast() {
        let env = create_remote_repo();
        let state = state_for_repo(&env.repo);
        assert_eq!(state.repo().unwrap().behind, 0);
        let mut rt = Runtime::new(state, view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("sync-btn").expect("sync button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        // Up-to-date repos run Fetch; the busy state drives the rotating icon and label.
        assert_eq!(rt.state.operation_busy.as_deref(), Some("fetch"));
        // Clicking again while busy must not start a second fetch or clear the indicator.
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.operation_busy.as_deref(), Some("fetch"));
        assert!(rt.state.toast.is_none());

        pump_until(&mut rt, 12_000, |s, _| {
            s.operation_busy.is_none() && s.toast.is_some()
        }, &env.repo);
        let toast = rt.state.toast.as_ref().expect("fetch toast");
        assert_eq!(toast.kind, "success");
        assert!(rt.find("sync-btn").is_some());
    }

    #[test]
    fn busy_operations_block_direct_fetch_retries() {
        let mut state = test_state();
        state.selected = Some("/nonexistent".into());
        state.operation_busy = Some("sync".into());
        state.start_fetch();
        assert_eq!(state.operation_busy.as_deref(), Some("sync"));
        let toast = state.toast.as_ref().expect("busy notice");
        assert_eq!(toast.kind, "info");
    }

    #[test]
    fn resetting_repo_state_clears_stale_operation_feedback() {
        let mut state = test_state();
        state.operation_busy = Some("fetch".into());
        state.operation_target = Some(2);
        state.reset_repo_state();
        assert!(state.operation_busy.is_none());
        assert!(state.operation_target.is_none());
    }

    fn two_repo_runtime() -> (Runtime<AppState>, String, String) {
        isolate_config();
        let a = "/tmp/wdx-test-project-a".to_string();
        let b = "/tmp/wdx-test-project-b".to_string();
        let mut cfg = Config::default();
        cfg.repos = vec![a.clone(), b.clone()];
        cfg.selected_repo = Some(a.clone());
        cfg.language = "en".into();
        cfg.theme = "light".into();
        let state = AppState::with_config(cfg);
        let rt = Runtime::new(state, view::view, (1180.0, 780.0), Env::new(false, 1.0));
        (rt, a, b)
    }

    #[test]
    fn ai_generation_runs_independently_per_repository() {
        let (mut rt, a, b) = two_repo_runtime();
        rt.update(|s, _| {
            s.ai_busy = true;
            s.commit_hint.replace_text("hint A");
            s.commit_summary.replace_text("draft A");
        });
        // Switching away keeps A's busy state and gives B a clean slate.
        rt.update(|s, _| s.select_repo(b.clone()));
        assert!(!rt.state.ai_busy);
        assert!(rt.state.commit_summary.text.is_empty());
        // Switching back before A finishes restores A's busy state.
        rt.update(|s, _| s.select_repo(a.clone()));
        assert!(rt.state.ai_busy);
        assert_eq!(rt.state.commit_hint.text, "hint A");
        rt.update(|s, _| s.select_repo(b.clone()));
        assert!(!rt.state.ai_busy);

        rt.update(|s, _| {
            s.ai_busy = true;
            s.commit_hint.replace_text("hint B");
            s.commit_summary.replace_text("draft B");
        });
        // A finishes while B is selected: B's editor and busy state must stay untouched.
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::AiCommit { paths: vec![], hint: "hint A".into(), replaced: None },
                    repo: a.clone(),
                    result: Ok(json!({
                        "subject": "feat: from A",
                        "body": "body A",
                        "message": "feat: from A\n\nbody A",
                        "model": "test-model",
                        "attempts": 1
                    })),
                },
                tx,
            );
        });
        assert!(rt.state.ai_busy);
        assert_eq!(rt.state.commit_summary.text, "draft B");
        assert!(rt.state.preview.is_none());
        let stored = rt.state.repo_ai_states.get(&a).expect("A result kept separately");
        assert!(!stored.ai_busy);
        assert_eq!(stored.commit_summary, "feat: from A");
        assert_eq!(stored.commit_hint, "hint A");

        // B finishing only updates B.
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::AiCommit { paths: vec![], hint: "hint B".into(), replaced: None },
                    repo: b.clone(),
                    result: Ok(json!({
                        "subject": "feat: from B",
                        "body": "body B",
                        "message": "feat: from B\n\nbody B",
                        "model": "test-model",
                        "attempts": 1
                    })),
                },
                tx,
            );
        });
        assert!(!rt.state.ai_busy);
        assert_eq!(rt.state.commit_summary.text, "feat: from B");
        assert_eq!(rt.state.preview.as_ref().unwrap().subject, "feat: from B");

        // Returning to A restores A's generated message.
        rt.update(|s, _| s.select_repo(a.clone()));
        assert!(!rt.state.ai_busy);
        assert_eq!(rt.state.commit_summary.text, "feat: from A");
        assert_eq!(rt.state.preview.as_ref().unwrap().subject, "feat: from A");
        assert_eq!(rt.state.commit_hint.text, "hint A");
    }

    #[test]
    fn sync_and_fetch_state_are_isolated_per_repository() {
        let (mut rt, a, b) = two_repo_runtime();
        rt.update(|s, _| s.operation_busy = Some("sync".into()));
        rt.update(|s, _| s.select_repo(b.clone()));
        assert!(rt.state.operation_busy.is_none());
        rt.update(|s, _| assert!(s.require_busy_free()));
        rt.update(|s, _| s.select_repo(a.clone()));
        assert_eq!(rt.state.operation_busy.as_deref(), Some("sync"));

        // B can run its own operation while A is busy.
        rt.update(|s, _| s.select_repo(b.clone()));
        rt.update(|s, _| s.operation_busy = Some("push".into()));
        assert!(rt.state.repo_operation_busy(&a));

        // A's fetch completion clears only A's busy flag, never B's.
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::Fetch,
                    repo: a.clone(),
                    result: Ok(json!({"output": ""})),
                },
                tx,
            );
        });
        assert_eq!(rt.state.operation_busy.as_deref(), Some("push"));
        assert!(rt.state.toast.is_none());
        assert!(!rt.state.repo_operation_busy(&a));

        // A's sync failure also stays scoped to A instead of toasting over B.
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::Sync { mode: "sync".into(), push_intent: true },
                    repo: a.clone(),
                    result: Err(wdx_core::git::GitError {
                        code: "sync".into(),
                        message: "boom".into(),
                        stderr: String::new(),
                        stdout: String::new(),
                        exit_code: None,
                        data: None,
                    }),
                },
                tx,
            );
        });
        assert_eq!(rt.state.operation_busy.as_deref(), Some("push"));
        assert!(rt.state.toast.is_none());

        // An in-flight sync acknowledgement for A is recorded against A only.
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::Sync { mode: "sync".into(), push_intent: true },
                    repo: a.clone(),
                    result: Ok(json!({
                        "background": true,
                        "task": {"id": "task-a", "status": "running", "mode": "sync"}
                    })),
                },
                tx,
            );
        });
        assert_eq!(rt.state.operation_busy.as_deref(), Some("push"));
        assert_eq!(
            rt.state.repo_operations.get(&a).and_then(|op| op.busy.as_deref()),
            Some("sync")
        );

        // A completing clears only A's slot.
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::Sync { mode: "sync".into(), push_intent: true },
                    repo: a.clone(),
                    result: Ok(json!({"task": {"id": "task-a", "status": "done", "mode": "sync"}})),
                },
                tx,
            );
        });
        assert_eq!(rt.state.operation_busy.as_deref(), Some("push"));
        assert!(!rt.state.repo_operation_busy(&a));

        // Retrying A from B keeps working in A's slot without disturbing B.
        rt.update(|s, _| s.retry_fetch(a.clone()));
        assert_eq!(rt.state.operation_busy.as_deref(), Some("push"));
        assert_eq!(
            rt.state.repo_operations.get(&a).and_then(|op| op.busy.as_deref()),
            Some("fetch")
        );
    }

    #[test]
    fn non_current_ai_failure_is_stored_for_its_own_repository() {
        let (mut rt, a, b) = two_repo_runtime();
        rt.update(|s, _| {
            s.ai_busy = true;
            s.commit_summary.replace_text("draft A");
        });
        rt.update(|s, _| s.select_repo(b.clone()));
        rt.update(|s, _| {
            s.ai_busy = true;
            s.commit_summary.replace_text("draft B");
        });
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::AiCommit { paths: vec![], hint: String::new(), replaced: None },
                    repo: a.clone(),
                    result: Err(wdx_core::git::GitError {
                        code: "ai".into(),
                        message: "quota exceeded".into(),
                        stderr: String::new(),
                        stdout: String::new(),
                        exit_code: None,
                        data: None,
                    }),
                },
                tx,
            );
        });
        assert!(rt.state.ai_busy);
        assert!(rt.state.ai_error.is_empty());
        assert_eq!(rt.state.commit_summary.text, "draft B");
        assert!(rt.state.toast.is_none());
        let stored = rt.state.repo_ai_states.get(&a).expect("A error kept separately");
        assert!(!stored.ai_busy);
        assert_eq!(stored.ai_error, "quota exceeded");

        rt.update(|s, _| s.select_repo(a.clone()));
        assert!(!rt.state.ai_busy);
        assert_eq!(rt.state.ai_error, "quota exceeded");
        assert_eq!(rt.state.commit_summary.text, "draft A");
        let toast = rt.state.toast.as_ref().expect("AI retry toast restored");
        assert_eq!(toast.kind, "error");
        assert!(matches!(toast.retry, Some(Retry::AiCommit { ref repo }) if repo == &a));
    }

    #[test]
    fn conflict_workflow_and_toasts_are_kept_per_repository() {
        let (mut rt, a, b) = two_repo_runtime();
        rt.update(|s, _| {
            s.conflict = Some(crate::state::ConflictModal {
                path: "a.txt".into(),
                info: None,
                loading: true,
                hint: "hint A".into(),
                content_empty: false,
                content_len: 8,
                preview: None,
                preview_model: String::new(),
                warning: String::new(),
                busy: None,
                then_push: true,
            });
            s.conflict_hint.replace_text("hint A");
            s.conflict_content.replace_text("merged A");
            s.resolve_queue = vec!["b.txt".into()];
            s.resolve_all_active = true;
            s.resolve_failures = vec!["failed.txt".into()];
            s.resolve_then_push = true;
            s.finish_flow.push_intent = true;
        });
        rt.update(|s, _| s.select_repo(b.clone()));
        assert!(rt.state.conflict.is_none());
        assert!(rt.state.conflict_hint.text.is_empty());
        assert!(rt.state.conflict_content.text.is_empty());
        assert!(rt.state.resolve_queue.is_empty());
        assert!(!rt.state.resolve_all_active);
        assert!(rt.state.resolve_failures.is_empty());
        assert!(!rt.state.resolve_then_push);
        assert!(!rt.state.finish_flow.push_intent);

        rt.update(|s, _| {
            s.conflict = Some(crate::state::ConflictModal {
                path: "b.txt".into(),
                info: None,
                loading: false,
                hint: String::new(),
                content_empty: true,
                content_len: 0,
                preview: None,
                preview_model: String::new(),
                warning: String::new(),
                busy: None,
                then_push: false,
            });
            s.conflict_hint.replace_text("hint B");
            s.toast("info", "B toast", "", None);
        });

        // Conflict info arriving for A updates only A's stored modal.
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::ConflictInfo { path: "a.txt".into(), then_push: true },
                    repo: a.clone(),
                    result: Ok(json!({"ours": "o", "theirs": "t", "base": "b"})),
                },
                tx,
            );
        });
        assert_eq!(rt.state.conflict.as_ref().unwrap().path, "b.txt");
        assert!(rt.state.conflict.as_ref().unwrap().info.is_none());
        assert_eq!(rt.state.toast.as_ref().unwrap().text, "B toast");
        assert_eq!(
            rt.state.repo_sessions.get(&a).unwrap().conflict.as_ref().unwrap().info.as_ref().unwrap()["ours"],
            "o"
        );

        // Resolving A's last conflict queues A's toast and continuation, without touching B.
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::ApplyResolution { path: "a.txt".into() },
                    repo: a.clone(),
                    result: Ok(json!({"unmerged": 0})),
                },
                tx,
            );
        });
        assert_eq!(rt.state.conflict.as_ref().unwrap().path, "b.txt");
        assert_eq!(rt.state.conflict_hint.text, "hint B");
        assert_eq!(rt.state.toast.as_ref().unwrap().text, "B toast");
        let a_session = rt.state.repo_sessions.get(&a).unwrap();
        assert!(a_session.conflict.is_none());
        assert_eq!(a_session.last_toast.as_ref().unwrap().kind, "success");
        assert_eq!(a_session.finish_flow.push_intent, true);
        assert_eq!(
            rt.state.repo_operations.get(&a).and_then(|op| op.busy.as_deref()),
            Some("continue")
        );

        // Switching back restores A's toast and workflow instead of B's.
        rt.update(|s, _| s.select_repo(a.clone()));
        assert!(rt.state.conflict.is_none());
        assert_eq!(rt.state.conflict_hint.text, "hint A");
        assert_eq!(rt.state.conflict_content.text, "merged A");
        assert_eq!(rt.state.resolve_queue, vec!["b.txt".to_string()]);
        assert_eq!(rt.state.resolve_failures, vec!["failed.txt".to_string()]);
        assert!(rt.state.finish_flow.push_intent);
        assert_eq!(rt.state.operation_busy.as_deref(), Some("continue"));
        let toast = rt.state.toast.as_ref().expect("A toast restored");
        assert_eq!(toast.kind, "success");
    }

    #[test]
    fn non_current_shared_ui_errors_do_not_replace_current_toast() {
        let (mut rt, a, b) = two_repo_runtime();
        rt.update(|s, _| s.select_repo(b.clone()));
        rt.update(|s, _| s.toast("info", "B toast", "", None));
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::Models,
                    repo: a.clone(),
                    result: Err(wdx_core::git::GitError {
                        code: "models".into(),
                        message: "models unavailable".into(),
                        stderr: String::new(),
                        stdout: String::new(),
                        exit_code: None,
                        data: None,
                    }),
                },
                tx,
            );
        });
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::Overview { manual: true },
                    repo: a.clone(),
                    result: Err(wdx_core::git::GitError {
                        code: "overview".into(),
                        message: "overview failed".into(),
                        stderr: String::new(),
                        stdout: String::new(),
                        exit_code: None,
                        data: None,
                    }),
                },
                tx,
            );
        });
        assert_eq!(rt.state.toast.as_ref().unwrap().text, "B toast");
        assert_eq!(
            rt.state.repo_sessions.get(&a).unwrap().last_toast.as_ref().unwrap().text,
            "overview failed"
        );
    }

    #[test]
    fn prompt_editor_and_saving_state_follow_repository() {
        let (mut rt, a, b) = two_repo_runtime();
        rt.update(|s, _| {
            s.prompt_edit.replace_text("prompt A");
            s.prompt_saving = true;
        });
        rt.update(|s, _| s.select_repo(b.clone()));
        assert!(rt.state.prompt_edit.text.is_empty());
        assert!(!rt.state.prompt_saving);
        rt.update(|s, _| s.prompt_edit.replace_text("prompt B"));
        rt.update(|s, _| s.select_repo(a.clone()));
        assert_eq!(rt.state.prompt_edit.text, "prompt A");
        assert!(rt.state.prompt_saving);
    }

    #[test]
    fn late_events_for_removed_repository_do_not_repopulate_state() {
        let (mut rt, a, b) = two_repo_runtime();
        rt.update(|s, _| s.select_repo(b.clone()));
        rt.update(|s, _| s.remove_repo(&a));
        assert!(!rt.state.cfg.repos.iter().any(|r| r == &a));
        rt.update(|s, tx| {
            s.apply_event(
                Event {
                    action: Action::Sync { mode: "sync".into(), push_intent: true },
                    repo: a.clone(),
                    result: Ok(json!({
                        "background": true,
                        "task": {"id": "task-removed", "status": "running", "mode": "sync"}
                    })),
                },
                tx,
            );
            s.apply_event(
                Event {
                    action: Action::AiCommit { paths: vec![], hint: String::new(), replaced: None },
                    repo: a.clone(),
                    result: Ok(json!({"subject": "stale", "body": "", "message": "stale"})),
                },
                tx,
            );
            s.apply_event(
                Event {
                    action: Action::Commit {
                        paths: vec![],
                        exclude: vec![],
                        push_after: true,
                    },
                    repo: a.clone(),
                    result: Ok(json!({"branch": "main", "hash": "abc"})),
                },
                tx,
            );
        });
        assert!(!rt.state.repo_operations.contains_key(&a));
        assert!(!rt.state.repo_ai_states.contains_key(&a));
        assert!(!rt.state.repo_sessions.contains_key(&a));
        assert!(rt.state.toast.is_none());
    }

    #[test]
    fn conflict_modal_take_theirs_resolves_and_continues_operation() {
        let env = create_remote_repo();
        let clone = clone_repo(&env);
        let ops = Operations::new(Default::default());
        std::fs::write(clone.join("conflict.txt"), "remote change\n").unwrap();
        ops.handle("commit", json!({"cwd": clone, "message": "feat: remote conflict"})).unwrap();
        ops.handle("sync", json!({"cwd": clone})).unwrap();
        std::fs::write(env.repo.join("conflict.txt"), "local change\n").unwrap();
        ops.handle("commit", json!({"cwd": env.repo, "message": "feat: local conflict"})).unwrap();
        let result = ops.handle("sync", json!({"cwd": env.repo})).unwrap();
        assert_eq!(result["conflict"], true);

        let mut state = state_for_repo(&env.repo);
        state.tab = Tab::Changes;
        assert_eq!(state.conflicts(), vec!["conflict.txt".to_string()]);
        let mut rt = Runtime::new(state, view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (rx, ry) = rt.find("change-row-conflict.txt").expect("conflict row");
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        assert!(rt.state.conflict.is_some());
        pump_until(&mut rt, 8_000, |s, _| {
            s.conflict.as_ref().map(|c| !c.loading && c.info.is_some()).unwrap_or(false)
        }, &env.repo);
        assert!(rt.find("conflict-dialog").is_some());
        assert!(rt.find("conflict-take-theirs").is_some());
        let (bx, by) = rt.find("conflict-take-theirs").expect("take theirs");
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);

        pump_until(&mut rt, 12_000, |s, _| {
            s.snapshot.as_ref().map(|v| v["operation"]["inProgress"].as_bool() == Some(false)
                && v["status"]["clean"].as_bool() == Some(true)).unwrap_or(false)
        }, &env.repo);
        assert!(rt.state.conflict.is_none());
        assert_eq!(std::fs::read_to_string(env.repo.join("conflict.txt")).unwrap(), "remote change\n");
        let log = git(&env.repo, &["log", "-1", "--pretty=%s"]);
        assert!(log.contains("Merge"), "expected merge commit, got {log}");
    }

    #[test]
    fn add_menu_opens_clone_and_create_dialogs() {
        let mut rt = Runtime::new(test_state(), view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("add-repo").expect("add button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.add_menu_open);
        assert!(rt.find("add-menu").is_some());
        assert!(rt.find("add-menu-clone").is_some());
        assert!(rt.find("add-menu-create").is_some());
        assert!(rt.find("add-menu-existing").is_some());

        // Escape dismisses the menu.
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() });
        rt.frame(0.0);
        assert!(!rt.state.add_menu_open);
        // Clicking outside dismisses the menu too.
        let (x, y) = rt.find("add-repo").expect("add button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.add_menu_open);
        rt.pointer_down(600.0, 400.0);
        rt.pointer_up(600.0, 400.0);
        rt.frame(0.0);
        assert!(!rt.state.add_menu_open);
        let (x, y) = rt.find("add-repo").expect("add button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.add_menu_open);

        // Create New Repository
        let (x, y) = rt.find("add-menu-create").expect("create item");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(!rt.state.add_menu_open);
        assert!(matches!(rt.state.add_dialog, Some(crate::state::AddDialog::Create(_))));
        assert!(rt.find("create-dialog").is_some());
        assert!(rt.find("create-name").is_some());
        assert!(rt.find("create-description").is_some());
        assert!(rt.find("create-parent").is_some());
        assert!(rt.find("create-readme").is_some());
        assert!(rt.find("create-gitignore").is_some());
        assert!(rt.find("create-license").is_some());
        assert!(rt.find("create-submit").is_some());

        // README is checked by default and can be toggled.
        assert!(matches!(&rt.state.add_dialog, Some(crate::state::AddDialog::Create(d)) if d.readme));
        let (x, y) = rt.find("create-readme").expect("readme row");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(matches!(&rt.state.add_dialog, Some(crate::state::AddDialog::Create(d)) if !d.readme));

        // License dropdown expands and selects.
        let (x, y) = rt.find("create-license").expect("license trigger");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.find("create-license-options").is_some());
        assert!(rt.find("create-license-opt-mit").is_some());
        let (x, y) = rt.find("create-license-opt-mit").expect("mit option");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(matches!(&rt.state.add_dialog, Some(crate::state::AddDialog::Create(d)) if d.license == "mit" && d.menu.is_none()));

        // Gitignore dropdown offers bundled templates.
        let (x, y) = rt.find("create-gitignore").expect("gitignore trigger");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.find("create-gitignore-opt-rust").is_some());

        // Cancel closes.
        let (x, y) = rt.find("create-cancel").expect("cancel");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.add_dialog.is_none());
    }

    #[test]
    fn clone_dialog_switches_tabs_and_validates_url() {
        let mut rt = Runtime::new(test_state(), view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| {
            // Keep open_clone_dialog from spawning a real GitHub request in headless tests.
            s.github_loading = true;
            s.github_repos = vec![crate::state::GithubRepo {
                full_name: "octo/demo".into(),
                clone_url: "https://github.com/octo/demo.git".into(),
                private: true,
                archived: true,
                description: "Demo repo".into(),
            }];
        });
        let (x, y) = rt.find("add-repo").expect("add button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let (x, y) = rt.find("add-menu-clone").expect("clone item");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(matches!(rt.state.add_dialog, Some(crate::state::AddDialog::Clone(_))));
        rt.update(|s, _| s.github_loading = false);
        rt.frame(0.0);
        assert!(rt.find("clone-dialog").is_some());
        assert!(rt.find("clone-tab-github").is_some());
        assert!(rt.find("clone-tab-url").is_some());
        assert!(rt.find("clone-filter").is_some());
        assert!(rt.find("clone-parent").is_some());
        assert!(rt.find("clone-repo-octo/demo").is_some());
        assert!(!rt.state.clone_ready());

        // Select a GitHub repository.
        let (x, y) = rt.find("clone-repo-octo/demo").expect("github repo row");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.clone_ready());
        assert_eq!(rt.state.clone_url(), "https://github.com/octo/demo.git");
        assert!(rt.state.clone_destination().ends_with("demo"));

        // Filter narrows the list.
        rt.update(|s, _| s.clone_filter.replace_text("nomatch"));
        rt.frame(0.0);
        assert!(rt.find("clone-repo-octo/demo").is_none());
        rt.update(|s, _| s.clone_filter.replace_text(""));
        rt.frame(0.0);

        // URL tab validates shorthand and rejects garbage.
        let (x, y) = rt.find("clone-tab-url").expect("url tab");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.find("clone-url").is_some());
        assert!(!rt.state.clone_ready());
        rt.update(|s, _| s.clone_url.replace_text("octo/demo"));
        rt.frame(0.0);
        assert_eq!(rt.state.clone_url(), "https://github.com/octo/demo.git");
        assert!(rt.state.clone_ready());
        rt.update(|s, _| s.clone_url.replace_text("not a url"));
        rt.frame(0.0);
        assert!(!rt.state.clone_ready());

        // Escape closes the dialog.
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() });
        rt.frame(0.0);
        assert!(rt.state.add_dialog.is_none());
    }

    #[test]
    fn clone_dialog_shows_github_auth_guidance() {
        let mut rt = Runtime::new(test_state(), view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| {
            s.github_loading = true;
            s.open_clone_dialog();
            s.github_loading = false;
            s.github_auth_required = true;
            s.github_error = Some("未找到 GitHub 凭据".into());
        });
        rt.frame(0.0);
        assert!(rt.find("clone-github-retry").is_some());
        assert!(rt.find("clone-url").is_none());
        // The URL tab still works without GitHub credentials.
        let (x, y) = rt.find("clone-tab-url").expect("url tab");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.find("clone-url").is_some());
        assert!(!rt.state.clone_ready());
    }

    #[test]
    fn create_repository_dialog_creates_repo_and_adds_it() {
        let dir = tmp_dir("wdx-gui-create");
        let mut state = test_state();
        state.open_create_dialog();
        state.create_parent.replace_text(dir.to_string_lossy().to_string());
        state.create_name.replace_text("from-ui");
        if let Some(crate::state::AddDialog::Create(dialog)) = state.add_dialog.as_mut() {
            dialog.readme = true;
            dialog.gitignore = "rust".into();
            dialog.license = "mit".into();
        }
        let mut rt = Runtime::new(state, view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("create-dialog").is_some());
        let (x, y) = rt.find("create-submit").expect("create submit");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let target = dir.join("from-ui");
        let start = std::time::Instant::now();
        loop {
            pump(&mut rt);
            if rt.state.add_dialog.is_none()
                && rt.state.cfg.repos.iter().any(|r| r.ends_with("from-ui"))
            {
                break;
            }
            if start.elapsed() > Duration::from_secs(15) {
                panic!("create repository did not finish");
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        assert!(target.join(".git").is_dir());
        assert!(target.join("README.md").is_file());
        assert!(target.join(".gitignore").is_file());
        assert!(target.join("LICENSE").is_file());
        assert_eq!(rt.state.selected.as_deref().map(|p| p.ends_with("from-ui")), Some(true));
    }

    #[test]
    fn clone_repository_dialog_clones_local_remote_and_adds_it() {
        let env = create_remote_repo();
        let parent = tmp_dir("wdx-gui-clone-parent");
        let mut state = test_state();
        // Keep open_clone_dialog from spawning a real GitHub request in headless tests.
        state.github_loading = true;
        state.open_clone_dialog();
        state.github_loading = false;
        state.set_clone_tab(crate::state::CloneTab::Url);
        state.clone_parent.replace_text(parent.to_string_lossy().to_string());
        state.clone_url.replace_text(env.remote.to_string_lossy().to_string());
        let mut rt = Runtime::new(state, view::view, (1180.0, 780.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("clone-dialog").is_some());
        let (x, y) = rt.find("clone-submit").expect("clone submit");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let target = parent.join("remote");
        let target_text = target.to_string_lossy().to_string();
        let start = std::time::Instant::now();
        loop {
            pump(&mut rt);
            if rt.state.add_dialog.is_none()
                && rt.state.cfg.repos.iter().any(|r| r == &target_text)
            {
                break;
            }
            if start.elapsed() > Duration::from_secs(20) {
                panic!("clone repository did not finish");
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        assert!(target.join(".git").is_dir());
        assert_eq!(rt.state.cfg.last_clone_path.as_deref(), Some(parent.to_string_lossy().as_ref()));
        assert_eq!(rt.state.selected.as_deref(), Some(target_text.as_str()));
    }

}
