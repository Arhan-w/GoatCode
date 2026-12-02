//! Streaming LLM wire clients for all 4 native formats:
//!   - OpenAI Chat Completions (`/chat/completions`)
//!   - Anthropic Messages (`/messages` with prompt caching)
//!   - OpenAI Responses (`/responses`)
//!   - Gemini (`:streamGenerateContent?alt=sse`)

use crate::config::WireFormat;
use crate::errors::IbexError;
use crate::pricing::Usage;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    Image {
        data: String,
        #[serde(rename = "mediaType")]
        media_type: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

impl MessageContent {
    pub fn text_of(&self) -> String {
        match self {
            MessageContent::Text(s) => s.clone(),
            MessageContent::Parts(parts) => parts
                .iter()
                .map(|p| match p {
                    ContentPart::Text { text } => text.as_str(),
                    ContentPart::Image { .. } => "[image]",
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    pub fn char_len(&self) -> usize {
        match self {
            MessageContent::Text(s) => s.len(),
            MessageContent::Parts(parts) => parts
                .iter()
                .map(|p| match p {
                    ContentPart::Text { text } => text.len(),
                    ContentPart::Image { data, .. } => (data.len() * 3) / 2,
                })
                .sum(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: MessageContent,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "toolCalls")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "toolCallId")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    TextDelta(String),
    ThinkingDelta(String),
    ToolCalls(Vec<ToolCall>),
    Usage(Usage),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct StreamOpts {
    pub model: String,
    pub max_tokens: u32,
    pub temperature: Option<f64>,
    pub cache: bool,
}

#[async_trait]
pub trait ChatClient: Send + Sync {
    async fn stream_chat(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        opts: &StreamOpts,
        tx: mpsc::Sender<StreamEvent>,
    ) -> Result<(), IbexError>;
}

pub fn text_tokens(t: &str) -> u64 {
    if t.is_empty() {
        return 0;
    }
    let mut cjk = 0usize;
    let mut punct = 0usize;
    for ch in t.chars() {
        let code = ch as u32;
        if (0x3040..=0x30ff).contains(&code)
            || (0x4e00..=0x9fff).contains(&code)
            || (0xac00..=0xd7af).contains(&code)
        {
            cjk += 1;
        } else if "{}()[]<>=;:,.#*_|\\&^%$@\"'`".contains(ch) {
            punct += 1;
        }
    }
    let rest = t.chars().count().saturating_sub(cjk);
    let divisor = if (punct as f64) / (rest.max(1) as f64) > 0.08 {
        3.2
    } else {
        4.0
    };
    ((cjk as f64) * 1.4 + (rest as f64) / divisor).ceil() as u64
}

pub fn estimate_tokens(content: &MessageContent) -> u64 {
    match content {
        MessageContent::Text(s) => text_tokens(s),
        MessageContent::Parts(parts) => parts
            .iter()
            .map(|p| match p {
                ContentPart::Text { text } => text_tokens(text),
                ContentPart::Image { data, .. } => (data.len() as u64 / 350).max(85),
            })
            .sum(),
    }
}

/// Line-based async SSE reader that emits each `data:` payload line immediately.
async fn read_sse_lines<F>(resp: reqwest::Response, mut on_data: F) -> Result<(), IbexError>
where
    F: FnMut(&str) -> bool,
{
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| IbexError::Network {
            message: format!("stream read error: {e}"),
            retryable: true,
        })?;
        buf.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(idx) = buf.find('\n') {
            let line = buf[..idx].trim_end_matches('\r').to_string();
            buf.drain(..=idx);
            if let Some(payload) = line.strip_prefix("data:") {
                let trimmed = payload.trim();
                if !on_data(trimmed) {
                    return Ok(());
                }
            }
        }
    }
    if let Some(payload) = buf.strip_prefix("data:") {
        let _ = on_data(payload.trim());
    }
    Ok(())
}

fn parse_retry_after(resp: &reqwest::Response) -> Option<f64> {
    resp.headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<f64>().ok())
        .map(|s| s.max(0.0))
}

async fn post_sse(
    http: &reqwest::Client,
    provider: &str,
    url: &str,
    headers: &[(&str, String)],
    payload: &Value,
) -> Result<reqwest::Response, IbexError> {
    let mut req = http.post(url).header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, v);
    }
    let resp = req.json(payload).send().await.map_err(|e| IbexError::Network {
        message: format!("{provider}: {e}"),
        retryable: true,
    })?;
    let status = resp.status();
    if !status.is_success() {
        let retry_after_secs = parse_retry_after(&resp);
        let code = status.as_u16();
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(500).collect();
        if code == 401 || code == 403 {
            return Err(IbexError::Auth {
                provider: provider.to_string(),
                message: format!("HTTP {code}: {snippet}"),
            });
        }
        if code == 429 {
            return Err(IbexError::RateLimit {
                provider: provider.to_string(),
                retry_after_secs,
            });
        }
        return Err(IbexError::Provider {
            provider: provider.to_string(),
            message: format!("HTTP {code}: {snippet}"),
            status: Some(code),
            retry_after_secs,
        });
    }
    Ok(resp)
}

pub struct HttpChatClient {
    pub provider_id: String,
    pub format: WireFormat,
    pub base_url: String,
    pub api_key: Option<String>,
    pub auth_token: Option<String>,
    http: reqwest::Client,
}

impl HttpChatClient {
    pub fn new(
        provider_id: String,
        format: WireFormat,
        base_url: String,
        api_key: Option<String>,
        auth_token: Option<String>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            provider_id,
            format,
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            auth_token,
            http,
        }
    }
}

#[async_trait]
impl ChatClient for HttpChatClient {
    async fn stream_chat(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        opts: &StreamOpts,
        tx: mpsc::Sender<StreamEvent>,
    ) -> Result<(), IbexError> {
        match self.format {
            WireFormat::Openai => self.stream_openai(messages, tools, opts, tx).await,
            WireFormat::Claude => self.stream_anthropic(messages, tools, opts, tx).await,
            WireFormat::OpenaiResponses => self.stream_responses(messages, tools, opts, tx).await,
            WireFormat::Gemini => self.stream_gemini(messages, tools, opts, tx).await,
        }
    }
}

#[derive(Default)]
struct PartialTool {
    id: String,
    name: String,
    args: String,
}

fn finish_partial_tools(partial: &BTreeMap<usize, PartialTool>) -> Vec<ToolCall> {
    let mut out = Vec::new();
    for (idx, p) in partial {
        if p.name.is_empty() {
            continue;
        }
        let arguments = if p.args.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str::<Value>(&p.args).unwrap_or_else(|_| json!({ "_raw": p.args }))
        };
        let id = if p.id.is_empty() {
            format!("call_{idx}")
        } else {
            p.id.clone()
        };
        out.push(ToolCall {
            id,
            name: p.name.clone(),
            arguments,
        });
    }
    out
}

