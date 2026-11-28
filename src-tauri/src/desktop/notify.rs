// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! The low battery notice (TrayApp.cs CheckLowBattery's balloon) through org.freedesktop.Notifications.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use zbus::Connection;
use zbus::Variant;

/// The last notice's id, so a newer one replaces it instead of piling up.
static LAST: AtomicU32 = AtomicU32::new(0);

/// `name`: the AirPods' name (the title); `text`: the page's "battery.low" label with {name}, {part} and {pct}
/// filled in by the caller, which owns the locale.
pub async fn battery_low(name: &str, text: &str) -> zbus::Result<()> {
    let bus = Connection::session().await?;
    let hints = HashMap::from([("desktop-entry", Variant::from(super::APP_ID))]);
    let reply = bus
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                "linpods",
                LAST.load(Ordering::Relaxed),
                super::APP_ID,
                name,
                text,
                Vec::<&str>::new(),
                hints,
                10_000i32,
            ),
        )
        .await?;
    LAST.store(reply.body().deserialize()?, Ordering::Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Shows a real notification: `cargo test -p linpods battery_low -- --ignored`.
    #[test]
    #[ignore = "shows a notification on the desktop"]
    fn battery_low_notifies() {
        tauri::async_runtime::block_on(async {
            super::battery_low("AirPods Pro", "AirPods Pro are low on battery (Left 9%).")
                .await
                .expect("Notify");
            super::battery_low("AirPods Pro", "AirPods Pro are low on battery (Left 8%).")
                .await
                .expect("replace");
        });
    }
}
