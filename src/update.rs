//! Lightweight in-app updater backed by GitHub Releases.
//!
//! No third-party dependencies: release metadata and the platform archive are fetched
//! with the system `curl`, and on macOS the `.app` bundle is swapped in place after the
//! current process exits so the next launch runs the new version.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

pub const REPO: &str = "wdxtub/wdx-git-gui";
pub const RELEASES_URL: &str = "https://github.com/wdxtub/wdx-git-gui/releases";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
    pub asset_url: Option<String>,
    pub asset_name: String,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Installing(UpdateInfo),
    Failed(String),
}

impl UpdateInfo {
    pub fn to_value(&self) -> Value {
        json!({
            "version": self.version,
            "url": self.url,
            "assetUrl": self.asset_url,
            "assetName": self.asset_name,
            "notes": self.notes,
        })
    }

    pub fn from_value(v: &Value) -> Self {
        Self {
            version: v.get("version").and_then(Value::as_str).unwrap_or("").to_string(),
            url: v.get("url").and_then(Value::as_str).unwrap_or(RELEASES_URL).to_string(),
            asset_url: v.get("assetUrl").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
            asset_name: v.get("assetName").and_then(Value::as_str).unwrap_or("").to_string(),
            notes: v.get("notes").and_then(Value::as_str).unwrap_or("").to_string(),
        }
    }

    /// True when the asset can be installed automatically on this platform.
    pub fn can_auto_install(&self) -> bool {
        cfg!(target_os = "macos") && self.asset_url.is_some()
    }
}

/// Snapshots, headless runs and CI must never hit the network from `poll`.
pub fn headless() -> bool {
    if std::env::var_os("WDX_NO_UPDATE_CHECK").is_some() {
        return true;
    }
    let is_headless_flag = |a: &str| {
        matches!(a, "--snap" | "--plan" | "--script" | "--playground" | "--tree" | "--video" | "--out" | "--list-scenes")
    };
    std::env::args().any(|a| is_headless_flag(&a)) || rune::extra_args().iter().any(|a| is_headless_flag(a))
}

pub fn asset_matches_platform(name: &str) -> bool {
    let lower = name.to_lowercase();
    if cfg!(target_os = "macos") {
        lower.ends_with(".zip") && (lower.contains("mac") || lower.contains("darwin") || lower.contains("osx"))
    } else if cfg!(target_os = "windows") {
        lower.ends_with(".exe") || lower.ends_with(".msi") || lower.ends_with(".zip")
    } else {
        lower.ends_with(".appimage") || lower.ends_with(".tar.gz") || lower.ends_with(".deb")
    }
}

