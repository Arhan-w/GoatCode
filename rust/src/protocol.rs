//! JSON-RPC 2.0 Agent-as-a-Service (`ibex serve`):
//!   GET  /health
//!   POST /rpc    (Bearer token verified in constant time; bash excluded)

use crate::agent::Agent;
use crate::config::{resolve_repos, IbexConfig};
use crate::constants::VERSION;
use crate::llm::{ChatClient, MessageContent};
use crate::providers::ProviderRegistry;
use crate::session::{list_sessions, Session};
use crate::tools::{inside_root, ToolKit};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

pub fn token_ok(given: &str, expected: &str) -> bool {
    let a = given.as_bytes();
    let b = expected.as_bytes();
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Clone)]
pub struct ServeState {
    pub cfg: IbexConfig,
    pub cwd: PathBuf,
    pub token: String,
    pub client_factory: Arc<dyn Fn(&IbexConfig) -> Option<Arc<dyn ChatClient>> + Send + Sync>,
}

pub async fn start_serve(
    port: u16,
    state: ServeState,
) -> anyhow::Result<(u16, tokio::task::JoinHandle<()>)> {
    if state.token.is_empty() {
        anyhow::bail!("serve refuses to start without an auth token (GOAT_AGENT_TOKEN / IBEX_AGENT_TOKEN)");
    }
    let app = Router::new()
        .route("/health", get(|| async { Json(json!({"ok": true, "version": VERSION})) }))
        .route("/rpc", post(handle_rpc))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let actual = listener.local_addr()?.port();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((actual, handle))
}

async fn handle_rpc(
    State(state): State<ServeState>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let given = auth.strip_prefix("Bearer ").unwrap_or("");
    if !token_ok(given, &state.token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"jsonrpc":"2.0","error":{"code":-32601,"message":"Unauthorized"}})),
        );
    }
    if body.len() > 1_000_000 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"jsonrpc":"2.0","error":{"code":-32602,"message":"Request too large"}})),
        );
    }
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"jsonrpc":"2.0","error":{"code":-32700,"message":"Parse error"}})),
        );
    };
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = req.get("method").and_then(|m| m.as_str()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32600,"message":"Invalid Request"}})),
        );
    };
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "agent.capabilities" => {
            let tk = ToolKit::new(state.cwd.clone(), resolve_repos(&state.cfg.repos, &state.cwd));
            let tools: Vec<String> = tk
                .specs()
                .into_iter()
                .map(|s| s.name)
                .filter(|n| n != "bash")
                .collect();
            (
                StatusCode::OK,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "name": "ibex",
                        "version": VERSION,
                        "methods": ["agent.run", "agent.capabilities", "sessions.list"],
                        "tools": tools,
                    }
                })),
            )
        }
        "sessions.list" => {
            let limit = params.get("limit").and_then(|v| v.as_u64()).map(|n| n as usize);
            let mut rows = list_sessions();
            if let Some(lim) = limit {
                rows.truncate(lim);
            }
            (
                StatusCode::OK,
                Json(json!({"jsonrpc":"2.0","id":id,"result":{"rows":rows}})),
            )
        }
        "agent.run" => {
            let Some(prompt) = params.get("prompt").and_then(|v| v.as_str()) else {
                return (
                    StatusCode::OK,
                    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"prompt is required"}})),
                );
            };
            let req_cwd_str = params.get("cwd").and_then(|v| v.as_str()).unwrap_or(".");
            let req_cwd = match inside_root(&state.cwd, req_cwd_str) {
                Ok(p) => p,
                Err(_) => {
                    return (
                        StatusCode::OK,
                        Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"cwd outside allowed roots"}})),
                    );
                }
            };
            let Some(client) = (state.client_factory)(&state.cfg) else {
                return (
                    StatusCode::OK,
                    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"no provider credentials configured"}})),
                );
            };
            let mut tk = ToolKit::new(req_cwd.clone(), resolve_repos(&state.cfg.repos, &req_cwd));
            tk.auto_approve = state.cfg.auto_approve;
            tk.rules = Some(state.cfg.permissions.clone());
            let session = Session::new(&req_cwd, &state.cfg.model);
            let mut agent = Agent::new(client, session, Arc::new(tk));
            agent.disallowed_tools = HashSet::from(["bash".to_string()]);
            agent.max_tokens = state.cfg.max_tokens;
            agent.max_steps = state.cfg.max_steps;
            let (tx, mut rx) = mpsc::channel(32);
            let p_owned = prompt.to_string();
            let h = tokio::spawn(async move {
                agent.run_turn(MessageContent::Text(p_owned), tx).await;
                agent.session
            });
            let mut text = String::new();
            while let Some(ev) = rx.recv().await {
                if let crate::agent::AgentEvent::Text(t) = ev {
                    text.push_str(&t);
                }
            }
            let sess = h.await.ok();
            let usage = sess.as_ref().map(|s| s.usage).unwrap_or_default();
            let sid = sess.as_ref().map(|s| s.id.clone()).unwrap_or_default();
            (
                StatusCode::OK,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "text": text,
                        "session_id": sid,
                        "model": state.cfg.model,
                        "usage": {"input_tokens": usage.input, "output_tokens": usage.output}
                    }
                })),
            )
        }
        _ => (
            StatusCode::OK,
            Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})),
        ),
    }
}

pub fn default_client_factory(cfg: &IbexConfig) -> Option<Arc<dyn ChatClient>> {
    let reg = ProviderRegistry::new(&cfg.endpoints);
    let p = reg.get(&cfg.provider)?;
    let cred = reg.resolve_credential(&cfg.provider, &cfg.endpoints)?;
    Some(Arc::new(crate::llm::HttpChatClient::new(
        p.id.clone(),
        p.format,
        p.base_url.clone(),
        cred.api_key,
        cred.access_token,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_token_check() {
        assert!(token_ok("abc123", "abc123"));
        assert!(!token_ok("abc124", "abc123"));
        assert!(!token_ok("abc", "abc123"));
        assert!(!token_ok("", ""));
    }
}
