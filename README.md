# WDX Git

**Git without leaving your AI session.** A standalone, native desktop Git panel built with [Rune](https://github.com/anomalyco/rune). It works next to any AI harness — Claude Code, Codex, OpenCode, DeepSeek Harness or a terminal — without needing DSH plugins or a Node runtime.

![Rust](https://img.shields.io/badge/Rust-1.99%2B-orange) ![Rune](https://img.shields.io/badge/UI-Rune-blue) ![License](https://img.shields.io/badge/license-MIT-green)

## What it does

All features of the original `dsh-wdx-git` plugin are implemented in Rust and Rune:

- **One sync button** that labels itself from repository state: Fetch origin / Pull origin / Push origin / Sync / Publish branch / Republish branch / No remote. It fetches, sets upstream, fast-forwards or merges, auto-stashes local edits, restores them, pushes with up to 4 fetch+merge retries on rejection, and stops at conflicts for you to resolve. No force push, no automatic rebase, no history rewriting.
- **Background sync tasks** survive switching repositories and report results through snapshots (5 minute result TTL, 1.5s polling while running).
- **Commit tab first, changes checked by default.** AI writes subject + PR-density body, validates format/body quality, retries up to 3 times with a larger token budget, and falls back to a deterministic message when the model still fails. Preview is read-only until you click Edit; replacing hand-written text asks first and offers one-step Undo replace. Only checked paths are staged and sent to the model.
- **Changes and diffs**: flat list with filters, checkboxes, discard with confirmation, word-level inline diff, previous/next file, back preserving list state, binary/truncated handling, conflict view.
- **History**: commit lane graph computed in the host, search, all/current branch switch, commit metadata with hash copy, changed files and per-file diff.
- **Branches and stash**: local/remote branches, switch including remote checkout tracking, create from a start point, delete with confirmation, stash push/pop/drop with confirmations, in-progress merge/rebase/cherry-pick/revert bar with continue/abort.
- **Conflicts without forcing**: ours / theirs / base columns, AI merge suggestion as a preview only, editable merged result, deterministic deletion conflicts, AI resolve-all with per-file failure tolerance, take one side, mark working-tree file resolved (refusing leftover conflict markers and symlinks), optional automatic AI resolution after sync, automatic continue / merge commit / stash restore / push after the last conflict is resolved.
- **Settings**: a full-window settings surface with a searchable sidebar and grouped card rows (General, Appearance, Providers, Models, Git behavior, Shortcuts, About). Everything model-related lives here: Magpie (auto-detected from OpenCode/Pi/Magpie configs) or **multiple Custom API providers**, each named and configured as OpenAI-compatible or Anthropic-compatible with its own base URL, key and model; searchable model catalogue, reasoning effort, per-repository commit prompt stored in `git config wdx.git.commitPrompt`, auto-resolve-conflicts. Appearance shows live theme preview tiles (light/dark/system); General covers language, default tab and a collapsible sidebar. Changes save immediately.
- **Icon & identity**: a bundled app icon (`assets/icon.png`, also set as the runtime dock/taskbar icon) and a consistent SVG line-icon set throughout the UI; the app name is always **WDX Git**.
- **Fast and lean**: virtualized history list (only visible graph rows are laid out/painted), idle polling that skips redraws when the snapshot is unchanged, and a consolidated snapshot backend that reads config once and derives operation state from the git directory instead of spawning a dozen processes per refresh.
- **Add repositories three ways**: the sidebar **＋** / welcome **Add** button opens a menu with **Clone Repository…**, **Create New Repository…** and **Add Existing Repository…** (`⌘⇧O` / `⌘N` / `⌘O`). The Clone dialog has a **GitHub** tab (your repositories via the GitHub API, with filter, private/archived markers and refresh) and a **URL** tab (https / ssh / `git@host:owner/repo` / local path / `owner/repo` shorthand), a remembered Local Path and inline errors. Create New Repository takes a name, description, Local Path, README, `.gitignore` and license (MIT, Apache-2.0, BSD-3-Clause, GPL-3.0, MPL-2.0) and makes an initial commit when git identity is configured. The GitHub tab reuses the local GitHub CLI login (`gh auth token`), `GH_TOKEN` / `GITHUB_TOKEN`, or git's stored github.com credential; no OAuth login is needed, and the actual fetch/clone uses git's configured credential helpers (for example after `gh auth setup-git`).
- **GitHub Desktop-inspired GUI**: repository sidebar grouped by parent folder, repository and branch dropdowns, dynamic sync button with ahead/behind badges, three-zone list + detail layout, native menus and keyboard shortcuts, destructive confirmations, system accent/light/dark styling.
- **Safe by default**: git runs via argv (never a shell), path/ref/hash whitelists, cleaned `GIT_CONFIG_*` environment, macOS `scutil --proxy` support with explicit env precedence, repository-level write serialization with `index.lock` retry, symlink checks before writing resolution files, no tokens are read from DSH, no telemetry.

## Updates and releases

WDX Git checks GitHub Releases for a newer version shortly after launch (toggle **Settings → About → 自动检查更新**; the check never installs without asking). On macOS, **Settings → About → 下载并安装** downloads the release zip, swaps `WDX Git.app` in place after the app quits and relaunches the new version. On other platforms the release page opens for manual download. Snapshots/tests and `WDX_NO_UPDATE_CHECK=1` skip the network check.

Pushing a tag like `v0.2.0` triggers `.github/workflows/release.yml`, which builds and publishes `WDX-Git-macOS.dmg` for first-time installs, `WDX-Git-macOS.zip` for the in-app updater, `WDX-Git-Windows.zip` and `WDX-Git-Linux.tar.gz` as GitHub Release assets — the exact feed the in-app updater reads.

## Build and run

Requirements: Rust **1.99.1+** (tested with 1.100.1; Cargo 1.98 cannot parse Rune's workspace feature overrides), `git` on `PATH`, and the platform toolchain for your OS.

```bash
cargo run
```

The first build compiles Rune and takes a few minutes. On macOS use `cargo run -- --snap out.png` or `cargo test` for headless checks.

Tests:

```bash
cargo test -p wdx-core   # Git/AI backend unit + real-repository integration tests
cargo test               # backend + Rune headless UI tests
```

Packaging uses [`rune-cli`](https://github.com/anomalyco/rune) (pin `339037cbaac1acbd1d73ad954ddcc34a75162933`): `rune bundle` produces `.app`/`.dmg` on macOS, portable/zip/msix on Windows, and tar/deb/AppImage on Linux. Bundle settings live in `rune.toml`. The workflow in `.github/workflows/ci.yml` runs tests and packaging on all three platforms.

## Layout

```
crates/wdx-core/        # pure Rust backend, no Rune dependency
  src/git.rs            # git runner, clean env, proxy, validation, parsers (status/graph/diff)
  src/sync.rs           # fetch → merge → auto-stash → push retry engine
  src/operations.rs     # all 32 RPC operations (same contract as PROTOCOL.md + repo onboarding)
  src/repo_templates.rs # bundled .gitignore and license templates for Create New Repository
  src/ai.rs             # prompts, validation, retries, conflict resolution, providers
  src/config.rs         # persistent settings
src/main.rs             # Rune App, native menus, shortcuts, poll loop
src/state.rs            # UI state, background actions, event application
src/view.rs             # Rune view: sidebar, commit/changes/history/branches, modals
```

The backend keeps the original data shapes: JSON keys are camelCase and operations accept the same parameters as `dsh-wdx-git` (`overview`, `snapshot`, `graph`, `commitInfo`, `diff`, `stage`, `unstage`, `discard`, `switchBranch`, `createBranch`, `deleteBranch`, `commit`, `fetch`, `pull`, `push`, `sync`, `stashPush`, `stashPop`, `stashDrop`, `aiCommit`, `models`, `setCommitPrompt`, `conflictInfo`, `aiResolve`, `applyResolution`, `takeSide`, `markResolved`, `abortOperation`, `continueOperation`, plus `githubRepos`, `cloneRepo`, `createRepo`).

## AI configuration

Open **Settings** (`⚙` or `⌘,`):

- **Magpie (auto)**: zero-config. On launch the app reads the local Magpie gateway / OpenCode config (`~/.config/opencode/opencode.json`, `~/.config/opencode/opencode.jsonc`) / Pi config (`~/.pi/agent/settings.json` + `models.json`), reuses the discovered endpoint, model and token at call time, and never copies the token into its own config. **Refresh models** re-detects. `MAGPIE_BASE_URL` / `MAGPIE_API_KEY` / `MAGPIE_MODEL` override the detected values.
- **OpenAI-compatible**: base URL, API key, model. Works with DeepSeek, OpenRouter, Ollama, vLLM, etc.
- **Anthropic**: base URL, API key, model.
- **Claude Code / Codex / OpenCode / Gemini CLI**: uses the CLI already installed and logged in on your machine; no extra credentials are stored.

API keys can also be supplied through `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `ANTHROPIC_API_KEY`, or `ANTHROPIC_BASE_URL`. Keys entered in the app are stored only in the per-user config file (`~/Library/Application Support/wdx-git-gui/config.json` on macOS, `%APPDATA%\wdx-git-gui\config.json` on Windows, `~/.config/wdx-git-gui/config.json` on Linux) with mode `600`.

## Deliberately not done

- No force push, no automatic rebase, no rewriting history
- No bypassing hooks or commit signing
- No hunk-level partial staging (file level only)
- No remote picker UI (`origin` is preferred)
- No profile avatars, no in-app GitHub OAuth login (the GitHub clone tab reuses `gh auth login`, `GH_TOKEN` / `GITHUB_TOKEN` or git's stored credentials), no telemetry

## License

MIT
