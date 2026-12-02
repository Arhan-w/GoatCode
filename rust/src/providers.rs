//! Provider catalog (183+ built-in providers embedded from providers.json),
//! credential store (~/.ibex/credentials.json), env var fallbacks,
//! token-bucket rate limiter, and live remote `/models` discovery.

use crate::config::{app_dir, CustomEndpoint, WireFormat};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PROVIDERS_JSON: &str = include_str!("../../src/data/providers.json");

const ENDPOINT_SUFFIXES: &[&str] = &[
    "/chat/completions",
    "/messages",
    "/responses",
    "/streamGenerateContent",
    "/generateContent",
];

pub fn normalize_base_url(url: &str) -> String {
    let mut u = url.trim().trim_end_matches('/').to_string();
    for suffix in ENDPOINT_SUFFIXES {
        if let Some(stripped) = u.strip_suffix(suffix) {
            u = stripped.trim_end_matches('/').to_string();
            break;
        }
    }
    u
}

#[derive(Debug, Clone, Deserialize)]
struct RawCatalogEntry {
    name: String,
    format: String,
    base_url: String,
    auth: String,
    env_key: Option<String>,
    #[serde(default)]
    models: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub format: WireFormat,
    pub base_url: String,
    pub auth: String,
    pub env_key: Option<String>,
    pub models: Vec<String>,
    pub custom: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credential {
    pub kind: String,
    #[serde(default, alias = "apiKey")]
    pub api_key: Option<String>,
    #[serde(default, alias = "accessToken")]
    pub access_token: Option<String>,
    #[serde(default, alias = "refreshToken")]
    pub refresh_token: Option<String>,
    #[serde(default, alias = "expiresAt")]
    pub expires_at: u64,
}

pub fn env_key_fallback(provider_id: &str) -> Option<&'static str> {
    match provider_id {
        "openai" => Some("OPENAI_API_KEY"),
        "anthropic" | "claude" => Some("ANTHROPIC_API_KEY"),
        "gemini" => Some("GEMINI_API_KEY"),
        "groq" => Some("GROQ_API_KEY"),
        "mistral" => Some("MISTRAL_API_KEY"),
        "deepseek" => Some("DEEPSEEK_API_KEY"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        "xai" | "grok-cli" => Some("XAI_API_KEY"),
        "fireworks" => Some("FIREWORKS_API_KEY"),
        "cerebras" => Some("CEREBRAS_API_KEY"),
        "cohere" => Some("COHERE_API_KEY"),
        "perplexity" => Some("PERPLEXITY_API_KEY"),
        "nvidia" => Some("NVIDIA_API_KEY"),
        "zai" => Some("ZAI_API_KEY"),
        "moonshot" | "kimi" => Some("MOONSHOT_API_KEY"),
        "minimax" => Some("MINIMAX_API_KEY"),
        "cloudflare-ai" => Some("CLOUDFLARE_API_KEY"),
        "huggingface" => Some("HF_TOKEN"),
        _ => None,
    }
}

pub struct CredentialStore {
    path: PathBuf,
}

impl Default for CredentialStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialStore {
    pub fn new() -> Self {
        Self {
            path: app_dir().join("credentials.json"),
        }
    }

    pub fn load_all(&self) -> BTreeMap<String, Credential> {
        fs::read_to_string(&self.path)
            .ok()
            .and_then(|s| serde_json::from_str::<BTreeMap<String, Credential>>(&s).ok())
            .unwrap_or_default()
    }

    pub fn get(&self, provider_id: &str) -> Option<Credential> {
        self.load_all().remove(provider_id)
    }

