//! Atomic JSONL session persistence (`~/.ibex/sessions/<id>.jsonl`),
//! session search, `/fork`, `/rewind`, and deterministic digest fallback.

use crate::config::app_dir;
use crate::llm::{estimate_tokens, Message, MessageContent};
use crate::pricing::Usage;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentFork {
    #[serde(rename = "childId")]
    pub child_id: String,
    pub description: String,
    pub explore: bool,
    #[serde(rename = "startedAt")]
    pub started_at: u64,
    #[serde(default, rename = "completedAt")]
    pub completed_at: Option<u64>,
    #[serde(default, rename = "stepsUsed")]
    pub steps_used: Option<usize>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingTool {
    pub tool: String,
    pub args: Value,
    #[serde(rename = "callId")]
    pub call_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrashRecoveryMarker {
    #[serde(rename = "turnIndex")]
    pub turn_index: usize,
    #[serde(rename = "startedAt")]
    pub started_at: u64,
    #[serde(rename = "pendingTools")]
    pub pending_tools: Vec<PendingTool>,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub cwd: String,
    pub model: String,
    pub title: String,
    pub created_at: f64,
    pub usage: Usage,
    pub turn_marks: Vec<usize>,
    pub messages: Vec<Message>,
    pub compacted_from: usize,
    pub digest: String,
    pub subagent_forks: Vec<SubagentFork>,
    pub title_touched: bool,
    pub crash_marker: Option<CrashRecoveryMarker>,
}

pub fn sessions_dir() -> PathBuf {
    let d = app_dir().join("sessions");
    let _ = fs::create_dir_all(&d);
    d
}

fn new_id() -> String {
    let now = chrono::Local::now();
    let rnd: u32 = rand::thread_rng().gen_range(1000..9999);
    format!("{}-{:04x}", now.format("%Y%m%d-%H%M%S"), rnd)
}

impl Session {
    pub fn new(cwd: &Path, model: &str) -> Self {
        Self {
            id: new_id(),
            cwd: cwd.to_string_lossy().to_string(),
            model: model.to_string(),
            title: String::new(),
            created_at: chrono::Utc::now().timestamp() as f64,
            usage: Usage::default(),
            turn_marks: Vec::new(),
            messages: Vec::new(),
            compacted_from: 0,
            digest: String::new(),
            subagent_forks: Vec::new(),
            title_touched: false,
            crash_marker: None,
        }
    }

    pub fn fork(&self, name: Option<&str>) -> Self {
        Self {
            id: format!("fork-{}", new_id()),
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            title: name
                .map(str::to_string)
                .unwrap_or_else(|| format!("{} (branch)", self.title)),
            created_at: chrono::Utc::now().timestamp() as f64,
            usage: Usage::default(),
            turn_marks: self.turn_marks.clone(),
            messages: self.messages.clone(),
            compacted_from: self.compacted_from,
            digest: self.digest.clone(),
            subagent_forks: Vec::new(),
            title_touched: self.title_touched,
            crash_marker: None,
        }
    }

    pub fn append(&mut self, msg: Message) {
        self.messages.push(msg);
    }

    pub fn context(&self) -> &[Message] {
        let start = self.compacted_from.min(self.messages.len());
        &self.messages[start..]
    }

    pub fn path(&self) -> PathBuf {
        sessions_dir().join(format!("{}.jsonl", self.id))
    }

    pub fn save(&self) -> std::io::Result<()> {
        let p = self.path();
        let tmp = p.with_extension("jsonl.tmp");
        let meta = json!({
            "id": self.id,
            "cwd": self.cwd,
            "model": self.model,
            "title": self.title,
            "createdAt": self.created_at,
            "usage": self.usage,
            "compactedFrom": self.compacted_from,
            "digest": self.digest,
            "turnMarks": self.turn_marks,
            "subagentForks": self.subagent_forks,
            "titleTouched": self.title_touched,
            "crashRecoveryMarker": self.crash_marker,
        });
        let mut buf = serde_json::to_string(&meta)?;
        buf.push('\n');
        for m in &self.messages {
            buf.push_str(&serde_json::to_string(m)?);
            buf.push('\n');
        }
        fs::write(&tmp, buf)?;
        fs::rename(tmp, p)
    }

    pub fn load_by_id(id: &str) -> anyhow::Result<Self> {
        let p = sessions_dir().join(format!("{id}.jsonl"));
        Self::load_from_path(&p)
    }

    pub fn load_from_path(path: &Path) -> anyhow::Result<Self> {
        let raw = fs::read_to_string(path)?;
        let mut lines = raw.lines().filter(|l| !l.trim().is_empty());
        let first = lines.next().ok_or_else(|| anyhow::anyhow!("empty session file"))?;
        let meta: Value = serde_json::from_str(first)?;
        let mut messages = Vec::new();
        for l in lines {
            if let Ok(m) = serde_json::from_str::<Message>(l) {
                messages.push(m);
            }
        }
        Ok(Self {
            id: meta
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            cwd: meta
                .get("cwd")
                .and_then(|v| v.as_str())
                .unwrap_or(".")
                .to_string(),
            model: meta
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("goated-flash/goated-1-flash")
                .to_string(),
            title: meta
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            created_at: meta.get("createdAt").and_then(|v| v.as_f64()).unwrap_or(0.0),
            usage: meta
                .get("usage")
                .and_then(|u| serde_json::from_value(u.clone()).ok())
                .unwrap_or_default(),
            turn_marks: meta
                .get("turnMarks")
                .and_then(|t| serde_json::from_value(t.clone()).ok())
                .unwrap_or_default(),
            messages,
            compacted_from: meta
                .get("compactedFrom")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize,
            digest: meta
                .get("digest")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            subagent_forks: meta
                .get("subagentForks")
                .and_then(|f| serde_json::from_value(f.clone()).ok())
                .unwrap_or_default(),
            title_touched: meta
                .get("titleTouched")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            crash_marker: meta
                .get("crashRecoveryMarker")
                .and_then(|m| serde_json::from_value(m.clone()).ok()),
        })
    }

    pub fn estimated_tokens(&self) -> u64 {
        self.messages
            .iter()
            .map(|m| estimate_tokens(&m.content))
            .sum()
    }
}

pub fn summarize(msgs: &[Message]) -> String {
    let mut lines = vec![format!("[earlier turns summary — {} messages folded]", msgs.len())];
    for m in msgs.iter().take(24) {
        let txt = m.content.text_of();
        let line: String = txt.lines().next().unwrap_or("").chars().take(120).collect();
        if !line.is_empty() {
            lines.push(format!("- {}: {}", m.role, line));
        }
    }
    lines.join("\n")
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    pub model: String,
    pub cwd: String,
    pub created_at: f64,
    pub messages: usize,
    pub usage: Usage,
}

pub fn list_sessions() -> Vec<SessionRow> {
    let dir = sessions_dir();
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        if let Ok(s) = Session::load_from_path(&p) {
            rows.push(SessionRow {
                id: s.id,
                title: s.title,
                model: s.model,
                cwd: s.cwd,
                created_at: s.created_at,
                messages: s.messages.len(),
                usage: s.usage,
            });
        }
    }
    rows.sort_by(|a, b| b.created_at.partial_cmp(&a.created_at).unwrap_or(std::cmp::Ordering::Equal));
    rows
}

pub fn search_sessions(query: &str) -> Vec<(SessionRow, String)> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let dir = sessions_dir();
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut hits = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        if let Ok(s) = Session::load_from_path(&p) {
            let mut snippet = None;
            if s.title.to_lowercase().contains(&q) {
                snippet = Some(s.title.clone());
            } else {
                for m in &s.messages {
                    let t = m.content.text_of();
                    if let Some(pos) = t.to_lowercase().find(&q) {
                        let start = pos.saturating_sub(30);
                        let end = (pos + 90).min(t.len());
                        snippet = Some(t[start..end].replace('\n', " "));
                        break;
                    }
                }
            }
            if let Some(snip) = snippet {
                hits.push((
                    SessionRow {
                        id: s.id,
                        title: s.title,
                        model: s.model,
                        cwd: s.cwd,
                        created_at: s.created_at,
                        messages: s.messages.len(),
                        usage: s.usage,
                    },
                    snip,
                ));
            }
        }
    }
    hits
}

