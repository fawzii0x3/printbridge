use crate::config::Settings;
use crate::protocol::{error_codes, AgentMessage, ClientMessage, PROTOCOL_VERSION};
use crate::server::MessageHandler;
use anyhow::{bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, Semaphore};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        handshake::server::{ErrorResponse, Request, Response},
        http::StatusCode,
        protocol::WebSocketConfig,
        Message,
    },
};

/// Simultaneous client connections.
const MAX_CONNECTIONS: usize = 64;
/// Largest single message. Uploads are chunked, so only inline raw data and
/// big batch requests come anywhere near this.
const MAX_MESSAGE_SIZE: usize = 16 * 1024 * 1024;
/// Maximum time allowed for a TCP client to complete the WebSocket handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Minimum auth token length when binding a non-loopback interface.
const MIN_NETWORK_TOKEN_LEN: usize = 16;
/// Rate limit for failed auth handshakes per source IP.
const AUTH_FAILURE_LIMIT: u32 = 20;
const AUTH_FAILURE_WINDOW: Duration = Duration::from_secs(60);

struct AuthRateLimiter {
    failures: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl AuthRateLimiter {
    fn new() -> Self {
        Self {
            failures: Mutex::new(HashMap::new()),
        }
    }

    fn is_limited(&self, ip: IpAddr) -> bool {
        let mut map = self.failures.lock().unwrap();
        if let Some((count, since)) = map.get(&ip) {
            if since.elapsed() > AUTH_FAILURE_WINDOW {
                map.remove(&ip);
                return false;
            }
            return *count >= AUTH_FAILURE_LIMIT;
        }
        false
    }

    fn record_failure(&self, ip: IpAddr) {
        let mut map = self.failures.lock().unwrap();
        let now = Instant::now();
        // Periodically prune expired entries so the map stays bounded.
        if map.len() > 1024 {
            map.retain(|_, (_, since)| since.elapsed() <= AUTH_FAILURE_WINDOW);
        }
        let entry = map.entry(ip).or_insert((0, now));
        if entry.1.elapsed() > AUTH_FAILURE_WINDOW {
            *entry = (1, now);
        } else {
            entry.0 = entry.0.saturating_add(1);
        }
    }

    fn clear(&self, ip: IpAddr) {
        self.failures.lock().unwrap().remove(&ip);
    }
}

/// WebSocket server for handling SDK connections
pub struct WebSocketServer {
    settings: Arc<Settings>,
    handler: Arc<MessageHandler>,
    shutdown_tx: broadcast::Sender<()>,
    next_connection: AtomicU64,
    connections: Arc<Semaphore>,
    auth_limiter: Arc<AuthRateLimiter>,
}

impl WebSocketServer {
    pub fn new(settings: Arc<Settings>, handler: Arc<MessageHandler>) -> Self {
        let (shutdown_tx, _) = broadcast::channel(1);
        Self {
            settings,
            handler,
            shutdown_tx,
            next_connection: AtomicU64::new(1),
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            auth_limiter: Arc::new(AuthRateLimiter::new()),
        }
    }

    /// Bind the listening socket.
    pub async fn bind(&self) -> Result<TcpListener> {
        // Without a strong token, anything that can reach the port can print.
        // That is acceptable on loopback only.
        if !self.settings.is_loopback_only() {
            match self.settings.effective_auth_token() {
                None => bail!(
                    "Refusing to listen on {} without security.authToken; \
                     use 127.0.0.1 or configure a token",
                    self.settings.server.host
                ),
                Some(token) if token.len() < MIN_NETWORK_TOKEN_LEN => bail!(
                    "Refusing to listen on {} with a short security.authToken \
                     (must be at least {} characters)",
                    self.settings.server.host,
                    MIN_NETWORK_TOKEN_LEN
                ),
                Some(_) => {
                    log::warn!(
                        "Listening on non-loopback address {} over plaintext ws://; \
                         put PrintBridge behind a TLS-terminating proxy (wss://) so \
                         tokens and documents are not sent in cleartext",
                        self.settings.server.host
                    );
                }
            }
        }
        let addr = format!("{}:{}", self.settings.server.host, self.settings.server.port);
        let listener = TcpListener::bind(&addr)
            .await
            .with_context(|| format!("Could not listen on {} (is another agent running?)", addr))?;
        log::info!("WebSocket server listening on {}", listener.local_addr()?);
        Ok(listener)
    }

    /// Bind and serve until shut down.
    pub async fn start(&self) -> Result<()> {
        let listener = self.bind().await?;
        self.serve(listener).await
    }

    /// Accept connections until shut down.
    pub async fn serve(&self, listener: TcpListener) -> Result<()> {
        let mut shutdown_rx = self.shutdown_tx.subscribe();

        loop {
            tokio::select! {
                result = listener.accept() => {
                    match result {
                        Ok((stream, addr)) => {
                            let Ok(permit) = self.connections.clone().try_acquire_owned() else {
                                log::warn!("Connection limit reached, dropping {}", addr);
                                continue;
                            };
                            let conn = self.next_connection.fetch_add(1, Ordering::Relaxed);
                            let settings = self.settings.clone();
                            let handler = self.handler.clone();
                            let auth_limiter = self.auth_limiter.clone();
                            let mut shutdown = self.shutdown_tx.subscribe();

                            tokio::spawn(async move {
                                let result = handle_connection(
                                    stream,
                                    addr,
                                    conn,
                                    settings,
                                    &handler,
                                    &auth_limiter,
                                    &mut shutdown,
                                )
                                .await;
                                handler.connection_closed(conn).await;
                                drop(permit);
                                if let Err(e) = result {
                                    log::warn!("Connection {} from {} ended: {}", conn, addr, e);
                                }
                            });
                        }
                        Err(e) => {
                            log::error!("Accept error: {}", e);
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        }
                    }
                }
                _ = shutdown_rx.recv() => {
                    log::info!("WebSocket server shutting down");
                    break;
                }
            }
        }

        Ok(())
    }

