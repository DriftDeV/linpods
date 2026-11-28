// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! Global hotkeys (Hotkeys.cs, TrayApp.Hotkeys.cs). On Wayland they go through the GlobalShortcuts portal (the
//! compositor owns the keys and may ask the user to confirm, or let the user pick other keys); on X11 through
//! tauri-plugin-global-shortcut (X11 key grabs).
//!
//! Accelerators use the global-hotkey format, modifiers first: `"Super+Alt+N"`; `accelerator` builds one from the
//! page's Shortcut. Actions sharing an accelerator are registered once and all fire, in the given order, as in WPods.

use std::pin::pin;
use std::sync::Arc;

use ashpd::desktop::Session;
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use futures_util::future::{Either, select};
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcut, ShortcutState};
use tokio::sync::mpsc;

type Fire = Arc<dyn Fn(String) + Send + Sync>;

/// Actions bound to one accelerator.
#[derive(Debug, PartialEq)]
struct Group {
    accel: String,
    actions: Vec<String>,
}

impl Group {
    /// The id at the portal. It carries the accelerator: the portal keeps the key it once assigned to an id and
    /// only proposes `preferred_trigger` for new ids, so a key picked on the page must make a new id.
    fn id(&self) -> String {
        format!("{} {}", self.actions[0], self.accel)
    }
}

pub struct Hotkeys(Backend);

enum Backend {
    Portal(mpsc::UnboundedSender<(Vec<Group>, Fire)>),
    X11(AppHandle),
}

impl Hotkeys {
    pub fn new(app: &AppHandle) -> Hotkeys {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            let (tx, rx) = mpsc::unbounded_channel();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = portal(rx).await {
                    eprintln!("linpods: global shortcuts portal: {e}; hotkeys are off");
                }
            });
            Hotkeys(Backend::Portal(tx))
        } else {
            if let Err(e) = app.plugin(tauri_plugin_global_shortcut::Builder::new().build()) {
                eprintln!("linpods: global shortcut plugin: {e}");
            }
            Hotkeys(Backend::X11(app.clone()))
        }
    }

    /// Replaces every binding: `(action id, accelerator)`. `on_fire` gets the action id on each press.
    pub fn set(
        &self,
        bindings: &[(String, String)],
        on_fire: impl Fn(String) + Send + Sync + 'static,
    ) {
        let groups = group(bindings);
        let fire: Fire = Arc::new(on_fire);
        match &self.0 {
            Backend::Portal(tx) => {
                if tx.send((groups, fire)).is_err() {
                    eprintln!("linpods: global shortcuts portal is gone, bindings dropped");
                }
            }
            Backend::X11(app) => x11(app, groups, fire),
        }
    }
}

impl Drop for Hotkeys {
    // The portal worker sees its channel close and closes the session; X11 grabs are released here.
    fn drop(&mut self) {
        if let Backend::X11(app) = &self.0 {
            x11(app, Vec::new(), Arc::new(|_| {}));
        }
    }
}

fn group(bindings: &[(String, String)]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (action, accel) in bindings {
        match groups.iter_mut().find(|g| &g.accel == accel) {
            Some(g) => g.actions.push(action.clone()),
            None => groups.push(Group {
                accel: accel.clone(),
                actions: vec![action.clone()],
            }),
        }
    }
    groups
}

fn x11(app: &AppHandle, groups: Vec<Group>, fire: Fire) {
    let Some(shortcuts) = app.try_state::<GlobalShortcut<tauri::Wry>>() else {
        return;
    };
    if let Err(e) = shortcuts.unregister_all() {
        eprintln!("linpods: hotkeys unregister: {e}");
    }
    for g in groups {
        let fire = fire.clone();
        let actions = g.actions.clone();
        let handler =
            move |_: &AppHandle, _: &_, event: tauri_plugin_global_shortcut::ShortcutEvent| {
                if event.state == ShortcutState::Pressed {
                    actions.iter().for_each(|a| fire(a.clone()));
                }
            };
        if let Err(e) = shortcuts.on_shortcut(g.accel.as_str(), handler) {
            eprintln!(
                "linpods: hotkey {} for {:?} not registered: {e}",
                g.accel, g.actions
            );
        }
    }
}

