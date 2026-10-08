//! Progress streams for experiments and threshold searches.
//!
//! - In order, exactly once: every event goes into a per-job log and into
//!   each subscriber's queue under one lock; a late subscriber gets the log
//!   replayed into its queue under that same lock.
//! - No sending under the lock: each socket drains its own queue.
//! - Bounded: at most `MAX_CACHED_EXPERIMENTS` logs, stdout/stderr tails cut.
//! - Unknown ids are refused with close code 4404; the socket closes (1000)
//!   after the terminal `done` or `error` frame.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use indexmap::IndexMap;
use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use morph_service::defaults::{EVENT_TAIL_CHARS, MAX_CACHED_EXPERIMENTS};

pub const CLOSE_UNKNOWN: u16 = 4404;

type Sub = UnboundedSender<Option<Value>>;

#[derive(Default)]
struct Inner {
    logs: IndexMap<String, Vec<Value>>,
    finished: HashSet<String>,
    subs: IndexMap<String, Vec<Sub>>,
}

#[derive(Default, Clone)]
pub struct WsManager {
    inner: Arc<Mutex<Inner>>,
}

fn trim_tails(mut data: Value) -> Value {
    for key in ["stdout_tail", "stderr_tail"] {
        if let Some(s) = data.get(key).and_then(Value::as_str) {
            let n = s.chars().count();
            if n > EVENT_TAIL_CHARS {
                let tail: String = s.chars().skip(n - EVENT_TAIL_CHARS).collect();
                data[key] = json!(tail);
            }
        }
    }
    data
}

fn terminal(data: &Value) -> bool {
    matches!(data.get("type").and_then(Value::as_str), Some("done" | "error"))
}

impl WsManager {
    pub fn known(&self, id: &str) -> bool {
        self.inner.lock().expect("ws lock").logs.contains_key(id)
    }

    /// Job ids in log order (oldest first).
    pub fn ids(&self) -> Vec<String> {
        self.inner.lock().expect("ws lock").logs.keys().cloned().collect()
    }

    /// Open a job's log; returns the ids evicted to stay within the cap.
    pub fn open_log(&self, id: &str) -> Vec<String> {
        let mut g = self.inner.lock().expect("ws lock");
        g.logs.shift_remove(id);
        g.logs.insert(id.into(), Vec::new());
        g.finished.remove(id);
        let mut evicted = Vec::new();
        while g.logs.len() > MAX_CACHED_EXPERIMENTS {
            if let Some((old, _)) = g.logs.shift_remove_index(0) {
                g.finished.remove(&old);
                for s in g.subs.shift_remove(&old).unwrap_or_default() {
                    let _ = s.send(None);
                }
                evicted.push(old);
            }
        }
        evicted
    }

    pub fn drop_job(&self, id: &str) {
        let mut g = self.inner.lock().expect("ws lock");
        g.logs.shift_remove(id);
        g.finished.remove(id);
        for s in g.subs.shift_remove(id).unwrap_or_default() {
            let _ = s.send(None);
        }
    }

    /// Record `data` and hand it to every subscriber. Safe from any thread.
    pub fn emit(&self, id: &str, data: Value) {
        let data = trim_tails(data);
        let mut g = self.inner.lock().expect("ws lock");
        if !g.logs.contains_key(id) {
            g.logs.insert(id.into(), Vec::new());
        }
        g.logs.get_mut(id).expect("log exists").push(data.clone());
        let end = terminal(&data);
        if end {
            g.finished.insert(id.into());
        }
        if let Some(subs) = g.subs.get(id) {
            for s in subs {
                let _ = s.send(Some(data.clone()));
                if end {
                    let _ = s.send(None);
                }
            }
        }
    }

    /// A queue that starts with the whole backlog; `None` for an unknown id.
    pub fn subscribe(&self, id: &str) -> Option<UnboundedReceiver<Option<Value>>> {
        let mut g = self.inner.lock().expect("ws lock");
        let log = g.logs.get(id)?.clone();
        let (tx, rx) = unbounded_channel();
        for e in log {
            let _ = tx.send(Some(e));
        }
        if g.finished.contains(id) {
            let _ = tx.send(None);
        }
        g.subs.entry(id.into()).or_default().push(tx);
        Some(rx)
    }

    fn prune(&self, id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(subs) = g.subs.get_mut(id) {
                subs.retain(|s| !s.is_closed());
            }
        }
    }
}

/// Serve one socket: `connected`, the backlog, live events, `pong` to `ping`.
pub async fn serve_socket(mut socket: WebSocket, manager: WsManager, id: String, kind: &'static str) {
    let Some(mut rx) = manager.subscribe(&id) else {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: CLOSE_UNKNOWN,
                reason: format!("unknown {kind} id '{id}'").into(),
            })))
            .await;
        return;
    };
    let hello =
        json!({"type": "connected", format!("{kind}_id"): id, "experiment_id": id, "status": "ready"});
    if socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            event = rx.recv() => match event {
                Some(Some(v)) => {
                    if socket.send(Message::Text(v.to_string().into())).await.is_err() {
                        break;
                    }
                }
                _ => {
                    let _ = socket.send(Message::Close(Some(CloseFrame { code: 1000, reason: "".into() }))).await;
                    break;
                }
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(t))) if t.as_str() == "ping" => {
                    if socket.send(Message::Text("pong".into())).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            }
        }
    }
    drop(rx);
    manager.prune(&id);
}
