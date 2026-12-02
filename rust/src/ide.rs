//! Local Monaco-based Web IDE server (`ibex ide`):
//!   - Binds 127.0.0.1 only with per-boot token authentication
//!   - Serves embedded `index.html` + vendored Monaco assets
//!   - Cwd-jailed `/api/tree`, `/api/file`, `/api/state`, `/api/events` (SSE), `/api/action`

use crate::agent::{Agent, AgentEvent};
use crate::config::{app_dir, resolve_repos, split_model, IbexConfig};
use crate::constants::{VERSION, WEB_DEFAULT_PORT};
use crate::llm::MessageContent;
use crate::pricing::cost_usd;
use crate::protocol::default_client_factory;
use crate::session::{list_sessions, Session};
use crate::tools::{inside_root, ToolKit, SKIP_DIRS};
use axum::{
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse,
    },
    routing::{get, post},
    Json, Router,
};
use futures_util::stream::Stream;
use rand::Rng;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc};

const IDE_HTML: &str = include_str!("../../src/ide/index.html");

#[derive(Clone)]
struct IdeState {
    token: String,
    root: PathBuf,
    cfg: Arc<Mutex<IbexConfig>>,
    session: Arc<Mutex<Session>>,
    busy: Arc<Mutex<bool>>,
    mode: Arc<Mutex<String>>,
    tx: broadcast::Sender<String>,
}

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
    path: Option<String>,
    q: Option<String>,
}

fn check_auth(q: &Option<String>, headers: &HeaderMap, expected: &str) -> bool {
    q.as_deref() == Some(expected)
        || headers.get("x-goat-token").and_then(|v| v.to_str().ok()) == Some(expected)
        || headers.get("x-ibex-token").and_then(|v| v.to_str().ok()) == Some(expected)
}