fn curl(args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("curl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("无法运行 curl: {e}"))
}

/// Compare dotted numeric versions (`v0.2.0` > `0.1.3`).
pub fn is_newer(latest: &str, current: &str) -> bool {
    fn parts(v: &str) -> Vec<u64> {
        v.trim_start_matches('v')
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    }
    let a = parts(latest);
    let b = parts(current);
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

/// Query the latest GitHub release and return the selected platform asset, if any.
pub fn latest() -> Result<UpdateInfo, String> {
    let api = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let out = curl(&[
        "-fsSL",
        "--max-time",
        "20",
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        "X-GitHub-Api-Version: 2022-11-28",
        "-A",
        "WDX-Git-Updater",
        &api,
    ])?;
    if !out.status.success() {
        return Err(format!(
            "检查更新失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let body: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("解析发布信息失败：{e}"))?;
    let tag = body.get("tag_name").and_then(Value::as_str).unwrap_or("").trim();
    if tag.is_empty() {
        return Err("发布信息缺少版本号".into());
    }
    let version = tag.trim_start_matches('v').to_string();
    let url = body
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or(RELEASES_URL)
        .to_string();
    let notes = body.get("body").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let assets = body.get("assets").and_then(Value::as_array).cloned().unwrap_or_default();
    let chosen = assets.iter().find_map(|asset| {
        let name = asset.get("name").and_then(Value::as_str)?;
        if !asset_matches_platform(name) {
            return None;
        }
        let dl = asset
            .get("browser_download_url")
            .and_then(Value::as_str)
            .or_else(|| asset.get("url").and_then(Value::as_str))?;
        Some((name.to_string(), dl.to_string()))
    });
    let (asset_name, asset_url) = match chosen {
        Some((n, u)) => (n, Some(u)),
        None => (String::new(), None),
    };
    Ok(UpdateInfo { version, url, asset_url, asset_name, notes })
}

/// Replace the running macOS `.app` bundle with the downloaded release after this
/// process exits. The caller is responsible for quitting the app right after this returns.
pub fn install(info: &UpdateInfo) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("当前平台请打开发布页面手动安装更新".into());
    }
    let asset_url = info
        .asset_url
        .clone()
        .ok_or_else(|| "该版本没有提供适用于 macOS 的自动安装包".to_string())?;
    let exe = std::env::current_exe().map_err(|e| format!("无法定位当前应用：{e}"))?;
    let app = exe
        .ancestors()
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
        .map(Path::to_path_buf)
        .ok_or_else(|| "自动安装仅支持从已安装的 macOS 应用运行，请打开发布页面手动下载".to_string())?;

    let tmp = std::env::temp_dir().join(format!("wdx-git-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("无法创建临时目录：{e}"))?;
    let zip = tmp.join("update.zip");
    let zip_arg = zip.to_string_lossy().to_string();
    let out = curl(&["-fL", "--max-time", "300", "-A", "WDX-Git-Updater", "-o", &zip_arg, &asset_url])?;
    if !out.status.success() {
        return Err(format!("下载更新失败：{}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let extract = tmp.join("extract");
    let status = Command::new("ditto")
        .args(["-x", "-k"])
        .arg(&zip)
        .arg(&extract)
        .status()
        .map_err(|e| format!("无法解压更新：{e}"))?;
    if !status.success() {
        return Err("解压更新包失败".into());
    }
    let new_app = find_app(&extract).ok_or_else(|| "更新包中没有找到应用".to_string())?;
    let script = tmp.join("apply-update.sh");
    let body = apply_script(
        std::process::id(),
        &shell_escape(&app.to_string_lossy()),
        &shell_escape(&new_app.to_string_lossy()),
    );
    std::fs::write(&script, body).map_err(|e| format!("无法写入更新脚本：{e}"))?;
    Command::new("sh")
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("无法启动更新程序：{e}"))?;
    Ok(())
}

/// Shell script that closes every running copy of the app, swaps the bundle in
/// place (retrying while the old files are still busy) and relaunches it.
fn apply_script(pid: u32, app: &str, new_app: &str) -> String {
    format!(
        r##"#!/bin/sh
APP="{app}"
NEW="{new_app}"
# Wait for the instance that started the update to exit cleanly first.
i=0
while kill -0 {pid} 2>/dev/null; do
  i=$((i + 1))
  [ $i -ge 50 ] && break
  sleep 0.2
done
# Close any other running copy of WDX Git before replacing it.
pkill -f "$APP/Contents/MacOS/" 2>/dev/null || true
i=0
while pgrep -f "$APP/Contents/MacOS/" >/dev/null 2>&1; do
  i=$((i + 1))
  if [ $i -ge 15 ]; then
    pkill -9 -f "$APP/Contents/MacOS/" 2>/dev/null || true
  fi
  [ $i -ge 40 ] && break
  sleep 0.2
done
rm -rf "$APP"
ok=0
for n in 1 2 3 4 5 6; do
  if ditto "$NEW" "$APP"; then ok=1; break; fi
  sleep 0.5
done
[ "$ok" = "1" ] || exit 1
xattr -dr com.apple.quarantine "$APP" 2>/dev/null || true
codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true
open "$APP"
"##
    )
}

fn find_app(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(path);
        }
        if path.is_dir() {
            if let Some(found) = find_app(&path) {
                return Some(found);
            }
        }
    }
    None
}

fn shell_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison_handles_prefix_and_lengths() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
    }

    #[test]
    fn apply_script_closes_running_app_replaces_and_reopens() {
        let script = apply_script(4242, "/Applications/WDX Git.app", "/tmp/new/WDX Git.app");
        assert!(script.contains("kill -0 4242"));
        assert!(script.contains("pkill -f \"$APP/Contents/MacOS/\""));
        assert!(script.contains("rm -rf \"$APP\""));
        assert!(script.contains("ditto \"$NEW\" \"$APP\""));
        assert!(script.contains("open \"$APP\""));
        // The relaunch happens after the replacement, never before.
        let replace = script.find("ditto").unwrap();
        let open = script.rfind("open \"$APP\"").unwrap();
        assert!(replace < open);
    }

    #[test]
    fn info_roundtrips_through_json() {
        let info = UpdateInfo {
            version: "0.2.0".into(),
            url: "https://example.test/release".into(),
            asset_url: Some("https://example.test/a.zip".into()),
            asset_name: "WDX-Git-macos.zip".into(),
            notes: "- faster".into(),
        };
        assert_eq!(UpdateInfo::from_value(&info.to_value()), info);
    }
}
