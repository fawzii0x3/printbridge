//! End-to-end protocol tests: a real WebSocket client against the real
//! server and handler, with the mock print engine behind them.

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use printbridge_agent::config::Settings;
use printbridge_agent::print::{
    MockPrintEngine, MOCK_BROKEN_PRINTER, MOCK_DEFAULT_PRINTER, MOCK_FLAKY_PRINTER,
    MOCK_LABEL_PRINTER,
};
use printbridge_agent::server::{MessageHandler, WebSocketServer};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const PDF: &[u8] = b"%PDF-1.4 fake invoice";

struct Agent {
    port: u16,
    engine: Arc<MockPrintEngine>,
    cache: PathBuf,
    _dir: tempfile::TempDir,
    _server: Arc<WebSocketServer>,
}

async fn agent_with(engine: MockPrintEngine, tweak: impl FnOnce(&mut Settings)) -> Agent {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let mut settings = Settings::default();
    settings.server.port = 0;
    settings.security.https_only = false;
    settings.security.block_private_hosts = false;
    settings.printing.temp_directory = Some(cache.clone());
    tweak(&mut settings);

    let settings = Arc::new(settings);
    let engine = Arc::new(engine);
    let handler = Arc::new(MessageHandler::with_engine(settings.clone(), engine.clone()).unwrap());
    let server = Arc::new(WebSocketServer::new(settings, handler));
    let listener = server.bind().await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = server.clone();
    tokio::spawn(async move { serving.serve(listener).await });

    Agent {
        port,
        engine,
        cache,
        _dir: dir,
        _server: server,
    }
}

async fn agent() -> Agent {
    agent_with(MockPrintEngine::new(), |_| {}).await
}

struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u32,
}

impl Client {
    async fn connect(agent: &Agent) -> Client {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}", agent.port))
            .await
            .unwrap();
        let mut client = Client { ws, next_id: 0 };
        let welcome = client.recv().await;
        assert_eq!(welcome["type"], "welcome");
        assert_eq!(welcome["protocol"], 2);
        client
    }

    async fn send(&mut self, mut message: Value) -> String {
        self.next_id += 1;
        let id = format!("req_{}", self.next_id);
        message["id"] = json!(id);
        self.ws.send(Message::Text(message.to_string())).await.unwrap();
        id
    }

    async fn recv(&mut self) -> Value {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(10), self.ws.next())
                .await
                .expect("timed out waiting for the agent")
                .expect("connection closed")
                .unwrap();
            if let Message::Text(text) = message {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }

    /// Next message of the given type; anything else in between is a bug.
    async fn expect(&mut self, kind: &str) -> Value {
        let message = self.recv().await;
        assert_eq!(message["type"], kind, "unexpected message: {}", message);
        message
    }

    async fn expect_error(&mut self, id: &str, code: &str) -> Value {
        let message = self.expect("error").await;
        assert_eq!(message["id"], id);
        assert_eq!(message["code"], code, "{}", message);
        message
    }

    async fn upload(&mut self, upload_id: &str, filename: &str, bytes: &[u8]) {
        self.send(json!({"type": "uploadStart", "uploadId": upload_id, "filename": filename, "totalSize": bytes.len()}))
            .await;
        self.expect("uploadProgress").await;
        for (index, chunk) in bytes.chunks(8).enumerate() {
            let id = self
                .send(json!({"type": "uploadChunk", "uploadId": upload_id, "chunkIndex": index, "data": b64(chunk)}))
                .await;
            let progress = self.expect("uploadProgress").await;
            assert_eq!(progress["id"], id);
        }
    }
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Tiny HTTP server: `/ok.pdf` and `/doc` serve a PDF, `/slow.pdf` takes a
/// while, everything else is a 404. Returns the base URL.
async fn http_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let path = target.split('?').next().unwrap_or("/").to_string();
                let authorized = request.to_ascii_lowercase().contains("authorization: bearer t0ken");

                let (status, content_type, body): (&str, &str, &[u8]) = match path.as_str() {
                    "/ok.pdf" => ("200 OK", "application/octet-stream", PDF),
                    "/doc" => ("200 OK", "application/pdf", PDF),
                    "/private.pdf" if authorized => ("200 OK", "application/pdf", PDF),
                    "/private.pdf" => ("401 Unauthorized", "text/plain", b"no"),
                    "/slow.pdf" => {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        ("200 OK", "application/pdf", PDF)
                    }
                    "/page.html" => ("200 OK", "text/html", b"<html></html>"),
                    _ => ("404 Not Found", "text/plain", b"missing"),
                };
                let head = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    status,
                    content_type,
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(body).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("http://{}", addr)
}

