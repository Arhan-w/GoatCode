//! Clap CLI entrypoint for `ibex` (and `goat` compatibility alias).

use crate::agent::{Agent, AgentEvent};
use crate::code::{find_symbols, incremental_index};
use crate::collab::start_relay;
use crate::config::{load_config, resolve_repos, save_config, split_model, CustomEndpoint, WireFormat};
use crate::constants::{SERVE_DEFAULT_PORT, VERSION};
use crate::doctor::run_doctor;
use crate::ide::run_ide;
use crate::llm::MessageContent;
use crate::pricing::cost_usd;
use crate::protocol::{default_client_factory, start_serve, ServeState};
use crate::providers::{normalize_base_url, Credential, ProviderRegistry};
use crate::session::{list_sessions, Session};
use crate::tools::ToolKit;
use crate::tui::run_tui;
use clap::{Parser, Subcommand};
use std::io::Read;
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Parser, Debug)]
#[command(name = "ibex", version = VERSION, about = "Ibex — Minimal autonomous multi-repo AI coding agent")]
pub struct Cli {
    /// Run a single prompt headlessly and exit
    #[arg(short = 'p', long = "prompt")]
    pub prompt: Option<String>,

    /// Output format for -p mode (text | json)
    #[arg(long = "output-format", default_value = "text")]
    pub output_format: String,

    /// Override active model (e.g. sonnet, openai/gpt-5-codex)
    #[arg(short = 'm', long = "model")]
    pub model: Option<String>,

    /// Auto-approve tool prompts (unattended mode)
    #[arg(long = "auto", alias = "bypass")]
    pub auto: bool,

    /// Resume the most recent session
    #[arg(short = 'c', long = "continue")]
    pub cont: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Store API key for a provider
    Auth {
        provider: String,
        #[arg(long)]
        key: Option<String>,
    },
    /// List all built-in + custom providers
    Providers,
    /// List models for the active or specified provider
    Models {
        provider: Option<String>,
        #[arg(long)]
        live: bool,
    },
    /// Register a custom OpenAI/Claude/Gemini endpoint
    Addp {
        id: String,
        #[arg(long)]
        base_url: String,
        #[arg(long, default_value = "openai")]
        format: String,
        #[arg(long)]
        api_key: Option<String>,
        #[arg(long)]
        api_key_env: Option<String>,
        #[arg(long)]
        models: Option<String>,
    },
    /// List saved sessions
    Sessions {
        #[arg(long)]
        json: bool,
    },
    /// Resume a saved session in the TUI
    Resume { id: String },
    /// Run 8-point diagnostics
    Doctor {
        #[arg(long)]
        fix: bool,
        #[arg(long)]
        json: bool,
    },
    /// Launch local Monaco Web IDE with embedded agent
    Ide {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        no_open: bool,
    },
    /// Run JSON-RPC 2.0 Agent-as-a-Service server
    Serve {
        #[arg(long, default_value_t = SERVE_DEFAULT_PORT)]
        port: u16,
    },
    /// Run P2P WebSocket collaboration relay
    Relay {
        #[arg(long, default_value_t = 8790)]
        port: u16,
    },
    /// Index workspace code symbols
    Index {
        #[arg(long)]
        force: bool,
    },
    /// Search ranked symbols across indexed repos
    Find { query: String },
}

