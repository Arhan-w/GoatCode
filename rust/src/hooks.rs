//! Claude Code-compatible command hooks (`PreToolUse`, `PostToolUse`, `Stop`).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub const MAX_STOP_HOOK_CONTINUES: usize = 4;
const DEFAULT_HOOK_TIMEOUT_MS: u64 = 60_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookCommand {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    pub command: String,
    #[serde(default)]
    pub timeout: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookMatcher {
    #[serde(default)]
    pub matcher: Option<String>,
    #[serde(default)]
    pub hooks: Vec<HookCommand>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HooksConfig {
    #[serde(rename = "PreToolUse", default)]
    pub pre_tool_use: Vec<HookMatcher>,
    #[serde(rename = "PostToolUse", default)]
    pub post_tool_use: Vec<HookMatcher>,
    #[serde(rename = "Stop", default)]
    pub stop: Vec<HookMatcher>,
}

#[derive(Debug, Clone, Copy)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    Stop,
}

impl HookEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::Stop => "Stop",
        }
    }
}

#[derive(Debug, Default)]
pub struct HookResult {
    pub decision: Option<String>,
    pub reason: Option<String>,
    pub blocked: bool,
    pub notes: Vec<String>,
}

pub fn matcher_matches(matcher: Option<&str>, tool_name: Option<&str>) -> bool {
    let Some(m) = matcher else {
        return true;
    };
    if m.is_empty() || m == "*" {
        return true;
    }
    let name = tool_name.unwrap_or("");
    if let Ok(re) = regex::RegexBuilder::new(m).case_insensitive(true).build() {
        return re.is_match(name);
    }
    m.split(',')
        .map(|s| s.trim().to_lowercase())
        .any(|s| s == name.to_lowercase())
}

pub async fn fire_hooks(
    hooks: &HooksConfig,
    event: HookEvent,
    cwd: &Path,
    session_id: &str,
    tool_name: Option<&str>,
    tool_input: Option<&Value>,
    tool_response: Option<&Value>,
) -> HookResult {
    let mut out = HookResult::default();
    let list = match event {
        HookEvent::PreToolUse => &hooks.pre_tool_use,
        HookEvent::PostToolUse => &hooks.post_tool_use,
        HookEvent::Stop => &hooks.stop,
    };

    let payload = serde_json::json!({
        "session_id": session_id,
        "transcript_path": "",
        "cwd": cwd.to_string_lossy(),
        "hook_event_name": event.as_str(),
        "hookEventName": event.as_str(),
        "tool_name": tool_name,
        "tool_input": tool_input,
        "tool_response": tool_response,
    });
    let payload_bytes = serde_json::to_vec(&payload).unwrap_or_default();

    for m in list {
        if !matcher_matches(m.matcher.as_deref(), tool_name) {
            continue;
        }
        for h in &m.hooks {
            if let Some(k) = &h.kind {
                if k != "command" {
                    continue;
                }
            }
            let timeout = std::time::Duration::from_millis(h.timeout.unwrap_or(DEFAULT_HOOK_TIMEOUT_MS));
            let (shell, flag) = if cfg!(windows) {
                ("cmd.exe", "/C")
            } else {
                ("/bin/sh", "-c")
            };
            let mut cmd = Command::new(shell);
            cmd.arg(flag)
                .arg(&h.command)
                .current_dir(cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let Ok(mut child) = cmd.spawn() else {
                out.notes.push(format!("failed to spawn hook: {}", h.command));
                continue;
            };
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(&payload_bytes).await;
            }
            match tokio::time::timeout(timeout, child.wait_with_output()).await {
                Ok(Ok(output)) => {
                    let code = output.status.code().unwrap_or(0);
                    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
                    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                    if code == 2 {
                        out.blocked = true;
                        let r = if stderr.trim().is_empty() {
                            format!("{} hook blocked (exit 2)", event.as_str())
                        } else {
                            stderr.trim().to_string()
                        };
                        out.reason = Some(match out.reason {
                            Some(prev) => format!("{prev}\n{r}"),
                            None => r,
                        });
                        continue;
                    }
                    if code != 0 {
                        out.notes.push(format!("hook exited {code}: {}", stderr.trim()));
                        continue;
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(stdout.trim()) {
                        if v.get("continue").and_then(|c| c.as_bool()) == Some(false) {
                            out.blocked = true;
                            out.reason = Some(
                                v.get("stopReason")
                                    .and_then(|s| s.as_str())
                                    .unwrap_or("hook requested stop")
                                    .to_string(),
                            );
                        }
                        if matches!(event, HookEvent::PreToolUse) {
                            if let Some(d) = v
                                .get("hookSpecificOutput")
                                .and_then(|h| h.get("permissionDecision"))
                                .or_else(|| v.get("decision"))
                                .and_then(|s| s.as_str())
                            {
                                out.decision = Some(d.to_string());
                            }
                        }
                    }
                }
                Ok(Err(e)) => out.notes.push(format!("hook error: {e}")),
                Err(_) => out.notes.push(format!("hook timed out: {}", h.command)),
            }
        }
    }
    out
}