fn cache_files(agent: &Agent) -> usize {
    std::fs::read_dir(&agent.cache).map(|d| d.count()).unwrap_or(0)
}

#[tokio::test]
async fn status_and_printers() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;

    let id = c.send(json!({"type": "getPrinters"})).await;
    let printers = c.expect("printers").await;
    assert_eq!(printers["id"], id);
    assert_eq!(printers["printers"][0]["name"], MOCK_DEFAULT_PRINTER);
    assert_eq!(printers["printers"][0]["isDefault"], true);

    c.send(json!({"type": "getStatus"})).await;
    let status = c.expect("status").await;
    assert_eq!(status["status"]["printerCount"], 4);
    assert_eq!(status["status"]["queueLength"], 0);

    let id = c.send(json!({"type": "ping"})).await;
    assert_eq!(c.expect("pong").await["id"], id);
}

#[tokio::test]
async fn url_job_pushes_every_status_and_cleans_up() {
    let agent = agent().await;
    let base = http_server().await;
    let mut c = Client::connect(&agent).await;

    // No file extension in the URL and no printer: both get resolved.
    let id = c
        .send(json!({"type": "print", "request": {"url": format!("{}/doc?sig=abc", base), "options": {"copies": 2}}}))
        .await;

    let accepted = c.expect("jobAccepted").await;
    assert_eq!(accepted["id"], id);
    assert_eq!(accepted["job"]["status"], "pending");
    assert_eq!(accepted["job"]["printer"], MOCK_DEFAULT_PRINTER);
    let job_id = accepted["job"]["id"].as_str().unwrap().to_string();

    assert_eq!(c.expect("jobStatus").await["job"]["status"], "downloading");
    assert_eq!(c.expect("jobStatus").await["job"]["status"], "printing");
    let done = c.expect("jobCompleted").await;
    assert_eq!(done["id"], id);
    assert_eq!(done["job"]["id"], job_id);
    assert_eq!(done["job"]["status"], "completed");
    assert_eq!(done["job"]["contentType"], "application/pdf");

    let printed = agent.engine.printed();
    assert_eq!(printed.len(), 1);
    assert_eq!(printed[0].bytes, PDF);
    assert_eq!(printed[0].copies, 2);
    assert!(!printed[0].raw);
    assert_eq!(cache_files(&agent), 0, "downloaded file is removed after printing");
}

#[tokio::test]
async fn request_headers_are_forwarded_and_failures_are_reported() {
    let agent = agent().await;
    let base = http_server().await;
    let mut c = Client::connect(&agent).await;

    c.send(json!({"type": "print", "request": {"url": format!("{}/private.pdf", base), "headers": {"Authorization": "Bearer t0ken"}}}))
        .await;
    c.expect("jobAccepted").await;
    c.expect("jobStatus").await;
    c.expect("jobStatus").await;
    c.expect("jobCompleted").await;

    let id = c.send(json!({"type": "print", "request": {"url": format!("{}/private.pdf", base)}})).await;
    c.expect("jobAccepted").await;
    c.expect("jobStatus").await;
    let failed = c.expect("jobFailed").await;
    assert_eq!(failed["id"], id);
    assert_eq!(failed["job"]["status"], "failed");
    assert!(failed["error"].as_str().unwrap().contains("401"));

    // A document that is not printable fails instead of reaching the printer.
    c.send(json!({"type": "print", "request": {"url": format!("{}/page.html", base)}})).await;
    c.expect("jobAccepted").await;
    c.expect("jobStatus").await;
    let failed = c.expect("jobFailed").await;
    assert!(failed["error"].as_str().unwrap().contains("UNSUPPORTED_FORMAT"));

    // Printer failure.
    c.send(json!({"type": "print", "request": {"url": format!("{}/ok.pdf", base), "printer": MOCK_BROKEN_PRINTER}}))
        .await;
    c.expect("jobAccepted").await;
    c.expect("jobStatus").await;
    c.expect("jobStatus").await;
    let failed = c.expect("jobFailed").await;
    assert!(failed["error"].as_str().unwrap().contains("out of paper"));

    assert_eq!(agent.engine.printed().len(), 1);
    assert_eq!(cache_files(&agent), 0, "failed jobs leave nothing in the cache");
}