fn build_tree(dir: &Path, root: &Path, depth: usize) -> Vec<Value> {
    if depth > 6 {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<_> = entries.flatten().collect();
    items.sort_by(|a, b| {
        let da = a.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let db = b.file_type().map(|t| t.is_dir()).unwrap_or(false);
        db.cmp(&da).then_with(|| a.file_name().cmp(&b.file_name()))
    });
    let mut out = Vec::new();
    for e in items {
        let name = e.file_name().to_string_lossy().to_string();
        if SKIP_DIRS.contains(&name.as_str())
            || (name.starts_with('.') && name != ".github" && name != ".vscode")
        {
            continue;
        }
        let abs = e.path();
        let rel = abs
            .strip_prefix(root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if abs.is_dir() {
            out.push(json!({
                "name": name,
                "path": rel,
                "dir": true,
                "children": build_tree(&abs, root, depth + 1)
            }));
        } else {
            let size = fs::metadata(&abs).map(|m| m.len()).unwrap_or(0);
            out.push(json!({
                "name": name,
                "path": rel,
                "dir": false,
                "size": size,
                "lang": "plaintext"
            }));
        }
        if out.len() > 2000 {
            break;
        }
    }
    out
}

pub async fn run_ide(port: Option<u16>, open_browser: bool, cfg: IbexConfig) -> anyhow::Result<()> {
    let token: String = (0..12)
        .map(|_| format!("{:02x}", rand::thread_rng().gen::<u8>()))
        .collect();
    let root = std::env::current_dir()?;
    let port = port.unwrap_or(WEB_DEFAULT_PORT);
    let session = Session::new(&root, &cfg.model);
    let (tx, _) = broadcast::channel::<String>(256);
    let state = IdeState {
        token: token.clone(),
        root: root.clone(),
        cfg: Arc::new(Mutex::new(cfg.clone())),
        session: Arc::new(Mutex::new(session)),
        busy: Arc::new(Mutex::new(false)),
        mode: Arc::new(Mutex::new(if cfg.auto_approve {
            "bypass".into()
        } else {
            "default".into()
        })),
        tx,
    };

    let app = Router::new()
        .route("/", get(|| async { Html(IDE_HTML) }))
        .route("/vendor/vs/*path", get(serve_vendor))
        .route("/api/events", get(sse_events))
        .route("/api/state", get(get_state))
        .route("/api/tree", get(get_tree))
        .route("/api/git", get(get_git))
        .route("/api/search", get(get_search))
        .route("/api/exec", post(post_exec))
        .route("/api/file", get(get_file).post(post_file))
        .route("/api/action", post(post_action))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let actual = listener.local_addr()?.port();
    let url = format!("http://127.0.0.1:{actual}/?token={token}");
    println!("\n  Ibex IDE (GoatCode v{VERSION})");
    println!("  {url}");
    println!("  workspace: {}", root.display());
    println!("  model:     {}", cfg.model);
    println!("  Ctrl+C to stop\n");

    if open_browser {
        #[cfg(target_os = "windows")]
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", &url])
            .spawn();
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("open").arg(&url).spawn();
        #[cfg(target_os = "linux")]
        let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
    }

    axum::serve(listener, app).await?;
    Ok(())
}

async fn serve_vendor(AxumPath(rel): AxumPath<String>) -> impl IntoResponse {
    if rel.contains("..") {
        return (StatusCode::FORBIDDEN, Vec::new()).into_response();
    }
    let home_vendor = app_dir().join("ide-vendor").join("vs").join(&rel);
    let local_vendor = PathBuf::from("src/ide/vendor/vs").join(&rel);
    let bytes = fs::read(&home_vendor).or_else(|_| fs::read(&local_vendor));
    match bytes {
        Ok(b) => {
            let ct = if rel.ends_with(".js") {
                "text/javascript"
            } else if rel.ends_with(".css") {
                "text/css"
            } else if rel.ends_with(".ttf") {
                "font/ttf"
            } else {
                "application/octet-stream"
            };
            ([(axum::http::header::CONTENT_TYPE, ct)], b).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, b"not found".to_vec()).into_response(),
    }
}

async fn sse_events(
    State(state): State<IdeState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    if !check_auth(&q.token, &headers, &state.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let rx = state.tx.subscribe();
    let hello = json!({
        "kind": "hello",
        "token": state.token,
        "state": snapshot(&state),
    })
    .to_string();

    let stream = futures_util::stream::unfold(
        (Some(hello), rx),
        |(pending_hello, mut rx)| async move {
            if let Some(h) = pending_hello {
                return Some((Ok(Event::default().data(h)), (None, rx)));
            }
            loop {
                match rx.recv().await {
                    Ok(msg) => return Some((Ok(Event::default().data(msg)), (None, rx))),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    );
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

fn snapshot(state: &IdeState) -> Value {
    let cfg = state.cfg.lock().unwrap();
    let sess = state.session.lock().unwrap();
    let busy = *state.busy.lock().unwrap();
    let mode = state.mode.lock().unwrap().clone();
    let cost = cost_usd(&sess.model, &sess.usage);
    let reg = crate::providers::ProviderRegistry::new(&cfg.endpoints);
    let mut models = vec![cfg.model.clone()];
    if let Some(p) = reg.get(&cfg.provider) {
        for m in &p.models {
            let full = format!("{}/{m}", cfg.provider);
            if !models.contains(&full) {
                models.push(full);
            }
        }
    }
    models.truncate(30);
    json!({
        "session": {"id": sess.id, "title": sess.title, "cwd": state.root},
        "model": cfg.model,
        "models": models,
        "mode": mode,
        "version": VERSION,
        "busy": busy,
        "usage": sess.usage,
        "contextTokens": sess.estimated_tokens(),
        "cost": cost,
        "openFiles": [],
        "mcpServers": cfg.mcp_servers.len(),
        "skills": 0,
    })
}

async fn get_git(
    State(state): State<IdeState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    if !check_auth(&q.token, &headers, &state.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let mut branch: Option<String> = None;
    let mut changes = serde_json::Map::new();
    if let Ok(b) = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(&state.root)
        .output()
    {
        if b.status.success() {
            let s = String::from_utf8_lossy(&b.stdout).trim().to_string();
            if !s.is_empty() {
                branch = Some(s);
            }
        }
    }
    if let Ok(st) = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&state.root)
        .output()
    {
        if st.status.success() {
            for line in String::from_utf8_lossy(&st.stdout).lines() {
                if line.len() < 4 {
                    continue;
                }
                let code = line[..2].trim();
                let file = line[3..].trim_matches('"').replace('\\', "/");
                if !file.is_empty() {
                    let badge = if code == "??" { "?" } else { &code[..1.min(code.len())] };
                    changes.insert(file, json!(badge));
                }
            }
        }
    }
    Ok(Json(json!({"branch": branch, "changes": changes})))
}

async fn get_search(
    State(state): State<IdeState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    if !check_auth(&q.token, &headers, &state.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let query = q.q.unwrap_or_default();
    let ql = query.trim().to_lowercase();
    let mut hits = Vec::new();
    if !ql.is_empty() {
        let walker = ignore::WalkBuilder::new(&state.root)
            .hidden(false)
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                !(e.file_type().is_some_and(|ft| ft.is_dir()) && SKIP_DIRS.contains(&name.as_ref()))
            })
            .build();
        for entry in walker.flatten() {
            if hits.len() >= 80 {
                break;
            }
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let p = entry.path();
            if fs::metadata(p).map(|m| m.len() > 512_000).unwrap_or(true) {
                continue;
            }
            if let Ok(txt) = fs::read_to_string(p) {
                let rel = p
                    .strip_prefix(&state.root)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                for (i, line) in txt.lines().enumerate() {
                    if hits.len() >= 80 {
                        break;
                    }
                    if line.to_lowercase().contains(&ql) {
                        hits.push(json!({
                            "path": rel,
                            "line": i + 1,
                            "text": line.trim().chars().take(140).collect::<String>(),
                        }));
                    }
                }
            }
        }
    }
    Ok(Json(json!({"query": query, "hits": hits})))
}

async fn post_exec(
    State(state): State<IdeState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    if !check_auth(&q.token, &headers, &state.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let command = body.get("command").and_then(|v| v.as_str()).unwrap_or("").trim();
    if command.is_empty() {
        return Ok(Json(json!({"ok": false, "exitCode": 1, "output": "command is required"})));
    }
    let (sh, flag) = if cfg!(windows) {
        ("cmd.exe", "/C")
    } else {
        ("/bin/sh", "-c")
    };
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        tokio::process::Command::new(sh)
            .arg(flag)
            .arg(command)
            .current_dir(&state.root)
            .output(),
    )
    .await;
    match out {
        Ok(Ok(o)) => {
            let mut txt = String::from_utf8_lossy(&o.stdout).to_string();
            txt.push_str(&String::from_utf8_lossy(&o.stderr));
            Ok(Json(json!({
                "ok": o.status.success(),
                "exitCode": o.status.code().unwrap_or(1),
                "output": txt.chars().take(32_000).collect::<String>(),
            })))
        }
        Ok(Err(e)) => Ok(Json(json!({"ok": false, "exitCode": 1, "output": e.to_string()}))),
        Err(_) => Ok(Json(json!({"ok": false, "exitCode": 124, "output": "command timed out after 15s"}))),
    }
}

async fn get_state(
    State(state): State<IdeState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    if !check_auth(&q.token, &headers, &state.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let mut snap = snapshot(&state);
    snap["sessions"] = json!(list_sessions().into_iter().take(12).collect::<Vec<_>>());
    Ok(Json(snap))
}

async fn get_tree(
    State(state): State<IdeState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    if !check_auth(&q.token, &headers, &state.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Json(json!({
        "root": state.root,
        "tree": build_tree(&state.root, &state.root, 0),
    })))
}

async fn get_file(
    State(state): State<IdeState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !check_auth(&q.token, &headers, &state.token) {
        return Err((StatusCode::UNAUTHORIZED, Json(json!({"error":"unauthorized"}))));
    }
    let rel = q.path.unwrap_or_default();
    let abs = inside_root(&state.root, &rel)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({"error": e.to_string()}))))?;
    let content = fs::read_to_string(&abs)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({"error": e.to_string()}))))?;
    Ok(Json(json!({"path": rel, "content": content})))
}

async fn post_file(
    State(state): State<IdeState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !check_auth(&q.token, &headers, &state.token) {
        return Err((StatusCode::UNAUTHORIZED, Json(json!({"error":"unauthorized"}))));
    }
    let rel = body.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let content = body.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let abs = inside_root(&state.root, rel)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({"error": e.to_string()}))))?;
    fs::write(&abs, content)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({"error": e.to_string()}))))?;
    Ok(Json(json!({"ok": true})))
}

