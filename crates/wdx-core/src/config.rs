//! Persistent settings for the standalone app.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const COMMIT_PROMPT_KEY: &str = "wdx.git.commitPrompt";

/// AI configuration discovered from other local tools (Magpie, OpenCode, Pi).
/// The API key is read on demand and never copied into our own config file.
#[derive(Debug, Clone)]
pub struct ExternalAi {
    /// Which local config supplied this (`opencode`, `pi`, `magpie`).
    pub source: String,
    /// Display name of the provider from the external config.
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub models: Vec<(String, String)>,
}

static EXTERNAL_CACHE: Mutex<Option<Option<ExternalAi>>> = Mutex::new(None);

/// Last detected external AI config, cached per process. Returns a clone.
pub fn external_ai() -> Option<ExternalAi> {
    let mut guard = EXTERNAL_CACHE.lock().unwrap();
    if let Some(cached) = guard.as_ref() {
        return cached.clone();
    }
    let detected = detect_external_ai();
    *guard = Some(detected.clone());
    detected
}

/// Forget the cached external AI detection (used by settings refresh and tests).
pub fn clear_external_ai_cache() {
    if let Ok(mut guard) = EXTERNAL_CACHE.lock() {
        *guard = None;
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn xdg_config_dir(home: &Path) -> PathBuf {
    std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
}

fn read_json_file(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&text).ok().or_else(|| {
        // Tolerate simple JSONC files (comments + trailing commas) used by OpenCode.
        let stripped = strip_jsonc(&text);
        serde_json::from_str::<Value>(&stripped).ok()
    })
}

fn strip_jsonc(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;
    while let Some(c) = chars.next() {
        if line_comment {
            if c == '\n' {
                line_comment = false;
                out.push(c);
            }
            continue;
        }
        if block_comment {
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                block_comment = false;
            }
            continue;
        }
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                line_comment = true;
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                block_comment = true;
            }
            _ => out.push(c),
        }
    }
    // Remove trailing commas before `}` or `]` outside strings.
    let mut cleaned = String::with_capacity(out.len());
    let bytes: Vec<char> = out.chars().collect();
    let mut in_string = false;
    let mut escaped = false;
    for (i, &c) in bytes.iter().enumerate() {
        if in_string {
            cleaned.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
            cleaned.push(c);
            continue;
        }
        if c == ',' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_whitespace() {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], '}' | ']') {
                continue;
            }
        }
        cleaned.push(c);
    }
    cleaned
}