#[tokio::test]
async fn invalid_requests_are_rejected_with_their_id() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;

    for url in ["file:///etc/passwd", "FILE:///C:/Windows/win.ini", "ftp://example.com/a.pdf"] {
        let id = c.send(json!({"type": "print", "request": {"url": url}})).await;
        c.expect_error(&id, "INVALID_REQUEST").await;
    }

    let id = c.send(json!({"type": "print", "request": {}})).await;
    c.expect_error(&id, "INVALID_REQUEST").await;

    let id = c
        .send(json!({"type": "print", "request": {"url": "http://127.0.0.1:1/a.pdf", "data": "AAAA"}}))
        .await;
    c.expect_error(&id, "INVALID_REQUEST").await;

    let id = c
        .send(json!({"type": "print", "request": {"url": "http://127.0.0.1:1/a.pdf", "printer": "No Such Printer"}}))
        .await;
    c.expect_error(&id, "PRINTER_NOT_FOUND").await;

    let id = c
        .send(json!({"type": "print", "request": {"url": "http://127.0.0.1:1/a.pdf", "options": {"copies": 0}}}))
        .await;
    c.expect_error(&id, "INVALID_REQUEST").await;

    // Unknown message type: the error still carries the request id.
    let id = c.send(json!({"type": "selfDestruct"})).await;
    c.expect_error(&id, "INVALID_REQUEST").await;

    let id = c.send(json!({"type": "cancelJob", "jobId": "nope"})).await;
    c.expect_error(&id, "JOB_NOT_FOUND").await;
    let id = c.send(json!({"type": "cancelBatch", "batchId": "nope"})).await;
    c.expect_error(&id, "BATCH_NOT_FOUND").await;

    assert!(agent.engine.printed().is_empty());
}

#[tokio::test]
async fn https_only_is_enforced_by_default() {
    let agent = agent_with(MockPrintEngine::new(), |s| s.security.https_only = true).await;
    let mut c = Client::connect(&agent).await;
    let id = c.send(json!({"type": "print", "request": {"url": "http://example.com/a.pdf"}})).await;
    c.expect_error(&id, "INVALID_REQUEST").await;
}

#[tokio::test]
async fn raw_printing_uses_inline_data() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;
    let zpl = b"^XA^FO50,50^FDHello^FS^XZ";

    let id = c
        .send(json!({"type": "printRaw", "request": {"data": b64(zpl), "printer": MOCK_LABEL_PRINTER, "contentType": "application/x-zpl"}}))
        .await;
    assert_eq!(c.expect("jobAccepted").await["id"], id);
    assert_eq!(c.expect("jobStatus").await["job"]["status"], "printing");
    c.expect("jobCompleted").await;

    let printed = agent.engine.printed();
    assert_eq!(printed[0].bytes, zpl);
    assert!(printed[0].raw);
    assert_eq!(printed[0].printer, MOCK_LABEL_PRINTER);

    let id = c.send(json!({"type": "printRaw", "request": {"data": "%%%not-base64", "printer": MOCK_LABEL_PRINTER}})).await;
    c.expect_error(&id, "INVALID_REQUEST").await;

    // Inline data is not accepted for rendered documents.
    let id = c.send(json!({"type": "print", "request": {"data": b64(PDF)}})).await;
    c.expect_error(&id, "INVALID_REQUEST").await;
}

#[tokio::test]
async fn blob_upload_then_print() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;

    c.upload("up1", "../../invoice.pdf", PDF).await;
    assert_eq!(cache_files(&agent), 1);

    let id = c.send(json!({"type": "uploadComplete", "uploadId": "up1", "request": {}})).await;
    assert_eq!(c.expect("jobAccepted").await["id"], id);
    assert_eq!(c.expect("jobStatus").await["job"]["status"], "printing");
    assert_eq!(c.expect("jobCompleted").await["job"]["contentType"], "application/pdf");

    assert_eq!(agent.engine.printed()[0].bytes, PDF);
    assert_eq!(cache_files(&agent), 0, "uploaded file is removed after printing");

    // The upload is consumed: it cannot be printed twice.
    let id = c.send(json!({"type": "print", "request": {"uploadId": "up1"}})).await;
    c.expect_error(&id, "UPLOAD_FAILED").await;

    // Hostile upload IDs never touch the disk.
    let id = c
        .send(json!({"type": "uploadStart", "uploadId": "../../x", "filename": "a.pdf", "totalSize": 4}))
        .await;
    c.expect_error(&id, "UPLOAD_FAILED").await;

    // An incomplete upload cannot be printed.
    c.send(json!({"type": "uploadStart", "uploadId": "up2", "filename": "a.pdf", "totalSize": 100})).await;
    c.expect("uploadProgress").await;
    let id = c.send(json!({"type": "print", "request": {"uploadId": "up2"}})).await;
    c.expect_error(&id, "UPLOAD_FAILED").await;
}

