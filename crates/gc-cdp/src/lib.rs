//! Thin Chrome DevTools Protocol client (our own, like botasaurus-driver's nodriver fork).
//!
//! Deliberately low level: it never enables any CDP domain by itself (no `Runtime.enable`,
//! which anti-bot scripts can detect). Callers decide which commands to send.

use futures_util::{SinkExt, StreamExt};
use gc_utils::{Error, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

/// A protocol event, e.g. `Network.requestWillBeSent`.
#[derive(Debug, Clone)]
pub struct Event {
    pub method: String,
    pub params: Value,
    /// `Some` for events of a child session (flat `Target.setAutoAttach` mode); `None` for the connection's own target.
    pub session_id: Option<String>,
}

/// Bus name carrying the events of **child sessions** (all domains). The per-domain buses only carry events of the
/// connection's own target, so existing subscribers never see child-target traffic.
pub const SESSION_BUS: &str = "@sessions";

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>;
type Buses = Arc<Mutex<HashMap<String, broadcast::Sender<Event>>>>;

/// One websocket to one target (the browser itself or a page).
pub struct Connection {
    out: mpsc::UnboundedSender<Message>,
    pending: Pending,
    buses: Buses,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    timeout: Duration,
    url: String,
}

/// Python: `MAX_WAIT = 200` seconds per command.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(200);

fn chrome_error(v: &Value) -> Error {
    Error::Chrome {
        code: v.get("code").and_then(Value::as_i64),
        message: v
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown error")
            .to_string(),
    }
}

impl Connection {
    /// Connect to `ws://host:port/devtools/...`.
    pub async fn connect(url: &str) -> Result<Arc<Self>> {
        let (ws, _) = tokio::time::timeout(
            Duration::from_secs(30),
            tokio_tungstenite::connect_async(url),
        )
        .await
        .map_err(|_| Error::Timeout("Failed to establish a connection".into()))?
        .map_err(|e| Error::Driver(format!("websocket connect failed: {e}")))?;
        let (mut sink, mut stream) = ws.split();
        let (out, mut out_rx) = mpsc::unbounded_channel::<Message>();
        let pending: Pending = Arc::default();
        let buses: Buses = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));

        tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                if sink.send(m).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let (p, b, c) = (pending.clone(), buses.clone(), closed.clone());
        tokio::spawn(async move {
            while let Some(Ok(msg)) = stream.next().await {
                let Message::Text(text) = msg else {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                    continue;
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(id) = v.get("id").and_then(Value::as_u64) {
                    if let Some(tx) = p.lock().unwrap().remove(&id) {
                        let r = match v.get("error") {
                            Some(e) => Err(chrome_error(e)),
                            None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(r);
                    }
                } else if let Some(method) = v.get("method").and_then(Value::as_str) {
                    let session_id = v.get("sessionId").and_then(Value::as_str).map(String::from);
                    let domain = if session_id.is_some() {
                        SESSION_BUS
                    } else {
                        method.split('.').next().unwrap_or("")
                    };
                    if let Some(tx) = b.lock().unwrap().get(domain) {
                        let _ = tx.send(Event {
                            method: method.to_string(),
                            params: v["params"].clone(),
                            session_id,
                        });
                    }
                }
            }
            c.store(true, Ordering::SeqCst);
            for (_, tx) in p.lock().unwrap().drain() {
                let _ = tx.send(Err(Error::Chrome {
                    code: None,
                    message: "connection to the browser was closed".into(),
                }));
            }
        });

        Ok(Arc::new(Self {
            out,
            pending,
            buses,
            next_id: AtomicU64::new(1),
            closed,
            timeout: DEFAULT_TIMEOUT,
            url: url.to_string(),
        }))
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// `true` once the websocket is gone (tab closed, browser quit).
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Send a command to a **child session** (flat mode, after `Target.setAutoAttach{flatten: true}`).
    pub async fn send_in_session(
        &self,
        session_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let rx = self.dispatch_in(Some(session_id), method, params)?;
        match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(Error::Chrome {
                code: None,
                message: "connection to the browser was closed".into(),
            }),
            Err(_) => Err(Error::Timeout("Response not received".into())),
        }
    }

    /// Send a command and wait for its result.
    pub async fn send(&self, method: &str, params: Value) -> Result<Value> {
        let rx = self.dispatch(method, params)?;
        match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(Error::Chrome {
                code: None,
                message: "connection to the browser was closed".into(),
            }),
            Err(_) => Err(Error::Timeout("Response not received".into())),
        }
    }

    /// Fire and forget (Python `wait_for_response=False`).
    pub fn send_nowait(&self, method: &str, params: Value) -> Result<()> {
        self.dispatch(method, params).map(|_| ())
    }

    fn dispatch(&self, method: &str, params: Value) -> Result<oneshot::Receiver<Result<Value>>> {
        self.dispatch_in(None, method, params)
    }

    fn dispatch_in(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<oneshot::Receiver<Result<Value>>> {
        if self.is_closed() {
            return Err(Error::Chrome {
                code: None,
                message: "connection to the browser was closed".into(),
            });
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let mut body = json!({"id": id, "method": method, "params": params});
        if let Some(sid) = session_id {
            body["sessionId"] = json!(sid);
        }
        let body = body.to_string();
        if self.out.send(Message::Text(body.into())).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(Error::Chrome {
                code: None,
                message: "connection to the browser was closed".into(),
            });
        }
        Ok(rx)
    }

    /// Subscribe to all events of a domain (`"Network"`, `"Page"`, ...). The caller is
    /// responsible for enabling the domain; nothing is enabled implicitly.
    pub fn subscribe(&self, domain: &str) -> broadcast::Receiver<Event> {
        let mut g = self.buses.lock().unwrap();
        g.entry(domain.to_string())
            .or_insert_with(|| broadcast::channel(1024).0)
            .subscribe()
    }

    /// Close the websocket.
    pub fn close(&self) {
        let _ = self.out.send(Message::Close(None));
        self.closed.store(true, Ordering::SeqCst);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.out.send(Message::Close(None));
    }
}
