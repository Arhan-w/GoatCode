//! P2P collaboration: invite codec, Lamport clock + turn-token reducer,
//! Axum WebSocket relay (`/r/:room`), and `tokio-tungstenite` client.

use axum::{
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        Path, State,
    },
    response::IntoResponse,
    routing::get,
    Router,
};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvitePayload {
    pub u: String,
    pub r: String,
    pub k: String,
}

pub fn encode_invite(url: &str, room: &str, key: &str) -> String {
    let p = InvitePayload {
        u: url.to_string(),
        r: room.to_string(),
        k: key.to_string(),
    };
    let json = serde_json::to_string(&p).unwrap_or_default();
    format!(
        "ibex-{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json.as_bytes())
    )
}

pub fn decode_invite(code: &str) -> anyhow::Result<InvitePayload> {
    let b64 = code
        .trim()
        .strip_prefix("ibex-")
        .or_else(|| code.trim().strip_prefix("goat-"))
        .unwrap_or(code.trim());
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(b64)?;
    let p: InvitePayload = serde_json::from_slice(&raw)?;
    if p.u.is_empty() || p.r.is_empty() {
        anyhow::bail!("invalid invite payload");
    }
    Ok(p)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollabOp {
    pub id: String,
    pub actor: String,
    pub lamport: u64,
    pub kind: String,
    pub payload: Value,
}

#[derive(Debug, Clone)]
pub struct SyncState {
    pub actor: String,
    pub host: String,
    pub clock: u64,
    pub holder: String,
    pub seen: HashSet<String>,
    pub log: Vec<CollabOp>,
}

impl SyncState {
    pub fn new(actor: &str, host: &str) -> Self {
        Self {
            actor: actor.to_string(),
            host: host.to_string(),
            clock: 0,
            holder: host.to_string(),
            seen: HashSet::new(),
            log: Vec::new(),
        }
    }

    pub fn can_speak(&self, who: &str) -> bool {
        self.holder == who
    }

    pub fn next_op(&mut self, kind: &str, payload: Value) -> CollabOp {
        self.clock += 1;
        let id = format!("{}:{}", self.actor, self.clock);
        let op = CollabOp {
            id,
            actor: self.actor.clone(),
            lamport: self.clock,
            kind: kind.to_string(),
            payload,
        };
        self.apply_op(op.clone());
        op
    }

    pub fn apply_op(&mut self, op: CollabOp) -> bool {
        if self.seen.contains(&op.id) {
            return false;
        }
        self.seen.insert(op.id.clone());
        self.clock = self.clock.max(op.lamport) + 1;

        if op.kind == "turn" {
            let action = op.payload.get("action").and_then(|v| v.as_str()).unwrap_or("");
            match action {
                "grant" if op.actor == self.holder => {
                    if let Some(target) = op.payload.get("to").and_then(|v| v.as_str()) {
                        self.holder = target.to_string();
                    }
                }
                "release" if op.actor == self.holder => {
                    self.holder = self.host.clone();
                }
                _ => {}
            }
        }
        self.log.push(op);
        self.log
            .sort_by(|a, b| a.lamport.cmp(&b.lamport).then_with(|| a.id.cmp(&b.id)));
        true
    }
}

#[derive(Clone, Default)]
pub struct RelayState {
    room_keys: Arc<Mutex<HashMap<String, String>>>,
    rooms: Arc<Mutex<HashMap<String, Vec<(usize, String, mpsc::UnboundedSender<String>)>>>>,
    next_id: Arc<Mutex<usize>>,
}

impl RelayState {
    pub fn register_room_key(&self, room: &str, key: &str) {
        self.room_keys
            .lock()
            .unwrap()
            .insert(room.to_string(), key.to_string());
    }
}

pub async fn start_relay(port: u16) -> anyhow::Result<(u16, RelayState, tokio::task::JoinHandle<()>)> {
    let state = RelayState::default();
    let app = Router::new()
        .route("/r/:room", get(ws_handler))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let actual_port = listener.local_addr()?.port();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((actual_port, state, handle))
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    Path(room): Path<String>,
    State(state): State<RelayState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, room, state))
}

async fn handle_socket(socket: WebSocket, room: String, state: RelayState) {
    let (mut sender, mut receiver) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();

    let write_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if sender.send(WsMessage::Text(msg)).await.is_err() {
                break;
            }
        }
    });

    let conn_id = {
        let mut id = state.next_id.lock().unwrap();
        *id += 1;
        *id
    };

    let mut authed = false;
    let mut actor = String::from("anon");

    while let Some(Ok(WsMessage::Text(text))) = receiver.next().await {
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            let _ = tx.send(r#"{"error":"malformed JSON"}"#.to_string());
            continue;
        };
        if !authed {
            if v.get("hello").and_then(|b| b.as_bool()) != Some(true) {
                let _ = tx.send(r#"{"error":"expected hello frame"}"#.to_string());
                continue;
            }
            let expected = state.room_keys.lock().unwrap().get(&room).cloned();
            let given = v.get("key").and_then(|k| k.as_str()).unwrap_or("");
            if let Some(exp) = expected {
                if !exp.is_empty() && exp != given {
                    break;
                }
            }
            actor = v
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("anon")
                .to_string();
            authed = true;
            let _ = tx.send(r#"{"welcome":true}"#.to_string());

            let mut rooms = state.rooms.lock().unwrap();
            let list = rooms.entry(room.clone()).or_default();
            for (_, other_actor, other_tx) in list.iter() {
                let _ = tx.send(
                    serde_json::json!({"kind":"presence","payload":{"join":other_actor,"actor":other_actor}})
                        .to_string(),
                );
                let _ = other_tx.send(
                    serde_json::json!({"kind":"presence","payload":{"join":actor,"actor":actor}})
                        .to_string(),
                );
            }
            list.push((conn_id, actor.clone(), tx.clone()));
            continue;
        }

        let rooms = state.rooms.lock().unwrap();
        if let Some(list) = rooms.get(&room) {
            for (other_id, _, other_tx) in list {
                if *other_id != conn_id {
                    let _ = other_tx.send(text.clone());
                }
            }
        }
    }

    if authed {
        let mut rooms = state.rooms.lock().unwrap();
        if let Some(list) = rooms.get_mut(&room) {
            list.retain(|(id, _, _)| *id != conn_id);
            let leave = serde_json::json!({"kind":"presence","payload":{"leave":actor,"actor":actor}})
                .to_string();
            for (_, _, other_tx) in list.iter() {
                let _ = other_tx.send(leave.clone());
            }
        }
    }
    write_task.abort();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn invite_roundtrip_and_turn_reducer() {
        let code = encode_invite("ws://127.0.0.1:9999", "room1", "secret");
        let dec = decode_invite(&code).unwrap();
        assert_eq!(dec.r, "room1");
        assert_eq!(dec.k, "secret");

        let mut host = SyncState::new("alice", "alice");
        let mut peer = SyncState::new("bob", "alice");
        assert!(host.can_speak("alice"));
        let op = host.next_op("turn", json!({"action":"grant","to":"bob"}));
        assert!(peer.apply_op(op));
        assert!(peer.can_speak("bob"));
    }
}
