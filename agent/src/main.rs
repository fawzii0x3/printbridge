#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use printbridge_agent::config::Settings;
use printbridge_agent::server::{MessageHandler, WebSocketServer};
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

/// Register this program to start when the current user signs in.
///
/// Never for all users: the installer is per user, and the uninstaller only
/// removes this user's entry. Left to itself the library writes the machine-wide
/// registry key whenever it happens to run with administrator rights.
fn start_at_login() -> Result<(), Box<dyn std::error::Error>> {
    let mut exe = std::env::current_exe()?;
    // Resolve links on macOS only: on Windows this would add a `\\?\` prefix.
    if cfg!(target_os = "macos") {
        exe = exe.canonicalize()?;
    }
    auto_launch::AutoLaunchBuilder::new()
        .set_app_name("PrintBridge")
        .set_app_path(&exe.to_string_lossy())
        .set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser)
        .set_macos_launch_mode(auto_launch::MacOSLaunchMode::LaunchAgent)
        .build()?
        .enable()?;
    Ok(())
}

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

    tauri::Builder::default()
        .on_window_event(|window, event| {
            // Closing the window only hides it; the agent keeps running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .setup(move |app| {
            build_tray(app)?;

            // Start at login, so printing works after a restart with nobody
            // having to remember the agent. Not for development builds.
            if !cfg!(debug_assertions) {
                if let Err(e) = start_at_login() {
                    log::warn!("Could not set PrintBridge to start at login: {}", e);
                }
            }

            let settings = settings.clone();
            let app_handle = app.handle().clone();

            // Start WebSocket server in background
            tauri::async_runtime::spawn(async move {
                if let Err(e) = start_server(settings).await {
                    log::error!("WebSocket server error: {}", e);

                    // Notify user of error
                    if let Some(window) = app_handle.get_webview_window("main") {
                        let _ = window.emit("server-error", e.to_string());
                    }
                }
            });

            // Hide the main window by default (runs in tray)
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.hide();
            }

            log::info!("PrintBridge Agent started successfully");
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("Error running PrintBridge");
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let separator = || PredefinedMenuItem::separator(app);
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "status", "Status: Running", false, None::<&str>)?,
            &separator()?,
            &MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?,
            &MenuItem::with_id(app, "logs", "View Logs", true, None::<&str>)?,
            &separator()?,
            &MenuItem::with_id(app, "about", "About PrintBridge", true, None::<&str>)?,
            &MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?,
        ],
    )?;

    TrayIconBuilder::with_id("main")
        .icon_templated(tauri::image::Image::from_bytes(include_bytes!(
            "../icons/icon.png"
        ))?)
        .tooltip("PrintBridge")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            tab @ ("settings" | "logs" | "about") => show_window(app, Some(tab)),
            "quit" => {
                log::info!("User requested quit");
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // Left click toggles the window (not reported on Linux).
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                match app.get_webview_window("main") {
                    Some(window) if window.is_visible().unwrap_or(false) => {
                        let _ = window.hide();
                    }
                    _ => show_window(app, None),
                }
            }
        })
        .build(app)?;
    Ok(())
}

/// Show and focus the window, optionally on one of its tabs.
fn show_window(app: &AppHandle, tab: Option<&str>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.set_focus();
        if let Some(tab) = tab {
            let _ = window.emit("navigate", tab);
        }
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
