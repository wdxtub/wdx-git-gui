//! Rune view for WDX Git. The layout follows GitHub Desktop's three-zone
//! window: repository sidebar, list/commit column and detail/diff pane.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use rune::tok::type_;
use rune::{
    Align, Color, Cursor, Cx, El, FileDialogOptions, GrowthSpec, Icon, IntoMemoKey, Key, KeyEvent, LoopSpec,
    ScrollSpec, TextStyle, Tx, col, el, row, spacer, text, text_input,
};
use serde_json::Value;

use crate::update;
use crate::icons::{
    ALERT, ARROW_LEFT, BRANCH, CHECK, CHECK_CIRCLE, CHEVRON_DOWN, GIT_COMMIT, INFO, KEYBOARD, LOCK, MONITOR,
    MOON, PALETTE, PLUS, REFRESH, SEARCH, SERVER, SETTINGS, SLIDERS, SPARKLES, SUN, SYNC, X, ic,
};

use crate::state::{
    Action, AddDialog, AiPreview, AppState, ChangeEntry, CloneDialog, CloneTab, ConflictModal,
    CreateDialog, DiffSel, RepoInfo, Retry, Tab, expand_local_path, normalize_clone_input, now_ms,
    sync_button_text, valid_repo_dir_name,
};
use wdx_core::repo_templates;

#[derive(Clone, Copy)]
struct Pal {
    bg: Color,
    sidebar: Color,
    panel: Color,
    hover: Color,
    press: Color,
    border: Color,
    text: Color,
    muted: Color,
    faint: Color,
    accent: Color,
    accent_ink: Color,
    accent_hover: Color,
    selected: Color,
    danger: Color,
    danger_hover: Color,
    danger_bg: Color,
    success: Color,
    success_bg: Color,
    warn: Color,
    warn_bg: Color,
    add_bg: Color,
    add_ink: Color,
    del_bg: Color,
    del_ink: Color,
    input_bg: Color,
    overlay: Color,
    /// Raised card surface used by settings and grouped panels.
    card_bg: Color,
    /// Hairline divider inside cards and sidebars.
    hairline: Color,
    /// Selected navigation item background.
    nav_active: Color,
    /// Off state for switches.
    switch_off: Color,
    /// Subtle translucent icon tile background.
    icon_tile: Color,
    lane: [Color; 8],
}

fn pal(dark: bool) -> Pal {
    if dark {
        Pal {
            bg: Color::srgb(0x0b0c0f),
            sidebar: Color::srgb(0x0e0f12),
            panel: Color::srgb(0x15171c),
            hover: Color::srgba(0xffffff10),
            press: Color::srgba(0xffffff1c),
            border: Color::srgb(0x262a33),
            text: Color::srgb(0xe6e8ee),
            muted: Color::srgb(0x969ba6),
            faint: Color::srgb(0x667085),
            accent: Color::srgb(0x4f7cff),
            accent_ink: Color::WHITE,
            accent_hover: Color::srgb(0x6990ff),
            selected: Color::srgb(0x1c1e25),
            danger: Color::srgb(0xf85149),
            danger_hover: Color::srgb(0xff6b64),
            danger_bg: Color::srgba(0xf8514922),
            success: Color::srgb(0x3fb950),
            success_bg: Color::srgba(0x3fb95022),
            warn: Color::srgb(0xd29922),
            warn_bg: Color::srgba(0xd2992226),
            add_bg: Color::srgb(0x12261e),
            add_ink: Color::srgb(0x7ee787),
            del_bg: Color::srgb(0x321a1c),
            del_ink: Color::srgb(0xffa198),
            input_bg: Color::srgb(0x101116),
            overlay: Color::srgba(0x000000aa),
            card_bg: Color::srgb(0x16181d),
            hairline: Color::srgb(0x23262e),
            nav_active: Color::srgb(0x24272f),
            switch_off: Color::srgb(0x3a3f4b),
            icon_tile: Color::srgba(0xffffff0d),
            lane: [
                Color::srgb(0x4c9aff),
                Color::srgb(0x3fb950),
                Color::srgb(0xa371f7),
                Color::srgb(0xdb61a2),
                Color::srgb(0xd29922),
                Color::srgb(0xf85149),
                Color::srgb(0x58a6ff),
                Color::srgb(0x8b949e),
            ],
        }
    } else {
        Pal {
            bg: Color::srgb(0xffffff),
            sidebar: Color::srgb(0xf6f8fa),
            panel: Color::srgb(0xf6f8fa),
            hover: Color::srgba(0x0000000a),
            press: Color::srgba(0x00000014),
            border: Color::srgb(0xd0d7de),
            text: Color::srgb(0x1f2328),
            muted: Color::srgb(0x59636e),
            faint: Color::srgb(0x818b98),
            accent: Color::srgb(0x0969da),
            accent_ink: Color::WHITE,
            accent_hover: Color::srgb(0x0860ca),
            selected: Color::srgb(0xddf4ff),
            danger: Color::srgb(0xcf222e),
            danger_hover: Color::srgb(0xb01a25),
            danger_bg: Color::srgb(0xffebe9),
            success: Color::srgb(0x1a7f37),
            success_bg: Color::srgb(0xdafbe1),
            warn: Color::srgb(0x9a6700),
            warn_bg: Color::srgb(0xfff8c5),
            add_bg: Color::srgb(0xdafbe1),
            add_ink: Color::srgb(0x116329),
            del_bg: Color::srgb(0xffebe9),
            del_ink: Color::srgb(0xa40e26),
            input_bg: Color::srgb(0xffffff),
            overlay: Color::srgba(0x1f232866),
            card_bg: Color::srgb(0xffffff),
            hairline: Color::srgb(0xe4e8ee),
            nav_active: Color::srgb(0xe9ecf1),
            switch_off: Color::srgb(0xc2c9d2),
            icon_tile: Color::srgba(0x0000000a),
            lane: [
                Color::srgb(0x0969da),
                Color::srgb(0x1a7f37),
                Color::srgb(0x8250df),
                Color::srgb(0xbf3989),
                Color::srgb(0x9a6700),
                Color::srgb(0xcf222e),
                Color::srgb(0x0550ae),
                Color::srgb(0x57606a),
            ],
        }
    }
}

fn lane_color(p: &Pal, idx: usize) -> Color {
    p.lane[idx % p.lane.len()]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnStyle {
    Primary,
    Secondary,
    Ghost,
    Danger,
    Link,
}

fn btn(key: impl IntoMemoKey, label: impl Into<String>, style: BtnStyle, p: &Pal) -> El {
    let label = label.into();
    let (bg, ink, hover, press) = match style {
        BtnStyle::Primary => (p.accent, p.accent_ink, p.accent_hover, p.accent),
        BtnStyle::Secondary => (p.bg, p.text, p.hover, p.press),
        BtnStyle::Ghost => (Color::TRANSPARENT, p.text, p.hover, p.press),
        BtnStyle::Danger => (p.danger, Color::WHITE, p.danger_hover, p.danger),
        BtnStyle::Link => (Color::TRANSPARENT, p.accent, p.hover, p.press),
    };
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(if style == BtnStyle::Link { 4.0 } else { 12.0 })
        .center()
        .radius(6.0)
        .fill(bg)
        .hover_fill(hover)
        .press_fill(press)
        .focus_border(p.accent)
        .child(
            text(label)
                .font(type_::LABEL)
                .color(ink)
                .a11y_hidden(),
        );
    if style == BtnStyle::Secondary {
        button = button.border(1.0, p.border);
    }
    button
}

fn disabled_btn(key: impl IntoMemoKey, label: impl Into<String>, p: &Pal) -> El {
    let label = label.into();
    el()
        .key(key)
        .role("button")
        .label(label.clone())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .fill(p.hover)
        .child(text(label).font(type_::LABEL).color(p.faint).a11y_hidden())
}

fn primary_disabled_btn(key: impl IntoMemoKey, label: impl Into<String>, p: &Pal) -> El {
    let label = label.into();
    el()
        .key(key)
        .role("button")
        .label(label.clone())
        .h(40.0)
        .px(12.0)
        .center()
        .radius(7.0)
        .fill(mix_disabled_accent(p))
        .child(text(label).font(type_::LABEL).color(p.muted).a11y_hidden())
}

fn spin(icon_el: El) -> El {
    icon_el.looping(LoopSpec::rotation(0.9).essential(true))
}

fn ic_spin(icon_def: &'static Icon, size: f32, color: Color) -> El {
    spin(ic(icon_def, size, color))
}

fn primary_busy_btn(key: impl IntoMemoKey, label: impl Into<String>, p: &Pal) -> El {
    let label = label.into();
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .center()
        .radius(7.0)
        .fill(mix_disabled_accent(p))
        .child(ic_spin(&REFRESH, 14.0, p.muted))
        .child(text(label).font(type_::LABEL).color(p.muted).a11y_hidden())
}

/// Disabled-looking action with a rotating progress icon, used while an async
/// request is in flight so the trigger stays visible and clearly busy.
fn busy_btn(key: impl IntoMemoKey, label: impl Into<String>, p: &Pal) -> El {
    let label = label.into();
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .h(30.0)
        .px(12.0)
        .gap(6.0)
        .center()
        .radius(6.0)
        .fill(p.hover)
        .child(ic_spin(&REFRESH, 13.0, p.faint))
        .child(text(label).font(type_::LABEL).color(p.faint).a11y_hidden())
}

fn operation_busy_label(op: &str, zh: bool) -> String {
    match (op, zh) {
        ("fetch", true) => "正在获取远端更新…",
        ("fetch", false) => "Fetching from remote…",
        ("sync", true) => "正在同步远端…",
        ("sync", false) => "Syncing with remote…",
        ("pull", true) => "正在拉取远端更新…",
        ("pull", false) => "Pulling from remote…",
        ("push", true) => "正在推送本地提交…",
        ("push", false) => "Pushing to remote…",
        ("commit", true) => "正在提交…",
        ("commit", false) => "Committing…",
        ("createBranch", true) => "正在创建分支…",
        ("createBranch", false) => "Creating branch…",
        ("switchBranch", true) => "正在切换分支…",
        ("switchBranch", false) => "Switching branch…",
        ("deleteBranch", true) => "正在删除分支…",
        ("deleteBranch", false) => "Deleting branch…",
        ("continue", true) => "正在继续操作…",
        ("continue", false) => "Continuing operation…",
        ("finish", true) => "正在完成后续操作…",
        ("finish", false) => "Finishing operation…",
        ("abort", true) => "正在中止操作…",
        ("abort", false) => "Aborting operation…",
        ("stashPush", true) => "正在保存到 stash…",
        ("stashPush", false) => "Saving to stash…",
        ("stashPop", true) => "正在恢复 stash…",
        ("stashPop", false) => "Restoring stash…",
        ("stashDrop", true) => "正在删除 stash…",
        ("stashDrop", false) => "Dropping stash…",
        ("discard", true) => "正在放弃改动…",
        ("discard", false) => "Discarding changes…",
        ("aiResolve", true) => "AI 正在解决冲突…",
        ("aiResolve", false) => "AI is resolving conflicts…",
        ("applyResolution", true) => "正在应用解决结果…",
        ("applyResolution", false) => "Applying resolution…",
        ("takeSide", true) => "正在采用所选一侧…",
        ("takeSide", false) => "Taking selected side…",
        ("markResolved", true) => "正在标记为已解决…",
        ("markResolved", false) => "Marking resolved…",
        (_, true) => "正在处理…",
        (_, false) => "Working…",
    }
    .to_string()
}

fn mix_disabled_accent(_p: &Pal) -> Color {
    // Muted primary fill used by the reference design for inactive actions.
    Color::srgba(0x4f7cff38)
}

fn icon_btn(key: impl IntoMemoKey, glyph: &'static Icon, help: &'static str, p: &Pal) -> El {
    icon_btn_sized(key, glyph, help, 18.0, p)
}

fn icon_btn_sized(key: impl IntoMemoKey, glyph: &'static Icon, help: &'static str, glyph_size: f32, p: &Pal) -> El {
    el()
        .key(key)
        .role("button")
        .label(help.to_string())
        .help(help.to_string())
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .size(30.0, 30.0)
        .center()
        .radius(7.0)
        .hover_fill(p.hover)
        .press_fill(p.press)
        .focus_border(p.accent)
        .child(ic(glyph, glyph_size, p.muted))
}

fn hdiv(p: &Pal) -> El {
    el().w_full().h(1.0).fill(p.border).a11y_hidden()
}

fn vdiv(p: &Pal) -> El {
    el().w(1.0).h_full().fill(p.border).a11y_hidden()
}

fn checkbox(checked: bool, p: &Pal) -> El {
    let mut box_el = el()
        .size(16.0, 16.0)
        .radius(4.0)
        .center()
        .border(1.0, if checked { p.accent } else { p.border })
        .fill(if checked { p.accent } else { Color::TRANSPARENT });
    if checked {
        box_el = box_el.child(text("✓").font(type_::LABEL).color(Color::WHITE).a11y_hidden());
    }
    box_el
}

fn toggle_el(on: bool, p: &Pal) -> El {
    let (w, h, k) = (34.0, 20.0, 16.0);
    let inset = (h - k) / 2.0;
    el()
        .size(w, h)
        .radius(h / 2.0)
        .fill(if on { p.accent } else { p.switch_off })
        .child(
            el()
                .size(k, k)
                .absolute(if on { w - k - inset } else { inset }, inset)
                .radius(k / 2.0)
                .fill(Color::WHITE),
        )
        .a11y_hidden()
}

fn text_input_style<'a>(field: &'a rune::TextEdit, p: &Pal) -> El {
    text_input(field, type_::BODY)
        .color(p.text)
        .placeholder("", p.faint)
        .min_h(36.0)
        .px(10.0)
        .py(8.0)
        .radius(6.0)
        .fill(p.input_bg)
        .border(1.0, p.border)
        .focus_border(p.accent)
}

fn card(p: &Pal) -> El {
    col().w_full().gap(12.0).padding(16.0).radius(8.0).fill(p.panel).border(1.0, p.border)
}

fn vstr(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn vbool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(false)
}

fn vi64(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(|x| x.as_i64()).unwrap_or(0)
}

fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(|x| x.as_array()).map(|a| a.as_slice()).unwrap_or(&[])
}


fn base_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| path.to_string())
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = s.effective_dark(cx.system_dark());
    let p = pal(dark);
    let zh = s.zh();
    let width = cx.window_width();

    let main: El = if s.selected.is_none() {
        welcome_pane(s, &p, zh)
    } else if let Some(snapshot) = &s.snapshot {
        let repo = s.repo().unwrap_or_default();
        if !repo.is_repo {
            non_repo_pane(s, &p, zh, &repo)
        } else {
            repo_pane(s, snapshot, &p, zh, width)
        }
    } else {
        loading_pane(s, &p, zh)
    };

    let mut root = row()
        .key("root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(p.bg)
        .on_key_preview(|s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| handle_shortcut(s, ev, tx))
        .child(if s.cfg.collapsed_sidebar { collapsed_sidebar(&p, zh) } else { repo_sidebar(s, &p, zh) })
        .child(vdiv(&p))
        .child(main);

    root = root.child(overlays(s, &p, zh));
    root
}

fn handle_add_repo_result(
    s: &mut AppState,
    res: Result<Option<std::path::PathBuf>, rune::FileDialogError>,
    tx: &mut Tx,
) {
    match res {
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
    }
}

fn handle_shortcut(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.settings_open
        || s.conflict.is_some()
        || s.discard_confirm.is_some()
        || s.delete_branch_confirm.is_some()
        || s.abort_confirm
        || s.stash_drop_confirm.is_some()
        || s.add_dialog.is_some()
        || s.add_menu_open
    {
        return false;
    }
    if ev.mods.cmd {
        match ev.key {
            Key::Text(ref t) if t == "1" => {
                s.switch_tab(Tab::Commit);
                return true;
            }
            Key::Text(ref t) if t == "2" => {
                s.switch_tab(Tab::Changes);
                return true;
            }
            Key::Text(ref t) if t == "3" => {
                s.switch_tab(Tab::History);
                return true;
            }
            Key::Text(ref t) if t == "4" => {
                s.switch_tab(Tab::Repo);
                return true;
            }
            _ => {}
        }
        if ev.is_command('r') {
            s.request_snapshot(true, true);
            s.request_graph(s.graph_all);
            s.request_overview(true);
            return true;
        }
        if ev.is_command(',') {
            s.open_settings();
            return true;
        }
        if ev.is_command('o') {
            if ev.mods.shift {
                s.open_clone_dialog();
            } else {
                let title = if s.zh() { "添加已有仓库" } else { "Add existing repository" }.to_string();
                tx.open_folder(FileDialogOptions { title, ..FileDialogOptions::default() }, |s: &mut AppState, res, tx| {
                    handle_add_repo_result(s, res, tx);
                });
            }
            return true;
        }
        if ev.is_command('n') && !ev.mods.shift {
            s.open_create_dialog();
            return true;
        }
    }
    if ev.key == Key::Escape {
        if s.branch_menu_open {
            s.branch_menu_open = false;
            return true;
        }
    }
    if ev.key == Key::Enter && ev.mods.cmd && s.tab == Tab::Commit {
        s.commit_now();
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------

fn sidebar_top_pad() -> f32 {
    if cfg!(target_os = "macos") { 36.0 } else { 12.0 }
}

fn repo_sidebar(s: &AppState, p: &Pal, zh: bool) -> El {
    let mut add_btn = icon_btn("add-repo", &PLUS, if zh { "添加仓库" } else { "Add repository" }, p);
    add_btn = add_btn.on_press(|s: &mut AppState| s.open_add_menu());
    let refresh_help = if zh { "刷新仓库状态" } else { "Refresh repositories" };
    let refresh_btn = if s.sidebar_refreshing {
        el()
            .key("refresh-overview")
            .role("button")
            .label(refresh_help.to_string())
            .help(refresh_help.to_string())
            .size(30.0, 30.0)
            .center()
            .radius(7.0)
            .child(ic_spin(&REFRESH, 18.0, p.accent))
    } else {
        icon_btn("refresh-overview", &REFRESH, refresh_help, p)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                if s.sidebar_refreshing {
                    return;
                }
                s.request_overview(true);
                s.request_snapshot(false, false);
                tx.wake_at(tx.clock() + 0.6);
            })
    };
    let settings_btn = icon_btn("settings-btn", &SETTINGS, if zh { "设置" } else { "Settings" }, p)
        .on_press(|s: &mut AppState| s.open_settings());
    let collapse_btn = icon_btn("collapse-sidebar", &crate::icons::PANEL_LEFT, if zh { "收起侧边栏" } else { "Collapse sidebar" }, p)
        .on_press(|s: &mut AppState| {
            s.cfg.collapsed_sidebar = true;
            s.save_config();
        });

    let count_label = if zh {
        format!("{} 个工作区", s.cfg.repos.len())
    } else {
        format!("{} repo{}", s.cfg.repos.len(), if s.cfg.repos.len() == 1 { "" } else { "s" })
    };
    let header = row()
        .w_full()
        .center_y()
        .justify_between()
        .px(14.0)
        .pt(sidebar_top_pad())
        .pb(8.0)
        .child(
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(text(if zh { "仓库" } else { "Repositories" }).font(type_::TITLE).color(p.text).truncate())
                .child(text(count_label).font(type_::LABEL).color(p.muted).truncate()),
        )
        .child(
            row().gap(0.0).shrink_by(0.0)
                .child(collapse_btn)
                .child(settings_btn)
                .child(refresh_btn)
                .child(add_btn),
        );

    let mut top = col().w_full().child(header);
    if !s.cfg.repos.is_empty() {
        top = top.child(
            row().w_full().px(12.0).pb(8.0).child(
                text_input_style(&s.repo_filter, p)
                    .key("repo-filter")
                    .label(if zh { "筛选工作区" } else { "Filter workspaces" })
                    .placeholder(if zh { "筛选工作区" } else { "Filter workspaces" }, p.faint)
                    .w_full()
                    .h(34.0)
                    .on_edit(|s: &mut AppState| &mut s.repo_filter),
            ),
        );
        let (status_text, status_color, status_icon) = if s.sidebar_refreshing {
            (
                if zh { "正在刷新仓库状态…" } else { "Refreshing workspaces…" }.to_string(),
                p.muted,
                "↻",
            )
        } else if !s.sidebar_status.is_empty() {
            (
                s.sidebar_status.clone(),
                if s.sidebar_status_ok { p.success } else { p.danger },
                if s.sidebar_status_ok { "✓" } else { "⚠" },
            )
        } else if s.overview_at > 0 {
            (
                if zh { "状态无变化 · 刚刚" } else { "Up to date · just now" }.to_string(),
                p.success,
                "✓",
            )
        } else {
            (
                if zh { "等待检查仓库状态" } else { "Waiting for status" }.to_string(),
                p.muted,
                "·",
            )
        };
        let status_icon_el = if s.sidebar_refreshing {
            ic_spin(&REFRESH, 13.0, status_color)
        } else {
            text(status_icon).font(type_::LABEL).color(status_color)
        };
        top = top.child(
            row().w_full().px(14.0).pb(8.0).gap(6.0).center_y()
                .child(status_icon_el)
                .child(text(status_text).font(type_::LABEL).color(status_color).truncate()),
        );
    }

    let mut body = col().key("repo-groups").w_full().gap(2.0).padding(8.0);
    if s.cfg.repos.is_empty() {
        body = body.child(
            col()
                .key("repo-empty")
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .child(
                    text(if zh { "还没有仓库" } else { "No repositories yet" })
                        .font(type_::BODY)
                        .color(p.text),
                )
                .child(
                    text(if zh {
                        "点击右上角的 ＋ 克隆、新建或添加已有 Git 仓库。所有操作都在本机完成。"
                    } else {
                        "Click ＋ above to clone, create or add an existing Git repository. Everything stays on this machine."
                    })
                    .font(type_::LABEL)
                    .color(p.muted)
                    .wrap(),
                ),
        );
    } else {
        let filter = s.repo_filter.text.trim().to_lowercase();
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut visible = 0usize;
        for path in &s.cfg.repos {
            if !filter.is_empty() && !path.to_lowercase().contains(&filter) {
                continue;
            }
            visible += 1;
            let parent = Path::new(path)
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|p| p.to_str())
                .map(|name| name.to_string())
                .unwrap_or_else(|| if zh { "其他" } else { "Other" }.to_string());
            groups.entry(parent).or_default().push(path.clone());
        }
        if visible == 0 {
            body = body.child(
                col().key("repo-filter-empty").w_full().padding(12.0)
                    .child(text(if zh { "没有匹配的仓库" } else { "No matching repositories" }).font(type_::LABEL).color(p.muted)),
            );
        }
        for (group, paths) in groups {
            let label = if group.is_ascii() { group.to_uppercase() } else { group };
            let mut section = col().key(format!("group-{label}")).w_full().gap(2.0).pt(6.0);
            section = section.child(
                text(label)
                    .font(type_::LABEL)
                    .color(p.faint)
                    .px(8.0)
                    .pb(2.0),
            );
            for path in paths {
                section = section.child(repo_row(s, &path, p, zh));
            }
            body = body.child(section);
        }
    }

    col()
        .key("sidebar")
        .w(252.0)
        .h_full()
        .min_h(0.0)
        .shrink()
        .fill(p.sidebar)
        .child(top)
        .child(hdiv(p))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(body),
        )
}

fn collapsed_sidebar(p: &Pal, zh: bool) -> El {
    col()
        .key("sidebar-rail")
        .w(46.0)
        .h_full()
        .shrink()
        .fill(p.sidebar)
        .items_center()
        .pt(sidebar_top_pad())
        .gap(12.0)
        .child(
            icon_btn("expand-sidebar", &crate::icons::PANEL_LEFT, if zh { "展开侧边栏" } else { "Expand sidebar" }, p)
                .on_press(|s: &mut AppState| {
                    s.cfg.collapsed_sidebar = false;
                    s.save_config();
                }),
        )
        .child(
            el().size(28.0, 28.0).radius(8.0).center().fill(p.accent)
                .child(ic(&BRANCH, 16.0, Color::WHITE)),
        )
}

