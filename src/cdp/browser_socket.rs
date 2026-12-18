//! Attach through the browser WebSocket when HTTP discovery is unavailable.
//!
//! Chrome's `chrome://inspect#remote-debugging` flow (144+) serves no plain
//! HTTP (`/json*` is an empty 404) and publishes the browser endpoint only on
//! line 2 of the profile's `DevToolsActivePort`. HTTP discovery stays the
//! first choice; only when it fails and that path is known do we open ONE
//! browser-level socket (Chrome prompts per connection), pick a page with
//! `Target.getTargets` and attach to it as a flat session. The socket is
//! handed back as the page's `browser_client`, so tab listing, creation and
//! switching reuse the same connection.

use std::time::Duration;

use serde_json::{json, Value};

use super::client::CdpClient;
use super::discovery::{first_page_target, pick_best_page, TargetInfo};
use super::session::CdpSession;
use crate::error::{BladeError, Result};

/// Handshake deadline for the browser socket. Chrome's `chrome://inspect` flow
/// holds the WebSocket handshake until the user clicks "Allow" in its
/// remote-debugging prompt, so the usual 5 s connect deadline would expire
/// before a person can react.
const APPROVAL_DEADLINE: Duration = Duration::from_secs(60);

/// Session for the best page at `base`, plus the browser-level client when the
/// browser socket was used (`None` for plain HTTP discovery).
pub async fn attach_session(base: &str) -> Result<(CdpSession, Option<CdpClient>)> {
    attach_session_with(base, APPROVAL_DEADLINE, || lane_ws_path(base)).await
}

/// [`attach_session`] with an injectable browser-ws-path lookup.
pub(crate) async fn attach_session_with(
    base: &str,
    approval_deadline: Duration,
    ws_path: impl FnOnce() -> Option<String>,
) -> Result<(CdpSession, Option<CdpClient>)> {
    let http_err = match http_session(base).await {
        Ok(session) => return Ok((session, None)),
        Err(e) => e,
    };
    let Some(path) = ws_path() else {
        return Err(http_err);
    };
    let ws_url = format!("ws://{base}{path}");
    eprintln!(
        "[bladebro] attaching via chrome://inspect: click \"Allow\" in Chrome's remote-debugging prompt"
    );
    match browser_session(&ws_url, approval_deadline).await {
        Ok((session, client)) => Ok((session, Some(client))),
        Err(e) => Err(BladeError::Other(format!(
            "{http_err}; browser WebSocket fallback ({path}) failed: {e}"
        ))),
    }
}

async fn http_session(base: &str) -> Result<CdpSession> {
    let target = first_page_target(base).await?;
    Ok(CdpSession::root(
        CdpClient::connect(target.ws_url()?).await?,
    ))
}

async fn browser_session(
    ws_url: &str,
    approval_deadline: Duration,
) -> Result<(CdpSession, CdpClient)> {
    let client = CdpClient::connect_with_deadline(ws_url, approval_deadline)
        .await
        .map_err(|e| match e {
            BladeError::Timeout(d) => BladeError::Other(format!(
                "timed out after {} waiting for the browser WebSocket — approve Bladebro in \
                 Chrome's \"Allow remote debugging\" prompt (chrome://inspect#remote-debugging)",
                fmt_deadline(d)
            )),
            BladeError::Transport(m) => BladeError::Other(format!(
                "{m} — Chrome refused the connection; if its \"Allow remote debugging\" prompt \
                 appeared, click Allow (chrome://inspect#remote-debugging)"
            )),
            other => other,
        })?;
    let res = client.send("Target.getTargets", None).await?;
    let pages = res
        .get("targetInfos")
        .and_then(Value::as_array)
        .map(|infos| infos.iter().filter_map(page_info).collect())
        .unwrap_or_default();
    let target = pick_best_page(pages).ok_or(BladeError::NoTarget)?;
    let res = client
        .send(
            "Target.attachToTarget",
            Some(json!({ "targetId": target.id, "flatten": true })),
        )
        .await?;
    let sid = res
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| BladeError::Other("Target.attachToTarget returned no sessionId".into()))?;
    let session = CdpSession::child(client.clone(), sid);
    Ok((session, client))
}

fn fmt_deadline(d: Duration) -> String {
    if d.as_secs() >= 1 {
        format!("{}s", d.as_secs())
    } else {
        format!("{}ms", d.as_millis())
    }
}

