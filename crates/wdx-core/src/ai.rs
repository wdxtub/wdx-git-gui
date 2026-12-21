//! AI helpers: provider adapters, commit-message drafting and conflict resolution.
//!
//! The prompts, validation, retry and fallback logic are ported from the DSH
//! plugin. Providers are pluggable: OpenAI-compatible / Anthropic HTTP APIs or a
//! locally installed agent CLI (claude, codex, opencode, gemini).

use crate::config::AiSettings;
use crate::git::{brief, GitError, RunOptions, RunResult};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const COMMIT_DIFF_LIMIT: usize = 30000;
pub const MAX_UNTRACKED_FILES: usize = 5;
pub const MAX_UNTRACKED_BYTES: usize = 24000;
pub const MAX_COMMIT_RETRIES: usize = 3;
pub const COMMIT_OUTPUT_TOKENS: u32 = 1600;
pub const COMMIT_THINKING_TOKENS: u32 = 6000;
pub const COMMIT_TOKEN_CEILING: u32 = 16384;
pub const CONTEXT_SAFETY_TOKENS: u32 = 1024;
pub const BODY_REQUIRED_CHANGED_LINES: usize = 5;
pub const MIN_BODY_CHARS: usize = 60;
pub const MIN_BODY_UNIT_CHARS: usize = 6;

pub const TRUNCATED_WARNING: &str = "模型输出被截断（思考占用了大部分预算），正文可能不完整";
pub const TRUNCATION_HINT: &str = "可降低思考等级或换更快的模型";

pub const COMMIT_SYSTEM_PROMPT: &str = r#"You are a senior engineer writing a Git commit message for this repository.
Return only the commit message: no explanation, quotes, code fences, headings or labels.

Aim for the information density of a good pull request summary: more than a one-line shorthand, never an essay.
- Line 1 is the subject: imperative, specific, at most 72 characters, no trailing period.
- Use Conventional Commits "<type>(<scope>): <subject>" when the recent commits use them; otherwise match the repository's plain style.
- Then one blank line, then a short body: one sentence stating the problem or motivation, followed by 2-4 bullet points naming the concrete changes. Cover interface changes (commands, flags, config keys, exports, protocols, persisted formats) and behavior changes (defaults, output, timing, UI flows) that the diff actually makes.
- If the diff adds or changes tests, add one bullet saying what they cover. Never claim that tests were run.
- Ground every sentence in the provided diff and use real file, function or command names. Never claim tests, issues, files or effects that are not visible, and avoid filler such as "update code", "improve logic" or "various fixes".
- Omit the body only for a genuinely trivial change with no behavioral effect.

Follow the repository's recent commit language: recent subjects in Chinese mean a Chinese message; otherwise English.

Shape (illustrative; do not reuse its content or wording):
refactor(auth): reject expired sessions before the handler runs

Expired sessions reached the handler and failed with a confusing 500.

- Check expiry in the auth middleware and return 401 with a clear message.
- Drop the duplicate expiry check from the handler.
- Extend the session tests with an expired-cookie case."#;

pub const CONFLICT_SYSTEM_PROMPT: &str = r#"You merge two versions of one file during a Git merge.
Output ONLY the complete merged file content. No explanation, no markdown fences, no conflict markers.
Keep the valuable changes from both sides, preserve the project style, and choose the higher version when both modify a version number.
If a side deleted the file, its content is explicitly marked as deleted; decide whether deleting the file is the correct resolution.
If deleting the file is correct, output exactly one line: <<<DELETE_FILE>>>
When unsure, produce a coherent file rather than concatenating both versions."#;

pub const CONFLICT_HUNK_SYSTEM_PROMPT: &str = r#"You resolve one conflict region of a file during a Git merge.
Output ONLY the replacement lines for this region. No explanation, quotes, code fences or conflict markers.
Keep the valuable changes from both sides, preserve indentation and the surrounding style, and do not duplicate lines that both sides share.
Do not invent code that neither side contains; keep the surrounding context intact.
If the correct resolution removes the whole region, output exactly one line: <<<EMPTY_REGION>>>"#;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AiSelection {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub output_cap: Option<u32>,
    #[serde(default)]
    pub context_window: Option<u32>,
}

impl AiSelection {
    pub fn new(provider: &str, model: &str, effort: Option<String>) -> Self {
        Self {
            provider: provider.to_string(),
            model: model.to_string(),
            reasoning_effort: effort,
            label: if model.is_empty() || model == "default" {
                provider.to_string()
            } else {
                format!("{provider}/{model}")
            },
            efforts: Vec::new(),
            output_cap: None,
            context_window: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Completion {
    pub text: String,
    pub truncated: bool,
}

pub fn estimate_tokens(text: &str) -> u32 {
    if text.is_empty() {
        return 0;
    }
    let mut cjk = 0u32;
    let mut total = 0u32;
    for ch in text.chars() {
        total += 1;
        let code = ch as u32;
        if (0x2e80..=0x9fff).contains(&code)
            || (0x3040..=0x30ff).contains(&code)
            || (0xac00..=0xd7af).contains(&code)
        {
            cjk += 1;
        }
    }
    cjk + (total - cjk).div_ceil(3)
}

pub fn off_effort(id: &str) -> bool {
    let re = Regex::new(r"^(none|off|disabled|no[-_]?reasoning)$").unwrap();
    re.is_match(id)
}

pub fn thinking_allowance(effort: Option<&str>) -> u32 {
    match effort {
        None => 0,
        Some(id) if off_effort(id) => 0,
        Some("minimal") => 4000,
        Some("low") => 6000,
        Some("medium") => 10000,
        Some("high") | Some("xhigh") | Some("max") => 16000,
        Some(_) => COMMIT_THINKING_TOKENS,
    }
}

pub fn choose_low_effort(efforts: &[String]) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    if efforts.iter().any(|e| e == "low") {
        return Some("low".into());
    }
    efforts.iter().find(|e| off_effort(e)).cloned()
}

#[derive(Debug, Clone)]
pub struct TokenPlan {
    pub max_tokens: u32,
    pub ceiling: u32,
}

pub fn plan_output_tokens(
    effort: Option<&str>,
    output_cap: Option<u32>,
    context_window: Option<u32>,
    input: &str,
    wanted: u32,
    ceiling_override: Option<u32>,
) -> TokenPlan {
    let target = wanted.max(256) + thinking_allowance(effort);
    let mut ceiling = ceiling_override.unwrap_or(COMMIT_TOKEN_CEILING);
    if let Some(cap) = output_cap.filter(|c| *c > 0) {
        ceiling = ceiling.min(cap);
    }
    if let Some(window) = context_window.filter(|c| *c > 0) {
        let used = estimate_tokens(input) + CONTEXT_SAFETY_TOKENS;
        let room = window.saturating_sub(used).max(256);
        ceiling = ceiling.min(room);
    }
    ceiling = ceiling.max(256);
    TokenPlan { max_tokens: target.min(ceiling).max(256), ceiling }
}

fn requires_reasoning_effort(model: &str) -> bool {
    let m = model.to_lowercase();
    m.starts_with("o1")
        || m.starts_with("o3")
        || m.starts_with("o4")
        || m.starts_with("gpt-5")
        || m.contains("reasoner")
        || m.contains("-r1")
        || m.contains("thinking")
}

/// Resolve the active AI provider and model from settings (+ explicit override).
pub fn resolve_selection(
    settings: &AiSettings,
    explicit_provider: Option<&str>,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
    effort_preference: &str,
) -> Result<(AiSelection, String), GitError> {
    let mut provider = explicit_provider
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| settings.provider.clone());
    if provider.is_empty() {
        provider = "openai".into();
    }
    let mut model = explicit_model
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if provider == settings.provider {
                settings.selected_model()
            } else {
                match provider.as_str() {
                    "openai" => settings.openai_model.clone(),
                    "anthropic" => settings.anthropic_model.clone(),
                    "magpie" => settings.selected_model(),
                    _ if provider.starts_with("custom:") => settings.model_for(&provider),
                    _ => "default".into(),
                }
            }
        });
    if model.is_empty() {
        return Err(GitError::new(
            "ai-unavailable",
            "没有可用的模型：请先在设置里选择 AI 提供商和模型",
        ));
    }
    let cli = matches!(provider.as_str(), "claude" | "codex" | "opencode" | "gemini");
    if !cli {
        let is_custom = provider == "custom" || provider.starts_with("custom:");
        if !is_custom && !matches!(provider.as_str(), "openai" | "anthropic" | "magpie") {
            return Err(GitError::new("ai-unavailable", format!("未知的 AI 提供商：{provider}")));
        }
        let label = settings
            .custom_provider(&provider)
            .map(|p| p.display_name())
            .unwrap_or_else(|| provider.clone());
        if settings.api_key_for(&provider).trim().is_empty() {
            let message = if provider == "magpie" {
                "未检测到本机的 Magpie / OpenCode / Pi 配置，请在设置里选择其它模型来源".to_string()
            } else {
                format!("{label} 还没有配置 API Key，请在设置里填写")
            };
            return Err(GitError::new("ai-unavailable", message));
        }
        if settings.base_url_for(&provider).trim().is_empty() {
            return Err(GitError::new(
                "ai-unavailable",
                format!("{label} 还没有配置 Base URL"),
            ));
        }
    }
    let efforts: Vec<String> = if cli {
        vec![]
    } else {
        vec!["low".into(), "none".into(), "high".into()]
    };
    let pref = if effort_preference.trim().is_empty() { "auto" } else { effort_preference.trim() };
    let mut effort: Option<String> = if let Some(explicit) = explicit_effort.filter(|s| !s.trim().is_empty()) {
        if explicit == "auto" {
            if cli {
                None
            } else if requires_reasoning_effort(&model) {
                Some("low".into())
            } else {
                None
            }
        } else if explicit == "default" {
            None
        } else {
            Some(explicit.to_string())
        }
    } else if pref == "auto" {
        if cli {
            None
        } else if requires_reasoning_effort(&model) {
            Some("low".into())
        } else {
            None
        }
    } else if pref == "default" {
        None
    } else if cli {
        None
    } else {
        Some(pref.to_string())
    };
    if effort.as_deref() == Some("default") {
        effort = None;
    }
    // A CLI always uses a synthetic model id.
    if cli {
        model = if model.is_empty() { "default".into() } else { model };
    }
    let mut selection = AiSelection::new(&provider, &model, effort);
    selection.efforts = efforts;
    Ok((selection, String::new()))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelGroup {
    pub id: String,
    pub name: String,
    pub models: Vec<ModelEntry>,
}

