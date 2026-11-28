// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! settings.json (SettingsStore.cs): app prefs, mic config, mixer, hotkeys and, per pair, the host settings, the
//! core's SavedSettings (proximity keys included) and what the device list shows while the pair is not attached.
//! Written whole through a temporary file and a rename, readable only by the user (the keys). The M1 file held only
//! `firstRun`, `theme` and `language` at the top level, where they still are, so it loads as it is.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use linpods_core::SavedSettings;
use serde::{Deserialize, Serialize};

use crate::protocol::{
    HostSettings, HotkeyAction, MicConfig, MicMode, MicModels, Saved, Shortcut, Theme,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// The welcome page shows until "Get started".
    pub first_run: bool,
    pub theme: Theme,
    /// "" = the desktop language.
    pub language: String,
    pub use_accent: bool,
    pub mixer_hide_disconnected: bool,
    pub mixer_hide_disabled: bool,
    /// The pair attached last: the Connect hotkey's target, preferred when several are connected.
    pub last_used: Option<String>,
    pub mic: MicConfig,
    pub mixer: MixerConfig,
    pub hotkeys: HotkeyConfig,
    /// By address.
    pub pairs: BTreeMap<String, Pair>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            first_run: true,
            theme: Theme::Auto,
            language: String::new(),
            use_accent: false,
            mixer_hide_disconnected: false,
            mixer_hide_disabled: false,
            last_used: None,
            mic: default_mic(),
            mixer: MixerConfig::default(),
            hotkeys: HotkeyConfig::default(),
            pairs: BTreeMap::new(),
        }
    }
}

/// Every mode on, each with its default model, no enhancement (MicConfig.Default).
pub fn default_mic() -> MicConfig {
    use linpods_dsp::{Mode, default_model};
    MicConfig {
        modes: vec![
            MicMode::Standard,
            MicMode::VoiceIsolation,
            MicMode::WideSpectrum,
        ],
        models: MicModels {
            standard: default_model(Mode::Standard).into(),
            voice_isolation: default_model(Mode::VoiceIsolation).into(),
            wide_spectrum: default_model(Mode::WideSpectrum).into(),
        },
        enhancement: None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MixerConfig {
    pub enabled: bool,
    /// Picked device ids (PipeWire node.name).
    pub sources: BTreeSet<String>,
    /// Slider percent by device id; 100 when missing.
    pub volumes: BTreeMap<String, u8>,
}

impl Default for MixerConfig {
    fn default() -> MixerConfig {
        MixerConfig {
            enabled: true,
            sources: BTreeSet::new(),
            volumes: BTreeMap::new(),
        }
    }
}

impl MixerConfig {
    pub fn volume(&self, id: &str) -> u8 {
        self.volumes.get(id).copied().unwrap_or(100)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub action: HotkeyAction,
    #[serde(flatten)]
    pub shortcut: Shortcut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// None until the user changes one: the defaults apply (Hotkeys.Effective).
    pub bindings: Option<Vec<Binding>>,
    pub sounds: bool,
}

impl Default for HotkeyConfig {
    fn default() -> HotkeyConfig {
        HotkeyConfig {
            bindings: None,
            sounds: true,
        }
    }
}

/// One pair this computer attached once.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pair {
    pub name: String,
    /// AAP 0x1D model number.
    pub model: Option<String>,
    /// DeviceCapabilities bits last reported.
    pub capabilities: u32,
    pub host: HostSettings,
    pub saved: SavedSettings,
    /// The device's own values last reported, shown while a new session checks them (PodSettings).
    pub pod: Saved,
}

/// $XDG_CONFIG_HOME/linpods/settings.json, else ~/.config/linpods/settings.json.
pub fn path() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(config.join("linpods").join("settings.json"))
}

/// The saved settings, defaults when the file is missing; `true` when it existed but could not be read (the
/// settingsReset toast).
pub fn load(path: &Path) -> (Settings, bool) {
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(settings) => (settings, false),
            Err(e) => {
                eprintln!(
                    "linpods: {} unreadable, using defaults: {e}",
                    path.display()
                );
                (Settings::default(), true)
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Settings::default(), false),
        Err(e) => {
            eprintln!("linpods: cannot read {}: {e}", path.display());
            (Settings::default(), true)
        }
    }
}