    /// Shutdown the server
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(());
    }
}

/// Best effort: the `id` of a message that failed to parse, so the client
/// can still match the error to its request.
fn request_id_of(text: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()?
        .get("id")?
        .as_str()
        .map(str::to_string)
}

fn truncate_for_log(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

async fn handle_connection(
    stream: TcpStream,
    addr: SocketAddr,
    conn: u64,
    settings: Arc<Settings>,
    handler: &MessageHandler,
    auth_limiter: &AuthRateLimiter,
    shutdown: &mut broadcast::Receiver<()>,
) -> Result<()> {
    let mut client_origin: Option<String> = None;

    let config = WebSocketConfig {
        max_message_size: Some(MAX_MESSAGE_SIZE),
        max_frame_size: Some(MAX_MESSAGE_SIZE),
        ..Default::default()
    };

    let peer_ip = addr.ip();
    let callback = |req: &Request, response: Response| {
        // An Origin header that is not valid text is treated as a foreign origin.
        let origin = req
            .headers()
            .get("origin")
            .map(|v| v.to_str().unwrap_or("\u{0}invalid"));
        client_origin = origin.map(str::to_string);

        if settings.effective_auth_token().is_some() && auth_limiter.is_limited(peer_ip) {
            log::warn!(
                "Rate-limited connection from {} (origin: {:?}): HTTP 429",
                addr,
                origin.unwrap_or("none"),
            );
            let mut rejection = ErrorResponse::new(None);
            *rejection.status_mut() = StatusCode::TOO_MANY_REQUESTS;
            return Err(rejection);
        }

        match settings.validate_handshake(origin, req.uri().query()) {
            Ok(()) => {
                auth_limiter.clear(peer_ip);
                Ok(response)
            }
            Err(status) => {
                if status == 401 {
                    auth_limiter.record_failure(peer_ip);
                }
                log::warn!(
                    "Rejected connection from {} (origin: {:?}): HTTP {}",
                    addr,
                    origin.unwrap_or("none"),
                    status
                );
                let mut rejection = ErrorResponse::new(None);
                *rejection.status_mut() =
                    StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN);
                Err(rejection)
            }
        }
    };

    let ws_stream = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        accept_hdr_async_with_config(stream, callback, Some(config)),
    )
    .await
    .map_err(|_| anyhow::anyhow!("WebSocket handshake timed out"))??;

    log::info!(
        "Connection {} established from {} (origin: {:?})",
        conn,
        addr,
        client_origin.as_deref().unwrap_or("none")
    );

    let (mut write, mut read) = ws_stream.split();

    // Replies and pushed job/batch events share one ordered queue.
    let (out, mut outbound) = mpsc::unbounded_channel::<AgentMessage>();
    let _ = out.send(AgentMessage::Welcome {
        version: env!("CARGO_PKG_VERSION").to_string(),
        protocol: PROTOCOL_VERSION,
    });

    loop {
        tokio::select! {
            Some(message) = outbound.recv() => {
                write.send(Message::Text(serde_json::to_string(&message)?)).await?;
            }
            msg = read.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<ClientMessage>(&text) {
                            Ok(client_msg) => handler.handle_message(conn, client_msg, &out).await,
                            Err(e) => {
                                // Escaped and truncated: requests can carry auth headers or newlines.
                                let err_raw = e.to_string();
                                let err_text = truncate_for_log(&err_raw, 256);
                                log::warn!("Invalid message from connection {}: {:?}", conn, err_text);
                                let _ = out.send(AgentMessage::error(
                                    request_id_of(&text).unwrap_or_else(|| "unknown".to_string()),
                                    error_codes::INVALID_REQUEST,
                                    &format!("Invalid message format: {}", err_text),
                                ));
                            }
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {
                        let _ = out.send(AgentMessage::error(
                            "unknown".to_string(),
                            error_codes::INVALID_REQUEST,
                            "Binary messages are not supported",
                        ));
                    }
                    Some(Ok(Message::Ping(data))) => {
                        write.send(Message::Pong(data)).await?;
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
                    Some(Ok(Message::Close(_))) => {
                        // Send the close reply tungstenite queued, so the
                        // client sees a clean close instead of a reset.
                        let _ = write.flush().await;
                        let _ = write.close().await;
                        log::info!("Connection {} closed", conn);
                        break;
                    }
                    None => {
                        log::info!("Connection {} closed", conn);
                        break;
                    }
                    Some(Err(e)) => {
                        return Err(e.into());
                    }
                }
            }
            _ = shutdown.recv() => {
                let _ = write.send(Message::Close(None)).await;
                break;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_request_id_from_invalid_messages() {
        assert_eq!(request_id_of(r#"{"type":"nope","id":"msg_1"}"#).as_deref(), Some("msg_1"));
        assert_eq!(request_id_of(r#"{"type":"print"}"#), None);
        assert_eq!(request_id_of("not json"), None);
    }

    #[test]
    fn truncates_long_log_messages_on_char_boundary() {
        let s = "a".repeat(300);
        assert_eq!(truncate_for_log(&s, 256).len(), 256);
        // Verify serde_json embeds raw newlines in unknown-variant errors
        // (which is why we log with `{:?}`).
        let err = serde_json::from_str::<ClientMessage>(r#"{"type":"bad\nforged","id":"1"}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains('\n'), "expected raw newline in serde error: {:?}", err);
    }
}