pub async fn run_main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cwd = std::env::current_dir()?;
    let mut cfg = load_config(Some(&cwd));

    if let Some(m) = &cli.model {
        cfg.model = m.clone();
        split_model(&mut cfg);
    }
    if cli.auto {
        cfg.auto_approve = true;
    }

    if let Some(cmd) = cli.command {
        match cmd {
            Commands::Auth { provider, key } => {
                let Some(k) = key else {
                    println!("usage: ibex auth <provider> --key <API_KEY>");
                    std::process::exit(1);
                };
                let reg = ProviderRegistry::new(&cfg.endpoints);
                reg.store.put(
                    &provider,
                    Credential {
                        kind: "api_key".into(),
                        api_key: Some(k),
                        access_token: None,
                        refresh_token: None,
                        expires_at: 0,
                    },
                )?;
                println!("stored API key for {provider}");
            }
            Commands::Providers => {
                let reg = ProviderRegistry::new(&cfg.endpoints);
                for p in reg.list_all() {
                    let has = reg.resolve_credential(&p.id, &cfg.endpoints).is_some();
                    println!("{} {:<26} {:?}", if has { "✓" } else { " " }, p.id, p.format);
                }
            }
            Commands::Models { provider, live } => {
                let pid = provider.unwrap_or_else(|| cfg.provider.clone());
                let reg = ProviderRegistry::new(&cfg.endpoints);
                let models = if live {
                    reg.fetch_live_models(&pid, &cfg.endpoints).await?
                } else {
                    reg.get(&pid).map(|p| p.models.clone()).unwrap_or_default()
                };
                for m in models {
                    println!("{pid}/{m}");
                }
            }
            Commands::Addp {
                id,
                base_url,
                format,
                api_key,
                api_key_env,
                models,
            } => {
                let list = models
                    .map(|s| s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect())
                    .unwrap_or_default();
                cfg.endpoints.insert(
                    id.clone(),
                    CustomEndpoint {
                        id: id.clone(),
                        base_url: normalize_base_url(&base_url),
                        format: WireFormat::from_str_lossy(&format),
                        api_key_env,
                        api_key,
                        models: list,
                        label: id.clone(),
                    },
                );
                save_config(&cfg)?;
                println!("added provider '{id}'");
            }
            Commands::Sessions { json } => {
                let rows = list_sessions();
                if json {
                    println!("{}", serde_json::to_string_pretty(&rows)?);
                } else {
                    for r in rows {
                        println!("{}  {}  ({})", r.id, r.title, r.model);
                    }
                }
            }
            Commands::Resume { id } => {
                run_tui(cfg, Some(id)).await?;
            }
            Commands::Doctor { fix, json } => {
                let code = run_doctor(&cwd, fix, json).await;
                if code != 0 {
                    std::process::exit(code);
                }
            }
            Commands::Ide { port, no_open } => {
                run_ide(port, !no_open, cfg).await?;
            }
            Commands::Serve { port } => {
                let token = std::env::var("IBEX_AGENT_TOKEN")
                    .or_else(|_| std::env::var("GOAT_AGENT_TOKEN"))
                    .unwrap_or_default();
                let (actual, handle) = start_serve(
                    port,
                    ServeState {
                        cfg,
                        cwd,
                        token,
                        client_factory: Arc::new(default_client_factory),
                    },
                )
                .await?;
                println!("ibex serve listening on http://127.0.0.1:{actual}");
                let _ = handle.await;
            }
            Commands::Relay { port } => {
                let (actual, _, handle) = start_relay(port).await?;
                println!("ibex relay listening on ws://127.0.0.1:{actual}");
                let _ = handle.await;
            }
            Commands::Index { force } => {
                let mut roots = resolve_repos(&cfg.repos, &cwd);
                if roots.is_empty() {
                    roots.insert("root".into(), cwd);
                }
                let s = incremental_index(&roots, force);
                println!("indexed {} files, {} symbols, {} edges in {}ms", s.files, s.symbols, s.edges, s.ms);
            }
            Commands::Find { query } => {
                let mut roots = resolve_repos(&cfg.repos, &cwd);
                if roots.is_empty() {
                    roots.insert("root".into(), cwd);
                }
                let idx = crate::code::read_index(&crate::code::workspace_hash(&roots))
                    .ok_or_else(|| anyhow::anyhow!("workspace not indexed — run `ibex index`"))?;
                for h in find_symbols(&idx, &query, 12) {
                    println!("{} ({}) — {}:{}", h.name, h.kind, h.file, h.line);
                }
            }
        }
        return Ok(());
    }

    if let Some(prompt) = cli.prompt {
        let mut full_prompt = prompt;
        if !atty_stdin() {
            let mut stdin_buf = String::new();
            if std::io::stdin().read_to_string(&mut stdin_buf).is_ok() && !stdin_buf.trim().is_empty() {
                full_prompt = format!("{stdin_buf}\n\n{full_prompt}");
            }
        }
        let client = default_client_factory(&cfg)
            .ok_or_else(|| anyhow::anyhow!("no credential for '{}' — run `ibex auth {} --key <K>`", cfg.provider, cfg.provider))?;
        let mut tk = ToolKit::new(cwd.clone(), resolve_repos(&cfg.repos, &cwd));
        tk.auto_approve = cfg.auto_approve;
        tk.rules = Some(cfg.permissions.clone());
        let session = Session::new(&cwd, &cfg.model);
        let mut agent = Agent::new(client, session, Arc::new(tk));
        agent.max_tokens = cfg.max_tokens;
        agent.temperature = cfg.temperature;
        agent.max_steps = cfg.max_steps;
        let (tx, mut rx) = mpsc::channel(64);
        let handle = tokio::spawn(async move {
            agent.run_turn(MessageContent::Text(full_prompt), tx).await;
            agent.session
        });
        let mut text = String::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentEvent::Text(t) => {
                    if cli.output_format != "json" {
                        print!("{t}");
                    }
                    text.push_str(&t);
                }
                AgentEvent::Error(e) => {
                    eprintln!("\n{e}");
                    std::process::exit(1);
                }
                _ => {}
            }
        }
        let sess = handle.await?;
        if cli.output_format == "json" {
            let cost = cost_usd(&sess.model, &sess.usage);
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "text": text,
                    "session_id": sess.id,
                    "model": sess.model,
                    "usage": sess.usage,
                    "cost_usd": cost,
                }))?
            );
        } else {
            println!();
        }
        return Ok(());
    }

    let resume_id = if cli.cont {
        list_sessions().into_iter().next().map(|r| r.id)
    } else {
        None
    };
    run_tui(cfg, resume_id).await
}

fn atty_stdin() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}
