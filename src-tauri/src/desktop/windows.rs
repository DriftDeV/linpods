// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! The nearby popup (PopupWindow.cs, TrayApp.Windows.cs) and the hotkey OSD (TrayApp.Hotkeys.cs): undecorated,
//! always-on-top windows loading popup.html / osd.html from ui/dist. The pages talk through the same `send` command
//! and `message` event as the main window (emit_to POPUP / OSD).
//!
//! Placement: popup in the bottom-right corner of the primary monitor's work area, OSD centred at its bottom. On
//! Wayland a client cannot place its own toplevel windows, keep them above others or off the taskbar: GTK's requests
//! are ignored and the compositor decides (KWin centres a new window). Under KWin (KDE Plasma) a one-shot KWin
//! script, loaded over D-Bus and unloaded at once, does it instead; other Wayland compositors keep their choice.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tauri::{
    AppHandle, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use zbus::Connection;

pub const POPUP: &str = "popup";
pub const OSD: &str = "osd";

/// PopupWindow.WidthDip / MarginDip, TrayApp.Hotkeys.cs OsdMarginDip (logical pixels).
const POPUP_WIDTH: f64 = 320.0;
const POPUP_MARGIN: f64 = 12.0;
const OSD_MARGIN: f64 = 24.0;

/// `height <= 0`: loads the page hidden (it answers `ready`, then reports `popupSize`). Otherwise sizes the popup to
/// `height` logical pixels, places it and shows it.
pub fn show_popup(app: &AppHandle, height: f64) -> tauri::Result<()> {
    let window = window(app, POPUP, "popup.html", true)?;
    if height > 0.0 {
        show(app, &window, POPUP_WIDTH, height, false)?;
    }
    Ok(())
}

pub fn hide_popup(app: &AppHandle) -> tauri::Result<()> {
    hide(app, POPUP)
}

/// Same as `show_popup` for the OSD, sized from its `osdSize`; it never takes the focus.
pub fn show_osd(app: &AppHandle, width: f64, height: f64) -> tauri::Result<()> {
    let window = window(app, OSD, "osd.html", false)?;
    if width > 0.0 && height > 0.0 {
        show(app, &window, width, height, true)?;
    }
    Ok(())
}

/// After the page's `osdHidden`.
pub fn hide_osd(app: &AppHandle) -> tauri::Result<()> {
    hide(app, OSD)
}

fn window(
    app: &AppHandle,
    label: &str,
    page: &str,
    focusable: bool,
) -> tauri::Result<WebviewWindow> {
    if let Some(window) = app.get_webview_window(label) {
        return Ok(window);
    }
    WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .title(title(label))
        .inner_size(POPUP_WIDTH, 360.0)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .focusable(focusable)
        .focused(false)
        .visible(false)
        .build()
}

fn show(
    app: &AppHandle,
    window: &WebviewWindow,
    width: f64,
    height: f64,
    centred: bool,
) -> tauri::Result<()> {
    // GTK drops a size set while the window is hidden: size it once shown.
    window.show()?;
    window.set_size(LogicalSize::new(width, height))?;
    if let Some(monitor) = app.primary_monitor()?.or(window.current_monitor()?) {
        let area = monitor.work_area();
        let scale = monitor.scale_factor();
        let (w, h) = (
            (width * scale).round() as i32,
            (height * scale).round() as i32,
        );
        let margin = (margin(centred) * scale).round() as i32;
        let (aw, ah) = (area.size.width as i32, area.size.height as i32);
        let x = if centred {
            area.position.x + (aw - w) / 2
        } else {
            area.position.x + aw - margin - w
        };
        window.set_position(PhysicalPosition::new(x, area.position.y + ah - margin - h))?;
    }
    window.set_always_on_top(true)?;
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let title = title(window.label());
        tauri::async_runtime::spawn(async move {
            // After the compositor mapped the window shown above.
            tokio::time::sleep(Duration::from_millis(150)).await;
            if let Err(e) = kwin_place(&title, width, height, centred).await {
                eprintln!("linpods: KWin placement of {title:?} failed: {e}");
            }
        });
    }
    Ok(())
}