async fn post_action(
    State(state): State<IdeState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    if !check_auth(&q.token, &headers, &state.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let action = body.get("action").and_then(|v| v.as_str()).unwrap_or("");
    match action {
        "mode" => {
            if let Some(m) = body.get("mode").and_then(|v| v.as_str()) {
                *state.mode.lock().unwrap() = m.to_string();
                let _ = state.tx.send(json!({"kind":"state","state":snapshot(&state)}).to_string());
            }
            Ok(Json(json!({"ok": true})))
        }
        "model" => {
            if let Some(m) = body.get("model").and_then(|v| v.as_str()) {
                let mut cfg = state.cfg.lock().unwrap();
                cfg.model = m.to_string();
                split_model(&mut cfg);
                let _ = crate::config::save_config(&cfg);
                state.session.lock().unwrap().model = cfg.model.clone();
            }
            Ok(Json(json!({"ok": true})))
        }
        "new_session" => {
            if *state.busy.lock().unwrap() {
                return Ok(Json(json!({"ok": false, "error": "busy"})));
            }
            let model = state.cfg.lock().unwrap().model.clone();
            let next = Session::new(&state.root, &model);
            let sid = next.id.clone();
            *state.session.lock().unwrap() = next;
            let _ = state.tx.send(json!({"kind":"state","state":snapshot(&state)}).to_string());
            Ok(Json(json!({"ok": true, "sessionId": sid})))
        }
        "prompt" => {
            if *state.busy.lock().unwrap() {
                return Ok(Json(json!({"ok": false, "error": "busy"})));
            }
            let text = body.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let st = state.clone();
            tokio::spawn(async move {
                *st.busy.lock().unwrap() = true;
                let _ = st.tx.send(json!({"kind":"user","text":text}).to_string());
                let cfg = st.cfg.lock().unwrap().clone();
                if let Some(client) = default_client_factory(&cfg) {
                    let sess = st.session.lock().unwrap().clone();
                    let mut tk = ToolKit::new(st.root.clone(), resolve_repos(&cfg.repos, &st.root));
                    tk.auto_approve = true;
                    let mut agent = Agent::new(client, sess, Arc::new(tk));
                    let (etx, mut erx) = mpsc::channel(64);
                    let h = tokio::spawn(async move {
                        agent.run_turn(MessageContent::Text(text), etx).await;
                        agent.session
                    });
                    while let Some(ev) = erx.recv().await {
                        let msg = match ev {
                            AgentEvent::Text(t) => json!({"kind":"agent","ev":{"kind":"text","text":t}}),
                            AgentEvent::ToolStart { tool, args, call_id } => {
                                json!({"kind":"agent","ev":{"kind":"tool_start","tool":tool,"args":args,"callId":call_id}})
                            }
                            AgentEvent::ToolEnd { tool, result, ok, call_id, duration_ms } => {
                                json!({"kind":"agent","ev":{"kind":"tool_end","tool":tool,"result":result,"ok":ok,"callId":call_id,"durationMs":duration_ms}})
                            }
                            AgentEvent::Error(e) => json!({"kind":"error","text":e}),
                            AgentEvent::Done => json!({"kind":"agent","ev":{"kind":"done"}}),
                            _ => continue,
                        };
                        let _ = st.tx.send(msg.to_string());
                    }
                    if let Ok(updated) = h.await {
                        *st.session.lock().unwrap() = updated;
                    }
                } else {
                    let _ = st.tx.send(json!({"kind":"error","text":"no usable provider credentials"}).to_string());
                }
                *st.busy.lock().unwrap() = false;
            });
            Ok(Json(json!({"ok": true})))
        }
        _ => Ok(Json(json!({"ok": true}))),
    }
}
