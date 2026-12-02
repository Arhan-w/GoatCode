//! Layered configuration:
//!   defaults < ~/.ibex/config.json (or ~/.goatcode/config.json) < ./ibex.json (or ./goatcode.json) < env vars.

use crate::constants::{
    APP_DIR_NAME, DEFAULT_MAX_STEPS, DEFAULT_MAX_TOKENS, DEFAULT_MODEL, LEGACY_APP_DIR_NAME,
    LEGACY_PROJECT_CONFIG_NAME, MCP_FILE_NAME, PROJECT_CONFIG_NAME,
};
use crate::hooks::HooksConfig;
use crate::permissions::PermissionRules;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum WireFormat {
    #[default]
    Openai,
    Claude,
    OpenaiResponses,
    Gemini,
}

impl WireFormat {
    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "claude" | "anthropic" => WireFormat::Claude,
            "openai-responses" | "responses" => WireFormat::OpenaiResponses,
            "gemini" => WireFormat::Gemini,
            _ => WireFormat::Openai,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomEndpoint {
    pub id: String,
    #[serde(alias = "base_url")]
    pub base_url: String,
    #[serde(default)]
    pub format: WireFormat,
    #[serde(default, alias = "api_key_env")]
    pub api_key_env: Option<String>,
    #[serde(default, alias = "api_key")]
    pub api_key: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum McpServerConfig {
    Remote {
        #[serde(rename = "type")]
        kind: String,
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
    Stdio {
        #[serde(rename = "type", default)]
        kind: Option<String>,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteAgentSpec {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusLineSpec {
    pub command: String,
}

#[derive(Debug, Clone)]
pub struct IbexConfig {
    pub model: String,
    pub provider: String,
    pub model_id: String,
    pub max_tokens: u32,
    pub temperature: Option<f64>,
    pub auto_approve: bool,
    pub repos: Vec<String>,
    pub max_steps: usize,
    pub endpoints: BTreeMap<String, CustomEndpoint>,
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
    pub project_mcp_names: HashSet<String>,
    pub plugin_dirs: Vec<String>,
    pub permissions: PermissionRules,
    pub hooks: HooksConfig,
    pub status_line: Option<StatusLineSpec>,
    pub small_model: Option<String>,
    pub cache_prompts: bool,
    pub context_window: Option<u64>,
    pub output_style: Option<String>,
    pub fallback_models: Vec<String>,
    pub plugin_registry_url: Option<String>,
    pub remote_agents: Vec<RemoteAgentSpec>,
    pub budget_usd: Option<f64>,
    pub auto_title: bool,
    pub onboarding_complete: bool,
    pub raw: Map<String, Value>,
}

impl Default for IbexConfig {
    fn default() -> Self {
        let mut cfg = Self {
            model: DEFAULT_MODEL.to_string(),
            provider: "goated-flash".to_string(),
            model_id: "goated-1-flash".to_string(),
            max_tokens: DEFAULT_MAX_TOKENS,
            temperature: None,
            auto_approve: false,
            repos: Vec::new(),
            max_steps: DEFAULT_MAX_STEPS,
            endpoints: BTreeMap::new(),
            mcp_servers: BTreeMap::new(),
            project_mcp_names: HashSet::new(),
            plugin_dirs: Vec::new(),
            permissions: PermissionRules::default(),
            hooks: HooksConfig::default(),
            status_line: None,
            small_model: None,
            cache_prompts: true,
            context_window: None,
            output_style: None,
            fallback_models: Vec::new(),
            plugin_registry_url: None,
            remote_agents: Vec::new(),
            budget_usd: None,
            auto_title: false,
            onboarding_complete: false,
            raw: Map::new(),
        };
        split_model(&mut cfg);
        cfg
    }
}

pub fn expand_model_alias(model: &str) -> String {
    match model.trim().to_lowercase().as_str() {
        "sonnet" => "anthropic/claude-sonnet-4-5".to_string(),
        "opus" => "anthropic/claude-opus-4-1".to_string(),
        "haiku" => "anthropic/claude-haiku-4-5".to_string(),
        "gpt" | "codex" => "openai/gpt-5-codex".to_string(),
        "gemini" => "gemini/gemini-2.5-pro".to_string(),
        "grok" => "xai/grok-4".to_string(),
        "deepseek" => "deepseek/deepseek-chat".to_string(),
        "flash" | "goated" => "goated-flash/goated-1-flash".to_string(),
        _ => model.to_string(),
    }
}

pub fn split_model(cfg: &mut IbexConfig) {
    cfg.model = expand_model_alias(&cfg.model);
    if let Some((prov, id)) = cfg.model.split_once('/') {
        if !prov.is_empty() {
            cfg.provider = prov.to_string();
            cfg.model_id = id.to_string();
            return;
        }
    }
    cfg.provider = "openai".to_string();
    cfg.model_id = cfg.model.clone();
}

/// Resolve the user config/state directory (`IBEX_HOME` > `GOATCODE_HOME` > `~/.ibex`,
/// falling back to existing `~/.goatcode` if `~/.ibex` does not exist yet).
pub fn app_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("IBEX_HOME").or_else(|_| std::env::var("GOATCODE_HOME")) {
        if !custom.trim().is_empty() {
            let p = PathBuf::from(custom);
            let _ = fs::create_dir_all(&p);
            return p;
        }
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let ibex = home.join(APP_DIR_NAME);
    let legacy = home.join(LEGACY_APP_DIR_NAME);
    let chosen = if ibex.exists() || !legacy.exists() {
        ibex
    } else {
        legacy
    };
    let _ = fs::create_dir_all(&chosen);
    chosen
}

pub fn config_path() -> PathBuf {
    app_dir().join("config.json")
}

fn read_json_map(path: &Path) -> Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn merge_map(dst: &mut Map<String, Value>, src: Map<String, Value>) {
    for (k, v) in src {
        dst.insert(k, v);
    }
}

pub fn load_config(cwd: Option<&Path>) -> IbexConfig {
    let mut merged = read_json_map(&config_path());
    if let Some(dir) = cwd {
        let legacy_proj = dir.join(LEGACY_PROJECT_CONFIG_NAME);
        if legacy_proj.exists() {
            merge_map(&mut merged, read_json_map(&legacy_proj));
        }
        let proj = dir.join(PROJECT_CONFIG_NAME);
        if proj.exists() {
            merge_map(&mut merged, read_json_map(&proj));
        }
    }

    let mut cfg = IbexConfig::default();
    if let Some(s) = merged.get("model").and_then(|v| v.as_str()) {
        cfg.model = s.to_string();
    }
    if let Some(n) = merged
        .get("max_tokens")
        .or_else(|| merged.get("maxTokens"))
        .and_then(|v| v.as_u64())
    {
        cfg.max_tokens = n as u32;
    }
    if let Some(t) = merged.get("temperature").and_then(|v| v.as_f64()) {
        cfg.temperature = Some(t);
    }
    if let Some(b) = merged
        .get("auto_approve")
        .or_else(|| merged.get("autoApprove"))
        .and_then(|v| v.as_bool())
    {
        cfg.auto_approve = b;
    }
    if let Some(n) = merged
        .get("max_steps")
        .or_else(|| merged.get("maxSteps"))
        .and_then(|v| v.as_u64())
    {
        cfg.max_steps = n as usize;
    }
    if let Some(arr) = merged.get("repos").and_then(|v| v.as_array()) {
        cfg.repos = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
    }
    if let Some(arr) = merged
        .get("fallback_models")
        .or_else(|| merged.get("fallbackModels"))
        .and_then(|v| v.as_array())
    {
        cfg.fallback_models = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
    }
    if let Some(s) = merged
        .get("small_model")
        .or_else(|| merged.get("smallModel"))
        .and_then(|v| v.as_str())
    {
        cfg.small_model = Some(s.to_string());
    }
    if let Some(b) = merged
        .get("cache_prompts")
        .or_else(|| merged.get("cachePrompts"))
        .and_then(|v| v.as_bool())
    {
        cfg.cache_prompts = b;
    }
    if let Some(w) = merged
        .get("context_window")
        .or_else(|| merged.get("contextWindow"))
        .and_then(|v| v.as_u64())
    {
        cfg.context_window = Some(w);
    }
    if let Some(s) = merged
        .get("output_style")
        .or_else(|| merged.get("outputStyle"))
        .and_then(|v| v.as_str())
    {
        cfg.output_style = Some(s.to_string());
    }
    if let Some(b) = merged
        .get("budget_usd")
        .or_else(|| merged.get("budgetUsd"))
        .and_then(|v| v.as_f64())
    {
        cfg.budget_usd = Some(b);
    }
    if let Some(b) = merged
        .get("auto_title")
        .or_else(|| merged.get("autoTitle"))
        .and_then(|v| v.as_bool())
    {
        cfg.auto_title = b;
    }
    if let Some(b) = merged
        .get("onboarding_complete")
        .or_else(|| merged.get("onboardingComplete"))
        .and_then(|v| v.as_bool())
    {
        cfg.onboarding_complete = b;
    }
    if let Some(arr) = merged
        .get("pluginDirs")
        .or_else(|| merged.get("plugin_dirs"))
        .or_else(|| merged.get("plugins"))
        .and_then(|v| v.as_array())
    {
        cfg.plugin_dirs = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
    }
    if let Some(obj) = merged.get("endpoints").and_then(|v| v.as_object()) {
        for (id, val) in obj {
            if let Ok(mut ep) = serde_json::from_value::<CustomEndpoint>(val.clone()) {
                ep.id = id.clone();
                if ep.label.is_empty() {
                    ep.label = id.clone();
                }
                ep.base_url = ep.base_url.trim_end_matches('/').to_string();
                cfg.endpoints.insert(id.clone(), ep);
            }
        }
    }
    if let Some(obj) = merged
        .get("mcpServers")
        .or_else(|| merged.get("mcp_servers"))
        .and_then(|v| v.as_object())
    {
        for (name, val) in obj {
            if let Ok(srv) = serde_json::from_value::<McpServerConfig>(val.clone()) {
                cfg.mcp_servers.insert(name.clone(), srv);
            }
        }
    }
    if let Some(dir) = cwd {
        let mcp_file = read_json_map(&dir.join(MCP_FILE_NAME));
        if let Some(obj) = mcp_file.get("mcpServers").and_then(|v| v.as_object()) {
            for (name, val) in obj {
                if let Ok(srv) = serde_json::from_value::<McpServerConfig>(val.clone()) {
                    cfg.project_mcp_names.insert(name.clone());
                    cfg.mcp_servers.insert(name.clone(), srv);
                }
            }
        }
    }
    if let Some(v) = merged.get("permissions") {
        if let Ok(rules) = serde_json::from_value::<PermissionRules>(v.clone()) {
            cfg.permissions = rules;
        }
    }
    if let Some(v) = merged.get("hooks") {
        if let Ok(h) = serde_json::from_value::<HooksConfig>(v.clone()) {
            cfg.hooks = h;
        }
    }
    if let Some(v) = merged
        .get("remoteAgents")
        .or_else(|| merged.get("remote_agents"))
    {
        if let Ok(r) = serde_json::from_value::<Vec<RemoteAgentSpec>>(v.clone()) {
            cfg.remote_agents = r;
        }
    }
    if let Some(v) = merged
        .get("statusLine")
        .or_else(|| merged.get("status_line"))
    {
        if let Ok(s) = serde_json::from_value::<StatusLineSpec>(v.clone()) {
            cfg.status_line = Some(s);
        }
    }

    // Env overrides (support both IBEX_* and GOAT_*).
    if let Ok(m) = std::env::var("IBEX_MODEL").or_else(|_| std::env::var("GOAT_MODEL")) {
        if !m.trim().is_empty() {
            cfg.model = m;
        }
    }
    if let Ok(t) = std::env::var("IBEX_TEMPERATURE").or_else(|_| std::env::var("GOAT_TEMPERATURE")) {
        if let Ok(v) = t.parse::<f64>() {
            cfg.temperature = Some(v);
        }
    }
    if let Ok(s) = std::env::var("IBEX_MAX_STEPS").or_else(|_| std::env::var("GOAT_MAX_STEPS")) {
        if let Ok(v) = s.parse::<usize>() {
            cfg.max_steps = v;
        }
    }

    split_model(&mut cfg);
    cfg.raw = merged;
    cfg
}

pub fn save_config(cfg: &IbexConfig) -> std::io::Result<()> {
    let mut out = cfg.raw.clone();
    out.insert("model".to_string(), Value::String(cfg.model.clone()));
    out.insert("max_tokens".to_string(), Value::Number(cfg.max_tokens.into()));
    if let Some(t) = cfg.temperature {
        if let Some(n) = serde_json::Number::from_f64(t) {
            out.insert("temperature".to_string(), Value::Number(n));
        }
    }
    out.insert("auto_approve".to_string(), Value::Bool(cfg.auto_approve));
    out.insert("max_steps".to_string(), Value::Number((cfg.max_steps as u64).into()));
    out.insert("cache_prompts".to_string(), Value::Bool(cfg.cache_prompts));
    out.insert("repos".to_string(), serde_json::to_value(&cfg.repos).unwrap_or(Value::Array(vec![])));
    out.insert("fallback_models".to_string(), serde_json::to_value(&cfg.fallback_models).unwrap_or(Value::Array(vec![])));
    out.insert("pluginDirs".to_string(), serde_json::to_value(&cfg.plugin_dirs).unwrap_or(Value::Array(vec![])));
    out.insert("endpoints".to_string(), serde_json::to_value(&cfg.endpoints).unwrap_or(Value::Object(Map::new())));
    out.insert("permissions".to_string(), serde_json::to_value(&cfg.permissions).unwrap_or(Value::Object(Map::new())));
    if let Some(sm) = &cfg.small_model {
        out.insert("small_model".to_string(), Value::String(sm.clone()));
    }
    if let Some(b) = cfg.budget_usd {
        if let Some(n) = serde_json::Number::from_f64(b) {
            out.insert("budget_usd".to_string(), Value::Number(n));
        }
    }
    if cfg.auto_title {
        out.insert("auto_title".to_string(), Value::Bool(true));
    }
    if cfg.onboarding_complete {
        out.insert("onboarding_complete".to_string(), Value::Bool(true));
    }

    // Never persist project .mcp.json servers into user config.json.
    let mut persist_mcp = BTreeMap::new();
    for (k, v) in &cfg.mcp_servers {
        if !cfg.project_mcp_names.contains(k) {
            persist_mcp.insert(k.clone(), v.clone());
        }
    }
    out.insert("mcpServers".to_string(), serde_json::to_value(&persist_mcp).unwrap_or(Value::Object(Map::new())));

    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(&Value::Object(out))?;
    fs::write(path, format!("{json}\n"))
}

/// Resolve workspace repo specs ("~/code/api" or "api:~/code/api") into name -> canonical path.
pub fn resolve_repos(specs: &[String], primary_cwd: &Path) -> BTreeMap<String, PathBuf> {
    let mut map = BTreeMap::new();
    for spec in specs {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (explicit_name, raw_path) = if let Some((left, right)) = trimmed.split_once(':') {
            // Avoid splitting Windows drive letters like "C:\foo"
            if left.len() == 1 && left.chars().all(|c| c.is_ascii_alphabetic()) {
                (None, trimmed)
            } else {
                (Some(left.trim().to_string()), right.trim())
            }
        } else {
            (None, trimmed)
        };
        let expanded = if let Some(rest) = raw_path.strip_prefix("~/").or_else(|| raw_path.strip_prefix("~\\")) {
            dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(rest)
        } else if raw_path == "~" {
            dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
        } else {
            let p = PathBuf::from(raw_path);
            if p.is_absolute() {
                p
            } else {
                primary_cwd.join(p)
            }
        };
        let abs = fs::canonicalize(&expanded).unwrap_or(expanded);
        let name = explicit_name.unwrap_or_else(|| {
            abs.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "repo".to_string())
        });
        map.insert(name, abs);
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_expansion_and_split() {
        let mut cfg = IbexConfig::default();
        cfg.model = "sonnet".to_string();
        split_model(&mut cfg);
        assert_eq!(cfg.provider, "anthropic");
        assert_eq!(cfg.model_id, "claude-sonnet-4-5");
    }

    #[test]
    fn resolve_repos_handles_named_and_windows_drive() {
        let cwd = std::env::temp_dir();
        let specs = vec![
            "api:./sub".to_string(),
            cwd.to_string_lossy().to_string(),
        ];
        let map = resolve_repos(&specs, &cwd);
        assert!(map.contains_key("api"));
        assert_eq!(map.len(), 2);
    }
}
