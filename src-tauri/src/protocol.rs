// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! The messages of `ui/src/protocol.ts` as serde types, field for field as `Ui/Protocol.cs` writes them:
//! every field present, `null` (not absent) where the TypeScript type is `| null`.
//! Host -> page: [`HostToMain`], [`HostToPopup`], [`HostToOsd`]. Page -> host: [`UiToHost`], one enum for the
//! three pages (their message types are distinct; `ready` carries the page).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub type DeviceId = String;

/// A string union of protocol.ts: lower-camel names of the variants.
macro_rules! string_enum {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        #[allow(clippy::enum_variant_names)] // The names are the wire's.
        pub enum $name { $($variant),+ }
    };
}

string_enum!(Ear {
    InEar,
    Out,
    InCase,
    Disconnected
});
string_enum!(Art {
    Pro,
    Airpods4,
    Airpods,
    Max
});
string_enum!(Capability {
    ListeningMode,
    Adaptive,
    EarDetection,
    ConversationAwareness,
    OneBudAnc,
    PersonalizedVolume,
    AllowOff,
    MicSide,
    PressSpeed,
    HoldDuration,
    ToneVolume,
    HearingAid,
    MediaAssist,
    HeartRate,
    SingleBattery,
    NoStereoMic,
    HdVoice,
});
string_enum!(Conn {
    Connected,
    Connecting,
    Reconnecting,
    NotConnected,
    Elsewhere,
    AttachFailed
});
string_enum!(MicMode {
    Standard,
    VoiceIsolation,
    WideSpectrum
});
string_enum!(MicSlot { Mode, Enhancement });
string_enum!(StageLoad {
    Loading,
    Ready,
    Failed
});
string_enum!(Weight {
    Light,
    Medium,
    Heavy,
    VeryHeavy
});
string_enum!(ListeningMode {
    Off,
    NoiseCancellation,
    Transparency,
    Adaptive
});
/// Same names as [`ListeningMode`] in protocol.ts.
pub type StemMode = ListeningMode;
string_enum!(MicSide {
    Automatic,
    Left,
    Right
});
string_enum!(PressSpeed {
    Default,
    Slower,
    Slowest
});
string_enum!(HoldDuration {
    Default,
    Shorter,
    Shortest
});
string_enum!(HeartRate {
    Off,
    Starting,
    Streaming,
    NoReading,
    Failed
});
string_enum!(ToggleName {
    EarDetection,
    ConversationAwareness,
    PersonalizedVolume,
    OneBudAnc,
    AllowOff
});
string_enum!(Theme { Light, Dark, Auto });
string_enum!(MicStatus {
    NotActive,
    Starting,
    Live,
    Problem,
    Unsupported
});
string_enum!(ToastId {
    NoResponse,
    ConnectFailed,
    BluetoothOff,
    MicFailed,
    LowLatencyFailed,
    HandsFreeFailed,
    DisconnectFailed,
    MicModelFailed,
    MicModeStopped,
    SettingsReset,
    ServiceDown,
    RestartToFinish,
    BluetoothNative,
    UpdateFailed,
});
string_enum!(UpdateStatus {
    Idle,
    Checking,
    Downloading,
    Ready,
    Installing
});
string_enum!(OfferState {
    Offer,
    Connecting,
    Connected,
    Failed
});
string_enum!(MixerFlow { Input, Output });
string_enum!(MixerState {
    Active,
    Disabled,
    NotPresent,
    Unplugged
});
string_enum!(HotkeyStatus {
    Ok,
    Toggle,
    Conflict,
    Taken,
    Reserved
});
string_enum!(OsdTone {
    On,
    Off,
    Mode,
    Fail,
    Pending
});
string_enum!(Page { Main, Popup, Osd });
string_enum!(MediaAssistName { Calls, Media });
string_enum!(MixerFilterName {
    Disconnected,
    Disabled
});
string_enum!(LegalName { License, Notices });

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HotkeyAction {
    #[serde(rename = "noise.cycle")]
    NoiseCycle,
    #[serde(rename = "noise.off")]
    NoiseOff,
    #[serde(rename = "noise.transparency")]
    NoiseTransparency,
    #[serde(rename = "noise.adaptive")]
    NoiseAdaptive,
    #[serde(rename = "noise.noiseCancellation")]
    NoiseNoiseCancellation,
    #[serde(rename = "mic.cycle")]
    MicCycle,
    #[serde(rename = "mic.standard")]
    MicStandard,
    #[serde(rename = "mic.voiceIsolation")]
    MicVoiceIsolation,
    #[serde(rename = "mic.wideSpectrum")]
    MicWideSpectrum,
    #[serde(rename = "mixer.on")]
    MixerOn,
    #[serde(rename = "mixer.off")]
    MixerOff,
    #[serde(rename = "lowLatency.on")]
    LowLatencyOn,
    #[serde(rename = "lowLatency.off")]
    LowLatencyOff,
    #[serde(rename = "lowLatencyMic.on")]
    LowLatencyMicOn,
    #[serde(rename = "lowLatencyMic.off")]
    LowLatencyMicOff,
    #[serde(rename = "handsFree.on")]
    HandsFreeOn,
    #[serde(rename = "handsFree.off")]
    HandsFreeOff,
    #[serde(rename = "conversation.on")]
    ConversationOn,
    #[serde(rename = "conversation.off")]
    ConversationOff,
    #[serde(rename = "hearingAid.on")]
    HearingAidOn,
    #[serde(rename = "hearingAid.off")]
    HearingAidOff,
    #[serde(rename = "mediaAssist.on")]
    MediaAssistOn,
    #[serde(rename = "mediaAssist.off")]
    MediaAssistOff,
    #[serde(rename = "connection.on")]
    ConnectionOn,
    #[serde(rename = "connection.off")]
    ConnectionOff,
    #[serde(rename = "window.toggle")]
    WindowToggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Battery {
    pub pct: u8,
    pub charging: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batteries {
    pub left: Option<Battery>,
    pub right: Option<Battery>,
    pub case: Option<Battery>,
    pub headphone: Option<Battery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarState {
    pub left: Option<Ear>,
    pub right: Option<Ear>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSettings {
    pub disable_hands_free: bool,
    pub low_latency: bool,
    pub low_latency_mic: bool,
    pub mic_mode: MicMode,
    pub duck_percent: u8,
    pub hd_voice: bool,
}

/// SettingsStore.cs HostSettings defaults.
impl Default for HostSettings {
    fn default() -> HostSettings {
        HostSettings {
            disable_hands_free: true,
            low_latency: false,
            low_latency_mic: false,
            mic_mode: MicMode::Standard,
            duck_percent: 40,
            hd_voice: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MicOption {
    pub id: String,
    pub name: String,
    pub weight: Weight,
    pub threads: u32,
    pub mmacs: u32,
    pub latency_ms: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MicCatalog {
    pub standard: Vec<MicOption>,
    pub voice_isolation: Vec<MicOption>,
    pub wide_spectrum: Vec<MicOption>,
    pub enhancement: Vec<MicOption>,
}

/// `Record<MicMode, string>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MicModels {
    pub standard: String,
    pub voice_isolation: String,
    pub wide_spectrum: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicConfig {
    pub modes: Vec<MicMode>,
    pub models: MicModels,
    pub enhancement: Option<String>,
}

/// Device-side settings (protocol.ts `Settings`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub ear_detection: Option<bool>,
    pub conversation_awareness: Option<bool>,
    pub personalized_volume: Option<bool>,
    pub one_bud_anc: Option<bool>,
    pub allow_off: Option<bool>,
    pub mic_side: Option<MicSide>,
    pub press_speed: Option<PressSpeed>,
    pub hold_duration: Option<HoldDuration>,
    pub tone_volume: Option<u8>,
    pub hearing_aid_enrolled: Option<bool>,
    pub hearing_aid_enabled: bool,
    pub media_assist_calls: Option<bool>,
    pub media_assist_media: Option<bool>,
}

/// The settings remembered for a pair (protocol.ts `Saved`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    #[serde(flatten)]
    pub settings: Settings,
    pub listening_mode: Option<ListeningMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: DeviceId,
    pub name: String,
    pub model: String,
    pub art: Art,
    pub caps: Vec<Capability>,
    pub conn: Conn,
    pub has_keys: bool,
    pub batteries: Option<Batteries>,
    pub host: HostSettings,
    pub stem_modes: Vec<StemMode>,
    pub saved: Saved,
}

/// The attached pair's state (protocol.ts `State`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(flatten)]
    pub settings: Settings,
    pub battery: Batteries,
    pub ear: EarState,
    pub listening_mode: Option<ListeningMode>,
    pub heart_rate: HeartRate,
    pub heart_rate_bpm: Option<u8>,
    pub caps: Vec<Capability>,
    pub checking: bool,
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccentRamp {
    pub accent: String,
    pub dark1: String,
    pub dark2: String,
    pub dark3: String,
    pub light1: String,
    pub light2: String,
    pub light3: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Language {
    pub code: String,
    pub original_name: String,
    pub eng_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub version: String,
    pub available: Option<String>,
    pub status: UpdateStatus,
    pub checked: bool,
    pub auto: bool,
    pub dismissed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub id: DeviceId,
    pub name: String,
    pub art: Art,
    pub batteries: Batteries,
    pub state: OfferState,
}

/// protocol.ts `Labels`: the locale fields every init carries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Locale {
    pub labels: BTreeMap<String, String>,
    pub lang: String,
    pub rtl: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prefs {
    pub theme: Theme,
    pub use_accent: bool,
    pub accent: Option<AccentRamp>,
    pub visible: bool,
}

/// The `prefs` message: only the changed fields are present.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrefsChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_accent: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixerDevice {
    pub id: String,
    pub name: String,
    pub flow: MixerFlow,
    pub state: MixerState,
    pub on: bool,
    /// 0..100.
    pub volume: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mixer {
    pub devices: Vec<MixerDevice>,
    pub enabled: bool,
    pub hide_disconnected: bool,
    pub hide_disabled: bool,
}

/// vk: Windows virtual-key code; mods: Alt 1, Ctrl 2, Shift 4, Win 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub vk: u32,
    pub mods: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyItem {
    #[serde(flatten)]
    pub shortcut: Shortcut,
    pub action: HotkeyAction,
    pub char: Option<String>,
    pub status: HotkeyStatus,
    pub with: Vec<HotkeyAction>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkeys {
    pub sounds: bool,
    pub items: Vec<HotkeyItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsdItem {
    /// An `IconName` of ui/src/icons.tsx.
    pub icon: String,
    pub title: String,
    pub detail: String,
    pub tone: OsdTone,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MainInit {
    #[serde(flatten)]
    pub locale: Locale,
    #[serde(flatten)]
    pub prefs: Prefs,
    pub languages: Vec<Language>,
    /// "" = follow the system language.
    pub language: String,
    pub windows_language_name: String,
    pub startup: bool,
    pub first_run: bool,
    pub adapter_unsupported: bool,
    pub restart_pending: bool,
    pub update: UpdateInfo,
    pub devices: Vec<Device>,
    pub attached: Option<DeviceId>,
    pub selected: Option<DeviceId>,
    pub state: Option<State>,
    pub mic: MicStatus,
    pub mic_catalog: MicCatalog,
    pub mic_config: MicConfig,
    pub mixer: Mixer,
    pub hotkeys: Hotkeys,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PopupInit {
    #[serde(flatten)]
    pub locale: Locale,
    #[serde(flatten)]
    pub prefs: Prefs,
    pub offers: Vec<Offer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsdInit {
    #[serde(flatten)]
    pub locale: Locale,
    #[serde(flatten)]
    pub prefs: Prefs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HostToMain {
    Labels(Locale),
    Prefs(PrefsChange),
    Accent {
        accent: Option<AccentRamp>,
    },
    Visibility {
        visible: bool,
    },
    Init(Box<MainInit>),
    Devices {
        devices: Vec<Device>,
        attached: Option<DeviceId>,
    },
    State {
        state: Option<Box<State>>,
    },
    Battery {
        battery: Batteries,
    },
    Ear {
        ear: EarState,
    },
    ListeningMode {
        listening_mode: Option<ListeningMode>,
    },
    /// protocol.ts allows `Partial<Settings>`; the host always sends every field.
    Settings {
        settings: Settings,
    },
    HeartRate {
        heart_rate: HeartRate,
        heart_rate_bpm: Option<u8>,
    },
    Caps {
        caps: Vec<Capability>,
    },
    Checking {
        checking: bool,
        ready: bool,
    },
    HostSettings {
        id: DeviceId,
        host: HostSettings,
        hands_free_applying: bool,
    },
    Mic {
        status: MicStatus,
    },
    MicConfig {
        config: MicConfig,
    },
    MicStage {
        slot: MicSlot,
        id: Option<String>,
        state: StageLoad,
    },
    Mixer {
        mixer: Mixer,
    },
    Hotkeys {
        hotkeys: Hotkeys,
    },
    Update {
        update: UpdateInfo,
    },
    Adapter {
        unsupported: bool,
    },
    Restart {
        pending: bool,
    },
    Toast {
        toast: ToastId,
        device: Option<DeviceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum HostToPopup {
    Labels(Locale),
    Prefs(PrefsChange),
    Accent { accent: Option<AccentRamp> },
    Visibility { visible: bool },
    Init(Box<PopupInit>),
    Offers { offers: Vec<Offer> },
    Focus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum HostToOsd {
    Labels(Locale),
    Prefs(PrefsChange),
    Accent {
        accent: Option<AccentRamp>,
    },
    Visibility {
        visible: bool,
    },
    Init(Box<OsdInit>),
    Osd {
        seq: u64,
        items: Vec<OsdItem>,
    },
    /// The window has the reported size; the page answers `osdReady` once it painted.
    OsdPlaced,
}

/// `setHostSetting`'s `name` and `value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", content = "value", rename_all = "camelCase")]
pub enum HostSetting {
    DisableHandsFree(bool),
    LowLatency(bool),
    LowLatencyMic(bool),
    HdVoice(bool),
    MicMode(MicMode),
    DuckPercent(u8),
}

/// Every page -> host message (MainToHost, PopupToHost, OsdToHost).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UiToHost {
    Ready {
        page: Page,
    },
    // Main page.
    Connect {
        id: DeviceId,
    },
    Cancel {
        id: DeviceId,
    },
    Disconnect {
        id: DeviceId,
    },
    Reconnect {
        id: DeviceId,
    },
    SetListeningMode {
        mode: ListeningMode,
    },
    SetToggle {
        name: ToggleName,
        value: bool,
    },
    SetHeartRate {
        value: bool,
    },
    SetHearingAid {
        value: bool,
    },
    SetAccent {
        value: bool,
    },
    SetStartup {
        value: bool,
    },
    SetAutoUpdate {
        value: bool,
    },
    SetMixerEnabled {
        value: bool,
    },
    SetHotkeySounds {
        value: bool,
    },
    /// true while a hotkey is being recorded.
    RecordHotkey {
        value: bool,
    },
    /// The welcome page's content height in DIPs.
    FitHeight {
        height: f64,
    },
    /// null clears the hotkey.
    SetHotkey {
        name: HotkeyAction,
        value: Option<Shortcut>,
    },
    SetMediaAssist {
        name: MediaAssistName,
        value: bool,
    },
    SetMicSide {
        side: MicSide,
    },
    SetPressSpeed {
        value: PressSpeed,
    },
    SetHoldDuration {
        value: HoldDuration,
    },
    SetToneVolume {
        value: u8,
    },
    SetHostSetting {
        id: DeviceId,
        #[serde(flatten)]
        setting: HostSetting,
    },
    SetStemModes {
        id: DeviceId,
        modes: Vec<StemMode>,
    },
    SetMicModes {
        modes: Vec<MicMode>,
    },
    SetMicModel {
        mode: MicMode,
        name: String,
    },
    SetEnhancement {
        value: Option<String>,
    },
    SetMixerSource {
        id: String,
        value: bool,
    },
    /// Live while dragging, not saved.
    PreviewMixerVolume {
        id: String,
        value: u8,
    },
    /// On release, saved.
    SetMixerVolume {
        id: String,
        value: u8,
    },
    /// value = show.
    SetMixerFilter {
        name: MixerFilterName,
        value: bool,
    },
    SetTheme {
        theme: Theme,
    },
    SetLanguage {
        code: String,
    },
    OpenLegal {
        name: LegalName,
    },
    OpenBluetoothSettings,
    RetryBluetooth,
    CheckUpdate,
    UpdateNow,
    DismissUpdate,
    OpenReleaseNotes,
    OpenSupport,
    OpenAddDevice,
    GetStarted,
    RestartWindows,
    Minimize,
    Close,
    BeginDrag,
    // Popup page.
    PopupConnect {
        id: DeviceId,
    },
    PopupCancel,
    PopupDismiss {
        ids: Vec<DeviceId>,
    },
    PopupSize {
        height: f64,
    },
    // OSD page.
    OsdSize {
        width: f64,
        height: f64,
    },
    OsdReady,
    /// The seq of the notification that faded out.
    OsdHidden {
        value: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    /// Parses `sample` as `T`, writes it back and checks nothing was lost, renamed or added.
    fn round_trip<T: Serialize + DeserializeOwned + std::fmt::Debug>(sample: Value) {
        let parsed: T =
            serde_json::from_value(sample.clone()).unwrap_or_else(|e| panic!("{e}: {sample}"));
        let written = serde_json::to_value(&parsed).unwrap();
        assert_eq!(written, sample, "{parsed:?}");
    }

    fn batteries() -> Value {
        json!({ "left": { "pct": 80, "charging": false }, "right": { "pct": 75, "charging": true },
                "case": null, "headphone": null })
    }

    fn settings() -> Value {
        json!({ "earDetection": true, "conversationAwareness": false, "personalizedVolume": null,
                "oneBudAnc": true, "allowOff": false, "micSide": "automatic", "pressSpeed": "default",
                "holdDuration": "shortest", "toneVolume": 85, "hearingAidEnrolled": null,
                "hearingAidEnabled": false, "mediaAssistCalls": null, "mediaAssistMedia": true })
    }

    fn with(base: Value, extra: Value) -> Value {
        let mut map = base.as_object().unwrap().clone();
        map.extend(extra.as_object().unwrap().clone());
        Value::Object(map)
    }

    fn state() -> Value {
        with(
            settings(),
            json!({
                "battery": batteries(), "ear": { "left": "inEar", "right": "out" }, "listeningMode": "adaptive",
                "heartRate": "off", "heartRateBpm": null,
                "caps": ["listeningMode", "adaptive", "earDetection", "hdVoice"], "checking": false, "ready": true,
            }),
        )
    }

    fn host() -> Value {
        json!({ "disableHandsFree": false, "lowLatency": true, "lowLatencyMic": false, "micMode": "voiceIsolation",
                "duckPercent": 30, "hdVoice": false })
    }

    fn device() -> Value {
        json!({ "id": "AA:BB:CC:DD:EE:FF", "name": "AirPods Pro", "model": "AirPods Pro 2", "art": "pro",
                "caps": ["listeningMode", "noStereoMic"], "conn": "connected", "hasKeys": true, "batteries": null,
                "host": host(), "stemModes": ["off", "noiseCancellation"],
                "saved": with(settings(), json!({ "listeningMode": null })) })
    }

    fn locale() -> Value {
        json!({ "labels": { "app.name": "WPods", "common.back": "Back" }, "lang": "en-US", "rtl": false })
    }

    fn accent() -> Value {
        json!({ "accent": "#0078D4", "dark1": "#005A9E", "dark2": "#004275", "dark3": "#002642",
                "light1": "#429CE3", "light2": "#76B9ED", "light3": "#A6D8FF" })
    }

    fn prefs() -> Value {
        json!({ "theme": "auto", "useAccent": true, "accent": accent(), "visible": true })
    }

    fn update() -> Value {
        json!({ "version": "1.4.0", "available": "1.5.0", "status": "idle", "checked": true, "auto": true,
                "dismissed": null })
    }

    fn mic_config() -> Value {
        json!({ "modes": ["standard", "wideSpectrum"],
                "models": { "standard": "gtcrn-vd", "voiceIsolation": "dpdfnet8", "wideSpectrum": "webrtc-ns" },
                "enhancement": null })
    }

    fn mixer() -> Value {
        json!({ "devices": [{ "id": "{0.0.1}", "name": "Mic", "flow": "input", "state": "active", "on": true,
                              "volume": 100 }],
                "enabled": true, "hideDisconnected": false, "hideDisabled": true })
    }

    fn hotkeys() -> Value {
        json!({ "sounds": true, "items": [
            { "action": "noise.cycle", "vk": 78, "mods": 6, "char": null, "status": "ok", "with": [] },
            { "action": "mic.cycle", "vk": 186, "mods": 2, "char": ";", "status": "conflict",
              "with": ["window.toggle"] },
        ] })
    }

    fn offer() -> Value {
        json!({ "id": "AA:BB:CC:DD:EE:FF", "name": "AirPods", "art": "airpods4", "batteries": batteries(),
                "state": "offer" })
    }

    #[test]
    fn host_to_main_round_trips() {
        let option = json!({ "id": "gtcrn-vd", "name": "GTCRN-vd 16k + HB gain", "weight": "light", "threads": 1,
                             "mmacs": 55, "latencyMs": 35.5 });
        let init = with(
            with(json!({ "type": "init" }), locale()),
            with(
                prefs(),
                json!({
                    "languages": [{ "code": "en-US", "originalName": "English (US)", "engName": "English (US)" }],
                    "language": "", "windowsLanguageName": "English (United States)", "startup": false, "firstRun": true,
                    "adapterUnsupported": false, "restartPending": false, "update": update(), "devices": [device()],
                    "attached": "AA:BB:CC:DD:EE:FF", "selected": "AA:BB:CC:DD:EE:FF", "state": state(), "mic": "live",
                    "micCatalog": { "standard": [option], "voiceIsolation": [], "wideSpectrum": [], "enhancement": [] },
                    "micConfig": mic_config(), "mixer": mixer(), "hotkeys": hotkeys(),
                }),
            ),
        );
        for sample in [
            with(json!({ "type": "labels" }), locale()),
            json!({ "type": "prefs", "startup": true }),
            json!({ "type": "prefs", "theme": "dark", "useAccent": false }),
            json!({ "type": "accent", "accent": accent() }),
            json!({ "type": "accent", "accent": null }),
            json!({ "type": "visibility", "visible": false }),
            init,
            json!({ "type": "devices", "devices": [device()], "attached": null }),
            json!({ "type": "state", "state": state() }),
            json!({ "type": "state", "state": null }),
            json!({ "type": "battery", "battery": batteries() }),
            json!({ "type": "ear", "ear": { "left": null, "right": "inCase" } }),
            json!({ "type": "listeningMode", "listeningMode": "noiseCancellation" }),
            json!({ "type": "settings", "settings": settings() }),
            json!({ "type": "heartRate", "heartRate": "streaming", "heartRateBpm": 72 }),
            json!({ "type": "caps", "caps": ["singleBattery"] }),
            json!({ "type": "checking", "checking": true, "ready": false }),
            json!({ "type": "hostSettings", "id": "AA:BB:CC:DD:EE:FF", "host": host(), "handsFreeApplying": true }),
            json!({ "type": "mic", "status": "notActive" }),
            json!({ "type": "micConfig", "config": mic_config() }),
            json!({ "type": "micStage", "slot": "mode", "id": "dpdfnet8", "state": "loading" }),
            json!({ "type": "micStage", "slot": "enhancement", "id": null, "state": "ready" }),
            json!({ "type": "mixer", "mixer": mixer() }),
            json!({ "type": "hotkeys", "hotkeys": hotkeys() }),
            json!({ "type": "update", "update": update() }),
            json!({ "type": "adapter", "unsupported": true }),
            json!({ "type": "restart", "pending": false }),
            json!({ "type": "toast", "toast": "settingsReset", "device": null, "code": "S1" }),
            json!({ "type": "toast", "toast": "noResponse", "device": "AA:BB:CC:DD:EE:FF" }),
        ] {
            round_trip::<HostToMain>(sample);
        }
    }

    #[test]
    fn host_to_popup_and_osd_round_trip() {
        round_trip::<HostToPopup>(with(
            with(json!({ "type": "init", "offers": [offer()] }), locale()),
            prefs(),
        ));
        round_trip::<HostToPopup>(json!({ "type": "offers", "offers": [offer()] }));
        round_trip::<HostToPopup>(json!({ "type": "focus" }));
        round_trip::<HostToPopup>(json!({ "type": "visibility", "visible": true }));
        round_trip::<HostToOsd>(with(with(json!({ "type": "init" }), locale()), prefs()));
        round_trip::<HostToOsd>(json!({ "type": "osd", "seq": 7, "items": [
            { "icon": "anc", "title": "Noise Cancellation", "detail": "AirPods Pro", "tone": "mode" }] }));
        round_trip::<HostToOsd>(json!({ "type": "osdPlaced" }));
        round_trip::<HostToOsd>(json!({ "type": "prefs", "theme": "light" }));
    }

    #[test]
    fn ui_to_host_round_trips() {
        let id = "AA:BB:CC:DD:EE:FF";
        let mut samples = vec![
            json!({ "type": "ready", "page": "main" }),
            json!({ "type": "ready", "page": "popup" }),
            json!({ "type": "ready", "page": "osd" }),
            json!({ "type": "setListeningMode", "mode": "transparency" }),
            json!({ "type": "setToggle", "name": "conversationAwareness", "value": true }),
            json!({ "type": "fitHeight", "height": 612.5 }),
            json!({ "type": "setHotkey", "name": "window.toggle", "value": { "vk": 87, "mods": 9 } }),
            json!({ "type": "setHotkey", "name": "noise.off", "value": null }),
            json!({ "type": "setMediaAssist", "name": "calls", "value": false }),
            json!({ "type": "setMicSide", "side": "left" }),
            json!({ "type": "setPressSpeed", "value": "slowest" }),
            json!({ "type": "setHoldDuration", "value": "shorter" }),
            json!({ "type": "setToneVolume", "value": 60 }),
            json!({ "type": "setHostSetting", "id": id, "name": "lowLatencyMic", "value": true }),
            json!({ "type": "setHostSetting", "id": id, "name": "micMode", "value": "wideSpectrum" }),
            json!({ "type": "setHostSetting", "id": id, "name": "duckPercent", "value": 40 }),
            json!({ "type": "setStemModes", "id": id, "modes": ["off", "adaptive"] }),
            json!({ "type": "setMicModes", "modes": ["voiceIsolation"] }),
            json!({ "type": "setMicModel", "mode": "standard", "name": "gtcrn-hbpass" }),
            json!({ "type": "setEnhancement", "value": "appleInspired" }),
            json!({ "type": "setEnhancement", "value": null }),
            json!({ "type": "setMixerSource", "id": "{0.0.1}", "value": true }),
            json!({ "type": "previewMixerVolume", "id": "{0.0.1}", "value": 33 }),
            json!({ "type": "setMixerVolume", "id": "{0.0.1}", "value": 34 }),
            json!({ "type": "setMixerFilter", "name": "disconnected", "value": true }),
            json!({ "type": "setTheme", "theme": "dark" }),
            json!({ "type": "setLanguage", "code": "it-IT" }),
            json!({ "type": "openLegal", "name": "notices" }),
            json!({ "type": "popupConnect", "id": id }),
            json!({ "type": "popupCancel" }),
            json!({ "type": "popupDismiss", "ids": [id] }),
            json!({ "type": "popupSize", "height": 180.0 }),
            json!({ "type": "osdSize", "width": 320.0, "height": 72.0 }),
            json!({ "type": "osdReady" }),
            json!({ "type": "osdHidden", "value": 7 }),
        ];
        for kind in ["connect", "cancel", "disconnect", "reconnect"] {
            samples.push(json!({ "type": kind, "id": id }));
        }
        for kind in [
            "setHeartRate",
            "setHearingAid",
            "setAccent",
            "setStartup",
            "setAutoUpdate",
            "setMixerEnabled",
            "setHotkeySounds",
            "recordHotkey",
        ] {
            samples.push(json!({ "type": kind, "value": true }));
        }
        for kind in [
            "openBluetoothSettings",
            "retryBluetooth",
            "checkUpdate",
            "updateNow",
            "dismissUpdate",
            "openReleaseNotes",
            "openSupport",
            "openAddDevice",
            "getStarted",
            "restartWindows",
            "minimize",
            "close",
            "beginDrag",
        ] {
            samples.push(json!({ "type": kind }));
        }
        for sample in samples {
            round_trip::<UiToHost>(sample);
        }
    }

    #[test]
    fn ui_to_host_rejects_unknown_shapes() {
        for bad in [
            json!({ "type": "nope" }),
            json!({ "type": "setListeningMode", "mode": "loud" }),
            json!({ "type": "setHostSetting", "id": "x", "name": "micMode", "value": true }),
            json!({ "type": "setToneVolume", "value": 300 }),
            json!({ "page": "main" }),
        ] {
            assert!(
                serde_json::from_value::<UiToHost>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }
}