pub fn cli_binary(provider: &str) -> Option<&'static str> {
    match provider {
        "claude" => Some("claude"),
        "codex" => Some("codex"),
        "opencode" => Some("opencode"),
        "gemini" => Some("gemini"),
        _ => None,
    }
}

pub fn binary_on_path(name: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                if dir.join(format!("{name}.{ext}")).is_file() {
                    return true;
                }
            }
        }
    }
    false
}

/// Fetch the model catalogue for the settings UI. Never fails outright: errors
/// are reported in `failures`.
pub fn read_model_catalog(settings: &AiSettings, force: bool) -> Value {
    let mut groups: Vec<Value> = Vec::new();
    let mut failures: Vec<Value> = Vec::new();

    if settings.custom_providers.is_empty() {
        // OpenAI-compatible
        {
            let mut entries: Vec<Value> = Vec::new();
            let key = settings.api_key_for("openai");
            let base = settings.base_url_for("openai").trim_end_matches('/').to_string();
            if !key.trim().is_empty() && !base.is_empty() {
                match ureq::get(&format!("{base}/models"))
                    .set("Authorization", &format!("Bearer {key}"))
                    .timeout(Duration::from_secs(15))
                    .call()
                {
                    Ok(response) => match response.into_json::<Value>() {
                        Ok(value) => {
                            if let Some(data) = value.get("data").and_then(|d| d.as_array()) {
                                for item in data {
                                    if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                                        entries.push(json!({"id": id, "name": id}));
                                    }
                                }
                            }
                        }
                        Err(error) => failures.push(json!({
                            "id": "openai", "name": "OpenAI 兼容", "message": brief(&error.to_string(), 400)
                        })),
                    },
                    Err(error) => failures.push(json!({
                        "id": "openai", "name": "OpenAI 兼容", "message": brief(&error.to_string(), 400)
                    })),
                }
            }
            if entries.is_empty() && !settings.openai_model.trim().is_empty() {
                entries.push(json!({"id": settings.openai_model, "name": settings.openai_model}));
            }
            if !entries.is_empty() {
                groups.push(json!({"id": "openai", "name": "OpenAI 兼容", "models": entries}));
            }
        }

        // Anthropic
        {
            let mut entries: Vec<Value> = Vec::new();
            let key = settings.api_key_for("anthropic");
            let base = settings.base_url_for("anthropic").trim_end_matches('/').to_string();
            if !key.trim().is_empty() && !base.is_empty() {
                match ureq::get(&format!("{base}/v1/models"))
                    .set("x-api-key", &key)
                    .set("anthropic-version", "2023-06-01")
                    .timeout(Duration::from_secs(15))
                    .call()
                {
                    Ok(response) => match response.into_json::<Value>() {
                        Ok(value) => {
                            if let Some(data) = value.get("data").and_then(|d| d.as_array()) {
                                for item in data {
                                    if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                                        let name = item
                                            .get("display_name")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or(id);
                                        entries.push(json!({"id": id, "name": name}));
                                    }
                                }
                            }
                        }
                        Err(error) => failures.push(json!({
                            "id": "anthropic", "name": "Anthropic", "message": brief(&error.to_string(), 400)
                        })),
                    },
                    Err(error) => failures.push(json!({
                        "id": "anthropic", "name": "Anthropic", "message": brief(&error.to_string(), 400)
                    })),
                }
            }
            if entries.is_empty() && !settings.anthropic_model.trim().is_empty() {
                entries.push(json!({"id": settings.anthropic_model, "name": settings.anthropic_model}));
            }
            if !entries.is_empty() {
                groups.push(json!({"id": "anthropic", "name": "Anthropic", "models": entries}));
            }
        }

    } else {
        // Multi-provider custom endpoints: each one in its configured protocol.
        for cp in &settings.custom_providers {
            let mut entries: Vec<Value> = Vec::new();
            let name = cp.display_name();
            let base = cp.base_url.trim_end_matches('/').to_string();
            let key = cp.api_key.trim();
            if !key.is_empty() && !base.is_empty() {
                let (url, request) = if cp.is_anthropic() {
                    (
                        format!("{base}/v1/models"),
                        ureq::get(&format!("{base}/v1/models"))
                            .set("x-api-key", key)
                            .set("anthropic-version", "2023-06-01"),
                    )
                } else {
                    (
                        format!("{base}/models"),
                        ureq::get(&format!("{base}/models"))
                            .set("Authorization", &format!("Bearer {key}")),
                    )
                };
                let _ = url;
                match request.timeout(Duration::from_secs(15)).call() {
                    Ok(response) => match response.into_json::<Value>() {
                        Ok(value) => {
                            if let Some(data) = value.get("data").and_then(|d| d.as_array()) {
                                for item in data {
                                    if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                                        let label = item.get("display_name").and_then(|v| v.as_str()).unwrap_or(id);
                                        entries.push(json!({"id": id, "name": label}));
                                    }
                                }
                            }
                        }
                        Err(error) => failures.push(json!({
                            "id": format!("custom:{}", cp.id), "name": name, "message": brief(&error.to_string(), 400)
                        })),
                    },
                    Err(error) => failures.push(json!({
                        "id": format!("custom:{}", cp.id), "name": name, "message": brief(&error.to_string(), 400)
                    })),
                }
            }
            if entries.is_empty() && !cp.model.trim().is_empty() {
                entries.push(json!({"id": cp.model, "name": cp.model}));
            }
            if !entries.is_empty() {
                groups.push(json!({"id": format!("custom:{}", cp.id), "name": name, "models": entries}));
            }
        }
    }

    // Magpie / OpenCode / Pi discovered from the local machine.
    if let Some(ext) = crate::config::external_ai() {
        let mut entries: Vec<Value> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let base = ext.base_url.trim_end_matches('/').to_string();
        if !base.is_empty() {
            let mut request = ureq::get(&format!("{base}/models")).timeout(Duration::from_secs(4));
            if !ext.api_key.trim().is_empty() {
                request = request.set("Authorization", &format!("Bearer {}", ext.api_key));
            }
            if let Ok(response) = request.call() {
                if let Ok(value) = response.into_json::<Value>() {
                    if let Some(data) = value.get("data").and_then(|d| d.as_array()) {
                        for item in data {
                            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                                if seen.insert(id.to_string()) {
                                    entries.push(json!({"id": id, "name": id}));
                                }
                            }
                        }
                    }
                }
            }
        }
        for (id, name) in &ext.models {
            if seen.insert(id.clone()) {
                entries.push(json!({"id": id, "name": if name.trim().is_empty() { id.as_str() } else { name.as_str() }}));
            }
        }
        if !ext.model.trim().is_empty() && seen.insert(ext.model.clone()) {
            entries.insert(0, json!({"id": ext.model, "name": ext.model}));
        }
        if !entries.is_empty() {
            groups.push(json!({"id": "magpie", "name": "Magpie / OpenCode / Pi", "models": entries, "source": ext.source}));
        }
    }

    let selected_provider = settings.provider.clone();
    let selected_model = settings.selected_model();
    let default = groups
        .iter()
        .find(|g| g.get("id").and_then(|v| v.as_str()) == Some(selected_provider.as_str()))
        .and_then(|g| {
            g.get("models")
                .and_then(|m| m.as_array())
                .and_then(|arr| arr.iter().find(|m| m.get("id").and_then(|v| v.as_str()) == Some(selected_model.as_str())))
                .map(|model| {
                    let efforts = model
                        .get("reasoning")
                        .and_then(|r| r.get("efforts"))
                        .and_then(|e| e.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| item.get("id").and_then(|v| v.as_str()))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let effort = choose_low_effort(&efforts.iter().map(|s| s.to_string()).collect::<Vec<_>>());
                    json!({
                        "provider": selected_provider,
                        "model": selected_model,
                        "reasoningEffort": effort,
                        "label": if selected_model == "default" { selected_provider.clone() } else { format!("{selected_provider}/{selected_model}") },
                        "modelName": model.get("name").and_then(|v| v.as_str()).unwrap_or(&selected_model),
                        "efforts": efforts,
                    })
                })
        });

    json!({
        "groups": groups,
        "failures": failures,
        "unavailable": groups.is_empty(),
        "default": default,
        "force": force,
    })
}