/// The portal worker: one session at a time, rebound on each `set`.
async fn portal(mut rx: mpsc::UnboundedReceiver<(Vec<Group>, Fire)>) -> ashpd::Result<()> {
    // Unsandboxed apps tell the portal who they are (xdg-desktop-portal 1.19+), before any other portal call.
    if let Err(e) = ashpd::register_host_app(super::APP_ID.try_into()?).await {
        eprintln!("linpods: portal app id not registered: {e}");
    }
    let proxy = GlobalShortcuts::new().await?;
    let mut activated = proxy.receive_activated().await?;
    let mut bound: Option<(Session<GlobalShortcuts>, Vec<Group>, Fire)> = None;
    loop {
        let next = match select(pin!(rx.recv()), activated.next()).await {
            Either::Left((command, _)) => Either::Left(command),
            Either::Right((signal, _)) => Either::Right(signal),
        };
        match next {
            Either::Left(command) => {
                if let Some((session, ..)) = bound.take()
                    && let Err(e) = session.close().await
                {
                    eprintln!("linpods: hotkeys session close: {e}");
                }
                let Some((groups, fire)) = command else {
                    return Ok(());
                };
                if groups.is_empty() {
                    continue;
                }
                match bind(&proxy, &groups).await {
                    Ok(session) => bound = Some((session, groups, fire)),
                    Err(e) => eprintln!("linpods: hotkeys not bound: {e}"),
                }
            }
            Either::Right(Some(signal)) => {
                if let Some((_, groups, fire)) = &bound
                    && let Some(g) = groups.iter().find(|g| g.id() == signal.shortcut_id())
                {
                    g.actions.iter().for_each(|a| fire(a.clone()));
                }
            }
            Either::Right(None) => return Err(ashpd::Error::NoResponse),
        }
    }
}

async fn bind(
    proxy: &GlobalShortcuts,
    groups: &[Group],
) -> ashpd::Result<Session<GlobalShortcuts>> {
    let session = proxy.create_session(Default::default()).await?;
    let shortcuts: Vec<NewShortcut> = groups
        .iter()
        .map(|g| {
            NewShortcut::new(g.id(), g.actions.join(", "))
                .preferred_trigger(trigger(&g.accel).as_deref())
        })
        .collect();
    let result = async {
        let request = proxy
            .bind_shortcuts(&session, &shortcuts, None, Default::default())
            .await?;
        request.response()
    };
    match result.await {
        Ok(response) => {
            for s in response.shortcuts() {
                eprintln!(
                    "linpods: hotkey {} bound to {:?}",
                    s.id(),
                    s.trigger_description()
                );
            }
            Ok(session)
        }
        Err(e) => {
            let _ = session.close().await;
            Err(e)
        }
    }
}

/// Keys of the page's Shortcut: (Windows virtual-key code, global-hotkey name, XKB keysym name). Letters and digits
/// are computed in `key`.
const KEYS: &[(u32, &str, &str)] = &[
    (0x08, "Backspace", "BackSpace"),
    (0x09, "Tab", "Tab"),
    (0x0D, "Enter", "Return"),
    (0x13, "Pause", "Pause"),
    (0x1B, "Escape", "Escape"),
    (0x20, "Space", "space"),
    (0x21, "PageUp", "Prior"),
    (0x22, "PageDown", "Next"),
    (0x23, "End", "End"),
    (0x24, "Home", "Home"),
    (0x25, "Left", "Left"),
    (0x26, "Up", "Up"),
    (0x27, "Right", "Right"),
    (0x28, "Down", "Down"),
    (0x2C, "PrintScreen", "Print"),
    (0x2D, "Insert", "Insert"),
    (0x2E, "Delete", "Delete"),
    (0x60, "Numpad0", "KP_0"),
    (0x61, "Numpad1", "KP_1"),
    (0x62, "Numpad2", "KP_2"),
    (0x63, "Numpad3", "KP_3"),
    (0x64, "Numpad4", "KP_4"),
    (0x65, "Numpad5", "KP_5"),
    (0x66, "Numpad6", "KP_6"),
    (0x67, "Numpad7", "KP_7"),
    (0x68, "Numpad8", "KP_8"),
    (0x69, "Numpad9", "KP_9"),
    (0x6A, "NumpadMultiply", "KP_Multiply"),
    (0x6B, "NumpadAdd", "KP_Add"),
    (0x6D, "NumpadSubtract", "KP_Subtract"),
    (0x6E, "NumpadDecimal", "KP_Decimal"),
    (0x6F, "NumpadDivide", "KP_Divide"),
    (0xBA, "Semicolon", "semicolon"),
    (0xBB, "Equal", "equal"),
    (0xBC, "Comma", "comma"),
    (0xBD, "Minus", "minus"),
    (0xBE, "Period", "period"),
    (0xBF, "Slash", "slash"),
    (0xC0, "Backquote", "grave"),
    (0xDB, "BracketLeft", "bracketleft"),
    (0xDC, "Backslash", "backslash"),
    (0xDD, "BracketRight", "bracketright"),
    (0xDE, "Quote", "apostrophe"),
];

/// (global-hotkey name, keysym name) of a virtual-key code.
fn key(vk: u32) -> Option<(String, String)> {
    let c = char::from_u32(vk)?;
    match vk {
        0x30..=0x39 => Some((c.to_string(), c.to_string())),
        0x41..=0x5A => Some((c.to_string(), c.to_ascii_lowercase().to_string())),
        0x70..=0x87 => Some((format!("F{}", vk - 0x6F), format!("F{}", vk - 0x6F))),
        _ => KEYS
            .iter()
            .find(|k| k.0 == vk)
            .map(|k| (k.1.to_string(), k.2.to_string())),
    }
}