fn json_str(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(s) = value.get(*key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

fn provider_base(value: &Value) -> String {
    json_str(value, &["baseURL", "baseUrl", "base_url", "url"])
        .or_else_nonempty(|| {
            value
                .get("settings")
                .map(|s| json_str(s, &["baseURL", "baseUrl", "base_url", "url"]))
                .unwrap_or_default()
        })
        .or_else_nonempty(|| {
            value
                .get("options")
                .map(|s| json_str(s, &["baseURL", "baseUrl", "base_url", "url"]))
                .unwrap_or_default()
        })
}

trait OrElseNonEmpty {
    fn or_else_nonempty(self, f: impl FnOnce() -> String) -> String;
}
impl OrElseNonEmpty for String {
    fn or_else_nonempty(self, f: impl FnOnce() -> String) -> String {
        if self.trim().is_empty() { f() } else { self }
    }
}

fn provider_key(value: &Value) -> String {
    json_str(value, &["apiKey", "api_key", "key"])
        .or_else_nonempty(|| {
            value
                .get("settings")
                .map(|s| json_str(s, &["apiKey", "api_key", "key"]))
                .unwrap_or_default()
        })
        .or_else_nonempty(|| {
            value
                .get("options")
                .map(|s| json_str(s, &["apiKey", "api_key", "key"]))
                .unwrap_or_default()
        })
}

fn strip_provider_prefix(model: &str, provider: &str) -> String {
    if model.is_empty() {
        return String::new();
    }
    if let Some(rest) = model.strip_prefix(&format!("{provider}/")) {
        if !rest.trim().is_empty() {
            return rest.trim().to_string();
        }
    }
    model.trim().to_string()
}

/// Detect Magpie / OpenCode / Pi AI configuration under an arbitrary home directory.
pub fn detect_external_ai_in(home: &Path, xdg: Option<&Path>) -> Option<ExternalAi> {
    let config_dir = xdg
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let opencode_paths = [
        config_dir.join("opencode").join("opencode.json"),
        config_dir.join("opencode").join("opencode.jsonc"),
    ];
    let pi_dir = home.join(".pi").join("agent");
    let pi_settings = read_json_file(&pi_dir.join("settings.json"));
    let pi_models = read_json_file(&pi_dir.join("models.json"));
    let magpie_gateway = read_json_file(&config_dir.join("magpie").join("gateway.json"));

    let mut found: Option<ExternalAi> = None;

    // 1. OpenCode: providers.<name>.settings.{apiKey, baseURL} + top-level model.
    if let Some(cfg) = opencode_paths.iter().find_map(|p| read_json_file(p)) {
        let providers = cfg.get("providers").and_then(|v| v.as_object());
        let preferred = cfg
            .get("model")
            .and_then(|v| v.as_str())
            .and_then(|m| m.split_once('/'))
            .map(|(provider, _)| provider.to_string());
        let mut chosen: Option<(String, &Value)> = None;
        if let Some(providers) = providers {
            if let Some(pref) = preferred.as_deref() {
                if let Some((name, value)) = providers.get_key_value(pref) {
                    chosen = Some((name.clone(), value));
                }
            }
            if chosen.is_none() {
                if let Some((name, value)) = providers.get_key_value("magpie") {
                    chosen = Some((name.clone(), value));
                }
            }
            if chosen.is_none() {
                for (name, value) in providers {
                    if !provider_base(value).is_empty() && !provider_key(value).is_empty() {
                        chosen = Some((name.clone(), value));
                        break;
                    }
                }
            }
        }
        if let Some((provider_id, value)) = chosen {
            let base = provider_base(value);
            if !base.is_empty() {
                let model = cfg
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(|m| strip_provider_prefix(m, &provider_id))
                    .unwrap_or_default();
                let mut models: Vec<(String, String)> = Vec::new();
                if let Some(list) = value.get("models").and_then(|v| v.as_object()) {
                    for (id, m) in list {
                        let name = m
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or(id.as_str())
                            .to_string();
                        models.push((id.clone(), name));
                    }
                }
                found = Some(ExternalAi {
                    source: "opencode".into(),
                    name: json_str(value, &["name"]).or_else_nonempty(|| provider_id.clone()),
                    base_url: base,
                    api_key: provider_key(value),
                    model,
                    models,
                });
            }
        }
    }

    // 2. Pi: models.json providers.<name>.{baseUrl, apiKey, models[]} + settings defaultProvider/model.
    if found.is_none() {
        if let Some(models_doc) = &pi_models {
            let providers = models_doc.get("providers").and_then(|v| v.as_object());
            let default_provider = pi_settings
                .as_ref()
                .and_then(|s| s.get("defaultProvider"))
                .and_then(|v| v.as_str())
                .unwrap_or("magpie")
                .to_string();
            let default_model = pi_settings
                .as_ref()
                .and_then(|s| s.get("defaultModel"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if let Some(providers) = providers {
                let mut chosen: Option<(String, &Value)> = providers
                    .get_key_value(&default_provider)
                    .map(|(n, v)| (n.clone(), v));
                if chosen.is_none() {
                    chosen = providers.get_key_value("magpie").map(|(n, v)| (n.clone(), v));
                }
                if chosen.is_none() {
                    for (name, value) in providers {
                        if !provider_base(value).is_empty() && !provider_key(value).is_empty() {
                            chosen = Some((name.clone(), value));
                            break;
                        }
                    }
                }
                if let Some((provider_id, value)) = chosen {
                    let base = provider_base(value);
                    if !base.is_empty() {
                        let mut models: Vec<(String, String)> = Vec::new();
                        if let Some(list) = value.get("models").and_then(|v| v.as_array()) {
                            for item in list {
                                let Some(id) = item.get("id").and_then(|v| v.as_str()) else { continue };
                                let name = item
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or(id);
                                models.push((id.to_string(), name.to_string()));
                            }
                        }
                        let model = strip_provider_prefix(&default_model, &provider_id);
                        found = Some(ExternalAi {
                            source: "pi".into(),
                            name: provider_id,
                            base_url: base,
                            api_key: provider_key(value),
                            model,
                            models,
                        });
                    }
                }
            }
        }
    }

    // 3. Magpie gateway address as a fallback (or base URL if nothing else is configured).
    let gateway_addr = magpie_gateway
        .as_ref()
        .and_then(|g| g.get("addr").and_then(|v| v.as_str()))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let gateway_base = if gateway_addr.is_empty() {
        String::new()
    } else if gateway_addr.starts_with("http://") || gateway_addr.starts_with("https://") {
        let base = gateway_addr.trim_end_matches('/').to_string();
        if base.ends_with("/v1") { base } else { format!("{base}/v1") }
    } else {
        format!("http://{}/v1", gateway_addr.trim_end_matches('/'))
    };

    if let Some(ext) = found.as_mut() {
        if ext.api_key.trim().is_empty() && !gateway_base.is_empty() {
            // Magpie ignores the token but OpenAI clients require a non-empty one.
            ext.api_key = "magpie".into();
        }
        if ext.model.trim().is_empty() {
            ext.model = ext
                .models
                .first()
                .map(|(id, _)| id.clone())
                .unwrap_or_else(|| "auto/deepseek-v4.1-flash".into());
        }
        if ext.name.trim().is_empty() {
            ext.name = "magpie".into();
        }
        // If the external config points at Magpie, pull in the model list from Pi too.
        if ext.base_url.contains("127.0.0.1:3425") || ext.name.eq_ignore_ascii_case("magpie") {
            if let Some(models_doc) = &pi_models {
                if let Some(pi_provider) = models_doc.get("providers").and_then(|p| p.get("magpie")) {
                    if let Some(list) = pi_provider.get("models").and_then(|v| v.as_array()) {
                        for item in list {
                            let Some(id) = item.get("id").and_then(|v| v.as_str()) else { continue };
                            if ext.models.iter().any(|(existing, _)| existing == id) {
                                continue;
                            }
                            let name = item
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or(id);
                            ext.models.push((id.to_string(), name.to_string()));
                        }
                    }
                }
            }
        }
        return Some(ext.clone());
    }

    if !gateway_base.is_empty() {
        let mut models: Vec<(String, String)> = Vec::new();
        if let Some(models_doc) = &pi_models {
            if let Some(pi_provider) = models_doc.get("providers").and_then(|p| p.get("magpie")) {
                if let Some(list) = pi_provider.get("models").and_then(|v| v.as_array()) {
                    for item in list {
                        let Some(id) = item.get("id").and_then(|v| v.as_str()) else { continue };
                        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or(id);
                        models.push((id.to_string(), name.to_string()));
                    }
                }
            }
        }
        let model = pi_settings
            .as_ref()
            .and_then(|s| s.get("defaultModel"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| models.first().map(|(id, _)| id.clone()))
            .unwrap_or_else(|| "auto/deepseek-v4.1-flash".into());
        return Some(ExternalAi {
            source: "magpie".into(),
            name: "magpie".into(),
            base_url: gateway_base,
            api_key: "magpie".into(),
            model,
            models,
        });
    }

    None
}

fn detect_external_ai() -> Option<ExternalAi> {
    let home = home_dir();
    let xdg = xdg_config_dir(&home);
    let mut ext = detect_external_ai_in(&home, Some(&xdg))?;
    if let Ok(base) = std::env::var("MAGPIE_BASE_URL") {
        if !base.trim().is_empty() {
            ext.base_url = base.trim().trim_end_matches('/').to_string();
        }
    }
    if let Ok(key) = std::env::var("MAGPIE_API_KEY") {
        if !key.trim().is_empty() {
            ext.api_key = key.trim().to_string();
        }
    }
    if let Ok(model) = std::env::var("MAGPIE_MODEL") {
        if !model.trim().is_empty() {
            ext.model = model.trim().to_string();
        }
    }
    Some(ext)
}

/// One user-defined API endpoint (OpenAI- or Anthropic-compatible).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CustomProvider {
    /// Stable id referenced as `custom:<id>` from `AiSettings::provider`.
    pub id: String,
    pub name: String,
    /// `openai` (Chat Completions-compatible) or `anthropic`.
    pub format: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl Default for CustomProvider {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            format: "openai".into(),
            base_url: "https://api.openai.com/v1".into(),
            api_key: String::new(),
            model: "gpt-4o-mini".into(),
        }
    }
}

impl CustomProvider {
    pub fn is_anthropic(&self) -> bool {
        self.format == "anthropic"
    }

    pub fn display_name(&self) -> String {
        if !self.name.trim().is_empty() {
            self.name.trim().to_string()
        } else if self.is_anthropic() {
            "Anthropic 兼容".into()
        } else {
            "OpenAI 兼容".into()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    /// magpie | custom:<id> (legacy openai/anthropic/CLI values are migrated by `migrate_legacy`).
    pub provider: String,
    /// Model used by the selected provider.
    pub model: String,
    /// auto | default | low | none | medium | high
    pub effort: String,
    /// Id of the custom provider currently selected in Settings.
    pub active_custom: String,
    /// All user-defined custom API providers.
    pub custom_providers: Vec<CustomProvider>,
    // Legacy single-endpoint fields, kept for reading old configs and env fallbacks.
    pub openai_base_url: String,
    pub openai_api_key: String,
    pub openai_model: String,
    pub anthropic_base_url: String,
    pub anthropic_api_key: String,
    pub anthropic_model: String,
    /// Legacy display name used before multiple custom providers were supported.
    pub custom_name: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            provider: "openai".into(),
            model: String::new(),
            effort: "auto".into(),
            active_custom: String::new(),
            custom_providers: Vec::new(),
            openai_base_url: "https://api.openai.com/v1".into(),
            openai_api_key: String::new(),
            openai_model: "gpt-4o-mini".into(),
            anthropic_base_url: "https://api.anthropic.com".into(),
            anthropic_api_key: String::new(),
            anthropic_model: "claude-sonnet-4-20250514".into(),
            custom_name: String::new(),
        }
    }
}

impl AiSettings {
    /// Look up a custom provider by a `custom:<id>` provider string.
    pub fn custom_provider(&self, provider: &str) -> Option<&CustomProvider> {
        let id = provider.strip_prefix("custom:")?;
        self.custom_providers.iter().find(|p| p.id == id)
    }

    pub fn custom_provider_mut(&mut self, id: &str) -> Option<&mut CustomProvider> {
        self.custom_providers.iter_mut().find(|p| p.id == id)
    }

    /// The custom provider that settings edits: the selected one, or the active/first one.
    pub fn active_custom(&self) -> Option<&CustomProvider> {
        if let Some(p) = self.custom_provider(&self.provider) {
            return Some(p);
        }
        if let Some(id) = self.provider.strip_prefix("custom:") {
            let _ = id;
            return None;
        }
        self.custom_providers
            .iter()
            .find(|p| p.id == self.active_custom)
            .or_else(|| self.custom_providers.first())
    }

    /// Protocol family (`openai` / `anthropic`) used to talk to `provider`.
    pub fn protocol_for(&self, provider: &str) -> String {
        if let Some(cp) = self.custom_provider(provider) {
            return if cp.is_anthropic() { "anthropic".into() } else { "openai".into() };
        }
        if provider == "custom" {
            if let Some(cp) = self.active_custom() {
                return if cp.is_anthropic() { "anthropic".into() } else { "openai".into() };
            }
        }
        provider.to_string()
    }

    pub fn model_for(&self, provider: &str) -> String {
        if let Some(cp) = self.custom_provider(provider) {
            return cp.model.clone();
        }
        match provider {
            "openai" => self.openai_model.clone(),
            "anthropic" => self.anthropic_model.clone(),
            "magpie" => self.selected_model(),
            _ => "default".into(),
        }
    }

    pub fn selected_model(&self) -> String {
        if let Some(cp) = self.custom_provider(&self.provider) {
            if !self.model.trim().is_empty() {
                return self.model.trim().to_string();
            }
            return cp.model.clone();
        }
        if !self.model.trim().is_empty() {
            return self.model.trim().to_string();
        }
        match self.provider.as_str() {
            "openai" => self.openai_model.clone(),
            "anthropic" => self.anthropic_model.clone(),
            "magpie" => external_ai()
                .map(|ext| ext.model)
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| "auto/deepseek-v4.1-flash".into()),
            _ => "default".into(),
        }
    }

    pub fn api_key(&self) -> String {
        self.api_key_for(&self.provider)
    }

    pub fn api_key_for(&self, provider: &str) -> String {
        if let Some(cp) = self.custom_provider(provider) {
            return cp.api_key.clone();
        }
        if provider == "custom" {
            if let Some(cp) = self.active_custom() {
                return cp.api_key.clone();
            }
        }
        let env_key = match provider {
            "openai" => std::env::var("OPENAI_API_KEY").ok(),
            "anthropic" => std::env::var("ANTHROPIC_API_KEY").ok(),
            "magpie" => std::env::var("MAGPIE_API_KEY").ok(),
            _ => None,
        };
        if let Some(key) = env_key {
            if !key.trim().is_empty() {
                return key;
            }
        }
        match provider {
            "openai" => self.openai_api_key.clone(),
            "anthropic" => self.anthropic_api_key.clone(),
            "magpie" => external_ai().map(|ext| ext.api_key).unwrap_or_default(),
            _ => String::new(),
        }
    }

    pub fn base_url(&self) -> String {
        self.base_url_for(&self.provider)
    }

    pub fn base_url_for(&self, provider: &str) -> String {
        if let Some(cp) = self.custom_provider(provider) {
            return cp.base_url.clone();
        }
        if provider == "custom" {
            if let Some(cp) = self.active_custom() {
                return cp.base_url.clone();
            }
        }
        match provider {
            "openai" => {
                let env = std::env::var("OPENAI_BASE_URL").unwrap_or_default();
                if !env.trim().is_empty() {
                    env
                } else {
                    self.openai_base_url.clone()
                }
            }
            "anthropic" => {
                let env = std::env::var("ANTHROPIC_BASE_URL").unwrap_or_default();
                if !env.trim().is_empty() {
                    env
                } else {
                    self.anthropic_base_url.clone()
                }
            }
            "magpie" => external_ai()
                .map(|ext| ext.base_url)
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// Convert legacy single-endpoint configs into the multi-provider list.
    pub fn migrate_legacy(&mut self) {
        if self.provider == "magpie" {
            return;
        }
        if self.provider == "custom" {
            if let Some(cp) = self.active_custom().cloned() {
                self.active_custom = cp.id.clone();
                self.provider = format!("custom:{}", cp.id);
                if self.model.trim().is_empty() {
                    self.model = cp.model.clone();
                }
                return;
            }
        }
        if self.provider.starts_with("custom:") {
            if self.custom_provider(&self.provider).is_none() {
                self.provider = self
                    .custom_providers
                    .first()
                    .map(|p| format!("custom:{}", p.id))
                    .unwrap_or_else(|| "magpie".into());
            }
            if self.active_custom.is_empty() {
                self.active_custom = self.provider.trim_start_matches("custom:").to_string();
            }
            return;
        }
        if !self.custom_providers.is_empty() {
            let cp = self.active_custom().cloned().unwrap_or_else(|| self.custom_providers[0].clone());
            self.active_custom = cp.id.clone();
            self.provider = format!("custom:{}", cp.id);
            if self.model.trim().is_empty() {
                self.model = cp.model.clone();
            }
            return;
        }
        // Legacy openai / anthropic / CLI provider values.
        let format = if self.provider == "anthropic" { "anthropic" } else { "openai" };
        let (base, key, model) = if format == "anthropic" {
            (self.anthropic_base_url.clone(), self.anthropic_api_key.clone(), self.anthropic_model.clone())
        } else {
            (self.openai_base_url.clone(), self.openai_api_key.clone(), self.openai_model.clone())
        };
        let cp = CustomProvider {
            id: "custom-1".into(),
            name: self.custom_name.trim().to_string(),
            format: format.into(),
            base_url: base,
            api_key: key,
            model,
        };
        self.custom_providers.push(cp.clone());
        self.active_custom = cp.id.clone();
        self.provider = format!("custom:{}", cp.id);
        if self.model.trim().is_empty() {
            self.model = cp.model;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub repos: Vec<String>,
    pub selected_repo: Option<String>,
    pub language: String,
    pub theme: String,
    pub push_after_commit: bool,
    pub auto_stash: bool,
    pub auto_resolve_conflicts: bool,
    /// Tab selected when a repository opens: `commit`, `changes`, `history` or `repo`.
    pub default_tab: String,
    /// Check GitHub Releases for a newer version shortly after launch.
    pub auto_check_updates: bool,
    pub ai: AiSettings,
    /// Per-repository view drafts (AI hint, message edits) are intentionally not
    /// persisted; the plugin kept them in memory too.
    pub collapsed_sidebar: bool,
    /// Last parent directory used by Clone Repository.
    pub last_clone_path: Option<String>,
    /// Last parent directory used by Create New Repository.
    pub last_create_path: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            repos: Vec::new(),
            selected_repo: None,
            language: "zh".into(),
            theme: "system".into(),
            push_after_commit: false,
            auto_stash: true,
            auto_resolve_conflicts: false,
            default_tab: "commit".into(),
            auto_check_updates: true,
            ai: AiSettings::default(),
            collapsed_sidebar: false,
            last_clone_path: None,
            last_create_path: None,
        }
    }
}

impl Config {
    pub fn prefers_zh(&self) -> bool {
        match self.language.as_str() {
            "zh" => true,
            "en" => false,
            _ => {
                let locale = std::env::var("LC_ALL")
                    .or_else(|_| std::env::var("LC_MESSAGES"))
                    .or_else(|_| std::env::var("LANG"))
                    .unwrap_or_default()
                    .to_lowercase();
                locale.contains("zh") || locale.is_empty()
            }
        }
    }

    pub fn config_dir() -> PathBuf {
        if let Ok(dir) = std::env::var("WDX_CONFIG_DIR") {
            if !dir.trim().is_empty() {
                return PathBuf::from(dir);
            }
        }
        if cfg!(target_os = "macos") {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
            PathBuf::from(home).join("Library/Application Support/wdx-git-gui")
        } else if cfg!(target_os = "windows") {
            let base = std::env::var("APPDATA")
                .or_else(|_| std::env::var("USERPROFILE"))
                .unwrap_or_else(|_| ".".into());
            PathBuf::from(base).join("wdx-git-gui")
        } else {
            let base = std::env::var("XDG_CONFIG_HOME")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".config")
                });
            base.join("wdx-git-gui")
        }
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut cfg: Config = serde_json::from_str(&text).unwrap_or_default();
        if let Ok(v) = std::env::var("WDX_AI_PROVIDER") {
            if !v.trim().is_empty() {
                cfg.ai.provider = v.trim().to_string();
            }
        }
        if let Ok(v) = std::env::var("WDX_AI_MODEL") {
            if !v.trim().is_empty() {
                cfg.ai.model = v.trim().to_string();
            }
        }
        // Zero-config default: when no API key is configured but Magpie/OpenCode/Pi
        // is present locally, reuse its endpoint and credentials (never copied here).
        let openai_env_missing = std::env::var("OPENAI_API_KEY")
            .map(|v| v.trim().is_empty())
            .unwrap_or(true);
        if cfg.ai.provider == "openai"
            && cfg.ai.openai_api_key.trim().is_empty()
            && openai_env_missing
        {
            if let Some(ext) = external_ai() {
                cfg.ai.provider = "magpie".into();
                cfg.ai.model = ext.model;
            }
        }
        if cfg.ai.provider == "magpie" && cfg.ai.model.trim().is_empty() {
            if let Some(ext) = external_ai() {
                cfg.ai.model = ext.model;
            }
        }
        cfg.ai.migrate_legacy();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = Self::config_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建配置目录：{e}"))?;
        let path = dir.join("config.json");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("无法写入配置：{e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn ensure_repo(&mut self, path: &str) -> bool {
        let normalized = normalize_repo_path(path);
        if self.repos.iter().any(|p| p == &normalized) {
            return false;
        }
        self.repos.push(normalized);
        true
    }

    pub fn remove_repo(&mut self, path: &str) {
        self.repos.retain(|p| p != path);
        if self.selected_repo.as_deref() == Some(path) {
            self.selected_repo = self.repos.first().cloned();
        }
    }
}

pub fn normalize_repo_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.len() > 1 {
        trimmed.trim_end_matches(['/', '\\']).to_string()
    } else {
        trimmed.to_string()
    }
}

/// Config for tests and headless use that must not touch the user's real file.
#[derive(Debug, Clone, Default)]
pub struct InMemoryConfig(pub HashMap<String, String>);

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wdx-config-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_magpie_from_opencode_config_without_leaking_to_our_settings() {
        let home = tmp_home();
        let oc = home.join(".config/opencode");
        std::fs::create_dir_all(&oc).unwrap();
        std::fs::write(
            oc.join("opencode.json"),
            r#"{
                // jsonc comment
                "model": "magpie/volc-ap/deepseek-v4.1-flash",
                "providers": {
                    "magpie": {
                        "name": "magpie",
                        "package": "aisdk:@ai-sdk/openai-compatible",
                        "settings": { "apiKey": "magpie", "baseURL": "http://127.0.0.1:3425/v1" }
                    }
                }
            }"#,
        )
        .unwrap();
        let ext = detect_external_ai_in(&home, Some(&home.join(".config"))).expect("detected");
        assert_eq!(ext.source, "opencode");
        assert_eq!(ext.base_url, "http://127.0.0.1:3425/v1");
        assert_eq!(ext.api_key, "magpie");
        assert_eq!(ext.model, "volc-ap/deepseek-v4.1-flash");
    }

    #[test]
    fn detects_pi_models_and_merges_magpie_model_list() {
        let home = tmp_home();
        let pi = home.join(".pi/agent");
        std::fs::create_dir_all(&pi).unwrap();
        std::fs::write(
            pi.join("settings.json"),
            r#"{"defaultProvider":"magpie","defaultModel":"n1-strata/gyro-gyro-m"}"#,
        )
        .unwrap();
        std::fs::write(
            pi.join("models.json"),
            r#"{"providers":{"magpie":{"apiKey":"magpie","baseUrl":"http://127.0.0.1:3425/v1","models":[
                {"id":"volc-ap/deepseek-v4.1-flash","name":"DeepSeek V4.1 Flash"},
                {"id":"n1-strata/gyro-gyro-m","name":"Gyro"}
            ]}}}"#,
        )
        .unwrap();
        // Also provide an opencode config pointing at Magpie so the model catalogue merges.
        let oc = home.join(".config/opencode");
        std::fs::create_dir_all(&oc).unwrap();
        std::fs::write(
            oc.join("opencode.json"),
            r#"{"model":"magpie/volc-ap/deepseek-v4.1-flash","providers":{"magpie":{"settings":{"apiKey":"magpie","baseURL":"http://127.0.0.1:3425/v1"}}}}"#,
        )
        .unwrap();
        let ext = detect_external_ai_in(&home, Some(&home.join(".config"))).expect("detected");
        assert_eq!(ext.model, "volc-ap/deepseek-v4.1-flash");
        assert!(ext.models.iter().any(|(id, _)| id == "n1-strata/gyro-gyro-m"));
        assert!(ext.models.iter().any(|(id, _)| id == "volc-ap/deepseek-v4.1-flash"));
    }

    #[test]
    fn falls_back_to_magpie_gateway_when_only_gateway_json_exists() {
        let home = tmp_home();
        let magpie = home.join(".config/magpie");
        std::fs::create_dir_all(&magpie).unwrap();
        std::fs::write(magpie.join("gateway.json"), r#"{"addr":"127.0.0.1:3425"}"#).unwrap();
        let ext = detect_external_ai_in(&home, Some(&home.join(".config"))).expect("detected");
        assert_eq!(ext.source, "magpie");
        assert_eq!(ext.base_url, "http://127.0.0.1:3425/v1");
        assert!(!ext.model.is_empty());
    }

    #[test]
    fn legacy_single_endpoint_migrates_to_custom_provider() {
        let mut ai = AiSettings {
            provider: "anthropic".into(),
            anthropic_api_key: "sk-ant".into(),
            anthropic_base_url: "https://relay.test".into(),
            anthropic_model: "claude-sonnet-4-20250514".into(),
            ..Default::default()
        };
        ai.migrate_legacy();
        assert_eq!(ai.provider, "custom:custom-1");
        assert_eq!(ai.active_custom, "custom-1");
        assert_eq!(ai.custom_providers.len(), 1);
        let cp = &ai.custom_providers[0];
        assert_eq!(cp.format, "anthropic");
        assert_eq!(cp.api_key, "sk-ant");
        assert_eq!(ai.protocol_for(&ai.provider), "anthropic");
        assert_eq!(ai.api_key_for(&ai.provider), "sk-ant");
        assert_eq!(ai.base_url_for(&ai.provider), "https://relay.test");
        assert_eq!(ai.selected_model(), "claude-sonnet-4-20250514");

        // Adding a second custom provider keeps both and resolves independently.
        ai.custom_providers.push(CustomProvider {
            id: "custom-2".into(),
            name: "Second".into(),
            format: "openai".into(),
            base_url: "https://two.test/v1".into(),
            api_key: "sk-two".into(),
            model: "gpt-5".into(),
        });
        let second = "custom:custom-2";
        assert_eq!(ai.protocol_for(second), "openai");
        assert_eq!(ai.api_key_for(second), "sk-two");
        assert_eq!(ai.base_url_for(second), "https://two.test/v1");
        assert_eq!(ai.model_for(second), "gpt-5");
        ai.provider = second.into();
        ai.model = "gpt-5".into();
        assert_eq!(ai.selected_model(), "gpt-5");
    }

    #[test]
    fn older_config_without_default_tab_uses_commit() {
        let cfg: Config = serde_json::from_str(r#"{"language":"en","theme":"dark"}"#).unwrap();
        assert_eq!(cfg.default_tab, "commit");
        assert!(!cfg.collapsed_sidebar);
        let cfg: Config = serde_json::from_str(r#"{"default_tab":"history","collapsed_sidebar":true}"#).unwrap();
        assert_eq!(cfg.default_tab, "history");
        assert!(cfg.collapsed_sidebar);
    }
}
