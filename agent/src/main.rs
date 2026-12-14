#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use anyhow::Context;
use printbridge_agent::config::Settings;
use printbridge_agent::server::{MessageHandler, WebSocketServer};
use std::path::PathBuf;
use std::sync::Arc;
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

const OPEN_SETTINGS: &str = "open-settings";
const QUIT: &str = "quit";

/// Events delivered to the main thread, which owns the tray.
enum UserEvent {
    Menu(MenuEvent),
    Server(ServerState),
}

enum ServerState {
    Listening(String),
    Failed(String),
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

    log::info!(
        "PrintBridge Agent v{} starting...",
        env!("CARGO_PKG_VERSION")
    );

    let settings = match loaded {
        Ok(s) => Arc::new(s),
        Err(e) => fail(format!("Failed to load settings: {}", e)),
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => fail(format!("Failed to start the async runtime: {}", e)),
    };

    // The tray needs the platform event loop on the main thread; the server
    // runs on the tokio runtime's worker threads.
    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();

    // No window and no Dock icon: the agent lives in the menu bar only.
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }

    // Clicks and hovers on the icon itself are not used. Without a handler
    // tray-icon queues every one in an unbounded channel nobody reads.
    TrayIconEvent::set_event_handler(Some(|_| {}));

    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let _ = proxy.send_event(UserEvent::Menu(event));
    })));

    let proxy = event_loop.create_proxy();
    runtime.spawn(async move {
        if let Err(e) = start_server(settings, &proxy).await {
            log::error!("WebSocket server error: {:#}", e);
            let _ = proxy.send_event(UserEvent::Server(ServerState::Failed(e.to_string())));
        }
    });

    // Owned by the loop so the server keeps running until we exit.
    let mut runtime = Some(runtime);
    let mut tray: Option<Tray> = None;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            // The tray must be created once the loop is running (macOS).
            Event::NewEvents(StartCause::Init) => match Tray::build() {
                Ok(t) => {
                    tray = Some(t);
                    // Start at login, so printing works after a restart with
                    // nobody having to remember the agent. Not for
                    // development builds.
                    if !cfg!(debug_assertions) {
                        if let Err(e) = start_at_login() {
                            log::warn!("Could not set PrintBridge to start at login: {:#}", e);
                        }
                    }
                }
                // Without the tray the agent could not be seen or quit.
                Err(e) => fail(format!("Could not create the tray icon: {:#}", e)),
            },
            Event::UserEvent(UserEvent::Menu(event)) => match event.id.as_ref() {
                OPEN_SETTINGS => open_settings_folder(),
                QUIT => {
                    log::info!("User requested quit");
                    // Dropping the runtime would wait without limit for
                    // blocking work such as a print command stuck on an
                    // offline printer, keeping the port bound.
                    if let Some(runtime) = runtime.take() {
                        runtime.shutdown_background();
                    }
                    *control_flow = ControlFlow::Exit;
                }
                _ => {}
            },
            Event::UserEvent(UserEvent::Server(state)) => {
                if let Some(tray) = &tray {
                    tray.show(&state);
                }
            }
            _ => {}
        }
    });
}

/// Register this program to start when the current user signs in.
///
/// Never for all users: the installer is per user, and the uninstaller only
/// removes this user's entry. Left to itself the library writes the machine-wide
/// registry key whenever it happens to run with administrator rights.
fn start_at_login() -> anyhow::Result<()> {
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

fn fail(message: String) -> ! {
    log::error!("{}", message);
    eprintln!("{}", message);
    std::process::exit(1);
}

/// The tray icon and the menu item that reports the server state.
struct Tray {
    icon: TrayIcon,
    status: MenuItem,
}

impl Tray {
    fn build() -> anyhow::Result<Self> {
        let status = MenuItem::new("Starting...", false, None);
        let menu = Menu::with_items(&[
            &MenuItem::new(
                concat!("PrintBridge v", env!("CARGO_PKG_VERSION")),
                false,
                None,
            ),
            &status,
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(OPEN_SETTINGS, "Open Settings Folder", true, None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(QUIT, "Quit PrintBridge", true, None),
        ])?;

        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("PrintBridge");
        // macOS draws a template icon in the menu bar's own colours.
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(load_icon()?);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(load_icon()?);
        let icon = builder.build()?;

        Ok(Self { icon, status })
    }

    fn show(&self, state: &ServerState) {
        let (text, tooltip) = match state {
            ServerState::Listening(addr) => (
                format!("Listening on {}", addr),
                format!("PrintBridge: listening on {}", addr),
            ),
            ServerState::Failed(error) => (
                format!("Not running: {}", truncate(error, 80)),
                "PrintBridge: not running".to_string(),
            ),
        };
        self.status.set_text(text);
        let _ = self.icon.set_tooltip(Some(tooltip));
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

/// Decode the embedded PNG into the RGBA pixels the tray expects.
fn load_icon() -> anyhow::Result<Icon> {
    let bytes: &[u8] = include_bytes!("../icons/icon.png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
    let mut rgba = vec![0; reader.output_buffer_size().context("icon is too large")?];
    let info = reader.next_frame(&mut rgba)?;
    anyhow::ensure!(
        info.color_type == png::ColorType::Rgba && info.bit_depth == png::BitDepth::Eight,
        "tray icon must be 8-bit RGBA"
    );
    rgba.truncate(info.buffer_size());
    Ok(Icon::from_rgba(rgba, info.width, info.height)?)
}

/// Show the folder holding config.json in the platform's file manager.
fn open_settings_folder() {
    let dir = match Settings::config_dir() {
        Ok(dir) => dir,
        Err(e) => {
            log::error!("Could not find the settings folder: {}", e);
            return;
        }
    };

    // Resolved by absolute path where possible, so a binary planted in the
    // working directory cannot stand in for the file manager.
    #[cfg(windows)]
    let opener = std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("explorer.exe");
    #[cfg(target_os = "macos")]
    let opener = PathBuf::from("/usr/bin/open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let opener = PathBuf::from("xdg-open");

    // Waited for on a separate thread so the tray stays responsive and no
    // zombie process is left behind.
    std::thread::spawn(move || {
        if let Err(e) = std::process::Command::new(&opener).arg(&dir).status() {
            log::error!("Could not open {}: {}", dir.display(), e);
        }
    });
}

async fn start_server(
    settings: Arc<Settings>,
    proxy: &EventLoopProxy<UserEvent>,
) -> anyhow::Result<()> {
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

    let server = WebSocketServer::new(settings, handler);
    let listener = server.bind().await?;
    let addr = format!("ws://{}", listener.local_addr()?);
    let _ = proxy.send_event(UserEvent::Server(ServerState::Listening(addr)));
    server.serve(listener).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_tray_icon_decodes() {
        assert!(load_icon().is_ok());
    }

    #[test]
    fn long_errors_are_shortened_on_char_boundaries() {
        assert_eq!(truncate("short", 80), "short");
        assert_eq!(truncate("ééééé", 3), "ééé...");
    }
}