#[tokio::test]
async fn unfinished_uploads_are_removed_when_the_client_disconnects() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;
    c.send(json!({"type": "uploadStart", "uploadId": "up1", "filename": "a.pdf", "totalSize": 100})).await;
    c.expect("uploadProgress").await;
    assert_eq!(cache_files(&agent), 1);

    drop(c);
    for _ in 0..50 {
        if cache_files(&agent) == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("upload file was not cleaned up");
}

#[tokio::test]
async fn batch_reports_progress_and_completion() {
    let agent = agent().await;
    let base = http_server().await;
    let mut c = Client::connect(&agent).await;

    let id = c
        .send(json!({"type": "printBatch", "request": {
            "id": "batch_a",
            "onError": "continue",
            "jobs": [
                {"url": format!("{}/ok.pdf", base)},
                {"url": format!("{}/missing.pdf", base)},
                {"url": format!("{}/doc", base), "printer": "No Such Printer"},
                {"url": format!("{}/doc", base)},
            ],
        }}))
        .await;

    let accepted = c.expect("batchAccepted").await;
    assert_eq!(accepted["id"], id);
    assert_eq!(accepted["total"], 4);

    let mut seen = Vec::new();
    for _ in 0..4 {
        let progress = c.expect("batchProgress").await;
        assert_eq!(progress["progress"]["batchId"], "batch_a");
        seen.push((
            progress["progress"]["completed"].as_u64().unwrap(),
            progress["progress"]["failed"].as_u64().unwrap(),
        ));
    }
    assert_eq!(seen, vec![(1, 0), (1, 1), (1, 2), (2, 2)]);

    let done = c.expect("batchCompleted").await;
    assert_eq!(done["id"], id);
    let result = &done["result"];
    assert_eq!(result["completed"], 2);
    assert_eq!(result["failed"], 2);
    assert_eq!(result["cancelled"], 0);
    assert_eq!(result["jobs"].as_array().unwrap().len(), 4);
    assert_eq!(result["jobs"][1]["status"], "failed");
    assert!(result["jobs"][2]["error"].as_str().unwrap().contains("Printer not found"));
    assert_eq!(agent.engine.printed().len(), 2);
    assert_eq!(cache_files(&agent), 0);

    // The batch ID is free again once the batch has finished.
    c.send(json!({"type": "printBatch", "request": {"id": "batch_a", "jobs": [{"url": format!("{}/doc", base)}]}}))
        .await;
    c.expect("batchAccepted").await;
    c.expect("batchProgress").await;
    c.expect("batchCompleted").await;
}

#[tokio::test]
async fn batch_stop_mode_cancels_the_rest() {
    let agent = agent().await;
    let base = http_server().await;
    let mut c = Client::connect(&agent).await;

    c.send(json!({"type": "printBatch", "request": {
        "id": "b",
        "jobs": [
            {"url": format!("{}/ok.pdf", base)},
            {"url": format!("{}/missing.pdf", base)},
            {"url": format!("{}/ok.pdf", base)},
            {"url": format!("{}/ok.pdf", base)},
        ],
    }}))
    .await;
    c.expect("batchAccepted").await;
    c.expect("batchProgress").await;
    c.expect("batchProgress").await;
    let result = c.expect("batchCompleted").await["result"].clone();
    assert_eq!(result["completed"], 1);
    assert_eq!(result["failed"], 1);
    assert_eq!(result["cancelled"], 2);
    assert_eq!(result["total"], 4);
    assert_eq!(result["jobs"][3]["status"], "cancelled");
    assert_eq!(agent.engine.printed().len(), 1);
}