fn repo_row(s: &AppState, path: &str, p: &Pal, zh: bool) -> El {
    let selected = s.selected.as_deref() == Some(path);
    let overview = s.repo_overviews.get(path).cloned().unwrap_or(Value::Null);
    let name = if let Some(n) = overview.get("name").and_then(|v| v.as_str()) {
        if n.is_empty() { base_name(path) } else { n.to_string() }
    } else {
        base_name(path)
    };
    let is_repo = overview.get("isRepo").and_then(|v| v.as_bool()).unwrap_or(true);
    let error = overview.get("error").and_then(|v| v.as_str()).filter(|e| !e.is_empty());
    let branch = overview.get("branch").and_then(|v| v.as_str()).unwrap_or("");
    let ahead = vi64(&overview, "ahead");
    let behind = vi64(&overview, "behind");
    let changed = vi64(&overview, "changed");
    let highlighted = s
        .highlight_until
        .get(path)
        .map(|until| *until > now_ms())
        .unwrap_or(false);

    let mut meta_parts: Vec<String> = Vec::new();
    if is_repo {
        if !branch.is_empty() {
            meta_parts.push(branch.to_string());
        } else if overview.get("initial").and_then(|v| v.as_bool()).unwrap_or(false) {
            meta_parts.push(if zh { "未诞生分支" } else { "unborn" }.into());
        }
        if behind > 0 {
            meta_parts.push(format!("↓{behind}"));
        }
        if ahead > 0 {
            meta_parts.push(format!("↑{ahead}"));
        }
    } else {
        meta_parts.push(if zh { "路径不可访问或不是仓库" } else { "Not a repository" }.into());
    }
    let meta_text = if is_repo {
        meta_parts.join(" · ")
    } else {
        meta_parts.join(" · ")
    };

    let path_owned = path.to_string();
    let path_for_select = path.to_string();
    let remove = if selected {
        el()
            .key(format!("remove-repo-{path}"))
            .role("button")
            .label(if zh { "移除仓库" } else { "Remove repository" })
            .help(if zh { "从列表移除" } else { "Remove from list" })
            .focusable(true)
            .cursor(Cursor::Pointer)
            .size(22.0, 22.0)
            .center()
            .radius(4.0)
            .hover_fill(p.press)
            .on_press(move |s: &mut AppState| s.remove_repo(&path_owned))
            .child(text("×").font(type_::LABEL).color(p.faint))
    } else {
        el()
    };

    let mut row_el = row()
        .key(format!("repo-row-{path}"))
        .role("button")
        .label(name.clone())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .px(8.0)
        .py(7.0)
        .gap(10.0)
        .center_y()
        .radius(7.0)
        .fill(if selected {
            p.selected
        } else if highlighted {
            p.warn_bg
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected { p.selected } else { p.hover })
        .press_fill(p.press)
        .on_press(move |s: &mut AppState| s.select_repo(path_for_select.clone()))
        .child(
            el()
                .size(28.0, 28.0)
                .radius(7.0)
                .center()
                .fill(if selected { p.panel } else { p.panel })
                .border(1.0, if selected { p.border } else { Color::TRANSPARENT })
                .child(ic(&BRANCH, 15.0, if selected { p.accent } else { p.muted })),
        )
        .child(
            col().grow(1.0).shrink().gap(2.0)
                .child(text(name).font(type_::BODY).color(p.text).truncate().shrink())
                .child(
                    text(meta_text)
                        .font(type_::LABEL)
                        .color(if is_repo { p.muted } else { p.danger })
                        .truncate(),
                ),
        );
    if changed > 0 && is_repo {
        row_el = row_el.child(
            el()
                .px(7.0)
                .h(20.0)
                .center()
                .radius(10.0)
                .fill(p.warn_bg)
                .child(text(format!("{changed}")).font(type_::LABEL).color(p.warn)),
        );
    }
    row_el = row_el.child(remove);
    if let Some(err) = error {
        row_el = row_el.child(el().help(err.to_string()));
    }
    row_el
}

// ---------------------------------------------------------------------------
// Main panes
// ---------------------------------------------------------------------------

fn welcome_pane(_s: &AppState, p: &Pal, zh: bool) -> El {
    let mut add = btn("welcome-add", if zh { "添加仓库…" } else { "Add repository…" }, BtnStyle::Primary, p);
    add = add.on_press(|s: &mut AppState| s.open_add_menu());
    col()
        .key("welcome")
        .grow(1.0)
        .h_full()
        .center()
        .gap(14.0)
        .fill(p.bg)
        .child(
            el().size(56.0, 56.0).radius(15.0).fill(p.accent).center()
                .child(ic(&BRANCH, 30.0, Color::WHITE)),
        )
        .child(
            text("WDX Git")
                .font(TextStyle::new(22.0, 700.0))
                .color(p.text),
        )
        .child(
            text(if zh {
                "在你常用的 AI 会话旁边，一键完成 commit、同步与冲突处理。"
            } else {
                "Commit, sync and resolve conflicts next to any AI session."
            })
            .font(type_::BODY)
            .color(p.muted),
        )
        .child(add)
        .child(
            text(if zh {
                "不强制推送、不自动变基、不改写历史；仓库和模型配置只保存在本机。"
            } else {
                "No force push, no automatic rebase, no history rewrite. Everything stays local."
            })
            .font(type_::LABEL)
            .color(p.faint),
        )
}

fn loading_pane(s: &AppState, p: &Pal, zh: bool) -> El {
    let _ = s;
    col()
        .key("loading")
        .grow(1.0)
        .h_full()
        .center()
        .gap(8.0)
        .fill(p.bg)
        .child(
            row().gap(8.0).center_y()
                .child(ic_spin(&SYNC, 16.0, p.accent))
                .child(text(if zh { "正在读取仓库…" } else { "Loading repository…" }).font(type_::BODY).color(p.muted)),
        )
}

fn non_repo_pane(s: &AppState, p: &Pal, zh: bool, repo: &RepoInfo) -> El {
    let path = s.selected.clone().unwrap_or_default();
    col()
        .key("not-a-repo")
        .grow(1.0)
        .h_full()
        .center()
        .gap(10.0)
        .padding(24.0)
        .fill(p.bg)
        .child(
            text(if zh { "这个目录不是 Git 仓库" } else { "This folder is not a Git repository" })
                .font(type_::TITLE)
                .color(p.text),
        )
        .child(text(path).font(type_::LABEL).color(p.muted))
        .child(
            text(repo.error.clone().unwrap_or_default())
                .font(type_::LABEL)
                .color(p.faint)
                .wrap(),
        )
}

fn repo_pane(s: &AppState, snapshot: &Value, p: &Pal, zh: bool, width: f32) -> El {
    let repo = s.repo().unwrap_or_default();
    let mut column = col()
        .key("repo-pane")
        .grow(1.0)
        .shrink()
        .h_full()
        .min_h(0.0)
        .fill(p.bg)
        .child(toolbar(s, snapshot, &repo, p, zh));

    if s.operation_in_progress() {
        column = column.child(operation_bar(s, snapshot, p, zh));
    }
    column = column.child(tab_bar(s, snapshot, p, zh));

    let content = match s.tab {
        Tab::Commit => commit_tab(s, p, zh, width),
        Tab::Changes => changes_tab(s, p, zh, width),
        Tab::History => history_tab(s, p, zh, width),
        Tab::Repo => repo_tab(s, snapshot, p, zh),
    };
    column = column.child(
        col().key("repo-content").w_full().grow(1.0).min_h(0.0).child(content),
    );
    column = column.child(status_line(s, p, zh));
    column
}

fn toolbar(s: &AppState, _snapshot: &Value, repo: &RepoInfo, p: &Pal, zh: bool) -> El {
    let repo_name = if repo.name.is_empty() {
        s.selected.as_deref().map(base_name).unwrap_or_default()
    } else {
        repo.name.clone()
    };
    let branch_label = if repo.detached {
        if zh { "游离 HEAD" } else { "Detached HEAD" }.to_string()
    } else {
        repo.branch.clone().unwrap_or_else(|| {
            if repo.initial { if zh { "未诞生分支" } else { "Unborn branch" } } else { "HEAD" }.into()
        })
    };
    let upstream_text = if repo.upstream_gone {
        format!("{} ({})", repo.upstream.clone().unwrap_or_default(), if zh { "已失效" } else { "gone" })
    } else if let Some(upstream) = &repo.upstream {
        upstream.clone()
    } else if repo.has_remote {
        repo.remote_name.clone().unwrap_or_else(|| "origin".into())
    } else {
        if zh { "未配置远端" } else { "No remote" }.to_string()
    };

    // Repository switching lives in the left sidebar; the header just names it.
    let repo_btn = row()
        .key("repo-title")
        .gap(6.0)
        .center_y()
        .h(32.0)
        .px(4.0)
        .child(text(repo_name.clone()).font(type_::TITLE).color(p.text));

    let header = row()
        .w_full()
        .px(20.0)
        .pt(10.0)
        .pb(8.0)
        .center_y()
        .justify_between()
        .child(repo_btn)
        .child(
            text(upstream_text)
                .font(type_::LABEL)
                .color(if repo.upstream_gone { p.danger } else { p.muted })
                .truncate(),
        );

    let branch_op = match s.operation_busy.as_deref() {
        Some("switchBranch") => Some(operation_busy_label("switchBranch", zh)),
        Some("createBranch") => Some(operation_busy_label("createBranch", zh)),
        Some("deleteBranch") => Some(operation_busy_label("deleteBranch", zh)),
        _ => None,
    };
    let branch_blocked = s.operation_busy.is_some() || s.background_running();
    let branch_display = branch_op.clone().unwrap_or_else(|| branch_label.clone());
    let branch_icon = ic(
        &BRANCH,
        18.0,
        if branch_op.is_some() || !branch_blocked { p.accent } else { p.muted },
    );
    let branch_icon = if branch_op.is_some() { spin(branch_icon) } else { branch_icon };
    let branch_btn = row()
        .key("branch-menu-btn")
        .role("button")
        .label(format!("{} · {}", if zh { "分支" } else { "Branch" }, branch_display))
        .focusable(true)
        .press_on_return()
        .cursor(if branch_blocked { Cursor::Default } else { Cursor::Pointer })
        .grow(1.0)
        .h(56.0)
        .px(14.0)
        .gap(10.0)
        .center_y()
        .radius(9.0)
        .hover_fill(if branch_blocked { Color::TRANSPARENT } else { p.hover })
        .on_press(|s: &mut AppState| {
            if s.operation_busy.is_some() || s.background_running() {
                return;
            }
            s.branch_menu_open = !s.branch_menu_open;
            s.branch_menu_filter.replace_text("");
            s.new_branch_open = false;
            s.new_branch_name.replace_text("");
            s.new_branch_from.replace_text("");
        })
        .child(branch_icon)
        .child(
            col().grow(1.0).shrink().gap(1.0)
                .child(text(if zh { "当前分支" } else { "Current branch" }).font(type_::LABEL).color(p.faint))
                .child(
                    text(branch_display)
                        .font(type_::BODY)
                        .color(if branch_op.is_some() { p.accent } else if branch_blocked { p.muted } else { p.text })
                        .truncate(),
                ),
        )
        .child(text("▾").font(type_::LABEL).color(if branch_blocked { p.faint } else { p.muted }));

    let (label, sub, enabled) = sync_button_text(repo, zh);
    let bg_running = s.background_running();
    let sync_mode: Option<String> = match s.operation_busy.as_deref() {
        Some(mode @ ("fetch" | "sync" | "pull" | "push")) => Some(mode.to_string()),
        _ => s.background_mode(),
    };
    let sync_busy = sync_mode.is_some();
    let sync_label = match &sync_mode {
        Some(mode) => operation_busy_label(mode, zh),
        None => label.clone(),
    };
    let sync_sub = match sync_mode.as_deref() {
        Some("fetch") => {
            if zh { "正在检查远端更新…" } else { "Checking remote for updates…" }.to_string()
        }
        Some(_) => {
            if zh { "正在与远端同步…" } else { "Syncing with remote…" }.to_string()
        }
        None => sub.clone(),
    };
    let blocked = s.operation_busy.is_some() || bg_running;
    let actionable = enabled && !blocked;

    let mut sync_icon = ic(
        &SYNC,
        18.0,
        if sync_busy || actionable { p.accent } else { p.muted },
    );
    if sync_busy {
        sync_icon = spin(sync_icon);
    }

    let mut sync_btn = row()
        .key("sync-btn")
        .role("button")
        .label(sync_label.clone())
        .focusable(true)
        .press_on_return()
        .cursor(if actionable { Cursor::Pointer } else { Cursor::Default })
        .grow(1.0)
        .h(56.0)
        .px(14.0)
        .gap(10.0)
        .center_y()
        .radius(9.0)
        .hover_fill(if actionable { p.hover } else { Color::TRANSPARENT })
        .on_press(|s: &mut AppState| {
            if s.operation_busy.is_some() || s.background_running() {
                return;
            }
            let Some(repo) = s.repo() else { return };
            let (_, _, enabled) = sync_button_text(&repo, s.zh());
            if !enabled {
                return;
            }
            if repo.detached || (repo.behind == 0 && repo.ahead == 0) {
                s.start_fetch();
            } else {
                s.start_sync("sync", true);
            }
        })
        .child(sync_icon)
        .child(
            col().grow(1.0).shrink().gap(1.0)
                .child(
                    text(sync_label)
                        .font(type_::BODY)
                        .color(if sync_busy || actionable { p.text } else { p.muted })
                        .truncate(),
                )
                .child(
                    text(sync_sub)
                        .font(type_::LABEL)
                        .color(if sync_busy { p.muted } else { p.faint })
                        .truncate(),
                ),
        );
    if repo.behind > 0 && !repo.upstream_gone {
        sync_btn = sync_btn.child(
            el().h(22.0).px(7.0).center().radius(11.0).fill(p.selected)
                .child(text(format!("↓{}", repo.behind)).font(type_::LABEL).color(p.accent)),
        );
    }
    if repo.ahead > 0 && !repo.upstream_gone {
        sync_btn = sync_btn.child(
            el().h(22.0).px(7.0).center().radius(11.0).fill(p.selected)
                .child(text(format!("↑{}", repo.ahead)).font(type_::LABEL).color(p.accent)),
        );
    }

    let control = row()
        .key("toolbar")
        .w_full()
        .h(56.0)
        .radius(10.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .child(branch_btn)
        .child(vdiv(p))
        .child(sync_btn);

    col()
        .key("toolbar")
        .w_full()
        .child(header)
        .child(row().w_full().px(20.0).pb(4.0).child(control))
}


fn branch_menu(s: &AppState, snapshot: &Value, p: &Pal, zh: bool) -> El {
    let filter = s.branch_menu_filter.text.trim().to_lowercase();
    let current_branch = vstr(&snapshot["repo"], "branch");
    let mut dialog = col()
        .key("branch-menu")
        .role("dialog")
        .label(if zh { "切换分支" } else { "Switch branch" })
        .w(620.0)
        .h(680.0)
        .max_h_full()
        .padding(0.0)
        .gap(0.0)
        .radius(12.0)
        .fill(p.bg)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut AppState, _| s.branch_menu_open = false)
        .on_escape(|s: &mut AppState, _| s.branch_menu_open = false)
        .focus_return("branch-menu-btn");

    let head = row().w_full().px(20.0).py(14.0).gap(10.0).center_y().fill(p.panel)
        .child(
            col().grow(1.0).shrink().gap(2.0)
                .child(modal_title(if zh { "切换分支" } else { "Switch branch" }, p))
                .child(
                    text(if zh {
                        format!("当前分支：{current_branch}")
                    } else {
                        format!("Current branch: {current_branch}")
                    })
                    .font(type_::LABEL)
                    .color(p.muted)
                    .truncate(),
                ),
        )
        .child(icon_btn("branch-close", &X, if zh { "关闭" } else { "Close" }, p)
            .on_press(|s: &mut AppState| s.branch_menu_open = false));
    dialog = dialog.child(head).child(hdiv(p));

    let mut body = col().w_full().grow(1.0).min_h(0.0).gap(10.0).padding(16.0);

    let mut filter_row = row().w_full().gap(8.0).center_y();
    filter_row = filter_row.child(
        text_input_style(&s.branch_menu_filter, p)
            .key("branch-filter")
            .label(if zh { "筛选分支" } else { "Filter branches" })
            .placeholder(if zh { "筛选分支…" } else { "Filter branches…" }, p.faint)
            .grow(1.0)
            .shrink()
            .on_edit(|s: &mut AppState| &mut s.branch_menu_filter),
    );
    if s.new_branch_open {
        filter_row = filter_row.child(
            btn("cancel-new-branch", if zh { "取消" } else { "Cancel" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState| {
                    s.new_branch_open = false;
                }),
        );
    } else {
        filter_row = filter_row.child(
            btn("new-branch-toggle", if zh { "＋ 新建分支" } else { "＋ New branch" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState| {
                    s.new_branch_open = true;
                    s.new_branch_name.replace_text("");
                    s.new_branch_from.replace_text("");
                }),
        );
    }
    body = body.child(filter_row);

    if s.new_branch_open {
        let mut form = col().w_full().gap(8.0).padding(12.0).radius(8.0).fill(p.panel).border(1.0, p.border);
        form = form.child(
            text_input_style(&s.new_branch_name, p)
                .key("new-branch-name")
                .label(if zh { "新分支名" } else { "New branch name" })
                .placeholder(if zh { "分支名，如 feat/sync" } else { "Branch name, e.g. feat/sync" }, p.faint)
                .w_full()
                .on_edit(|s: &mut AppState| &mut s.new_branch_name),
        );
        form = form.child(
            text_input_style(&s.new_branch_from, p)
                .key("new-branch-from")
                .label(if zh { "起点（可选）" } else { "From (optional)" })
                .placeholder(if zh { "起点 commit / 分支（可选）" } else { "Start point (optional)" }, p.faint)
                .w_full()
                .on_edit(|s: &mut AppState| &mut s.new_branch_from),
        );
        form = form.child(
            row().w_full().gap(8.0).justify_end().child(
                btn("create-branch", if zh { "创建并切换" } else { "Create branch" }, BtnStyle::Primary, p)
                    .on_press(|s: &mut AppState| {
                        let name = s.new_branch_name.text.trim().to_string();
                        let from = s.new_branch_from.text.trim().to_string();
                        if name.is_empty() {
                            return;
                        }
                        if !s.require_busy_free() {
                            return;
                        }
                        s.branch_menu_open = false;
                        s.new_branch_open = false;
                        s.operation_busy = Some("createBranch".into());
                        let repo = s.selected.clone().unwrap_or_default();
                        s.shared.call(
                            Action::CreateBranch,
                            repo.clone(),
                            "createBranch",
                            serde_json::json!({"cwd": repo, "name": name, "from": from}),
                        );
                    }),
            ),
        );
        body = body.child(form);
    }

    let branches = arr(snapshot, "branches");
    let mut locals: Vec<&Value> = branches.iter().filter(|b| vstr(b, "kind") == "local").collect();
    locals.sort_by_key(|b| if vbool(b, "current") { 0 } else { 1 });
    let remotes: Vec<&Value> = branches.iter().filter(|b| vstr(b, "kind") == "remote").collect();
    let mut list = col().w_full().gap(2.0);
    if !locals.is_empty() {
        list = list.child(
            text(if zh { "本地分支" } else { "Local branches" })
                .font(type_::LABEL)
                .color(p.faint)
                .px(6.0)
                .pb(2.0),
        );
    }
    let branch_rows = |items: Vec<&Value>, remote: bool, list: El| -> El {
        let mut list = list;
        for branch in items {
            let name = vstr(branch, "name");
            if !filter.is_empty() && !name.to_lowercase().contains(&filter) {
                continue;
            }
            let current = vbool(branch, "current");
            let ahead = vi64(branch, "ahead");
            let behind = vi64(branch, "behind");
            let date = vstr(branch, "date");
            let mut meta_parts: Vec<String> = Vec::new();
            if ahead > 0 {
                meta_parts.push(format!("↑{ahead}"));
            }
            if behind > 0 {
                meta_parts.push(format!("↓{behind}"));
            }
            if !date.is_empty() {
                meta_parts.push(date);
            }
            let meta = meta_parts.join(" · ");
            let action_name = name.clone();
            let delete_name = name.clone();
            let mut row_el = row()
                .key(format!("branch-option-{name}"))
                .role("button")
                .label(name.clone())
                .focusable(true)
                .cursor(if current && !remote { Cursor::Default } else { Cursor::Pointer })
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .fill(if current { p.selected } else { Color::TRANSPARENT })
                .hover_fill(if current { p.selected } else { p.hover })
                .on_press(move |s: &mut AppState| {
                    if !remote {
                        // clicking the current branch simply closes the menu
                        if s.snapshot.as_ref().map(|v| vstr(&v["repo"], "branch") == action_name).unwrap_or(false) {
                            s.branch_menu_open = false;
                            return;
                        }
                    }
                    if !s.require_busy_free() {
                        return;
                    }
                    s.operation_busy = Some("switchBranch".into());
                    s.branch_menu_open = false;
                    let repo = s.selected.clone().unwrap_or_default();
                    s.shared.call(
                        Action::SwitchBranch,
                        repo.clone(),
                        "switchBranch",
                        serde_json::json!({"cwd": repo, "name": action_name}),
                    );
                })
                .child(text(if current { "✓" } else { " " }).font(type_::LABEL).color(p.accent))
                .child(
                    col().grow(1.0).shrink().gap(1.0)
                        .child(text(name.clone()).font(type_::BODY).color(p.text).truncate())
                        .child(
                            text(if remote {
                                if zh {
                                    if meta.is_empty() { "远程分支".to_string() } else { format!("远程分支 · {meta}") }
                                } else if meta.is_empty() {
                                    "Remote branch".to_string()
                                } else {
                                    format!("Remote branch · {meta}")
                                }
                            } else {
                                meta
                            })
                            .font(type_::LABEL)
                            .color(p.faint)
                            .truncate(),
                        ),
                );
            if remote {
                row_el = row_el.child(
                    text(if zh { "检出" } else { "Checkout" }).font(type_::LABEL).color(p.accent),
                );
            } else if !current {
                row_el = row_el.child(
                    el()
                        .key(format!("branch-delete-{name}"))
                        .role("button")
                        .label(if zh { "删除分支" } else { "Delete branch" })
                        .help(if zh { "删除分支…" } else { "Delete branch…" })
                        .focusable(true)
                        .cursor(Cursor::Pointer)
                        .h(26.0)
                        .px(8.0)
                        .center()
                        .radius(5.0)
                        .hover_fill(p.danger_bg)
                        .on_press(move |s: &mut AppState| {
                            s.branch_menu_open = false;
                            s.delete_branch_confirm = Some(delete_name.clone());
                        })
                        .child(text(if zh { "删除" } else { "Delete" }).font(type_::LABEL).color(p.muted)),
                );
            }
            list = list.child(row_el);
        }
        list
    };
    if !locals.is_empty() {
        list = branch_rows(locals, false, list);
    }
    if !remotes.is_empty() {
        list = list.child(
            text(if zh { "远程分支" } else { "Remote branches" })
                .font(type_::LABEL)
                .color(p.faint)
                .px(6.0)
                .pt(8.0)
                .pb(2.0),
        );
        list = branch_rows(remotes, true, list);
    }
    if list.children.is_empty() {
        list = list.child(
            col().w_full().padding(28.0).center()
                .child(text(if zh { "没有匹配的分支" } else { "No matching branches" }).font(type_::LABEL).color(p.muted)),
        );
    }
    let branch_scroll = col()
        .key("branch-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(list);
    body = body.child(branch_scroll);
    dialog = dialog.child(body);
    modal_backdrop("modal-branch-menu", p, dialog)
}

fn operation_bar(s: &AppState, snapshot: &Value, p: &Pal, zh: bool) -> El {
    let op = snapshot.get("operation").cloned().unwrap_or(Value::Null);
    let kinds: Vec<&str> = [
        ("merge", if zh { "合并" } else { "Merge" }),
        ("rebase", if zh { "变基" } else { "Rebase" }),
        ("cherryPick", if zh { "Cherry-pick" } else { "Cherry-pick" }),
        ("revert", if zh { "还原" } else { "Revert" }),
    ]
    .iter()
    .filter(|(key, _)| vbool(&op, key))
    .map(|(_, label)| *label)
    .collect();
    let conflicted = vi64(&op, "conflicted");
    let mut bar = row()
        .key("operation-bar")
        .w_full()
        .px(14.0)
        .py(7.0)
        .gap(10.0)
        .center_y()
        .fill(p.warn_bg);
    let mut label = if zh {
        format!("{} 进行中", kinds.join(" / "))
    } else {
        format!("{} in progress", kinds.join(" / "))
    };
    if conflicted > 0 {
        label.push_str(&if zh { format!(" · {conflicted} 个冲突未解决") } else { format!(" · {conflicted} conflict(s) to resolve") });
    }
    bar = bar.child(text(label).font(type_::LABEL).color(p.warn)).child(spacer());
    let op_busy = s.operation_busy.as_deref();
    let busy_continue = matches!(op_busy, Some("continue") | Some("finish"));
    let busy_abort = op_busy == Some("abort");
    let locked = s.operation_busy.is_some() || s.background_running();
    if conflicted == 0 {
        bar = bar.child(if busy_continue {
            busy_btn("op-continue", if zh { "继续中…" } else { "Continuing…" }, p)
        } else if locked {
            disabled_btn("op-continue", if zh { "继续" } else { "Continue" }, p)
        } else {
            btn("op-continue", if zh { "继续" } else { "Continue" }, BtnStyle::Primary, p)
                .on_press(|s: &mut AppState| {
                    s.operation_busy = Some("continue".into());
                    let repo = s.selected.clone().unwrap_or_default();
                    let push_intent = s.finish_flow.push_intent;
                    if push_intent {
                        s.finish_flow.push_intent = true;
                    }
                    s.shared.call(
                        Action::ContinueOp { push_intent },
                        repo.clone(),
                        "continueOperation",
                        serde_json::json!({"cwd": repo}),
                    );
                })
        });
    } else {
        bar = bar.child(disabled_btn("op-continue", if zh { "继续（先解决冲突）" } else { "Continue (resolve conflicts first)" }, p));
    }
    bar = bar.child(if busy_abort {
        busy_btn("op-abort", if zh { "中止中…" } else { "Aborting…" }, p)
    } else if locked {
        disabled_btn("op-abort", if zh { "中止" } else { "Abort" }, p)
    } else {
        btn("op-abort", if zh { "中止" } else { "Abort" }, BtnStyle::Secondary, p)
            .on_press(|s: &mut AppState| {
                s.abort_confirm = true;
            })
    });
    bar
}

fn tab_bar(s: &AppState, snapshot: &Value, p: &Pal, zh: bool) -> El {
    let _ = snapshot;
    let change_count = s.changes().len();
    let conflict_count = s.conflicts().len();
    let mut tabs = row().key("tabs").gap(4.0).h(44.0).px(18.0).items_center();
    for tab in [Tab::Commit, Tab::Changes, Tab::History, Tab::Repo] {
        let active = s.tab == tab;
        let mut label = tab.label(zh).to_string();
        if tab == Tab::Changes && change_count > 0 {
            label = format!("{label} {change_count}");
        }
        if tab == Tab::Changes && conflict_count > 0 {
            label = format!("{label} · ⚠{conflict_count}");
        }
        let item = row()
            .key(format!("tab-{}", match tab { Tab::Commit => "commit", Tab::Changes => "changes", Tab::History => "history", Tab::Repo => "repo" }))
            .role("tab")
            .label(tab.label(zh))
            .checked(active)
            .focusable(true)
            .press_on_return()
            .cursor(Cursor::Pointer)
            .h(30.0)
            .px(14.0)
            .center()
            .radius(7.0)
            .fill(if active { p.panel } else { Color::TRANSPARENT })
            .hover_fill(if active { p.panel } else { p.hover })
            .on_press(move |s: &mut AppState| s.switch_tab(tab))
            .child(text(label).font(type_::LABEL).color(if active { p.text } else { p.muted }));
        tabs = tabs.child(item);
    }
    tabs
}

// ---------------------------------------------------------------------------
// Commit tab
// ---------------------------------------------------------------------------

fn commit_tab(s: &AppState, p: &Pal, zh: bool, width: f32) -> El {
    let wide = width >= 980.0;
    let show_diff = s.diff_sel.as_ref().map(|d| d.origin == Tab::Commit).unwrap_or(false);
    if wide && show_diff {
        row()
            .key("commit-wide")
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(commit_left(s, p, zh, true, false))
            .child(vdiv(p))
            .child(diff_pane(s, p, zh, true))
    } else if wide {
        row()
            .key("commit-single")
            .w_full()
            .h_full()
            .min_h(0.0)
            .justify_center()
            .child(commit_left(s, p, zh, true, true))
    } else if show_diff {
        detail_shell(s, p, zh, diff_pane(s, p, zh, false))
    } else {
        commit_left(s, p, zh, false, true)
    }
}

fn commit_left(s: &AppState, p: &Pal, zh: bool, wide: bool, single: bool) -> El {
    let repo = s.repo().unwrap_or_default();
    let changes = s.changes();
    let selected = s.selected_paths();
    let conflicted = s.conflicts();
    let in_progress = s.operation_in_progress();
    let bg_running = s.background_running();
    let branch = repo.branch.clone().unwrap_or_else(|| if zh { "当前分支" } else { "current branch" }.into());

    let mut body = col().key("commit-scroll").w_full().gap(14.0).padding(18.0);
    if changes.is_empty() {
        body = body.child(
            col().key("no-changes").w_full().px(2.0)
                .child(text(if zh { "没有未提交的改动" } else { "No local changes" }).font(type_::LABEL).color(p.muted)),
        );
    }

    let provider_label = match s.cfg.ai.provider.as_str() {
        "magpie" => if zh { "Magpie（自动读取本机配置）" } else { "Magpie (local config)" },
        "openai" => if zh { "OpenAI 兼容" } else { "OpenAI-compatible" },
        "anthropic" => "Anthropic",
        "claude" => "Claude Code CLI",
        "codex" => "Codex CLI",
        "opencode" => "OpenCode CLI",
        "gemini" => "Gemini CLI",
        _ => "AI",
    };
    let selected_model = s.cfg.ai.selected_model();
    let model_label = if selected_model.is_empty() || selected_model == "default" {
        provider_label.to_string()
    } else {
        format!("{} · {}", provider_label, selected_model)
    };

    // AI commit card
    let mut ai_card = col()
        .key("ai-card")
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .radius(10.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text("✦").font(type_::BODY).color(p.accent))
                .child(
                    text(if zh { "AI 生成提交信息" } else { "Generate commit message" })
                        .font(type_::TITLE)
                        .color(p.text),
                )
                .child(spacer())
                .child(icon_btn("ai-settings-btn", &SETTINGS, if zh { "设置" } else { "Settings" }, p)
                    .on_press(|s: &mut AppState| s.open_settings())),
        );

    if let Some(preview) = &s.preview {
        if !s.ai_editing {
            ai_card = ai_card.child(preview_readonly(s, preview, p, zh));
        }
    }

    if s.ai_busy {
        ai_card = ai_card.child(
            row()
                .gap(8.0)
                .center_y()
                .child(ic_spin(&SYNC, 15.0, p.accent))
                .child(
                    text(if zh { "正在生成提交信息…" } else { "Writing the commit message…" })
                        .font(type_::LABEL)
                        .color(p.muted),
                ),
        );
    }

    let show_inputs = s.ai_editing || s.preview.is_none();
    if show_inputs && !s.ai_busy {
        if s.preview.is_none() && !s.ai_editing {
            let status_text = if changes.is_empty() {
                if zh { "没有未提交的改动" } else { "No local changes" }.to_string()
            } else if selected.is_empty() {
                if zh { "没有选中的改动" } else { "No changes selected" }.to_string()
            } else if zh {
                format!("将根据选中的 {} 个文件生成信息，只写内容，不会自动提交。", selected.len())
            } else {
                format!("Uses the {} selected file(s); it only writes the message, never commits.", selected.len())
            };
            ai_card = ai_card.child(text(status_text).font(type_::BODY).color(p.muted));
        }
        if s.ai_editing || s.message_edited || s.preview.is_none() {
            let hint_field = text_input_style(&s.commit_hint, p)
                .key("ai-hint")
                .label(if zh { "给 AI 的补充提示（可选）" } else { "Optional hint for AI" })
                .placeholder(
                    if zh { "补充要求（可选），例如：说明测试范围" } else { "Optional hint, e.g. note the testing scope" },
                    p.faint,
                )
                .w_full()
                .h(38.0)
                .on_edit(|s: &mut AppState| &mut s.commit_hint);
            ai_card = ai_card.child(hint_field);
        }
        if s.ai_editing {
            ai_card = ai_card.child(
                text(if zh { "提交标题" } else { "Summary" })
                    .font(type_::LABEL)
                    .color(p.muted),
            );
            ai_card = ai_card.child(
                text_input_style(&s.commit_summary, p)
                    .key("commit-summary")
                    .label(if zh { "提交标题" } else { "Commit summary" })
                    .placeholder(if zh { "提交标题（必填）" } else { "Summary (required)" }, p.faint)
                    .w_full()
                    .h(38.0)
                    .single_line()
                    .read_only(s.ai_busy)
                    .on_edit(|s: &mut AppState| &mut s.commit_summary)
                    .on_input_change(|s: &mut AppState, _| {
                        s.message_edited = true;
                    })
                    .on_submit(|s: &mut AppState, _tx: &mut Tx| s.commit_now()),
            );
            ai_card = ai_card.child(
                text(if zh { "详细说明" } else { "Description" })
                    .font(type_::LABEL)
                    .color(p.muted),
            );
            ai_card = ai_card.child(
                text_input_style(&s.commit_body, p)
                    .key("commit-body")
                    .label(if zh { "提交详细说明" } else { "Commit description" })
                    .placeholder(if zh { "详细说明（可选）" } else { "Description (optional)" }, p.faint)
                    .w_full()
                    .h(110.0)
                    .return_inserts_newline(true)
                    .read_only(s.ai_busy)
                    .on_edit(|s: &mut AppState| &mut s.commit_body)
                    .on_input_change(|s: &mut AppState, _| {
                        s.message_edited = true;
                    }),
            );
        }
        if s.replace_prompt {
            ai_card = ai_card.child(
                col()
                    .w_full()
                    .gap(6.0)
                    .padding(10.0)
                    .radius(6.0)
                    .fill(p.warn_bg)
                    .child(
                        text(if zh {
                            "重新生成会替换你手写的提交信息。确认替换吗？（替换后仍可一步撤销）"
                        } else {
                            "Regenerating will replace your hand-written message. Replace it? You can undo once."
                        })
                        .font(type_::LABEL)
                        .color(p.warn)
                        .wrap(),
                    )
                    .child(
                        row().gap(8.0).justify_end()
                            .child(btn("replace-cancel", if zh { "取消" } else { "Cancel" }, BtnStyle::Secondary, p)
                                .on_press(|s: &mut AppState| s.cancel_replace()))
                            .child(btn("replace-confirm", if zh { "确认替换" } else { "Replace" }, BtnStyle::Primary, p)
                                .on_press(|s: &mut AppState| s.confirm_replace())),
                    ),
            );
        }
        let generate_label = if zh { "✦  AI 写提交信息" } else { "✦  Write with AI" };
        let generate_btn = if s.ai_busy {
            primary_disabled_btn("ai-generate", if zh { "生成中…" } else { "Writing…" }, p).w_full()
        } else if selected.is_empty() {
            primary_disabled_btn("ai-generate", generate_label, p).w_full()
        } else {
            btn("ai-generate", generate_label, BtnStyle::Primary, p)
                .w_full()
                .h(40.0)
                .on_press(|s: &mut AppState| s.request_ai_commit_with_replace_confirm())
        };
        if s.replace_prompt {
            // confirmation bar already shows actions
        } else {
            let mut actions = col().w_full().gap(8.0);
            actions = actions.child(generate_btn);
            if s.preview.is_none() && !s.ai_editing {
                actions = actions.child(
                    btn("write-myself", if zh { "自己写" } else { "Write it myself" }, BtnStyle::Ghost, p)
                        .w_full()
                        .h(36.0)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.ai_editing = true;
                            s.message_edited = true;
                            tx.focus("commit-summary", true);
                        }),
                );
            }
            if s.ai_editing && s.preview.is_none() {
                actions = actions.child(
                    btn("preview-back", if zh { "仅预览" } else { "Preview" }, BtnStyle::Secondary, p)
                        .w_full()
                        .h(36.0)
                        .on_press(|s: &mut AppState| {
                            if !s.commit_summary.text.trim().is_empty() || !s.commit_body.text.trim().is_empty() {
                                let subject = s.commit_summary.text.trim().to_string();
                                let body = s.commit_body.text.trim().to_string();
                                s.preview = Some(AiPreview {
                                    subject,
                                    body,
                                    model: String::new(),
                                    fallback: false,
                                    attempts: 0,
                                    warning: String::new(),
                                });
                                s.ai_editing = false;
                            }
                        }),
                );
            }
            if s.ai_replace_undo.is_some() {
                actions = actions.child(
                    row().w_full().justify_center().child(
                        btn("undo-replace", if zh { "撤销替换" } else { "Undo replace" }, BtnStyle::Link, p)
                            .on_press(|s: &mut AppState| s.undo_ai_replace()),
                    ),
                );
            }
            ai_card = ai_card.child(actions);
        }
    }
    if !s.ai_error.is_empty() {
        ai_card = ai_card.child(
            text(s.ai_error.clone()).font(type_::LABEL).color(p.danger).wrap(),
        );
    }
    if !model_label.is_empty() && s.preview.is_none() {
        ai_card = ai_card.child(text(model_label).font(type_::LABEL).color(p.faint));
    }
    body = body.child(ai_card);

    // Conflicts banner in commit tab
    if !conflicted.is_empty() {
        let mut actions = row().gap(8.0).flex_wrap().center_y();
        actions = actions.child(if s.resolve_all_active {
            busy_btn("commit-resolve-all", if zh { "AI 解决中…" } else { "Resolving with AI…" }, p)
        } else {
            btn("commit-resolve-all", if zh { "AI 解决全部冲突" } else { "Resolve all with AI" }, BtnStyle::Primary, p)
                .on_press(|s: &mut AppState| {
                    let paths = s.conflicts();
                    let push = s.finish_flow.push_intent;
                    s.start_resolve_all(paths, push);
                })
        });
        actions = actions.child(btn("commit-open-conflict", if zh { "打开冲突中心" } else { "Open conflict centre" }, BtnStyle::Secondary, p)
            .on_press(|s: &mut AppState| {
                if let Some(path) = s.conflicts().first().cloned() {
                    let push = s.finish_flow.push_intent;
                    s.open_conflict(path, push);
                }
            }));
        if s.resolve_all_active {
            actions = actions.child(
                text(if zh { "正在逐个解决冲突，请稍候…" } else { "Resolving conflicts one by one…" })
                    .font(type_::LABEL)
                    .color(p.danger),
            );
        }
        body = body.child(
            col()
                .key("commit-conflicts")
                .w_full()
                .gap(6.0)
                .padding(10.0)
                .radius(8.0)
                .fill(p.danger_bg)
                .border(1.0, p.danger)
                .child(
                    text(if zh {
                        format!("还有 {} 个冲突文件未解决，解决后才能提交", conflicted.len())
                    } else {
                        format!("{} conflicted file(s) must be resolved before committing", conflicted.len())
                    })
                    .font(type_::BODY)
                    .color(p.danger),
                )
                .child(actions),
        );
    }

    // File list
    let mut files_card = col().key("commit-files").w_full().gap(2.0);
    let summary_title = if zh {
        format!("将提交 {} 个文件到 {}", selected.len(), branch)
    } else {
        format!("Commit {} file(s) to {}", selected.len(), branch)
    };
    let files_toggle_label = if s.commit_files_expanded {
        if zh { "收起列表" } else { "Hide list" }
    } else {
        if zh { "查看列表" } else { "Show list" }
    };
    files_card = files_card.child(
        row().w_full().center_y().justify_between().gap(8.0).px(4.0).pb(4.0)
            .child(text(summary_title).font(type_::LABEL).color(p.muted).shrink())
            .child(
                row().gap(8.0).center_y()
                    .child(text(if zh { "全选" } else { "All" }).font(type_::LABEL).color(p.muted))
                    .child(
                        el().key("commit-select-all").role("checkbox")
                            .label(if zh { "全选文件" } else { "Select all files" })
                            .checked(selected.len() == changes.len() && !changes.is_empty())
                            .focusable(true)
                            .cursor(Cursor::Pointer)
                            .size(18.0, 18.0)
                            .center()
                            .on_press(|s: &mut AppState| {
                                if !s.selected_paths().is_empty() {
                                    for path in s.all_change_paths() {
                                        s.excluded.insert(path);
                                    }
                                } else {
                                    s.excluded.clear();
                                }
                            })
                            .child(checkbox(selected.len() == changes.len() && !changes.is_empty(), p)),
                    )
                    .child(
                        btn("commit-files-toggle", files_toggle_label, BtnStyle::Ghost, p)
                            .on_press(|s: &mut AppState| {
                                s.commit_files_expanded = !s.commit_files_expanded;
                            }),
                    ),
            ),
    );
    if changes.is_empty() {
        files_card = files_card.child(
            col()
                .key("no-changes")
                .w_full()
                .padding(18.0)
                .gap(6.0)
                .center()
                .child(text(if zh { "没有本地改动" } else { "No local changes" }).font(type_::BODY).color(p.text))
                .child(
                    text(if zh {
                        "工作区是干净的。等 AI 改完代码或文档后，新的改动会出现在这里。"
                    } else {
                        "The working tree is clean. New edits will appear here."
                    })
                    .font(type_::LABEL)
                    .color(p.muted)
                    .wrap(),
                ),
        );
    } else if s.commit_files_expanded {
        let mut list = col().w_full().gap(2.0);
        for entry in &changes {
            let checked = !s.excluded.contains(&entry.path);
            let path_owned = entry.path.clone();
            let mut row_el = row()
                .key(format!("commit-file-{}", entry.path))
                .w_full()
                .px(6.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .hover_fill(p.hover)
                .cursor(Cursor::Pointer);
            row_el = row_el
                .child(
                    el()
                        .key(format!("commit-check-{}", entry.path))
                        .role("checkbox")
                        .label(entry.path.clone())
                        .checked(checked)
                        .focusable(true)
                        .cursor(Cursor::Pointer)
                        .size(20.0, 20.0)
                        .center()
                        .on_press({
                            let path_owned = path_owned.clone();
                            move |s: &mut AppState| {
                                let now_excluded = !s.excluded.contains(&path_owned);
                                s.set_excluded(&path_owned, now_excluded);
                            }
                        })
                        .child(checkbox(checked, p)),
                )
                .child(status_badge(&entry, p))
                .child(file_label(&entry, p))
                .child(spacer());
            if entry.group == "conflict" {
                row_el = row_el.child(
                    el().px(6.0).h(20.0).center().radius(10.0).fill(p.danger_bg)
                        .child(text(if zh { "冲突" } else { "Conflict" }).font(type_::LABEL).color(p.danger)),
                );
            }
            row_el = row_el.on_press({
                let entry = entry.clone();
                move |s: &mut AppState| open_change_entry(s, &entry)
            });
            list = list.child(row_el);
        }
        files_card = files_card.child(list);
    }
    if !changes.is_empty() {
        body = body.child(files_card);
    }

    // Footer: push-after toggle + commit button (sticky)
    let can_commit = !selected.is_empty()
        && !s.commit_message().trim().is_empty()
        && conflicted.is_empty()
        && !in_progress
        && !bg_running
        && s.operation_busy.is_none();
    let commit_label = if in_progress {
        if zh { "先继续或中止当前操作" } else { "Continue or abort the operation first" }.to_string()
    } else if !conflicted.is_empty() {
        if zh { "先解决冲突" } else { "Resolve conflicts first" }.to_string()
    } else if selected.is_empty() {
        if zh { "没有选中改动" } else { "No changes selected" }.to_string()
    } else if s.commit_message().trim().is_empty() {
        if zh { "填写提交信息" } else { "Enter a commit message" }.to_string()
    } else if s.operation_busy.as_deref() == Some("commit") {
        if zh { "正在提交…" } else { "Committing…" }.to_string()
    } else if s.operation_busy.is_some() || bg_running {
        if zh { "正在处理…" } else { "Working…" }.to_string()
    } else if zh {
        format!("提交 {} 个文件到 {}", selected.len(), branch)
    } else {
        format!("Commit {} file(s) to {}", selected.len(), branch)
    };
    let commit_btn = if can_commit {
        btn("commit-btn", commit_label, BtnStyle::Primary, p)
            .w_full()
            .h(42.0)
            .radius(8.0)
            .default_button()
            .on_press(|s: &mut AppState| s.commit_now())
    } else if s.operation_busy.as_deref() == Some("commit") {
        primary_busy_btn("commit-btn", commit_label, p)
            .w_full()
            .h(42.0)
            .radius(8.0)
    } else {
        primary_disabled_btn("commit-btn", commit_label, p)
            .w_full()
            .h(42.0)
            .radius(8.0)
    };
    let push_toggle = row()
        .key("push-after-commit")
        .role("checkbox")
        .label(if zh { "提交后推送" } else { "Push after commit" })
        .checked(s.cfg.push_after_commit)
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .px(2.0)
        .py(2.0)
        .gap(8.0)
        .center_y()
        .on_press(|s: &mut AppState| {
            s.cfg.push_after_commit = !s.cfg.push_after_commit;
            s.save_config();
        })
        .child(checkbox(s.cfg.push_after_commit, p))
        .child(text(if zh { "提交后推送" } else { "Push after commit" }).font(type_::LABEL).color(p.text));
    let footnote_text = if zh {
        "提交时只会暂存选中的文件；在「变更」里可以取消勾选。"
    } else {
        "Only checked files are staged for this commit; uncheck them in Changes."
    };
    let footer = col()
        .key("commit-footer")
        .w_full()
        .gap(10.0)
        .px(18.0)
        .pt(8.0)
        .pb(10.0)
        .child(hdiv(p))
        .child(commit_btn)
        .child(push_toggle)
        .child(text(footnote_text).font(type_::LABEL).color(p.faint).wrap());

    let scroll = col()
        .key("commit-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(body);

    let panel = col()
        .key("commit-left")
        .h_full()
        .min_h(0.0)
        .shrink()
        .child(scroll)
        .child(footer);
    if wide {
        if single {
            panel.w(720.0)
        } else {
            panel.w(430.0)
        }
    } else {
        panel.w_full()
    }
}

fn preview_readonly(s: &AppState, preview: &AiPreview, p: &Pal, zh: bool) -> El {
    let mut content = col().w_full().gap(6.0);
    content = content.child(
        text(if zh { "提交标题" } else { "Summary" })
            .font(type_::LABEL)
            .color(p.muted),
    );
    content = content.child(
        col()
            .key("preview-subject")
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(p.bg)
            .border(1.0, p.border)
            .child(text(preview.subject.clone()).font(type_::BODY).color(p.text).wrap_anywhere()),
    );
    content = content.child(
        text(if zh { "详细说明" } else { "Description" })
            .font(type_::LABEL)
            .color(p.muted),
    );
    let body_text = if preview.body.is_empty() {
        if zh { "（无详细说明）" } else { "(no description)" }
    } else {
        preview.body.as_str()
    };
    content = content.child(
        col()
            .key("preview-body")
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(p.bg)
            .border(1.0, p.border)
            .child(text(body_text.to_string()).font(type_::BODY).color(if preview.body.is_empty() { p.faint } else { p.text }).wrap_anywhere()),
    );
    let mut meta = String::new();
    if !preview.model.is_empty() {
        meta.push_str(&preview.model);
    }
    if preview.attempts > 1 {
        meta.push_str(&format!(" · {}×", preview.attempts));
    }
    if preview.fallback {
        meta.push_str(if zh { " · 降级文案" } else { " · fallback" });
    }
    if !meta.is_empty() {
        content = content.child(text(meta).font(type_::LABEL).color(p.faint));
    }
    if !preview.warning.is_empty() {
        content = content.child(
            text(preview.warning.clone()).font(type_::LABEL).color(p.warn).wrap(),
        );
    }
    let ai_busy = s.ai_busy;
    content = content.child(
        row().w_full().gap(8.0).center_y()
            .child(if ai_busy {
                disabled_btn("preview-edit", if zh { "编辑" } else { "Edit" }, p)
            } else {
                btn("preview-edit", if zh { "编辑" } else { "Edit" }, BtnStyle::Secondary, p)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.ai_editing = true;
                        tx.focus("commit-summary", true);
                    })
            })
            .child(if ai_busy {
                busy_btn("preview-regenerate", if zh { "生成中…" } else { "Writing…" }, p)
            } else {
                btn("preview-regenerate", if zh { "重新生成" } else { "Regenerate" }, BtnStyle::Secondary, p)
                    .on_press(|s: &mut AppState| {
                        if s.ai_busy {
                            return;
                        }
                        if s.message_edited {
                            s.pending_replace_undo = Some((s.commit_summary.text.clone(), s.commit_body.text.clone()));
                            s.replace_prompt = true;
                        } else {
                            s.start_ai_commit();
                        }
                    })
            })
            .child(if ai_busy {
                disabled_btn("preview-write-myself", if zh { "自己写" } else { "Write it myself" }, p)
            } else {
                btn("preview-write-myself", if zh { "自己写" } else { "Write it myself" }, BtnStyle::Link, p)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.ai_editing = true;
                        tx.focus("commit-summary", true);
                    })
            })
            .child(spacer())
            .child(
                // Undo replace lives in the preview state too.
                if s.ai_replace_undo.is_some() {
                    btn("undo-replace-preview", if zh { "撤销替换" } else { "Undo replace" }, BtnStyle::Link, p)
                        .on_press(|s: &mut AppState| s.undo_ai_replace())
                } else {
                    el()
                },
            ),
    );
    content
}