    pub fn put(&self, provider_id: &str, cred: Credential) -> std::io::Result<()> {
        let mut all = self.load_all();
        all.insert(provider_id.to_string(), cred);
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(&all)?;
        fs::write(&self.path, format!("{body}\n"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn remove(&self, provider_id: &str) -> std::io::Result<bool> {
        let mut all = self.load_all();
        let existed = all.remove(provider_id).is_some();
        if existed {
            let body = serde_json::to_string_pretty(&all)?;
            fs::write(&self.path, format!("{body}\n"))?;
        }
        Ok(existed)
    }
}

pub struct ProviderRegistry {
    providers: BTreeMap<String, Provider>,
    pub store: CredentialStore,
}

impl ProviderRegistry {
    pub fn new(custom_endpoints: &BTreeMap<String, CustomEndpoint>) -> Self {
        let mut providers = BTreeMap::new();
        if let Ok(raw) = serde_json::from_str::<BTreeMap<String, RawCatalogEntry>>(PROVIDERS_JSON) {
            for (id, entry) in raw {
                providers.insert(
                    id.clone(),
                    Provider {
                        id,
                        name: entry.name,
                        format: WireFormat::from_str_lossy(&entry.format),
                        base_url: normalize_base_url(&entry.base_url),
                        auth: entry.auth,
                        env_key: entry.env_key,
                        models: entry.models,
                        custom: false,
                    },
                );
            }
        }
        // Built-in Goated-Flash-Free entry
        providers.insert(
            "goated-flash".to_string(),
            Provider {
                id: "goated-flash".to_string(),
                name: "Goated-Flash-Free".to_string(),
                format: WireFormat::Openai,
                base_url: "http://127.0.0.1:8765/v1".to_string(),
                auth: "none".to_string(),
                env_key: None,
                models: vec![
                    "goated-1-flash".into(),
                    "goated-2-flash".into(),
                    "goated-3-flash".into(),
                    "goated-1-flash-thinking".into(),
                    "goated-flash-lite".into(),
                    "goated-pro".into(),
                    "goated-auto".into(),
                ],
                custom: false,
            },
        );
        for (id, ep) in custom_endpoints {
            providers.insert(
                id.clone(),
                Provider {
                    id: id.clone(),
                    name: if ep.label.is_empty() {
                        id.clone()
                    } else {
                        ep.label.clone()
                    },
                    format: ep.format,
                    base_url: normalize_base_url(&ep.base_url),
                    auth: "apikey".to_string(),
                    env_key: ep.api_key_env.clone(),
                    models: ep.models.clone(),
                    custom: true,
                },
            );
        }

        Self {
            providers,
            store: CredentialStore::new(),
        }
    }

    pub fn get(&self, id: &str) -> Option<&Provider> {
        self.providers.get(id)
    }

    pub fn list_all(&self) -> Vec<&Provider> {
        self.providers.values().collect()
    }

    pub fn resolve_credential(
        &self,
        provider_id: &str,
        custom_endpoints: &BTreeMap<String, CustomEndpoint>,
    ) -> Option<Credential> {
        if let Some(ep) = custom_endpoints.get(provider_id) {
            if let Some(k) = &ep.api_key {
                if !k.is_empty() {
                    return Some(Credential {
                        kind: "api_key".into(),
                        api_key: Some(k.clone()),
                        access_token: None,
                        refresh_token: None,
                        expires_at: 0,
                    });
                }
            }
            if let Some(env_name) = &ep.api_key_env {
                if let Ok(val) = std::env::var(env_name) {
                    if !val.is_empty() {
                        return Some(Credential {
                            kind: "api_key".into(),
                            api_key: Some(val),
                            access_token: None,
                            refresh_token: None,
                            expires_at: 0,
                        });
                    }
                }
            }
        }

        if let Some(cred) = self.store.get(provider_id) {
            return Some(cred);
        }

        if let Some(p) = self.providers.get(provider_id) {
            if let Some(env_name) = &p.env_key {
                if let Ok(val) = std::env::var(env_name) {
                    if !val.is_empty() {
                        return Some(Credential {
                            kind: "api_key".into(),
                            api_key: Some(val),
                            access_token: None,
                            refresh_token: None,
                            expires_at: 0,
                        });
                    }
                }
            }
            if p.auth == "none" {
                return Some(Credential {
                    kind: "none".into(),
                    api_key: None,
                    access_token: None,
                    refresh_token: None,
                    expires_at: 0,
                });
            }
        }

        if let Some(env_name) = env_key_fallback(provider_id) {
            if let Ok(val) = std::env::var(env_name) {
                if !val.is_empty() {
                    return Some(Credential {
                        kind: "api_key".into(),
                        api_key: Some(val),
                        access_token: None,
                        refresh_token: None,
                        expires_at: 0,
                    });
                }
            }
        }
        None
    }

    /// Fetch live models from `<base_url>/models` and merge with catalog models.
    pub async fn fetch_live_models(
        &self,
        provider_id: &str,
        custom_endpoints: &BTreeMap<String, CustomEndpoint>,
    ) -> anyhow::Result<Vec<String>> {
        let p = self
            .get(provider_id)
            .ok_or_else(|| anyhow::anyhow!("unknown provider: {provider_id}"))?;
        let cred = self.resolve_credential(provider_id, custom_endpoints);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?;
        let url = format!("{}/models", p.base_url.trim_end_matches('/'));
        let mut req = client.get(&url);
        if let Some(c) = cred {
            if let Some(key) = c.api_key {
                if p.format == WireFormat::Claude {
                    req = req.header("x-api-key", key).header("anthropic-version", "2023-06-01");
                } else {
                    req = req.bearer_auth(key);
                }
            } else if let Some(tok) = c.access_token {
                req = req.bearer_auth(tok);
            }
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("HTTP {} from {}", resp.status(), url);
        }
        let json: serde_json::Value = resp.json().await?;
        let mut out = Vec::new();
        if let Some(arr) = json.get("data").and_then(|d| d.as_array()) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(|s| s.as_str()) {
                    out.push(id.to_string());
                }
            }
        } else if let Some(arr) = json.get("models").and_then(|d| d.as_array()) {
            for item in arr {
                if let Some(name) = item
                    .get("name")
                    .or_else(|| item.get("id"))
                    .and_then(|s| s.as_str())
                {
                    out.push(name.trim_start_matches("models/").to_string());
                }
            }
        }
        for m in &p.models {
            if !out.contains(m) {
                out.push(m.clone());
            }
        }
        Ok(out)
    }
}

/// Token-bucket rate limiter per provider.
#[derive(Clone)]
pub struct TokenBucketLimiter {
    inner: Arc<Mutex<BucketState>>,
    rpm: f64,
    burst: f64,
}

struct BucketState {
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucketLimiter {
    pub fn new(rpm: u32, burst: u32) -> Self {
        let burst_f = (burst.max(1)) as f64;
        Self {
            inner: Arc::new(Mutex::new(BucketState {
                tokens: burst_f,
                last_refill: Instant::now(),
            })),
            rpm: (rpm.max(1)) as f64,
            burst: burst_f,
        }
    }

    pub fn try_acquire(&self) -> Result<(), Duration> {
        let mut st = self.inner.lock().unwrap();
        let now = Instant::now();
        let elapsed = now.duration_since(st.last_refill).as_secs_f64();
        st.tokens = (st.tokens + elapsed * (self.rpm / 60.0)).min(self.burst);
        st.last_refill = now;
        if st.tokens >= 1.0 {
            st.tokens -= 1.0;
            Ok(())
        } else {
            let wait_secs = (1.0 - st.tokens) / (self.rpm / 60.0);
            Err(Duration::from_secs_f64(wait_secs.max(0.01)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_loads_180_plus_providers() {
        let reg = ProviderRegistry::new(&BTreeMap::new());
        assert!(reg.list_all().len() >= 180, "expected >=180 providers");
        assert!(reg.get("openai").is_some());
        assert!(reg.get("anthropic").is_some());
        assert!(reg.get("gemini").is_some());
    }

    #[test]
    fn normalize_strips_suffixes() {
        assert_eq!(
            normalize_base_url("https://api.openai.com/v1/chat/completions/"),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            normalize_base_url("https://api.anthropic.com/v1/messages"),
            "https://api.anthropic.com/v1"
        );
    }
}
