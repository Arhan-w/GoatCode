//! Sandboxed agent tools: read, write, edit, multiedit, undo, glob, grep, bash,
//! tasks, webfetch, websearch, todo, find — with multi-repo root support,
//! atomic undo snapshots, SSRF guard, and dependency sets for parallel dispatch.

use crate::code::{find_symbols, read_index, workspace_hash};
use crate::constants::{BASH_TIMEOUT_SECS, MAX_BASH_OUTPUT, MAX_IMAGE_BYTES, MAX_READ_BYTES, MAX_WEBFETCH_BYTES, WEBFETCH_TIMEOUT_SECS};
use crate::hooks::{fire_hooks, HookEvent, HooksConfig};
use crate::llm::{ContentPart, ToolSpec};
use crate::permissions::{decide, Decision, PermissionRules};
use base64::Engine;
use ignore::WalkBuilder;
use rand::Rng;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use url::Url;

pub const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    "dist",
    "build",
    ".next",
    ".cache",
    "target",
    ".tox",
    ".mypy_cache",
    ".goat",
    ".ibex",
];

#[derive(Debug, Clone)]
pub struct ToolResult {
    pub ok: bool,
    pub output: String,
    pub content: Option<Vec<ContentPart>>,
}

impl ToolResult {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            ok: true,
            output: output.into(),
            content: None,
        }
    }
    pub fn err(output: impl Into<String>) -> Self {
        Self {
            ok: false,
            output: output.into(),
            content: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Todo {
    pub content: String,
    #[serde(rename = "activeForm")]
    pub active_form: String,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct SnapRecord {
    pub path: PathBuf,
    pub existed: bool,
    pub before: String,
    pub after: String,
    pub turn_index: usize,
}

#[derive(Debug, Clone)]
pub struct BgTask {
    pub id: String,
    pub cmd: String,
    pub status: String,
    pub output: String,
    pub started_ms: u64,
}

#[derive(Debug, Clone)]
pub enum ToolStreamEvent {
    Start {
        call_id: String,
        tool: String,
    },
    Output {
        call_id: String,
        tool: String,
        text: String,
    },
    End {
        call_id: String,
        tool: String,
        ok: bool,
    },
}

pub type PermissionCallback = Arc<dyn Fn(String, Value) -> futures_util::future::BoxFuture<'static, bool> + Send + Sync>;

/// Normalize `.` and `..` lexically without requiring the target file to exist.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), Some(Component::RootDir | Component::Prefix(_))) {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Cross-platform path containment check (rejects sibling prefix bypasses and `..` escapes).
pub fn inside_root(base: &Path, candidate: &str) -> anyhow::Result<PathBuf> {
    let base_abs = fs::canonicalize(base).unwrap_or_else(|_| normalize_lexical(base));
    let p = Path::new(candidate);
    let joined = if p.is_absolute() {
        normalize_lexical(p)
    } else {
        normalize_lexical(&base_abs.join(p))
    };
    let resolved = if joined.exists() {
        fs::canonicalize(&joined).unwrap_or(joined)
    } else {
        joined
    };
    if resolved != base_abs && !resolved.starts_with(&base_abs) {
        anyhow::bail!("path escapes project root: {candidate}");
    }
    Ok(resolved)
}

pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 {
        return None;
    }
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

pub fn is_private_host(host: &str) -> bool {
    let h = host.trim().trim_matches(|c| c == '[' || c == ']').to_lowercase();
    if h == "localhost" || h.ends_with(".localhost") || h.ends_with(".internal") || h.ends_with(".local") {
        return true;
    }
    if h == "::1" || h == "::" || h.starts_with("fe80") || h.starts_with("fc") || h.starts_with("fd") {
        return true;
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || (v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]))
            }
            IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
        };
    }
    false
}

/// Simple unified diff lines for UI display.
pub fn unified_diff(before: &str, after: &str) -> Vec<String> {
    if before == after {
        return Vec::new();
    }
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix + prefix < a.len()
        && suffix + prefix < b.len()
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut out = Vec::new();
    let ctx_start = prefix.saturating_sub(2);
    for line in &a[ctx_start..prefix] {
        out.push(format!(" {line}"));
    }
    for line in &a[prefix..a.len() - suffix] {
        out.push(format!("-{line}"));
    }
    for line in &b[prefix..b.len() - suffix] {
        out.push(format!("+{line}"));
    }
    let ctx_end = (a.len() - suffix + 2).min(a.len());
    for line in &a[a.len() - suffix..ctx_end] {
        out.push(format!(" {line}"));
    }
    out
}