fn status_badge(entry: &ChangeEntry, p: &Pal) -> El {
    let (bg, ink) = status_colors(entry, p);
    let letter = entry.display_letter().chars().next().unwrap_or('M');
    el()
        .size(20.0, 20.0)
        .radius(4.0)
        .center()
        .fill(bg)
        .child(text(letter.to_string()).font(type_::LABEL).color(ink).a11y_hidden())
}

fn status_colors(entry: &ChangeEntry, p: &Pal) -> (Color, Color) {
    if entry.group == "conflict" {
        return (p.danger_bg, p.danger);
    }
    if entry.group == "untracked" {
        return (p.success_bg, p.success);
    }
    match entry.status.chars().next().unwrap_or('M') {
        'A' | '?' => (p.success_bg, p.success),
        'D' => (p.danger_bg, p.danger),
        'R' | 'C' => (p.selected, p.accent),
        'U' => (p.danger_bg, p.danger),
        _ => (p.warn_bg, p.warn),
    }
}

fn file_label(entry: &ChangeEntry, p: &Pal) -> El {
    let parts: Vec<&str> = entry.path.split('/').collect();
    let name = parts.last().copied().unwrap_or(&entry.path);
    let parent = if parts.len() > 1 {
        format!("{}/", parts[..parts.len() - 1].join("/"))
    } else if let Some(old) = &entry.old_path {
        format!(" ← {old}")
    } else {
        String::new()
    };
    row()
        .gap(4.0)
        .center_y()
        .shrink()
        .child(text(name.to_string()).font(type_::BODY).color(p.text).truncate())
        .child(text(parent).font(type_::LABEL).color(p.faint).truncate())
}

fn open_change_entry(s: &mut AppState, entry: &ChangeEntry) {
    if entry.group == "conflict" {
        let push = s.finish_flow.push_intent;
        s.open_conflict(entry.path.clone(), push);
        return;
    }
    let mode = if entry.group == "untracked" {
        "untracked"
    } else if entry.group == "staged" {
        "staged"
    } else {
        "worktree"
    };
    let sel = DiffSel {
        mode: mode.to_string(),
        path: entry.path.clone(),
        hash: None,
        origin: s.tab,
    };
    s.request_diff(sel);
}

// ---------------------------------------------------------------------------
// Changes tab
// ---------------------------------------------------------------------------

fn changes_tab(s: &AppState, p: &Pal, zh: bool, width: f32) -> El {
    let wide = width >= 980.0;
    let show_detail = s.diff_sel.as_ref().map(|d| d.origin == Tab::Changes).unwrap_or(false);
    if wide {
        row()
            .key("changes-wide")
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(changes_list(s, p, zh, true))
            .child(vdiv(p))
            .child(diff_pane(s, p, zh, true))
    } else if show_detail {
        detail_shell(s, p, zh, diff_pane(s, p, zh, false))
    } else {
        changes_list(s, p, zh, false)
    }
}

