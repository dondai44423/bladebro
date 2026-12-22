//! The CDP client — a request/response multiplexer over a WebSocket.
//!
//! One connection, many concurrent commands. Each command gets a monotonic
//! `id`; the browser's reply is matched back to the awaiting caller via a
//! oneshot channel keyed by id. Asynchronous events are fanned out to any
//! number of subscribers over a broadcast channel.
//!
//! Two background tasks own the socket:
//! - a **writer** draining an mpsc of outgoing [`Message`]s into the sink;
//! - a **reader** parsing frames, routing responses to pending callers and
//!   events to the broadcast bus.
//!
//! When the client is dropped the writer's mpsc closes, the writer sends a
//! `Close` frame and exits, the socket closes, the reader observes end-of-stream
//! and drains every still-pending caller with [`BladeError::Closed`]. No caller
//! ever hangs forever.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

use crate::cdp::protocol::{CdpEvent, CdpIncoming, CdpMessage, CdpRequest};
use crate::error::{BladeError, Result};

/// Default per-command timeout. CDP commands are usually sub-millisecond; this
/// is a safety bound, not a latency target.
pub(crate) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Broadcast bus capacity for events. Large enough to absorb bursts; a lagging
/// subscriber receives [`broadcast::error::RecvError::Lagged`] which callers
/// treat as "skip and continue". Sized with headroom: a momentarily-slow
/// consumer must not drop `Target.attachedToTarget` events — a dropped attach
/// leaves a `waitForDebuggerOnStart` target paused forever (frozen worker).
const EVENT_BUS_CAPACITY: usize = 16384;

/// Byte bound for a single broadcast event. The bus's only other bound is
/// its slot count; without a byte bound, page-authored bulk payloads
/// (WebSocket frames, SSE data, oversized URLs) are retained up to
/// capacity-fold while any subscriber lags (16384 × 1 MB ≈ 16 GiB).
/// Oversized params are shrunk to fit (see [`shrink_oversized_event`]),
/// keeping the small identity fields consumers read, which caps
/// worst-case ring retention at EVENT_BUS_CAPACITY × MAX_EVENT_BYTES.
const MAX_EVENT_BYTES: usize = 16 * 1024;

/// Largest single CDP message accepted, on both transports. Chrome sends
/// each DevTools message as ONE WebSocket frame, so the frame cap has to
/// equal the message cap: tungstenite's default 16 MiB frame cap turned a
/// bigger reply or event (a large eval result, a full-page screenshot) into
/// a read error that closed the connection and forced a browser relaunch,
/// while the pipe lane accepted it.
const MAX_CDP_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// The result delivered to a pending command caller.
type CdpOutcome = std::result::Result<Value, BladeError>;

/// Map of pending command ids → their response oneshot sender.
type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<CdpOutcome>>>>;

/// Bounded ring of recently detached child session IDs so child sessions detect
/// detach even if their broadcast receiver lagged past `Target.detachedFromTarget`.
type DetachedSet = Arc<Mutex<VecDeque<String>>>;
const MAX_DETACHED_TRACKED: usize = 512;

/// A handle to one live CDP WebSocket connection.
///
/// Cheap to clone: the underlying socket is owned by the two background tasks,
/// and clones share the same writer channel, pending map, and event bus.
#[derive(Clone)]
pub struct CdpClient {
    writer_tx: mpsc::Sender<Message>,
    pending: PendingMap,
    /// Weak on purpose: the reader task owns the only strong sender, so the
    /// bus closes with the transport and every subscriber and `wait_for`
    /// sees `Closed` at once. A strong sender here kept the bus open for as
    /// long as any client clone lived, so after the browser died waiters
    /// ran out their full deadlines and subscriber loops never ended.
    events_tx: broadcast::WeakSender<CdpEvent>,
    next_id: Arc<AtomicU64>,
    /// Set when the reader or writer task terminates due to transport failure.
    /// drain_pending runs at exit — sends registered afterward would wait
    /// forever without this flag.
    closed: Arc<std::sync::atomic::AtomicBool>,
    detached: DetachedSet,
}

impl CdpClient {
    /// Open a CDP WebSocket connection to `ws_url` and start the I/O tasks.
    ///
    /// `ws_url` is typically a target's `webSocketDebuggerUrl` from
    /// [`crate::cdp::discovery`], e.g. `ws://127.0.0.1:9222/devtools/page/<id>`.
    pub async fn connect(ws_url: &str) -> Result<Self> {
        Self::connect_with_deadline(ws_url, Duration::from_secs(5)).await
    }

