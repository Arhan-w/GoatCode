//! Core Agent loop: streaming turn -> retry + jitter -> circuit-breaker failover
//! -> dependency-aware parallel tool execution -> subagents -> compaction -> budget guard.

use crate::constants::{
    COMPACT_TRIGGER_CHARS, DEFAULT_FANOUT, LLM_MAX_ATTEMPTS, RETRY_BASE_MS, RETRY_MAX_MS,
    SUBAGENT_MAX_STEPS, ULTRACODE_FANOUT,
};
use crate::hooks::{fire_hooks, HookEvent, MAX_STOP_HOOK_CONTINUES};
use crate::llm::{ChatClient, Message, MessageContent, StreamEvent, StreamOpts, ToolCall};
use crate::pricing::cost_usd;
use crate::session::{empty_text_msg, summarize, Session};
use crate::tools::{tool_dep_spec, ToolKit, ToolResult};
use futures_util::future::{join_all, BoxFuture};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum AgentEvent {
    Text(String),
    Thinking(String),
    ToolStart {
        call_id: String,
        tool: String,
        args: Value,
    },
    ToolEnd {
        call_id: String,
        tool: String,
        result: String,
        ok: bool,
        duration_ms: u128,
    },
    Usage {
        prompt: u64,
        completion: u64,
        cache_read: u64,
        cache_write: u64,
    },
    Retry {
        attempt: usize,
        wait_ms: u64,
        reason: String,
    },
    Fallback {
        from: String,
        to: String,
        reason: String,
    },
    TodoUpdate,
    Error(String),
    Done,
}

#[derive(Debug, Clone)]
pub struct CustomAgentDef {
    pub name: String,
    pub description: String,
    pub tools: Option<Vec<String>>,
    pub model: Option<String>,
    pub prompt: String,
}

pub fn load_custom_agents(cwd: &Path) -> Vec<CustomAgentDef> {
    let dirs = [
        crate::config::app_dir().join("agents"),
        cwd.join("agents"),
        cwd.join(".goat").join("agents"),
        cwd.join(".ibex").join("agents"),
    ];
    let mut map: HashMap<String, CustomAgentDef> = HashMap::new();
    for d in dirs {
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&p) else {
                continue;
            };
            if let Some(def) = parse_agent_md(&p, &raw) {
                // Later dirs (project-level) overwrite earlier (user-level).
                map.insert(def.name.clone(), def);
            }
        }
    }
    map.into_values().collect()
}

