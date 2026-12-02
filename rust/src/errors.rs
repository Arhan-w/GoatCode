//! Structured error taxonomy with machine-readable codes and actionable tips.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum IbexError {
    #[error("[ERR_CONFIG_INVALID] {message}")]
    Config {
        message: String,
        suggestion: Option<String>,
    },

    #[error("[ERR_PROVIDER_AUTH] {message}")]
    Auth {
        provider: String,
        message: String,
    },

    #[error("[ERR_PROVIDER_RATE_LIMIT] Rate limit exceeded for {provider}")]
    RateLimit {
        provider: String,
        retry_after_secs: Option<f64>,
    },

    #[error("[ERR_PROVIDER_UNAVAILABLE] {message}")]
    Provider {
        provider: String,
        message: String,
        status: Option<u16>,
        retry_after_secs: Option<f64>,
    },

    #[error("[ERR_TOOL_PERMISSION] {tool}: permission denied")]
    Permission { tool: String },

    #[error("[ERR_TOOL_EXECUTION] {tool}: {message}")]
    Tool {
        tool: String,
        message: String,
        suggestion: Option<String>,
    },

    #[error("[ERR_SESSION_CORRUPT] {message}")]
    Session { message: String },

    #[error("[ERR_PLUGIN_LOAD] {plugin}: {message}")]
    Plugin { plugin: String, message: String },

    #[error("[ERR_NETWORK_TIMEOUT] {message}")]
    Network {
        message: String,
        retryable: bool,
    },

    #[error("[ERR_VALIDATION] {message}")]
    Validation { message: String },
}

impl IbexError {
    pub fn suggestion(&self) -> Option<String> {
        match self {
            IbexError::Config { suggestion, .. } => suggestion.clone(),
            IbexError::Auth { provider, .. } => Some(format!(
                "Run: ibex auth {provider} --key <KEY>  (or set the provider env var)"
            )),
            IbexError::RateLimit {
                retry_after_secs, ..
            } => Some(match retry_after_secs {
                Some(s) => format!("Retry after {s:.0}s or configure fallback_models"),
                None => "Wait briefly or configure fallback_models in config.json".to_string(),
            }),
            IbexError::Provider { .. } => {
                Some("Check provider status, API key, or configure fallback_models".to_string())
            }
            IbexError::Permission { tool } => {
                Some(format!("Allow {tool} via /permissions or run with --auto"))
            }
            IbexError::Tool { suggestion, .. } => suggestion.clone(),
            IbexError::Session { .. } => Some("Start a fresh session with /new".to_string()),
            IbexError::Plugin { plugin, .. } => {
                Some(format!("Check plugin manifest or remove {plugin}"))
            }
            IbexError::Network { .. } => {
                Some("Check internet connectivity and retry".to_string())
            }
            IbexError::Validation { .. } => None,
        }
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            IbexError::RateLimit { .. } => true,
            IbexError::Network { retryable, .. } => *retryable,
            IbexError::Provider { status, .. } => matches!(
                status,
                Some(408 | 409 | 425 | 429 | 500 | 502 | 503 | 504)
            ),
            _ => false,
        }
    }

    pub fn format_pretty(&self) -> String {
        match self.suggestion() {
            Some(tip) => format!("{self}\n  tip: {tip}"),
            None => format!("{self}"),
        }
    }
}
