//! Attach through the browser WebSocket when HTTP discovery is unavailable.
//!
//! Chrome's `chrome://inspect#remote-debugging` flow (144+) answers every
//! `/json*` request with an empty 404 and publishes the browser endpoint only
//! on line 2 of `DevToolsActivePort`. HTTP stays the first choice; on failure
//! we open ONE browser-level socket (Chrome prompts per connection), attach to
//! the best page as a flat session, and return the socket as the page's
//! `browser_client` so tab operations reuse it.

use std::time::Duration;

use serde_json::json;

use super::client::CdpClient;
use super::discovery::{first_page_target, pick_best_page, TargetInfo};
use super::session::CdpSession;
use crate::error::{BladeError, Result};

/// Chrome holds the ws handshake until the user clicks "Allow".
const APPROVAL_DEADLINE: Duration = Duration::from_secs(60);

/// Session for the best page at `base`, plus the browser-level client when the
/// browser socket was used (`None` for plain HTTP discovery).
pub async fn attach_session(base: &str) -> Result<(CdpSession, Option<CdpClient>)> {
    attach_session_with(base, || lane_ws_path(base)).await
}

async fn attach_session_with(
    base: &str,
    ws_path: impl FnOnce() -> Option<String>,
) -> Result<(CdpSession, Option<CdpClient>)> {
    let http_err = match first_page_target(base).await {
        Ok(target) => {
            let client = CdpClient::connect(target.ws_url()?).await?;
            return Ok((CdpSession::root(client), None));
        }
        Err(e) => e,
    };
    let Some(path) = ws_path() else {
        return Err(http_err);
    };
    match browser_session(&format!("ws://{base}{path}")).await {
        Ok((session, client)) => Ok((session, Some(client))),
        Err(e) => Err(BladeError::Other(format!(
            "{http_err}; browser WebSocket fallback failed: {e}"
        ))),
    }
}

async fn browser_session(ws_url: &str) -> Result<(CdpSession, CdpClient)> {
    let client = CdpClient::connect_with_deadline(ws_url, APPROVAL_DEADLINE).await?;
    let res = client.send("Target.getTargets", None).await?;
    let pages = res["targetInfos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "page")
        .map(|t| TargetInfo {
            id: t["targetId"].as_str().unwrap_or_default().into(),
            kind: "page".into(),
            url: t["url"].as_str().unwrap_or_default().into(),
            title: t["title"].as_str().unwrap_or_default().into(),
            attached: t["attached"].as_bool().unwrap_or(false),
            web_socket_debugger_url: None,
        })
        .collect();
    let target = pick_best_page(pages).ok_or(BladeError::NoTarget)?;
    let res = client
        .send(
            "Target.attachToTarget",
            Some(json!({ "targetId": target.id, "flatten": true })),
        )
        .await?;
    let sid = res["sessionId"]
        .as_str()
        .ok_or_else(|| BladeError::Other("Target.attachToTarget returned no sessionId".into()))?;
    Ok((CdpSession::child(client.clone(), sid), client))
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
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::Message;

    #[tokio::test]
    async fn falls_back_to_browser_socket_when_http_discovery_is_404() {
        // Mock of Chrome's inspect flow: plain HTTP is an empty 404; only a
        // ws upgrade on /devtools/browser/mock-id is served.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        let conns = Arc::new(AtomicUsize::new(0));
        let seen = conns.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut head = [0u8; 512];
                let n = sock.peek(&mut head).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&head[..n]).to_ascii_lowercase();
                if !head.starts_with("get /devtools/browser/mock-id ") {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    continue;
                }
                seen.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
                    while let Some(Ok(Message::Text(t))) = ws.next().await {
                        let req: Value = serde_json::from_str(t.as_str()).unwrap();
                        let result = match req["method"].as_str() {
                            Some("Target.getTargets") => json!({"targetInfos":[
                                {"targetId":"EXT","type":"page","url":"chrome-extension://x/"},
                                {"targetId":"WEB","type":"page","url":"https://example.com/"},
                                {"targetId":"SW","type":"service_worker","url":"https://example.com/sw.js"}
                            ]}),
                            Some("Target.attachToTarget") => {
                                json!({"sessionId": format!("S-{}", req["params"]["targetId"].as_str().unwrap())})
                            }
                            _ => json!({}),
                        };
                        let reply = json!({"id": req["id"], "result": result}).to_string();
                        let _ = ws.send(Message::text(reply)).await;
                    }
                });
            }
        });

        let (session, client) =
            attach_session_with(&base, || Some("/devtools/browser/mock-id".into()))
                .await
                .expect("fallback attach");
        assert!(client.is_some());
        assert_eq!(session.session_id(), Some("S-WEB"));
        assert_eq!(conns.load(Ordering::SeqCst), 1);
    }
}