fn hide(app: &AppHandle, label: &str) -> tauri::Result<()> {
    match app.get_webview_window(label) {
        Some(window) => window.hide(),
        None => Ok(()),
    }
}

fn margin(centred: bool) -> f64 {
    if centred { OSD_MARGIN } else { POPUP_MARGIN }
}

/// Window titles, never shown (no decorations): the KWin script finds the windows by them.
fn title(label: &str) -> String {
    format!("linpods {label}")
}

/// `show`'s placement done by KWin (logical coordinates of the active screen's work area), plus keep-above and no
/// taskbar/switcher entry. Without KWin on the session bus nothing happens.
async fn kwin_place(title: &str, width: f64, height: f64, centred: bool) -> zbus::Result<()> {
    let bus = Connection::session().await?;
    let kwin = Some("org.kde.KWin");
    let scripting = Some("org.kde.kwin.Scripting");
    let peer = Some("org.freedesktop.DBus.Peer");
    if bus
        .call_method(kwin, "/Scripting", peer, "Ping", &())
        .await
        .is_err()
    {
        return Ok(());
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| zbus::Error::Failure("XDG_RUNTIME_DIR is not set".into()))?;
    let pid = std::process::id();
    // One name per call: a script still loaded from a show just before must not clash with this one.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!(
        "linpods-place-{pid}-{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let path = std::path::Path::new(&dir).join(format!("{name}.js"));
    std::fs::write(&path, kwin_script(pid, title, width, height, centred))
        .map_err(|e| zbus::Error::Failure(e.to_string()))?;
    let file = path.to_string_lossy().into_owned();
    let result = async {
        let loaded = bus
            .call_method(
                kwin,
                "/Scripting",
                scripting,
                "loadScript",
                &(file, name.as_str()),
            )
            .await?;
        let id: i32 = loaded.body().deserialize()?;
        let script = format!("/Scripting/Script{id}");
        let ran = bus
            .call_method(
                kwin,
                script.as_str(),
                Some("org.kde.kwin.Script"),
                "run",
                &(),
            )
            .await;
        // KWin reads and evaluates the file asynchronously after run.
        tokio::time::sleep(Duration::from_secs(1)).await;
        bus.call_method(kwin, "/Scripting", scripting, "unloadScript", &name)
            .await?;
        ran.map(drop)
    }
    .await;
    let _ = std::fs::remove_file(&path);
    result
}

fn kwin_script(pid: u32, title: &str, width: f64, height: f64, centred: bool) -> String {
    let x = if centred {
        "a.x + (a.width - width) / 2"
    } else {
        "a.x + a.width - m - width"
    };
    format!(
        "const m = {margin}, width = {width}, height = {height};
const a = workspace.clientArea(KWin.MaximizeArea, workspace.activeScreen, workspace.currentDesktop);
for (const w of workspace.windowList()) {{
  if (w.pid !== {pid} || w.caption !== {title:?}) continue;
  w.frameGeometry = {{ x: {x}, y: a.y + a.height - m - height, width: width, height: height }};
  w.keepAbove = true;
  w.skipTaskbar = true;
  w.skipSwitcher = true;
  w.skipPager = true;
}}
",
        margin = margin(centred),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn kwin_script_targets_one_window() {
        let script = super::kwin_script(42, "linpods popup", 320.0, 180.5, false);
        assert!(script.starts_with("const m = 12, width = 320, height = 180.5;\n"));
        assert!(script.contains(r#"w.pid !== 42 || w.caption !== "linpods popup""#));
        assert!(script.contains("x: a.x + a.width - m - width,"));
        let osd = super::kwin_script(42, "linpods osd", 280.0, 72.0, true);
        assert!(osd.contains("const m = 24,") && osd.contains("x: a.x + (a.width - width) / 2,"));
    }
}
