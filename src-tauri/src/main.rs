// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.

mod audio;
mod config;
mod desktop;
mod link;
mod map;
mod protocol;
mod rules;
mod store;

use link::{Msg, Tx};
use protocol::UiToHost;
use tauri::{AppHandle, Manager, WebviewWindow, WindowEvent};

/// The page -> host bridge of ui/src/host.ts (all three windows); answers go back as `message` events.
#[tauri::command]
fn send(app: AppHandle, window: WebviewWindow, message: serde_json::Value) -> Result<(), String> {
    let message: UiToHost = serde_json::from_value(message).map_err(|e| {
        eprintln!("linpods: bad message from the {} page: {e}", window.label());
        e.to_string()
    })?;
    // Window moves need the click in progress: done here, on the main thread, at once.
    let result = match message {
        UiToHost::Minimize => window.minimize(),
        UiToHost::BeginDrag => window.start_dragging(),
        _ => Ok(()),
    };
    if !matches!(message, UiToHost::Minimize | UiToHost::BeginDrag) {
        let _ = app.state::<Tx>().send(Msg::Page(message));
    }
    result.map_err(|e| e.to_string())
}

fn main() {
    let startup = std::env::args().any(|a| a == "--startup");
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Msg>();
    let close = tx.clone();
    if let Err(e) = tauri::Builder::default()
        .manage(tx.clone())
        .setup(move |app| {
            let settings = store::path().map(|p| store::load(&p)).unwrap_or_default();
            let locale = config::resolve(&settings.0.language);
            let text = |key: &str| locale.labels.get(key).cloned().unwrap_or_default();
            let (open, start, quit) = (text("tray.open"), text("tray.startup"), text("tray.quit"));
            let labels = desktop::tray::Labels {
                open: &open,
                startup: &start,
                quit: &quit,
            };
            let tray = tx.clone();
            desktop::tray::setup(app.handle(), &labels, move |action| {
                let _ = tray.send(Msg::Tray(action));
            })?;
            let hotkeys = desktop::hotkeys::Hotkeys::new(app.handle());
            link::start(app.handle(), tx.clone(), rx, settings, hotkeys);
            if startup {
                eprintln!("linpods: started at login, window hidden");
            } else if let Some(w) = app.get_webview_window("main") {
                w.show()?;
            }
            Ok(())
        })
        .on_window_event(move |window, event| {
            // Closing the main window hides it; Quit is in the tray menu (TrayApp.cs).
            if window.label() == "main"
                && let WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                let _ = close.send(Msg::Run(Box::new(|l| l.hide_main())));
            }
        })
        .invoke_handler(tauri::generate_handler![send])
        .run(tauri::generate_context!())
    {
        eprintln!("linpods: {e}");
        std::process::exit(1);
    }
}
