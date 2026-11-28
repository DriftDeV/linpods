//! Desktop integration on Linux: tray, global hotkeys, popup/OSD windows, XDG autostart, MPRIS pause on ear
//! detection, desktop notifications (PLAN.md, contract desktop).

pub mod autostart;
pub mod hotkeys;
pub mod mpris;
pub mod notify;
pub mod tray;
pub mod windows;

/// The Tauri identifier: the D-Bus app id given to the portals and the name of the installed .desktop file.
pub const APP_ID: &str = "io.github.driftdev.linpods";