impl HttpChatClient {
    async fn stream_openai(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        opts: &StreamOpts,
        tx: mpsc::Sender<StreamEvent>,
    ) -> Result<(), IbexError> {
        let msgs: Vec<Value> = messages
            .iter()
            .map(|m| match m.role.as_str() {
                "system" => json!({"role": "system", "content": m.content.text_of()}),
                "tool" => json!({
                    "role": "tool",
                    "tool_call_id": m.tool_call_id,
                    "content": m.content.text_of()
                }),
                "assistant" if m.tool_calls.as_ref().is_some_and(|v| !v.is_empty()) => {
                    let tcs: Vec<Value> = m
                        .tool_calls
                        .as_ref()
                        .unwrap()
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": tc.arguments.to_string(),
                                }
                            })
                        })
                        .collect();
                    let text = m.content.text_of();
                    json!({
                        "role": "assistant",
                        "content": if text.is_empty() { Value::Null } else { Value::String(text) },
                        "tool_calls": tcs,
                    })
                }
                "user" => match &m.content {
                    MessageContent::Text(s) => json!({"role": "user", "content": s}),
                    MessageContent::Parts(parts) => {
                        let content: Vec<Value> = parts
                            .iter()
                            .map(|p| match p {
                                ContentPart::Text { text } => json!({"type": "text", "text": text}),
                                ContentPart::Image { data, media_type } => json!({
                                    "type": "image_url",
                                    "image_url": {"url": format!("data:{media_type};base64,{data}")}
                                }),
                            })
                            .collect();
                        json!({"role": "user", "content": content})
                    }
                },
                _ => json!({"role": m.role, "content": m.content.text_of()}),
            })
            .collect();

        let mut payload = json!({
            "model": opts.model,
            "max_tokens": opts.max_tokens,
            "stream": true,
            "stream_options": {"include_usage": true},
            "messages": msgs,
        });
        if let Some(temp) = opts.temperature {
            payload["temperature"] = json!(temp);
        }
        if !tools.is_empty() {
            payload["tools"] = Value::Array(
                tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": t.name,
                                "description": t.description,
                                "parameters": t.parameters,
                            }
                        })
                    })
                    .collect(),
            );
        }

        let key = self
            .api_key
            .as_deref()
            .or(self.auth_token.as_deref())
            .unwrap_or("");
        let headers = [("authorization", format!("Bearer {key}"))];
        let url = format!("{}/chat/completions", self.base_url);
        let resp = post_sse(&self.http, &self.provider_id, &url, &headers, &payload).await?;

        let mut partial: BTreeMap<usize, PartialTool> = BTreeMap::new();
        let mut emitted_tools = false;
        let mut events: Vec<StreamEvent> = Vec::new();

        read_sse_lines(resp, |data| {
            if data == "[DONE]" {
                return false;
            }
            let Ok(obj) = serde_json::from_str::<Value>(data) else {
                return true;
            };
            if let Some(choice) = obj.get("choices").and_then(|c| c.get(0)) {
                if let Some(delta) = choice.get("delta") {
                    if let Some(txt) = delta.get("content").and_then(|s| s.as_str()) {
                        if !txt.is_empty() {
                            events.push(StreamEvent::TextDelta(txt.to_string()));
                        }
                    }
                    if let Some(reason) = delta.get("reasoning_content").and_then(|s| s.as_str()) {
                        if !reason.is_empty() {
                            events.push(StreamEvent::ThinkingDelta(reason.to_string()));
                        }
                    }
                    if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                        for tc in tcs {
                            let idx = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                            let entry = partial.entry(idx).or_default();
                            if let Some(id) = tc.get("id").and_then(|s| s.as_str()) {
                                entry.id = id.to_string();
                            }
                            if let Some(func) = tc.get("function") {
                                if let Some(n) = func.get("name").and_then(|s| s.as_str()) {
                                    entry.name.push_str(n);
                                }
                                if let Some(a) = func.get("arguments").and_then(|s| s.as_str()) {
                                    entry.args.push_str(a);
                                }
                            }
                        }
                    }
                }
                if let Some(fr) = choice.get("finish_reason").and_then(|s| s.as_str()) {
                    if (fr == "tool_calls" || fr == "stop") && !partial.is_empty() && !emitted_tools {
                        emitted_tools = true;
                        events.push(StreamEvent::ToolCalls(finish_partial_tools(&partial)));
                    }
                }
            }
            if let Some(u) = obj.get("usage") {
                events.push(StreamEvent::Usage(Usage {
                    input: u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                    output: u.get("completion_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                    cache_read: 0,
                    cache_write: 0,
                }));
            }
            true
        })
        .await?;

        if !partial.is_empty() && !emitted_tools {
            events.push(StreamEvent::ToolCalls(finish_partial_tools(&partial)));
        }
        for ev in events {
            let _ = tx.send(ev).await;
        }
        Ok(())
    }

    async fn stream_anthropic(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        opts: &StreamOpts,
        tx: mpsc::Sender<StreamEvent>,
    ) -> Result<(), IbexError> {
        let mut system = String::new();
        let mut msgs: Vec<Value> = Vec::new();

        for m in messages {
            if m.role == "system" {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&m.content.text_of());
                continue;
            }
            if m.role == "tool" {
                let block = match &m.content {
                    MessageContent::Text(s) => json!({
                        "type": "tool_result",
                        "tool_use_id": m.tool_call_id,
                        "content": s,
                    }),
                    MessageContent::Parts(parts) => json!({
                        "type": "tool_result",
                        "tool_use_id": m.tool_call_id,
                        "content": parts.iter().map(|p| match p {
                            ContentPart::Text { text } => json!({"type": "text", "text": text}),
                            ContentPart::Image { data, media_type } => json!({
                                "type": "image",
                                "source": {"type": "base64", "media_type": media_type, "data": data}
                            }),
                        }).collect::<Vec<_>>()
                    }),
                };
                let merged = if let Some(last) = msgs.last_mut() {
                    let is_user_tr = last.get("role").and_then(|r| r.as_str()) == Some("user")
                        && last
                            .get("content")
                            .and_then(|c| c.as_array())
                            .is_some_and(|arr| {
                                arr.iter()
                                    .all(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_result"))
                            });
                    if is_user_tr {
                        if let Some(arr) = last.get_mut("content").and_then(|c| c.as_array_mut()) {
                            arr.push(block.clone());
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !merged {
                    msgs.push(json!({"role": "user", "content": [block]}));
                }
                continue;
            }
            if m.role == "assistant" {
                let mut content = Vec::new();
                let txt = m.content.text_of();
                if !txt.is_empty() {
                    content.push(json!({"type": "text", "text": txt}));
                }
                if let Some(tcs) = &m.tool_calls {
                    for tc in tcs {
                        content.push(json!({
                            "type": "tool_use",
                            "id": tc.id,
                            "name": tc.name,
                            "input": tc.arguments,
                        }));
                    }
                }
                if !content.is_empty() {
                    msgs.push(json!({"role": "assistant", "content": content}));
                }
                continue;
            }
            match &m.content {
                MessageContent::Text(s) => msgs.push(json!({"role": "user", "content": s})),
                MessageContent::Parts(parts) => {
                    let content: Vec<Value> = parts
                        .iter()
                        .map(|p| match p {
                            ContentPart::Text { text } => json!({"type": "text", "text": text}),
                            ContentPart::Image { data, media_type } => json!({
                                "type": "image",
                                "source": {"type": "base64", "media_type": media_type, "data": data}
                            }),
                        })
                        .collect();
                    msgs.push(json!({"role": "user", "content": content}));
                }
            }
        }

        let mut payload = json!({
            "model": opts.model,
            "max_tokens": opts.max_tokens,
            "stream": true,
            "messages": msgs,
        });
        if !system.is_empty() {
            payload["system"] = if opts.cache {
                json!([{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}])
            } else {
                json!(system)
            };
        }
        if let Some(temp) = opts.temperature {
            payload["temperature"] = json!(temp);
        }
        if !tools.is_empty() {
            let mut list: Vec<Value> = tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    })
                })
                .collect();
            if opts.cache {
                if let Some(last) = list.last_mut() {
                    last["cache_control"] = json!({"type": "ephemeral"});
                }
            }
            payload["tools"] = Value::Array(list);
        }

        let mut headers = vec![("anthropic-version", "2023-06-01".to_string())];
        if let Some(tok) = &self.auth_token {
            headers.push(("authorization", format!("Bearer {tok}")));
            headers.push(("anthropic-beta", "oauth-2025-04-20".to_string()));
        } else {
            headers.push(("x-api-key", self.api_key.clone().unwrap_or_default()));
        }
        let url = format!("{}/messages", self.base_url);
        let resp = post_sse(&self.http, &self.provider_id, &url, &headers, &payload).await?;

        let mut tool_buf: BTreeMap<usize, PartialTool> = BTreeMap::new();
        let mut cache_read = 0u64;
        let mut cache_write = 0u64;
        let mut events: Vec<StreamEvent> = Vec::new();

        read_sse_lines(resp, |data| {
            let Ok(obj) = serde_json::from_str::<Value>(data) else {
                return true;
            };
            let kind = obj.get("type").and_then(|s| s.as_str()).unwrap_or("");
            match kind {
                "message_start" => {
                    if let Some(u) = obj.get("message").and_then(|m| m.get("usage")) {
                        cache_read = u
                            .get("cache_read_input_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        cache_write = u
                            .get("cache_creation_input_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                    }
                }
                "content_block_start" => {
                    if obj
                        .get("content_block")
                        .and_then(|c| c.get("type"))
                        .and_then(|s| s.as_str())
                        == Some("tool_use")
                    {
                        let idx = obj.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                        let id = obj
                            .get("content_block")
                            .and_then(|c| c.get("id"))
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .to_string();
                        let name = obj
                            .get("content_block")
                            .and_then(|c| c.get("name"))
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .to_string();
                        tool_buf.insert(
                            idx,
                            PartialTool {
                                id,
                                name,
                                args: String::new(),
                            },
                        );
                    }
                }
                "content_block_delta" => {
                    if let Some(d) = obj.get("delta") {
                        match d.get("type").and_then(|s| s.as_str()).unwrap_or("") {
                            "text_delta" => {
                                if let Some(t) = d.get("text").and_then(|s| s.as_str()) {
                                    events.push(StreamEvent::TextDelta(t.to_string()));
                                }
                            }
                            "thinking_delta" => {
                                if let Some(t) = d.get("thinking").and_then(|s| s.as_str()) {
                                    events.push(StreamEvent::ThinkingDelta(t.to_string()));
                                }
                            }
                            "input_json_delta" => {
                                let idx = obj.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                                if let Some(entry) = tool_buf.get_mut(&idx) {
                                    if let Some(pj) = d.get("partial_json").and_then(|s| s.as_str()) {
                                        entry.args.push_str(pj);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "message_delta" => {
                    if let Some(u) = obj.get("usage") {
                        events.push(StreamEvent::Usage(Usage {
                            input: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                            output: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                            cache_read,
                            cache_write,
                        }));
                    }
                }
                "message_stop" => {
                    if !tool_buf.is_empty() {
                        events.push(StreamEvent::ToolCalls(finish_partial_tools(&tool_buf)));
                        tool_buf.clear();
                    }
                }
                "error" => {
                    let msg = obj
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("anthropic stream error");
                    events.push(StreamEvent::Error(msg.to_string()));
                }
                _ => {}
            }
            true
        })
        .await?;

        for ev in events {
            let _ = tx.send(ev).await;
        }
        Ok(())
    }

    async fn stream_responses(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        opts: &StreamOpts,
        tx: mpsc::Sender<StreamEvent>,
    ) -> Result<(), IbexError> {
        let mut instructions = String::new();
        let mut input: Vec<Value> = Vec::new();
        for m in messages {
            if m.role == "system" {
                if !instructions.is_empty() {
                    instructions.push_str("\n\n");
                }
                instructions.push_str(&m.content.text_of());
            } else if m.role == "tool" {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": m.tool_call_id,
                    "output": m.content.text_of(),
                }));
            } else if m.role == "assistant" && m.tool_calls.as_ref().is_some_and(|v| !v.is_empty()) {
                let txt = m.content.text_of();
                if !txt.is_empty() {
                    input.push(json!({"role": "assistant", "content": txt}));
                }
                for tc in m.tool_calls.as_ref().unwrap() {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": tc.id,
                        "name": tc.name,
                        "arguments": tc.arguments.to_string(),
                    }));
                }
            } else {
                input.push(json!({"role": m.role, "content": m.content.text_of()}));
            }
        }

        let mut payload = json!({
            "model": opts.model,
            "stream": true,
            "input": input,
        });
        if !instructions.is_empty() {
            payload["instructions"] = json!(instructions);
        }
        if !tools.is_empty() {
            payload["tools"] = Value::Array(
                tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        })
                    })
                    .collect(),
            );
        }

        let key = self
            .api_key
            .as_deref()
            .or(self.auth_token.as_deref())
            .unwrap_or("");
        let headers = [("authorization", format!("Bearer {key}"))];
        let url = format!("{}/responses", self.base_url);
        let resp = post_sse(&self.http, &self.provider_id, &url, &headers, &payload).await?;

        let mut calls: Vec<ToolCall> = Vec::new();
        let mut events: Vec<StreamEvent> = Vec::new();
        read_sse_lines(resp, |data| {
            let Ok(obj) = serde_json::from_str::<Value>(data) else {
                return true;
            };
            match obj.get("type").and_then(|s| s.as_str()).unwrap_or("") {
                "response.output_text.delta" => {
                    if let Some(d) = obj.get("delta").and_then(|s| s.as_str()) {
                        events.push(StreamEvent::TextDelta(d.to_string()));
                    }
                }
                "response.output_item.done" => {
                    if let Some(item) = obj.get("item") {
                        if item.get("type").and_then(|s| s.as_str()) == Some("function_call") {
                            let id = item
                                .get("call_id")
                                .and_then(|s| s.as_str())
                                .unwrap_or("call")
                                .to_string();
                            let name = item
                                .get("name")
                                .and_then(|s| s.as_str())
                                .unwrap_or("")
                                .to_string();
                            let args_str = item
                                .get("arguments")
                                .and_then(|s| s.as_str())
                                .unwrap_or("{}");
                            let arguments = serde_json::from_str(args_str).unwrap_or_else(|_| json!({}));
                            calls.push(ToolCall { id, name, arguments });
                        }
                    }
                }
                "response.completed" => {
                    if let Some(u) = obj.get("response").and_then(|r| r.get("usage")) {
                        events.push(StreamEvent::Usage(Usage {
                            input: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                            output: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                            cache_read: 0,
                            cache_write: 0,
                        }));
                    }
                }
                _ => {}
            }
            true
        })
        .await?;

        if !calls.is_empty() {
            events.push(StreamEvent::ToolCalls(calls));
        }
        for ev in events {
            let _ = tx.send(ev).await;
        }
        Ok(())
    }

    async fn stream_gemini(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        opts: &StreamOpts,
        tx: mpsc::Sender<StreamEvent>,
    ) -> Result<(), IbexError> {
        let mut system = String::new();
        let mut contents: Vec<Value> = Vec::new();
        for m in messages {
            if m.role == "system" {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&m.content.text_of());
                continue;
            }
            if m.role == "tool" {
                let part = json!({
                    "functionResponse": {
                        "name": m.name.as_deref().unwrap_or("tool"),
                        "response": {"result": m.content.text_of()}
                    }
                });
                let merged = if let Some(last) = contents.last_mut() {
                    let is_user_fr = last.get("role").and_then(|r| r.as_str()) == Some("user")
                        && last
                            .get("parts")
                            .and_then(|p| p.as_array())
                            .is_some_and(|arr| arr.iter().all(|x| x.get("functionResponse").is_some()));
                    if is_user_fr {
                        if let Some(arr) = last.get_mut("parts").and_then(|p| p.as_array_mut()) {
                            arr.push(part.clone());
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !merged {
                    contents.push(json!({"role": "user", "parts": [part]}));
                }
                continue;
            }
            if m.role == "assistant" {
                let mut parts = Vec::new();
                let txt = m.content.text_of();
                if !txt.is_empty() {
                    parts.push(json!({"text": txt}));
                }
                if let Some(tcs) = &m.tool_calls {
                    for tc in tcs {
                        parts.push(json!({
                            "functionCall": {
                                "name": tc.name,
                                "args": tc.arguments,
                            }
                        }));
                    }
                }
                if !parts.is_empty() {
                    contents.push(json!({"role": "model", "parts": parts}));
                }
                continue;
            }
            let parts = match &m.content {
                MessageContent::Text(s) => vec![json!({"text": s})],
                MessageContent::Parts(ps) => ps
                    .iter()
                    .map(|p| match p {
                        ContentPart::Text { text } => json!({"text": text}),
                        ContentPart::Image { data, media_type } => json!({
                            "inlineData": {"mimeType": media_type, "data": data}
                        }),
                    })
                    .collect(),
            };
            contents.push(json!({"role": "user", "parts": parts}));
        }

        let mut payload = json!({
            "contents": contents,
            "generationConfig": {
                "maxOutputTokens": opts.max_tokens,
            }
        });
        if let Some(temp) = opts.temperature {
            payload["generationConfig"]["temperature"] = json!(temp);
        }
        if !system.is_empty() {
            payload["systemInstruction"] = json!({"parts": [{"text": system}]});
        }
        if !tools.is_empty() {
            payload["tools"] = json!([{
                "functionDeclarations": tools.iter().map(|t| json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })).collect::<Vec<_>>()
            }]);
        }

        let key = self.api_key.as_deref().unwrap_or("");
        let url = format!(
            "{}/models/{}:streamGenerateContent?alt=sse&key={}",
            self.base_url, opts.model, key
        );
        let resp = post_sse(&self.http, &self.provider_id, &url, &[], &payload).await?;

        let mut calls: Vec<ToolCall> = Vec::new();
        let mut events: Vec<StreamEvent> = Vec::new();
        read_sse_lines(resp, |data| {
            let Ok(obj) = serde_json::from_str::<Value>(data) else {
                return true;
            };
            if let Some(parts) = obj
                .get("candidates")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("content"))
                .and_then(|c| c.get("parts"))
                .and_then(|p| p.as_array())
            {
                for p in parts {
                    if let Some(t) = p.get("text").and_then(|s| s.as_str()) {
                        events.push(StreamEvent::TextDelta(t.to_string()));
                    }
                    if let Some(fc) = p.get("functionCall") {
                        let name = fc.get("name").and_then(|s| s.as_str()).unwrap_or("").to_string();
                        let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                        calls.push(ToolCall {
                            id: format!("gem_{}", calls.len()),
                            name,
                            arguments: args,
                        });
                    }
                }
            }
            if let Some(u) = obj.get("usageMetadata") {
                events.push(StreamEvent::Usage(Usage {
                    input: u.get("promptTokenCount").and_then(|v| v.as_u64()).unwrap_or(0),
                    output: u
                        .get("candidatesTokenCount")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    cache_read: 0,
                    cache_write: 0,
                }));
            }
            true
        })
        .await?;

        if !calls.is_empty() {
            events.push(StreamEvent::ToolCalls(calls));
        }
        for ev in events {
            let _ = tx.send(ev).await;
        }
        Ok(())
    }
}