#[tokio::test]
async fn batch_retry_mode_retries_the_same_job() {
    let agent = agent().await;
    let base = http_server().await;
    let mut c = Client::connect(&agent).await;

    c.send(json!({"type": "printBatch", "request": {
        "id": "b",
        "onError": "retry",
        "maxRetries": 2,
        "retryDelay": 10,
        "jobs": [
            {"url": format!("{}/ok.pdf", base), "printer": MOCK_FLAKY_PRINTER},
            {"url": format!("{}/ok.pdf", base), "printer": MOCK_BROKEN_PRINTER},
        ],
    }}))
    .await;
    c.expect("batchAccepted").await;
    let first = c.expect("batchProgress").await;
    assert_eq!(first["progress"]["completed"], 1);
    assert_eq!(first["progress"]["currentJob"]["status"], "completed");
    let second = c.expect("batchProgress").await;
    assert_eq!(second["progress"]["failed"], 1);
    let result = c.expect("batchCompleted").await["result"].clone();
    assert_eq!(result["completed"], 1);
    assert_eq!(result["failed"], 1);
    assert_eq!(agent.engine.printed().len(), 1);
    // Flaky: 1 failure + 1 success. Broken: the first try + 2 retries.
    assert_eq!(agent.engine.attempts(), 2 + 3);

    // maxRetries: 0 means no retry at all.
    c.send(json!({"type": "printBatch", "request": {
        "id": "c", "onError": "retry", "maxRetries": 0, "retryDelay": 10,
        "jobs": [{"url": format!("{}/doc", base), "printer": MOCK_BROKEN_PRINTER}],
    }}))
    .await;
    c.expect("batchAccepted").await;
    c.expect("batchProgress").await;
    assert_eq!(c.expect("batchCompleted").await["result"]["failed"], 1);
    assert_eq!(agent.engine.attempts(), 5 + 1);
}

#[tokio::test]
async fn invalid_batches_are_rejected_before_anything_prints() {
    let agent = agent().await;
    let base = http_server().await;
    let mut c = Client::connect(&agent).await;

    let id = c.send(json!({"type": "printBatch", "request": {"id": "b", "jobs": []}})).await;
    c.expect_error(&id, "INVALID_REQUEST").await;

    let id = c
        .send(json!({"type": "printBatch", "request": {"id": "b", "jobs": [
            {"url": format!("{}/ok.pdf", base)},
            {"url": "file:///etc/passwd"},
        ]}}))
        .await;
    let error = c.expect_error(&id, "INVALID_REQUEST").await;
    assert!(error["message"].as_str().unwrap().contains("jobs[1]"));
    assert!(agent.engine.printed().is_empty());
}

#[tokio::test]
async fn batch_can_be_cancelled() {
    let agent = agent_with(MockPrintEngine::with_delay(Duration::from_millis(150)), |_| {}).await;
    let base = http_server().await;
    let mut c = Client::connect(&agent).await;

    let jobs: Vec<Value> = (0..5).map(|_| json!({"url": format!("{}/ok.pdf", base)})).collect();
    c.send(json!({"type": "printBatch", "request": {"id": "b", "jobs": jobs}})).await;
    c.expect("batchAccepted").await;

    let cancel_id = c.send(json!({"type": "cancelBatch", "batchId": "b"})).await;
    let mut acknowledged = false;
    let result = loop {
        let message = c.recv().await;
        match message["type"].as_str().unwrap() {
            "ok" => {
                assert_eq!(message["id"], cancel_id);
                acknowledged = true;
            }
            "batchProgress" => {}
            "batchCompleted" => break message["result"].clone(),
            other => panic!("unexpected {}", other),
        }
    };
    assert!(acknowledged);
    assert_eq!(result["total"], 5);
    assert!(result["cancelled"].as_u64().unwrap() >= 3, "{}", result);
    assert_eq!(
        result["completed"].as_u64().unwrap() + result["cancelled"].as_u64().unwrap(),
        5
    );
    assert_eq!(agent.engine.printed().len() as u64, result["completed"].as_u64().unwrap());
}

#[tokio::test]
async fn job_can_be_cancelled_while_downloading_but_only_by_its_owner() {
    let agent = agent().await;
    let base = http_server().await;
    let mut owner = Client::connect(&agent).await;
    let mut other = Client::connect(&agent).await;

    owner.send(json!({"type": "print", "request": {"url": format!("{}/slow.pdf", base)}})).await;
    let job_id = owner.expect("jobAccepted").await["job"]["id"].as_str().unwrap().to_string();
    assert_eq!(owner.expect("jobStatus").await["job"]["status"], "downloading");

    let id = other.send(json!({"type": "cancelJob", "jobId": job_id})).await;
    other.expect_error(&id, "JOB_NOT_FOUND").await;

    let id = owner.send(json!({"type": "cancelJob", "jobId": job_id})).await;
    let cancelled = owner.expect("jobStatus").await;
    assert_eq!(cancelled["id"], id);
    assert_eq!(cancelled["job"]["status"], "cancelled");

    // The download finishes in the background; nothing is printed and no
    // further event arrives for the job.
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(agent.engine.printed().is_empty());
    assert_eq!(cache_files(&agent), 0);
    let id = owner.send(json!({"type": "ping"})).await;
    assert_eq!(owner.expect("pong").await["id"], id);

    let id = owner.send(json!({"type": "cancelJob", "jobId": job_id})).await;
    owner.expect_error(&id, "NOT_CANCELLABLE").await;
}