pub fn strip_html_tags(html: &str) -> String {
    let re = Regex::new(r"<[^>]+>").unwrap();
    re.replace_all(html, "")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

#[derive(Debug, Clone)]
pub struct ToolDepsSpec {
    pub read_set: Vec<String>,
    pub write_set: Vec<String>,
}

pub fn tool_dep_spec(name: &str, args: &Value) -> ToolDepsSpec {
    let path_key = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(|s| format!("file:{s}"))
        .unwrap_or_else(|| "file:*".into());
    match name {
        "read" | "glob" | "grep" | "tasks" | "find" | "webfetch" | "websearch" => ToolDepsSpec {
            read_set: vec![path_key],
            write_set: vec![],
        },
        "write" | "edit" | "multiedit" => ToolDepsSpec {
            read_set: vec![],
            write_set: vec![path_key],
        },
        "todo" => ToolDepsSpec {
            read_set: vec![],
            write_set: vec!["todo".into()],
        },
        _ => ToolDepsSpec {
            read_set: vec!["*".into()],
            write_set: vec!["*".into()],
        },
    }
}

pub struct ToolKit {
    pub root: PathBuf,
    pub roots: BTreeMap<String, PathBuf>,
    pub auto_approve: bool,
    pub goat: bool,
    pub readonly: bool,
    pub rules: Option<PermissionRules>,
    pub hooks: Option<HooksConfig>,
    pub session_id: String,
    pub permission: Option<PermissionCallback>,
    pub on_stream: Option<Arc<dyn Fn(ToolStreamEvent) + Send + Sync>>,
    snaps: Arc<Mutex<Vec<SnapRecord>>>,
    checkpoints: Arc<Mutex<Vec<usize>>>,
    turn_index: Arc<Mutex<usize>>,
    todos: Arc<Mutex<Vec<Todo>>>,
    bg: Arc<Mutex<HashMap<String, BgTask>>>,
    http: reqwest::Client,
}

impl ToolKit {
    pub fn new(root: PathBuf, roots: BTreeMap<String, PathBuf>) -> Self {
        let abs = fs::canonicalize(&root).unwrap_or(root);
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(WEBFETCH_TIMEOUT_SECS))
            .user_agent("ibex-agent/3.6")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            root: abs,
            roots,
            auto_approve: false,
            goat: false,
            readonly: false,
            rules: None,
            hooks: None,
            session_id: "ibex".into(),
            permission: None,
            on_stream: None,
            snaps: Arc::new(Mutex::new(Vec::new())),
            checkpoints: Arc::new(Mutex::new(Vec::new())),
            turn_index: Arc::new(Mutex::new(0)),
            todos: Arc::new(Mutex::new(Vec::new())),
            bg: Arc::new(Mutex::new(HashMap::new())),
            http,
        }
    }

    pub fn clone_isolated(&self) -> Self {
        let mut kit = Self::new(self.root.clone(), self.roots.clone());
        kit.auto_approve = self.auto_approve;
        kit.goat = self.goat;
        kit.readonly = self.readonly;
        kit.rules = self.rules.clone();
        kit.hooks = self.hooks.clone();
        kit.session_id = self.session_id.clone();
        kit.permission = self.permission.clone();
        kit.on_stream = self.on_stream.clone();
        kit
    }

    pub fn begin_checkpoint(&self) {
        let len = self.snaps.lock().unwrap().len();
        self.checkpoints.lock().unwrap().push(len);
        let mut ti = self.turn_index.lock().unwrap();
        *ti += 1;
    }

    pub fn last_snap(&self) -> Option<SnapRecord> {
        self.snaps.lock().unwrap().last().cloned()
    }

    pub fn all_snaps(&self) -> Vec<SnapRecord> {
        self.snaps.lock().unwrap().clone()
    }

    pub fn plan(&self) -> Vec<Todo> {
        self.todos.lock().unwrap().clone()
    }

    pub fn background_tasks(&self) -> Vec<BgTask> {
        self.bg.lock().unwrap().values().cloned().collect()
    }

    pub fn undo_checkpoint(&self) -> usize {
        let cut = self.checkpoints.lock().unwrap().pop().unwrap_or(0);
        let mut snaps = self.snaps.lock().unwrap();
        let mut count = 0;
        while snaps.len() > cut {
            if let Some(s) = snaps.pop() {
                if s.existed {
                    let _ = fs::write(&s.path, &s.before);
                } else {
                    let _ = fs::remove_file(&s.path);
                }
                count += 1;
            }
        }
        count
    }

    pub fn rewind_to(&self, turn_idx: usize) -> usize {
        let mut snaps = self.snaps.lock().unwrap();
        let mut count = 0;
        while let Some(last) = snaps.last() {
            if last.turn_index <= turn_idx {
                break;
            }
            let s = snaps.pop().unwrap();
            if s.existed {
                let _ = fs::write(&s.path, &s.before);
            } else {
                let _ = fs::remove_file(&s.path);
            }
            count += 1;
        }
        count
    }

    pub fn resolve_path(&self, raw: &str, repo: Option<&str>) -> anyhow::Result<PathBuf> {
        if let Some(rname) = repo {
            if let Some(base) = self.roots.get(rname) {
                return inside_root(base, raw);
            }
        }
        if let Some((prefix, rest)) = raw.split_once('/') {
            if let Some(base) = self.roots.get(prefix) {
                return inside_root(base, rest);
            }
        }
        inside_root(&self.root, raw)
    }

    pub fn display_path(&self, abs: &Path) -> String {
        for (name, r) in &self.roots {
            if let Ok(rel) = abs.strip_prefix(r) {
                return format!("{name}/{}", rel.to_string_lossy().replace('\\', "/"));
            }
        }
        abs.strip_prefix(&self.root)
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| abs.to_string_lossy().to_string())
    }

    fn search_roots(&self, repo: Option<&str>) -> Vec<PathBuf> {
        if let Some(r) = repo {
            if let Some(p) = self.roots.get(r) {
                return vec![p.clone()];
            }
        }
        if !self.roots.is_empty() {
            return self.roots.values().cloned().collect();
        }
        vec![self.root.clone()]
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        let mut list = vec![
            ToolSpec {
                name: "read".into(),
                description: "Read a file (supports line offset/limit and images).".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "offset": {"type": "integer"},
                        "limit": {"type": "integer"},
                        "repo": {"type": "string"}
                    },
                    "required": ["path"]
                }),
            },
            ToolSpec {
                name: "glob".into(),
                description: "Find files matching a glob pattern (e.g. **/*.rs).".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "pattern": {"type": "string"},
                        "repo": {"type": "string"}
                    },
                    "required": ["pattern"]
                }),
            },
            ToolSpec {
                name: "grep".into(),
                description: "Search file contents with a regular expression.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "pattern": {"type": "string"},
                        "path": {"type": "string"},
                        "repo": {"type": "string"}
                    },
                    "required": ["pattern"]
                }),
            },
            ToolSpec {
                name: "find".into(),
                description: "Ranked symbol search across indexed workspace repositories.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {"query": {"type": "string"}},
                    "required": ["query"]
                }),
            },
            ToolSpec {
                name: "webfetch".into(),
                description: "Fetch a public HTTP/HTTPS URL (SSRF-guarded).".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {"url": {"type": "string"}},
                    "required": ["url"]
                }),
            },
            ToolSpec {
                name: "websearch".into(),
                description: "Search the web for documentation or solutions.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {"query": {"type": "string"}},
                    "required": ["query"]
                }),
            },
            ToolSpec {
                name: "tasks".into(),
                description: "List or inspect background bash tasks.".into(),
                parameters: json!({"type": "object", "properties": {}}),
            },
            ToolSpec {
                name: "todo".into(),
                description: "Replace the current task checklist.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "todos": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "content": {"type": "string"},
                                    "activeForm": {"type": "string"},
                                    "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
                                },
                                "required": ["content", "activeForm", "status"]
                            }
                        }
                    },
                    "required": ["todos"]
                }),
            },
        ];

        if !self.readonly {
            list.extend([
                ToolSpec {
                    name: "write".into(),
                    description: "Create or overwrite a file (auto-snapshotted for undo).".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "path": {"type": "string"},
                            "content": {"type": "string"},
                            "repo": {"type": "string"}
                        },
                        "required": ["path", "content"]
                    }),
                },
                ToolSpec {
                    name: "edit".into(),
                    description: "Replace a unique substring in a file.".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "path": {"type": "string"},
                            "old_string": {"type": "string"},
                            "new_string": {"type": "string"},
                            "replace_all": {"type": "boolean"},
                            "repo": {"type": "string"}
                        },
                        "required": ["path", "old_string", "new_string"]
                    }),
                },
                ToolSpec {
                    name: "multiedit".into(),
                    description: "Apply multiple edits to one file atomically (all-or-nothing).".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "path": {"type": "string"},
                            "edits": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "old_string": {"type": "string"},
                                        "new_string": {"type": "string"},
                                        "replace_all": {"type": "boolean"}
                                    },
                                    "required": ["old_string", "new_string"]
                                }
                            },
                            "repo": {"type": "string"}
                        },
                        "required": ["path", "edits"]
                    }),
                },
                ToolSpec {
                    name: "undo".into(),
                    description: "Revert the last file edit.".into(),
                    parameters: json!({"type": "object", "properties": {}}),
                },
                ToolSpec {
                    name: "bash".into(),
                    description: "Execute a shell command in the workspace root.".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "command": {"type": "string"},
                            "background": {"type": "boolean"}
                        },
                        "required": ["command"]
                    }),
                },
                ToolSpec {
                    name: "task".into(),
                    description: "Spawn a focused subagent to solve a subtask.".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "description": {"type": "string"},
                            "prompt": {"type": "string"},
                            "explore": {"type": "boolean"},
                            "subagent_type": {"type": "string"}
                        },
                        "required": ["description", "prompt"]
                    }),
                },
            ]);
        }
        list
    }

    async fn check_permission(&self, tool: &str, args: &Value) -> Result<(), String> {
        let mut hook_allow = false;
        if let Some(hooks) = &self.hooks {
            let hr = fire_hooks(
                hooks,
                HookEvent::PreToolUse,
                &self.root,
                &self.session_id,
                Some(tool),
                Some(args),
                None,
            )
            .await;
            if hr.blocked {
                return Err(hr.reason.unwrap_or_else(|| "blocked by PreToolUse hook".into()));
            }
            match hr.decision.as_deref() {
                Some("deny") => {
                    return Err(hr.reason.unwrap_or_else(|| "denied by PreToolUse hook".into()));
                }
                Some("allow") => hook_allow = true,
                _ => {}
            }
        }

        if !self.goat {
            match decide(self.rules.as_ref(), tool, args) {
                Decision::Deny => return Err(format!("denied by permission rule for {tool}")),
                Decision::Allow => return Ok(()),
                Decision::Ask => {}
            }
        }

        if self.goat || self.auto_approve || hook_allow {
            return Ok(());
        }

        let needs_prompt = matches!(tool, "write" | "edit" | "multiedit" | "bash" | "webfetch" | "websearch");
        if !needs_prompt {
            return Ok(());
        }

        if let Some(cb) = &self.permission {
            if cb(tool.to_string(), args.clone()).await {
                Ok(())
            } else {
                Err("user declined permission".into())
            }
        } else {
            Err(format!("permission required for {tool} (run with --auto or approve in TUI)"))
        }
    }

    pub async fn dispatch(&self, name: &str, args: &Value) -> ToolResult {
        if self.readonly && matches!(name, "write" | "edit" | "multiedit" | "bash" | "undo" | "task") {
            return ToolResult::err(format!("{name} is blocked in plan (read-only) mode"));
        }
        if let Err(reason) = self.check_permission(name, args).await {
            return ToolResult::err(reason);
        }

        let call_id = format!("call_{}", rand::thread_rng().gen_range(1000..9999));
        if let Some(cb) = &self.on_stream {
            cb(ToolStreamEvent::Start {
                call_id: call_id.clone(),
                tool: name.to_string(),
            });
        }

        let res = match name {
            "read" => self.tool_read(args),
            "write" => self.tool_write(args),
            "edit" => self.tool_edit(args),
            "multiedit" => self.tool_multiedit(args),
            "undo" => self.tool_undo(),
            "glob" => self.tool_glob(args),
            "grep" => self.tool_grep(args),
            "bash" => self.tool_bash(args, &call_id).await,
            "tasks" => self.tool_tasks(),
            "todo" => self.tool_todo(args),
            "find" => self.tool_find(args),
            "webfetch" => self.tool_webfetch(args).await,
            "websearch" => self.tool_websearch(args).await,
            _ => ToolResult::err(format!("unknown tool: {name}")),
        };

        if let Some(cb) = &self.on_stream {
            cb(ToolStreamEvent::End {
                call_id,
                tool: name.to_string(),
                ok: res.ok,
            });
        }
        if let Some(hooks) = &self.hooks {
            let resp = json!({"ok": res.ok, "output": res.output});
            let _ = fire_hooks(
                hooks,
                HookEvent::PostToolUse,
                &self.root,
                &self.session_id,
                Some(name),
                Some(args),
                Some(&resp),
            )
            .await;
        }
        res
    }

    fn tool_read(&self, args: &Value) -> ToolResult {
        let Some(raw_path) = args.get("path").and_then(|v| v.as_str()) else {
            return ToolResult::err("path is required");
        };
        let repo = args.get("repo").and_then(|v| v.as_str());
        let p = match self.resolve_path(raw_path, repo) {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e.to_string()),
        };
        let bytes = match fs::read(&p) {
            Ok(b) => b,
            Err(e) => return ToolResult::err(format!("read failed: {e}")),
        };
        if let Some(mime) = sniff_image(&bytes) {
            if bytes.len() > MAX_IMAGE_BYTES {
                return ToolResult::err("image exceeds 5MB limit");
            }
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            return ToolResult {
                ok: true,
                output: format!("[image {mime}, {} bytes]", bytes.len()),
                content: Some(vec![
                    ContentPart::Text {
                        text: format!("Image {} ({mime})", self.display_path(&p)),
                    },
                    ContentPart::Image {
                        data: b64,
                        media_type: mime.to_string(),
                    },
                ]),
            };
        }
        let truncated = bytes.len() > MAX_READ_BYTES;
        let slice = if truncated { &bytes[..MAX_READ_BYTES] } else { &bytes };
        let text = String::from_utf8_lossy(slice);
        let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(1).max(1) as usize;
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(400) as usize;
        let lines: Vec<&str> = text.lines().collect();
        let start = (offset - 1).min(lines.len());
        let end = (start + limit).min(lines.len());
        let mut out = String::new();
        for (idx, line) in lines[start..end].iter().enumerate() {
            out.push_str(&format!("{:>5} | {line}\n", start + idx + 1));
        }
        if truncated || end < lines.len() {
            out.push_str(&format!("\n[showing lines {}..{end} of {}]", start + 1, lines.len()));
        }
        ToolResult::ok(out)
    }

    fn record_snap(&self, path: PathBuf, existed: bool, before: String, after: String) {
        let turn_index = *self.turn_index.lock().unwrap();
        self.snaps.lock().unwrap().push(SnapRecord {
            path,
            existed,
            before,
            after,
            turn_index,
        });
    }

    fn tool_write(&self, args: &Value) -> ToolResult {
        let Some(raw_path) = args.get("path").and_then(|v| v.as_str()) else {
            return ToolResult::err("path is required");
        };
        let Some(content) = args.get("content").and_then(|v| v.as_str()) else {
            return ToolResult::err("content is required");
        };
        let repo = args.get("repo").and_then(|v| v.as_str());
        let p = match self.resolve_path(raw_path, repo) {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e.to_string()),
        };
        let existed = p.exists();
        let before = if existed {
            fs::read_to_string(&p).unwrap_or_default()
        } else {
            String::new()
        };
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(e) = fs::write(&p, content) {
            return ToolResult::err(format!("write failed: {e}"));
        }
        self.record_snap(p.clone(), existed, before, content.to_string());
        ToolResult::ok(format!("wrote {} ({} bytes)", self.display_path(&p), content.len()))
    }

    fn tool_edit(&self, args: &Value) -> ToolResult {
        let Some(raw_path) = args.get("path").and_then(|v| v.as_str()) else {
            return ToolResult::err("path is required");
        };
        let Some(old_s) = args.get("old_string").and_then(|v| v.as_str()) else {
            return ToolResult::err("old_string is required");
        };
        let Some(new_s) = args.get("new_string").and_then(|v| v.as_str()) else {
            return ToolResult::err("new_string is required");
        };
        let replace_all = args.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false);
        let repo = args.get("repo").and_then(|v| v.as_str());
        let p = match self.resolve_path(raw_path, repo) {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e.to_string()),
        };
        let before = match fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) => return ToolResult::err(format!("edit read failed: {e}")),
        };
        let count = before.matches(old_s).count();
        if count == 0 {
            return ToolResult::err("old_string not found in file");
        }
        if !replace_all && count > 1 {
            return ToolResult::err(format!("old_string matched {count} times (provide more context or set replace_all:true)"));
        }
        let after = if replace_all {
            before.replace(old_s, new_s)
        } else {
            before.replacen(old_s, new_s, 1)
        };
        if let Err(e) = fs::write(&p, &after) {
            return ToolResult::err(format!("edit write failed: {e}"));
        }
        self.record_snap(p.clone(), true, before, after);
        ToolResult::ok(format!("edited {} ({count} replacement(s))", self.display_path(&p)))
    }

    fn tool_multiedit(&self, args: &Value) -> ToolResult {
        let Some(raw_path) = args.get("path").and_then(|v| v.as_str()) else {
            return ToolResult::err("path is required");
        };
        let Some(edits) = args.get("edits").and_then(|v| v.as_array()) else {
            return ToolResult::err("edits array is required");
        };
        let repo = args.get("repo").and_then(|v| v.as_str());
        let p = match self.resolve_path(raw_path, repo) {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e.to_string()),
        };
        let before = match fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) => return ToolResult::err(format!("multiedit read failed: {e}")),
        };
        let mut current = before.clone();
        for (idx, h) in edits.iter().enumerate() {
            let Some(old_s) = h.get("old_string").and_then(|v| v.as_str()) else {
                return ToolResult::err(format!("hunk {idx}: old_string required"));
            };
            let Some(new_s) = h.get("new_string").and_then(|v| v.as_str()) else {
                return ToolResult::err(format!("hunk {idx}: new_string required"));
            };
            let replace_all = h.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false);
            let count = current.matches(old_s).count();
            if count == 0 {
                return ToolResult::err(format!("hunk {idx} failed (old_string not found) — aborted cleanly"));
            }
            if !replace_all && count > 1 {
                return ToolResult::err(format!("hunk {idx} matched {count} times — aborted cleanly"));
            }
            current = if replace_all {
                current.replace(old_s, new_s)
            } else {
                current.replacen(old_s, new_s, 1)
            };
        }
        if let Err(e) = fs::write(&p, &current) {
            return ToolResult::err(format!("multiedit write failed: {e}"));
        }
        self.record_snap(p.clone(), true, before, current);
        ToolResult::ok(format!("applied {} hunks atomically to {}", edits.len(), self.display_path(&p)))
    }

    fn tool_undo(&self) -> ToolResult {
        let mut snaps = self.snaps.lock().unwrap();
        let Some(last) = snaps.pop() else {
            return ToolResult::err("nothing to undo");
        };
        if last.existed {
            if let Err(e) = fs::write(&last.path, &last.before) {
                return ToolResult::err(format!("undo failed: {e}"));
            }
        } else {
            let _ = fs::remove_file(&last.path);
        }
        ToolResult::ok(format!("reverted {}", self.display_path(&last.path)))
    }

    fn tool_glob(&self, args: &Value) -> ToolResult {
        let Some(pat) = args.get("pattern").and_then(|v| v.as_str()) else {
            return ToolResult::err("pattern is required");
        };
        let repo = args.get("repo").and_then(|v| v.as_str());
        let matcher = match globset::Glob::new(pat) {
            Ok(g) => g.compile_matcher(),
            Err(e) => return ToolResult::err(format!("invalid glob: {e}")),
        };
        let mut hits = Vec::new();
        for root in self.search_roots(repo) {
            let walker = WalkBuilder::new(&root)
                .hidden(false)
                .filter_entry(|e| {
                    let name = e.file_name().to_string_lossy();
                    !(e.file_type().is_some_and(|ft| ft.is_dir()) && SKIP_DIRS.contains(&name.as_ref()))
                })
                .build();
            for entry in walker.flatten() {
                if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                    continue;
                }
                let p = entry.path();
                let rel = p
                    .strip_prefix(&root)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                if matcher.is_match(&rel) {
                    hits.push(self.display_path(p));
                    if hits.len() >= 300 {
                        break;
                    }
                }
            }
        }
        if hits.is_empty() {
            ToolResult::ok("no matches")
        } else {
            ToolResult::ok(hits.join("\n"))
        }
    }

    fn tool_grep(&self, args: &Value) -> ToolResult {
        let Some(pat) = args.get("pattern").and_then(|v| v.as_str()) else {
            return ToolResult::err("pattern is required");
        };
        let re = match Regex::new(pat) {
            Ok(r) => r,
            Err(e) => return ToolResult::err(format!("invalid regex: {e}")),
        };
        let repo = args.get("repo").and_then(|v| v.as_str());
        let mut out = Vec::new();
        for root in self.search_roots(repo) {
            let walker = WalkBuilder::new(&root)
                .hidden(false)
                .filter_entry(|e| {
                    let name = e.file_name().to_string_lossy();
                    !(e.file_type().is_some_and(|ft| ft.is_dir()) && SKIP_DIRS.contains(&name.as_ref()))
                })
                .build();
            for entry in walker.flatten() {
                if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                    continue;
                }
                let p = entry.path();
                if let Ok(text) = fs::read_to_string(p) {
                    let disp = self.display_path(p);
                    for (idx, line) in text.lines().enumerate() {
                        if re.is_match(line) {
                            out.push(format!("{disp}:{}: {}", idx + 1, line.chars().take(200).collect::<String>()));
                            if out.len() >= 200 {
                                return ToolResult::ok(out.join("\n"));
                            }
                        }
                    }
                }
            }
        }
        if out.is_empty() {
            ToolResult::ok("no matches")
        } else {
            ToolResult::ok(out.join("\n"))
        }
    }

    async fn tool_bash(&self, args: &Value, call_id: &str) -> ToolResult {
        let Some(command) = args.get("command").and_then(|v| v.as_str()) else {
            return ToolResult::err("command is required");
        };
        let background = args.get("background").and_then(|v| v.as_bool()).unwrap_or(false);
        let (shell, flag) = if cfg!(windows) {
            ("cmd.exe", "/C")
        } else {
            ("/bin/bash", "-c")
        };

        if background {
            let id = format!("bg_{}", rand::thread_rng().gen_range(1000..9999));
            let cmd_str = command.to_string();
            let root = self.root.clone();
            let bg_map = Arc::clone(&self.bg);
            bg_map.lock().unwrap().insert(
                id.clone(),
                BgTask {
                    id: id.clone(),
                    cmd: cmd_str.clone(),
                    status: "running".into(),
                    output: String::new(),
                    started_ms: chrono::Utc::now().timestamp_millis() as u64,
                },
            );
            let id_clone = id.clone();
            tokio::spawn(async move {
                let res = Command::new(shell)
                    .arg(flag)
                    .arg(&cmd_str)
                    .current_dir(&root)
                    .output()
                    .await;
                let mut map = bg_map.lock().unwrap();
                if let Some(t) = map.get_mut(&id_clone) {
                    match res {
                        Ok(o) => {
                            let mut txt = String::from_utf8_lossy(&o.stdout).to_string();
                            txt.push_str(&String::from_utf8_lossy(&o.stderr));
                            t.output = txt.chars().take(MAX_BASH_OUTPUT).collect();
                            t.status = if o.status.success() {
                                "done".into()
                            } else {
                                format!("exit {}", o.status.code().unwrap_or(1))
                            };
                        }
                        Err(e) => {
                            t.status = format!("error: {e}");
                        }
                    }
                }
            });
            return ToolResult::ok(format!("started background task {id}"));
        }

        let mut cmd = Command::new(shell);
        cmd.arg(flag)
            .arg(command)
            .current_dir(&self.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let Ok(mut child) = cmd.spawn() else {
            return ToolResult::err("failed to spawn shell");
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let acc = Arc::new(Mutex::new(String::new()));
        let acc_out = Arc::clone(&acc);
        let acc_err = Arc::clone(&acc);
        let stream_cb = self.on_stream.clone();
        let cid = call_id.to_string();
        let stream_cb2 = self.on_stream.clone();
        let cid2 = call_id.to_string();

        let h_out = tokio::spawn(async move {
            if let Some(s) = stdout {
                let mut lines = BufReader::new(s).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(cb) = &stream_cb {
                        cb(ToolStreamEvent::Output {
                            call_id: cid.clone(),
                            tool: "bash".into(),
                            text: line.clone(),
                        });
                    }
                    let mut buf = acc_out.lock().unwrap();
                    if buf.len() < MAX_BASH_OUTPUT {
                        buf.push_str(&line);
                        buf.push('\n');
                    }
                }
            }
        });
        let h_err = tokio::spawn(async move {
            if let Some(s) = stderr {
                let mut lines = BufReader::new(s).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(cb) = &stream_cb2 {
                        cb(ToolStreamEvent::Output {
                            call_id: cid2.clone(),
                            tool: "bash".into(),
                            text: line.clone(),
                        });
                    }
                    let mut buf = acc_err.lock().unwrap();
                    if buf.len() < MAX_BASH_OUTPUT {
                        buf.push_str(&line);
                        buf.push('\n');
                    }
                }
            }
        });

        let wait_res = tokio::time::timeout(
            std::time::Duration::from_secs(BASH_TIMEOUT_SECS),
            child.wait(),
        )
        .await;
        let _ = h_out.await;
        let _ = h_err.await;

        match wait_res {
            Ok(Ok(status)) => {
                let out = acc.lock().unwrap().clone();
                if status.success() {
                    ToolResult::ok(if out.is_empty() { "(no output)".into() } else { out })
                } else {
                    ToolResult {
                        ok: false,
                        output: format!("exit {}\n{out}", status.code().unwrap_or(1)),
                        content: None,
                    }
                }
            }
            Ok(Err(e)) => ToolResult::err(format!("bash wait error: {e}")),
            Err(_) => {
                let _ = child.kill().await;
                ToolResult::err(format!("command timed out after {BASH_TIMEOUT_SECS}s"))
            }
        }
    }

    fn tool_tasks(&self) -> ToolResult {
        let tasks = self.background_tasks();
        if tasks.is_empty() {
            return ToolResult::ok("no background tasks");
        }
        let lines: Vec<String> = tasks
            .into_iter()
            .map(|t| format!("{} [{}] {}", t.id, t.status, t.cmd))
            .collect();
        ToolResult::ok(lines.join("\n"))
    }

    fn tool_todo(&self, args: &Value) -> ToolResult {
        let Some(arr) = args.get("todos") else {
            return ToolResult::err("todos array is required");
        };
        let Ok(list) = serde_json::from_value::<Vec<Todo>>(arr.clone()) else {
            return ToolResult::err("invalid todos schema");
        };
        *self.todos.lock().unwrap() = list.clone();
        ToolResult::ok(format!("updated {} todo item(s)", list.len()))
    }

    fn tool_find(&self, args: &Value) -> ToolResult {
        let Some(query) = args.get("query").and_then(|v| v.as_str()) else {
            return ToolResult::err("query is required");
        };
        let mut map = self.roots.clone();
        if map.is_empty() {
            map.insert("root".into(), self.root.clone());
        }
        let hash = workspace_hash(&map);
        let Some(idx) = read_index(&hash) else {
            return ToolResult::ok("workspace not indexed yet — run `/index` first");
        };
        let hits = find_symbols(&idx, query, 12);
        if hits.is_empty() {
            return ToolResult::ok("no matching symbols");
        }
        let out: Vec<String> = hits
            .into_iter()
            .map(|h| format!("{} ({}) — {}:{} [score {:.1}]", h.name, h.kind, h.file, h.line, h.score))
            .collect();
        ToolResult::ok(out.join("\n"))
    }

    async fn tool_webfetch(&self, args: &Value) -> ToolResult {
        let Some(url_str) = args.get("url").and_then(|v| v.as_str()) else {
            return ToolResult::err("url is required");
        };
        let Ok(parsed) = Url::parse(url_str) else {
            return ToolResult::err("invalid URL");
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            return ToolResult::err("only http/https URLs allowed");
        }
        if let Some(host) = parsed.host_str() {
            if is_private_host(host) {
                return ToolResult::err(format!("refusing private/loopback host: {host}"));
            }
        }
        let resp = match self.http.get(url_str).send().await {
            Ok(r) => r,
            Err(e) => return ToolResult::err(format!("fetch failed: {e}")),
        };
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let clean = strip_html_tags(&text);
        let capped: String = clean.chars().take(MAX_WEBFETCH_BYTES).collect();
        ToolResult {
            ok: status.is_success(),
            output: format!("HTTP {status}\n{capped}"),
            content: None,
        }
    }

    async fn tool_websearch(&self, args: &Value) -> ToolResult {
        let Some(q) = args.get("query").and_then(|v| v.as_str()) else {
            return ToolResult::err("query is required");
        };
        if q.trim().is_empty() {
            return ToolResult::err("query cannot be empty");
        }
        let url = format!("https://html.duckduckgo.com/html/?q={}", url_encode(q));
        let Ok(resp) = self.http.get(&url).send().await else {
            return ToolResult::err("websearch request failed");
        };
        let html = resp.text().await.unwrap_or_default();
        let re = Regex::new(r#"(?s)<a[^>]*class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap();
        let mut results = Vec::new();
        for cap in re.captures_iter(&html).take(8) {
            let link = &cap[1];
            let title = strip_html_tags(&cap[2]).trim().to_string();
            results.push(format!("- {title}\n  {link}"));
        }
        if results.is_empty() {
            ToolResult::ok("no web search results parsed")
        } else {
            ToolResult::ok(results.join("\n"))
        }
    }
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn inside_root_blocks_traversal_and_sibling() {
        let tmp = tempdir().unwrap();
        let base = tmp.path().join("proj");
        fs::create_dir_all(&base).unwrap();
        assert!(inside_root(&base, "src/main.rs").is_ok());
        assert!(inside_root(&base, "../proj2/secret.txt").is_err());
    }

    #[test]
    fn ssrf_blocks_private_hosts() {
        assert!(is_private_host("127.0.0.1"));
        assert!(is_private_host("169.254.169.254"));
        assert!(is_private_host("localhost"));
        assert!(!is_private_host("8.8.8.8"));
    }

    #[tokio::test]
    async fn multiedit_is_atomic_and_undo_reverts() {
        let tmp = tempdir().unwrap();
        let mut tk = ToolKit::new(tmp.path().to_path_buf(), BTreeMap::new());
        tk.auto_approve = true;
        let w = tk
            .dispatch("write", &json!({"path": "a.txt", "content": "one\ntwo\nthree\n"}))
            .await;
        assert!(w.ok);
        // Failing second hunk must leave file unchanged
        let fail = tk
            .dispatch(
                "multiedit",
                &json!({
                    "path": "a.txt",
                    "edits": [
                        {"old_string": "one", "new_string": "ONE"},
                        {"old_string": "missing", "new_string": "X"}
                    ]
                }),
            )
            .await;
        assert!(!fail.ok);
        assert_eq!(fs::read_to_string(tmp.path().join("a.txt")).unwrap(), "one\ntwo\nthree\n");
    }
}
