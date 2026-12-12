//! A PrintBridge agent with a fake printer backend.
//!
//! It speaks the real protocol, so you can build against the SDK without a
//! printer, on any platform. Nothing is ever sent to a real device.
//!
//! ```text
//! cargo run --example mock_agent -- [--port 9718] [--allow-http] [--token SECRET]
//! ```
//!
//! Printers: "Mock Laser" (default), "Mock Label", "Mock Broken" (every job
//! fails) and "Mock Flaky" (first attempt per document fails).

use printbridge_agent::config::Settings;
use printbridge_agent::print::MockPrintEngine;
use printbridge_agent::server::{MessageHandler, WebSocketServer};
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let mut settings = Settings::default();
    settings.security.allowed_origins = vec!["*".to_string()];
    settings.printing.temp_directory =
        Some(std::env::temp_dir().join(format!("printbridge-mock-{}", std::process::id())));

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                settings.server.port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .ok_or_else(|| anyhow::anyhow!("--port needs a number"))?;
            }
            "--allow-http" => {
                settings.security.https_only = false;
                settings.security.block_private_hosts = false;
            }
            "--token" => settings.security.auth_token = args.next(),
            other => anyhow::bail!("Unknown argument: {}", other),
        }
    }

    let settings = Arc::new(settings);
    let engine = Arc::new(MockPrintEngine::new());
    let handler = Arc::new(MessageHandler::with_engine(settings.clone(), engine)?);
    let server = WebSocketServer::new(settings, handler);

    let listener = server.bind().await?;
    // Parsed by the SDK's end-to-end test.
    println!("LISTENING {}", listener.local_addr()?.port());
    server.serve(listener).await
}