// ---------------------------------------------------------------------------
// HTTP and CLI providers
// ---------------------------------------------------------------------------

fn http_error(context: &str, error: ureq::Error) -> GitError {
    let message = match error {
        ureq::Error::Status(code, response) => {
            let text = response.into_string().unwrap_or_default();
            format!("{context}：HTTP {code} {}", brief(&text, 500))
        }
        ureq::Error::Transport(transport) => format!("{context}：{transport}"),
    };
    GitError::new("ai-unavailable", brief(&message, 800))
}

pub struct CompletionRequest<'a> {
    pub selection: &'a AiSelection,
    pub system: &'a str,
    pub user: &'a str,
    pub max_tokens: u32,
    pub temperature: f32,
    pub settings: &'a AiSettings,
    pub cwd: Option<&'a str>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub timeout_ms: u64,
}

pub fn complete(request: &CompletionRequest<'_>) -> Result<Completion, GitError> {
    let provider = request.selection.provider.as_str();
    if matches!(provider, "claude" | "codex" | "opencode" | "gemini") {
        return complete_cli(request, provider);
    }
    // Custom providers execute in their configured protocol family.
    let protocol = request.settings.protocol_for(provider);
    match protocol.as_str() {
        "openai" | "magpie" => complete_openai(request),
        "anthropic" => complete_anthropic(request),
        other => Err(GitError::new("ai-unavailable", format!("未知的 AI 提供商：{other}"))),
    }
}

fn complete_openai(request: &CompletionRequest<'_>) -> Result<Completion, GitError> {
    let provider = request.selection.provider.as_str();
    let key = request.settings.api_key_for(provider);
    let base = request.settings.base_url_for(provider).trim_end_matches('/').to_string();
    if key.trim().is_empty() {
        return Err(GitError::new("ai-unavailable", "OpenAI 兼容接口还没有配置 API Key"));
    }
    if base.is_empty() {
        return Err(GitError::new("ai-unavailable", "OpenAI 兼容接口还没有配置 Base URL"));
    }
    let mut body = json!({
        "model": request.selection.model,
        "messages": [
            {"role": "system", "content": request.system},
            {"role": "user", "content": request.user}
        ],
        "max_tokens": request.max_tokens,
        "temperature": request.temperature,
        "stream": false
    });
    if let Some(effort) = request.selection.reasoning_effort.as_deref() {
        if !effort.is_empty() && effort != "default" {
            let value = if off_effort(effort) { "none" } else { effort };
            body["reasoning_effort"] = json!(value);
        }
    }
    let response = ureq::post(&format!("{base}/chat/completions"))
        .set("Authorization", &format!("Bearer {key}"))
        .set("Content-Type", "application/json")
        .timeout(Duration::from_millis(request.timeout_ms.max(1000)))
        .send_json(body)
        .map_err(|e| http_error("模型生成失败", e))?;
    let value: Value = response
        .into_json()
        .map_err(|e| GitError::new("ai-unavailable", format!("模型响应无法解析：{}", brief(&e.to_string(), 400))))?;
    let choice = value
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| GitError::new("ai-unavailable", format!("模型响应缺少 choices：{}", brief(&value.to_string(), 400))))?;
    let finish = choice.get("finish_reason").and_then(|v| v.as_str()).unwrap_or("");
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let content = match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    };
    if content.trim().is_empty() && finish == "length" {
        return Ok(Completion { text: content, truncated: true });
    }
    Ok(Completion {
        text: content,
        truncated: matches!(finish, "length" | "max_tokens"),
    })
}

fn complete_anthropic(request: &CompletionRequest<'_>) -> Result<Completion, GitError> {
    let provider = request.selection.provider.as_str();
    let key = request.settings.api_key_for(provider);
    let base = request.settings.base_url_for(provider).trim_end_matches('/').to_string();
    if key.trim().is_empty() {
        return Err(GitError::new("ai-unavailable", "Anthropic 还没有配置 API Key"));
    }
    let mut body = json!({
        "model": request.selection.model,
        "max_tokens": request.max_tokens,
        "temperature": request.temperature,
        "system": request.system,
        "messages": [{"role": "user", "content": request.user}]
    });
    if let Some(budget) = thinking_budget(request.selection.reasoning_effort.as_deref()) {
        body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
        body["max_tokens"] = json!(request.max_tokens.max(budget + 1024));
        body.as_object_mut().map(|o| o.remove("temperature"));
    }
    let response = ureq::post(&format!("{base}/v1/messages"))
        .set("x-api-key", &key)
        .set("anthropic-version", "2023-06-01")
        .set("content-type", "application/json")
        .timeout(Duration::from_millis(request.timeout_ms.max(1000)))
        .send_json(body)
        .map_err(|e| http_error("模型生成失败", e))?;
    let value: Value = response
        .into_json()
        .map_err(|e| GitError::new("ai-unavailable", format!("模型响应无法解析：{}", brief(&e.to_string(), 400))))?;
    let stop = value.get("stop_reason").and_then(|v| v.as_str()).unwrap_or("");
    let text = value
        .get("content")
        .and_then(|c| c.as_array())
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    Ok(Completion { text, truncated: stop == "max_tokens" })
}

fn thinking_budget(effort: Option<&str>) -> Option<u32> {
    match effort {
        None => None,
        Some(id) if id == "default" || off_effort(id) => None,
        Some("low") => Some(1024),
        Some("medium") => Some(4096),
        Some("high") | Some("max") | Some("xhigh") => Some(8192),
        Some(_) => None,
    }
}

fn run_cli_command(
    program: &str,
    args: &[String],
    stdin_text: Option<&str>,
    cwd: Option<&str>,
    timeout_ms: u64,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(Option<i32>, String, String), GitError> {
    let mut command = Command::new(program);
    command.args(args);
    if let Some(dir) = cwd {
        if Path::new(dir).is_dir() {
            command.current_dir(dir);
        }
    }
    command.stdin(if stdin_text.is_some() { Stdio::piped() } else { Stdio::null() });
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| GitError::new("ai-unavailable", format!("无法启动 {program}：{e}")))?;
    if let Some(text) = stdin_text {
        if let Some(mut stdin) = child.stdin.take() {
            let data = text.as_bytes().to_vec();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&data);
            });
        }
    }
    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = out_pipe {
            use std::io::Read;
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).to_string()
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = err_pipe {
            use std::io::Read;
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).to_string()
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                let cancelled = cancel
                    .as_ref()
                    .map(|c| c.load(std::sync::atomic::Ordering::SeqCst))
                    .unwrap_or(false);
                if cancelled || started.elapsed() > Duration::from_millis(timeout_ms.max(1000)) {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break None,
        }
    };
    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    if status.is_none() {
        return Err(GitError::new("ai-unavailable", format!("{program} 超时或被取消")));
    }
    Ok((status.and_then(|s| s.code()), stdout, stderr))
}

