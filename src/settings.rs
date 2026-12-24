//! LLM settings edited from the Settings panel and saved in the SQLite store.
//! API keys are encrypted with Windows DPAPI (tied to the current Windows user) and never leave the
//! Rust side: `public()` replaces them with a hint.
//!
//! Precedence: built-in defaults < environment variables < saved settings.

use crate::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub struct ProviderInfo {
    pub name: &'static str,
    pub label: &'static str,
    pub local: bool,
    pub url: &'static str,
    pub model: &'static str,
    pub use_proxy: bool,
    pub key_env: &'static [&'static str],
    /// The highest temperature the service accepts (the lowest is 0).
    pub temp_max: f64,
}

/// The provider for an organisation's own OpenAI-compatible server (a sovereign-AI platform, vLLM, an API
/// gateway). It has no default address or model: the user enters them.
pub const CUSTOM: &str = "custom";

/// In the order the Settings panel shows them.
pub const PROVIDERS: [ProviderInfo; 6] = [
    ProviderInfo { name: "ollama", label: "Ollama", local: true, url: "http://localhost:11434",
                   model: "qwen3:8b", use_proxy: false, key_env: &[], temp_max: 2.0 },
    ProviderInfo { name: "openai", label: "OpenAI ChatGPT", local: false, url: "https://api.openai.com/v1",
                   model: "gpt-5.1", use_proxy: true, key_env: &["OPENAI_API_KEY"], temp_max: 2.0 },
    ProviderInfo { name: "anthropic", label: "Anthropic Claude", local: false, url: "https://api.anthropic.com/v1",
                   model: "claude-opus-5-5", use_proxy: true, key_env: &["ANTHROPIC_API_KEY"], temp_max: 1.0 },
    ProviderInfo { name: "gemini", label: "Google Gemini", local: false,
                   url: "https://generativelanguage.googleapis.com/v1beta/openai", model: "gemini-2.5-flash",
                   use_proxy: true, key_env: &["GEMINI_API_KEY", "GOOGLE_API_KEY"], temp_max: 2.0 },
    ProviderInfo { name: "kimi", label: "Moonshot Kimi", local: false, url: "https://api.moonshot.ai/v1",
                   model: "kimi-k3", use_proxy: true, key_env: &["MOONSHOT_API_KEY", "KIMI_API_KEY"], temp_max: 1.0 },
    // `local: false`: mail leaves this PC for a server the app knows nothing about, so Settings says where it goes.
    ProviderInfo { name: CUSTOM, label: "Custom LLM", local: false, url: "", model: "",
                   use_proxy: true, key_env: &["CUSTOM_LLM_API_KEY"], temp_max: 2.0 },
];

pub fn provider_info(name: &str) -> Option<&'static ProviderInfo> {
    PROVIDERS.iter().find(|p| p.name == name)
}

/// Each provider's temperature until the user sets one: low, for factual email work.
pub const DEFAULT_TEMPERATURE: f64 = 0.2;

fn default_temperature() -> f64 {
    DEFAULT_TEMPERATURE
}

/// How a provider's model takes the temperature.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TempRule {
    /// Sent as set, from 0 to this maximum.
    Range(f64),
    /// Never sent: the service uses its own value (shown in Settings when known), for the reason given.
    Fixed(Option<f64>, &'static str),
}

/// OpenAI reasoning models (GPT-5 family, o-series) accept only the default temperature.
pub fn openai_fixed_temperature(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    m.starts_with("gpt-5") || (m.starts_with('o') && m[1..].starts_with(|c: char| c.is_ascii_digit()))
}

/// Gemini 3 and later: "gemini-3…", "gemini-4-…" (Google advises keeping their default temperature; newer
/// models ignore the setting).
fn gemini_default_temperature(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    let m = m.trim_start_matches("models/");
    m.strip_prefix("gemini-").map(|rest| rest.chars().take_while(char::is_ascii_digit).collect::<String>())
        .and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| n >= 3)
}