pub fn empty_text_msg(role: &str, text: &str) -> Message {
    Message {
        role: role.to_string(),
        content: MessageContent::Text(text.to_string()),
        tool_calls: None,
        tool_call_id: None,
        name: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn save_load_and_fork_roundtrip() {
        let tmp = tempdir().unwrap();
        let mut s = Session::new(tmp.path(), "anthropic/claude-sonnet-4-5");
        s.title = "demo".into();
        s.append(empty_text_msg("user", "hello"));
        let p = tmp.path().join("s.jsonl");
        let meta = json!({
            "id": s.id, "cwd": s.cwd, "model": s.model, "title": s.title,
            "createdAt": s.created_at, "usage": s.usage, "compactedFrom": 0,
            "digest": "", "turnMarks": [], "subagentForks": [], "titleTouched": false
        });
        let line1 = serde_json::to_string(&meta).unwrap();
        let line2 = serde_json::to_string(&s.messages[0]).unwrap();
        fs::write(&p, format!("{line1}\n{line2}\n")).unwrap();
        let loaded = Session::load_from_path(&p).unwrap();
        assert_eq!(loaded.title, "demo");
        assert_eq!(loaded.messages.len(), 1);
        let forked = loaded.fork(Some("alt"));
        assert!(forked.id.starts_with("fork-"));
        assert_eq!(forked.messages.len(), 1);
    }
}