fn complete_cli(request: &CompletionRequest<'_>, provider: &str) -> Result<Completion, GitError> {
    let binary = cli_binary(provider).ok_or_else(|| GitError::new("ai-unavailable", "未知的 CLI"))?;
    if !binary_on_path(binary) {
        return Err(GitError::new(
            "ai-unavailable",
            format!("没有找到本机 CLI：{binary}（请先安装并在终端登录）"),
        ));
    }
    let prompt = format!("{}\n\n{}", request.system, request.user);
    let (args, stdin): (Vec<String>, Option<String>) = match provider {
        "claude" => (vec!["-p".into(), "--output-format".into(), "text".into()], Some(prompt)),
        "codex" => (vec!["exec".into(), "--skip-git-repo-check".into(), "-".into()], Some(prompt)),
        "opencode" => (vec!["run".into(), prompt.clone()], None),
        "gemini" => (vec!["-p".into(), prompt.clone()], None),
        _ => (vec![], None),
    };
    let (code, stdout, stderr) = run_cli_command(
        binary,
        &args,
        stdin.as_deref(),
        request.cwd,
        request.timeout_ms.max(30_000),
        request.cancel.clone(),
    )?;
    if code != Some(0) {
        let detail = [stderr.trim(), stdout.trim()]
            .iter()
            .filter(|v| !v.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(GitError::new(
            "ai-unavailable",
            format!("{binary} 生成失败：{}", brief(&detail, 600)),
        ));
    }
    let text = stdout.trim().to_string();
    if text.is_empty() {
        return Err(GitError::new("ai-unavailable", format!("{binary} 没有返回内容")));
    }
    let lower = stderr.to_lowercase();
    let truncated = lower.contains("max_tokens") || lower.contains("max tokens") || lower.contains("truncated");
    Ok(Completion { text, truncated })
}

/// Complete with automatic budget growth when the model was cut off.
fn complete_with_growth(
    request: &CompletionRequest<'_>,
    max_tokens: u32,
    ceiling: u32,
    retries: usize,
) -> Result<Completion, GitError> {
    let limit = if ceiling > 0 { ceiling } else { u32::MAX };
    let mut budget = max_tokens.max(256);
    let mut output = None;
    for _attempt in 0..=retries {
        let out = complete(&CompletionRequest {
            selection: request.selection,
            system: request.system,
            user: request.user,
            max_tokens: budget,
            temperature: request.temperature,
            settings: request.settings,
            cwd: request.cwd,
            cancel: request.cancel.clone(),
            timeout_ms: request.timeout_ms,
        })?;
        let truncated = out.truncated;
        output = Some(out);
        if !truncated {
            return Ok(output.unwrap());
        }
        let grown = limit.min(budget.saturating_mul(2).max(budget.saturating_add(1024)));
        if grown <= budget {
            return Ok(output.unwrap());
        }
        budget = grown;
    }
    Ok(output.unwrap())
}

// ---------------------------------------------------------------------------
// Commit message drafting
// ---------------------------------------------------------------------------

pub struct DraftOptions<'a> {
    pub root: &'a str,
    pub branch: Option<String>,
    pub selection: AiSelection,
    pub settings: &'a AiSettings,
    pub hint: String,
    pub paths: Option<Vec<String>>,
    pub custom_prompt: String,
    pub cancel: Option<Arc<AtomicBool>>,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftResult {
    pub subject: String,
    pub body: String,
    pub message: String,
    pub model: String,
    pub fallback: bool,
    pub truncated: bool,
    pub attempts: usize,
    pub reason: String,
    pub warning: String,
}

fn git_allow_failure(
    runner: &dyn Fn(&[String], &RunOptions) -> Result<RunResult, GitError>,
    args: &[String],
    cwd: &str,
    timeout_ms: u64,
) -> Result<RunResult, GitError> {
    runner(
        args,
        &RunOptions { cwd: cwd.to_string(), allow_failure: true, timeout_ms, cancel: None },
    )
}

pub fn draft_commit_message(
    runner: &dyn Fn(&[String], &RunOptions) -> Result<RunResult, GitError>,
    options: &DraftOptions<'_>,
) -> Result<DraftResult, GitError> {
    let cwd = options.root;
    let hint: String = options.hint.chars().take(500).collect();
    let branch = options.branch.clone().unwrap_or_default();
    let selected = options.paths.as_ref().filter(|p| !p.is_empty()).cloned();
    let mut path_args: Vec<String> = Vec::new();
    if let Some(paths) = &selected {
        path_args.push("--".into());
        path_args.extend(paths.iter().cloned());
    }

    let mut diff_args = vec!["diff".to_string(), "HEAD".to_string(), "--no-color".to_string()];
    diff_args.extend(path_args.clone());
    let tracked = git_allow_failure(runner, &diff_args, cwd, 30_000)?;
    let status_raw = git_allow_failure(
        runner,
        &["status".into(), "--porcelain=v2".into(), "-z".into(), "--untracked-files=all".into()],
        cwd,
        30_000,
    )?;
    let mut stat_args = vec!["diff".to_string(), "HEAD".to_string(), "--stat".to_string(), "--no-color".to_string()];
    stat_args.extend(path_args.clone());
    let stat_raw = git_allow_failure(runner, &stat_args, cwd, 30_000)?;
    let recent_raw = git_allow_failure(
        runner,
        &["log".into(), "-12".into(), "--pretty=format:%s".into()],
        cwd,
        30_000,
    )?;

    let status = parse_changed_files(&status_raw.stdout);
    let selected_set: Option<HashSet<String>> = selected.as_ref().map(|p| p.iter().cloned().collect());
    let visible_files: Vec<String> = match &selected_set {
        None => status.files.clone(),
        Some(set) => status
            .files
            .iter()
            .filter(|label| set.contains(label.trim_end_matches(" (new)")))
            .cloned()
            .collect(),
    };
    let visible_untracked: Vec<String> = match &selected_set {
        None => status.untracked.clone(),
        Some(set) => status.untracked.iter().filter(|p| set.contains(*p)).cloned().collect(),
    };
    let recent: Vec<String> = recent_raw
        .stdout
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.to_string())
        .collect();
    let chinese = is_chinese_repository(&recent);
    let mut diff = tracked.stdout.clone();
    let mut stat = stat_raw.stdout.trim().to_string();
    if diff.trim().is_empty() {
        let mut cached_args = vec!["diff".to_string(), "--cached".to_string(), "--no-color".to_string()];
        cached_args.extend(path_args.clone());
        let cached = git_allow_failure(runner, &cached_args, cwd, 30_000)?;
        diff = cached.stdout;
    }
    if stat.is_empty() {
        let mut cached_args = vec!["diff".to_string(), "--cached".to_string(), "--stat".to_string(), "--no-color".to_string()];
        cached_args.extend(path_args.clone());
        let cached = git_allow_failure(runner, &cached_args, cwd, 30_000)?;
        stat = cached.stdout.trim().to_string();
    }

    let mut untracked_detail = String::new();
    if !visible_untracked.is_empty() {
        let mut pieces = Vec::new();
        let mut budget = MAX_UNTRACKED_BYTES;
        for path in visible_untracked.iter().take(MAX_UNTRACKED_FILES) {
            if budget == 0 {
                break;
            }
            if let Some(text) = read_small_text_file(cwd, path, budget.min(6000)) {
                budget = budget.saturating_sub(text.len());
                pieces.push(format!("--- new file: {path}\n{text}"));
            }
        }
        untracked_detail = pieces.join("\n\n");
    }

    let custom: String = options.custom_prompt.trim().chars().take(5000).collect();
    let system = if custom.is_empty() { COMMIT_SYSTEM_PROMPT.to_string() } else { custom.clone() };
    let requires_body = custom.is_empty()
        && needs_detailed_body(&diff, &visible_files, &untracked_detail);

    let context_window = options.selection.context_window;
    let wanted = COMMIT_OUTPUT_TOKENS + thinking_allowance(options.selection.reasoning_effort.as_deref());
    let block = DataInput {
        branch: branch.clone(),
        recent: recent.clone(),
        files: visible_files.clone(),
        stat: stat.clone(),
        untracked_detail: untracked_detail.clone(),
        hint: hint.clone(),
        diff: diff.clone(),
        diff_truncated: false,
    };
    let fitted = fit_diff_to_context(&block, &system, context_window, wanted);
    let data_block = DataInput {
        untracked_detail: fitted.untracked_detail,
        diff: fitted.diff,
        diff_truncated: fitted.diff_truncated,
        ..block
    };
    let data = build_data_block(&data_block);
    let plan = plan_output_tokens(
        options.selection.reasoning_effort.as_deref(),
        options.selection.output_cap,
        context_window,
        &format!("{system}\n{data}"),
        COMMIT_OUTPUT_TOKENS,
        None,
    );

    let mut attempts = 0usize;
    let mut last_valid: Option<(String, String)> = None;
    let mut last_valid_truncated = false;
    let mut last_problem = String::new();
    let mut last_truncated = false;
    let mut budget = plan.max_tokens;
    while attempts <= MAX_COMMIT_RETRIES {
        let user = if attempts == 0 {
            data.clone()
        } else {
            format!("{data}\n\n---\n{}", retry_instruction(&last_problem))
        };
        let request = CompletionRequest {
            selection: &options.selection,
            system: &system,
            user: &user,
            max_tokens: budget,
            temperature: 0.2,
            settings: options.settings,
            cwd: Some(cwd),
            cancel: options.cancel.clone(),
            timeout_ms: options.timeout_ms,
        };
        let output = complete(&request)?;
        attempts += 1;
        let parsed = parse_commit_message(&output.text);
        last_truncated = output.truncated;
        let subject_ok = looks_like_subject(&parsed.subject, &recent);
        if subject_ok {
            last_valid = Some((parsed.subject.clone(), parsed.body.clone()));
            last_valid_truncated = last_truncated;
        }
        let problem = commit_problem(
            &parsed,
            &recent,
            last_truncated,
            requires_body,
        );
        if problem.is_empty() {
            let message = if parsed.body.is_empty() {
                parsed.subject.clone()
            } else {
                format!("{}\n\n{}", parsed.subject, parsed.body)
            };
            return Ok(DraftResult {
                subject: parsed.subject,
                body: parsed.body,
                message,
                model: options.selection.label.clone(),
                fallback: false,
                truncated: last_truncated,
                attempts,
                reason: if last_truncated { "truncated".into() } else { String::new() },
                warning: if last_truncated { TRUNCATED_WARNING.into() } else { String::new() },
            });
        }
        last_problem = problem;
        if last_truncated {
            let grown = plan.ceiling.min((budget * 2).max(budget + 512));
            if grown <= budget {
                break;
            }
            budget = grown;
        }
    }

    if let Some((subject, _body)) = last_valid {
        return Ok(DraftResult {
            subject: subject.clone(),
            body: String::new(),
            message: subject,
            model: options.selection.label.clone(),
            fallback: false,
            truncated: last_valid_truncated,
            attempts,
            reason: "invalid".into(),
            warning: format!(
                "模型连续 {attempts} 次输出不合格（{last_problem}），已只保留标题{}",
                truncation_hint(last_truncated)
            ),
        });
    }
    let subject = fallback_subject(&status.files, chinese);
    Ok(DraftResult {
        subject: subject.clone(),
        body: String::new(),
        message: subject,
        model: options.selection.label.clone(),
        fallback: true,
        truncated: last_truncated,
        attempts,
        reason: "fallback".into(),
        warning: format!(
            "模型连续 {attempts} 次输出不合格（{last_problem}），已使用降级文案{}",
            truncation_hint(last_truncated)
        ),
    })
}

