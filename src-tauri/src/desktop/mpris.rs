// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! Media pause for ear detection (EarPause.cs, wpn_media_pause_all / wpn_media_resume_paused) over MPRIS on the
//! session bus. The in-ear bookkeeping (when to pause, the 15 s resume window) stays with the caller.

use zbus::Connection;
use zbus::OwnedVariant;

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// Pauses every player that is playing; returns the bus names it paused, for `resume`.
pub async fn pause_all() -> Vec<String> {
    let result = async {
        let bus = Connection::session().await?;
        let names = players(&bus).await?;
        Ok::<_, zbus::Error>(pause(&bus, names).await)
    };
    result.await.unwrap_or_else(|e| {
        eprintln!("linpods: mpris pause failed: {e}");
        Vec::new()
    })
}

/// Plays again the players `pause_all` paused that are still paused (one the user started meanwhile is left alone).
pub async fn resume(names: Vec<String>) {
    if names.is_empty() {
        return;
    }
    match Connection::session().await {
        Ok(bus) => {
            for name in names {
                if status(&bus, &name).await.as_deref() == Ok("Paused") {
                    call(&bus, &name, "Play").await;
                }
            }
        }
        Err(e) => eprintln!("linpods: mpris resume failed: {e}"),
    }
}

async fn players(bus: &Connection) -> zbus::Result<Vec<String>> {
    let reply = bus
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "ListNames",
            &(),
        )
        .await?;
    let names: Vec<String> = reply.body().deserialize()?;
    Ok(names
        .into_iter()
        .filter(|n| n.starts_with(PREFIX))
        .collect())
}

async fn pause(bus: &Connection, names: Vec<String>) -> Vec<String> {
    let mut paused = Vec::new();
    for name in names {
        if status(bus, &name).await.as_deref() == Ok("Playing") && call(bus, &name, "Pause").await {
            paused.push(name);
        }
    }
    paused
}

async fn status(bus: &Connection, name: &str) -> zbus::Result<String> {
    let reply = bus
        .call_method(
            Some(name),
            PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(PLAYER, "PlaybackStatus"),
        )
        .await?;
    let value: OwnedVariant = reply.body().deserialize()?;
    String::try_from(value)
}

async fn call(bus: &Connection, name: &str, method: &str) -> bool {
    match bus
        .call_method(Some(name), PATH, Some(PLAYER), method, &())
        .await
    {
        Ok(_) => true,
        Err(e) => {
            eprintln!("linpods: mpris {method} on {name} failed: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Player(Arc<Mutex<&'static str>>);

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl Player {
        fn pause(&self) {
            *self.0.lock().unwrap() = "Paused";
        }
        fn play(&self) {
            *self.0.lock().unwrap() = "Playing";
        }
        #[zbus(property)]
        fn playback_status(&self) -> String {
            self.0.lock().unwrap().to_string()
        }
    }

    /// A test player on the real session bus; only its own name is paused, so the desktop's players are untouched.
    #[test]
    fn pauses_and_resumes_a_dbus_player() {
        tauri::async_runtime::block_on(async {
            let name = format!("{PREFIX}linpods_test_{}", std::process::id());
            let state = Arc::new(Mutex::new("Playing"));
            let _player = zbus::connection::Builder::session()
                .name(name.as_str())
                .serve_at(PATH, Player(state.clone()))
                .build()
                .await
                .expect("player on the session bus");
            let bus = Connection::session().await.expect("session bus");
            assert!(players(&bus).await.expect("ListNames").contains(&name));
            assert_eq!(pause(&bus, vec![name.clone()]).await, vec![name.clone()]);
            assert_eq!(*state.lock().unwrap(), "Paused");
            // Already paused: nothing to pause, so nothing to resume later.
            assert!(pause(&bus, vec![name.clone()]).await.is_empty());
            resume(vec![name.clone()]).await;
            assert_eq!(*state.lock().unwrap(), "Playing");
            // Stopped meanwhile (the user's choice): resume leaves it alone.
            *state.lock().unwrap() = "Stopped";
            resume(vec![name]).await;
            assert_eq!(*state.lock().unwrap(), "Stopped");
        });
    }
}
