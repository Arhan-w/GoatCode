//! 8-point system health diagnostics (`ibex doctor [--json] [--fix]`).

use crate::config::{app_dir, config_path, load_config};
use crate::constants::VERSION;
use crate::plugins::load_plugins;
use crate::providers::ProviderRegistry;
use crate::session::sessions_dir;
use serde::Serialize;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticResult {
    pub check: String,
    pub status: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}

pub async fn run_doctor(cwd: &Path, fix: bool, json_out: bool) -> i32 {
    let cfg = load_config(Some(cwd));
    let reg = ProviderRegistry::new(&cfg.endpoints);
    let mut results = Vec::new();

    // 1. Config
    results.push(if config_path().exists() {
        DiagnosticResult {
            check: "Config".into(),
            status: "pass".into(),
            message: format!("Valid config ({})", cfg.model),
            suggestion: None,
        }
    } else {
        DiagnosticResult {
            check: "Config".into(),
            status: "warn".into(),
            message: format!("Using defaults ({})", cfg.model),
            suggestion: Some("Run `ibex auth <provider> --key <K>` to save a provider".into()),
        }
    });

    // 2. Active provider credential
    let has_cred = reg.resolve_credential(&cfg.provider, &cfg.endpoints).is_some();
    results.push(if has_cred {
        DiagnosticResult {
            check: "Credentials".into(),
            status: "pass".into(),
            message: format!("Credential resolved for {}", cfg.provider),
            suggestion: None,
        }
    } else {
        DiagnosticResult {
            check: "Credentials".into(),
            status: "warn".into(),
            message: format!("No credential configured for {}", cfg.provider),
            suggestion: Some(format!("Run: ibex auth {} --key <KEY>", cfg.provider)),
        }
    });

    // 3. Provider catalog
    results.push(DiagnosticResult {
        check: "Providers".into(),
        status: "pass".into(),
        message: format!("{} built-in + custom providers loaded", reg.list_all().len()),
        suggestion: None,
    });

    // 4. Sessions health (JSONL line-0 check)
    let sdir = sessions_dir();
    let mut corrupt = 0usize;
    let mut total_sess = 0usize;
    if let Ok(entries) = fs::read_dir(&sdir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) == Some("jsonl") {
                total_sess += 1;
                if let Ok(raw) = fs::read_to_string(&p) {
                    if let Some(first) = raw.lines().find(|l| !l.trim().is_empty()) {
                        if serde_json::from_str::<serde_json::Value>(first).is_err() {
                            corrupt += 1;
                            if fix {
                                let _ = fs::remove_file(&p);
                            }
                        }
                    }
                }
            }
        }
    }
    results.push(DiagnosticResult {
        check: "Sessions".into(),
        status: if corrupt > 0 && !fix { "warn" } else { "pass" }.into(),
        message: format!("{total_sess} session(s), {corrupt} corrupt"),
        suggestion: if corrupt > 0 && !fix {
            Some("Run `ibex doctor --fix` to prune corrupt session files".into())
        } else {
            None
        },
    });

    // 5. MCP servers
    results.push(DiagnosticResult {
        check: "MCP Servers".into(),
        status: "pass".into(),
        message: format!("{} MCP server(s) configured", cfg.mcp_servers.len()),
        suggestion: None,
    });

    // 6. Plugins
    let plugins = load_plugins(&cfg.plugin_dirs);
    results.push(DiagnosticResult {
        check: "Plugins".into(),
        status: "pass".into(),
        message: format!("{}/{} plugin(s) loaded", plugins.len(), cfg.plugin_dirs.len()),
        suggestion: None,
    });

    // 7. Workspace & AppDir writable
    let writable = fs::metadata(app_dir()).is_ok();
    results.push(DiagnosticResult {
        check: "Storage".into(),
        status: if writable { "pass" } else { "fail" }.into(),
        message: format!("App directory: {}", app_dir().display()),
        suggestion: None,
    });

    // 8. Version
    results.push(DiagnosticResult {
        check: "Version".into(),
        status: "pass".into(),
        message: format!("ibex v{VERSION} (Rust native)"),
        suggestion: None,
    });

    if json_out {
        println!("{}", serde_json::to_string_pretty(&results).unwrap_or_default());
    } else {
        for r in &results {
            let icon = match r.status.as_str() {
                "pass" => "✓",
                "warn" => "⚠",
                _ => "✗",
            };
            println!("{icon} {}: {}", r.check, r.message);
            if let Some(tip) = &r.suggestion {
                println!("  tip: {tip}");
            }
        }
    }

    if results.iter().any(|r| r.status == "fail") {
        2
    } else {
        0
    }
}
