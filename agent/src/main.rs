#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use printbridge_agent::config::Settings;
use printbridge_agent::server::{MessageHandler, WebSocketServer};
use std::sync::Arc;
use tauri::{
    CustomMenuItem, Manager, SystemTray, SystemTrayEvent, SystemTrayMenu, SystemTrayMenuItem,
    WindowEvent,
};

fn main() {
    // Settings come first so the configured log level applies. RUST_LOG
    // still overrides it.
    let loaded = Settings::load();
    let level = loaded
        .as_ref()
        .map(|s| s.logging.level.clone())
        .unwrap_or_else(|_| "info".to_string());
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(level))
        .format_timestamp_millis()
        .init();

    log::info!("PrintBridge Agent v{} starting...", env!("CARGO_PKG_VERSION"));

    let settings = match loaded {
        Ok(s) => Arc::new(s),
        Err(e) => {
            log::error!("Failed to load settings: {}", e);
            eprintln!("Failed to load settings: {}", e);
            std::process::exit(1);
        }
    };

    // Create system tray menu
    let tray_menu = create_tray_menu();
    let system_tray = SystemTray::new().with_menu(tray_menu);

    // Build Tauri application
    tauri::Builder::default()
        .system_tray(system_tray)
        .on_system_tray_event(handle_tray_event)
        .on_window_event(|event| {
            // Hide window instead of closing
            if let WindowEvent::CloseRequested { api, .. } = event.event() {
                let _ = event.window().hide();
                api.prevent_close();
            }
        })
        .setup(move |app| {
            let settings = settings.clone();
            let app_handle = app.handle();

            // Start WebSocket server in background
            tauri::async_runtime::spawn(async move {
                if let Err(e) = start_server(settings).await {
                    log::error!("WebSocket server error: {}", e);

                    // Notify user of error
                    if let Some(window) = app_handle.get_window("main") {
                        let _ = window.emit("server-error", e.to_string());
                    }
                }
            });

            // Hide the main window by default (runs in tray)
            if let Some(window) = app.get_window("main") {
                let _ = window.hide();
            }

            log::info!("PrintBridge Agent started successfully");
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("Error running PrintBridge");
}

fn create_tray_menu() -> SystemTrayMenu {
    SystemTrayMenu::new()
        .add_item(CustomMenuItem::new("status", "Status: Running").disabled())
        .add_native_item(SystemTrayMenuItem::Separator)
        .add_item(CustomMenuItem::new("settings", "Settings"))
        .add_item(CustomMenuItem::new("logs", "View Logs"))
        .add_native_item(SystemTrayMenuItem::Separator)
        .add_item(CustomMenuItem::new("about", "About PrintBridge"))
        .add_item(CustomMenuItem::new("quit", "Quit"))
}

fn handle_tray_event(app: &tauri::AppHandle, event: SystemTrayEvent) {
    match event {
        SystemTrayEvent::LeftClick { .. } => {
            // Show/hide main window on left click
            if let Some(window) = app.get_window("main") {
                if window.is_visible().unwrap_or(false) {
                    let _ = window.hide();
                } else {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
        }
        SystemTrayEvent::MenuItemClick { id, .. } => match id.as_str() {
            "settings" => {
                if let Some(window) = app.get_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                    let _ = window.emit("navigate", "settings");
                }
            }
            "logs" => {
                if let Some(window) = app.get_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                    let _ = window.emit("navigate", "logs");
                }
            }
            "about" => {
                if let Some(window) = app.get_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                    let _ = window.emit("navigate", "about");
                }
            }
            "quit" => {
                log::info!("User requested quit");
                std::process::exit(0);
            }
            _ => {}
        },
        _ => {}
    }
}

async fn start_server(settings: Arc<Settings>) -> anyhow::Result<()> {
    // Create message handler
    let handler = Arc::new(MessageHandler::new(settings.clone())?);

    // Clear out documents left by an earlier run, then keep the cache tidy.
    let cleaner = handler.clone();
    let max_age = settings.printing.max_cache_age;
    let interval = std::time::Duration::from_secs(settings.printing.cleanup_interval.max(60));
    tokio::spawn(async move {
        loop {
            cleaner.cleanup(max_age).await;
            tokio::time::sleep(interval).await;
        }
    });

    // Create and start WebSocket server
    let server = WebSocketServer::new(settings, handler);
    server.start().await?;

    Ok(())
}