async fn handshake(agent: &Agent, origin: Option<&str>, query: &str) -> Result<(), u16> {
    let mut request = format!("ws://127.0.0.1:{}/{}", agent.port, query)
        .into_client_request()
        .unwrap();
    if let Some(origin) = origin {
        request.headers_mut().insert("origin", origin.parse().unwrap());
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok(_) => Ok(()),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => Err(response.status().as_u16()),
        Err(e) => panic!("unexpected handshake error: {}", e),
    }
}

#[tokio::test]
async fn foreign_origins_are_rejected_by_default() {
    let agent = agent().await;
    assert_eq!(handshake(&agent, Some("http://localhost:5173"), "").await, Ok(()));
    assert_eq!(handshake(&agent, None, "").await, Ok(()));
    assert_eq!(handshake(&agent, Some("https://evil.example"), "").await, Err(403));
    assert_eq!(handshake(&agent, Some("null"), "").await, Err(403));
}

#[tokio::test]
async fn auth_token_is_required_when_configured() {
    let agent = agent_with(MockPrintEngine::new(), |s| {
        s.security.auth_token = Some("s3cret/+ token".into());
    })
    .await;
    assert_eq!(handshake(&agent, None, "").await, Err(401));
    assert_eq!(handshake(&agent, None, "?token=wrong").await, Err(401));
    assert_eq!(handshake(&agent, None, "?token=s3cret%2F%2B%20token").await, Ok(()));
}

#[tokio::test]
async fn refuses_to_listen_publicly_without_a_token() {
    let settings = {
        let mut s = Settings::default();
        s.server.host = "0.0.0.0".into();
        s.server.port = 0;
        s.printing.temp_directory = Some(std::env::temp_dir().join("printbridge-test-unused"));
        Arc::new(s)
    };
    let handler = Arc::new(
        MessageHandler::with_engine(settings.clone(), Arc::new(MockPrintEngine::new())).unwrap(),
    );
    let server = WebSocketServer::new(settings, handler);
    assert!(server.bind().await.is_err());
}

#[tokio::test]
async fn upload_type_comes_from_the_request_or_the_content() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;

    // No usable file name or blob type: the print request declares the type.
    c.upload("typed", "upload", b"not sniffable as pdf").await;
    c.send(json!({"type": "print", "request": {"uploadId": "typed", "contentType": "application/pdf"}})).await;
    c.expect("jobAccepted").await;
    c.expect("jobStatus").await;
    assert_eq!(c.expect("jobCompleted").await["job"]["contentType"], "application/pdf");

    // Nothing declared at all: the content is sniffed.
    c.upload("sniffed", "upload", PDF).await;
    c.send(json!({"type": "print", "request": {"uploadId": "sniffed"}})).await;
    c.expect("jobAccepted").await;
    c.expect("jobStatus").await;
    assert_eq!(c.expect("jobCompleted").await["job"]["contentType"], "application/pdf");

    // Unknown content with no declared type fails cleanly.
    c.upload("mystery", "upload", b"?????").await;
    c.send(json!({"type": "print", "request": {"uploadId": "mystery"}})).await;
    c.expect("jobAccepted").await;
    let failed = c.expect("jobFailed").await;
    assert!(failed["error"].as_str().unwrap().contains("UNSUPPORTED_FORMAT"));

    assert_eq!(agent.engine.printed().len(), 2);
    assert_eq!(cache_files(&agent), 0);
}

#[tokio::test]
async fn batch_of_many_uploaded_documents() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;

    let mut jobs = Vec::new();
    for i in 0..12 {
        let id = format!("doc{}", i);
        c.upload(&id, "invoice.pdf", PDF).await;
        jobs.push(json!({"uploadId": id}));
    }
    c.send(json!({"type": "printBatch", "request": {"id": "b", "jobs": jobs}})).await;
    assert_eq!(c.expect("batchAccepted").await["total"], 12);
    for _ in 0..12 {
        c.expect("batchProgress").await;
    }
    assert_eq!(c.expect("batchCompleted").await["result"]["completed"], 12);
    assert_eq!(agent.engine.printed().len(), 12);
    assert_eq!(cache_files(&agent), 0);

    // A batch naming an upload that does not exist is rejected as a whole,
    // and the uploads it did claim are cleaned up.
    c.upload("real", "invoice.pdf", PDF).await;
    let id = c
        .send(json!({"type": "printBatch", "request": {"id": "c", "jobs": [{"uploadId": "real"}, {"uploadId": "ghost"}]}}))
        .await;
    let error = c.expect_error(&id, "UPLOAD_FAILED").await;
    assert!(error["message"].as_str().unwrap().contains("jobs[1]"));
    assert_eq!(cache_files(&agent), 0);
    assert_eq!(agent.engine.printed().len(), 12);
}