fn changes_list(s: &AppState, p: &Pal, zh: bool, wide: bool) -> El {
    let filter = s.changes_filter.text.trim().to_lowercase();
    let changes: Vec<ChangeEntry> = s
        .changes()
        .into_iter()
        .filter(|e| filter.is_empty() || e.path.to_lowercase().contains(&filter))
        .collect();
    let conflicts = s.conflicts();
    let selected = s.selected_paths();

    let mut top = row().w_full().gap(8.0).center_y().padding(12.0);
    top = top.child(
        text_input_style(&s.changes_filter, p)
            .key("changes-filter")
            .label(if zh { "筛选改动" } else { "Filter changes" })
            .placeholder(if zh { "筛选文件…" } else { "Filter files…" }, p.faint)
            .grow(1.0)
            .shrink()
            .on_edit(|s: &mut AppState| &mut s.changes_filter),
    );
    top = top.child(
        text(if zh { format!("已选 {}", selected.len()) } else { format!("{} selected", selected.len()) })
            .font(type_::LABEL)
            .color(p.muted),
    );

    let mut list = col().key("changes-list-body").w_full().gap(2.0).padding(8.0);

    if !conflicts.is_empty() {
        let mut banner = col().w_full().gap(6.0).padding(10.0).radius(8.0).fill(p.danger_bg).border(1.0, p.danger);
        banner = banner.child(
            text(if zh {
                format!("{} 个文件存在冲突", conflicts.len())
            } else {
                format!("{} conflicted file(s)", conflicts.len())
            })
            .font(type_::BODY)
            .color(p.danger),
        );
        let mut conflict_actions = row().gap(8.0).flex_wrap().center_y();
        conflict_actions = conflict_actions.child(if s.resolve_all_active {
            busy_btn("changes-resolve-all", if zh { "AI 解决中…" } else { "Resolving with AI…" }, p)
        } else {
            btn("changes-resolve-all", if zh { "AI 解决全部" } else { "Resolve all with AI" }, BtnStyle::Primary, p)
                .on_press(|s: &mut AppState| {
                    let paths = s.conflicts();
                    let push = s.finish_flow.push_intent;
                    s.start_resolve_all(paths, push);
                })
        });
        conflict_actions = conflict_actions.child(btn("changes-open-conflict", if zh { "逐个解决" } else { "Resolve one by one" }, BtnStyle::Secondary, p)
            .on_press(|s: &mut AppState| {
                if let Some(path) = s.conflicts().first().cloned() {
                    let push = s.finish_flow.push_intent;
                    s.open_conflict(path, push);
                }
            }));
        if s.resolve_all_active {
            conflict_actions = conflict_actions.child(
                text(if zh { "正在逐个解决冲突，请稍候…" } else { "Resolving conflicts one by one…" })
                    .font(type_::LABEL)
                    .color(p.danger),
            );
        }
        banner = banner.child(conflict_actions);
        list = list.child(banner);
    }

    if changes.is_empty() {
        list = list.child(
            col().w_full().padding(32.0).center().gap(8.0)
                .child(
                    el().size(40.0, 40.0).radius(10.0).center().fill(p.icon_tile)
                        .child(ic(&CHECK_CIRCLE, 22.0, p.success)),
                )
                .child(text(if zh { "没有改动" } else { "No changes" }).font(TextStyle::new(14.0, 600.0)).color(p.text))
                .child(
                    text(if zh { "工作区是干净的，可以放心同步。" } else { "The working tree is clean — safe to sync." })
                        .font(type_::LABEL)
                        .color(p.muted),
                ),
        );
    }

    for entry in &changes {
        let checked = !s.excluded.contains(&entry.path);
        let selected_row = s.diff_sel.as_ref().map(|d| d.path == entry.path && d.origin == Tab::Changes).unwrap_or(false);
        let total_changes = s.changes().len();
        let all_selected = selected.len() == total_changes && total_changes > 0;
        let _ = all_selected;
        let path_owned = entry.path.clone();
        let mut row_el = row()
            .key(format!("change-row-{}", entry.path))
            .role("button")
            .label(entry.path.clone())
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w_full()
            .px(6.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .fill(if selected_row { p.selected } else { Color::TRANSPARENT })
            .hover_fill(if selected_row { p.selected } else { p.hover })
            .child(
                el()
                    .key(format!("change-check-{}", entry.path))
                    .role("checkbox")
                    .label(entry.path.clone())
                    .checked(checked)
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .size(20.0, 20.0)
                    .center()
                    .on_press({
                        let path_owned = path_owned.clone();
                        move |s: &mut AppState| {
                            let now_excluded = !s.excluded.contains(&path_owned);
                            s.set_excluded(&path_owned, now_excluded);
                        }
                    })
                    .child(checkbox(checked, p)),
            )
            .child(status_badge(entry, p))
            .child(file_label(entry, p))
            .child(spacer());
        // Discard action for non-conflict files (right side, shown as a small button).
        if entry.group != "conflict" {
            let discard_mode = if entry.group == "untracked" {
                "untracked"
            } else if entry.group == "staged" {
                "all"
            } else {
                "worktree"
            };
            let discard_path = entry.path.clone();
            let mode = discard_mode.to_string();
            row_el = row_el.child(
                el()
                    .key(format!("discard-{}", entry.path))
                    .role("button")
                    .label(if zh { "放弃改动" } else { "Discard changes" })
                    .help(if zh { "放弃改动…" } else { "Discard changes…" })
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .h(22.0)
                    .px(6.0)
                    .center()
                    .radius(4.0)
                    .hover_fill(p.danger_bg)
                    .on_press(move |s: &mut AppState| {
                        s.discard_confirm = Some((vec![discard_path.clone()], mode.clone()));
                    })
                    .child(text(if zh { "放弃" } else { "Discard" }).font(type_::LABEL).color(p.faint)),
            );
        }
        row_el = row_el.on_press({
            let entry = entry.clone();
            move |s: &mut AppState| open_change_entry(s, &entry)
        });
        list = list.child(row_el);
    }

    let scroll = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(list);
    let panel = col()
        .key("changes-left")
        .h_full()
        .min_h(0.0)
        .shrink()
        .child(top)
        .child(hdiv(p))
        .child(scroll);
    if wide {
        panel.w(340.0)
    } else {
        panel.w_full()
    }
}

// ---------------------------------------------------------------------------
// History tab
// ---------------------------------------------------------------------------

fn history_tab(s: &AppState, p: &Pal, zh: bool, width: f32) -> El {
    let wide = width >= 980.0;
    let left = history_list(s, p, zh, wide);
    if wide {
        row()
            .key("history-wide")
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(left)
            .child(vdiv(p))
            .child(history_detail(s, p, zh, true))
    } else if s.selected_commit.is_some() {
        detail_shell(s, p, zh, history_detail(s, p, zh, false))
    } else {
        left
    }
}

fn history_list(s: &AppState, p: &Pal, zh: bool, wide: bool) -> El {
    let filter = s.graph_filter.text.trim().to_lowercase();
    let mut top = row().w_full().gap(8.0).center_y().padding(12.0);
    top = top.child(
        text_input_style(&s.graph_filter, p)
            .key("history-filter")
            .label(if zh { "搜索提交" } else { "Search commits" })
            .placeholder(if zh { "搜索提交…" } else { "Search commits…" }, p.faint)
            .grow(1.0)
            .shrink()
            .on_edit(|s: &mut AppState| &mut s.graph_filter),
    );
    let mut controls = row().w_full().gap(6.0).px(12.0).pb(8.0).center_y();
    controls = controls.child(if s.history_loading {
        disabled_btn("graph-all", if zh { "全部分支" } else { "All branches" }, p)
    } else {
        btn("graph-all", if zh { "全部分支" } else { "All branches" }, if s.graph_all { BtnStyle::Secondary } else { BtnStyle::Ghost }, p)
            .on_press(|s: &mut AppState| {
                if !s.graph_all {
                    s.request_graph(true);
                }
            })
    });
    controls = controls.child(if s.history_loading {
        disabled_btn("graph-current", if zh { "当前分支" } else { "Current branch" }, p)
    } else {
        btn("graph-current", if zh { "当前分支" } else { "Current branch" }, if !s.graph_all { BtnStyle::Secondary } else { BtnStyle::Ghost }, p)
            .on_press(|s: &mut AppState| {
                if s.graph_all {
                    s.request_graph(false);
                }
            })
    });
    controls = controls.child(spacer());
    if s.history_loading {
        controls = controls.child(
            text(if zh { "正在刷新…" } else { "Refreshing…" })
                .font(type_::LABEL)
                .color(p.muted),
        );
    }
    controls = controls.child(if s.history_loading {
        el()
            .key("history-refresh")
            .role("button")
            .label(if zh { "正在刷新历史…" } else { "Refreshing history…" })
            .help(if zh { "正在刷新历史…" } else { "Refreshing history…" })
            .size(30.0, 30.0)
            .center()
            .radius(7.0)
            .child(ic_spin(&REFRESH, 18.0, p.accent))
    } else {
        icon_btn("history-refresh", &REFRESH, if zh { "刷新历史" } else { "Refresh history" }, p)
            .on_press(|s: &mut AppState| {
                if !s.history_loading {
                    s.request_graph(s.graph_all);
                }
            })
    });

    let commit_count = s.history.len();
    let list: El = if s.history_loading && s.history.is_empty() {
        col().key("history-list-body").w_full().padding(6.0).child(
            col().w_full().padding(20.0).center().gap(8.0)
                .child(ic_spin(&SYNC, 16.0, p.accent))
                .child(text(if zh { "正在读取历史…" } else { "Loading history…" }).font(type_::LABEL).color(p.muted)),
        )
    } else if s.history.is_empty() {
        col().key("history-list-body").w_full().padding(6.0).child(
            col().w_full().padding(32.0).center().gap(8.0)
                .child(
                    el().size(40.0, 40.0).radius(10.0).center().fill(p.icon_tile)
                        .child(ic(&GIT_COMMIT, 22.0, p.faint)),
                )
                .child(text(if zh { "还没有提交" } else { "No commits yet" }).font(TextStyle::new(14.0, 600.0)).color(p.text))
                .child(text(if zh { "完成第一次提交后会出现在这里。" } else { "Your first commit will appear here." }).font(type_::LABEL).color(p.muted)),
        )
    } else {
        let items: Arc<Vec<Value>> = Arc::new(
            s.history
                .iter()
                .filter(|commit| {
                    if filter.is_empty() {
                        return true;
                    }
                    vstr(commit, "subject").to_lowercase().contains(&filter)
                        || vstr(commit, "author").to_lowercase().contains(&filter)
                        || vstr(commit, "full").to_lowercase().contains(&filter)
                })
                .cloned()
                .collect(),
        );
        if items.is_empty() {
            col().key("history-list-body").w_full().padding(6.0).child(
                col().w_full().padding(28.0).center().gap(8.0)
                    .child(ic(&SEARCH, 20.0, p.faint))
                    .child(text(if zh { "没有匹配的提交" } else { "No matching commits" }).font(TextStyle::new(13.5, 500.0)).color(p.muted)),
            )
        } else {
            let keys = items.clone();
            let rows = items.clone();
            let pal = *p;
            // Only the rows in (and near) the viewport are laid out and painted.
            col()
                .key("history-list-body")
                .w_full()
                .h_full()
                .growth(GrowthSpec::default())
                .virtual_rows(
                    items.len(),
                    56.0,
                    move |_s: &AppState, i: usize| {
                        let full = keys
                            .get(i)
                            .and_then(|c| c.get("full"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        Cow::Owned(format!("history-row-{full}"))
                    },
                    move |s: &AppState, i: usize| {
                        history_row(s, &rows[i], &pal, zh)
                    },
                )
        }
    };
    let count_label = if zh {
        format!("{} 个提交", commit_count)
    } else {
        format!("{} commits", commit_count)
    };
    let scroll = col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(list);
    let panel = col()
        .key("history-left")
        .h_full()
        .min_h(0.0)
        .shrink()
        .child(top)
        .child(controls)
        .child(hdiv(p))
        .child(scroll)
        .child(
            el().w_full().px(12.0).py(6.0).child(text(count_label).font(type_::LABEL).color(p.faint)),
        );
    if wide {
        panel.w(390.0)
    } else {
        panel.w_full()
    }
}

fn history_row(s: &AppState, commit: &Value, p: &Pal, zh: bool) -> El {
    let _ = zh;
    let full = vstr(commit, "full");
    let subject = vstr(commit, "subject");
    let author = vstr(commit, "author");
    let date = vstr(commit, "date");
    let selected = s.selected_commit.as_deref() == Some(full.as_str());
    let graph = graph_cell(commit, p);
    let refs: Vec<Value> = arr(commit, "refs").to_vec();
    let initials: String = author.chars().take(1).collect::<String>().to_uppercase();
    let hash_for_click = full.clone();
    let mut row_el = row()
        .key(format!("history-row-{full}"))
        .role("button")
        .label(format!("{subject} · {author}"))
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(56.0)
        .px(6.0)
        .py(0.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(if selected { p.selected } else { Color::TRANSPARENT })
        .hover_fill(if selected { p.selected } else { p.hover })
        .on_press(move |s: &mut AppState| {
            if s.selected_commit.as_deref() == Some(hash_for_click.as_str()) {
                return;
            }
            s.selected_commit = Some(hash_for_click.clone());
            s.commit_info = None;
            s.commit_diff = None;
            s.selected_commit_file = None;
            s.commit_diff_hash = None;
            s.request_commit_info(&hash_for_click);
            s.request_commit_diff(&hash_for_click);
        })
        .child(graph)
        .child(
            el().size(26.0, 26.0).radius(13.0).fill(p.hover).center()
                .child(text(initials).font(type_::LABEL).color(p.muted)),
        )
        .child(
            col().grow(1.0).shrink().gap(2.0)
                .child(text(subject).font(type_::BODY).color(p.text).truncate())
                .child(
                    row().gap(6.0).center_y()
                        .child(text(author).font(type_::LABEL).color(p.muted).truncate())
                        .child(text("·").font(type_::LABEL).color(p.faint))
                        .child(text(date).font(type_::LABEL).color(p.faint).truncate())
                        .child(spacer()),
                ),
        );
    if !refs.is_empty() {
        let mut pills = row().gap(4.0);
        for r in refs.iter().take(3) {
            let label = r.as_str().unwrap_or("");
            if label.is_empty() {
                continue;
            }
            pills = pills.child(
                el().h(18.0).px(6.0).center().radius(9.0).fill(p.selected)
                    .child(text(label.to_string()).font(type_::LABEL).color(p.accent).truncate()),
            );
        }
        row_el = row_el.child(pills);
    }
    row_el
}

fn graph_cell(commit: &Value, p: &Pal) -> El {
    let lane = vi64(commit, "lane").max(0) as usize;
    let width = vi64(commit, "width").max(1) as usize;
    let cols = width.min(12).max(lane + 1);
    let cell_w = 14.0;
    let height = 56.0;
    let color_idx = vi64(commit, "color").max(0) as usize;
    let node_color = lane_color(p, color_idx);
    let mut cell = el().key("graph").w(cols as f32 * cell_w + 6.0).h(height).shrink();
    for trail in arr(commit, "trails") {
        let from = vi64(trail, "from").max(0) as usize;
        if from >= 12 {
            continue;
        }
        let c = lane_color(p, vi64(trail, "color").max(0) as usize);
        cell = cell.child(
            el().absolute(from as f32 * cell_w + 4.0, 0.0).w(2.0).h(height).fill(c).radius(1.0),
        );
    }
    for join in arr(commit, "joins") {
        let from = vi64(join, "from").max(0) as usize;
        let to = vi64(join, "to").max(0) as usize;
        if from >= 12 || to >= 12 {
            continue;
        }
        let c = lane_color(p, vi64(join, "color").max(0) as usize);
        let kind = vstr(join, "kind");
        if kind == "converge" {
            let x0 = from.min(to) as f32 * cell_w + 5.0;
            let x1 = from.max(to) as f32 * cell_w + 5.0;
            cell = cell.child(el().absolute(x0, height / 2.0 - 1.0).w((x1 - x0).max(2.0)).h(2.0).fill(c));
        } else {
            let x0 = from.min(to) as f32 * cell_w + 5.0;
            let x1 = from.max(to) as f32 * cell_w + 5.0;
            cell = cell.child(el().absolute(to as f32 * cell_w + 4.0, height / 2.0).w(2.0).h(height / 2.0).fill(c));
            cell = cell.child(el().absolute(x0, height / 2.0 - 1.0).w((x1 - x0).max(2.0)).h(2.0).fill(c));
        }
    }
    if vbool(commit, "fromAbove") {
        cell = cell.child(el().absolute(lane as f32 * cell_w + 4.0, 0.0).w(2.0).h(height / 2.0).fill(node_color));
    }
    if vbool(commit, "toBelow") {
        cell = cell.child(el().absolute(lane as f32 * cell_w + 4.0, height / 2.0).w(2.0).h(height / 2.0).fill(node_color));
    }
    cell = cell.child(
        el().absolute(lane as f32 * cell_w, height / 2.0 - 5.0)
            .size(10.0, 10.0)
            .radius(5.0)
            .fill(node_color)
            .border(2.0, p.bg),
    );
    cell
}

fn history_detail(s: &AppState, p: &Pal, zh: bool, wide: bool) -> El {
    let Some(hash) = &s.selected_commit else {
        return col().grow(1.0).h_full().center().fill(p.bg).child(
            text(if zh { "选择一个提交查看详情" } else { "Select a commit to see its details" })
                .font(type_::BODY)
                .color(p.muted),
        );
    };
    let info = s.commit_info.clone().unwrap_or(Value::Null);
    let subject = vstr(&info, "subject");
    let body = vstr(&info, "body");
    let author = vstr(&info, "author");
    let email = vstr(&info, "email");
    let relative = vstr(&info, "relative");
    let short = vstr(&info, "short");
    let full = vstr(&info, "full");
    let refs: Vec<String> = arr(&info, "refs").iter().filter_map(|r| r.as_str().map(|s| s.to_string())).collect();
    let parents: Vec<String> = arr(&info, "parents").iter().filter_map(|r| r.as_str().map(|s| s.to_string())).collect();
    let initials: String = author.chars().take(1).collect::<String>().to_uppercase();

    let mut header = col().w_full().gap(6.0).padding(14.0).fill(p.panel);
    header = header.child(
        row().w_full().gap(10.0).center_y()
            .child(
                el().size(32.0, 32.0).radius(16.0).fill(p.selected).center()
                    .child(text(initials).font(type_::BODY).color(p.accent)),
            )
            .child(
                col().grow(1.0).shrink().gap(1.0)
                    .child(text(author.clone()).font(type_::BODY).color(p.text))
                    .child(text(format!("{email} · {relative}")).font(type_::LABEL).color(p.muted).truncate()),
            )
            .child(
                btn("copy-hash", if zh { "复制哈希" } else { "Copy hash" }, BtnStyle::Ghost, p)
                    .on_press({
                        let full = full.clone();
                        move |s: &mut AppState, tx: &mut Tx| {
                            tx.copy(full.clone());
                            let zh = s.zh();
                            let text = if zh { "已复制提交哈希" } else { "Commit hash copied" };
                            s.toast("success", text, "", None);
                        }
                    }),
            ),
    );
    if !subject.is_empty() {
        header = header.child(text(subject).font(type_::TITLE).color(p.text).wrap());
    }
    if !body.is_empty() {
        header = header.child(
            el().w_full().padding(8.0).radius(6.0).fill(p.bg).border(1.0, p.border)
                .child(text(body).font(type_::BODY).color(p.text).wrap()),
        );
    }
    let mut meta = row().w_full().gap(6.0).flex_wrap().center_y();
    meta = meta.child(
        el().px(6.0).h(20.0).center().radius(4.0).fill(p.hover)
            .child(text(if short.is_empty() { hash.chars().take(7).collect::<String>() } else { short.clone() }).font(type_::MONO_CAPTION).color(p.muted)),
    );
    for r in &refs {
        meta = meta.child(
            el().px(6.0).h(20.0).center().radius(10.0).fill(p.selected)
                .child(text(r.clone()).font(type_::LABEL).color(p.accent)),
        );
    }
    if !parents.is_empty() {
        meta = meta.child(
            text(format!("{}: {}", if zh { "父提交" } else { "Parents" }, parents.iter().map(|p| p.chars().take(7).collect::<String>()).collect::<Vec<_>>().join(", ")))
                .font(type_::LABEL)
                .color(p.faint),
        );
    }
    header = header.child(meta);

    // File list from commit diff
    let diff = s.commit_diff.clone();
    let files: Vec<Value> = diff.as_ref().map(|d| arr(d, "files").to_vec()).unwrap_or_default();
    let selected_file = s.selected_commit_file.clone().or_else(|| {
        files
            .first()
            .map(|f| vstr(f, "path"))
            .filter(|path| !path.is_empty())
    });
    let mut files_col = col().w_full().gap(2.0).px(10.0).py(8.0).fill(p.bg);
    for file in &files {
        let path = vstr(file, "path");
        let selected = selected_file.as_deref() == Some(path.as_str());
        let additions = vi64(file, "additions");
        let deletions = vi64(file, "deletions");
        let status = vstr(file, "status");
        let path_click = path.clone();
        files_col = files_col.child(
            row()
                .key(format!("commit-file-{path}"))
                .role("button")
                .label(path.clone())
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w_full()
                .px(6.0)
                .py(4.0)
                .gap(8.0)
                .center_y()
                .radius(4.0)
                .fill(if selected { p.selected } else { Color::TRANSPARENT })
                .hover_fill(if selected { p.selected } else { p.hover })
                .on_press(move |s: &mut AppState| {
                    s.selected_commit_file = Some(path_click.clone());
                })
                .child(
                    el().size(18.0, 18.0).radius(4.0).center()
                        .fill(if status == "A" { p.success_bg } else if status == "D" { p.danger_bg } else { p.warn_bg })
                        .child(text(status.chars().next().unwrap_or('M').to_string()).font(type_::LABEL)
                            .color(if status == "A" { p.success } else if status == "D" { p.danger } else { p.warn })),
                )
                .child(text(path).font(type_::LABEL).color(p.text).truncate())
                .child(spacer())
                .child(text(format!("+{additions}")).font(type_::LABEL).color(p.success))
                .child(text(format!("−{deletions}")).font(type_::LABEL).color(p.danger)),
        );
    }
    if files.is_empty() && s.commit_diff_loading {
        files_col = files_col.child(
            row().gap(8.0).center_y()
                .child(ic_spin(&SYNC, 14.0, p.accent))
                .child(text(if zh { "正在读取提交改动…" } else { "Loading commit changes…" }).font(type_::LABEL).color(p.muted)),
        );
    }
    // Diff content for the selected file, or the whole commit.
    let filtered = diff.as_ref().map(|d| filter_diff_files(d, selected_file.as_deref()));
    let diff_el = if let Some(d) = filtered {
        // The clickable file list above already names the file; keep only the hunks here.
        diff_content(s, &d, p, zh, None, false)
    } else if s.commit_diff_loading {
        col().grow(1.0).center().gap(8.0)
            .child(ic_spin(&SYNC, 15.0, p.accent))
            .child(text(if zh { "加载中…" } else { "Loading…" }).font(type_::LABEL).color(p.muted))
    } else {
        col().grow(1.0).center().child(text(if zh { "暂无改动内容" } else { "No diff content" }).font(type_::LABEL).color(p.muted))
    };

    let content = col().w_full().gap(0.0)
        .child(header)
        .child(hdiv(p))
        .child(files_col)
        .child(hdiv(p))
        .child(diff_el);
    if wide {
        col().key("history-detail").grow(1.0).shrink().h_full().min_h(0.0).fill(p.bg)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(content)
    } else {
        col().key("history-detail").w_full().h_full().min_h(0.0).fill(p.bg)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(content)
    }
}

fn filter_diff_files(diff: &Value, path: Option<&str>) -> Value {
    let Some(path) = path else { return diff.clone() };
    let mut out = diff.clone();
    if let Some(files) = out.get_mut("files").and_then(|f| f.as_array_mut()) {
        files.retain(|f| f.get("path").and_then(|v| v.as_str()) == Some(path));
    }
    out
}

// ---------------------------------------------------------------------------
// Diff pane
// ---------------------------------------------------------------------------

fn detail_shell(s: &AppState, p: &Pal, zh: bool, inner: El) -> El {
    let mut shell = col().w_full().h_full().min_h(0.0).fill(p.bg).child(
        row().w_full().px(10.0).py(6.0).gap(8.0).center_y().fill(p.panel).border(1.0, p.border)
            .child(entity_back_button(s, p, zh)),
    );
    shell = shell.child(col().w_full().grow(1.0).min_h(0.0).child(inner));
    shell
}

fn detail_back(s: &mut AppState) {
    match s.tab {
        Tab::History => {
            s.selected_commit = None;
            s.commit_info = None;
            s.commit_diff = None;
            s.selected_commit_file = None;
        }
        Tab::Changes | Tab::Commit => {
            s.diff_sel = None;
            s.diff = None;
        }
        Tab::Repo => {}
    }
}

fn entity_back_button(s: &AppState, p: &Pal, zh: bool) -> El {
    let show = match s.tab {
        Tab::History => s.selected_commit.is_some(),
        Tab::Changes | Tab::Commit => s.diff_sel.is_some(),
        Tab::Repo => false,
    };
    if !show {
        return el();
    }
    btn("detail-back", if zh { "← 返回" } else { "← Back" }, BtnStyle::Ghost, p)
        .on_press(|s: &mut AppState| detail_back(s))
}

fn diff_pane(s: &AppState, p: &Pal, zh: bool, wide: bool) -> El {
    let mut pane = col().key("diff-pane").grow(1.0).shrink().h_full().min_h(0.0).fill(p.bg);
    if !wide {
        pane = pane.child(
            row().w_full().px(10.0).py(6.0).gap(8.0).center_y().fill(p.panel).border(1.0, p.border)
                .child(
                    btn("diff-back", if zh { "← 返回" } else { "← Back" }, BtnStyle::Ghost, p)
                        .on_press(|s: &mut AppState| detail_back(s)),
                ),
        );
    }
    let content = if s.diff_loading {
        col().w_full().grow(1.0).center().gap(8.0)
            .child(ic_spin(&SYNC, 16.0, p.accent))
            .child(text(if zh { "正在读取差异…" } else { "Loading diff…" }).font(type_::LABEL).color(p.muted))
    } else if let Some(diff) = &s.diff {
        let nav = s.diff_sel.as_ref().filter(|sel| sel.origin == Tab::Changes).map(|sel| {
            nav_for_selection(s, sel, p, zh)
        });
        let inner = diff_content(s, diff, p, zh, nav, true);
        col().w_full().grow(1.0).min_h(0.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(inner)
    } else {
        col().w_full().grow(1.0).center().gap(6.0)
            .child(text(if zh { "选择一个文件查看差异" } else { "Select a file to view differences" }).font(type_::BODY).color(p.muted))
            .child(text(if zh { "列表和差异会在宽窗口里并排显示。" } else { "The list and diff sit side by side in wide windows." }).font(type_::LABEL).color(p.faint))
    };
    pane.child(content)
}

fn nav_for_selection(s: &AppState, sel: &DiffSel, p: &Pal, zh: bool) -> El {
    let changes = s.changes();
    let paths: Vec<String> = changes.iter().map(|c| c.path.clone()).collect();
    let index = paths.iter().position(|p| p == &sel.path);
    let prev = index.and_then(|i| i.checked_sub(1)).and_then(|i| changes.get(i).cloned());
    let next = index.and_then(|i| changes.get(i + 1).cloned());
    let mut bar = row().w_full().gap(6.0).center_y();
    bar = bar.child(
        if let Some(entry) = prev {
            btn("diff-prev", if zh { "上一个" } else { "Previous" }, BtnStyle::Ghost, p)
                .on_press(move |s: &mut AppState| open_change_entry(s, &entry))
        } else {
            disabled_btn("diff-prev", if zh { "上一个" } else { "Previous" }, p)
        },
    );
    bar = bar.child(
        if let Some(entry) = next {
            btn("diff-next", if zh { "下一个" } else { "Next" }, BtnStyle::Ghost, p)
                .on_press(move |s: &mut AppState| open_change_entry(s, &entry))
        } else {
            disabled_btn("diff-next", if zh { "下一个" } else { "Next" }, p)
        },
    );
    bar
}

fn diff_content(_s: &AppState, diff: &Value, p: &Pal, zh: bool, _nav: Option<El>, show_header: bool) -> El {
    let files: Vec<Value> = arr(diff, "files").to_vec();
    let additions = vi64(diff, "additions");
    let deletions = vi64(diff, "deletions");
    let binary = vbool(diff, "binary");
    let truncated = vbool(diff, "truncated");
    let conflict = vbool(diff, "conflict");
    let multi = files.len() > 1;

    let mut container = col().w_full().gap(0.0).padding(0.0);
    if show_header {
        let mut header = row().w_full().px(14.0).py(10.0).gap(8.0).center_y().fill(p.panel);
        header = header.child(
            text(if files.len() == 1 { vstr(&files[0], "path") } else if zh { format!("{} 个文件", files.len()) } else { format!("{} files", files.len()) })
                .font(type_::BODY)
                .color(p.text)
                .truncate(),
        );
        header = header.child(spacer());
        if conflict {
            header = header.child(
                el().px(6.0).h(20.0).center().radius(10.0).fill(p.danger_bg)
                    .child(text(if zh { "冲突" } else { "Conflict" }).font(type_::LABEL).color(p.danger)),
            );
        }
        header = header.child(text(format!("+{additions}")).font(type_::LABEL).color(p.success));
        header = header.child(text(format!("−{deletions}")).font(type_::LABEL).color(p.danger));
        container = container.child(header);
    }
    if truncated {
        container = container.child(
            text(if zh { "差异过大，已截断显示" } else { "Diff is too large and was truncated" })
                .font(type_::LABEL)
                .color(p.warn)
                .px(14.0)
                .py(4.0),
        );
    }
    if binary {
        container = container.child(
            col().w_full().padding(20.0).center().child(
                text(if zh { "二进制文件，无法显示文本差异" } else { "Binary file — no text diff" })
                    .font(type_::BODY)
                    .color(p.muted),
            ),
        );
        return container;
    }
    if files.is_empty() {
        container = container.child(
            col().w_full().padding(24.0).center().gap(6.0)
                .child(text(if zh { "没有文本差异" } else { "No textual diff" }).font(type_::BODY).color(p.muted))
                .child(text(if zh { "可能是模式变更、空改动或新文件还未暂存。" } else { "It may be a mode change or an empty change." }).font(type_::LABEL).color(p.faint)),
        );
        return container;
    }
    let mut body = col().w_full().gap(0.0);
    for file in &files {
        if multi {
            body = body.child(
                row().w_full().px(14.0).py(8.0).gap(8.0).center_y().fill(p.bg).border(1.0, p.border)
                    .child(
                        el().size(18.0, 18.0).radius(4.0).center().fill(p.hover)
                            .child(text(vstr(file, "status").chars().next().unwrap_or('M').to_string()).font(type_::LABEL).color(p.muted)),
                    )
                    .child(text(vstr(file, "path")).font(type_::LABEL).color(p.text).truncate())
                    .child(spacer())
                    .child(text(format!("+{}", vi64(file, "additions"))).font(type_::LABEL).color(p.success))
                    .child(text(format!("−{}", vi64(file, "deletions"))).font(type_::LABEL).color(p.danger)),
            );
        }
        for hunk in arr(file, "hunks") {
            body = body.child(
                row().w_full().px(14.0).py(4.0).fill(p.selected)
                    .child(text(vstr(hunk, "header")).font(type_::MONO_CAPTION).color(p.accent)),
            );
            for line in arr(hunk, "lines") {
                body = body.child(diff_line(line, p));
            }
        }
    }
    container.child(body)
}

fn diff_line(line: &Value, p: &Pal) -> El {
    let kind = vstr(line, "kind");
    let old = line.get("old").and_then(|v| v.as_i64());
    let new = line.get("new").and_then(|v| v.as_i64());
    let text_value = vstr(line, "text");
    let (gutter_w, bg, prefix, ink) = match kind.as_str() {
        "add" => (76.0, p.add_bg, "+", p.add_ink),
        "del" => (76.0, p.del_bg, "−", p.del_ink),
        "meta" => (76.0, p.bg, "\\", p.faint),
        _ => (76.0, Color::TRANSPARENT, " ", p.text),
    };
    let old_text = old.map(|v| v.to_string()).unwrap_or_default();
    let new_text = new.map(|v| v.to_string()).unwrap_or_default();
    let mut line_row = row().w_full().items_center().fill(bg).gap(8.0).px(8.0).min_h(20.0);
    line_row = line_row.child(
        row().w(gutter_w).gap(4.0).justify_end().shrink().child(
            text(old_text).font(type_::MONO_CAPTION).color(p.faint).w(26.0).align(Align::End),
        ).child(
            text(new_text).font(type_::MONO_CAPTION).color(p.faint).w(26.0).align(Align::End),
        ),
    );
    line_row = line_row.child(text(prefix).font(type_::MONO_CAPTION).color(ink));
    let inline = line.get("inline").and_then(|v| v.as_array());
    if let Some(fragments) = inline {
        let mut pieces = row().grow(1.0).shrink().items_center();
        for frag in fragments {
            let frag_text = frag.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let changed = frag.get("changed").and_then(|v| v.as_bool()).unwrap_or(false);
            pieces = pieces.child(
                text(frag_text.to_string())
                    .font(type_::MONO_CAPTION)
                    .color(if changed { if kind == "del" { p.del_ink } else { p.add_ink } } else { p.text })
                    .shrink(),
            );
        }
        line_row = line_row.child(pieces);
    } else {
        line_row = line_row.child(
            text(if text_value.is_empty() { " ".into() } else { text_value })
                .font(type_::MONO_CAPTION)
                .color(ink)
                .grow(1.0)
                .shrink()
                .truncate(),
        );
    }
    line_row
}

// ---------------------------------------------------------------------------
// Branches tab
// ---------------------------------------------------------------------------

fn repo_tab(s: &AppState, snapshot: &Value, p: &Pal, zh: bool) -> El {
    let stashes = arr(snapshot, "stashes");
    let repo = s.repo().unwrap_or_default();
    let stash_op = s.operation_busy.as_deref();
    let stash_locked = s.operation_busy.is_some() || s.background_running();
    let mut body = col().key("repo-tab-body").w_full().gap(14.0).padding(16.0);

    // Stash section
    let mut stash_card = card(p);
    stash_card = stash_card.child(
        row().w_full().center_y().justify_between()
            .child(text(if zh { "Stash" } else { "Stash" }).font(type_::TITLE).color(p.text))
            .child(
                text(if zh { format!("{} 条", stashes.len()) } else { format!("{} entries", stashes.len()) })
                    .font(type_::LABEL)
                    .color(p.muted),
            ),
    );
    stash_card = stash_card.child(
        row().w_full().gap(8.0).center_y()
            .child(
                text_input_style(&s.stash_message, p)
                    .key("stash-message")
                    .label(if zh { "Stash 说明（可选）" } else { "Stash message (optional)" })
                    .placeholder(if zh { "Stash 说明（可选）" } else { "Stash message (optional)" }, p.faint)
                    .grow(1.0)
                    .shrink()
                    .on_edit(|s: &mut AppState| &mut s.stash_message),
            )
            .child(if stash_op == Some("stashPush") {
                busy_btn("stash-push", if zh { "保存中…" } else { "Stashing…" }, p)
            } else if stash_locked {
                disabled_btn("stash-push", if zh { "保存到 stash" } else { "Stash changes" }, p)
            } else {
                btn("stash-push", if zh { "保存到 stash" } else { "Stash changes" }, BtnStyle::Secondary, p)
                    .on_press(|s: &mut AppState| {
                        if !s.require_busy_free() {
                            return;
                        }
                        let message = s.stash_message.text.trim().to_string();
                        s.operation_busy = Some("stashPush".into());
                        s.operation_target = None;
                        let repo = s.selected.clone().unwrap_or_default();
                        s.shared.call(
                            Action::StashPush,
                            repo.clone(),
                            "stashPush",
                            serde_json::json!({"cwd": repo, "message": message, "includeUntracked": true}),
                        );
                    })
            }),
    );
    if stashes.is_empty() {
        stash_card = stash_card.child(
            text(if zh { "没有 stash 记录" } else { "No stash entries" })
                .font(type_::LABEL)
                .color(p.faint),
        );
    } else {
        for stash in stashes {
            let index = vi64(stash, "index").max(0) as u32;
            let message = vstr(stash, "message");
            let idx_label = format!("stash@{{{index}}}");
            stash_card = stash_card.child(
                row().w_full().gap(8.0).center_y().px(6.0).py(5.0).radius(6.0).hover_fill(p.hover)
                    .child(
                        el().px(6.0).h(20.0).center().radius(4.0).fill(p.hover)
                            .child(text(idx_label).font(type_::MONO_CAPTION).color(p.muted)),
                    )
                    .child(text(message).font(type_::BODY).color(p.text).grow(1.0).shrink().truncate())
                    .child(if stash_op == Some("stashPop") && s.operation_target == Some(index) {
                        busy_btn(format!("stash-pop-{index}"), if zh { "恢复中…" } else { "Popping…" }, p)
                    } else if stash_locked {
                        disabled_btn(format!("stash-pop-{index}"), if zh { "恢复" } else { "Pop" }, p)
                    } else {
                        btn(format!("stash-pop-{index}"), if zh { "恢复" } else { "Pop" }, BtnStyle::Secondary, p)
                            .on_press(move |s: &mut AppState| {
                                if !s.require_busy_free() {
                                    return;
                                }
                                s.operation_busy = Some("stashPop".into());
                                s.operation_target = Some(index);
                                let repo = s.selected.clone().unwrap_or_default();
                                s.shared.call(
                                    Action::StashPop { auto_flow: false },
                                    repo.clone(),
                                    "stashPop",
                                    serde_json::json!({"cwd": repo, "index": index}),
                                );
                            })
                    })
                    .child(if stash_op == Some("stashDrop") && s.operation_target == Some(index) {
                        busy_btn(format!("stash-drop-{index}"), if zh { "删除中…" } else { "Dropping…" }, p)
                    } else if stash_locked {
                        disabled_btn(format!("stash-drop-{index}"), if zh { "删除" } else { "Drop" }, p)
                    } else {
                        btn(format!("stash-drop-{index}"), if zh { "删除" } else { "Drop" }, BtnStyle::Ghost, p)
                            .on_press(move |s: &mut AppState| {
                                s.stash_drop_confirm = Some(index);
                            })
                    }),
            );
        }
    }
    body = body.child(stash_card);

    // Repo details / commit prompt
    let mut details = card(p);
    details = details.child(text(if zh { "仓库信息" } else { "Repository details" }).font(type_::TITLE).color(p.text));
    details = details.child(
        text(format!(
            "{}: {}\n{}: {}\n{}: {}",
            if zh { "根目录" } else { "Root" }, repo.root,
            if zh { "用户" } else { "User" }, {
                let user = snapshot.get("user").cloned().unwrap_or(Value::Null);
                let name = vstr(&user, "name");
                let email = vstr(&user, "email");
                if email.is_empty() { name } else { format!("{name} <{email}>") }
            },
            if zh { "远端" } else { "Remote" }, repo.remote_url.clone().unwrap_or_else(|| if zh { "未配置" } else { "none" }.into()),
        ))
        .font(type_::LABEL)
        .color(p.muted)
        .wrap(),
    );
    details = details.child(
        row().w_full().center_y().justify_between().gap(12.0)
            .child(
                text(if zh { "提供商、模型与仓库级提交提示词统一在设置中管理" } else { "Providers, models and the repository commit prompt live in Settings" })
                    .font(type_::LABEL).color(p.muted).wrap(),
            )
            .child(
                btn("open-model-settings", if zh { "打开模型设置" } else { "Open model settings" }, BtnStyle::Secondary, p)
                    .on_press(|s: &mut AppState| {
                        s.open_settings();
                        s.settings_category = "models".into();
                    }),
            ),
    );
    body = body.child(details);

    col()
        .key("repo-tab-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(body)
}

// ---------------------------------------------------------------------------
// Status line and toast
// ---------------------------------------------------------------------------

fn status_line(s: &AppState, p: &Pal, zh: bool) -> El {
    let mut line = row().key("status-line").w_full().px(12.0).py(8.0).gap(8.0).center_y().fill(p.panel).border(1.0, p.border);
    if let Some(toast) = &s.toast {
        let (bg, ink) = match toast.kind.as_str() {
            "success" => (p.success_bg, p.success),
            "error" => (p.danger_bg, p.danger),
            _ => (p.warn_bg, p.warn),
        };
        line = line.child(
            col().w_full().gap(4.0)
                .child(
                    row().w_full().gap(8.0).center_y()
                        .child(
                            el().px(6.0).h(20.0).center().radius(10.0).fill(bg)
                                .child(text(match toast.kind.as_str() { "success" => "✓", "error" => "!", _ => "i" }).font(type_::LABEL).color(ink)),
                        )
                        .child(text(toast.text.clone()).font(type_::LABEL).color(p.text).grow(1.0).shrink().wrap())
                        .child(if !toast.output.is_empty() {
                            btn("toast-details", if toast.show_details { if zh { "收起详情" } else { "Hide details" } } else { if zh { "查看详情" } else { "View details" } }, BtnStyle::Link, p)
                                .on_press(|s: &mut AppState| {
                                    if let Some(t) = s.toast.as_mut() {
                                        t.show_details = !t.show_details;
                                    }
                                })
                        } else {
                            el()
                        })
                        .child(if let Some(retry) = toast.retry.clone() {
                            btn("toast-retry", if zh { "重试" } else { "Retry" }, BtnStyle::Secondary, p)
                                .on_press(move |s: &mut AppState| {
                                    s.clear_toast();
                                    match &retry {
                                        Retry::Fetch { repo } => s.retry_fetch(repo.clone()),
                                        Retry::Sync { mode, repo } => s.retry_sync(repo.clone(), mode.clone()),
                                        Retry::AiCommit { repo } => s.retry_ai_commit(repo.clone()),
                                    }
                                })
                        } else {
                            el()
                        })
                        .child(icon_btn("toast-close", &X, if zh { "关闭提示" } else { "Dismiss" }, p)
                            .on_press(|s: &mut AppState| s.clear_toast())),
                )
                .child(if toast.show_details && !toast.output.is_empty() {
                    el().w_full().padding(8.0).radius(6.0).fill(p.bg).border(1.0, p.border)
                        .child(text(toast.output.clone()).font(type_::MONO_CAPTION).color(p.muted).wrap())
                } else {
                    el()
                }),
        );
    } else {
        let busy_op = s
            .operation_busy
            .clone()
            .or_else(|| if s.background_running() { Some("sync".to_string()) } else { None });
        if let Some(op) = busy_op {
            line = line.child(ic_spin(&SYNC, 14.0, p.accent));
            line = line.child(
                text(operation_busy_label(&op, zh))
                    .font(type_::LABEL)
                    .color(p.accent)
                    .truncate(),
            );
        } else {
            let repo = s.repo().unwrap_or_default();
            let mut text_bits: Vec<String> = Vec::new();
            if let Some(head) = &repo.head {
                text_bits.push(head.clone());
            }
            if let Some(upstream) = &repo.upstream {
                text_bits.push(format!("↔ {upstream}"));
            }
            if let Some(at) = s.last_fetch_at {
                let secs = now_ms().saturating_sub(at) / 1000;
                let label = if secs < 60 {
                    if zh { format!("{secs} 秒前") } else { format!("{secs}s ago") }
                } else {
                    if zh { format!("{} 分钟前", secs / 60) } else { format!("{}m ago", secs / 60) }
                };
                text_bits.push(if zh { format!("上次获取：{label}") } else { format!("Last fetch: {label}") });
            }
            line = line.child(
                text(text_bits.join("  ·  ")).font(type_::LABEL).color(p.faint).truncate(),
            );
        }
        line = line.child(spacer());
        line = line.child(
            text(if zh { "✦ 本机 Git · 不做强推/自动变基" } else { "✦ Local Git · no force push or auto-rebase" })
                .font(type_::LABEL)
                .color(p.faint),
        );
    }
    line
}

// ---------------------------------------------------------------------------
// Overlays and modals
// ---------------------------------------------------------------------------

fn overlays(s: &AppState, p: &Pal, zh: bool) -> El {
    if s.settings_open {
        return settings_modal(s, p, zh);
    }
    match &s.add_dialog {
        Some(AddDialog::Clone(dialog)) => return clone_modal(s, dialog, p, zh),
        Some(AddDialog::Create(dialog)) => return create_modal(s, dialog, p, zh),
        None => {}
    }
    if s.add_menu_open {
        return add_menu(p, zh);
    }
    if s.branch_menu_open {
        if let Some(snapshot) = &s.snapshot {
            return branch_menu(s, snapshot, p, zh);
        }
    }
    if let Some(conflict) = &s.conflict {
        return conflict_modal(s, conflict, p, zh);
    }
    if let Some((paths, mode)) = &s.discard_confirm {
        return discard_modal(s, paths, mode, p, zh);
    }
    if let Some(branch) = &s.delete_branch_confirm {
        return delete_branch_modal(s, branch, p, zh);
    }
    if s.abort_confirm {
        return abort_modal(s, p, zh);
    }
    if let Some(index) = s.stash_drop_confirm {
        return stash_drop_modal(s, index, p, zh);
    }
    el()
}

fn modal_backdrop(key: &'static str, p: &Pal, dialog: El) -> El {
    el()
        .key(key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(p.overlay)
        .child(dialog)
}

fn modal_title(title: &str, p: &Pal) -> El {
    text(title.to_string())
        .role("heading")
        .level(2)
        .font(type_::TITLE)
        .color(p.text)
}

// ---------------------------------------------------------------------------
// Add repository: menu, Clone dialog, Create New Repository dialog
// ---------------------------------------------------------------------------

fn add_menu_item(
    key: &'static str,
    label: String,
    p: &Pal,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .h(38.0)
        .px(12.0)
        .radius(7.0)
        .center_y()
        .hover_fill(p.hover)
        .press_fill(p.press)
        .on_press(move |s: &mut AppState, tx: &mut Tx| on_press(s, tx))
        .child(text(label).font(TextStyle::new(13.5, 500.0)).color(p.text))
}

fn add_menu(p: &Pal, zh: bool) -> El {
    let panel = col()
        .key("add-menu")
        .role("menu")
        .label(if zh { "添加仓库" } else { "Add repository" })
        .w(252.0)
        .padding(6.0)
        .gap(2.0)
        .radius(12.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut AppState, _| s.add_menu_open = false)
        .on_escape(|s: &mut AppState, _| s.add_menu_open = false)
        .child(add_menu_item(
            "add-menu-clone",
            if zh { "克隆仓库…" } else { "Clone Repository…" }.into(),
            p,
            |s, _| s.open_clone_dialog(),
        ))
        .child(add_menu_item(
            "add-menu-create",
            if zh { "新建仓库…" } else { "Create New Repository…" }.into(),
            p,
            |s, _| s.open_create_dialog(),
        ))
        .child(add_menu_item(
            "add-menu-existing",
            if zh { "添加已有仓库…" } else { "Add Existing Repository…" }.into(),
            p,
            |s, tx| {
                s.add_menu_open = false;
                let title = if s.zh() { "添加已有仓库" } else { "Add existing repository" }.to_string();
                tx.open_folder(FileDialogOptions { title, ..FileDialogOptions::default() }, |s: &mut AppState, res, tx| {
                    handle_add_repo_result(s, res, tx);
                });
            },
        ));
    el()
        .key("add-menu-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(panel.absolute(4.0, sidebar_top_pad() + 44.0))
}

fn handle_pick_parent(
    s: &mut AppState,
    res: Result<Option<std::path::PathBuf>, rune::FileDialogError>,
    tx: &mut Tx,
    for_create: bool,
) {
    match res {
        Ok(Some(path)) => {
            let text = path.to_string_lossy().to_string();
            if for_create {
                s.create_parent.replace_text(text);
            } else {
                s.clone_parent.replace_text(text);
            }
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
    }
    let _ = tx;
}

fn choose_parent_dialog(s: &AppState, zh: bool, for_create: bool, tx: &mut Tx) {
    let raw = if for_create {
        expand_local_path(&s.create_parent.text)
    } else {
        expand_local_path(&s.clone_parent.text)
    };
    let directory = {
        let path = Path::new(&raw);
        if path.is_dir() { Some(path.to_path_buf()) } else { None }
    };
    let title = if for_create {
        if zh { "选择本地路径" } else { "Choose Local Path" }
    } else {
        if zh { "选择克隆位置" } else { "Choose Clone Location" }
    }
    .to_string();
    tx.open_folder(
        FileDialogOptions { title, directory, ..FileDialogOptions::default() },
        move |s: &mut AppState, res, tx| handle_pick_parent(s, res, tx, for_create),
    );
}

fn dialog_tab(
    key: &'static str,
    label: &str,
    active: bool,
    p: &Pal,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let tab = el()
        .key(key)
        .role("tab")
        .label(label.to_string())
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .h(40.0)
        .center()
        .fill(if active { p.bg } else { p.panel })
        .hover_fill(if active { p.bg } else { p.hover })
        .on_press(move |s: &mut AppState| on_press(s))
        .child(
            text(label.to_string())
                .font(TextStyle::new(13.5, if active { 600.0 } else { 500.0 }))
                .color(if active { p.text } else { p.muted }),
        );
    col()
        .grow(1.0)
        .shrink()
        .gap(0.0)
        .child(tab)
        .child(el().w_full().h(2.0).fill(if active { p.accent } else { Color::TRANSPARENT }))
}

fn dialog_error_banner(message: &str, p: &Pal) -> El {
    el()
        .w_full()
        .padding(10.0)
        .radius(6.0)
        .fill(p.danger_bg)
        .border(1.0, p.danger)
        .child(text(message.to_string()).font(TextStyle::new(12.5, 400.0)).color(p.danger).wrap())
}

fn clone_dialog_shell(key: &'static str, title: &str, p: &Pal, children: Vec<El>) -> El {
    let mut root = col()
        .key(key)
        .role("dialog")
        .label(title.to_string())
        .w(720.0)
        .max_w_full()
        .h(if key == "clone-dialog" { 650.0 } else { 620.0 })
        .max_h_full()
        .padding(0.0)
        .gap(0.0)
        .radius(12.0)
        .fill(p.bg)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut AppState, _| s.close_add_dialog())
        .on_escape(|s: &mut AppState, _| s.close_add_dialog())
        .focus_return("add-repo");
    for child in children {
        root = root.child(child);
    }
    modal_backdrop(if key == "clone-dialog" { "modal-clone" } else { "modal-create" }, p, root)
}

fn clone_modal(s: &AppState, dialog: &CloneDialog, p: &Pal, zh: bool) -> El {
    let title = if zh { "克隆仓库" } else { "Clone a Repository" };
    let head = row()
        .w_full()
        .px(20.0)
        .py(14.0)
        .gap(10.0)
        .center_y()
        .fill(p.panel)
        .child(modal_title(title, p))
        .child(spacer())
        .child(
            icon_btn("clone-close", &X, if zh { "关闭" } else { "Close" }, p)
                .on_press(|s: &mut AppState| s.close_add_dialog()),
        );
    let tabs = row()
        .w_full()
        .gap(0.0)
        .child(dialog_tab("clone-tab-github", "GitHub", dialog.tab == CloneTab::GitHub, p, |s| {
            s.set_clone_tab(CloneTab::GitHub)
        }))
        .child(dialog_tab("clone-tab-url", "URL", dialog.tab == CloneTab::Url, p, |s| {
            s.set_clone_tab(CloneTab::Url)
        }));

    let mut body = col().key("clone-body").w_full().gap(14.0).padding(20.0);
    if let Some(error) = &dialog.error {
        body = body.child(dialog_error_banner(error, p));
    }
    match dialog.tab {
        CloneTab::GitHub => body = body.child(github_repos_tab(s, dialog, p, zh)),
        CloneTab::Url => body = body.child(clone_url_tab(s, p, zh)),
    }

    let path_row = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text_input_style(&s.clone_parent, p)
                .key("clone-parent")
                .label(if zh { "本地路径" } else { "Local Path" })
                .placeholder(if zh { "选择本地父目录" } else { "Choose a local parent folder" }, p.faint)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .on_edit(|s: &mut AppState| &mut s.clone_parent),
        )
        .child(
            btn("clone-parent-choose", if zh { "选择…" } else { "Choose…" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    let zh = s.zh();
                    choose_parent_dialog(s, zh, false, tx);
                }),
        );
    let mut path_block = col().w_full().gap(6.0)
        .child(text(if zh { "本地路径" } else { "Local Path" }).font(TextStyle::new(12.5, 600.0)).color(p.muted))
        .child(path_row);
    let parent_text = expand_local_path(&s.clone_parent.text);
    let dest = s.clone_destination();
    if !dest.is_empty() {
        path_block = path_block.child(
            text(if zh { format!("将克隆到 {dest}") } else { format!("Will clone into {dest}") })
                .font(type_::LABEL)
                .color(p.faint)
                .truncate(),
        );
    } else if !parent_text.is_empty() && !Path::new(&parent_text).is_absolute() {
        path_block = path_block.child(
            text(if zh { "本地路径必须是绝对路径" } else { "Local Path must be an absolute path" })
                .font(type_::LABEL)
                .color(p.danger),
        );
    }
    body = body.child(path_block);
    let body_scroll = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(body);

    let submit = if dialog.busy {
        busy_btn("clone-submit", if zh { "正在克隆…" } else { "Cloning…" }, p)
    } else if s.clone_ready() {
        btn("clone-submit", if zh { "克隆" } else { "Clone" }, BtnStyle::Primary, p)
            .on_press(|s: &mut AppState| s.submit_clone())
    } else {
        disabled_btn("clone-submit", if zh { "克隆" } else { "Clone" }, p)
    };
    let cancel = if dialog.busy {
        disabled_btn("clone-cancel", if zh { "取消" } else { "Cancel" }, p)
    } else {
        btn("clone-cancel", if zh { "取消" } else { "Cancel" }, BtnStyle::Secondary, p)
            .on_press(|s: &mut AppState| s.close_add_dialog())
    };
    let footer = row()
        .w_full()
        .px(20.0)
        .py(14.0)
        .gap(8.0)
        .justify_end()
        .fill(p.panel)
        .child(cancel)
        .child(submit);

    clone_dialog_shell(
        "clone-dialog",
        title,
        p,
        vec![head, tabs, hdiv(p), body_scroll, hdiv(p), footer],
    )
}

fn github_repos_tab(s: &AppState, dialog: &CloneDialog, p: &Pal, zh: bool) -> El {
    let loading = s.github_loading;
    let filter_row = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text_input_style(&s.clone_filter, p)
                .key("clone-filter")
                .label(if zh { "筛选仓库" } else { "Filter repositories" })
                .placeholder(if zh { "筛选你的仓库" } else { "Filter your repositories" }, p.faint)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .on_edit(|s: &mut AppState| &mut s.clone_filter),
        )
        .child(if loading {
            el()
                .key("clone-refresh-busy")
                .size(30.0, 30.0)
                .center()
                .child(ic_spin(&REFRESH, 16.0, p.accent))
        } else {
            icon_btn(
                "clone-refresh",
                &REFRESH,
                if zh { "刷新 GitHub 仓库列表" } else { "Refresh GitHub repositories" },
                p,
            )
            .on_press(|s: &mut AppState| s.request_github_repos(true))
        });

    let mut wrap = col().w_full().gap(10.0).child(filter_row);

    if !s.github_repos.is_empty() {
        if let Some(error) = &s.github_error {
            wrap = wrap.child(dialog_error_banner(error, p));
        }
    }

    let list: El = if loading && s.github_repos.is_empty() {
        col()
            .key("clone-repo-list")
            .w_full()
            .h(280.0)
            .center()
            .gap(10.0)
            .child(ic_spin(&REFRESH, 18.0, p.accent))
            .child(
                text(if zh { "正在加载你的 GitHub 仓库…" } else { "Loading your GitHub repositories…" })
                    .font(type_::LABEL)
                    .color(p.muted),
            )
    } else if let Some(error) = &s.github_error {
        if s.github_repos.is_empty() {
            let (heading, detail) = if s.github_auth_required {
                (
                    if zh { "需要 GitHub 凭据" } else { "GitHub sign-in needed" },
                    if zh {
                        "请先运行 gh auth login，或设置 GH_TOKEN / GITHUB_TOKEN 环境变量后重试。也可以切换到 URL 标签直接输入仓库地址。"
                    } else {
                        "Run `gh auth login`, or set GH_TOKEN / GITHUB_TOKEN and try again. You can also switch to the URL tab and paste a repository address."
                    },
                )
            } else {
                (
                    if zh { "无法加载 GitHub 仓库" } else { "Could not load GitHub repositories" },
                    error.as_str(),
                )
            };
            col()
                .key("clone-repo-list")
                .w_full()
                .h(280.0)
                .center()
                .gap(10.0)
                .padding(24.0)
                .child(ic(if s.github_auth_required { &LOCK } else { &ALERT }, 22.0, p.muted))
                .child(text(heading.to_string()).font(TextStyle::new(14.0, 600.0)).color(p.text))
                .child(text(detail.to_string()).font(type_::LABEL).color(p.muted).wrap())
                .child(
                    btn("clone-github-retry", if zh { "重试" } else { "Retry" }, BtnStyle::Secondary, p)
                        .on_press(|s: &mut AppState| s.request_github_repos(true)),
                )
        } else {
            github_repo_rows(s, dialog, p, zh)
        }
    } else if s.github_repos.is_empty() {
        col()
            .key("clone-repo-list")
            .w_full()
            .h(280.0)
            .center()
            .gap(8.0)
            .child(
                text(if zh { "没有可访问的 GitHub 仓库" } else { "No GitHub repositories found" })
                    .font(type_::LABEL)
                    .color(p.muted),
            )
    } else {
        github_repo_rows(s, dialog, p, zh)
    };

    wrap.child(
        text(if zh { "你的仓库" } else { "Your Repositories" })
            .font(TextStyle::new(12.5, 600.0))
            .color(p.text),
    )
    .child(list)
}

fn github_repo_rows(s: &AppState, dialog: &CloneDialog, p: &Pal, zh: bool) -> El {
    let filter = s.clone_filter.text.trim().to_lowercase();
    let visible: Vec<&crate::state::GithubRepo> = s
        .github_repos
        .iter()
        .filter(|repo| {
            filter.is_empty()
                || repo.full_name.to_lowercase().contains(&filter)
                || repo.description.to_lowercase().contains(&filter)
        })
        .collect();
    if visible.is_empty() {
        return col()
            .key("clone-repo-list")
            .w_full()
            .h(280.0)
            .center()
            .child(
                text(if zh { "没有匹配的仓库" } else { "No matching repositories" })
                    .font(type_::LABEL)
                    .color(p.muted),
            );
    }
    let mut list = col()
        .key("clone-repo-list")
        .w_full()
        .h(280.0)
        .gap(2.0)
        .scroll(ScrollSpec { stick_bottom: false });
    for repo in visible {
        let full_name = repo.full_name.clone();
        let selected = dialog.selected.as_deref() == Some(full_name.as_str());
        let pick_name = full_name.clone();
        let mut row_el = row()
            .key(format!("clone-repo-{full_name}"))
            .role("button")
            .label(full_name.clone())
            .focusable(true)
            .press_on_return()
            .cursor(Cursor::Pointer)
            .w_full()
            .h(36.0)
            .px(10.0)
            .gap(9.0)
            .center_y()
            .radius(6.0)
            .fill(if selected { p.selected } else { Color::TRANSPARENT })
            .hover_fill(if selected { p.selected } else { p.hover })
            .on_press(move |s: &mut AppState| s.pick_github_repo(&pick_name))
            .child(ic(if repo.private { &LOCK } else { &BRANCH }, 15.0, if selected { p.accent } else { p.muted }))
            .child(
                text(full_name)
                    .font(TextStyle::new(13.5, if selected { 600.0 } else { 500.0 }))
                    .color(p.text)
                    .truncate(),
            )
            .child(spacer());
        if repo.archived {
            row_el = row_el.child(
                el()
                    .px(6.0)
                    .h(18.0)
                    .center()
                    .radius(4.0)
                    .border(1.0, p.border)
                    .child(text("ARCHIVED").font(TextStyle::new(10.0, 600.0)).color(p.muted)),
            );
        }
        list = list.child(row_el);
    }
    list
}

fn clone_url_tab(s: &AppState, p: &Pal, zh: bool) -> El {
    let url = normalize_clone_input(&s.clone_url.text);
    let typed = !s.clone_url.text.trim().is_empty();
    let mut body = col()
        .w_full()
        .gap(8.0)
        .child(
            text(if zh {
                "仓库地址或 GitHub 用户名/仓库名（owner/repo）"
            } else {
                "Repository URL or GitHub username and repository (owner/repo)"
            })
            .font(TextStyle::new(13.0, 400.0))
            .color(p.text)
            .wrap(),
        )
        .child(
            text_input_style(&s.clone_url, p)
                .key("clone-url")
                .label(if zh { "仓库地址" } else { "Repository URL" })
                .placeholder(if zh { "URL 或 用户名/仓库名" } else { "URL or username/repository" }, p.faint)
                .w_full()
                .on_edit(|s: &mut AppState| &mut s.clone_url),
        );
    if typed && url.is_empty() {
        body = body.child(
            text(if zh {
                "地址格式无法识别：支持 https/ssh 地址、git@host:owner/repo、本地路径或 owner/repo"
            } else {
                "Unrecognized address: use an https/ssh URL, git@host:owner/repo, a local path, or owner/repo"
            })
            .font(type_::LABEL)
            .color(p.danger)
            .wrap(),
        );
    } else if !url.is_empty() {
        body = body.child(
            text(if zh { format!("将克隆 {url}") } else { format!("Will clone {url}") })
                .font(type_::LABEL)
                .color(p.faint)
                .truncate(),
        );
    }
    // Reserve the same height as the GitHub list so the modal does not jump between tabs.
    col().w_full().gap(8.0).child(body).child(el().w_full().h(250.0))
}

fn create_field_label(label: &str, p: &Pal) -> El {
    text(label.to_string())
        .font(TextStyle::new(12.5, 600.0))
        .color(p.muted)
}

fn create_option_list(
    field: &'static str,
    current: &str,
    options: &[(&'static str, &'static str)],
    p: &Pal,
) -> El {
    let mut list = col()
        .key(format!("create-{field}-options"))
        .w_full()
        .gap(1.0)
        .padding(4.0)
        .radius(8.0)
        .fill(p.panel)
        .border(1.0, p.border);
    for (id, label) in options {
        let id_owned = id.to_string();
        let active = *id == current;
        list = list.child(
            row()
                .key(format!("create-{field}-opt-{id}"))
                .role("button")
                .label(label.to_string())
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .w_full()
                .h(32.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .radius(6.0)
                .fill(if active { p.selected } else { Color::TRANSPARENT })
                .hover_fill(if active { p.selected } else { p.hover })
                .on_press(move |s: &mut AppState| {
                    if let Some(AddDialog::Create(dialog)) = s.add_dialog.as_mut() {
                        if field == "gitignore" {
                            dialog.gitignore = id_owned.clone();
                        } else {
                            dialog.license = id_owned.clone();
                        }
                        dialog.menu = None;
                    }
                })
                .child(text(*label).font(TextStyle::new(13.0, 500.0)).color(if active { p.text } else { p.muted }))
                .child(if active { ic(&CHECK, 14.0, p.accent) } else { el() }),
        );
    }
    list
}

fn create_select(
    key: &'static str,
    field: &'static str,
    label: &str,
    current: &str,
    value_text: &str,
    open: bool,
    options: &[(&'static str, &'static str)],
    p: &Pal,
) -> El {
    let trigger = row()
        .key(key)
        .role("button")
        .label(format!("{label}: {value_text}"))
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .h(36.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(p.input_bg)
        .border(1.0, if open { p.accent } else { p.border })
        .hover_fill(p.hover)
        .on_press(move |s: &mut AppState| {
            if let Some(AddDialog::Create(dialog)) = s.add_dialog.as_mut() {
                dialog.menu = if dialog.menu.as_deref() == Some(field) {
                    None
                } else {
                    Some(field.to_string())
                };
            }
        })
        .child(text(value_text.to_string()).font(type_::BODY).color(p.text))
        .child(spacer())
        .child(ic(&CHEVRON_DOWN, 14.0, p.muted));
    let mut wrap = col().w_full().gap(5.0)
        .child(create_field_label(label, p))
        .child(trigger);
    if open {
        wrap = wrap.child(create_option_list(field, current, options, p));
    }
    wrap
}

fn create_modal(s: &AppState, dialog: &CreateDialog, p: &Pal, zh: bool) -> El {
    let title = if zh { "新建仓库" } else { "Create New Repository" };
    let head = row()
        .w_full()
        .px(20.0)
        .py(14.0)
        .gap(10.0)
        .center_y()
        .fill(p.panel)
        .child(modal_title(title, p))
        .child(spacer())
        .child(
            icon_btn("create-close", &X, if zh { "关闭" } else { "Close" }, p)
                .on_press(|s: &mut AppState| s.close_add_dialog()),
        );

    let mut body = col().key("create-body").w_full().gap(12.0).padding(20.0);
    if let Some(error) = &dialog.error {
        body = body.child(dialog_error_banner(error, p));
    }

    let name_text = s.create_name.text.trim().to_string();
    let name_check = valid_repo_dir_name(&name_text);
    body = body.child(
        col().w_full().gap(5.0)
            .child(create_field_label(if zh { "名称" } else { "Name" }, p))
            .child(
                text_input_style(&s.create_name, p)
                    .key("create-name")
                    .label(if zh { "仓库名称" } else { "Repository name" })
                    .placeholder(if zh { "我的仓库" } else { "My Repository" }, p.faint)
                    .w_full()
                    .on_edit(|s: &mut AppState| &mut s.create_name),
            ),
    );
    if !name_text.is_empty() {
        if let Err(hint) = name_check {
            let hint = if zh {
                hint.to_string()
            } else {
                "Name cannot contain / \\ : or end with a dot".to_string()
            };
            body = body.child(text(hint).font(type_::LABEL).color(p.danger).wrap());
        }
    }
    body = body.child(
        col().w_full().gap(5.0)
            .child(create_field_label(if zh { "描述（可选）" } else { "Description (optional)" }, p))
            .child(
                text_input_style(&s.create_description, p)
                    .key("create-description")
                    .label(if zh { "描述" } else { "Description" })
                    .placeholder(if zh { "简短描述这个仓库" } else { "A short description of your repository" }, p.faint)
                    .w_full()
                    .on_edit(|s: &mut AppState| &mut s.create_description),
            ),
    );

    let parent_row = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text_input_style(&s.create_parent, p)
                .key("create-parent")
                .label(if zh { "本地路径" } else { "Local Path" })
                .placeholder(if zh { "选择本地父目录" } else { "Choose a local parent folder" }, p.faint)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .on_edit(|s: &mut AppState| &mut s.create_parent),
        )
        .child(
            btn("create-parent-choose", if zh { "选择…" } else { "Choose…" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    let zh = s.zh();
                    choose_parent_dialog(s, zh, true, tx);
                }),
        );
    let mut path_block = col().w_full().gap(5.0)
        .child(create_field_label(if zh { "本地路径" } else { "Local Path" }, p))
        .child(parent_row);
    let parent_text = expand_local_path(&s.create_parent.text);
    if !name_text.is_empty() && name_check.is_ok() && Path::new(&parent_text).is_absolute() {
        let dest = Path::new(&parent_text).join(&name_text);
        path_block = path_block.child(
            text(if zh {
                format!("将在 {} 创建仓库", dest.display())
            } else {
                format!("Will create the repository at {}", dest.display())
            })
            .font(type_::LABEL)
            .color(p.faint)
            .truncate(),
        );
    } else if !parent_text.is_empty() && !Path::new(&parent_text).is_absolute() {
        path_block = path_block.child(
            text(if zh { "本地路径必须是绝对路径" } else { "Local Path must be an absolute path" })
                .font(type_::LABEL)
                .color(p.danger),
        );
    }
    body = body.child(path_block);

    let readme_row = row()
        .key("create-readme")
        .role("checkbox")
        .label(if zh { "使用 README 初始化" } else { "Initialize with a README" })
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .h(32.0)
        .gap(9.0)
        .center_y()
        .radius(6.0)
        .hover_fill(p.hover)
        .on_press(|s: &mut AppState| {
            if let Some(AddDialog::Create(dialog)) = s.add_dialog.as_mut() {
                dialog.readme = !dialog.readme;
            }
        })
        .child(checkbox(dialog.readme, p))
        .child(
            text(if zh { "使用 README 初始化" } else { "Initialize with a README" })
                .font(type_::BODY)
                .color(p.text),
        );
    body = body.child(readme_row);

    let mut gitignore_options: Vec<(&'static str, &'static str)> = vec![("", if zh { "无" } else { "None" })];
    for template in repo_templates::GITIGNORE_TEMPLATES {
        gitignore_options.push((template.id, template.label));
    }
    let gitignore_label = gitignore_options
        .iter()
        .find(|(id, _)| *id == dialog.gitignore)
        .map(|(_, label)| *label)
        .unwrap_or(if zh { "无" } else { "None" });
    body = body.child(create_select(
        "create-gitignore",
        "gitignore",
        if zh { "Git 忽略文件" } else { "Git ignore" },
        &dialog.gitignore,
        gitignore_label,
        dialog.menu.as_deref() == Some("gitignore"),
        &gitignore_options,
        p,
    ));

    let mut license_options: Vec<(&'static str, &'static str)> = vec![("", if zh { "无" } else { "None" })];
    for template in repo_templates::LICENSE_TEMPLATES {
        license_options.push((template.id, template.label));
    }
    let license_label = license_options
        .iter()
        .find(|(id, _)| *id == dialog.license)
        .map(|(_, label)| *label)
        .unwrap_or(if zh { "无" } else { "None" });
    body = body.child(create_select(
        "create-license",
        "license",
        if zh { "许可证" } else { "License" },
        &dialog.license,
        license_label,
        dialog.menu.as_deref() == Some("license"),
        &license_options,
        p,
    ));

    let body_scroll = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(body);

    let submit = if dialog.busy {
        busy_btn("create-submit", if zh { "正在创建…" } else { "Creating…" }, p)
    } else if s.create_ready() {
        btn(
            "create-submit",
            if zh { "创建仓库" } else { "Create Repository" },
            BtnStyle::Primary,
            p,
        )
        .on_press(|s: &mut AppState| s.submit_create())
    } else {
        disabled_btn("create-submit", if zh { "创建仓库" } else { "Create Repository" }, p)
    };
    let cancel = if dialog.busy {
        disabled_btn("create-cancel", if zh { "取消" } else { "Cancel" }, p)
    } else {
        btn("create-cancel", if zh { "取消" } else { "Cancel" }, BtnStyle::Secondary, p)
            .on_press(|s: &mut AppState| s.close_add_dialog())
    };
    let footer = row()
        .w_full()
        .px(20.0)
        .py(14.0)
        .gap(8.0)
        .justify_end()
        .fill(p.panel)
        .child(cancel)
        .child(submit);

    clone_dialog_shell("create-dialog", title, p, vec![head, hdiv(p), body_scroll, hdiv(p), footer])
}

// ---------------------------------------------------------------------------
// Settings — full-window surface with a navigable sidebar (reference layout)
// ---------------------------------------------------------------------------

const SETTINGS_NAV: &[(&str, u8, &'static Icon, &str, &str)] = &[
    ("general", 0, &SLIDERS, "常规", "General"),
    ("appearance", 0, &PALETTE, "外观", "Appearance"),
    ("providers", 1, &SERVER, "提供商", "Providers"),
    ("models", 1, &SPARKLES, "模型", "Models"),
    ("git", 2, &BRANCH, "Git 行为", "Git behavior"),
    ("shortcuts", 2, &KEYBOARD, "快捷键", "Shortcuts"),
    ("about", 2, &INFO, "关于", "About"),
];

struct SettingEntry {
    page: &'static str,
    zh: &'static str,
    en: &'static str,
    keys: &'static str,
}

/// Flat index of every settings row; powers the sidebar search. Adding a setting
/// only needs its row in the page plus one entry here.
const SETTING_ENTRIES: &[SettingEntry] = &[
    SettingEntry { page: "general", zh: "语言", en: "Language", keys: "language locale 中文 english 简体" },
    SettingEntry { page: "general", zh: "默认标签页", en: "Default tab", keys: "startup tab commit changes history repo" },
    SettingEntry { page: "general", zh: "展开侧边栏", en: "Show sidebar", keys: "sidebar collapse repos list 侧边栏 折叠" },
    SettingEntry { page: "appearance", zh: "主题", en: "Theme", keys: "theme dark light system 深色 浅色 跟随系统" },
    SettingEntry { page: "providers", zh: "服务来源", en: "Provider", keys: "provider source magpie custom 自定义 服务商" },
    SettingEntry { page: "providers", zh: "自定义 API（名称、接口格式、Base URL、API Key、模型）", en: "Custom API (name, format, base URL, API key, model)", keys: "api key token base url credential openai anthropic format 凭据 密钥 格式 名称" },
    SettingEntry { page: "providers", zh: "推理强度", en: "Reasoning effort", keys: "effort reasoning high low auto 推理" },
    SettingEntry { page: "providers", zh: "同步后自动用 AI 解决冲突", en: "Resolve conflicts with AI after sync", keys: "conflict auto resolve ai 冲突" },
    SettingEntry { page: "models", zh: "可用模型", en: "Available models", keys: "model catalogue catalog refresh 模型 列表 刷新" },
    SettingEntry { page: "models", zh: "仓库级提交提示词", en: "Repository commit prompt", keys: "prompt commit message repository 提示词 提交信息" },
    SettingEntry { page: "git", zh: "提交后推送", en: "Push after commit", keys: "push sync commit 推送" },
    SettingEntry { page: "git", zh: "合并前自动 stash", en: "Auto-stash before merge", keys: "stash merge sync 暂存" },
    SettingEntry { page: "shortcuts", zh: "快捷键", en: "Shortcuts", keys: "keyboard shortcut keybinding 键盘 快捷键" },
    SettingEntry { page: "about", zh: "关于 WDX Git", en: "About WDX Git", keys: "about version config path 关于 版本 配置" },
];

fn settings_nav_label(zh: bool, page: &str) -> String {
    SETTINGS_NAV
        .iter()
        .find(|(id, _, _, _, _)| *id == page)
        .map(|(_, _, _, z, e)| if zh { *z } else { *e })
        .unwrap_or("")
        .to_string()
}

fn settings_close(s: &mut AppState, tx: &mut Tx) {
    s.close_settings(tx);
}

fn settings_sidebar(s: &AppState, p: &Pal, zh: bool) -> El {
    let mut nav = col().key("settings-nav").w_full().gap(2.0);
    let mut group = 255u8;
    for (id, g, icon_def, z, e) in SETTINGS_NAV {
        if *g != group {
            if group != 255 {
                nav = nav.child(el().h(10.0));
            }
            if *g == 1 {
                nav = nav.child(
                    text(if zh { "模型" } else { "MODEL" })
                        .font(TextStyle::new(11.0, 600.0))
                        .color(p.faint)
                        .px(10.0)
                        .pb(4.0),
                );
            }
            group = *g;
        }
        let active = s.settings_category == *id && s.settings_query.text.trim().is_empty();
        let id_owned = id.to_string();
        nav = nav.child(
            row()
                .key(format!("settings-nav-{id}"))
                .role("button")
                .label(if zh { *z } else { *e })
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .w_full()
                .h(34.0)
                .px(10.0)
                .gap(10.0)
                .center_y()
                .radius(8.0)
                .fill(if active { p.nav_active } else { Color::TRANSPARENT })
                .hover_fill(if active { p.nav_active } else { p.hover })
                .press_fill(p.press)
                .on_press(move |s: &mut AppState| {
                    s.settings_category = id_owned.clone();
                    s.settings_query.replace_text("");
                    s.settings_menu = None;
                })
                .child(ic(icon_def, 17.0, if active { p.accent } else { p.muted }))
                .child(
                    text(if zh { *z } else { *e })
                        .font(TextStyle::new(13.0, if active { 600.0 } else { 500.0 }))
                        .color(if active { p.text } else { p.muted }),
                ),
        );
    }

    col()
        .key("settings-sidebar")
        .w(252.0)
        .h_full()
        .shrink()
        .fill(p.sidebar)
        .px(12.0)
        .pt(if cfg!(target_os = "macos") { 26.0 } else { 14.0 })
        .pb(12.0)
        .gap(10.0)
        .child(
            row().w_full().px(8.0).gap(9.0).center_y()
                .child(
                    el().size(26.0, 26.0).radius(7.0).center().fill(p.accent)
                        .child(ic(&BRANCH, 16.0, Color::WHITE)),
                )
                .child(text("WDX Git").font(TextStyle::new(14.0, 700.0)).color(p.text)),
        )
        .child(
            row()
                .key("settings-back")
                .role("button")
                .label(if zh { "返回应用" } else { "Back to app" })
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .w_full()
                .h(32.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .hover_fill(p.hover)
                .press_fill(p.press)
                .on_press(|s: &mut AppState, tx: &mut Tx| settings_close(s, tx))
                .child(ic(&ARROW_LEFT, 16.0, p.muted))
                .child(text(if zh { "返回应用" } else { "Back to app" }).font(TextStyle::new(13.0, 500.0)).color(p.muted)),
        )
        .child(
            text_input_style(&s.settings_query, p)
                .key("settings-search")
                .label(if zh { "搜索设置" } else { "Search settings" })
                .placeholder(if zh { "搜索设置" } else { "Search settings" }, p.faint)
                .w_full()
                .h(34.0)
                .on_edit(|s: &mut AppState| &mut s.settings_query),
        )
        .child(
            col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).pt(6.0)
                .child(nav),
        )
        .child(
            text(format!("WDX Git {}", env!("CARGO_PKG_VERSION")))
                .font(TextStyle::new(11.5, 400.0))
                .color(p.faint)
                .px(8.0),
        )
}

fn settings_page_header(title: &str, subtitle: &str, p: &Pal) -> El {
    col().w_full().gap(6.0)
        .child(text(title.to_string()).font(TextStyle::new(24.0, 700.0)).color(p.text))
        .child(text(subtitle.to_string()).font(TextStyle::new(14.0, 400.0)).color(p.muted).wrap())
}

fn set_section(label: &str, p: &Pal, children: Vec<El>) -> El {
    let mut section = col().w_full().gap(10.0)
        .child(text(label.to_string()).font(TextStyle::new(13.0, 600.0)).color(p.muted).px(4.0));
    section = section.children(children);
    section
}

fn set_card(p: &Pal) -> El {
    col().w_full().radius(12.0).fill(p.card_bg).border(1.0, p.hairline)
}

fn set_hairline(p: &Pal) -> El {
    el().w_full().h(1.0).fill(p.hairline).a11y_hidden()
}

/// Standard settings row: title + description on the left, a control on the right.
fn set_row(key: impl IntoMemoKey, title: &str, desc: &str, control: El, p: &Pal) -> El {
    let mut left = col().grow(1.0).shrink().min_w(0.0).gap(3.0)
        .child(text(title.to_string()).font(TextStyle::new(14.0, 600.0)).color(p.text));
    if !desc.is_empty() {
        left = left.child(text(desc.to_string()).font(TextStyle::new(13.0, 400.0)).color(p.muted).wrap());
    }
    row().key(key).w_full().px(20.0).py(16.0).gap(24.0).center_y().justify_between()
        .child(left)
        .child(control)
}

fn set_toggle(key: &'static str, title: &str, desc: &str, on: bool, p: &Pal, on_press: impl Fn(&mut AppState) + 'static) -> El {
    col()
        .key(format!("{key}-wrap"))
        .w_full()
        .px(8.0)
        .py(4.0)
        .child(
            row()
                .key(key)
                .w_full()
                .role("switch")
                .label(title.to_string())
                .checked(on)
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .px(12.0)
                .py(12.0)
                .gap(24.0)
                .center_y()
                .justify_between()
                .radius(8.0)
                .hover_fill(p.hover)
                .press_fill(p.press)
                .on_press(move |s: &mut AppState| on_press(s))
                .child(
                    col().grow(1.0).shrink().min_w(0.0).gap(3.0)
                        .child(text(title.to_string()).font(TextStyle::new(14.0, 600.0)).color(p.text))
                        .child(text(desc.to_string()).font(TextStyle::new(13.0, 400.0)).color(p.muted).wrap()),
                )
                .child(toggle_el(on, p)),
        )
}

fn set_select(
    key: &'static str,
    title: &str,
    desc: &str,
    value: &str,
    open: bool,
    options: Vec<(&'static str, String, bool)>,
    on_toggle: impl Fn(&mut AppState) + 'static,
    on_pick: impl Fn(&mut AppState, &mut Tx, &str) + Clone + 'static,
    p: &Pal,
) -> El {
    let mut wrap = col().key(format!("{key}-wrap")).w_full().px(8.0).py(4.0);
    let trigger = row()
        .key(key)
        .role("button")
        .label(format!("{title}: {value}"))
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .px(12.0)
        .py(12.0)
        .gap(24.0)
        .center_y()
        .justify_between()
        .radius(8.0)
        .hover_fill(p.hover)
        .press_fill(p.press)
        .on_press(move |s: &mut AppState| on_toggle(s))
        .child(
            col().grow(1.0).shrink().min_w(0.0).gap(3.0)
                .child(text(title.to_string()).font(TextStyle::new(14.0, 600.0)).color(p.text))
                .child(text(desc.to_string()).font(TextStyle::new(13.0, 400.0)).color(p.muted).wrap()),
        )
        .child(
            row().shrink().gap(6.0).center_y()
                .child(text(value.to_string()).font(TextStyle::new(13.5, 500.0)).color(p.text))
                .child(ic(&CHEVRON_DOWN, 15.0, p.muted)),
        );
    wrap = wrap.child(trigger);
    if open {
        let mut list = col().key(format!("{key}-options")).w_full().px(12.0).pb(8.0).pt(2.0).gap(1.0);
        for (id, label, active) in options {
            let id_owned = id.to_string();
            let pick = on_pick.clone();
            list = list.child(
                row()
                    .key(format!("{key}-opt-{id}"))
                    .role("button")
                    .label(label.clone())
                    .focusable(true)
                    .press_on_return()
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(34.0)
                    .px(10.0)
                    .radius(7.0)
                    .gap(8.0)
                    .center_y()
                    .justify_between()
                    .fill(if active { p.selected } else { Color::TRANSPARENT })
                    .hover_fill(if active { p.selected } else { p.hover })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.settings_menu = None;
                        pick(s, tx, &id_owned);
                    })
                    .child(text(label).font(TextStyle::new(13.0, 500.0)).color(if active { p.text } else { p.muted }))
                    .child(if active { ic(&CHECK, 15.0, p.accent) } else { el() }),
            );
        }
        wrap = wrap.child(list);
    }
    wrap
}

fn set_option_row(
    key: String,
    title: &str,
    desc: &str,
    active: bool,
    on_press: impl Fn(&mut AppState) + 'static,
    p: &Pal,
) -> El {
    let mut left = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
        .child(text(title.to_string()).font(TextStyle::new(13.5, 600.0)).color(p.text));
    if !desc.is_empty() {
        left = left.child(text(desc.to_string()).font(TextStyle::new(12.5, 400.0)).color(p.muted).wrap());
    }
    row()
        .key(key)
        .role("button")
        .label(title.to_string())
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .px(12.0)
        .py(11.0)
        .gap(16.0)
        .center_y()
        .radius(8.0)
        .fill(if active { p.selected } else { Color::TRANSPARENT })
        .hover_fill(if active { p.selected } else { p.hover })
        .press_fill(p.press)
        .on_press(move |s: &mut AppState| on_press(s))
        .child(left)
        .child(if active { ic(&CHECK_CIRCLE, 18.0, p.accent) } else { el().size(18.0, 18.0).radius(9.0).border(1.5, p.border) })
}

fn theme_preview_tile(
    id: &str,
    label: &str,
    active: bool,
    p: &Pal,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let preview_dark = match id {
        "light" => false,
        "dark" => true,
        _ => false,
    };
    let pv = pal(preview_dark);
    let mini = col()
        .w_full()
        .h(96.0)
        .radius(8.0)
        .fill(pv.bg)
        .border(1.0, pv.border)
        .padding(8.0)
        .gap(5.0)
        .child(
            row().w_full().gap(5.0).center_y()
                .child(el().w(26.0).h(6.0).radius(3.0).fill(pv.border))
                .child(spacer())
                .child(
                    el().size(16.0, 16.0).radius(8.0).center().fill(if active { p.accent } else { pv.panel })
                        .child(if active { ic(&CHECK, 11.0, Color::WHITE) } else { el() }),
                ),
        )
        .child(
            row().w_full().grow(1.0).gap(6.0)
                .child(
                    col().w(30.0).h_full().radius(4.0).fill(pv.sidebar).padding(4.0).gap(3.0)
                        .child(el().w_full().h(4.0).radius(2.0).fill(pv.border))
                        .child(el().w_full().h(4.0).radius(2.0).fill(if active { pv.accent } else { pv.border }))
                        .child(el().w(14.0).h(4.0).radius(2.0).fill(pv.border)),
                )
                .child(
                    col().grow(1.0).shrink().gap(4.0).pt(2.0)
                        .child(el().w_full().h(5.0).radius(2.5).fill(pv.border))
                        .child(el().w(26.0).h(5.0).radius(2.5).fill(pv.border))
                        .child(el().w_full().grow(1.0).radius(4.0).fill(pv.panel)),
                ),
        );
    let weight = if active { 600.0 } else { 500.0 };
    let caption_color = if active { p.text } else { p.muted };
    let caption_icon = match id { "light" => &SUN, "dark" => &MOON, _ => &MONITOR };
    let caption = row().gap(6.0).center_y().px(2.0)
        .child(ic(caption_icon, 14.0, if active { p.accent } else { p.muted }))
        .child(text(label.to_string()).font(TextStyle::new(13.0, weight)).color(caption_color));
    col()
        .key(format!("theme-{id}"))
        .role("button")
        .label(label.to_string())
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .shrink()
        .gap(8.0)
        .padding(8.0)
        .radius(12.0)
        .fill(if active { p.selected } else { Color::TRANSPARENT })
        .border(1.5, if active { p.accent } else { p.hairline })
        .hover_fill(if active { p.selected } else { p.hover })
        .on_press(move |s: &mut AppState, tx: &mut Tx| on_press(s, tx))
        .child(mini)
        .child(caption)
}

fn settings_modal(s: &AppState, p: &Pal, zh: bool) -> El {
    let query = s.settings_query.text.trim().to_lowercase();

    let page_key = if query.is_empty() { s.settings_category.clone() } else { "search".to_string() };
    let mut content = col()
        .key(format!("settings-page-{page_key}"))
        .w(860.0)
        .max_w_full()
        .gap(24.0)
        .px(36.0)
        .pt(34.0)
        .pb(72.0);

    if !query.is_empty() {
        content = content.child(settings_page_header(
            if zh { "搜索设置" } else { "Search settings" },
            &if zh { format!("“{}” 的匹配结果", s.settings_query.text.trim()) } else { format!("Results for “{}”", s.settings_query.text.trim()) },
            p,
        ));
        let hits: Vec<&SettingEntry> = SETTING_ENTRIES
            .iter()
            .filter(|e| {
                e.zh.to_lowercase().contains(&query)
                    || e.en.to_lowercase().contains(&query)
                    || e.keys.to_lowercase().contains(&query)
            })
            .collect();
        if hits.is_empty() {
            content = content.child(
                set_card(p).padding(28.0).gap(6.0).items_center()
                    .child(ic(&SEARCH, 22.0, p.faint))
                    .child(text(if zh { "没有匹配的设置" } else { "No settings found" }).font(TextStyle::new(14.0, 600.0)).color(p.text))
                    .child(text(if zh { "换个关键词试试，例如「主题」或「模型」" } else { "Try another keyword, such as “theme” or “model”" }).font(TextStyle::new(13.0, 400.0)).color(p.muted)),
            );
        } else {
            let mut card = set_card(p);
            for (idx, hit) in hits.iter().enumerate() {
                if idx > 0 {
                    card = card.child(set_hairline(p));
                }
                let page_id = hit.page.to_string();
                let label = if zh { hit.zh } else { hit.en };
                let page_label = settings_nav_label(zh, hit.page);
                card = card.child(
                    row()
                        .key(format!("settings-hit-{}-{idx}", hit.page))
                        .role("button")
                        .label(label.to_string())
                        .focusable(true)
                        .press_on_return()
                        .cursor(Cursor::Pointer)
                        .w_full()
                        .px(20.0)
                        .py(14.0)
                        .gap(10.0)
                        .center_y()
                        .justify_between()
                        .hover_fill(p.hover)
                        .on_press(move |s: &mut AppState| {
                            s.settings_category = page_id.clone();
                            s.settings_query.replace_text("");
                            s.settings_menu = None;
                        })
                        .child(text(label.to_string()).font(TextStyle::new(14.0, 600.0)).color(p.text))
                        .child(
                            row().gap(6.0).center_y()
                                .child(text(page_label).font(TextStyle::new(12.5, 400.0)).color(p.faint))
                                .child(ic(&ARROW_LEFT, 13.0, p.faint)),
                        ),
                );
            }
            content = content.child(card);
        }
    } else {
        match s.settings_category.as_str() {
            "appearance" => content = settings_appearance_page(content, s, p, zh),
            "providers" => content = settings_providers_page(content, s, p, zh),
            "models" => content = settings_models_page(content, s, p, zh),
            "git" => content = settings_git_page(content, s, p, zh),
            "shortcuts" => content = settings_shortcuts_page(content, p, zh),
            "about" => content = settings_about_page(content, s, p, zh),
            _ => content = settings_general_page(content, s, p, zh),
        }
    }

    let right = col()
        .key("settings-content")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(p.bg)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(row().w_full().justify_center().child(content));

    row()
        .key("modal-settings")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .w_full()
        .h_full()
        .fill(p.bg)
        .child(
            col()
                .key("settings-dialog")
                .role("dialog")
                .label(if zh { "设置" } else { "Settings" })
                .w_full()
                .h_full()
                .gap(0.0)
                .padding(0.0)
                .modal_tx(true, |s: &mut AppState, tx: &mut Tx| s.close_settings(tx))
                .on_escape(|s: &mut AppState, tx: &mut Tx| s.close_settings(tx))
                .focus_return("settings-btn")
                .child(row().w_full().h_full().min_h(0.0).child(settings_sidebar(s, p, zh)).child(vdiv(p)).child(right)),
        )
}

fn settings_general_page(mut content: El, s: &AppState, p: &Pal, zh: bool) -> El {
    content = content.child(settings_page_header(
        if zh { "常规" } else { "General" },
        if zh { "自定义语言、默认标签页与界面布局" } else { "Language, default tab and window layout" },
        p,
    ));

    let lang_label = match s.cfg.language.as_str() {
        "zh" => "中文",
        "en" => "English",
        _ => if zh { "跟随系统" } else { "System" },
    };
    let lang_opts = vec![
        ("auto", if zh { "跟随系统" } else { "System" }.to_string(), s.cfg.language == "auto"),
        ("zh", "中文".to_string(), s.cfg.language == "zh"),
        ("en", "English".to_string(), s.cfg.language == "en"),
    ];
    let tab_label = match s.cfg.default_tab.as_str() {
        "changes" => if zh { "变更" } else { "Changes" },
        "history" => if zh { "历史" } else { "History" },
        "repo" => if zh { "仓库" } else { "Repository" },
        _ => if zh { "提交" } else { "Commit" },
    };
    let tab_opts = vec![
        ("commit", if zh { "提交" } else { "Commit" }.to_string(), s.cfg.default_tab == "commit"),
        ("changes", if zh { "变更" } else { "Changes" }.to_string(), s.cfg.default_tab == "changes"),
        ("history", if zh { "历史" } else { "History" }.to_string(), s.cfg.default_tab == "history"),
        ("repo", if zh { "仓库" } else { "Repository" }.to_string(), s.cfg.default_tab == "repo"),
    ];

    let mut card = set_card(p);
    card = card.child(set_select(
        "settings-language",
        if zh { "语言" } else { "Language" },
        if zh { "更改 WDX Git 的显示语言" } else { "Change the display language of WDX Git" },
        lang_label,
        s.settings_menu.as_deref() == Some("settings-language"),
        lang_opts,
        |s| s.settings_menu = if s.settings_menu.as_deref() == Some("settings-language") { None } else { Some("settings-language".into()) },
        |s, _tx, id| {
            if s.cfg.language != id {
                s.cfg.language = id.to_string();
                s.save_config();
            }
        },
        p,
    ));
    card = card.child(set_hairline(p));
    card = card.child(set_select(
        "settings-default-tab",
        if zh { "默认标签页" } else { "Default tab" },
        if zh { "打开仓库时首先显示的页面" } else { "The tab shown first when a repository opens" },
        tab_label,
        s.settings_menu.as_deref() == Some("settings-default-tab"),
        tab_opts,
        |s| s.settings_menu = if s.settings_menu.as_deref() == Some("settings-default-tab") { None } else { Some("settings-default-tab".into()) },
        |s, _tx, id| {
            s.cfg.default_tab = id.to_string();
            s.save_config();
        },
        p,
    ));
    card = card.child(set_hairline(p));
    card = card.child(set_toggle(
        "settings-show-sidebar",
        if zh { "展开侧边栏" } else { "Show sidebar" },
        if zh { "在窗口左侧常驻显示仓库列表；关闭后折叠为一条窄栏" } else { "Keep the repository list visible on the left; turn off to collapse it to a slim rail" },
        !s.cfg.collapsed_sidebar,
        p,
        |s| {
            s.cfg.collapsed_sidebar = !s.cfg.collapsed_sidebar;
            s.save_config();
        },
    ));

    content.child(set_section(if zh { "通用" } else { "GENERAL" }, p, vec![card]))
}

fn settings_appearance_page(mut content: El, s: &AppState, p: &Pal, zh: bool) -> El {
    content = content.child(settings_page_header(
        if zh { "外观" } else { "Appearance" },
        if zh { "选择 WDX Git 的主题，界面会立即更新" } else { "Pick a theme for WDX Git; changes apply immediately" },
        p,
    ));
    let mut tiles = row().key("theme-tiles").w_full().gap(14.0);
    for (id, label) in [
        ("system", if zh { "跟随系统" } else { "System" }),
        ("light", if zh { "浅色" } else { "Light" }),
        ("dark", if zh { "深色" } else { "Dark" }),
    ] {
        let active = s.cfg.theme == id;
        let id_owned = id.to_string();
        tiles = tiles.child(theme_preview_tile(id, label, active, p, move |s: &mut AppState, tx: &mut Tx| {
            s.set_theme(&id_owned, tx);
        }));
    }
    let card = set_card(p).padding(16.0).child(tiles);
    content.child(set_section(if zh { "主题" } else { "THEME" }, p, vec![card]))
}

fn settings_form_row(key: &'static str, label: &str, control: El, p: &Pal) -> El {
    row()
        .key(format!("{key}-row"))
        .w_full()
        .gap(20.0)
        .items_start()
        .child(
            text(label.to_string())
                .font(TextStyle::new(13.5, 500.0))
                .color(p.muted)
                .w(96.0)
                .shrink()
                .pt(9.0),
        )
        .child(col().key(format!("{key}-control")).grow(1.0).shrink().min_w(0.0).gap(8.0).child(control))
}

fn settings_providers_page(mut content: El, s: &AppState, p: &Pal, zh: bool) -> El {
    content = content.child(settings_page_header(
        if zh { "提供商" } else { "Providers" },
        if zh { "选择模型服务的来源：本机自动发现，或连接任意自定义 API" } else { "Pick where the model comes from: local auto-discovery or any custom API" },
        p,
    ));

    let custom_active = s.set_provider.starts_with("custom:");
    let mut prov_card = col().w_full().py(6.0);
    prov_card = prov_card.child(
        row().w_full().px(8.0).child(set_option_row(
            "provider-magpie".to_string(),
            if zh { "Magpie（自动）" } else { "Magpie (auto)" },
            if zh { "自动读取本机 Magpie / OpenCode / Pi 配置，无需填写密钥" } else { "Reads local Magpie / OpenCode / Pi config; no key needed" },
            s.set_provider == "magpie",
            |s: &mut AppState| {
                if s.set_provider != "magpie" {
                    s.choose_provider("magpie");
                }
            },
            p,
        )),
    );
    for cp in &s.cfg.ai.custom_providers {
        let id_select = cp.id.clone();
        let id_remove = cp.id.clone();
        let active = s.set_provider == format!("custom:{}", cp.id);
        let format_label = if cp.is_anthropic() {
            if zh { "Anthropic 兼容" } else { "Anthropic-compatible" }
        } else {
            if zh { "OpenAI 兼容" } else { "OpenAI-compatible" }
        };
        let base_label = if cp.base_url.trim().is_empty() {
            if zh { "未设置 Base URL" } else { "No base URL yet" }.to_string()
        } else {
            cp.base_url.trim().to_string()
        };
        let desc = format!("{format_label} · {base_label}");
        prov_card = prov_card.child(set_hairline(p));
        prov_card = prov_card.child(
            row().w_full().px(8.0).gap(2.0).center_y()
                .child(
                    row().grow(1.0).shrink().min_w(0.0).child(set_option_row(
                        format!("provider-{}", cp.id),
                        &cp.display_name(),
                        &desc,
                        active,
                        move |s: &mut AppState| s.choose_provider(&format!("custom:{id_select}")),
                        p,
                    )),
                )
                .child(
                    icon_btn(format!("provider-remove-{}", cp.id), &X, if zh { "删除提供商" } else { "Remove provider" }, p)
                        .on_press(move |s: &mut AppState| s.remove_custom_provider(&id_remove)),
                ),
        );
    }
    prov_card = prov_card.child(set_hairline(p));
    prov_card = prov_card.child(
        row().w_full().px(8.0).child(
            row()
                .key("provider-add-custom")
                .role("button")
                .label(if zh { "添加自定义提供商" } else { "Add custom provider" })
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .w_full()
                .px(12.0)
                .py(11.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .hover_fill(p.hover)
                .press_fill(p.press)
                .on_press(|s: &mut AppState| s.add_custom_provider())
                .child(ic(&PLUS, 16.0, p.accent))
                .child(
                    text(if zh { "添加自定义提供商" } else { "Add custom provider" })
                        .font(TextStyle::new(13.5, 600.0))
                        .color(p.accent),
                ),
        ),
    );
    content = content.child(set_section(
        if zh { "服务来源" } else { "SOURCE" },
        p,
        vec![set_card(p).child(prov_card)],
    ));

    if !custom_active {
        let external = wdx_core::config::external_ai();
        let (title, detail, ok) = match external {
            Some(ext) => {
                let source = match ext.source.as_str() {
                    "opencode" => "OpenCode",
                    "pi" => "Pi",
                    _ => "Magpie",
                };
                let title = if zh { format!("已自动读取本机 {source} 配置") } else { format!("Using the local {source} configuration") };
                let detail = if zh {
                    format!("接口 {} · 默认模型 {}\n无需填写 API Key，也不会把本机 token 复制到本应用配置里。", ext.base_url, s.cfg.ai.selected_model())
                } else {
                    format!("Endpoint {} · default model {}\nNo API key needed; the local token is never copied into this app's config.", ext.base_url, s.cfg.ai.selected_model())
                };
                (title, detail, true)
            }
            None => {
                let title = if zh { "未检测到本机 Magpie / OpenCode / Pi 配置".to_string() } else { "No local Magpie / OpenCode / Pi configuration found".to_string() };
                let detail = if zh {
                    "请先启动 Magpie（或配置 ~/.config/opencode/opencode.json、~/.pi/agent/models.json），然后在「模型」页刷新模型列表重新检测。".to_string()
                } else {
                    "Start Magpie (or configure ~/.config/opencode/opencode.json or ~/.pi/agent/models.json), then refresh models on the Models page.".to_string()
                };
                (title, detail, false)
            }
        };
        let card = set_card(p).padding(20.0).child(
            row().w_full().gap(12.0).padding(14.0).radius(9.0)
                .fill(if ok { p.success_bg } else { p.warn_bg })
                .child(ic(if ok { &CHECK_CIRCLE } else { &ALERT }, 18.0, if ok { p.success } else { p.warn }))
                .child(
                    col().grow(1.0).shrink().min_w(0.0).gap(3.0)
                        .child(text(title).font(TextStyle::new(13.5, 600.0)).color(if ok { p.success } else { p.warn }))
                        .child(text(detail).font(TextStyle::new(12.5, 400.0)).color(p.muted).wrap()),
                ),
        );
        content = content.child(set_section(if zh { "自动检测" } else { "DETECTION" }, p, vec![card]));
    } else {
        let editing_cp = s
            .cfg
            .ai
            .custom_provider(&format!("custom:{}", s.custom_editing))
            .cloned();
        let is_openai = editing_cp.as_ref().map(|cp| !cp.is_anthropic()).unwrap_or(true);
        let has_saved_key = editing_cp.as_ref().map(|cp| !cp.api_key.trim().is_empty()).unwrap_or(false);
        let form_title = editing_cp
            .as_ref()
            .map(|cp| cp.name.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| if zh { "自定义 API" } else { "Custom API" }.to_string());
        let key_placeholder = if has_saved_key {
            if zh { "API Key 已保存（留空保持不变）" } else { "API key saved (blank keeps it)" }
        } else {
            if zh { "粘贴 API 密钥" } else { "Paste API key" }
        };
        let (base_key, model_key) = ("custom-base", "custom-model");

        let mut card = set_card(p).padding(22.0).gap(18.0);
        card = card.child(
            row().w_full().gap(12.0).center_y()
                .child(
                    el().size(38.0, 38.0).radius(10.0).center().fill(p.icon_tile)
                        .child(ic(&SERVER, 20.0, p.text)),
                )
                .child(
                    col().gap(2.0)
                        .child(text(form_title.clone()).font(TextStyle::new(17.0, 700.0)).color(p.text))
                        .child(text(if zh { "一个接口地址和密钥，按所选格式调用；可添加多个自定义提供商分别保存" } else { "One endpoint and key, called in the selected format; add as many custom providers as you need" }).font(TextStyle::new(12.5, 400.0)).color(p.muted).wrap()),
                ),
        );
        card = card.child(set_hairline(p));

        // Name
        card = card.child(settings_form_row(
            "custom-name",
            if zh { "名称" } else { "Name" },
            text_input_style(&s.custom_name_edit, p)
                .key("custom-name")
                .label(if zh { "名称" } else { "Name" })
                .placeholder(if zh { "例如 My Relay（可选）" } else { "e.g. My Relay (optional)" }, p.faint)
                .w_full()
                .on_edit(|s: &mut AppState| &mut s.custom_name_edit)
                .on_input_change(|s: &mut AppState, _| s.save_settings()),
            p,
        ));

        // Format tabs
        let mut tabs = row().w_full().gap(2.0).padding(3.0).radius(9.0).fill(p.input_bg).border(1.0, p.border);
        for (id, label) in [
            ("openai", if zh { "OpenAI 兼容" } else { "OpenAI-compatible" }),
            ("anthropic", if zh { "Anthropic 兼容" } else { "Anthropic-compatible" }),
        ] {
            let active = (id == "openai") == is_openai;
            let id_owned = id.to_string();
            tabs = tabs.child(
                row()
                    .key(format!("custom-format-{id}"))
                    .role("button")
                    .label(label.to_string())
                    .focusable(true)
                    .press_on_return()
                    .cursor(Cursor::Pointer)
                    .grow(1.0)
                    .h(32.0)
                    .center()
                    .radius(7.0)
                    .fill(if active { p.nav_active } else { Color::TRANSPARENT })
                    .hover_fill(if active { p.nav_active } else { p.hover })
                    .on_press(move |s: &mut AppState| {
                        s.set_custom_format(&id_owned);
                    })
                    .child(
                        text(label.to_string())
                            .font(TextStyle::new(13.0, if active { 600.0 } else { 500.0 }))
                            .color(if active { p.text } else { p.muted }),
                    ),
            );
        }
        card = card.child(settings_form_row(
            "custom-format",
            if zh { "接口格式" } else { "API format" },
            tabs,
            p,
        ));

        // Base URL
        card = card.child(settings_form_row(
            base_key,
            "Base URL",
            text_input_style(&s.custom_base, p)
                .key(base_key)
                .label("Base URL")
                .placeholder(if is_openai { "https://api.example.com/v1" } else { "https://api.anthropic.com" }, p.faint)
                .w_full()
                .on_edit(|s: &mut AppState| &mut s.custom_base)
                .on_input_change(|s: &mut AppState, _| s.save_settings()),
            p,
        ));

        // API key with show/hide
        let mut key_input = text_input_style(&s.custom_key, p)
            .key("custom-key")
            .label("API Key")
            .placeholder(key_placeholder.to_string(), p.faint)
            .grow(1.0)
            .shrink()
            .on_edit(|s: &mut AppState| &mut s.custom_key)
            .on_input_change(|s: &mut AppState, _| s.save_settings());
        if !s.show_keys {
            key_input = key_input.secure();
        }
        card = card.child(settings_form_row(
            "custom-key",
            "API Key",
            row().w_full().gap(10.0).center_y()
                .child(key_input)
                .child(
                    btn(
                        "custom-key-reveal",
                        if s.show_keys { if zh { "隐藏" } else { "Hide" } } else { if zh { "显示" } else { "Show" } },
                        BtnStyle::Ghost,
                        p,
                    )
                    .on_press(|s: &mut AppState| s.show_keys = !s.show_keys),
                ),
            p,
        ));

        // Model + fetch
        card = card.child(settings_form_row(
            model_key,
            if zh { "模型" } else { "Model" },
            col().w_full().gap(8.0)
                .child(
                    row().w_full().gap(8.0).center_y()
                        .child(
                            text_input_style(&s.custom_model, p)
                                .key(model_key)
                                .label("Model")
                                .placeholder(if zh { "模型 ID，例如 deepseek-chat" } else { "Model ID, e.g. deepseek-chat" }, p.faint)
                                .grow(1.0)
                                .shrink()
                                .on_edit(|s: &mut AppState| &mut s.custom_model)
                                .on_input_change(|s: &mut AppState, _| {
                                    s.set_model_choice = s.custom_model.text.trim().to_string();
                                    s.save_settings();
                                }),
                        )
                        .child(if s.models_loading {
                            busy_btn("models-refresh-custom", if zh { "获取中…" } else { "Fetching…" }, p)
                        } else {
                            btn("models-refresh-custom", if zh { "获取模型" } else { "Fetch models" }, BtnStyle::Secondary, p)
                                .on_press(|s: &mut AppState| {
                                    s.request_models(true);
                                    s.settings_category = "models".into();
                                })
                        }),
                )
                .child(
                    text(if zh { "也可以到「模型」页从拉取到的列表中直接选择" } else { "You can also pick from the fetched list on the Models page" })
                        .font(TextStyle::new(12.0, 400.0))
                        .color(p.faint),
                ),
            p,
        ));

        card = card.child(set_hairline(p));
        card = card.child(
            row().w_full().gap(8.0).center_y()
                .child(ic(&LOCK, 14.0, p.faint))
                .child(text(if zh { "密钥只保存在本机配置文件中，不会上传到任何服务器。" } else { "Keys stay in the local config file and are never uploaded anywhere." }).font(TextStyle::new(12.0, 400.0)).color(p.faint).wrap()),
        );
        content = content.child(set_section(
            if zh { "自定义 API" } else { "CUSTOM API" },
            p,
            vec![card],
        ));
    }

    // Generation preferences.
    let effort_label = match s.set_effort.as_str() {
        "low" => if zh { "低" } else { "Low" },
        "none" => if zh { "关闭" } else { "Off" },
        "high" => if zh { "高" } else { "High" },
        "default" => if zh { "默认" } else { "Default" },
        _ => if zh { "自动（降低）" } else { "Auto (lower)" },
    };
    let effort_opts = vec![
        ("auto", if zh { "自动（降低）" } else { "Auto (lower)" }.to_string(), s.set_effort == "auto"),
        ("low", if zh { "低" } else { "Low" }.to_string(), s.set_effort == "low"),
        ("none", if zh { "关闭" } else { "Off" }.to_string(), s.set_effort == "none"),
        ("high", if zh { "高" } else { "High" }.to_string(), s.set_effort == "high"),
        ("default", if zh { "默认" } else { "Default" }.to_string(), s.set_effort == "default"),
    ];
    let mut pref = set_card(p);
    pref = pref.child(set_select(
        "settings-effort",
        if zh { "推理强度" } else { "Reasoning effort" },
        if zh { "模型思考的深入程度；自动会在可降低时使用较低强度以加快生成" } else { "How deeply the model reasons; Auto uses a lower effort where available" },
        effort_label,
        s.settings_menu.as_deref() == Some("settings-effort"),
        effort_opts,
        |s| s.settings_menu = if s.settings_menu.as_deref() == Some("settings-effort") { None } else { Some("settings-effort".into()) },
        |s, _tx, id| {
            s.set_effort = id.to_string();
            s.save_settings();
        },
        p,
    ));
    pref = pref.child(set_hairline(p));
    pref = pref.child(set_toggle(
        "cfg-auto-resolve",
        if zh { "同步后自动用 AI 解决冲突" } else { "Resolve conflicts with AI after sync" },
        if zh { "默认关闭；开启后同步产生冲突会直接逐个调用模型解决" } else { "Off by default; when on, sync conflicts are resolved with the model one by one" },
        s.cfg.auto_resolve_conflicts,
        p,
        |s| {
            s.cfg.auto_resolve_conflicts = !s.cfg.auto_resolve_conflicts;
            s.save_config();
        },
    ));
    content.child(set_section(if zh { "生成偏好" } else { "GENERATION" }, p, vec![pref]))
}

fn settings_models_page(mut content: El, s: &AppState, p: &Pal, zh: bool) -> El {
    content = content.child(settings_page_header(
        if zh { "模型" } else { "Models" },
        if zh { "浏览可用模型，并为当前仓库定制提交提示词" } else { "Browse available models and tailor the commit prompt for this repository" },
        p,
    ));

    let filter = s.models_filter.text.trim().to_lowercase();
    let mut card = set_card(p);
    card = card.child(
        row().w_full().px(20.0).py(16.0).gap(12.0).center_y()
            .child(
                text_input_style(&s.models_filter, p)
                    .key("models-filter")
                    .label(if zh { "筛选模型" } else { "Filter models" })
                    .placeholder(if zh { "筛选模型…" } else { "Filter models…" }, p.faint)
                    .grow(1.0)
                    .shrink()
                    .h(34.0)
                    .on_edit(|s: &mut AppState| &mut s.models_filter),
            )
            .child(if s.models_loading {
                busy_btn("models-refresh", if zh { "读取中…" } else { "Loading…" }, p)
            } else {
                btn("models-refresh", if zh { "刷新模型列表" } else { "Refresh models" }, BtnStyle::Secondary, p)
                    .on_press(|s: &mut AppState| s.request_models(true))
            }),
    );

    if let Some(models) = &s.models {
        let failures = arr(models, "failures");
        let mut empty_groups = true;
        let mut rows: Vec<El> = Vec::new();
        for failure in failures {
            rows.push(
                row().w_full().px(20.0).py(10.0).gap(10.0).center_y()
                    .child(ic(&ALERT, 16.0, p.warn))
                    .child(text(format!("{}: {}", vstr(failure, "name"), vstr(failure, "message"))).font(TextStyle::new(12.5, 400.0)).color(p.warn).wrap()),
            );
        }
        for group in arr(models, "groups") {
            let group_id = vstr(group, "id");
            if matches!(group_id.as_str(), "claude" | "codex" | "opencode" | "gemini") {
                continue;
            }
            let group_name = match (vstr(group, "name").as_str(), zh) {
                ("OpenAI 兼容", false) => "OpenAI-compatible".to_string(),
                (name, _) => name.to_string(),
            };
            let matched: Vec<Value> = arr(group, "models")
                .iter()
                .filter(|m| {
                    filter.is_empty()
                        || vstr(m, "id").to_lowercase().contains(&filter)
                        || vstr(m, "name").to_lowercase().contains(&filter)
                })
                .cloned()
                .collect();
            if matched.is_empty() {
                continue;
            }
            empty_groups = false;
            rows.push(
                text(group_name)
                    .font(TextStyle::new(11.5, 600.0))
                    .color(p.faint)
                    .px(20.0)
                    .pt(12.0)
                    .pb(4.0),
            );
            for model in matched {
                let model_id = vstr(&model, "id");
                let model_name = vstr(&model, "name");
                let active = s.set_provider == group_id && s.set_model_choice == model_id;
                let gid = group_id.clone();
                let mid = model_id.clone();
                let desc = if model_name == model_id { String::new() } else { model_id.clone() };
                rows.push(
                    row().w_full().px(8.0).child(set_option_row(
                        format!("model-{group_id}-{model_id}"),
                        &model_name,
                        &desc,
                        active,
                        move |s: &mut AppState| {
                            s.choose_catalog_model(&gid, &mid);
                        },
                        p,
                    )),
                );
            }
        }
        if empty_groups && failures.is_empty() {
            rows.push(
                col().w_full().items_center().gap(8.0).py(30.0)
                    .child(ic(&SPARKLES, 22.0, p.faint))
                    .child(
                        text(if filter.is_empty() {
                            if zh { "没有发现可用模型" } else { "No models found" }
                        } else if zh { "没有匹配的模型" } else { "No matching models" })
                        .font(TextStyle::new(13.5, 600.0)).color(p.text),
                    )
                    .child(
                        text(if zh { "填写 API Key、安装 agent CLI，或点击刷新重新检测。" } else { "Enter an API key, install an agent CLI, or refresh to detect again." })
                            .font(TextStyle::new(12.5, 400.0)).color(p.muted),
                    ),
            );
        }
        for r in rows {
            card = card.child(set_hairline(p)).child(r);
        }
    } else {
        card = card.child(set_hairline(p)).child(
            col().w_full().items_center().gap(8.0).py(30.0)
                .child(ic(&SPARKLES, 22.0, p.faint))
                .child(
                    text(if s.models_loading {
                        if zh { "正在读取模型…" } else { "Loading models…" }
                    } else if zh { "尚未读取模型列表" } else { "Model list not loaded yet" })
                    .font(TextStyle::new(13.5, 600.0)).color(p.text),
                )
                .child(
                    text(if zh { "点击右上角「刷新模型列表」拉取可用模型，或在「提供商」页直接填写模型 ID。" } else { "Choose Refresh models above, or type a model ID on the Providers page." })
                        .font(TextStyle::new(12.5, 400.0)).color(p.muted),
                ),
        );
    }
    content = content.child(set_section(if zh { "可用模型" } else { "AVAILABLE MODELS" }, p, vec![card]));

    // Repository-level commit prompt.
    let mut prompt_card = set_card(p).padding(20.0).gap(12.0);
    if let Some(repo) = s.selected.as_deref() {
        let repo_name = base_name(repo);
        prompt_card = prompt_card.child(
            text(if zh { format!("仅对当前仓库 {repo_name} 生效，保存在该仓库的 git config 中。") } else { format!("Applies only to {repo_name} and is stored in this repository's git config.") })
                .font(TextStyle::new(12.5, 400.0)).color(p.muted).wrap(),
        );
        prompt_card = prompt_card.child(
            text_input_style(&s.prompt_edit, p)
                .key("repo-commit-prompt")
                .label(if zh { "仓库级 AI 提交提示词" } else { "Repository AI commit prompt" })
                .placeholder(if zh { "留空使用内置提示词；非空会替换系统提示词" } else { "Leave empty for the built-in prompt; replaces the system prompt when set" }, p.faint)
                .w_full()
                .on_edit(|s: &mut AppState| &mut s.prompt_edit)
                .on_input_change(|s: &mut AppState, _| {
                    s.prompt_dirty = true;
                }),
        );
        prompt_card = prompt_card.child(
            row().w_full().justify_end()
                .child(if s.prompt_saving {
                    busy_btn("save-prompt", if zh { "保存中…" } else { "Saving…" }, p)
                } else {
                    btn("save-prompt", if zh { "保存提示词" } else { "Save prompt" }, BtnStyle::Secondary, p)
                        .on_press(|s: &mut AppState| s.save_prompt())
                }),
        );
    } else {
        prompt_card = prompt_card.child(
            text(if zh { "先在左侧选择一个仓库，即可为该仓库设置专属的提交提示词。" } else { "Select a repository first to give it a custom commit prompt." })
                .font(TextStyle::new(13.0, 400.0)).color(p.muted).wrap(),
        );
    }
    content.child(set_section(
        if zh { "提交提示词" } else { "COMMIT PROMPT" },
        p,
        vec![prompt_card],
    ))
}

fn settings_git_page(mut content: El, s: &AppState, p: &Pal, zh: bool) -> El {
    content = content.child(settings_page_header(
        if zh { "Git 行为" } else { "Git behavior" },
        if zh { "选择同步与提交后的自动行为，所有改动都会立即保存" } else { "Choose what happens automatically after sync and commit; changes save immediately" },
        p,
    ));
    let mut card = set_card(p);
    card = card.child(set_toggle(
        "cfg-push-after",
        if zh { "提交后推送" } else { "Push after commit" },
        if zh { "提交成功后自动开始同步" } else { "Start a sync automatically after a successful commit" },
        s.cfg.push_after_commit,
        p,
        |s| {
            s.cfg.push_after_commit = !s.cfg.push_after_commit;
            s.save_config();
        },
    ));
    card = card.child(set_hairline(p));
    card = card.child(set_toggle(
        "cfg-auto-stash",
        if zh { "合并前自动 stash" } else { "Auto-stash before merge" },
        if zh { "同步需要合并远端提交时暂存本地改动，完成后恢复" } else { "Stash local edits before merging remote work and restore them afterwards" },
        s.cfg.auto_stash,
        p,
        |s| {
            s.cfg.auto_stash = !s.cfg.auto_stash;
            s.save_config();
        },
    ));
    content.child(set_section(if zh { "同步" } else { "SYNC" }, p, vec![card]))
}

fn settings_shortcuts_page(mut content: El, p: &Pal, zh: bool) -> El {
    content = content.child(settings_page_header(
        if zh { "快捷键" } else { "Shortcuts" },
        if zh { "这些快捷键在应用内始终可用" } else { "These shortcuts work anywhere in the app" },
        p,
    ));
    let rows: &[(&str, &str, &str)] = &[
        ("⌘ ,", "打开设置", "Open settings"),
        ("⌘ ⇧ O", "克隆仓库…", "Clone repository…"),
        ("⌘ N", "新建仓库…", "New repository…"),
        ("⌘ O", "添加已有仓库…", "Add existing repository…"),
        ("⌘ R", "刷新仓库状态", "Refresh repository status"),
        ("⌘ 1", "提交", "Commit tab"),
        ("⌘ 2", "变更", "Changes tab"),
        ("⌘ 3", "历史", "History tab"),
        ("⌘ 4", "仓库", "Repository tab"),
        ("⌘ ↩", "提交当前更改", "Commit checked changes"),
        ("Esc", "关闭弹窗 / 菜单", "Close dialog or menu"),
    ];
    let mut card = set_card(p);
    for (idx, (keys, z, e)) in rows.iter().enumerate() {
        if idx > 0 {
            card = card.child(set_hairline(p));
        }
        card = card.child(set_row(
            format!("shortcut-{idx}"),
            if zh { z } else { e },
            "",
            el().px(9.0).h(24.0).center().radius(6.0).fill(p.input_bg).border(1.0, p.hairline)
                .child(text(keys.to_string()).font(TextStyle::new(12.0, 600.0)).color(p.text)),
            p,
        ));
    }
    content.child(set_section(if zh { "键盘快捷键" } else { "KEYBOARD" }, p, vec![card]))
}

fn settings_about_page(mut content: El, s: &AppState, p: &Pal, zh: bool) -> El {
    content = content.child(settings_page_header(
        if zh { "关于" } else { "About" },
        "WDX Git",
        p,
    ));
    let mut hero = set_card(p).padding(24.0).gap(14.0);
    hero = hero.child(
        row().w_full().gap(14.0).center_y()
            .child(el().size(48.0, 48.0).radius(12.0).center().fill(p.accent).child(ic(&BRANCH, 28.0, Color::WHITE)))
            .child(
                col().gap(2.0)
                    .child(text("WDX Git").font(TextStyle::new(20.0, 700.0)).color(p.text))
                    .child(text(format!("{} {}", if zh { "版本" } else { "Version" }, env!("CARGO_PKG_VERSION"))).font(TextStyle::new(13.0, 400.0)).color(p.muted)),
            ),
    );
    hero = hero.child(
        text(if zh {
            "独立桌面版 WDX Git：Git 操作、历史、分支与冲突处理都在本机完成；不强制推送、不自动变基、不改写历史。API Key 仅保存在本机配置文件中（权限 600），也可用环境变量 OPENAI_API_KEY / ANTHROPIC_API_KEY 覆盖。"
        } else {
            "Standalone WDX Git: Git operations, history, branches and conflicts stay on this machine. No force push, no automatic rebase, no history rewrite. API keys live only in the local config file (mode 600) and can be overridden with OPENAI_API_KEY / ANTHROPIC_API_KEY."
        })
        .font(TextStyle::new(13.0, 400.0)).color(p.muted).wrap(),
    );
    let path = wdx_core::config::Config::config_path().to_string_lossy().to_string();
    hero = hero.child(
        row().w_full().gap(10.0).padding(12.0).radius(8.0).fill(p.input_bg).border(1.0, p.hairline).center_y()
            .child(ic(&LOCK, 15.0, p.faint))
            .child(text(path).font(TextStyle::new(12.0, 400.0)).color(p.muted).truncate()),
    );
    content = content.child(set_section(if zh { "应用信息" } else { "ABOUT" }, p, vec![hero]));

    // Software update: checks GitHub Releases and installs the macOS bundle in place.
    use crate::state::UpdateState;
    let mut update_card = set_card(p);
    let (status_desc, control): (String, El) = match &s.update {
        UpdateState::Idle => (
            if zh { "点击检查是否有新版本" } else { "Check whether a new version is available" }.into(),
            btn("update-check", if zh { "检查更新" } else { "Check for updates" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState| s.check_updates()),
        ),
        UpdateState::Checking => (
            if zh { "正在向 GitHub Releases 查询…" } else { "Asking GitHub Releases…" }.into(),
            row().gap(8.0).center_y()
                .child(ic_spin(&REFRESH, 15.0, p.accent))
                .child(text(if zh { "检查中…" } else { "Checking…" }).font(TextStyle::new(12.5, 500.0)).color(p.muted)),
        ),
        UpdateState::UpToDate => (
            if zh { format!("当前版本 v{} 已是最新", update::CURRENT_VERSION) } else { format!("You are on the latest version, v{}", update::CURRENT_VERSION) }.into(),
            row().gap(8.0).center_y()
                .child(ic(&CHECK_CIRCLE, 16.0, p.success))
                .child(
                    btn("update-check", if zh { "重新检查" } else { "Check again" }, BtnStyle::Secondary, p)
                        .on_press(|s: &mut AppState| s.check_updates()),
                ),
        ),
        UpdateState::Available(info) => {
            let mut buttons = row().gap(8.0).center_y();
            if info.can_auto_install() {
                buttons = buttons.child(
                    btn("update-install", if zh { "下载并安装" } else { "Download & install" }, BtnStyle::Primary, p)
                        .on_press(|s: &mut AppState| s.install_update()),
                );
            }
            let release_url = info.url.clone();
            buttons = buttons.child(
                btn("update-release-page", if zh { "打开发布页面" } else { "Open release page" }, BtnStyle::Secondary, p)
                    .on_press(move |_s: &mut AppState, tx: &mut Tx| {
                        let _ = tx.open_url(&release_url);
                    }),
            );
            (
                if zh {
                    format!("发现新版本 v{}（当前 v{}）", info.version, update::CURRENT_VERSION)
                } else {
                    format!("Version v{} is available (you have v{})", info.version, update::CURRENT_VERSION)
                },
                buttons,
            )
        }
        UpdateState::Installing(info) => (
            if zh {
                format!("正在下载并安装 v{}，完成后会自动重启", info.version)
            } else {
                format!("Downloading and installing v{}; the app will relaunch when done", info.version)
            },
            ic_spin(&SYNC, 18.0, p.accent),
        ),
        UpdateState::Failed(message) => (
            message.clone(),
            btn("update-check", if zh { "重试" } else { "Retry" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState| s.check_updates()),
        ),
    };
    update_card = update_card.child(set_row(
        "settings-update-status",
        if zh { "软件更新" } else { "Software update" },
        &status_desc,
        control,
        p,
    ));
    if let UpdateState::Available(info) | UpdateState::Installing(info) = &s.update {
        if !info.notes.is_empty() {
            let notes: String = info.notes.chars().take(600).collect();
            update_card = update_card.child(set_hairline(p)).child(
                col().w_full().px(20.0).py(14.0).gap(4.0)
                    .child(text(if zh { "更新说明" } else { "Release notes" }).font(TextStyle::new(12.5, 600.0)).color(p.muted))
                    .child(text(notes).font(TextStyle::new(12.5, 400.0)).color(p.muted).wrap()),
            );
        }
    }
    update_card = update_card.child(set_hairline(p));
    update_card = update_card.child(set_toggle(
        "cfg-auto-check-updates",
        if zh { "自动检查更新" } else { "Automatically check for updates" },
        if zh { "启动后自动检查 GitHub Releases 中的新版本；只检查，不会在未经确认时安装" } else { "Check GitHub Releases after launch; never installs without your confirmation" },
        s.cfg.auto_check_updates,
        p,
        |s| {
            s.cfg.auto_check_updates = !s.cfg.auto_check_updates;
            s.save_config();
        },
    ));
    content.child(set_section(if zh { "更新" } else { "UPDATES" }, p, vec![update_card]))
}

fn comment_modal_frame(key: &'static str, title: &str, p: &Pal, children: Vec<El>, on_close: impl Fn(&mut AppState, &mut Tx) + 'static + Clone) -> El {
    let mut dialog = col()
        .key(key)
        .role("dialog")
        .label(title.to_string())
        .w(460.0)
        .padding(22.0)
        .gap(14.0)
        .radius(14.0)
        .fill(p.card_bg)
        .border(1.0, p.border)
        .modal_tx(true, {
            let on_close = on_close.clone();
            move |s: &mut AppState, tx: &mut Tx| on_close(s, tx)
        })
        .on_escape(move |s: &mut AppState, tx: &mut Tx| on_close(s, tx))
        .child(
            row().w_full().gap(12.0).center_y()
                .child(
                    el().size(34.0, 34.0).radius(9.0).center().fill(p.danger_bg)
                        .child(ic(&ALERT, 19.0, p.danger)),
                )
                .child(modal_title(title, p)),
        );
    for child in children {
        dialog = dialog.child(child);
    }
    modal_backdrop("modal-confirm", p, dialog)
}

fn discard_modal(s: &AppState, paths: &[String], mode: &str, p: &Pal, zh: bool) -> El {
    let path_text = paths.join("\n");
    let paths_owned = paths.to_vec();
    let mode_owned = mode.to_string();
    let actions = row().w_full().gap(8.0).justify_end()
        .child(
            btn("discard-cancel", if zh { "取消" } else { "Cancel" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState| s.discard_confirm = None),
        )
        .child(
            btn("discard-confirm", if zh { "放弃改动" } else { "Discard changes" }, BtnStyle::Danger, p)
                .on_press(move |s: &mut AppState| {
                    let paths = paths_owned.clone();
                    let mode = mode_owned.clone();
                    s.discard_confirm = None;
                    if !s.require_busy_free() {
                        return;
                    }
                    s.operation_busy = Some("discard".into());
                    let repo = s.selected.clone().unwrap_or_default();
                    s.shared.call(
                        Action::Discard,
                        repo.clone(),
                        "discard",
                        serde_json::json!({"cwd": repo, "paths": paths, "mode": mode}),
                    );
                }),
        );
    let _ = s;
    comment_modal_frame(
        "discard-dialog",
        if zh { "放弃改动？" } else { "Discard changes?" },
        p,
        vec![
            el().w_full().padding(10.0).radius(6.0).fill(p.danger_bg).border(1.0, p.danger).child(
                text(if zh {
                    format!("这些改动无法恢复：\n{path_text}")
                } else {
                    format!("These changes cannot be recovered:\n{path_text}")
                })
                .font(type_::BODY)
                .color(p.danger)
                .wrap(),
            ),
            actions,
        ],
        |s: &mut AppState, _| s.discard_confirm = None,
    )
}

fn delete_branch_modal(s: &AppState, branch: &str, p: &Pal, zh: bool) -> El {
    let branch_owned = branch.to_string();
    let actions = row().w_full().gap(8.0).justify_end()
        .child(
            btn("delete-branch-cancel", if zh { "取消" } else { "Cancel" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState| s.delete_branch_confirm = None),
        )
        .child(
            btn("delete-branch-confirm", if zh { "删除分支" } else { "Delete branch" }, BtnStyle::Danger, p)
                .on_press(move |s: &mut AppState| {
                    let name = branch_owned.clone();
                    s.delete_branch_confirm = None;
                    if !s.require_busy_free() {
                        return;
                    }
                    s.operation_busy = Some("deleteBranch".into());
                    let repo = s.selected.clone().unwrap_or_default();
                    s.shared.call(
                        Action::DeleteBranch,
                        repo.clone(),
                        "deleteBranch",
                        serde_json::json!({"cwd": repo, "name": name}),
                    );
                }),
        );
    let _ = s;
    comment_modal_frame(
        "delete-branch-dialog",
        if zh { "删除分支？" } else { "Delete branch?" },
        p,
        vec![
            text(
                if zh {
                    format!("将删除本地分支 {branch}。未合并的分支会被 git 拒绝删除。")
                } else {
                    format!("This deletes the local branch {branch}. Git refuses to delete unmerged branches with -d.")
                },
            )
            .font(type_::BODY)
            .color(p.muted)
            .wrap(),
            actions,
        ],
        |s: &mut AppState, _| s.delete_branch_confirm = None,
    )
}

fn abort_modal(s: &AppState, p: &Pal, zh: bool) -> El {
    let actions = row().w_full().gap(8.0).justify_end()
        .child(
            btn("abort-cancel", if zh { "取消" } else { "Cancel" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState| s.abort_confirm = false),
        )
        .child(
            btn("abort-confirm", if zh { "中止操作" } else { "Abort operation" }, BtnStyle::Danger, p)
                .on_press(|s: &mut AppState| {
                    s.abort_confirm = false;
                    if !s.require_busy_free() {
                        return;
                    }
                    s.operation_busy = Some("abort".into());
                    let repo = s.selected.clone().unwrap_or_default();
                    s.shared.call(
                        Action::AbortOp,
                        repo.clone(),
                        "abortOperation",
                        serde_json::json!({"cwd": repo}),
                    );
                }),
        );
    let _ = s;
    comment_modal_frame(
        "abort-dialog",
        if zh { "中止当前操作？" } else { "Abort the current operation?" },
        p,
        vec![
            text(if zh {
                "中止会把仓库恢复到合并/变基/挑拣/还原之前的状态；已经解决的冲突不会保留。"
            } else {
                "Aborting restores the repository to before the operation; resolved conflicts are not kept."
            })
            .font(type_::BODY)
            .color(p.muted)
            .wrap(),
            actions,
        ],
        |s: &mut AppState, _| s.abort_confirm = false,
    )
}

fn stash_drop_modal(s: &AppState, index: u32, p: &Pal, zh: bool) -> El {
    let actions = row().w_full().gap(8.0).justify_end()
        .child(
            btn("stash-drop-cancel", if zh { "取消" } else { "Cancel" }, BtnStyle::Secondary, p)
                .on_press(|s: &mut AppState| s.stash_drop_confirm = None),
        )
        .child(
            btn("stash-drop-confirm", if zh { "删除 stash" } else { "Drop stash" }, BtnStyle::Danger, p)
                .on_press(move |s: &mut AppState| {
                    s.stash_drop_confirm = None;
                    if !s.require_busy_free() {
                        return;
                    }
                    s.operation_busy = Some("stashDrop".into());
                    s.operation_target = Some(index);
                    let repo = s.selected.clone().unwrap_or_default();
                    s.shared.call(
                        Action::StashDrop { auto_flow: false },
                        repo.clone(),
                        "stashDrop",
                        serde_json::json!({"cwd": repo, "index": index}),
                    );
                }),
        );
    let _ = s;
    comment_modal_frame(
        "stash-drop-dialog",
        if zh { "删除 stash？" } else { "Drop stash?" },
        p,
        vec![
            text(if zh {
                format!("将永久删除 stash@{{{index}}}，无法恢复。")
            } else {
                format!("stash@{{{index}}} will be permanently deleted.")
            })
            .font(type_::BODY)
            .color(p.muted)
            .wrap(),
            actions,
        ],
        |s: &mut AppState, _| s.stash_drop_confirm = None,
    )
}

fn conflict_modal(s: &AppState, conflict: &ConflictModal, p: &Pal, zh: bool) -> El {
    let path = conflict.path.clone();
    let info = conflict.info.clone().unwrap_or(Value::Null);
    let ours = vstr(&info, "ours");
    let theirs = vstr(&info, "theirs");
    let base = vstr(&info, "base");
    let has_base = vbool(&info, "hasBase");
    let ours_exists = vbool(&info, "oursExists");
    let theirs_exists = vbool(&info, "theirsExists");
    let branch = vstr(&info, "branch");
    let incoming = vstr(&info, "incoming");

    let mut dialog = col()
        .key("conflict-dialog")
        .role("dialog")
        .label(if zh { "解决冲突" } else { "Resolve conflict" })
        .w(860.0)
        .max_h_full()
        .padding(0.0)
        .gap(0.0)
        .radius(10.0)
        .fill(p.bg)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut AppState, _| s.conflict = None)
        .on_escape(|s: &mut AppState, _| s.conflict = None);

    let head = row().w_full().px(20.0).py(14.0).gap(10.0).center_y().fill(p.panel)
        .child(
            col().grow(1.0).shrink().gap(2.0)
                .child(modal_title(&path, p))
                .child(
                    text(format!(
                        "{}: {}  →  {}",
                        if zh { "分支" } else { "Branch" },
                        if branch.is_empty() { "-" } else { &branch },
                        if incoming.is_empty() { if zh { "远端" } else { "incoming" } } else { &incoming }
                    ))
                    .font(type_::LABEL)
                    .color(p.muted),
                ),
        )
        .child(icon_btn("conflict-close", &X, if zh { "关闭" } else { "Close" }, p)
            .on_press(|s: &mut AppState| s.conflict = None));
    dialog = dialog.child(head).child(hdiv(p));

    let mut body = col().w_full().gap(12.0).padding(20.0);

    if conflict.loading {
        body = body.child(
            row().w_full().padding(24.0).center().gap(8.0)
                .child(ic_spin(&SYNC, 18.0, p.accent))
                .child(text(if zh { "正在读取冲突内容…" } else { "Loading conflict…" }).font(type_::BODY).color(p.muted)),
        );
    } else {
        // Three-way columns
        let mut columns = row().w_full().gap(8.0);
        let side_col = |title: String, exists: bool, content: String, p: &Pal| -> El {
            let display = if !exists {
                if zh { "（这一侧已删除该文件）" } else { "(deleted on this side)" }.to_string()
            } else if content.is_empty() {
                if zh { "（空文件）" } else { "(empty file)" }.to_string()
            } else {
                content
            };
            col()
                .grow(1.0)
                .shrink()
                .gap(4.0)
                .child(text(title).font(type_::LABEL).color(p.muted))
                .child(
                    col().w_full().h(220.0).padding(8.0).radius(6.0).fill(p.bg).border(1.0, p.border)
                        .scroll(ScrollSpec { stick_bottom: false })
                        .child(text(display).font(type_::MONO_CAPTION).color(if exists { p.text } else { p.faint }).wrap()),
                )
        };
        columns = columns
            .child(side_col(format!("{} ({})", if zh { "当前分支" } else { "Ours" }, if branch.is_empty() { "-" } else { &branch }), ours_exists, ours, p))
            .child(side_col(format!("{} ({})", if zh { "远端" } else { "Theirs" }, if incoming.is_empty() { "-" } else { &incoming }), theirs_exists, theirs, p));
        if has_base {
            columns = columns.child(side_col(if zh { "共同祖先 (base)" } else { "Base" }.to_string(), true, base, p));
        }
        body = body.child(columns);

        // Hint + AI actions
        let mut ai_row = row().w_full().gap(8.0).center_y();
        ai_row = ai_row.child(
            text_input_style(&s.conflict_hint, p)
                .key("conflict-hint")
                .label(if zh { "给 AI 的补充说明（可选）" } else { "Optional hint for AI" })
                .placeholder(if zh { "补充说明（可选）" } else { "Optional hint" }, p.faint)
                .grow(1.0)
                .shrink()
                .on_edit(|s: &mut AppState| &mut s.conflict_hint)
                .on_input_change(|s: &mut AppState, _| {
                    if let Some(c) = s.conflict.as_mut() {
                        c.hint = s.conflict_hint.text.clone();
                    }
                }),
        );
        let busy = conflict.busy.is_some() || s.resolve_all_active;
        if busy {
            ai_row = ai_row.child(busy_btn("conflict-ai-suggest", if zh { "AI 思考中…" } else { "AI thinking…" }, p));
        } else {
            let hint = s.conflict_hint.text.trim().to_string();
            let path_for_ai = path.clone();
            ai_row = ai_row.child(
                btn("conflict-ai-suggest", if zh { "AI 合并建议" } else { "AI suggestion" }, BtnStyle::Primary, p)
                    .on_press(move |s: &mut AppState| {
                        let Some(repo) = s.selected.clone() else { return };
                        if let Some(c) = s.conflict.as_mut() {
                            c.busy = Some("suggest".into());
                            c.warning.clear();
                            c.preview = None;
                        }
                        let path = path_for_ai.clone();
                        let h = hint.clone();
                        s.shared.call(
                            Action::AiResolve { path: path.clone(), apply: false, from_all: false, then_push: false },
                            repo.clone(),
                            "aiResolve",
                            serde_json::json!({"cwd": repo, "path": path, "hint": h, "apply": false}),
                        );
                    }),
            );
        }
        let path_for_take_ours = path.clone();
        let path_for_take_theirs = path.clone();
        let path_for_mark = path.clone();
        let path_for_apply = path.clone();
        let busy_now = conflict.busy.is_some() || s.resolve_all_active;
        ai_row = ai_row.child(if busy_now {
            let label = if s.resolve_all_active {
                if zh { "AI 解决中…" } else { "Resolving with AI…" }
            } else if zh {
                "AI 处理中…"
            } else {
                "AI working…"
            };
            busy_btn("conflict-resolve-all", label, p)
        } else {
            btn("conflict-resolve-all", if zh { "AI 解决全部" } else { "Resolve all with AI" }, BtnStyle::Secondary, p)
                .on_press(move |s: &mut AppState| {
                    let paths = s.conflicts();
                    let push = s.finish_flow.push_intent;
                    s.start_resolve_all(paths, push);
                })
        });
        body = body.child(ai_row);

        if !conflict.warning.is_empty() {
            body = body.child(
                text(conflict.warning.clone()).font(type_::LABEL).color(p.warn).wrap(),
            );
        }
        if conflict.preview.is_some() && !conflict.preview_model.is_empty() {
            body = body.child(
                text(format!(
                    "{} {} · {}",
                    if zh { "AI 建议来自" } else { "AI suggestion from" },
                    conflict.preview_model,
                    vstr(conflict.preview.as_ref().unwrap(), "route")
                ))
                .font(type_::LABEL)
                .color(p.faint),
            );
        }

        // Editable merged content
        body = body.child(
            text(if zh {
                "合并结果（AI 建议会填到这里，可直接修改；为空时按工作区文件标记已解决）"
            } else {
                "Merged result (AI fills this in; edit freely. Empty means mark the working-tree file resolved)"
            })
            .font(type_::LABEL)
            .color(p.muted),
        );
        body = body.child(
            text_input_style(&s.conflict_content, p)
                .key("conflict-content")
                .label(if zh { "合并结果" } else { "Merged result" })
                .placeholder(if zh { "在此编辑合并结果，或先获取 AI 建议…" } else { "Edit the merged content, or ask AI first…" }, p.faint)
                .w_full()
                .h(150.0)
                .return_inserts_newline(true)
                .on_edit(|s: &mut AppState| &mut s.conflict_content)
                .on_input_change(|s: &mut AppState, _| {
                    if let Some(c) = s.conflict.as_mut() {
                        c.content_empty = s.conflict_content.text.trim().is_empty();
                        c.content_len = s.conflict_content.text.chars().count();
                    }
                }),
        );

        // Destructive / resolution buttons
        let mut actions = row().w_full().gap(8.0).flex_wrap().center_y();
        if !busy_now {
            actions = actions.child(
                btn("conflict-take-ours", if zh { "采用 当前分支" } else { "Take ours" }, BtnStyle::Secondary, p)
                    .on_press(move |s: &mut AppState| {
                        if let Some(c) = s.conflict.as_mut() {
                            c.busy = Some("take".into());
                        }
                        s.operation_busy = Some("takeSide".into());
                        let repo = s.selected.clone().unwrap_or_default();
                        s.shared.call(
                            Action::TakeSide { path: path_for_take_ours.clone() },
                            repo.clone(),
                            "takeSide",
                            serde_json::json!({"cwd": repo, "path": path_for_take_ours, "side": "ours"}),
                        );
                    }),
            );
            actions = actions.child(
                btn("conflict-take-theirs", if zh { "采用 远端" } else { "Take theirs" }, BtnStyle::Secondary, p)
                    .on_press(move |s: &mut AppState| {
                        if let Some(c) = s.conflict.as_mut() {
                            c.busy = Some("take".into());
                        }
                        s.operation_busy = Some("takeSide".into());
                        let repo = s.selected.clone().unwrap_or_default();
                        s.shared.call(
                            Action::TakeSide { path: path_for_take_theirs.clone() },
                            repo.clone(),
                            "takeSide",
                            serde_json::json!({"cwd": repo, "path": path_for_take_theirs, "side": "theirs"}),
                        );
                    }),
            );
            let is_delete_preview = conflict
                .preview
                .as_ref()
                .map(|v| v.get("delete").and_then(|d| d.as_bool()).unwrap_or(false))
                .unwrap_or(false);
            let content_text = s.conflict_content.text.trim().to_string();
            let apply_label = if content_text.is_empty() && !is_delete_preview {
                if zh { "按工作区文件标记已解决" } else { "Mark working-tree file resolved" }
            } else if is_delete_preview {
                if zh { "应用并删除文件" } else { "Apply and delete file" }
            } else {
                if zh { "应用并暂存" } else { "Apply & stage" }
            };
            let content_for_apply = content_text.clone();
            actions = actions.child(
                btn("conflict-apply", apply_label, BtnStyle::Primary, p)
                    .on_press(move |s: &mut AppState| {
                        if let Some(c) = s.conflict.as_mut() {
                            c.busy = Some("apply".into());
                        }
                        s.operation_busy = Some("applyResolution".into());
                        let repo = s.selected.clone().unwrap_or_default();
                        if is_delete_preview {
                            s.shared.call(
                                Action::ApplyResolution { path: path_for_apply.clone() },
                                repo.clone(),
                                "applyResolution",
                                serde_json::json!({"cwd": repo, "path": path_for_apply, "delete": true}),
                            );
                        } else if content_for_apply.is_empty() {
                            s.shared.call(
                                Action::MarkResolved { path: path_for_apply.clone() },
                                repo.clone(),
                                "markResolved",
                                serde_json::json!({"cwd": repo, "path": path_for_apply}),
                            );
                        } else {
                            s.shared.call(
                                Action::ApplyResolution { path: path_for_apply.clone() },
                                repo.clone(),
                                "applyResolution",
                                serde_json::json!({"cwd": repo, "path": path_for_apply, "content": content_for_apply}),
                            );
                        }
                    }),
            );
            actions = actions.child(
                btn("conflict-mark", if zh { "不应用内容，按工作区文件标记" } else { "Mark working-tree file resolved" }, BtnStyle::Ghost, p)
                    .on_press(move |s: &mut AppState| {
                        if let Some(c) = s.conflict.as_mut() {
                            c.busy = Some("apply".into());
                        }
                        s.operation_busy = Some("markResolved".into());
                        let repo = s.selected.clone().unwrap_or_default();
                        s.shared.call(
                            Action::MarkResolved { path: path_for_mark.clone() },
                            repo.clone(),
                            "markResolved",
                            serde_json::json!({"cwd": repo, "path": path_for_mark}),
                        );
                    }),
            );
        } else {
            actions = actions.child(busy_btn("conflict-busy", if zh { "处理中…" } else { "Working…" }, p));
        }
        body = body.child(actions);
        body = body.child(
            text(if zh {
                "AI 建议只做预览，不会自动写入；只有你点击「应用并暂存」或采取一侧后才修改仓库。"
            } else {
                "AI suggestions are previews only; nothing is written until you apply or take a side."
            })
            .font(type_::LABEL)
            .color(p.faint)
            .wrap(),
        );
    }

    dialog = dialog.child(
        col().w_full().max_h(640.0).scroll(ScrollSpec { stick_bottom: false }).child(body),
    );
    modal_backdrop("modal-conflict", p, dialog)
}