fn page_info(t: &Value) -> Option<TargetInfo> {
    let s = |k: &str| t.get(k).and_then(Value::as_str);
    (s("type")? == "page").then(|| TargetInfo {
        id: s("targetId").unwrap_or_default().to_string(),
        kind: "page".into(),
        url: s("url").unwrap_or_default().to_string(),
        title: s("title").unwrap_or_default().to_string(),
        attached: t.get("attached").and_then(Value::as_bool).unwrap_or(false),
        web_socket_debugger_url: None,
    })
}

/// Real lane only: the browser ws path from the selected profile's
/// `DevToolsActivePort`, when that file names the same port as `base`.
fn lane_ws_path(base: &str) -> Option<String> {
    if !crate::realbrowser::real_lane() {
        return None;
    }
    let port = base.rsplit(':').next()?.parse::<u16>().ok()?;
    let (_, profile) = crate::realbrowser::resolve_selection(&crate::realbrowser::config()).ok()?;
    crate::realbrowser::devtools_browser_ws_path(&profile.root, port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::Message;

    /// Mock of Chrome's inspect flow: every plain-HTTP request is an empty
    /// 404; a WebSocket upgrade is accepted and answers CDP browser commands.
    /// Returns (port, number of accepted ws connections).
    async fn mock_inspect_chrome(
        handshake_delay: Duration,
    ) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let conns = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = conns.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut peek = [0u8; 512];
                let n = sock.peek(&mut peek).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&peek[..n]).to_ascii_lowercase();
                if !head.contains("upgrade: websocket") {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    continue;
                }
                if !head.starts_with("get /devtools/browser/mock-id ") {
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    continue;
                }
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(async move {
                    // Chrome holds the handshake until the user approves.
                    tokio::time::sleep(handshake_delay).await;
                    let Ok(mut ws) = tokio_tungstenite::accept_async(sock).await else {
                        return;
                    };
                    while let Some(Ok(Message::Text(t))) = ws.next().await {
                        let req: Value = serde_json::from_str(t.as_str()).unwrap();
                        let result = match req["method"].as_str().unwrap_or("") {
                            "Target.getTargets" => json!({"targetInfos":[
                                {"targetId":"EXT","type":"page","url":"chrome-extension://x/","title":"x","attached":false},
                                {"targetId":"WEB","type":"page","url":"https://example.com/","title":"Ex","attached":false},
                                {"targetId":"SW","type":"service_worker","url":"https://example.com/sw.js","title":"","attached":false}
                            ]}),
                            "Target.attachToTarget" => {
                                json!({"sessionId": format!("S-{}", req["params"]["targetId"].as_str().unwrap_or(""))})
                            }
                            _ => json!({}),
                        };
                        let reply = json!({"id": req["id"], "result": result});
                        let _ = ws.send(Message::text(reply.to_string())).await;
                    }
                });
            }
        });
        (port, conns)
    }

    #[tokio::test]
    async fn falls_back_to_browser_socket_when_http_discovery_is_404() {
        let (port, conns) = mock_inspect_chrome(Duration::ZERO).await;
        let base = format!("127.0.0.1:{port}");
        let (session, client) = attach_session_with(&base, Duration::from_secs(5), || {
            Some("/devtools/browser/mock-id".into())
        })
        .await
        .expect("fallback attach");
        assert!(client.is_some(), "browser client must be kept for tab ops");
        assert_eq!(session.session_id(), Some("S-WEB"), "best page picked");
        assert_eq!(
            conns.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "one socket"
        );
    }

    #[tokio::test]
    async fn without_ws_path_the_http_error_is_reported() {
        let (port, conns) = mock_inspect_chrome(Duration::ZERO).await;
        let base = format!("127.0.0.1:{port}");
        let Err(err) = attach_session_with(&base, Duration::from_secs(5), || None).await else {
            panic!("must fail without a ws path");
        };
        let msg = err.to_string();
        assert!(msg.contains("HTTP 404"), "{msg}");
        assert_eq!(conns.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn slow_approval_times_out_with_hint_unless_deadline_covers_it() {
        let (port, _) = mock_inspect_chrome(Duration::from_millis(300)).await;
        let base = format!("127.0.0.1:{port}");
        let path = || Some("/devtools/browser/mock-id".to_string());
        let Err(err) = attach_session_with(&base, Duration::from_millis(100), path).await else {
            panic!("100ms deadline must time out");
        };
        let msg = err.to_string();
        assert!(
            msg.contains("timed out after 100ms") && msg.contains("Allow remote debugging"),
            "{msg}"
        );
        let (session, _) = attach_session_with(&base, Duration::from_secs(5), path)
            .await
            .expect("deadline longer than the approval delay succeeds");
        assert_eq!(session.session_id(), Some("S-WEB"));
    }
}