fn parse_agent_md(path: &Path, raw: &str) -> Option<CustomAgentDef> {
    let mut name = path.file_stem()?.to_string_lossy().to_string();
    let mut description = String::new();
    let mut tools = None;
    let mut model = None;
    let mut body = raw;

    if let Some(rest) = raw.strip_prefix("---\n").or_else(|| raw.strip_prefix("---\r\n")) {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            body = rest[end + 4..].trim_start();
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim();
                    let val = v.trim().trim_matches('"');
                    match key {
                        "name" if !val.is_empty() => name = val.to_string(),
                        "description" => description = val.to_string(),
                        "model" if !val.is_empty() => model = Some(val.to_string()),
                        "tools" if !val.is_empty() => {
                            tools = Some(
                                val.split(',')
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty())
                                    .collect(),
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if description.is_empty() {
        return None;
    }
    Some(CustomAgentDef {
        name,
        description,
        tools,
        model,
        prompt: body.to_string(),
    })
}

pub fn build_system_prompt(cwd: &Path, agents: &[CustomAgentDef]) -> String {
    let mut s = format!(
        "You are Ibex, an autonomous AI coding agent operating in {}.\n\
         Use tools to inspect files, edit code cleanly, and run tests before concluding.\n\
         Keep responses concise and grounded strictly in observed files and tool output.",
        cwd.display()
    );
    if !agents.is_empty() {
        s.push_str("\n\nAvailable custom subagent_type values for `task`:\n");
        for a in agents {
            s.push_str(&format!("- {}: {}\n", a.name, a.description));
        }
    }
    s
}

#[derive(Default)]
struct CircuitState {
    failures: usize,
    last_failure: Option<Instant>,
}

pub struct Agent {
    pub client: Arc<dyn ChatClient>,
    pub small_client: Option<Arc<dyn ChatClient>>,
    pub fallbacks: Vec<(Arc<dyn ChatClient>, String)>,
    pub session: Session,
    pub tools: Arc<ToolKit>,
    pub max_tokens: u32,
    pub temperature: Option<f64>,
    pub max_steps: usize,
    pub extra_system: String,
    pub cache: bool,
    pub disallowed_tools: HashSet<String>,
    pub custom_agents: Vec<CustomAgentDef>,
    pub budget_usd: Option<f64>,
    pub auto_title: bool,
    pub last_prompt_tokens: u64,
    circuit: HashMap<String, CircuitState>,
}

impl Agent {
    pub fn new(client: Arc<dyn ChatClient>, session: Session, tools: Arc<ToolKit>) -> Self {
        let custom_agents = load_custom_agents(Path::new(&session.cwd));
        Self {
            client,
            small_client: None,
            fallbacks: Vec::new(),
            session,
            tools,
            max_tokens: 8192,
            temperature: None,
            max_steps: 40,
            extra_system: String::new(),
            cache: true,
            disallowed_tools: HashSet::new(),
            custom_agents,
            budget_usd: None,
            auto_title: false,
            last_prompt_tokens: 0,
            circuit: HashMap::new(),
        }
    }

    fn is_circuit_open(&self, provider: &str) -> bool {
        let Some(st) = self.circuit.get(provider) else {
            return false;
        };
        let Some(t) = st.last_failure else {
            return false;
        };
        t.elapsed() <= Duration::from_secs(60) && st.failures >= 3
    }

    fn record_failure(&mut self, provider: &str) {
        let st = self.circuit.entry(provider.to_string()).or_default();
        if st
            .last_failure
            .is_some_and(|t| t.elapsed() > Duration::from_secs(60))
        {
            st.failures = 1;
        } else {
            st.failures += 1;
        }
        st.last_failure = Some(Instant::now());
    }

    fn build_messages(&self) -> Vec<Message> {
        let mut sys = build_system_prompt(Path::new(&self.session.cwd), &self.custom_agents);
        if !self.extra_system.is_empty() {
            sys.push_str("\n\n");
            sys.push_str(&self.extra_system);
        }
        let mut msgs = vec![empty_text_msg("system", &sys)];
        if self.session.compacted_from > 0 {
            let digest = if self.session.digest.is_empty() {
                summarize(&self.session.messages[..self.session.compacted_from.min(self.session.messages.len())])
            } else {
                self.session.digest.clone()
            };
            msgs.push(empty_text_msg("system", &digest));
        }
        msgs.extend_from_slice(self.session.context());
        msgs
    }

    fn bare_model(full: &str) -> String {
        full.split_once('/')
            .map(|(_, m)| m.to_string())
            .unwrap_or_else(|| full.to_string())
    }

    pub async fn run_turn(
        &mut self,
        user_content: MessageContent,
        events: mpsc::Sender<AgentEvent>,
    ) {
        self.session.append(Message {
            role: "user".into(),
            content: user_content.clone(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        });
        if self.session.title.is_empty() {
            let first = user_content.text_of();
            self.session.title = first
                .lines()
                .next()
                .unwrap_or("session")
                .trim()
                .chars()
                .take(80)
                .collect();
        }

        let mut steps = 0usize;
        let mut stop_continues = 0usize;

        while steps < self.max_steps {
            steps += 1;
            let specs: Vec<_> = self
                .tools
                .specs()
                .into_iter()
                .filter(|s| !self.disallowed_tools.contains(&s.name))
                .collect();
            let msgs = self.build_messages();

            let mut assistant_text = String::new();
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut stream_err: Option<String> = None;

            let mut attempt = 1usize;
            loop {
                let (stx, mut srx) = mpsc::channel(64);
                let opts = StreamOpts {
                    model: Self::bare_model(&self.session.model),
                    max_tokens: self.max_tokens,
                    temperature: self.temperature,
                    cache: self.cache,
                };
                let client = Arc::clone(&self.client);
                let msgs_c = msgs.clone();
                let specs_c = specs.clone();
                let handle = tokio::spawn(async move { client.stream_chat(&msgs_c, &specs_c, &opts, stx).await });

                let mut saw_content = false;
                while let Some(ev) = srx.recv().await {
                    match ev {
                        StreamEvent::TextDelta(t) => {
                            saw_content = true;
                            assistant_text.push_str(&t);
                            let _ = events.send(AgentEvent::Text(t)).await;
                        }
                        StreamEvent::ThinkingDelta(t) => {
                            saw_content = true;
                            let _ = events.send(AgentEvent::Thinking(t)).await;
                        }
                        StreamEvent::ToolCalls(tcs) => {
                            saw_content = true;
                            tool_calls.extend(tcs);
                        }
                        StreamEvent::Usage(u) => {
                            self.session.usage.add(&u);
                            self.last_prompt_tokens = u.input + u.cache_read + u.cache_write;
                            let _ = events
                                .send(AgentEvent::Usage {
                                    prompt: u.input,
                                    completion: u.output,
                                    cache_read: u.cache_read,
                                    cache_write: u.cache_write,
                                })
                                .await;
                        }
                        StreamEvent::Error(e) => stream_err = Some(e),
                    }
                }

                match handle.await {
                    Ok(Ok(())) => break,
                    Ok(Err(e)) => {
                        if e.is_retryable() && !saw_content && attempt < LLM_MAX_ATTEMPTS {
                            let backoff = (RETRY_BASE_MS * (1u64 << (attempt - 1))).min(RETRY_MAX_MS);
                            let _ = events
                                .send(AgentEvent::Retry {
                                    attempt,
                                    wait_ms: backoff,
                                    reason: e.to_string(),
                                })
                                .await;
                            tokio::time::sleep(Duration::from_millis(backoff)).await;
                            attempt += 1;
                            continue;
                        }

                        // Walk fallback chain on pre-content failure
                        let mut recovered = false;
                        if !saw_content && !self.fallbacks.is_empty() {
                            let from = self.session.model.clone();
                            let reason = e.to_string();
                            let fbs = std::mem::take(&mut self.fallbacks);
                            for (fb_client, fb_model) in fbs {
                                let fb_prov = fb_model.split('/').next().unwrap_or(&fb_model).to_string();
                                if self.is_circuit_open(&fb_prov) {
                                    continue;
                                }
                                let (ftx, mut frx) = mpsc::channel(64);
                                let fopts = StreamOpts {
                                    model: Self::bare_model(&fb_model),
                                    max_tokens: self.max_tokens,
                                    temperature: self.temperature,
                                    cache: self.cache,
                                };
                                let mc = msgs.clone();
                                let sc = specs.clone();
                                let fc = Arc::clone(&fb_client);
                                let fh = tokio::spawn(async move { fc.stream_chat(&mc, &sc, &fopts, ftx).await });
                                let mut fb_saw = false;
                                while let Some(ev) = frx.recv().await {
                                    match ev {
                                        StreamEvent::TextDelta(t) => {
                                            if !fb_saw {
                                                fb_saw = true;
                                                let _ = events
                                                    .send(AgentEvent::Fallback {
                                                        from: from.clone(),
                                                        to: fb_model.clone(),
                                                        reason: reason.clone(),
                                                    })
                                                    .await;
                                            }
                                            assistant_text.push_str(&t);
                                            let _ = events.send(AgentEvent::Text(t)).await;
                                        }
                                        StreamEvent::ThinkingDelta(t) => {
                                            fb_saw = true;
                                            let _ = events.send(AgentEvent::Thinking(t)).await;
                                        }
                                        StreamEvent::ToolCalls(tcs) => {
                                            fb_saw = true;
                                            tool_calls.extend(tcs);
                                        }
                                        StreamEvent::Usage(u) => {
                                            self.session.usage.add(&u);
                                        }
                                        StreamEvent::Error(err_s) => stream_err = Some(err_s),
                                    }
                                }
                                if fh.await.is_ok_and(|r| r.is_ok()) && fb_saw {
                                    self.client = fb_client;
                                    self.session.model = fb_model;
                                    self.circuit.remove(&fb_prov);
                                    recovered = true;
                                    break;
                                } else {
                                    self.record_failure(&fb_prov);
                                }
                            }
                        }
                        if !recovered {
                            let _ = events.send(AgentEvent::Error(e.format_pretty())).await;
                            return;
                        }
                        break;
                    }
                    Err(join_err) => {
                        let _ = events
                            .send(AgentEvent::Error(format!("task join error: {join_err}")))
                            .await;
                        return;
                    }
                }
            }

            if let Some(err) = stream_err {
                let _ = events.send(AgentEvent::Error(err)).await;
                return;
            }

            if tool_calls.is_empty() {
                self.session.append(empty_text_msg("assistant", &assistant_text));
                if let Some(budget) = self.budget_usd {
                    if budget > 0.0 {
                        if let Some(spent) = cost_usd(&self.session.model, &self.session.usage) {
                            if spent >= budget {
                                let _ = self.session.save();
                                let _ = events
                                    .send(AgentEvent::Error(format!(
                                        "spend budget reached: ${spent:.2} of ${budget:.2}"
                                    )))
                                    .await;
                                return;
                            }
                        }
                    }
                }
                if let Some(hooks) = &self.tools.hooks {
                    if !hooks.stop.is_empty() && stop_continues < MAX_STOP_HOOK_CONTINUES {
                        let hr = fire_hooks(
                            hooks,
                            HookEvent::Stop,
                            &self.tools.root,
                            &self.tools.session_id,
                            None,
                            None,
                            None,
                        )
                        .await;
                        if hr.blocked {
                            if let Some(reason) = hr.reason {
                                stop_continues += 1;
                                self.session
                                    .append(empty_text_msg("user", &format!("[stop-hook feedback] {reason}")));
                                continue;
                            }
                        }
                    }
                }
                let _ = self.session.save();
                let _ = events.send(AgentEvent::Done).await;
                return;
            }

            self.session.append(Message {
                role: "assistant".into(),
                content: MessageContent::Text(assistant_text),
                tool_calls: Some(tool_calls.clone()),
                tool_call_id: None,
                name: None,
            });

            let max_par = if self.tools.goat {
                ULTRACODE_FANOUT
            } else {
                DEFAULT_FANOUT
            };

            let mut pending = tool_calls.clone();
            let mut completed_writes: HashSet<String> = HashSet::new();
            let mut results: HashMap<String, (ToolResult, u128)> = HashMap::new();

            while !pending.is_empty() {
                let mut batch = Vec::new();
                let mut rest = Vec::new();
                for tc in pending {
                    if batch.len() >= max_par {
                        rest.push(tc);
                        continue;
                    }
                    let deps = tool_dep_spec(&tc.name, &tc.arguments);
                    let conflicts_batch = batch.iter().any(|other: &ToolCall| {
                        let o = tool_dep_spec(&other.name, &other.arguments);
                        deps.write_set.iter().any(|w| o.write_set.contains(w))
                            || deps.read_set.iter().any(|r| o.write_set.contains(r))
                            || o.read_set.iter().any(|r| deps.write_set.contains(r))
                    });
                    let conflicts_done = deps.write_set.iter().any(|w| completed_writes.contains(w))
                        || deps.read_set.iter().any(|r| completed_writes.contains(r));
                    if conflicts_batch || conflicts_done {
                        rest.push(tc);
                    } else {
                        batch.push(tc);
                    }
                }
                if batch.is_empty() && !rest.is_empty() {
                    batch.push(rest.remove(0));
                }
                pending = rest;

                for tc in &batch {
                    let _ = events
                        .send(AgentEvent::ToolStart {
                            call_id: tc.id.clone(),
                            tool: tc.name.clone(),
                            args: tc.arguments.clone(),
                        })
                        .await;
                }

                let t0 = Instant::now();
                let futs = batch.iter().map(|tc| {
                    let tools = Arc::clone(&self.tools);
                    let tc_clone = tc.clone();
                    let can_spawn = tc_clone.name == "task" && !self.disallowed_tools.contains("task");
                    let client_for_sub = self.small_client.clone().unwrap_or_else(|| Arc::clone(&self.client));
                    let model_for_sub = self.session.model.clone();
                    let custom_agents = self.custom_agents.clone();
                    async move {
                        if can_spawn {
                            let r = spawn_subagent(
                                client_for_sub,
                                model_for_sub,
                                Arc::clone(&tools),
                                custom_agents,
                                tc_clone.arguments,
                            )
                            .await;
                            (tc_clone.id, r)
                        } else {
                            let r = tools.dispatch(&tc_clone.name, &tc_clone.arguments).await;
                            (tc_clone.id, r)
                        }
                    }
                });
                let settled = join_all(futs).await;
                let elapsed_ms = t0.elapsed().as_millis();
                for (id, r) in settled {
                    results.insert(id, (r, elapsed_ms));
                }
                for tc in &batch {
                    for w in tool_dep_spec(&tc.name, &tc.arguments).write_set {
                        completed_writes.insert(w);
                    }
                }
            }

            for tc in &tool_calls {
                if let Some((res, dur)) = results.remove(&tc.id) {
                    let msg_content = if let Some(parts) = res.content {
                        MessageContent::Parts(parts)
                    } else {
                        MessageContent::Text(res.output.chars().take(60_000).collect())
                    };
                    self.session.append(Message {
                        role: "tool".into(),
                        content: msg_content,
                        tool_calls: None,
                        tool_call_id: Some(tc.id.clone()),
                        name: Some(tc.name.clone()),
                    });
                    let _ = events
                        .send(AgentEvent::ToolEnd {
                            call_id: tc.id.clone(),
                            tool: tc.name.clone(),
                            result: res.output.chars().take(2000).collect(),
                            ok: res.ok,
                            duration_ms: dur,
                        })
                        .await;
                    if tc.name == "todo" && res.ok {
                        let _ = events.send(AgentEvent::TodoUpdate).await;
                    }
                }
            }

            self.maybe_compact();
            let _ = self.session.save();
        }

        let _ = events
            .send(AgentEvent::Error(format!(
                "stopped after {} steps",
                self.max_steps
            )))
            .await;
    }

    fn maybe_compact(&mut self) {
        let chars: usize = self.session.context().iter().map(|m| m.content.char_len()).sum();
        if chars < COMPACT_TRIGGER_CHARS {
            return;
        }
        let ctx = self.session.context();
        if ctx.len() <= 8 {
            return;
        }
        let mut cut = self.session.messages.len().saturating_sub(8);
        while cut < self.session.messages.len() && self.session.messages[cut].role == "tool" {
            cut += 1;
        }
        if cut > self.session.compacted_from {
            self.session.digest = summarize(&self.session.messages[..cut]);
            self.session.compacted_from = cut;
        }
    }
}

fn spawn_subagent(
    client: Arc<dyn ChatClient>,
    model: String,
    parent_tools: Arc<ToolKit>,
    custom_agents: Vec<CustomAgentDef>,
    args: Value,
) -> BoxFuture<'static, ToolResult> {
    Box::pin(async move {
        let prompt = args.get("prompt").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if prompt.is_empty() {
            return ToolResult::err("task requires non-empty prompt");
        }
        let explore = args.get("explore").and_then(|v| v.as_bool()).unwrap_or(false);
        let sub_type = args.get("subagent_type").and_then(|v| v.as_str()).map(str::to_string);

        let mut child_tools = parent_tools.clone_isolated();
        let mut disallowed = HashSet::from(["task".to_string(), "computer".to_string(), "screenshot".to_string()]);
        let mut persona_sys = String::new();

        if let Some(st) = sub_type {
            let Some(def) = custom_agents.iter().find(|a| a.name == st) else {
                let names: Vec<_> = custom_agents.iter().map(|a| a.name.as_str()).collect();
                return ToolResult::err(format!(
                    "unknown subagent_type '{st}' (available: {})",
                    if names.is_empty() { "none".into() } else { names.join(", ") }
                ));
            };
            persona_sys = def.prompt.clone();
            if let Some(allowed) = &def.tools {
                for spec in child_tools.specs() {
                    if !allowed.iter().any(|a| a == &spec.name) {
                        disallowed.insert(spec.name);
                    }
                }
            }
        } else if explore {
            child_tools.readonly = true;
        }

        let child_session = Session::new(&child_tools.root, &model);
        let mut sub = Agent::new(client, child_session, Arc::new(child_tools));
        sub.max_steps = SUBAGENT_MAX_STEPS;
        sub.disallowed_tools = disallowed;
        sub.extra_system = persona_sys;

        let (tx, mut rx) = mpsc::channel(32);
        let handle = tokio::spawn(async move {
            sub.run_turn(MessageContent::Text(prompt), tx).await;
        });

        let mut out = String::new();
        let mut err = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentEvent::Text(t) => out.push_str(&t),
                AgentEvent::Error(e) => err = Some(e),
                _ => {}
            }
        }
        let _ = handle.await;
        if let Some(e) = err {
            if out.is_empty() {
                return ToolResult::err(e);
            }
        }
        ToolResult::ok(if out.is_empty() { "(subagent produced no output)".into() } else { out })
    })
}