fn truncation_hint(truncated: bool) -> String {
    if truncated {
        format!("；{TRUNCATION_HINT}")
    } else {
        String::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ParsedCommit {
    pub subject: String,
    pub body: String,
}

pub fn strip_fences(text: &str) -> String {
    let re = Regex::new(r"(?m)^[ \t]*```[a-zA-Z0-9_+.-]*[ \t]*$").unwrap();
    re.replace_all(text, "").to_string()
}

pub fn parse_commit_message(text: &str) -> ParsedCommit {
    let cleaned = strip_fences(text).replace("\r\n", "\n");
    let lines: Vec<&str> = cleaned.split('\n').collect();
    let mut index = 0;
    while index < lines.len() && lines[index].trim().is_empty() {
        index += 1;
    }
    let subject_line = lines.get(index).copied().unwrap_or("");
    let rest = if index + 1 < lines.len() { lines[index + 1..].join("\n") } else { String::new() };
    ParsedCommit { subject: clean_subject(subject_line), body: clean_body(&rest) }
}

pub fn clean_subject(value: &str) -> String {
    let re_prefix = Regex::new(r"(?i)^(commit message|提交信息|摘要)\s*[:：]\s*").unwrap();
    let re_quotes = Regex::new(r#"^[`"“”'‘’]+|[`"“”'‘’]+$"#).unwrap();
    let re_space = Regex::new(r"\s+").unwrap();
    let mut subject = re_prefix.replace(value, "").to_string();
    subject = re_quotes.replace_all(subject.trim(), "").to_string();
    subject = re_space.replace_all(subject.trim(), " ").trim().to_string();
    if subject.chars().count() > 100 {
        subject = subject.chars().take(100).collect::<String>().trim().to_string();
    }
    subject
}

pub fn clean_body(value: &str) -> String {
    let stripped = strip_fences(value).replace("\r\n", "\n");
    let re_trail = Regex::new(r"[ \t]+$").unwrap();
    let mut lines: Vec<String> = stripped
        .split('\n')
        .map(|line| re_trail.replace(line, "").to_string())
        .collect();
    while lines.first().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.remove(0);
    }
    while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.pop();
    }
    let mut body = lines.join("\n").trim().to_string();
    let re_prefix = Regex::new(r"(?i)^(commit body|提交正文|正文)\s*[:：]\s*").unwrap();
    body = re_prefix.replace(&body, "").to_string();
    if body.chars().count() > 3000 {
        body = body.chars().take(3000).collect::<String>().trim().to_string();
    }
    body
}

pub fn looks_like_subject(subject: &str, recent: &[String]) -> bool {
    let value = subject.trim();
    let len = value.chars().count();
    if len < 6 || len > 120 {
        return false;
    }
    let bad_end = Regex::new(r#"[，,、；;：:（(「『"'"'+\-–—。]$"#).unwrap();
    if bad_end.is_match(value) {
        return false;
    }
    let conjunction = Regex::new(r"(?i)(并|和|与|及|或|然后|以及|并且|同时|and|or|with|with the)$").unwrap();
    if conjunction.is_match(value) {
        return false;
    }
    let open = value.matches('（').count() + value.matches('(').count();
    let close = value.matches('）').count() + value.matches(')').count();
    if open != close {
        return false;
    }
    let lone_prefix = Regex::new(r"(?i)^(feat|fix|chore|docs|refactor|test|build|ci|perf|style|revert)(\([^)]*\))?!?\s*[:：]\s*$").unwrap();
    if lone_prefix.is_match(value) {
        return false;
    }
    let conventional = Regex::new(r"(?i)^(feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert)(\([^)]+\))?!?\s*[:：]\s*\S").unwrap();
    let recent_uses = recent.iter().any(|line| conventional.is_match(line));
    if recent_uses && !conventional.is_match(value) {
        return false;
    }
    true
}

fn fallback_subject(files: &[String], chinese: bool) -> String {
    let count = files.len();
    if chinese {
        if count == 0 {
            "chore: 无文件变更".into()
        } else if count == 1 {
            format!("chore: 更新 {}", files[0].trim_end_matches(" (new)"))
        } else {
            format!("chore: 更新 {count} 个文件")
        }
    } else if count == 0 {
        "chore: no file changes".into()
    } else if count == 1 {
        format!("chore: update {}", files[0].trim_end_matches(" (new)"))
    } else {
        format!("chore: update {count} files")
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChangedFiles {
    pub files: Vec<String>,
    pub untracked: Vec<String>,
}

pub fn parse_changed_files(raw: &str) -> ChangedFiles {
    let mut files: Vec<String> = Vec::new();
    let mut untracked: Vec<String> = Vec::new();
    for record in raw.split('\0') {
        if record.is_empty() {
            continue;
        }
        if let Some(path) = record.strip_prefix("? ") {
            files.push(format!("{path} (new)"));
            untracked.push(path.to_string());
            continue;
        }
        if record.starts_with("1 ") || record.starts_with("2 ") || record.starts_with("u ") {
            if let Some(path) = status_record_path(record) {
                if !files.contains(&path) {
                    files.push(path);
                }
            }
        }
    }
    ChangedFiles { files, untracked }
}

fn status_record_path(record: &str) -> Option<String> {
    // kind XY <n fields> <path>
    let n = match record.chars().next()? {
        '1' => 6,
        '2' => 7,
        'u' => 8,
        _ => return None,
    };
    let rest = record.get(2..)?;
    let mut iter = rest.splitn(n + 2, ' ');
    let _xy = iter.next()?;
    for _ in 0..n {
        iter.next()?;
    }
    let path = iter.next().unwrap_or("");
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

pub fn read_small_text_file(cwd: &str, path: &str, limit: usize) -> Option<String> {
    let root = Path::new(cwd);
    let absolute: PathBuf = root.join(path);
    let rel = absolute.strip_prefix(root).ok()?;
    if rel.as_os_str().is_empty() || rel.components().any(|c| c.as_os_str() == "..") {
        return None;
    }
    let meta = std::fs::symlink_metadata(&absolute).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    if meta.len() > 256 * 1024 {
        return None;
    }
    let bytes = std::fs::read(&absolute).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes).to_string();
    Some(text.chars().take(limit).collect())
}

fn is_chinese_repository(recent: &[String]) -> bool {
    let joined = recent.join("");
    if joined.is_empty() {
        return false;
    }
    let cjk = joined
        .chars()
        .filter(|c| {
            let code = *c as u32;
            (0x3400..=0x9fff).contains(&code)
        })
        .count();
    let total = joined.chars().count();
    cjk >= 1.max(total / 5)
}

pub fn body_quality_problem(body: &str) -> String {
    let re = Regex::new(r"\n+|[。！？!?；;]+|\.\s+").unwrap();
    let units: Vec<&str> = re
        .split(body)
        .map(|u| u.trim())
        .filter(|u| u.chars().count() >= MIN_BODY_UNIT_CHARS)
        .collect();
    if units.len() < 2 {
        "正文只有一句话：需要先说明动机，再列 2-4 条具体改动（涉及测试时补一条覆盖范围）".into()
    } else {
        String::new()
    }
}

fn retry_instruction(problem: &str) -> String {
    format!(
        "Your previous reply was rejected: {problem}.\nReply again with ONLY the commit message in this exact shape:\n- one subject line (at most 72 characters, no trailing period),\n- one blank line,\n- one sentence of motivation, then 2-4 concrete bullet points (interface changes, behavior changes, and test coverage when the diff touches tests) taken from the diff above.\nNo preamble, no quotes, no code fences, no markdown headings."
    )
}

fn commit_problem(parsed: &ParsedCommit, recent: &[String], truncated: bool, requires_body: bool) -> String {
    if parsed.subject.trim().is_empty() {
        return if truncated {
            "模型把输出预算用在了思考上，没有写出正文".into()
        } else {
            "缺少标题行".into()
        };
    }
    if !looks_like_subject(&parsed.subject, recent) {
        return "标题格式不合格：需要一行完整的提交标题，缺 Conventional 前缀、半句话、结尾标点或括号不闭合都不行".into();
    }
    if truncated && !parsed.body.trim().is_empty() {
        if !body_quality_problem(&parsed.body).is_empty() {
            return "输出被截断，正文没有写完".into();
        }
        return String::new();
    }
    if requires_body && body_chars(&parsed.body) < MIN_BODY_CHARS {
        return if truncated {
            "输出被截断，正文没有写完".into()
        } else {
            "缺少足够的正文：需要一句说明动机，再用 2-4 条要点写清具体改了什么、为什么".into()
        };
    }
    if requires_body {
        let quality = body_quality_problem(&parsed.body);
        if !quality.is_empty() {
            return quality;
        }
    }
    String::new()
}

fn needs_detailed_body(diff: &str, files: &[String], untracked_detail: &str) -> bool {
    let changed_lines = diff
        .lines()
        .filter(|line| {
            (line.starts_with('+') || line.starts_with('-'))
                && !line.starts_with("+++")
                && !line.starts_with("---")
        })
        .count();
    if changed_lines >= BODY_REQUIRED_CHANGED_LINES {
        return true;
    }
    if files.len() >= 2 {
        return true;
    }
    untracked_detail.len() >= 200
}

fn body_chars(body: &str) -> usize {
    body.chars().filter(|c| !c.is_whitespace()).count()
}

#[derive(Debug, Clone, Default)]
struct DataInput {
    branch: String,
    recent: Vec<String>,
    files: Vec<String>,
    stat: String,
    untracked_detail: String,
    hint: String,
    diff: String,
    diff_truncated: bool,
}

fn build_data_block(input: &DataInput) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !input.recent.is_empty() {
        parts.push("Recent commit subjects (style reference only):".into());
        for subject in &input.recent {
            parts.push(format!("- {subject}"));
        }
        parts.push(String::new());
    }
    if !input.branch.is_empty() {
        parts.push(format!("Current branch: {}", input.branch));
        parts.push(String::new());
    }
    if !input.files.is_empty() {
        parts.push(format!("Changed files ({}):", input.files.len()));
        for file in input.files.iter().take(80) {
            parts.push(format!("- {file}"));
        }
        parts.push(String::new());
    }
    if !input.stat.trim().is_empty() {
        parts.push("Diff stat:".into());
        parts.push(input.stat.clone());
        parts.push(String::new());
    }
    if !input.hint.is_empty() {
        parts.push(format!("Extra context from the user: {}", input.hint));
        parts.push(String::new());
    }
    if !input.untracked_detail.is_empty() {
        parts.push("Content of new files (truncated):".into());
        parts.push("```".into());
        parts.push(input.untracked_detail.clone());
        parts.push("```".into());
        parts.push(String::new());
    }
    parts.push("Changes that will be committed (all listed changes are auto-staged):".into());
    if input.diff.trim().is_empty() {
        parts.push("(no textual diff for tracked files)".into());
    } else {
        parts.push("```diff".into());
        parts.push(input.diff.clone());
        parts.push("```".into());
        if input.diff_truncated {
            parts.push("(diff truncated)".into());
        }
    }
    parts.push(String::new());
    parts.push("Write the commit message now: subject line, one blank line, then a compact PR-style body — one sentence of motivation plus 2-4 concrete change bullets. Skip the body only for a truly trivial change.".into());
    parts.join("\n")
}

struct Fitted {
    diff: String,
    diff_truncated: bool,
    untracked_detail: String,
}

fn clip_tokens(text: &str, max_tokens: u32) -> String {
    if max_tokens == 0 {
        return text.to_string();
    }
    let tokens = estimate_tokens(text);
    if tokens <= max_tokens {
        return text.to_string();
    }
    let keep = (text.chars().count() as u64 * max_tokens as u64 / tokens.max(1) as u64) as usize;
    text.chars().take(keep).collect()
}

fn fit_diff_to_context(input: &DataInput, system: &str, context_window: Option<u32>, wanted: u32) -> Fitted {
    let text: String = input.diff.chars().take(COMMIT_DIFF_LIMIT).collect();
    let truncated = input.diff.chars().count() > text.chars().count();
    let Some(window) = context_window.filter(|w| *w > 0) else {
        return Fitted { diff: text, diff_truncated: truncated, untracked_detail: input.untracked_detail.clone() };
    };
    let budget = window.saturating_sub(estimate_tokens(system) + CONTEXT_SAFETY_TOKENS + wanted);
    let mut untracked = input.untracked_detail.clone();
    let mut fixed_input = DataInput { diff: String::new(), diff_truncated: false, untracked_detail: untracked.clone(), ..input.clone() };
    let mut fixed_tokens = estimate_tokens(&build_data_block(&fixed_input));
    if fixed_tokens > budget {
        let excess = fixed_tokens - budget;
        let untracked_tokens = estimate_tokens(&untracked);
        if untracked_tokens > 0 {
            let keep = untracked_tokens.saturating_sub(excess);
            untracked = clip_tokens(&untracked, keep);
            fixed_input.untracked_detail = untracked.clone();
            fixed_tokens = estimate_tokens(&build_data_block(&fixed_input));
        }
    }
    let room = budget.saturating_sub(fixed_tokens);
    if room == 0 {
        return Fitted {
            diff: String::new(),
            diff_truncated: !input.diff.is_empty(),
            untracked_detail: untracked,
        };
    }
    let whole = estimate_tokens(&text);
    if whole <= room {
        return Fitted { diff: text, diff_truncated: truncated, untracked_detail: untracked };
    }
    let text_chars = text.chars().count() as u64;
    let mut chars = (text_chars * room as u64 / whole.max(1) as u64) as usize;
    for _ in 0..4 {
        if chars == 0 {
            break;
        }
        let slice: String = text.chars().take(chars).collect();
        let tokens = estimate_tokens(&slice);
        if tokens <= room {
            return Fitted { diff: slice, diff_truncated: true, untracked_detail: untracked };
        }
        chars = (chars as u64 * room as u64 / tokens.max(1) as u64) as usize;
    }
    Fitted {
        diff: text.chars().take(chars).collect(),
        diff_truncated: true,
        untracked_detail: untracked,
    }
}

// ---------------------------------------------------------------------------
// Conflict resolution
// ---------------------------------------------------------------------------

pub const CONFLICT_INPUT_LIMIT: usize = 240000;
pub const CONFLICT_MERGED_LIMIT: usize = 12000;
pub const CONFLICT_HUNK_LIMIT: usize = 24000;
pub const CONFLICT_MAX_HUNKS: usize = 40;
pub const CONFLICT_CONTEXT_LINES: usize = 20;

#[derive(Debug, Clone)]
pub struct ConflictInput {
    pub path: String,
    pub base: Option<String>,
    pub ours: String,
    pub theirs: String,
    pub merged: String,
    pub ours_deleted: bool,
    pub theirs_deleted: bool,
    pub branch: String,
    pub incoming: String,
    pub hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictSuggestion {
    pub delete: bool,
    pub content: Option<String>,
    pub model: String,
    pub route: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hunks: Option<usize>,
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}\n…(truncated)", text.chars().take(max).collect::<String>())
    }
}

pub fn has_conflict_markers(text: &str) -> bool {
    let re_open = Regex::new(r"(?m)^<{7}( |$)").unwrap();
    if re_open.is_match(text) {
        return true;
    }
    let re_close = Regex::new(r"(?m)^>{7}( |$)").unwrap();
    let re_mid = Regex::new(r"(?m)^={7}( |$)").unwrap();
    re_close.is_match(text) && re_mid.is_match(text)
}

fn fits_context(context_window: Option<u32>, input: &str, wanted: u32) -> bool {
    match context_window.filter(|w| *w > 0) {
        None => true,
        Some(window) => estimate_tokens(input) + wanted + CONTEXT_SAFETY_TOKENS <= window,
    }
}

pub fn suggest_conflict_resolution(
    input: &ConflictInput,
    selection: &AiSelection,
    settings: &AiSettings,
    cwd: Option<&str>,
    cancel: Option<Arc<AtomicBool>>,
    timeout_ms: u64,
) -> Result<ConflictSuggestion, GitError> {
    let total = input.ours.chars().count()
        + input.theirs.chars().count()
        + input.base.as_ref().map(|b| b.chars().count()).unwrap_or(0);
    let merged_len = input.merged.chars().count();
    if total > CONFLICT_INPUT_LIMIT || merged_len > CONFLICT_MERGED_LIMIT {
        if has_conflict_markers(&input.merged) {
            return resolve_conflict_by_hunks(input, selection, settings, cwd, cancel, timeout_ms);
        }
        return Err(GitError::invalid(format!(
            "冲突文件过大（三份内容合计 {total} 字符，合并结果 {merged_len} 字符），且没有可解析的冲突块，请手动解决"
        )));
    }
    let mut parts: Vec<String> = vec![
        format!("Path: {}", input.path),
        format!("Current branch: {}", if input.branch.is_empty() { "(unknown)" } else { &input.branch }),
        format!("Incoming branch/ref: {}", if input.incoming.is_empty() { "(unknown)" } else { &input.incoming }),
        String::new(),
    ];
    if !input.hint.is_empty() {
        parts.push(format!("Extra context from the user: {}", input.hint));
    }
    parts.push(String::new());
    parts.push("=== COMMON ANCESTOR (base) ===".into());
    parts.push(match &input.base {
        None => "(no common ancestor; add/add conflict)".into(),
        Some(base) => clip(base, 40000),
    });
    parts.push(String::new());
    parts.push("=== CURRENT BRANCH (ours) ===".into());
    parts.push(if input.ours_deleted {
        "(deleted on this side; no content)".into()
    } else {
        clip(&input.ours, 40000)
    });
    parts.push(String::new());
    parts.push("=== INCOMING SIDE (theirs) ===".into());
    parts.push(if input.theirs_deleted {
        "(deleted on this side; no content)".into()
    } else {
        clip(&input.theirs, 40000)
    });
    let parts = parts.join("\n");
    let wanted = 1200u32.max((total as u32).div_ceil(3) + 800);
    let budget = wanted + thinking_allowance(selection.reasoning_effort.as_deref());
    let context_window = selection.context_window;
    if fits_context(context_window, &format!("{CONFLICT_SYSTEM_PROMPT}\n{parts}"), budget) {
        let plan = plan_output_tokens(
            selection.reasoning_effort.as_deref(),
            selection.output_cap,
            context_window,
            &format!("{CONFLICT_SYSTEM_PROMPT}\n{parts}"),
            wanted,
            None,
        );
        let req = CompletionRequest {
            selection,
            system: CONFLICT_SYSTEM_PROMPT,
            user: &parts,
            max_tokens: plan.max_tokens,
            temperature: 0.1,
            settings,
            cwd,
            cancel,
            timeout_ms,
        };
        let output = complete_with_growth(&req, plan.max_tokens, plan.ceiling, 2)?;
        if output.truncated {
            return Err(GitError::new("ai-truncated", "模型输出被截断，未写入任何内容。请重试或手动解决。"));
        }
        let mut cleaned = strip_fences(&output.text).replace("\r\n", "\n").trim().to_string();
        let re_delete = Regex::new(r"(?m)^<<<DELETE_FILE>>>$").unwrap();
        if re_delete.is_match(&cleaned) {
            return Ok(ConflictSuggestion {
                delete: true,
                content: None,
                model: selection.label.clone(),
                route: "whole".into(),
                hunks: None,
            });
        }
        if cleaned.is_empty() {
            return Err(GitError::new("ai-unavailable", "模型返回了空内容，未写入任何内容"));
        }
        if has_conflict_markers(&cleaned) {
            return Err(GitError::new("ai-unavailable", "模型返回的内容仍包含冲突标记，已拒绝写入"));
        }
        let want_newline = (!input.ours_deleted && input.ours.ends_with('\n'))
            || (!input.theirs_deleted && input.theirs.ends_with('\n'));
        if want_newline && !cleaned.ends_with('\n') {
            cleaned.push('\n');
        }
        return Ok(ConflictSuggestion {
            delete: false,
            content: Some(cleaned),
            model: selection.label.clone(),
            route: "whole".into(),
            hunks: None,
        });
    }
    if has_conflict_markers(&input.merged) {
        return resolve_conflict_by_hunks(input, selection, settings, cwd, cancel, timeout_ms);
    }
    Err(GitError::invalid("冲突文件超出模型的上下文窗口，且没有可解析的冲突块，请手动解决"))
}

#[derive(Debug, Clone)]
struct ConflictRegion {
    start: usize,
    base: isize,
    mid: usize,
    end: usize,
}

fn find_conflict_regions(text: &str) -> Option<Vec<ConflictRegion>> {
    let lines: Vec<&str> = text.split('\n').collect();
    let is_open = |line: &str| line.starts_with("<<<<<<<") && (line.len() == 7 || line.as_bytes().get(7) == Some(&b' '));
    let is_base = |line: &str| line.starts_with("|||||||") && (line.len() == 7 || line.as_bytes().get(7) == Some(&b' '));
    let is_mid = |line: &str| line.starts_with("=======") && (line.len() == 7 || line.as_bytes().get(7) == Some(&b' '));
    let is_close = |line: &str| line.starts_with(">>>>>>>") && (line.len() == 7 || line.as_bytes().get(7) == Some(&b' '));
    let mut regions = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        if !is_open(lines[index]) {
            index += 1;
            continue;
        }
        let start = index;
        let mut base: isize = -1;
        let mut mid: isize = -1;
        let mut end: isize = -1;
        for cursor in index + 1..lines.len() {
            let line = lines[cursor];
            if is_open(line) {
                return None;
            }
            if mid == -1 && is_base(line) {
                base = cursor as isize;
                continue;
            }
            if mid == -1 && is_mid(line) {
                mid = cursor as isize;
                continue;
            }
            if mid != -1 && is_close(line) {
                end = cursor as isize;
                break;
            }
        }
        if mid == -1 || end == -1 {
            return None;
        }
        regions.push(ConflictRegion { start, base, mid: mid as usize, end: end as usize });
        index = end as usize + 1;
    }
    Some(regions)
}

fn hunk_side_limit(
    selection: &AiSelection,
    wanted: u32,
    context_before: &[&str],
    context_after: &[&str],
    hint: &str,
) -> u32 {
    let Some(window) = selection.context_window.filter(|w| *w > 0) else {
        return 0;
    };
    let fixed = estimate_tokens(CONFLICT_HUNK_SYSTEM_PROMPT)
        + estimate_tokens(&context_before.join("\n"))
        + estimate_tokens(&context_after.join("\n"))
        + estimate_tokens(hint)
        + 120;
    let room = window.saturating_sub(fixed + CONTEXT_SAFETY_TOKENS + wanted);
    room / 3
}

fn build_hunk_prompt(input: &ConflictInput, hunk: &HunkParts) -> String {
    let mut parts: Vec<String> = vec![
        format!("Path: {}", input.path),
        format!("Current branch: {}", if input.branch.is_empty() { "(unknown)" } else { &input.branch }),
        format!("Incoming branch/ref: {}", if input.incoming.is_empty() { "(unknown)" } else { &input.incoming }),
        String::new(),
    ];
    if !input.hint.is_empty() {
        parts.push(format!("Extra context from the user: {}", input.hint));
    }
    parts.push(String::new());
    if !hunk.context_before.is_empty() {
        parts.push("=== LINES BEFORE THE CONFLICT ===".into());
        parts.push(clip(&hunk.context_before.join("\n"), 4000));
        parts.push(String::new());
    }
    parts.push("=== CURRENT BRANCH (ours) ===".into());
    parts.push(clip_tokens(&clip(&hunk.ours, CONFLICT_HUNK_LIMIT), hunk.side_limit));
    if let Some(base) = &hunk.base {
        parts.push(String::new());
        parts.push("=== COMMON ANCESTOR (base) ===".into());
        parts.push(clip_tokens(&clip(base, CONFLICT_HUNK_LIMIT), hunk.side_limit));
    }
    parts.push(String::new());
    parts.push("=== INCOMING SIDE (theirs) ===".into());
    parts.push(clip_tokens(&clip(&hunk.theirs, CONFLICT_HUNK_LIMIT), hunk.side_limit));
    if !hunk.context_after.is_empty() {
        parts.push(String::new());
        parts.push("=== LINES AFTER THE CONFLICT ===".into());
        parts.push(clip(&hunk.context_after.join("\n"), 4000));
    }
    parts.join("\n")
}

struct HunkParts {
    ours: String,
    theirs: String,
    base: Option<String>,
    context_before: Vec<String>,
    context_after: Vec<String>,
    side_limit: u32,
}

fn clean_hunk_output(text: &str, index: usize) -> Result<String, GitError> {
    let mut value = strip_fences(text).replace("\r\n", "\n");
    value = value.trim_matches('\n').to_string();
    if value.trim().is_empty() {
        return Err(GitError::new("ai-unavailable", format!("模型没有给出第 {} 个冲突块的内容，未写入任何内容", index + 1)));
    }
    let non_empty: Vec<&str> = value.split('\n').map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    if !non_empty.is_empty() && non_empty.iter().all(|l| *l == "<<<EMPTY_REGION>>>") {
        return Ok(String::new());
    }
    if has_conflict_markers(&value) {
        return Err(GitError::new("ai-unavailable", format!("第 {} 个冲突块的结果仍包含冲突标记，已拒绝写入", index + 1)));
    }
    Ok(value)
}

fn resolve_conflict_by_hunks(
    input: &ConflictInput,
    selection: &AiSelection,
    settings: &AiSettings,
    cwd: Option<&str>,
    cancel: Option<Arc<AtomicBool>>,
    timeout_ms: u64,
) -> Result<ConflictSuggestion, GitError> {
    let regions = find_conflict_regions(&input.merged)
        .ok_or_else(|| GitError::invalid("无法解析冲突标记，请手动解决"))?;
    if regions.is_empty() {
        return Err(GitError::invalid("没有找到可自动解决的冲突块，请手动解决"));
    }
    if regions.len() > CONFLICT_MAX_HUNKS {
        return Err(GitError::invalid(format!(
            "冲突块过多（{} 个），请手动解决或分批处理",
            regions.len()
        )));
    }
    let lines: Vec<&str> = input.merged.split('\n').collect();
    let mut replacements: Vec<String> = Vec::new();
    for (index, region) in regions.iter().enumerate() {
        let ours = lines[region.start + 1..region.mid].join("\n");
        let theirs = lines[region.mid + 1..region.end].join("\n");
        let base = if region.base == -1 {
            None
        } else {
            Some(lines[(region.base + 1) as usize..region.mid].join("\n"))
        };
        let size = ours.chars().count() + theirs.chars().count() + base.as_ref().map(|b| b.chars().count()).unwrap_or(0);
        if size > CONFLICT_HUNK_LIMIT {
            return Err(GitError::invalid(format!("第 {} 个冲突块过大（{size} 字符），请手动解决", index + 1)));
        }
        let previous_end = if index == 0 { 0 } else { regions[index - 1].end + 1 };
        let next_start = if index == regions.len() - 1 { lines.len() } else { regions[index + 1].start };
        let before_start = previous_end.max(region.start.saturating_sub(CONFLICT_CONTEXT_LINES));
        let context_before: Vec<String> = lines[before_start..region.start].iter().map(|s| s.to_string()).collect();
        let after_end = (region.end + 1 + CONFLICT_CONTEXT_LINES).min(next_start);
        let context_after: Vec<String> = lines[region.end + 1..after_end].iter().map(|s| s.to_string()).collect();
        let wanted = 1200u32.max((size as u32).div_ceil(2) + 600);
        let budget = wanted + thinking_allowance(selection.reasoning_effort.as_deref());
        let side_limit = hunk_side_limit(selection, budget, &context_before.iter().map(|s| s.as_str()).collect::<Vec<_>>(), &context_after.iter().map(|s| s.as_str()).collect::<Vec<_>>(), &input.hint);
        let hunk = HunkParts {
            ours,
            theirs,
            base,
            context_before,
            context_after,
            side_limit,
        };
        let prompt = build_hunk_prompt(input, &hunk);
        let plan = plan_output_tokens(
            selection.reasoning_effort.as_deref(),
            selection.output_cap,
            selection.context_window,
            &format!("{CONFLICT_HUNK_SYSTEM_PROMPT}\n{prompt}"),
            wanted,
            None,
        );
        let req = CompletionRequest {
            selection,
            system: CONFLICT_HUNK_SYSTEM_PROMPT,
            user: &prompt,
            max_tokens: plan.max_tokens,
            temperature: 0.1,
            settings,
            cwd,
            cancel: cancel.clone(),
            timeout_ms,
        };
        let output = complete_with_growth(&req, plan.max_tokens, plan.ceiling, 2)?;
        if output.truncated {
            return Err(GitError::new(
                "ai-truncated",
                format!("第 {} 个冲突块的输出被截断，未写入任何内容", index + 1),
            ));
        }
        replacements.push(clean_hunk_output(&output.text, index)?);
    }
    let mut assembled: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    for (index, region) in regions.iter().enumerate() {
        assembled.extend(lines[cursor..region.start].iter().map(|s| s.to_string()));
        if !replacements[index].is_empty() {
            assembled.extend(replacements[index].split('\n').map(|s| s.to_string()));
        }
        cursor = region.end + 1;
    }
    assembled.extend(lines[cursor..].iter().map(|s| s.to_string()));
    let content = assembled.join("\n");
    if content.trim().is_empty() {
        return Err(GitError::new("ai-unavailable", "合并结果为空，未写入任何内容；如应删除该文件，请手动删除"));
    }
    if has_conflict_markers(&content) {
        return Err(GitError::new("ai-unavailable", "合并结果仍包含冲突标记，已拒绝写入"));
    }
    Ok(ConflictSuggestion {
        delete: false,
        content: Some(content),
        model: selection.label.clone(),
        route: "hunks".into(),
        hunks: Some(regions.len()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_validates_commit_messages() {
        let parsed = parse_commit_message("```\nfeat(sync): add retry loop\n\nWhy it matters.\n\n- One change\n- Two change\n```");
        assert_eq!(parsed.subject, "feat(sync): add retry loop");
        assert!(parsed.body.contains("- One change"));
        let recent = vec!["feat: one".to_string(), "fix: two".to_string()];
        assert!(looks_like_subject("feat(sync): add retry loop", &recent));
        assert!(!looks_like_subject("add a thing", &recent));
        assert!(!looks_like_subject("feat: ", &recent));
        assert!(body_quality_problem("One sentence only.").is_empty() == false);
        assert!(body_quality_problem("Motivation sentence here.\n\n- First concrete change.\n- Second concrete change.").is_empty());
    }

    #[test]
    fn token_budget_grows_for_reasoning() {
        let plan = plan_output_tokens(Some("low"), Some(8000), None, "x", 1600, None);
        assert_eq!(plan.max_tokens, 7600);
        let capped = plan_output_tokens(Some("high"), Some(2000), None, "x", 1600, None);
        assert_eq!(capped.ceiling, 2000);
    }

    #[test]
    fn parses_and_splices_conflict_regions() {
        let merged = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feat\nb\n";
        let regions = find_conflict_regions(merged).unwrap();
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].start, 1);
        assert_eq!(regions[0].mid, 3);
        assert_eq!(regions[0].end, 5);
        assert!(has_conflict_markers(merged));
        assert!(!has_conflict_markers("plain ==="));
    }

    #[test]
    fn rejects_head_markers_and_scutil_absent() {
        assert!(has_conflict_markers("<<<<<<< HEAD"));
        assert!(!has_conflict_markers("setext\n=======\n"));
    }
}