#[tokio::test]
async fn accepted_batch_of_uploads_survives_a_disconnect() {
    let agent = agent_with(MockPrintEngine::with_delay(Duration::from_millis(100)), |_| {}).await;
    let mut c = Client::connect(&agent).await;

    let mut jobs = Vec::new();
    for i in 0..4 {
        let id = format!("doc{}", i);
        c.upload(&id, "invoice.pdf", PDF).await;
        jobs.push(json!({"uploadId": id}));
    }
    c.send(json!({"type": "printBatch", "request": {"id": "b", "jobs": jobs}})).await;
    c.expect("batchAccepted").await;
    drop(c);

    for _ in 0..100 {
        if agent.engine.printed().len() == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(agent.engine.printed().len(), 4, "every accepted document still prints");
    for _ in 0..50 {
        if cache_files(&agent) == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("cache was not cleaned up");
}

// ---------------------------------------------------------------------------
// Security
// ---------------------------------------------------------------------------

#[tokio::test]
async fn jobs_cannot_reach_internal_addresses_unless_allowed() {
    let agent = agent_with(MockPrintEngine::new(), |s| s.security.block_private_hosts = true).await;
    let base = http_server().await; // listens on 127.0.0.1
    let mut c = Client::connect(&agent).await;

    for url in [format!("{}/ok.pdf", base), "http://169.254.169.254/latest/meta-data".to_string()] {
        let id = c.send(json!({"type": "print", "request": {"url": url}})).await;
        c.expect("jobAccepted").await;
        c.expect("jobStatus").await;
        let failed = c.expect("jobFailed").await;
        assert_eq!(failed["id"], id);
        assert!(failed["error"].as_str().unwrap().contains("Internal address"), "{}", failed);
    }
    assert!(agent.engine.printed().is_empty());
}

#[tokio::test]
async fn uploads_of_one_connection_cannot_be_printed_by_another() {
    let agent = agent().await;
    let mut victim = Client::connect(&agent).await;
    let mut attacker = Client::connect(&agent).await;

    victim.upload("private", "secret.pdf", PDF).await;
    let id = attacker.send(json!({"type": "print", "request": {"uploadId": "private"}})).await;
    attacker.expect_error(&id, "UPLOAD_FAILED").await;
    assert!(agent.engine.printed().is_empty());

    // The owner can still print it.
    victim.send(json!({"type": "print", "request": {"uploadId": "private"}})).await;
    victim.expect("jobAccepted").await;
}

#[tokio::test]
async fn hostile_upload_ids_and_names_are_contained() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;

    for bad in ["../../etc/passwd", "a/b", "", "x y", &"a".repeat(65)] {
        let id = c
            .send(json!({"type": "uploadStart", "uploadId": bad, "filename": "a.pdf", "totalSize": 4}))
            .await;
        c.expect_error(&id, "UPLOAD_FAILED").await;
    }

    // A hostile file name is only ever used to guess the type.
    c.upload("ok", "../../../../tmp/evil.pdf", PDF).await;
    c.send(json!({"type": "print", "request": {"uploadId": "ok"}})).await;
    c.expect("jobAccepted").await;
    c.expect("jobStatus").await;
    c.expect("jobCompleted").await;
    let evil = std::path::Path::new("/tmp/evil.pdf");
    assert!(!evil.exists());
    assert_eq!(cache_files(&agent), 0);
}

#[tokio::test]
async fn oversized_uploads_are_refused() {
    let agent = agent_with(MockPrintEngine::new(), |s| s.security.max_upload_size = 16).await;
    let mut c = Client::connect(&agent).await;
    let id = c
        .send(json!({"type": "uploadStart", "uploadId": "big", "filename": "a.pdf", "totalSize": 17}))
        .await;
    c.expect_error(&id, "UPLOAD_FAILED").await;
    assert_eq!(cache_files(&agent), 0);
}

#[tokio::test]
async fn garbage_input_never_crashes_the_connection() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;

    for junk in [
        "not json at all",
        "{}",
        r#"{"type":"print","id":"j1"}"#,
        r#"{"type":"print","id":"j2","request":{"url":"https://x.example/a.pdf","options":{"copies":-1}}}"#,
        r#"{"type":"print","id":"j3","request":{"url":"file:///etc/passwd"}}"#,
        r#"{"type":"print","id":"j4","request":{"url":"https://x.example/a.pdf","data":"AAAA"}}"#,
        r#"{"type":"print","id":"j5","request":{"url":"https://x.example/a.pdf","options":{"paperSize":"A4 -o raw"}}}"#,
    ] {
        c.ws.send(Message::Text(junk.to_string())).await.unwrap();
        c.expect("error").await;
    }
    let id = c.send(json!({"type": "ping"})).await;
    assert_eq!(c.expect("pong").await["id"], id);
    assert!(agent.engine.printed().is_empty());
}