/// The temperature rule for `model` on `provider`: each service, and some models, decide it themselves.
pub fn temperature_rule(provider: &str, model: &str) -> TempRule {
    let max = provider_info(provider).map_or(2.0, |p| p.temp_max);
    match provider {
        "anthropic" => TempRule::Fixed(None, "Claude chooses its own temperature: the Claude API version the app uses doesn't take one."),
        "kimi" => TempRule::Fixed(Some(1.0), "Moonshot fixes the temperature of its current Kimi models (1) and refuses other values, so the app doesn't send one."),
        "openai" if openai_fixed_temperature(model) => TempRule::Fixed(Some(1.0), "GPT-5 and o-series models accept only their default temperature (1)."),
        "gemini" if gemini_default_temperature(model) => TempRule::Fixed(Some(1.0), "Gemini 3 and later models work best at Google's default temperature (1), and the newest ignore the setting."),
        _ => TempRule::Range(max),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProviderCfg {
    pub url: String,
    pub model: String,
    pub use_proxy: bool,
    #[serde(default)]
    pub proxy_url: String,
    /// This provider's own temperature (sent only when its model takes one: `temperature_rule`).
    #[serde(default = "default_temperature")]
    pub temperature: f64,
    /// The most tokens the server accepts in one prompt (0 = not known). Prompts are fitted to it
    /// (`budget`); a custom server's refusal of a longer prompt fills it in (`remember_prompt_limit`).
    #[serde(default)]
    pub prompt_limit: u32,
    #[serde(skip)]
    pub api_key: String,
}

/// A prompt limit from the form, a file or a server: 0 (not known), else at least 256 tokens.
fn prompt_limit_value(n: f64) -> u32 {
    if n.is_nan() || n < 1.0 { 0 } else { (n as i64).clamp(256, 10_000_000) as u32 }
}

/// Voice input in the chat panel. The recording is turned into text by Google Gemini (with the Gemini
/// provider's API key, URL and proxy) or by an Ollama server (the Ollama provider's server unless another
/// is set here, with its proxy setting), whichever provider answers the chat.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VoiceCfg {
    /// "gemini", "ollama", or "off" to hide the microphone button.
    pub engine: String,
    /// Gemini model for transcription; empty = the Gemini provider's model.
    pub model: String,
    /// Ollama model for transcription: one whose capabilities include "audio". Empty = not chosen yet.
    pub ollama_model: String,
    /// Ollama server for transcription; empty = the Ollama provider's server.
    pub ollama_url: String,
    /// What the user speaks: "auto" (Arabic, English or both mixed), "ar" or "en".
    pub language: String,
    /// Send the transcript at once instead of leaving it in the box to check first.
    pub auto_send: bool,
    /// Send frequent correspondents' names and the department keywords with each recording, so names come
    /// out spelled as in the mailbox.
    pub name_hints: bool,
}

pub const VOICE_ENGINES: [&str; 3] = ["gemini", "ollama", "off"];
pub const VOICE_LANGUAGES: [&str; 3] = ["auto", "ar", "en"];

impl Default for VoiceCfg {
    fn default() -> Self {
        VoiceCfg { engine: "gemini".into(), model: String::new(), ollama_model: String::new(), ollama_url: String::new(),
                   language: "auto".into(), auto_send: false, name_hints: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    pub provider: String,
    pub num_ctx: u32,
    #[serde(default)]
    pub think: String,
    #[serde(default)]
    pub user_name: String,
    pub providers: BTreeMap<String, ProviderCfg>,
    #[serde(default)]
    pub voice: VoiceCfg,
}

impl Config {
    pub fn active(&self) -> &ProviderCfg {
        &self.providers[&self.provider]
    }

    /// The temperature to send to the active provider and model, or None when it decides itself.
    pub fn temperature(&self) -> Option<f64> {
        match temperature_rule(&self.provider, &self.active().model) {
            TempRule::Range(max) => Some(self.active().temperature.clamp(0.0, max)),
            TempRule::Fixed(..) => None,
        }
    }

    /// The model that transcribes voice input with the chosen engine ("" = no Ollama model chosen yet).
    pub fn voice_model(&self) -> String {
        match (self.voice.engine.as_str(), self.voice.model.trim()) {
            ("ollama", _) => self.voice.ollama_model.trim().to_string(),
            (_, "") => self.providers["gemini"].model.clone(),
            (_, m) => m.to_string(),
        }
    }

    /// The Ollama server that transcribes voice input.
    pub fn voice_ollama_url(&self) -> String {
        match self.voice.ollama_url.trim() {
            "" => self.providers["ollama"].url.clone(),
            u => u.to_string(),
        }
    }
}

/// A server URL from the Settings panel: trimmed, without a trailing slash, http(s) only.
fn clean_url(u: &str, what: &str) -> Result<String, String> {
    let u = u.trim().trim_end_matches('/');
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        return Err(format!("{what}: URL must start with http:// or https://"));
    }
    Ok(u.into())
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn env_defaults() -> Config {
    defaults_from(env)
}

/// Built-in defaults, overridden by the given environment lookup.
fn defaults_from(env: impl Fn(&str) -> Option<String>) -> Config {
    let mut providers = BTreeMap::new();
    for p in &PROVIDERS {
        providers.insert(p.name.to_string(), ProviderCfg {
            url: p.url.into(),
            model: p.model.into(),
            use_proxy: p.use_proxy,
            proxy_url: String::new(),
            temperature: DEFAULT_TEMPERATURE,
            prompt_limit: 0,
            api_key: p.key_env.iter().find_map(|n| env(n)).unwrap_or_default(),
        });
    }
    let o = providers.get_mut("ollama").unwrap();
    if let Some(u) = env("OLLAMA_URL") { o.url = u; }
    if let Some(m) = env("OLLAMA_MODEL") { o.model = m; }
    o.use_proxy = env("OLLAMA_USE_PROXY").as_deref() == Some("1");
    let c = providers.get_mut(CUSTOM).unwrap();
    if let Some(u) = env("CUSTOM_LLM_URL") { c.url = u.trim().trim_end_matches('/').into(); }
    if let Some(m) = env("CUSTOM_LLM_MODEL") { c.model = m.trim().into(); }
    if let Some(n) = env("CUSTOM_LLM_PROMPT_LIMIT").and_then(|v| v.trim().parse::<f64>().ok()) { c.prompt_limit = prompt_limit_value(n); }
    let provider = env("INBOX_CHAT_PROVIDER").filter(|p| provider_info(p).is_some()).unwrap_or_else(|| "ollama".into());
    Config {
        provider,
        num_ctx: env("OLLAMA_NUM_CTX").and_then(|v| v.parse().ok()).unwrap_or(16384),
        think: env("OLLAMA_THINK").unwrap_or_default(),
        user_name: env("INBOX_CHAT_USER").unwrap_or_default(),
        providers,
        voice: VoiceCfg::default(),
    }
}

fn apply_voice(v: &mut VoiceCfg, patch: &Value) -> Result<(), String> {
    let Some(obj) = patch.as_object() else { return Err("voice must be a JSON object".into()) };
    let flag = |name: &str| obj.get(name).map(|b| b.as_bool().ok_or(format!("voice.{name} must be true or false"))).transpose();
    if let Some(e) = obj.get("engine") {
        let e = e.as_str().unwrap_or_default();
        if !VOICE_ENGINES.contains(&e) {
            return Err(format!("Unknown voice engine '{e}'. Choose: {}", VOICE_ENGINES.join(", ")));
        }
        v.engine = e.into();
    }
    for (name, field) in [("model", &mut v.model), ("ollama_model", &mut v.ollama_model)] {
        if let Some(m) = obj.get(name) {
            *field = m.as_str().unwrap_or_default().trim().chars().take(100).collect();
        }
    }
    if let Some(u) = obj.get("ollama_url") {
        let u = u.as_str().unwrap_or_default().trim();
        v.ollama_url = if u.is_empty() { String::new() } else { clean_url(u, "Voice input server")? };
    }
    if let Some(l) = obj.get("language") {
        let l = l.as_str().unwrap_or_default();
        if !VOICE_LANGUAGES.contains(&l) {
            return Err(format!("voice.language must be one of: {}", VOICE_LANGUAGES.join(", ")));
        }
        v.language = l.into();
    }
    if let Some(b) = flag("auto_send")? {
        v.auto_send = b;
    }
    if let Some(b) = flag("name_hints")? {
        v.name_hints = b;
    }
    Ok(())
}

/// Merge a (partial) JSON patch into `cfg`, validating every field.
pub fn apply_patch(cfg: &mut Config, patch: &Value) -> Result<(), String> {
    let Some(obj) = patch.as_object() else { return Err("settings must be a JSON object".into()) };
    if let Some(p) = obj.get("provider") {
        let p = p.as_str().unwrap_or_default();
        if provider_info(p).is_none() {
            let names: Vec<&str> = PROVIDERS.iter().map(|p| p.name).collect();
            return Err(format!("Unknown provider '{p}'. Choose: {}", names.join(", ")));
        }
        cfg.provider = p.into();
    }
    // One temperature for every provider: settings saved or exported by version 0.4 and earlier. Each
    // provider now keeps its own (providers.<name>.temperature, below, wins).
    if let Some(t) = obj.get("temperature") {
        let t = t.as_f64().ok_or("temperature must be a number")?;
        for (name, p) in cfg.providers.iter_mut() {
            p.temperature = t.clamp(0.0, provider_info(name).map_or(2.0, |i| i.temp_max));
        }
    }
    if let Some(n) = obj.get("num_ctx") {
        let n = n.as_f64().ok_or("num_ctx must be a number")?;
        cfg.num_ctx = (n as i64).clamp(2048, 262_144) as u32;
    }
    if let Some(t) = obj.get("think") {
        let t = t.as_str().unwrap_or_default().to_lowercase();
        if !["", "true", "false"].contains(&t.as_str()) {
            return Err("think must be '', 'true' or 'false'".into());
        }
        cfg.think = t;
    }
    if let Some(u) = obj.get("user_name") {
        cfg.user_name = u.as_str().unwrap_or_default().trim().chars().take(100).collect();
    }
    if let Some(v) = obj.get("voice") {
        apply_voice(&mut cfg.voice, v)?;
    }
    if let Some(provs) = obj.get("providers").and_then(Value::as_object) {
        for (name, p) in provs {
            let info = provider_info(name).ok_or_else(|| format!("Unknown provider '{name}'"))?;
            let cur = cfg.providers.get_mut(name).expect("all providers present");
            if let Some(u) = p.get("url") {
                let u = u.as_str().unwrap_or_default().trim();
                let u = if u.is_empty() { info.url } else { u };
                // Only the custom provider has no default address: empty until the user enters one.
                cur.url = if u.is_empty() { String::new() } else { clean_url(u, info.label)? };
            }
            if let Some(t) = p.get("temperature") {
                let t = t.as_f64().ok_or_else(|| format!("{name}: temperature must be a number"))?;
                cur.temperature = t.clamp(0.0, info.temp_max);
            }
            if let Some(m) = p.get("model") {
                let m = m.as_str().unwrap_or_default().trim();
                cur.model = if m.is_empty() { info.model.into() } else { m.into() };
            }
            if let Some(b) = p.get("use_proxy") {
                cur.use_proxy = b.as_bool().unwrap_or(false);
            }
            if let Some(x) = p.get("proxy_url") {
                cur.proxy_url = x.as_str().unwrap_or_default().trim().into();
            }
            if let Some(n) = p.get("prompt_limit") {
                let n = if n.is_null() { 0.0 } else {
                    n.as_f64().ok_or_else(|| format!("{}: the prompt limit must be a number of tokens", info.label))?
                };
                cur.prompt_limit = prompt_limit_value(n);
            }
            // An empty api_key means "keep the current one"; clearing is explicit.
            if p.get("clear_api_key").and_then(Value::as_bool).unwrap_or(false) {
                cur.api_key.clear();
            } else if let Some(k) = p.get("api_key").and_then(Value::as_str).map(str::trim).filter(|k| !k.is_empty()) {
                cur.api_key = k.into();
            }
        }
    }
    Ok(())
}

/// Saved settings without the providers this version doesn't know (saved by a newer version, e.g. after
/// going back to an older exe), and their names. Otherwise one unknown provider would stop every provider
/// after it, alphabetically, from loading.
fn known_providers_only(mut v: Value) -> (Value, Vec<String>) {
    let mut newer = Vec::new();
    if let Some(o) = v.as_object_mut() {
        if let Some(provs) = o.get_mut("providers").and_then(Value::as_object_mut) {
            newer = provs.keys().filter(|k| provider_info(k).is_none()).cloned().collect();
            for k in &newer {
                provs.remove(k);
            }
        }
        if let Some(p) = o.get("provider").and_then(Value::as_str).filter(|p| provider_info(p).is_none()).map(String::from) {
            o.remove("provider");
            if !newer.contains(&p) {
                newer.push(p);
            }
        }
    }
    (v, newer)
}

/// What saving needs beyond `apply_patch`: the custom provider, when it is the one chosen, needs its server's
/// address and a model. (The Settings form loads the model list from the address it is given, so a preview
/// may still lack the model.)
pub fn check_ready(cfg: &Config) -> Result<(), String> {
    if cfg.provider == CUSTOM {
        let c = &cfg.providers[CUSTOM];
        if c.url.is_empty() {
            return Err("Custom LLM: enter your server's address, for example https://ai.example.com/v1/chat/completions.".into());
        }
        if c.model.trim().is_empty() {
            return Err("Custom LLM: choose a model (⟳ Refresh lists the server's models) or type its name.".into());
        }
    }
    Ok(())
}

pub struct Settings {
    store: Arc<Store>,
    data: Mutex<Config>,
    pub load_error: Option<String>,
}

const KV_KEY: &str = "llm_settings";

impl Settings {
    pub fn load(store: Arc<Store>) -> Self {
        Self::load_over(store, env_defaults())
    }

    /// Saved settings on top of `cfg` (tests use defaults without the environment).
    fn load_over(store: Arc<Store>, mut cfg: Config) -> Self {
        let mut load_error = None;
        match store.kv_get(KV_KEY) {
            Ok(Some(saved)) => match serde_json::from_str::<Value>(&saved) {
                Ok(v) => {
                    let (v, newer) = known_providers_only(v);
                    if let Err(e) = apply_patch(&mut cfg, &v) {
                        load_error = Some(format!("Saved settings ignored in part: {e}"));
                    } else if !newer.is_empty() {
                        load_error = Some(format!("Settings saved by a newer version of Inbox Chat for {} are ignored here.",
                                                  newer.join(", ")));
                    }
                }
                Err(e) => load_error = Some(format!("Saved settings unreadable: {e}")),
            },
            Ok(None) => {}
            Err(e) => load_error = Some(format!("Could not read settings: {e}")),
        }
        for (name, p) in cfg.providers.iter_mut() {
            match store.secret_get(name) {
                Ok(Some(blob)) => match dpapi::unprotect(&blob) {
                    Ok(key) => p.api_key = key,
                    Err(e) => load_error = Some(format!("Could not decrypt the {name} API key: {e}")),
                },
                Ok(None) => {}
                Err(e) => load_error = Some(format!("Could not read the {name} API key: {e}")),
            }
        }
        Settings { store, data: Mutex::new(cfg), load_error }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Config> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> Config {
        self.lock().clone()
    }

    /// Settings with `patch` applied, without saving (used by "Test connection").
    pub fn preview(&self, patch: &Value) -> Result<Config, String> {
        let mut cfg = self.get();
        apply_patch(&mut cfg, patch)?;
        Ok(cfg)
    }

    pub fn update(&self, patch: &Value) -> Result<Value, String> {
        let mut guard = self.lock();
        let mut cfg = guard.clone();
        apply_patch(&mut cfg, patch)?;
        check_ready(&cfg)?;
        let plain = serde_json::to_string(&cfg).map_err(|e| e.to_string())?; // api_key is #[serde(skip)]
        for (name, p) in &cfg.providers {
            if p.api_key == guard.providers[name].api_key && self.store.secret_get(name).ok().flatten().is_some() {
                continue; // unchanged and already saved
            }
            if p.api_key.is_empty() {
                self.store.secret_delete(name).map_err(|e| format!("Could not save settings: {e}"))?;
            } else {
                let blob = dpapi::protect(&p.api_key).map_err(|e| format!("Could not encrypt the API key: {e}"))?;
                self.store.secret_set(name, &blob).map_err(|e| format!("Could not save settings: {e}"))?;
            }
        }
        self.store.kv_set(KV_KEY, &plain).map_err(|e| format!("Could not save settings: {e}"))?;
        *guard = cfg;
        drop(guard);
        Ok(self.public())
    }

    /// Save a prompt limit a server stated when it refused a prompt as too long (`Backend::stated_limit`), so
    /// later prompts fit from the start and Settings shows it. Only while `provider` still points at the
    /// server (`url`, as entered) that said it, and not before settings were first saved (the first-run
    /// welcome would no longer show). Returns whether it was saved.
    pub fn remember_prompt_limit(&self, provider: &str, url: &str, tokens: u32) -> Result<bool, String> {
        if self.never_saved() {
            return Ok(false);
        }
        let tokens = prompt_limit_value(tokens as f64);
        let mut guard = self.lock();
        match guard.providers.get(provider) {
            Some(p) if p.url == url && p.prompt_limit != tokens => {}
            _ => return Ok(false),
        }
        let mut cfg = guard.clone();
        cfg.providers.get_mut(provider).expect("checked above").prompt_limit = tokens;
        let plain = serde_json::to_string(&cfg).map_err(|e| e.to_string())?;
        self.store.kv_set(KV_KEY, &plain).map_err(|e| format!("Could not save settings: {e}"))?;
        *guard = cfg;
        Ok(true)
    }

    /// True until settings have been saved once on this PC (first start of a new installation).
    pub fn never_saved(&self) -> bool {
        self.store.kv_get(KV_KEY).ok().flatten().is_none()
    }

    /// The LLM settings for a settings file. API keys only when asked for: they are then in plain text.
    pub fn export(&self, include_keys: bool) -> Value {
        let cfg = self.get();
        let providers: serde_json::Map<String, Value> = PROVIDERS.iter().map(|info| {
            let p = &cfg.providers[info.name];
            let mut v = json!({"url": p.url, "model": p.model, "use_proxy": p.use_proxy, "proxy_url": p.proxy_url,
                               "temperature": p.temperature});
            if p.prompt_limit > 0 {
                v["prompt_limit"] = json!(p.prompt_limit);
            }
            if include_keys && !p.api_key.is_empty() {
                v["api_key"] = json!(p.api_key);
            }
            (info.name.to_string(), v)
        }).collect();
        json!({"provider": cfg.provider, "num_ctx": cfg.num_ctx, "think": cfg.think,
               "user_name": cfg.user_name, "providers": providers, "voice": cfg.voice})
    }
    /// Settings safe to send to the web view: API keys replaced by a hint.
    pub fn public(&self) -> Value {
        let cfg = self.get();
        let mut provs = serde_json::Map::new();
        for (name, p) in &cfg.providers {
            let info = provider_info(name).unwrap();
            let key = &p.api_key;
            let n = key.chars().count();
            let hint = if n >= 8 {
                format!("…{}", key.chars().skip(n - 4).collect::<String>())
            } else if n > 0 { "set".into() } else { String::new() };
            provs.insert(name.clone(), json!({
                "needs_key": !info.key_env.is_empty(),
                "url": p.url, "model": p.model, "use_proxy": p.use_proxy, "proxy_url": p.proxy_url,
                "temperature": p.temperature, "temperature_rule": temperature_rule_json(name, &p.model),
                "prompt_limit": p.prompt_limit, "has_api_key": !key.is_empty(), "api_key_hint": hint,
                "label": info.label, "local": info.local, "default_url": info.url, "default_model": info.model,
            }));
        }
        let mut voice = json!(cfg.voice);
        voice["effective_model"] = json!(cfg.voice_model());
        voice["has_key"] = json!(!cfg.providers["gemini"].api_key.is_empty());
        voice["effective_ollama_url"] = json!(cfg.voice_ollama_url());
        let mut out = json!({
            "provider": cfg.provider, "num_ctx": cfg.num_ctx,
            "think": cfg.think, "user_name": cfg.user_name, "providers": provs,
            "order": PROVIDERS.iter().map(|p| p.name).collect::<Vec<_>>(),
            "config_file": self.store.path.display().to_string(),
            "voice": voice,
        });
        if let Some(e) = &self.load_error {
            out["load_error"] = json!(e);
        }
        out
    }
}

/// The temperature rule for the Settings panel: {"fixed": false, "max"} or {"fixed": true, "value", "note"}.
pub fn temperature_rule_json(provider: &str, model: &str) -> Value {
    match temperature_rule(provider, model) {
        TempRule::Range(max) => json!({"fixed": false, "max": max}),
        TempRule::Fixed(value, note) => json!({"fixed": true, "value": value, "note": note}),
    }
}

/// Windows DPAPI: encrypts for the current Windows user.
pub mod dpapi {
    #[cfg(windows)]
    pub fn protect(secret: &str) -> Result<Vec<u8>, String> {
        use windows::core::w;
        use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
        let data = secret.as_bytes();
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(&input, w!("InboxChat"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                .map_err(|e| e.message().to_string())?;
            Ok(take_blob(out))
        }
    }

    #[cfg(windows)]
    pub fn unprotect(blob: &[u8]) -> Result<String, String> {
        use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
        let input = CRYPT_INTEGER_BLOB { cbData: blob.len() as u32, pbData: blob.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                .map_err(|e| e.message().to_string())?;
            String::from_utf8(take_blob(out)).map_err(|e| e.to_string())
        }
    }

    #[cfg(windows)]
    unsafe fn take_blob(b: windows::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB) -> Vec<u8> {
        use windows::Win32::Foundation::{LocalFree, HLOCAL};
        let v = std::slice::from_raw_parts(b.pbData, b.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(b.pbData as _)));
        v
    }

    #[cfg(not(windows))]
    pub fn protect(secret: &str) -> Result<Vec<u8>, String> {
        Ok(secret.as_bytes().to_vec())
    }

    #[cfg(not(windows))]
    pub fn unprotect(blob: &[u8]) -> Result<String, String> {
        String::from_utf8(blob.to_vec()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings with the built-in defaults only, whatever the environment of the test machine.
    fn fresh() -> (Arc<Store>, Settings) {
        let store = Arc::new(Store::in_memory());
        let s = Settings::load_over(store.clone(), defaults_from(|_| None));
        (store, s)
    }

    #[test]
    fn rejects_bad_values_and_keeps_state() {
        let (_, s) = fresh();
        assert!(s.update(&json!({"provider": "chatgpt"})).unwrap_err().contains("Unknown provider"));
        assert!(s.update(&json!({"providers": {"gemini": {"url": "ftp://x"}}})).is_err());
        assert_eq!(s.get().providers["gemini"].url, provider_info("gemini").unwrap().url);
    }

    #[test]
    fn keys_are_encrypted_masked_and_kept() {
        let (store, s) = fresh();
        let key = "test-key-123456";
        let public = s.update(&json!({"provider": "gemini", "providers": {"gemini": {"api_key": key, "url": "https://x/"}}})).unwrap();
        assert!(!public.to_string().contains(key), "key never in public settings");
        assert_eq!(public["providers"]["gemini"]["api_key_hint"], "…3456");
        assert_eq!(public["providers"]["gemini"]["url"], "https://x");
        let blob = store.secret_get("gemini").unwrap().unwrap();
        #[cfg(windows)]
        assert!(!String::from_utf8_lossy(&blob).contains(key), "DPAPI-encrypted at rest");
        assert!(!store.kv_get(KV_KEY).unwrap().unwrap().contains(key), "key not in plain settings");
        s.update(&json!({"providers": {"gemini": {"api_key": ""}}})).unwrap();
        assert_eq!(s.get().providers["gemini"].api_key, key, "empty field keeps key");
        let reloaded = Settings::load_over(store.clone(), defaults_from(|_| None));
        assert_eq!(reloaded.get().provider, "gemini");
        assert_eq!(reloaded.get().providers["gemini"].api_key, key, "key survives restart");
        s.update(&json!({"providers": {"gemini": {"clear_api_key": true}}})).unwrap();
        assert!(store.secret_get("gemini").unwrap().is_none(), "key removed");
    }

    #[test]
    fn generic_defaults_and_export() {
        let (_, s) = fresh();
        let cfg = s.get();
        assert_eq!(cfg.provider, "ollama");
        assert_eq!(cfg.providers["ollama"].url, "http://localhost:11434", "no organisation-specific server by default");
        assert_eq!(cfg.providers.len(), PROVIDERS.len());
        assert!(s.never_saved());
        let public = s.public();
        assert_eq!(public["order"], json!(["ollama", "openai", "anthropic", "gemini", "kimi", "custom"]));
        assert_eq!(public["providers"]["anthropic"]["needs_key"], true);
        assert_eq!(public["providers"]["ollama"]["needs_key"], false);

        s.update(&json!({"provider": "anthropic", "user_name": "Sam",
                         "providers": {"anthropic": {"api_key": "sk-ant-test-1234"}, "openai": {"model": "gpt-x"}}})).unwrap();
        assert!(!s.never_saved());
        let no_keys = s.export(false);
        assert_eq!(no_keys["provider"], "anthropic");
        assert_eq!(no_keys["providers"]["openai"]["model"], "gpt-x");
        assert!(!no_keys.to_string().contains("sk-ant-test"), "keys left out unless asked for");
        assert_eq!(s.export(true)["providers"]["anthropic"]["api_key"], "sk-ant-test-1234");
        assert!(s.export(true)["providers"]["gemini"].get("api_key").is_none(), "no empty keys");

        // An exported file applied to a fresh installation gives the same settings.
        let (_, other) = fresh();
        other.update(&s.export(true)).unwrap();
        assert_eq!(other.get(), s.get());
    }
    #[test]
    fn voice_settings() {
        let (store, s) = fresh();
        let cfg = s.get();
        assert_eq!(cfg.voice, VoiceCfg::default());
        assert_eq!((cfg.voice.engine.as_str(), cfg.voice.language.as_str()), ("gemini", "auto"));
        assert!(!cfg.voice.auto_send && cfg.voice.name_hints, "check before sending; names help by default");
        assert_eq!(cfg.voice_model(), "gemini-2.5-flash", "empty model = the Gemini provider's model");
        let public = s.public();
        assert_eq!((public["voice"]["has_key"].as_bool(), public["voice"]["effective_model"].as_str()), (Some(false), Some("gemini-2.5-flash")));

        for bad in [json!({"voice": {"engine": "whisper"}}), json!({"voice": {"language": "fr"}}),
                    json!({"voice": {"auto_send": "yes"}}), json!({"voice": []})] {
            assert!(s.update(&bad).is_err(), "{bad}");
        }
        assert_eq!(s.get().voice, VoiceCfg::default(), "rejected patches change nothing");

        let public = s.update(&json!({"voice": {"model": " gemini-x-lite ", "language": "ar", "auto_send": true},
                                      "providers": {"gemini": {"api_key": "AIza-test-key"}}})).unwrap();
        assert_eq!(public["voice"]["effective_model"], "gemini-x-lite");
        assert_eq!(public["voice"]["has_key"], true);
        assert!(!public.to_string().contains("AIza-test-key"));
        assert_eq!(s.get().voice.engine, "gemini", "fields left out keep their value");
        let reloaded = Settings::load_over(store, defaults_from(|_| None));
        assert_eq!(reloaded.get().voice, s.get().voice, "saved");
        assert_eq!(s.export(false)["voice"]["language"], "ar", "in settings files");
        s.update(&json!({"voice": {"engine": "off", "model": ""}})).unwrap();
        assert_eq!((s.get().voice.engine.as_str(), s.get().voice_model().as_str()), ("off", "gemini-2.5-flash"));
        // Settings saved by a version without voice input load with the defaults.
        let old: Config = serde_json::from_value(json!({"provider": "ollama", "temperature": 0.2, "num_ctx": 4096,
                                                         "providers": {}})).unwrap();
        assert_eq!(old.voice, VoiceCfg::default());
    }

    #[test]
    fn ollama_voice_engine() {
        let (store, s) = fresh();
        s.update(&json!({"voice": {"engine": "ollama", "ollama_model": " gemma4:e2b "},
                         "providers": {"ollama": {"url": "http://gpu-server:11434"}}})).unwrap();
        let cfg = s.get();
        assert_eq!(cfg.voice_model(), "gemma4:e2b", "the Ollama voice model, not the Gemini one");
        assert_eq!(cfg.voice_ollama_url(), "http://gpu-server:11434", "empty = the Ollama provider's server");
        assert_eq!(cfg.voice.model, "", "the Gemini voice model is kept apart");
        let public = s.public();
        assert_eq!((public["voice"]["effective_model"].as_str(), public["voice"]["effective_ollama_url"].as_str()),
                   (Some("gemma4:e2b"), Some("http://gpu-server:11434")));

        s.update(&json!({"voice": {"ollama_url": " http://speech-box:11434/ "}})).unwrap();
        assert_eq!(s.get().voice_ollama_url(), "http://speech-box:11434", "its own server, trimmed");
        assert!(s.update(&json!({"voice": {"ollama_url": "speech-box:11434"}})).unwrap_err().contains("http://"));
        assert_eq!(s.get().voice.ollama_url, "http://speech-box:11434", "a rejected URL changes nothing");
        s.update(&json!({"voice": {"ollama_url": ""}})).unwrap();
        assert_eq!(s.get().voice_ollama_url(), "http://gpu-server:11434");

        // No model chosen yet: empty, so transcription asks for one instead of guessing.
        s.update(&json!({"voice": {"ollama_model": ""}})).unwrap();
        assert_eq!(s.get().voice_model(), "");
        let reloaded = Settings::load_over(store, defaults_from(|_| None));
        assert_eq!(reloaded.get().voice, s.get().voice, "saved");
        assert_eq!(s.export(false)["voice"]["engine"], "ollama", "in settings files");
    }

    #[test]
    fn temperature_per_provider() {
        let (store, s) = fresh();
        assert!(s.get().providers.values().all(|p| p.temperature == DEFAULT_TEMPERATURE));
        s.update(&json!({"providers": {"gemini": {"temperature": 0.7}, "ollama": {"temperature": 0.1},
                                       "kimi": {"temperature": 1.5}, "openai": {"temperature": 3}}})).unwrap();
        let cfg = s.get();
        let t = |p: &str| cfg.providers[p].temperature;
        assert_eq!((t("gemini"), t("ollama"), t("anthropic")), (0.7, 0.1, DEFAULT_TEMPERATURE), "each provider its own");
        assert_eq!((t("kimi"), t("openai")), (1.0, 2.0), "kept within what each service accepts");
        assert!(s.update(&json!({"providers": {"gemini": {"temperature": "warm"}}})).unwrap_err().contains("must be a number"));

        // What is sent depends on the provider and its model.
        let sent = |provider: &str, model: &str| {
            let mut c = s.get();
            c.provider = provider.into();
            c.providers.get_mut(provider).unwrap().model = model.into();
            c.temperature()
        };
        assert_eq!(sent("gemini", "gemini-2.5-flash"), Some(0.7));
        assert_eq!(sent("ollama", "qwen3:8b"), Some(0.1));
        assert_eq!(sent("openai", "gpt-4.1"), Some(2.0));
        for (p, m) in [("kimi", "kimi-k3"), ("kimi", "moonshot-v1-8k"), ("anthropic", "claude-opus-5-5"), ("openai", "gpt-5.1"),
                       ("openai", "o4-mini"), ("gemini", "gemini-3-flash"), ("gemini", "models/gemini-4-pro")] {
            assert_eq!(sent(p, m), None, "{p} {m}: the service decides");
        }
        assert_eq!(temperature_rule("gemini", "gemini-exp-1206"), TempRule::Range(2.0), "no version number: sent");
        assert_eq!(temperature_rule_json("kimi", "kimi-k3")["value"], 1.0);
        assert_eq!(temperature_rule_json("ollama", "x"), json!({"fixed": false, "max": 2.0}));
        assert_eq!(s.public()["providers"]["kimi"]["temperature_rule"]["fixed"], true);
        assert_eq!(s.public()["providers"]["gemini"]["temperature"], 0.7);

        // Settings files carry each provider's value; the old single value is gone from them.
        let file = s.export(false);
        assert_eq!(file["providers"]["gemini"]["temperature"], 0.7);
        assert!(file.get("temperature").is_none());

        // Settings saved, or files exported, by version 0.4 and earlier had one temperature for all.
        let (_, old) = fresh();
        old.update(&json!({"temperature": 1.5, "providers": {"gemini": {"temperature": 0.3}}})).unwrap();
        let t = |p: &str| old.get().providers[p].temperature;
        assert_eq!((t("ollama"), t("openai"), t("kimi"), t("gemini")), (1.5, 1.5, 1.0, 0.3), "a provider's own value wins");
        store.kv_set(KV_KEY, r#"{"provider": "ollama", "temperature": 0.6, "num_ctx": 8192, "providers": {"ollama": {"url": "http://localhost:11434", "model": "qwen3:8b", "use_proxy": false}}}"#).unwrap();
        let reloaded = Settings::load_over(store, defaults_from(|_| None));
        assert!(reloaded.load_error.is_none(), "{:?}", reloaded.load_error);
        assert!(reloaded.get().providers.values().all(|p| p.temperature == 0.6), "the old value goes to every provider");
    }

    #[test]
    fn custom_provider() {
        let (store, s) = fresh();
        let defaults = s.get();
        let c = &defaults.providers[CUSTOM];
        assert_eq!((c.url.as_str(), c.model.as_str()), ("", ""), "no organisation's server or model by default");
        assert!(c.use_proxy, "like the other remote providers");
        let public = s.public();
        assert_eq!(public["providers"][CUSTOM]["label"], "Custom LLM");
        assert_eq!((public["providers"][CUSTOM]["local"].as_bool(), public["providers"][CUSTOM]["needs_key"].as_bool()),
                   (Some(false), Some(true)), "mail leaves the PC; the key field is shown");

        // Saving with Custom LLM chosen needs the server's address and a model; a preview (the form's model
        // list) doesn't, and other providers' saves don't care that it is empty.
        let err = s.update(&json!({"provider": CUSTOM})).unwrap_err();
        assert!(err.starts_with("Custom LLM:") && err.contains("address"), "{err}");
        assert!(s.preview(&json!({"provider": CUSTOM, "providers": {CUSTOM: {"url": "https://ai.example.com/v1"}}})).is_ok());
        let err = s.update(&json!({"provider": CUSTOM, "providers": {CUSTOM: {"url": "https://ai.example.com/v1"}}})).unwrap_err();
        assert!(err.contains("choose a model"), "{err}");
        assert_eq!(s.get().provider, "ollama", "refused saves change nothing");
        s.update(&json!({"user_name": "Sam", "providers": {CUSTOM: {"url": ""}}})).unwrap();
        assert!(s.update(&json!({"providers": {CUSTOM: {"url": "ai.example.com"}}})).unwrap_err().starts_with("Custom LLM: URL must"));

        // The full chat endpoint is kept as typed (the backend finds the API base); the key is optional.
        s.update(&json!({"provider": CUSTOM, "providers": {CUSTOM: {"url": " https://ai.example.com/v1/chat/completions/ ",
                                                                    "model": " llama-4-70b ", "temperature": 2.5}}})).unwrap();
        let cfg = s.get();
        let c = &cfg.providers[CUSTOM];
        assert_eq!((c.url.as_str(), c.model.as_str(), c.temperature), ("https://ai.example.com/v1/chat/completions", "llama-4-70b", 2.0));
        assert!(c.api_key.is_empty() && check_ready(&cfg).is_ok(), "no key needed to save");
        assert_eq!(cfg.temperature(), Some(2.0), "sent: the app can't know the server's rule");
        s.update(&json!({"providers": {CUSTOM: {"api_key": "sovereign-key-9876"}}})).unwrap();
        assert_eq!(s.public()["providers"][CUSTOM]["api_key_hint"], "…9876");
        assert!(store.secret_get(CUSTOM).unwrap().is_some(), "encrypted like the others");

        // Settings files carry it, and a fresh installation gets the same settings back.
        let file = s.export(true);
        assert_eq!(file["providers"][CUSTOM]["url"], "https://ai.example.com/v1/chat/completions");
        assert!(!s.export(false).to_string().contains("sovereign-key"), "keys only when asked for");
        let (_, other) = fresh();
        other.update(&file).unwrap();
        assert_eq!(other.get(), s.get());
        let reloaded = Settings::load_over(store, defaults_from(|_| None));
        assert_eq!(reloaded.get(), s.get(), "survives a restart");

        // Administrators can preset it.
        let env = |n: &str| match n {
            "CUSTOM_LLM_URL" => Some("http://gpu-server:8000/v1/".to_string()),
            "CUSTOM_LLM_MODEL" => Some("qwen3-32b".to_string()),
            "CUSTOM_LLM_API_KEY" => Some("k".to_string()),
            "INBOX_CHAT_PROVIDER" => Some(CUSTOM.to_string()),
            _ => None,
        };
        let preset = defaults_from(env);
        let c = &preset.providers[CUSTOM];
        assert_eq!((preset.provider.as_str(), c.url.as_str(), c.model.as_str(), c.api_key.as_str()),
                   (CUSTOM, "http://gpu-server:8000/v1", "qwen3-32b", "k"));
        assert!(check_ready(&preset).is_ok());
    }

    #[test]
    fn prompt_limit_from_the_form_files_and_servers() {
        let (store, s) = fresh();
        assert!(s.get().providers.values().all(|p| p.prompt_limit == 0), "not known until entered or learned");
        let url = "https://ai.example.com/v1/chat/completions";
        assert_eq!(s.remember_prompt_limit(CUSTOM, "", 8000), Ok(false), "never saved: the first-run welcome must still show");
        assert!(s.never_saved());
        s.update(&json!({"provider": CUSTOM, "providers": {CUSTOM: {"url": url, "model": "m", "prompt_limit": 16000.6}}})).unwrap();
        assert_eq!(s.get().providers[CUSTOM].prompt_limit, 16000);
        assert_eq!(s.public()["providers"][CUSTOM]["prompt_limit"], 16000);
        for (given, kept) in [(json!(0), 0), (json!(null), 0), (json!(-5), 0), (json!(100), 256), (json!(8000), 8000)] {
            s.update(&json!({"providers": {CUSTOM: {"prompt_limit": given}}})).unwrap();
            assert_eq!(s.get().providers[CUSTOM].prompt_limit, kept);
        }
        let err = s.update(&json!({"providers": {CUSTOM: {"prompt_limit": "many"}}})).unwrap_err();
        assert!(err.contains("prompt limit must be a number"), "{err}");

        // A limit the server stated: saved for the server that said it, once.
        s.update(&json!({"providers": {CUSTOM: {"prompt_limit": 0}}})).unwrap();
        assert_eq!(s.remember_prompt_limit(CUSTOM, "https://other.example.com/v1", 8000), Ok(false), "another server");
        assert_eq!(s.remember_prompt_limit(CUSTOM, url, 8000), Ok(true));
        assert_eq!(s.remember_prompt_limit(CUSTOM, url, 8000), Ok(false), "already saved");
        let reloaded = Settings::load_over(store, defaults_from(|_| None));
        assert_eq!(reloaded.get().providers[CUSTOM].prompt_limit, 8000, "survives a restart");

        // Settings files carry it when there is one; administrators can preset it.
        let file = s.export(false);
        assert_eq!(file["providers"][CUSTOM]["prompt_limit"], 8000);
        assert!(file["providers"]["ollama"].get("prompt_limit").is_none());
        let (_, other) = fresh();
        other.update(&file).unwrap();
        assert_eq!(other.get().providers[CUSTOM].prompt_limit, 8000);
        let preset = defaults_from(|n| (n == "CUSTOM_LLM_PROMPT_LIMIT").then(|| " 8000 ".to_string()));
        assert_eq!(preset.providers[CUSTOM].prompt_limit, 8000);
    }

    #[test]
    fn settings_from_a_newer_version_load() {
        // A newer version saved a provider this one doesn't know, and chose it. "mistral" sorts before
        // "ollama": the providers after it must still load.
        let (store, _) = fresh();
        store.kv_set(KV_KEY, r#"{"provider": "mistral", "num_ctx": 8192, "providers": {
            "mistral": {"url": "https://api.mistral.example/v1", "model": "m", "use_proxy": true},
            "ollama": {"url": "http://gpu-server:11434", "model": "qwen3:14b", "use_proxy": false}}}"#).unwrap();
        let s = Settings::load_over(store, defaults_from(|_| None));
        let cfg = s.get();
        assert_eq!((cfg.providers["ollama"].url.as_str(), cfg.providers["ollama"].model.as_str(), cfg.num_ctx),
                   ("http://gpu-server:11434", "qwen3:14b", 8192), "the known providers and options load");
        assert_eq!(cfg.provider, "ollama", "an unknown chosen provider keeps the default");
        assert!(s.load_error.as_deref().is_some_and(|e| e.contains("newer version") && e.contains("mistral")), "{:?}", s.load_error);
    }

    #[test]
    fn preview_does_not_save() {
        let (_, s) = fresh();
        let cfg = s.preview(&json!({"provider": "kimi"})).unwrap();
        assert_eq!(cfg.provider, "kimi");
        assert_eq!(s.get().provider, "ollama");
    }
}