/// Writes a temporary file next to `path` (mode 0600), then renames it over: a crash leaves the old file or the new.
pub fn save(path: &Path, settings: &Settings) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_vec_pretty(settings).map_err(std::io::Error::other)?;
    let temp = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temp)?;
    file.write_all(&json)?;
    file.sync_all()?;
    std::fs::rename(&temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ListeningMode;
    use linpods_core::ProximityKeys;
    use std::os::unix::fs::PermissionsExt;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir(name: &str) -> Dir {
        let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
        Dir(base.join(format!("linpods-store-{name}-{}", std::process::id())))
    }

    #[test]
    fn settings_store_round_trips_everything() {
        let d = dir("round");
        let path = d.0.join("linpods").join("settings.json");
        assert_eq!(load(&path), (Settings::default(), false));
        let mut s = Settings {
            first_run: false,
            theme: Theme::Dark,
            language: "ar-SA".into(),
            use_accent: true,
            mixer_hide_disabled: true,
            last_used: Some("AA:BB:CC:DD:EE:FF".into()),
            ..Settings::default()
        };
        s.mic.modes = vec![MicMode::WideSpectrum];
        s.mic.enhancement = Some("appleInspired".into());
        s.mixer.sources.insert("alsa_input.usb".into());
        s.mixer.volumes.insert("alsa_input.usb".into(), 35);
        s.hotkeys = HotkeyConfig {
            bindings: Some(vec![Binding {
                action: HotkeyAction::WindowToggle,
                shortcut: Shortcut { vk: 0x57, mods: 9 },
            }]),
            sounds: false,
        };
        let mut pair = Pair {
            name: "AirPods Pro".into(),
            model: Some("A2698".into()),
            capabilities: 0x3F,
            ..Pair::default()
        };
        pair.host.low_latency = true;
        pair.host.mic_mode = MicMode::VoiceIsolation;
        pair.host.duck_percent = 25;
        pair.saved.allow_off = true;
        pair.saved.stem_modes = 0x0E;
        pair.saved.keys = Some(ProximityKeys {
            irk: [1; 16],
            enc_key: [2; 16],
        });
        pair.pod.listening_mode = Some(ListeningMode::Adaptive);
        pair.pod.settings.tone_volume = Some(60);
        s.pairs.insert("AA:BB:CC:DD:EE:FF".into(), pair);
        let saved = save(&path, &s);
        let loaded = load(&path);
        let mode = std::fs::metadata(&path).map(|m| m.permissions().mode() & 0o777);
        let leftover = path.with_extension("json.tmp").exists();
        saved.expect("settings.json written");
        assert_eq!(loaded, (s, false));
        assert_eq!(mode.ok(), Some(0o600));
        assert!(!leftover);
    }

    #[test]
    fn settings_store_migrates_m1_file_and_survives_damage() {
        let d = dir("migrate");
        let path = d.0.join("settings.json");
        std::fs::create_dir_all(&d.0).expect("dir");
        std::fs::write(
            &path,
            r#"{ "firstRun": false, "theme": "dark", "language": "it-IT" }"#,
        )
        .expect("M1 file");
        let (s, failed) = load(&path);
        assert!(!failed);
        assert!(!s.first_run);
        assert_eq!((s.theme, s.language.as_str()), (Theme::Dark, "it-IT"));
        assert_eq!(s.mic, default_mic());
        assert!(
            s.mixer.enabled
                && s.hotkeys.sounds
                && s.hotkeys.bindings.is_none()
                && s.pairs.is_empty()
        );
        // A pair entry with only some fields gets the defaults for the rest (core SavedSettings included).
        std::fs::write(
            &path,
            r#"{ "pairs": { "AA:BB:CC:DD:EE:FF": { "name": "X" } } }"#,
        )
        .expect("partial");
        let pair = load(&path)
            .0
            .pairs
            .remove("AA:BB:CC:DD:EE:FF")
            .expect("pair");
        assert_eq!(pair.host, HostSettings::default());
        assert_eq!(pair.saved, SavedSettings::default());
        std::fs::write(&path, "{ broken").expect("broken");
        assert_eq!(load(&path), (Settings::default(), true));
    }
}