#[tokio::test]
async fn oversized_messages_close_the_connection() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;
    let huge = "A".repeat(17 * 1024 * 1024);
    let _ = c
        .ws
        .send(Message::Text(json!({"type": "ping", "id": "x", "pad": huge}).to_string()))
        .await;
    // The agent drops the connection instead of buffering the message.
    let outcome = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match c.ws.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return true,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await;
    assert_eq!(outcome, Ok(true));

    // The server keeps serving others.
    let mut other = Client::connect(&agent).await;
    let id = other.send(json!({"type": "ping"})).await;
    assert_eq!(other.expect("pong").await["id"], id);
}

#[tokio::test]
async fn jobs_in_a_batch_are_validated_for_security_too() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;
    let id = c
        .send(json!({"type": "printBatch", "request": {"id": "b1", "jobs": [
            {"url": "https://ok.example/a.pdf"},
            {"url": "file:///etc/passwd"}
        ]}}))
        .await;
    let error = c.expect_error(&id, "INVALID_REQUEST").await;
    assert!(error["message"].as_str().unwrap().contains("jobs[1]"));
    assert!(agent.engine.printed().is_empty());
}

#[tokio::test]
async fn untrusted_raw_extension_cannot_switch_normal_print_to_raw() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;

    c.upload("zpl_upload", "malicious.zpl", b"^XA^FO50,50^FDHi^FS^XZ").await;
    c.send(json!({"type": "print", "request": {"uploadId": "zpl_upload"}})).await;
    c.expect("jobAccepted").await;
    let failed = c.expect("jobFailed").await;
    assert!(failed["error"].as_str().unwrap().contains("UNSUPPORTED_FORMAT"));
    assert!(agent.engine.printed().is_empty());
}

#[tokio::test]
async fn refuses_to_listen_publicly_with_blank_or_short_token() {
    for token in ["", "   ", "too-short"] {
        let mut s = Settings::default();
        s.server.host = "0.0.0.0".into();
        s.server.port = 0;
        s.security.auth_token = Some(token.into());
        s.printing.temp_directory = Some(std::env::temp_dir().join("printbridge-test-unused"));
        let settings = Arc::new(s);
        let handler = Arc::new(
            MessageHandler::with_engine(settings.clone(), Arc::new(MockPrintEngine::new())).unwrap(),
        );
        let server = WebSocketServer::new(settings, handler);
        assert!(server.bind().await.is_err(), "token {:?} should be refused", token);
    }
}

#[tokio::test]
async fn rate_limits_repeated_failed_auth_handshakes() {
    let agent = agent_with(MockPrintEngine::new(), |s| {
        s.security.auth_token = Some("a-very-strong-secret-token-1234".into());
    })
    .await;
    for _ in 0..20 {
        assert_eq!(handshake(&agent, None, "?token=wrong").await, Err(401));
    }
    assert_eq!(handshake(&agent, None, "?token=wrong").await, Err(429));
}

#[tokio::test]
async fn rejects_control_chars_in_batch_id_and_oversized_urls() {
    let agent = agent().await;
    let mut c = Client::connect(&agent).await;

    let id = c
        .send(json!({"type": "printBatch", "request": {"id": "bad\nline", "jobs": [{"url": "https://example.com/a.pdf"}]}}))
        .await;
    c.expect_error(&id, "INVALID_REQUEST").await;

    let huge_url = format!("https://{}.local/a.pdf", "a".repeat(9000));
    let id = c
        .send(json!({"type": "print", "request": {"url": huge_url}}))
        .await;
    c.expect_error(&id, "INVALID_REQUEST").await;
}