/// The page's Shortcut (protocol.ts: Windows virtual-key code; mods Alt 1, Ctrl 2, Shift 4, Win 8) as an accelerator.
/// None for a key without a Linux equivalent here, or without modifiers.
pub fn accelerator(vk: u32, mods: u32) -> Option<String> {
    let (name, _) = key(vk)?;
    let mut parts: Vec<&str> = [(2, "Ctrl"), (1, "Alt"), (4, "Shift"), (8, "Super")]
        .into_iter()
        .filter(|(bit, _)| mods & bit != 0)
        .map(|(_, m)| m)
        .collect();
    if parts.is_empty() {
        return None;
    }
    parts.push(&name);
    Some(parts.join("+"))
}

/// An accelerator as a trigger of the XDG "shortcuts" spec, the portal's preferred_trigger: `"LOGO+ALT+n"`.
fn trigger(accel: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut tokens = accel.split('+').peekable();
    while let Some(token) = tokens.next() {
        if tokens.peek().is_none() {
            let vk = (0..=0xFF)
                .find(|&vk| key(vk).is_some_and(|(name, _)| name.eq_ignore_ascii_case(token)))?;
            parts.push(key(vk)?.1);
        } else {
            parts.push(
                match token.to_ascii_uppercase().as_str() {
                    "CTRL" | "CONTROL" => "CTRL",
                    "ALT" => "ALT",
                    "SHIFT" => "SHIFT",
                    "SUPER" | "META" | "LOGO" => "LOGO",
                    _ => return None,
                }
                .to_string(),
            );
        }
    }
    Some(parts.join("+"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accelerators_from_page_shortcuts() {
        // WPods defaults: Win+Alt+N / V / L, the popup's Win+Shift+A, the protocol test's Win+Alt+W.
        assert_eq!(accelerator(0x4E, 9).as_deref(), Some("Alt+Super+N"));
        assert_eq!(accelerator(0x41, 12).as_deref(), Some("Shift+Super+A"));
        assert_eq!(accelerator(0x70, 2).as_deref(), Some("Ctrl+F1"));
        assert_eq!(
            accelerator(0xBA, 7).as_deref(),
            Some("Ctrl+Alt+Shift+Semicolon")
        );
        assert_eq!(accelerator(0x35, 3).as_deref(), Some("Ctrl+Alt+5"));
        assert_eq!(accelerator(0x4E, 0), None);
        assert_eq!(accelerator(0xFF, 2), None);
    }

    #[test]
    fn accelerators_parse_in_global_hotkey() {
        for (vk, mods) in [
            (0x4E, 9),
            (0x70, 2),
            (0xBA, 7),
            (0x25, 4),
            (0x6B, 2),
            (0xDE, 1),
        ] {
            let accel = accelerator(vk, mods).expect("mapped");
            let parsed: Result<tauri_plugin_global_shortcut::Shortcut, _> = accel.parse();
            assert!(parsed.is_ok(), "{accel}");
        }
    }

    #[test]
    fn portal_triggers() {
        assert_eq!(trigger("Alt+Super+N").as_deref(), Some("ALT+LOGO+n"));
        assert_eq!(
            trigger("Ctrl+Shift+Enter").as_deref(),
            Some("CTRL+SHIFT+Return")
        );
        assert_eq!(
            trigger("Ctrl+Alt+Semicolon").as_deref(),
            Some("CTRL+ALT+semicolon")
        );
        assert_eq!(trigger("Super+F12").as_deref(), Some("LOGO+F12"));
        assert_eq!(trigger("Hyper+N"), None);
        assert_eq!(trigger("Ctrl+Nope"), None);
    }

    #[test]
    fn shared_accelerators_are_one_group() {
        let b = |a: &str, k: &str| (a.to_string(), k.to_string());
        let groups = group(&[
            b("noise.cycle", "Alt+Super+N"),
            b("lowLatencyMic.on", "Alt+Super+L"),
            b("lowLatencyMic.off", "Alt+Super+L"),
        ]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1].accel, "Alt+Super+L");
        assert_eq!(groups[1].actions, ["lowLatencyMic.on", "lowLatencyMic.off"]);
        assert_eq!(groups[1].id(), "lowLatencyMic.on Alt+Super+L");
    }

    /// Binds Ctrl+Alt+Shift+F12 at the real portal and closes the session:
    /// `cargo test -p linpods portal_binds -- --ignored --nocapture`. KDE may show a confirmation dialog first.
    #[test]
    #[ignore = "talks to the desktop's GlobalShortcuts portal"]
    fn portal_binds() {
        tauri::async_runtime::block_on(async {
            let registered =
                ashpd::register_host_app(crate::desktop::APP_ID.try_into().expect("app id")).await;
            println!("registry: {registered:?}");
            let proxy = GlobalShortcuts::new()
                .await
                .expect("GlobalShortcuts portal");
            println!("portal version {}", proxy.version());
            let groups = group(&[("window.toggle".into(), "Ctrl+Alt+Shift+F12".into())]);
            let bound =
                tokio::time::timeout(std::time::Duration::from_secs(60), bind(&proxy, &groups))
                    .await;
            let session = bound.expect("answered within 60 s").expect("bound");
            session.close().await.expect("close");
        });
    }
}