    /// [`connect`](Self::connect) with a caller-chosen handshake deadline.
    pub(super) async fn connect_with_deadline(ws_url: &str, deadline: Duration) -> Result<Self> {
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_CDP_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_CDP_MESSAGE_BYTES));
        let connecting = tokio_tungstenite::connect_async_with_config(ws_url, Some(config), false);
        let (ws, _resp) = timeout(deadline, connecting)
            .await
            .map_err(|_| BladeError::Timeout(deadline))?
            .map_err(|e| BladeError::Transport(e.to_string()))?;
        Self::from_socket(ws)
    }

    /// Build a client from an already-established WebSocket stream (used by
    /// tests and future transports like a Unix-socket bridge).
    pub fn from_socket<S>(ws: tokio_tungstenite::WebSocketStream<S>) -> Result<Self>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (sink, stream) = ws.split();

        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, _events_rx) = broadcast::channel(EVENT_BUS_CAPACITY);
        let events_weak = events_tx.downgrade();
        let (writer_tx, writer_rx) = mpsc::channel::<Message>(256);
        let next_id = Arc::new(AtomicU64::new(0));
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let detached: DetachedSet = Arc::new(Mutex::new(VecDeque::new()));

        // Writer: drain the outgoing mpsc into the WebSocket sink.
        {
            let mut sink = sink;
            let mut rx = writer_rx;
            let pending_writer = pending.clone();
            let closed_writer = closed.clone();
            tokio::spawn(async move {
                let mut write_err = false;
                while let Some(msg) = rx.recv().await {
                    if sink.send(msg).await.is_err() {
                        write_err = true;
                        break;
                    }
                }
                if write_err {
                    closed_writer.store(true, Ordering::Release);
                    drain_pending(&pending_writer);
                }
                // Best-effort clean close.
                let _ = sink.send(Message::Close(None)).await;
                let _ = sink.close().await;
            });
        }

        // Reader: parse frames, route responses to pending callers, fan out events.
        {
            let pending = pending.clone();
            let closed_reader = closed.clone();
            let detached_reader = detached.clone();
            tokio::spawn(async move {
                let mut stream = stream;
                while let Some(frame) = stream.next().await {
                    let keep_going = match frame {
                        Ok(Message::Text(t)) => {
                            route_cdp_text(t.as_str(), &pending, &events_tx, &detached_reader)
                        }
                        Ok(Message::Binary(b)) => {
                            // CDP is text; tolerate binary as UTF-8.
                            let text = String::from_utf8_lossy(&b);
                            route_cdp_text(&text, &pending, &events_tx, &detached_reader)
                        }
                        Ok(Message::Ping(_)) => {
                            // tungstenite auto-pongs at the protocol layer.
                            // The old re-emission as a "__ping" CdpEvent was
                            // non-CDP noise on the bus for every subscriber.
                            continue;
                        }
                        Ok(Message::Close(_)) | Err(_) => break,
                        Ok(_) => continue,
                    };

                    if !keep_going {
                        break;
                    }
                }

                closed_reader.store(true, Ordering::Release);
                drain_pending(&pending);
                // The only strong sender: dropping it closes the bus.
                drop(events_tx);
            });
        }

        Ok(Self {
            writer_tx,
            pending,
            events_tx: events_weak,
            next_id,
            closed,
            detached,
        })
    }

    /// Build a client over `--remote-debugging-pipe` file descriptors (S1:
    /// zero-port CDP). No TCP listener exists, so no page JavaScript can
    /// probe for an open debugging port and no WS handshake residue exists.
    /// Framing: UTF-8 JSON messages delimited by NUL (`\0`).
    ///
    /// `reader` is our end of Chrome's fd 4 (CDP output); `writer` is our
    /// end of Chrome's fd 3 (CDP input).
    /// Unix-only: Windows uses named pipes, which need a different API.
    #[cfg(unix)]
    pub fn from_pipe(
        reader: tokio::net::unix::pipe::Receiver,
        writer: tokio::net::unix::pipe::Sender,
    ) -> Result<Self> {
        use tokio::io::{AsyncWriteExt, BufReader};

        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, _events_rx) = broadcast::channel(EVENT_BUS_CAPACITY);
        let events_weak = events_tx.downgrade();
        let (writer_tx, writer_rx) = mpsc::channel::<Message>(256);
        let next_id = Arc::new(AtomicU64::new(0));
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let detached: DetachedSet = Arc::new(Mutex::new(VecDeque::new()));

        // Writer: drain the outgoing mpsc into the pipe, NUL-terminated.
        {
            let mut writer = writer;
            let mut rx = writer_rx;
            let pending_writer = pending.clone();
            let closed_writer = closed.clone();
            tokio::spawn(async move {
                let mut write_err = false;
                while let Some(msg) = rx.recv().await {
                    let text = match msg {
                        Message::Text(t) => t,
                        Message::Close(_) => break,
                        _ => continue,
                    };
                    if writer.write_all(text.as_bytes()).await.is_err()
                        || writer.write_all(b"\0").await.is_err()
                    {
                        write_err = true;
                        break;
                    }
                    let _ = writer.flush().await;
                }
                if write_err {
                    closed_writer.store(true, Ordering::Release);
                    drain_pending(&pending_writer);
                }
            });
        }

        // Reader: accumulate bytes until NUL, parse, route.
        {
            let pending = pending.clone();
            let closed_reader = closed.clone();
            let detached_reader = detached.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(reader);
                let mut buf: Vec<u8> = Vec::with_capacity(8192);
                loop {
                    if buf.capacity() > 256 * 1024 {
                        buf = Vec::with_capacity(8192);
                    } else {
                        buf.clear();
                    }
                    match crate::framing::read_until_limited(
                        &mut reader,
                        0,
                        &mut buf,
                        MAX_CDP_MESSAGE_BYTES,
                    )
                    .await
                    {
                        Ok(0) => break, // EOF — Chrome exited.
                        Ok(_) => {
                            if buf.last() == Some(&0u8) {
                                buf.pop();
                            }
                            if buf.is_empty() {
                                continue;
                            }
                            let text = String::from_utf8_lossy(&buf);
                            if !route_cdp_text(&text, &pending, &events_tx, &detached_reader) {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                closed_reader.store(true, Ordering::Release);
                drain_pending(&pending);
                // The only strong sender: dropping it closes the bus.
                drop(events_tx);
            });
        }

        Ok(Self {
            writer_tx,
            pending,
            events_tx: events_weak,
            next_id,
            closed,
            detached,
        })
    }

    /// Send a CDP command and await its result, with the default timeout.
    pub async fn send(&self, method: &str, params: Option<Value>) -> Result<Value> {
        self.send_with_timeout(method, params, DEFAULT_TIMEOUT)
            .await
    }

    /// Send a CDP command with an explicit timeout.
    pub async fn send_with_timeout(
        &self,
        method: &str,
        params: Option<Value>,
        deadline: Duration,
    ) -> Result<Value> {
        self.send_session_with_timeout(None, method, params, deadline)
            .await
    }

    /// Send a CDP command routed to a sub-session (flat mode). `None` targets
    /// the connection's default session (browser-level on pipe, the page on a
    /// direct WebSocket). Session ids are how one pipe connection multiplexes
    /// many targets.
    pub async fn send_session_with_timeout(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Option<Value>,
        deadline: Duration,
    ) -> Result<Value> {
        // Fast-fail after browser death: the reader already drained pending
        // slots once at exit, so anything sent now would wait the full
        // timeout for a reply that can never arrive.
        if self.closed.load(Ordering::Acquire) {
            return Err(BladeError::Closed);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel::<CdpOutcome>();

        // Register the pending slot BEFORE sending so a lightning-fast reply
        // can't miss it. Re-check `closed` INSIDE the mutex so reader exit
        // (store Release -> drain_pending lock) and send (lock -> load Acquire
        // -> insert) form a strict total order on weak-memory CPUs (ARM64).
        {
            let mut p = self
                .pending
                .lock()
                .map_err(|e| BladeError::Other(e.to_string()))?;
            if self.closed.load(Ordering::Acquire) {
                return Err(BladeError::Closed);
            }
            p.insert(id, tx);
        }
        let _guard = PendingGuard {
            pending: self.pending.clone(),
            id,
        };

        let mut req = CdpRequest::new(id, method, params);
        req.session_id = session_id.map(|s| s.to_string());
        let json = serde_json::to_string(&req)?;
        // Queue admission is part of the same deadline: a stalled socket
        // can fill the writer queue before any response wait begins.
        match timeout(deadline, async {
            self.writer_tx
                .send(Message::Text(json.into()))
                .await
                .map_err(|_| BladeError::Closed)?;
            rx.await.map_err(|_| BladeError::Closed)?
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => Err(BladeError::Timeout(deadline)),
        }
        // guard drops here, removing the slot if the reply already arrived
        // (no-op) or if we timed out (cleans the leak).
    }

    /// Subscribe to the event stream. Multiple subscribers are supported.
    pub fn subscribe(&self) -> broadcast::Receiver<CdpEvent> {
        match self.events_tx.upgrade() {
            Some(tx) => tx.subscribe(),
            // Transport already gone: a receiver whose sender is dropped
            // reports Closed on its first recv.
            None => broadcast::channel(1).1,
        }
    }

    /// Has the transport been closed (Chrome died or pipe broke)?
    /// Used by the MCP server to decide whether to self-heal.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// True if Chrome already emitted `Target.detachedFromTarget` for `sid`.
    pub(crate) fn is_session_detached(&self, sid: &str) -> bool {
        self.detached
            .lock()
            .map(|d| d.iter().any(|s| s == sid))
            .unwrap_or(false)
    }

    /// Wait for the next event whose method equals `method`, up to `deadline`.
    ///
    /// Other events are skipped. A lagged bus is recovered transparently; a
    /// closed transport ends the wait with [`BladeError::Closed`] at once.
    pub fn wait_for(
        &self,
        method: &str,
        deadline: Duration,
    ) -> impl std::future::Future<Output = Result<CdpEvent>> {
        // Subscribe NOW, before the caller dispatches the triggering command.
        // An async fn subscribes only when polled, losing events that precede
        // the command's response (cached navigation, downloads, fast pages).
        let mut rx = self.subscribe();
        let method = method.to_string();
        async move {
            match timeout(deadline, async {
                loop {
                    match rx.recv().await {
                        Ok(ev) if ev.method == method => return Ok(ev),
                        Ok(_) => continue,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => return Err(BladeError::Closed),
                    }
                }
            })
            .await
            {
                Ok(inner) => inner,
                Err(_) => Err(BladeError::Timeout(deadline)),
            }
        }
    }

    // ---- typed convenience wrappers for the domains we actually use ----

    /// Enable a CDP domain (e.g. `"Page"`, `"Runtime"`, `"DOM"`, `"Network"`).
    pub async fn enable(&self, domain: &str) -> Result<Value> {
        self.send(&format!("{domain}.enable"), None).await
    }

    /// Enable the `Network` domain with zero response-body/post-data RAM buffers.
    /// Bladebro never calls `Network.getResponseBody` and never reads `postData`,
    /// so capping Blink's InspectorNetworkAgent buffer at 0 saves 50–150+ MiB/tab
    /// with zero page-visible effect.
    pub async fn enable_network(&self) -> Result<Value> {
        self.send(
            "Network.enable",
            Some(serde_json::json!({
                "maxTotalBufferSize": 0,
                "maxResourceBufferSize": 0,
                "maxPostDataSize": 0,
            })),
        )
        .await
    }

    /// Disable a CDP domain.
    pub async fn disable(&self, domain: &str) -> Result<Value> {
        self.send(&format!("{domain}.disable"), None).await
    }
}

/// Shrink an oversized event's `params` under [`MAX_EVENT_BYTES`] without
/// losing the identity fields consumers key on (`sessionId` of an
/// auto-attached target, a download's `guid`, a paused request's
/// `requestId`, `frame.parentId`, ...). A per-method whitelist missed every
/// event it did not name: an attach with a long data: URL arrived as `{}`
/// and its `waitForDebuggerOnStart` target stayed paused forever.
///
/// Identity fields are short and shallow; the bulk is long page-authored
/// strings (data: URLs, frame payloads, post bodies) or big nested lists
/// and maps (headers, cookies, stack frames). So long strings are capped
/// first, then containers below the top levels are dropped, each step
/// harsher than the last, until the params fit.
fn shrink_oversized_event(params: &mut Value) {
    // (deepest container level kept, per-string byte cap); `params` is
    // level 0. 4096 keeps the URL length the network tracker always got.
    const STEPS: [(usize, usize); 4] = [(usize::MAX, 4096), (1, 4096), (1, 512), (0, 512)];
    for (max_depth, cap) in STEPS {
        clip_event_value(params, 0, max_depth, cap);
        if encodes_within(params, MAX_EVENT_BYTES) {
            return;
        }
    }
    *params = Value::Object(serde_json::Map::new());
}

/// Truncate strings longer than `cap` bytes and drop arrays/objects nested
/// deeper than `max_depth`, in place.
fn clip_event_value(v: &mut Value, depth: usize, max_depth: usize, cap: usize) {
    let too_deep = |c: &Value| depth >= max_depth && (c.is_array() || c.is_object());
    match v {
        Value::String(s) => {
            let keep = crate::platform::truncate_utf8(s, cap).len();
            s.truncate(keep);
        }
        Value::Array(items) => {
            items.retain(|c| !too_deep(c));
            for c in items {
                clip_event_value(c, depth + 1, max_depth, cap);
            }
        }
        Value::Object(map) => {
            map.retain(|_, c| !too_deep(c));
            for c in map.values_mut() {
                clip_event_value(c, depth + 1, max_depth, cap);
            }
        }
        _ => {}
    }
}

/// Does `v` serialize to at most `limit` bytes? Stops at the limit instead
/// of buffering the whole encoding.
fn encodes_within(v: &Value, limit: usize) -> bool {
    struct Budget(usize);
    impl std::io::Write for Budget {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(buf.len())
                .ok_or(std::io::ErrorKind::WriteZero)?;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Budget(limit), v).is_ok()
}

/// JavaScript strings may contain isolated UTF-16 surrogates, e.g. after
/// slicing a label between the two halves of an emoji. Chrome escapes them
/// in JSON. Dropping that reply makes a completed command appear to time out.
/// Leave the normal decode allocation-free beyond serde's own work.
fn decode_cdp(text: &str) -> serde_json::Result<CdpMessage> {
    serde_json::from_str(text).or_else(|error| {
        fn unit(s: &[u8]) -> Option<u16> {
            let hex = s.strip_prefix(br"\u")?.get(..4)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
        }

        let bytes = text.as_bytes();
        let mut corrected = String::new();
        let (mut start, mut i) = (0, 0);
        while i < bytes.len() {
            if bytes[i] != b'\\' {
                i += 1;
                continue;
            }
            match unit(&bytes[i..]) {
                Some(0xd800..=0xdbff) if matches!(unit(&bytes[i + 6..]), Some(0xdc00..=0xdfff)) => {
                    i += 12;
                }
                Some(0xd800..=0xdfff) => {
                    corrected.push_str(&text[start..i]);
                    corrected.push(char::REPLACEMENT_CHARACTER);
                    i += 6;
                    start = i;
                }
                // Consume the escape as a whole, including literal backslashes.
                _ => i += 2,
            }
        }
        if start == 0 {
            return Err(error);
        }
        corrected.push_str(&text[start..]);
        serde_json::from_str(&corrected)
    })
}

/// Route one decoded JSON text frame: responses go to their pending caller,
/// events fan out to the broadcast bus. Returns `false` when the pending map
/// is poisoned and the reader should stop. Shared by the WS and pipe readers.
fn route_cdp_text(
    text: &str,
    pending: &PendingMap,
    events_tx: &broadcast::Sender<CdpEvent>,
    detached: &DetachedSet,
) -> bool {
    match decode_cdp(text) {
        Ok(msg) => match msg.classify() {
            Some(CdpIncoming::Response { id, result, error }) => {
                let outcome = match error {
                    Some(e) => Err(BladeError::Cdp {
                        code: e.code,
                        message: e.message,
                    }),
                    None => Ok(result),
                };
                let tx = {
                    let mut p = match pending.lock() {
                        Ok(p) => p,
                        Err(_) => return false,
                    };
                    p.remove(&id)
                };
                if let Some(tx) = tx {
                    let _ = tx.send(outcome);
                }
            }
            Some(CdpIncoming::Event(mut ev)) => {
                if ev.method == "Target.detachedFromTarget" && ev.session_id.is_none() {
                    if let Some(sid) = ev.params.get("sessionId").and_then(Value::as_str) {
                        if let Ok(mut d) = detached.lock() {
                            if d.len() >= MAX_DETACHED_TRACKED {
                                d.pop_front();
                            }
                            d.push_back(sid.to_string());
                        }
                    }
                }
                if events_tx.receiver_count() == 0 {
                    return true;
                }
                // Drop on full — never block the reader (Bug 20: a new tab
                // can flood the channel with events nobody consumes, hanging
                // all CDP commands including Target.getTargets).
                // SECURITY: byte-bound the ring. Slot count alone let a
                // hostile page pin retention at capacity × per-event bytes
                // while any subscriber lagged; oversized events keep their
                // small identity fields and drop the bulk payloads nobody
                // consumes.
                if text.len() > MAX_EVENT_BYTES {
                    shrink_oversized_event(Arc::make_mut(&mut ev.params));
                }
                let _ = events_tx.send(ev);
            }
            None => {
                tracing::trace!(target: "bladebro.cdp", "unparseable CDP frame");
            }
        },
        Err(e) => {
            tracing::warn!(target: "bladebro.cdp", error=%e, "non-JSON CDP frame");
        }
    }
    true
}

/// Fail every still-pending caller with [`BladeError::Closed`] (reader ended).
fn drain_pending(pending: &PendingMap) {
    let drained: Vec<oneshot::Sender<CdpOutcome>> = {
        let mut p = match pending.lock() {
            Ok(p) => p,
            Err(_) => return,
        };
        p.drain().map(|(_, v)| v).collect()
    };
    for tx in drained {
        let _ = tx.send(Err(BladeError::Closed));
    }
}

/// RAII guard ensuring a pending command slot is removed from the map when the
/// caller is done (success, error, timeout, or cancellation). Without this, a
/// dropped `send` future would leak its slot in the long-lived daemon.
struct PendingGuard {
    pending: PendingMap,
    id: u64,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if let Ok(mut p) = self.pending.lock() {
            p.remove(&self.id);
        }
    }
}

impl std::fmt::Debug for CdpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdpClient").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod reliability_tests {
    #[test]
    fn isolated_utf16_units_do_not_lose_replies_or_change_literal_escapes() {
        let reply = super::decode_cdp(
            r#"{"id":42,"result":{"value":"é\ud83d\ude80\ud800!\\ud800\udc00\ud800\ud83d\ude80"}}"#,
        )
        .unwrap();
        assert_eq!(reply.id, Some(42));
        assert_eq!(reply.result.unwrap()["value"], "é🚀�!\\ud800��🚀");
        assert!(super::decode_cdp(r#"{"id":1,"result":"\ud800\uxxxx"}"#).is_err());
        assert!(super::decode_cdp(r#"{"id":1,"result":"\ud800""#).is_err());
    }

    use super::*;

    #[tokio::test]
    async fn oversized_events_are_shrunk_on_the_bus() {
        let (events_tx, mut rx) = broadcast::channel(8);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let detached: DetachedSet = Arc::new(Mutex::new(VecDeque::new()));
        // A page-authored WS frame with a 100 KB payload.
        let big = "A".repeat(100 * 1024);
        let text = format!(
            "{{\"method\":\"Network.webSocketFrameReceived\",\"params\":{{\"requestId\":\"r1\",\"response\":{{\"payloadData\":\"{big}\"}}}}}}"
        );
        assert!(route_cdp_text(&text, &pending, &events_tx, &detached));
        let ev = rx.recv().await.unwrap();
        assert_eq!(ev.method, "Network.webSocketFrameReceived");
        assert!(
            encoded(&ev.params) <= MAX_EVENT_BYTES,
            "bulk payload must not be retained"
        );
        assert_eq!(ev.params["requestId"], "r1");
        // A small event passes through untouched.
        let small = "{\"method\":\"Page.javascriptDialogOpening\",\"params\":{\"type\":\"alert\",\"message\":\"hi\"}}";
        assert!(route_cdp_text(small, &pending, &events_tx, &detached));
        let ev = rx.recv().await.unwrap();
        assert_eq!(
            ev.params.get("message").and_then(|m| m.as_str()),
            Some("hi")
        );
        // An oversized requestWillBeSent keeps its identity fields.
        let big_url = "u".repeat(100 * 1024);
        let text = format!(
            "{{\"method\":\"Network.requestWillBeSent\",\"params\":{{\"requestId\":\"r2\",\"type\":\"XHR\",\"request\":{{\"method\":\"POST\",\"url\":\"{big_url}\"}}}}}}"
        );
        assert!(route_cdp_text(&text, &pending, &events_tx, &detached));
        let ev = rx.recv().await.unwrap();
        assert_eq!(
            ev.params.get("requestId").and_then(|v| v.as_str()),
            Some("r2")
        );
        assert!(ev
            .params
            .get("request")
            .and_then(|r| r.get("url"))
            .is_some());
    }

    #[tokio::test]
    async fn queue_admission_obeys_command_timeout_and_releases_pending_slot() {
        let (writer_tx, _writer_rx) = mpsc::channel(1);
        writer_tx
            .send(Message::Text("occupied".into()))
            .await
            .unwrap();
        let (events_tx, _) = broadcast::channel(1);
        let client = CdpClient {
            writer_tx,
            pending: Arc::new(Mutex::new(HashMap::new())),
            events_tx: events_tx.downgrade(),
            next_id: Arc::new(AtomicU64::new(0)),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            detached: Arc::new(Mutex::new(VecDeque::new())),
        };
        let outcome = timeout(
            Duration::from_millis(200),
            client.send_with_timeout("Runtime.evaluate", None, Duration::from_millis(20)),
        )
        .await
        .expect("a saturated writer must not bypass the command deadline");
        assert!(matches!(outcome, Err(BladeError::Timeout(_))));
        assert!(
            client.pending.lock().unwrap().is_empty(),
            "timed-out queue admission must not leak pending calls"
        );
    }

    #[tokio::test]
    async fn websocket_handshake_has_a_deadline() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (_connection, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        let result = timeout(
            Duration::from_secs(6),
            CdpClient::connect(&format!("ws://{address}")),
        )
        .await;
        server.abort();
        assert!(
            matches!(result, Ok(Err(BladeError::Timeout(_)))),
            "a peer that never upgrades must time out: {result:?}"
        );
    }
    /// Route one event frame and return what reached the bus.
    async fn routed(event: serde_json::Value) -> CdpEvent {
        let (events_tx, mut rx) = broadcast::channel(8);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let detached: DetachedSet = Arc::new(Mutex::new(VecDeque::new()));
        let text = event.to_string();
        assert!(text.len() > MAX_EVENT_BYTES, "fixture must be oversized");
        assert!(route_cdp_text(&text, &pending, &events_tx, &detached));
        rx.recv().await.unwrap()
    }

    fn encoded(v: &Value) -> usize {
        serde_json::to_vec(v).unwrap().len()
    }

    #[tokio::test]
    async fn oversized_events_keep_the_identity_fields_consumers_read() {
        // Regression: an oversized event outside a four-method whitelist
        // reached the bus with params = {}.
        let big = "x".repeat(20 * 1024);

        // Auto-attached worker with a long data: URL — without sessionId the
        // attach handler skips it and the target stays paused forever.
        let ev = routed(serde_json::json!({
            "method": "Target.attachedToTarget", "sessionId": "PAGE",
            "params": {"sessionId": "W1", "waitingForDebugger": true,
                "targetInfo": {"targetId": "T1", "type": "worker", "url": format!("data:text/javascript,{big}")}}
        }))
        .await;
        assert_eq!(ev.params["sessionId"], "W1", "{}", ev.params);
        assert_eq!(ev.params["targetInfo"]["type"], "worker", "{}", ev.params);

        // Download of a large data: URL — guid ties progress events to it.
        let ev = routed(serde_json::json!({
            "method": "Page.downloadWillBegin",
            "params": {"frameId": "F1", "guid": "G1", "url": format!("data:text/csv,{big}"), "suggestedFilename": "report.csv"}
        }))
        .await;
        assert_eq!(ev.params["guid"], "G1", "{}", ev.params);
        assert_eq!(
            ev.params["suggestedFilename"], "report.csv",
            "{}",
            ev.params
        );

        // A subframe navigating to a long URL must still read as a subframe.
        let ev = routed(serde_json::json!({
            "method": "Page.frameNavigated",
            "params": {"type": "Navigation", "frame": {"id": "F2", "parentId": "F1", "loaderId": "L1",
                "url": format!("https://a.test/?q={big}"), "securityOrigin": "https://a.test", "mimeType": "text/html"}}
        }))
        .await;
        assert_eq!(ev.params["frame"]["parentId"], "F1", "{}", ev.params);
        assert!(ev.params["frame"]["url"]
            .as_str()
            .is_some_and(|u| u.starts_with("https://a.test/?q=x")));

        // A paused request with a large body — without requestId the
        // interception task cannot continue it and the request hangs.
        let ev = routed(serde_json::json!({
            "method": "Fetch.requestPaused",
            "params": {"requestId": "interception-1", "frameId": "F1", "resourceType": "XHR",
                "request": {"url": "https://a.test/upload", "method": "POST", "headers": {"Content-Type": "text/plain"}, "postData": big}}
        }))
        .await;
        assert_eq!(ev.params["requestId"], "interception-1", "{}", ev.params);
        assert_eq!(ev.params["resourceType"], "XHR");
        assert_eq!(ev.params["request"]["url"], "https://a.test/upload");
    }

    #[tokio::test]
    async fn shrunk_events_stay_within_the_byte_bound() {
        let long = "y".repeat(5 * 1024);
        // Structural bulk (a big header map / cookie list) is dropped below
        // the levels identity fields live on.
        let headers: serde_json::Map<String, Value> = (0..200)
            .map(|i| (format!("x-h{i}"), Value::String("v".repeat(400))))
            .collect();
        let cookies: Vec<Value> =
            (0..500).map(|i| serde_json::json!({"cookie": {"name": format!("c{i}"), "value": "v".repeat(64)}})).collect();
        let ev = routed(serde_json::json!({
            "method": "Fetch.requestPaused",
            "params": {"requestId": "r9", "resourceType": "Fetch",
                "request": {"url": "https://a.test/x", "method": "GET", "headers": headers}}
        }))
        .await;
        assert!(encoded(&ev.params) <= MAX_EVENT_BYTES);
        assert_eq!(ev.params["requestId"], "r9");
        assert_eq!(ev.params["request"]["url"], "https://a.test/x");
        let ev = routed(serde_json::json!({
            "method": "Network.requestWillBeSentExtraInfo",
            "params": {"requestId": "r10", "associatedCookies": cookies}
        }))
        .await;
        assert!(encoded(&ev.params) <= MAX_EVENT_BYTES);
        assert_eq!(ev.params["requestId"], "r10");
        // Pathological shapes still end inside the bound.
        let wide: serde_json::Map<String, Value> = (0..100)
            .map(|i| (format!("k{i}"), Value::String(long.clone())))
            .collect();
        let ev = routed(serde_json::json!({"method": "X.wide", "params": wide})).await;
        assert!(encoded(&ev.params) <= MAX_EVENT_BYTES);
        let numbers: Vec<Value> = (0..20_000).map(Value::from).collect();
        let ev = routed(
            serde_json::json!({"method": "X.numbers", "params": {"id": 1, "args": numbers}}),
        )
        .await;
        assert!(encoded(&ev.params) <= MAX_EVENT_BYTES);
    }

    #[tokio::test]
    async fn websocket_carries_a_message_larger_than_16_mib() {
        // Regression: tungstenite's default 16 MiB frame cap. Chrome sends
        // each DevTools message as ONE frame, so a bigger reply (a large
        // eval result, a full-page screenshot) was a read error that closed
        // the connection. The pipe lane always allowed 64 MiB.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let Some(Ok(Message::Text(req))) = ws.next().await else {
                return;
            };
            let req: Value = serde_json::from_str(req.as_str()).unwrap();
            let reply = serde_json::json!({
                "id": req["id"],
                "result": {"result": {"type": "string", "value": "x".repeat(17 << 20)}}
            });
            ws.send(Message::Text(reply.to_string().into()))
                .await
                .unwrap();
            let _ = ws.next().await;
        });
        let client = CdpClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let res = client
            .send_with_timeout("Runtime.evaluate", None, Duration::from_secs(30))
            .await;
        server.abort();
        let value = res.expect("a 17 MiB CDP reply must arrive intact");
        assert_eq!(
            value["result"]["value"].as_str().map(str::len),
            Some(17 << 20)
        );
        assert!(!client.is_closed());
    }

    #[tokio::test]
    async fn event_waiters_wake_with_closed_when_the_browser_dies() {
        // Regression: the client kept its own broadcast sender alive, so the
        // bus never closed — after the browser died every waiter ran out its
        // full deadline (10 s in navigate) and subscriber loops never ended.
        use tokio_tungstenite::tungstenite::protocol::Role;
        use tokio_tungstenite::WebSocketStream;
        let (near, far) = tokio::io::duplex(64 * 1024);
        let client_ws = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
        let browser = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
        let client = CdpClient::from_socket(client_ws).unwrap();
        let session = crate::cdp::CdpSession::child(client.clone(), "S1");
        let client_wait = client.wait_for("Page.frameNavigated", Duration::from_secs(5));
        let session_wait = session.wait_for("Page.frameNavigated", Duration::from_secs(5));
        let mut sub = session.subscribe();

        let started = std::time::Instant::now();
        drop(browser); // the browser dies: the socket hits EOF
        let (a, b) = tokio::join!(client_wait, session_wait);
        assert!(
            matches!(a, Err(BladeError::Closed)),
            "client wait_for: {a:?}"
        );
        assert!(
            matches!(b, Err(BladeError::Closed)),
            "session wait_for: {b:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        let next = timeout(Duration::from_secs(1), sub.recv()).await;
        assert!(
            matches!(next, Ok(Err(broadcast::error::RecvError::Closed))),
            "subscriber loop must see Closed: {next:?}"
        );
        // A waiter created after the death fails at once, too.
        let late = timeout(
            Duration::from_secs(1),
            client.wait_for("Page.loadEventFired", Duration::from_secs(5)),
        )
        .await;
        assert!(
            matches!(late, Ok(Err(BladeError::Closed))),
            "late wait_for: {late:?}"
        );
        assert!(client.is_closed());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn pipe_lane_event_waiters_wake_with_closed_when_the_browser_dies() {
        use tokio::net::unix::pipe;
        let (browser_out, client_in) = pipe::pipe().unwrap();
        let (client_out, _browser_in) = pipe::pipe().unwrap();
        let client = CdpClient::from_pipe(client_in, client_out).unwrap();
        let wait = client.wait_for("Page.frameNavigated", Duration::from_secs(5));
        let started = std::time::Instant::now();
        drop(browser_out); // Chrome exited: its CDP output pipe hits EOF
        let res = wait.await;
        assert!(
            matches!(res, Err(BladeError::Closed)),
            "pipe wait_for: {res:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
