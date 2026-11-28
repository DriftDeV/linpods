// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! linpods-core state -> protocol.ts messages (MessageWriter in Ui/Protocol.cs), page commands -> AAP settings
//! (TrayApp.Commands.cs). Pure functions.

use linpods_core::aap;
use linpods_core::models::{self, AirPodsModel};
use linpods_core::state::{self as core, DeviceState, caps};

use crate::desktop::tray::{Device as TrayDevice, Glyph};
use crate::protocol::{
    Art, Batteries, Battery, Capability, Conn, Device, Ear, EarState, HeartRate, HoldDuration,
    HostToMain, ListeningMode, MicCatalog, MicConfig, MicMode, MicOption, MicSide, Offer,
    PressSpeed, Saved, Settings, State, ToggleName, UiToHost, Weight,
};
use crate::rules;
use crate::store::Pair;

/// Model of a session: its 0x1D (or product ID) model number, else the unknown model.
pub fn model(state: Option<&DeviceState>) -> &'static AirPodsModel {
    state
        .and_then(|s| s.model_number.as_deref())
        .and_then(models::from_model_number)
        .unwrap_or(&models::UNKNOWN)
}

fn battery(b: Option<core::Battery>) -> Option<Battery> {
    let b = b?;
    Some(Battery {
        pct: b.percent?,
        charging: b.status == core::BatteryStatus::Charging,
    })
}

pub fn batteries(b: &core::Batteries) -> Batteries {
    Batteries {
        left: battery(b.left),
        right: battery(b.right),
        case: battery(b.case),
        headphone: battery(b.headphone),
    }
}

// OutOfEar is "out"; Unknown is null (Protocol.cs WriteEar).
fn ear(e: Option<core::EarStatus>) -> Option<Ear> {
    match e? {
        core::EarStatus::InEar => Some(Ear::InEar),
        core::EarStatus::OutOfEar => Some(Ear::Out),
        core::EarStatus::InCase => Some(Ear::InCase),
        core::EarStatus::Disconnected => Some(Ear::Disconnected),
        core::EarStatus::Unknown => None,
    }
}

pub fn listening_mode(mode: Option<core::NoiseControl>) -> Option<ListeningMode> {
    Some(match mode? {
        core::NoiseControl::Off => ListeningMode::Off,
        core::NoiseControl::NoiseCancellation => ListeningMode::NoiseCancellation,
        core::NoiseControl::Transparency => ListeningMode::Transparency,
        core::NoiseControl::Adaptive => ListeningMode::Adaptive,
    })
}

// Setting 0x01: 0 automatic, 1 right, 2 left (DeviceState.cs MicSide).
fn mic_side(value: Option<u8>) -> Option<MicSide> {
    match value? {
        0 => Some(MicSide::Automatic),
        1 => Some(MicSide::Right),
        2 => Some(MicSide::Left),
        _ => None,
    }
}

fn press_speed(value: Option<u8>) -> Option<PressSpeed> {
    match value? {
        0 => Some(PressSpeed::Default),
        1 => Some(PressSpeed::Slower),
        2 => Some(PressSpeed::Slowest),
        _ => None,
    }
}

fn hold_duration(value: Option<u8>) -> Option<HoldDuration> {
    match value? {
        0 => Some(HoldDuration::Default),
        1 => Some(HoldDuration::Shorter),
        2 => Some(HoldDuration::Shortest),
        _ => None,
    }
}

/// Every device setting the page shows.
pub fn settings(s: &DeviceState) -> Settings {
    Settings {
        ear_detection: s.ear_detection,
        conversation_awareness: s.conversation_awareness,
        personalized_volume: s.personalized_volume,
        one_bud_anc: s.one_bud_anc,
        allow_off: s.allow_off,
        mic_side: mic_side(s.mic_side),
        press_speed: press_speed(s.press_speed),
        hold_duration: hold_duration(s.hold_duration),
        tone_volume: s.tone_volume,
        hearing_aid_enrolled: s.hearing_aid_enrolled,
        hearing_aid_enabled: s.hearing_aid_enabled,
        media_assist_calls: s.media_assist_calls,
        media_assist_media: s.media_assist_media,
    }
}

/// DeviceCapabilities bits in enum order (DeviceState.cs:32-54).
const CAPS: [(u32, Capability); 14] = [
    (caps::LISTENING_MODE, Capability::ListeningMode),
    (caps::ADAPTIVE, Capability::Adaptive),
    (caps::EAR_DETECTION, Capability::EarDetection),
    (
        caps::CONVERSATION_AWARENESS,
        Capability::ConversationAwareness,
    ),
    (caps::ONE_BUD_ANC, Capability::OneBudAnc),
    (caps::PERSONALIZED_VOLUME, Capability::PersonalizedVolume),
    (caps::ALLOW_OFF, Capability::AllowOff),
    (caps::MIC_SIDE, Capability::MicSide),
    (caps::PRESS_SPEED, Capability::PressSpeed),
    (caps::HOLD_DURATION, Capability::HoldDuration),
    (caps::TONE_VOLUME, Capability::ToneVolume),
    (caps::HEARING_AID, Capability::HearingAid),
    (caps::HEART_RATE, Capability::HeartRate),
    (caps::MEDIA_ASSIST, Capability::MediaAssist),
];

/// Protocol.cs WriteCaps. ponytail: no "hdVoice" (HD voice is after M1), so non-H2 models show the mic as unsupported.
pub fn capabilities(bits: u32, model: &AirPodsModel) -> Vec<Capability> {
    let mut list: Vec<Capability> = CAPS
        .iter()
        .filter(|(bit, _)| bits & bit != 0)
        .map(|&(_, c)| c)
        .collect();
    if model.single_battery {
        list.push(Capability::SingleBattery);
    }
    if !model.stereo_mic {
        list.push(Capability::NoStereoMic);
    }
    list
}

/// The "state" value of the attached pair (Protocol.cs WriteState).
pub fn state(s: &DeviceState) -> State {
    State {
        settings: settings(s),
        battery: batteries(&s.battery),
        ear: EarState {
            left: ear(s.left_ear),
            right: ear(s.right_ear),
        },
        listening_mode: listening_mode(s.noise_control),
        heart_rate: heart_rate(s.heart_rate),
        heart_rate_bpm: s.heart_rate_bpm,
        caps: capabilities(s.capabilities, model(Some(s))),
        // A session without an answer closes in linpods-core, so there is no NoResponse status here.
        checking: !s.initial_report_done,
        ready: s.ready,
    }
}

fn heart_rate(h: core::HeartRateStatus) -> HeartRate {
    match h {
        core::HeartRateStatus::Off => HeartRate::Off,
        core::HeartRateStatus::Starting => HeartRate::Starting,
        core::HeartRateStatus::Streaming => HeartRate::Streaming,
        core::HeartRateStatus::NoReading => HeartRate::NoReading,
        core::HeartRateStatus::Failed => HeartRate::Failed,
    }
}

/// The messages that carry what changed between two states (TrayApp.cs SendStateDeltas).
pub fn state_deltas(old: &State, new: &State) -> Vec<HostToMain> {
    let mut out = Vec::new();
    if old.battery != new.battery {
        out.push(HostToMain::Battery {
            battery: new.battery,
        });
    }
    if old.ear != new.ear {
        out.push(HostToMain::Ear { ear: new.ear });
    }
    if old.listening_mode != new.listening_mode {
        out.push(HostToMain::ListeningMode {
            listening_mode: new.listening_mode,
        });
    }
    if old.settings != new.settings {
        out.push(HostToMain::Settings {
            settings: new.settings.clone(),
        });
    }
    if (old.heart_rate, old.heart_rate_bpm) != (new.heart_rate, new.heart_rate_bpm) {
        out.push(HostToMain::HeartRate {
            heart_rate: new.heart_rate,
            heart_rate_bpm: new.heart_rate_bpm,
        });
    }
    if old.caps != new.caps {
        out.push(HostToMain::Caps {
            caps: new.caps.clone(),
        });
    }
    if (old.checking, old.ready) != (new.checking, new.ready) {
        out.push(HostToMain::Checking {
            checking: new.checking,
            ready: new.ready,
        });
    }
    out
}

fn art(model: &AirPodsModel) -> Art {
    match model.art {
        "pro" => Art::Pro,
        "airpods4" => Art::Airpods4,
        "max" => Art::Max,
        _ => Art::Airpods,
    }
}

// Setting 0x1A bits in protocol order (Protocol.cs StemModeOrder).
const STEM_MODES: [(u8, ListeningMode); 4] = [
    (0x01, ListeningMode::Off),
    (0x02, ListeningMode::NoiseCancellation),
    (0x04, ListeningMode::Transparency),
    (0x08, ListeningMode::Adaptive),
];

/// One Device of the "devices" list (Protocol.cs WriteDevice): the stored pair, and the session's state when attached.
/// `batteries`: the nearby advert's, for a pair connected elsewhere.
pub fn device(
    address: &str,
    pair: &Pair,
    conn: Conn,
    state: Option<&DeviceState>,
    batteries: Option<&core::Batteries>,
) -> Device {
    let number = state
        .and_then(|s| s.model_number.as_deref())
        .or(pair.model.as_deref());
    let model = number
        .and_then(models::from_model_number)
        .unwrap_or(&models::UNKNOWN);
    let bits = state.map_or(pair.capabilities | model.capabilities, |s| s.capabilities);
    let mut saved = pair.pod.clone();
    saved.settings.ear_detection = Some(pair.saved.ear_detection);
    saved.settings.allow_off = Some(pair.saved.allow_off);
    saved.settings.mic_side = mic_side(Some(pair.saved.mic_side));
    Device {
        id: address.to_string(),
        name: pair.name.clone(),
        model: model.name.to_string(),
        art: art(model),
        caps: capabilities(bits, model),
        conn,
        has_keys: pair.saved.keys.is_some(),
        batteries: batteries.map(self::batteries),
        host: pair.host,
        stem_modes: STEM_MODES
            .iter()
            .filter(|(bit, _)| pair.saved.stem_modes & bit != 0)
            .map(|&(_, m)| m)
            .collect(),
        saved,
    }
}

/// The page's stem names as the 0x1A mask.
pub fn stem_mask(modes: &[ListeningMode]) -> u8 {
    STEM_MODES
        .iter()
        .filter(|(_, m)| modes.contains(m))
        .fold(0, |mask, (bit, _)| mask | bit)
}

/// The device's own values to show while a later session checks them.
pub fn pod(s: &DeviceState) -> Saved {
    Saved {
        settings: settings(s),
        listening_mode: listening_mode(s.noise_control),
    }
}

fn mic_options(options: &[linpods_dsp::MicOption]) -> Vec<MicOption> {
    use linpods_dsp::Weight as W;
    options
        .iter()
        .map(|o| MicOption {
            id: o.id.clone(),
            name: o.name.clone(),
            weight: match o.weight {
                W::Light => Weight::Light,
                W::Medium => Weight::Medium,
                W::Heavy => Weight::Heavy,
                W::VeryHeavy => Weight::VeryHeavy,
            },
            threads: o.threads,
            mmacs: o.mmacs.round() as u32,
            latency_ms: o.latency_ms,
        })
        .collect()
}

/// init.micCatalog: only installed models; empty lists make the pages point at scripts/fetch-models.sh.
pub fn catalog(c: &linpods_dsp::Catalog) -> MicCatalog {
    MicCatalog {
        standard: mic_options(&c.standard),
        voice_isolation: mic_options(&c.voice_isolation),
        wide_spectrum: mic_options(&c.wide_spectrum),
        enhancement: mic_options(&c.enhancement),
    }
}

/// The model of `mode` in the config.
pub fn mic_model(config: &MicConfig, mode: MicMode) -> &str {
    match mode {
        MicMode::Standard => &config.models.standard,
        MicMode::VoiceIsolation => &config.models.voice_isolation,
        MicMode::WideSpectrum => &config.models.wide_spectrum,
    }
}

pub fn offer(address: &str, name: &str, o: &rules::Offer) -> Offer {
    Offer {
        id: address.to_string(),
        name: name.to_string(),
        art: art(o.model),
        batteries: batteries(&o.batteries),
        state: o.state,
    }
}

/// TrayApp.UpdateTray: the battery the icon shows. Max: the headphone; buds both in the case or unreported: the case;
/// else the lower bud.
pub fn glyph(state: Option<&DeviceState>, mic_live: bool) -> Glyph {
    let Some(s) = state else {
        return Glyph::default();
    };
    let b = &s.battery;
    let pct = |x: Option<core::Battery>| x.and_then(|x| x.percent);
    let (shown, device) = if pct(b.headphone).is_some() || model(Some(s)).single_battery {
        (b.headphone, TrayDevice::Max)
    } else {
        let in_case = s.left_ear == Some(core::EarStatus::InCase)
            && s.right_ear == Some(core::EarStatus::InCase);
        let reported = pct(b.left).is_some() || pct(b.right).is_some();
        if (in_case || !reported) && pct(b.case).is_some() {
            (b.case, TrayDevice::Case)
        } else {
            let left_lower =
                pct(b.right).is_none() || pct(b.left).is_some_and(|l| Some(l) <= pct(b.right));
            (if left_lower { b.left } else { b.right }, TrayDevice::Buds)
        }
    };
    Glyph {
        light_panel: false,
        connected: true,
        device,
        level: pct(shown),
        charging: shown.is_some_and(|x| x.status == core::BatteryStatus::Charging),
        mic: mic_live,
    }
}

fn toggle_id(name: ToggleName) -> u8 {
    match name {
        ToggleName::EarDetection => aap::EAR_DETECTION,
        ToggleName::ConversationAwareness => aap::CONVERSATION_AWARENESS,
        ToggleName::PersonalizedVolume => aap::PERSONALIZED_VOLUME,
        ToggleName::OneBudAnc => aap::ONE_BUD_ANC,
        ToggleName::AllowOff => aap::ALLOW_OFF,
    }
}

/// The 0x09 setting (id, value) a page command writes; None for anything that is not a device setting.
pub fn setting(message: &UiToHost) -> Option<(u8, u8)> {
    Some(match *message {
        UiToHost::SetListeningMode { mode } => (
            aap::LISTENING_MODE,
            match mode {
                ListeningMode::Off => core::NoiseControl::Off,
                ListeningMode::NoiseCancellation => core::NoiseControl::NoiseCancellation,
                ListeningMode::Transparency => core::NoiseControl::Transparency,
                ListeningMode::Adaptive => core::NoiseControl::Adaptive,
            } as u8,
        ),
        UiToHost::SetToggle { name, value } => (toggle_id(name), aap::bool_byte(value)),
        UiToHost::SetMicSide { side } => (
            aap::MIC_SIDE,
            match side {
                MicSide::Automatic => 0,
                MicSide::Right => 1,
                MicSide::Left => 2,
            },
        ),
        UiToHost::SetPressSpeed { value } => (aap::PRESS_SPEED, value as u8),
        UiToHost::SetHoldDuration { value } => (aap::HOLD_DURATION, value as u8),
        // The AirPods reject tone volumes below 15% (TrayApp.Commands.cs setToneVolume).
        UiToHost::SetToneVolume { value } => (aap::TONE_VOLUME, value.clamp(15, 100)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// AirPods Pro 2, both buds in ears, left charging, case absent, ANC on.
    fn sample() -> DeviceState {
        let mut s = DeviceState::default();
        s.ready = true;
        s.initial_report_done = true;
        s.model_number = Some("A2698".into());
        s.model_name = Some("AirPods Pro 2".into());
        s.capabilities =
            caps::LISTENING_MODE | caps::ADAPTIVE | caps::EAR_DETECTION | caps::MIC_SIDE;
        s.left_ear = Some(core::EarStatus::InEar);
        s.right_ear = Some(core::EarStatus::OutOfEar);
        s.noise_control = Some(core::NoiseControl::NoiseCancellation);
        s.ear_detection = Some(true);
        s.conversation_awareness = Some(false);
        s.mic_side = Some(2);
        s.press_speed = Some(1);
        s.tone_volume = Some(70);
        s.stem_modes = Some(0x06);
        s.battery.left = Some(core::Battery {
            percent: Some(80),
            status: core::BatteryStatus::Charging,
        });
        s.battery.right = Some(core::Battery {
            percent: Some(75),
            status: core::BatteryStatus::Discharging,
        });
        s.battery.case = Some(core::Battery {
            percent: None,
            status: core::BatteryStatus::Disconnected,
        });
        s
    }

    #[test]
    fn maps_state_to_protocol_json() {
        let json = serde_json::to_value(HostToMain::State {
            state: Some(Box::new(state(&sample()))),
        })
        .unwrap();
        assert_eq!(
            json,
            json!({ "type": "state", "state": {
                "battery": { "left": { "pct": 80, "charging": true }, "right": { "pct": 75, "charging": false },
                             "case": null, "headphone": null },
                "ear": { "left": "inEar", "right": "out" },
                "listeningMode": "noiseCancellation",
                "earDetection": true, "conversationAwareness": false, "personalizedVolume": null, "oneBudAnc": null,
                "allowOff": null, "micSide": "left", "pressSpeed": "slower", "holdDuration": null, "toneVolume": 70,
                "hearingAidEnrolled": null, "hearingAidEnabled": false, "mediaAssistCalls": null,
                "mediaAssistMedia": null,
                "heartRate": "off", "heartRateBpm": null,
                "caps": ["listeningMode", "adaptive", "earDetection", "micSide"],
                "checking": false, "ready": true,
            } })
        );
    }

    #[test]
    fn maps_caps_battery_and_listening_mode_edges() {
        // AirPods Max 1: single battery, no stereo mic.
        let max = models::from_model_number("A2096").unwrap();
        assert_eq!(
            capabilities(caps::TONE_VOLUME | caps::LISTENING_MODE, max),
            vec![
                Capability::ListeningMode,
                Capability::ToneVolume,
                Capability::SingleBattery,
                Capability::NoStereoMic
            ]
        );
        assert_eq!(capabilities(0, &models::UNKNOWN), vec![]);
        assert_eq!(
            battery(Some(core::Battery {
                percent: None,
                status: core::BatteryStatus::Charging
            })),
            None
        );
        assert_eq!(
            listening_mode(Some(core::NoiseControl::Adaptive)),
            Some(ListeningMode::Adaptive)
        );
        assert_eq!(listening_mode(None), None);
        assert_eq!(ear(Some(core::EarStatus::Unknown)), None);
        assert_eq!(model(None).name, "AirPods");
    }

    #[test]
    fn state_deltas_carry_only_changes() {
        let old = state(&sample());
        assert!(state_deltas(&old, &old).is_empty());
        let mut s = sample();
        s.battery.right = Some(core::Battery {
            percent: Some(74),
            status: core::BatteryStatus::Discharging,
        });
        s.noise_control = Some(core::NoiseControl::Transparency);
        s.initial_report_done = false;
        let deltas = state_deltas(&old, &state(&s));
        let types: Vec<String> = deltas
            .iter()
            .map(|m| {
                serde_json::to_value(m).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(types, ["battery", "listeningMode", "checking"]);
        assert_eq!(
            serde_json::to_value(&deltas[1]).unwrap(),
            json!({ "type": "listeningMode", "listeningMode": "transparency" })
        );
        s.mic_side = Some(0);
        s.capabilities |= caps::PRESS_SPEED;
        let types: Vec<String> = state_deltas(&old, &state(&s))
            .iter()
            .map(|m| {
                serde_json::to_value(m).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            types,
            ["battery", "listeningMode", "settings", "caps", "checking"]
        );
    }

    #[test]
    fn maps_device_for_the_list() {
        let mut pair = Pair {
            name: "My AirPods".into(),
            ..Pair::default()
        };
        pair.saved.stem_modes = 0x0A;
        pair.saved.allow_off = true;
        pair.host.duck_percent = 25;
        let attached = device(
            "AA:BB:CC:DD:EE:FF",
            &pair,
            Conn::Connected,
            Some(&sample()),
            None,
        );
        assert_eq!(attached.model, "AirPods Pro 2");
        assert_eq!(attached.art, Art::Pro);
        assert_eq!(
            attached.stem_modes,
            vec![ListeningMode::NoiseCancellation, ListeningMode::Adaptive]
        );
        assert_eq!(stem_mask(&attached.stem_modes), 0x0A);
        let json = serde_json::to_value(&attached).unwrap();
        assert_eq!(json["id"], "AA:BB:CC:DD:EE:FF");
        assert_eq!(json["name"], "My AirPods");
        assert_eq!(json["conn"], "connected");
        assert_eq!(json["hasKeys"], false);
        assert_eq!(json["batteries"], serde_json::Value::Null);
        assert_eq!(json["host"]["duckPercent"], 25);
        assert_eq!(json["saved"]["allowOff"], true);
        assert_eq!(json["saved"]["micSide"], "automatic");
        // Not attached: the stored model; elsewhere: the advert's batteries.
        pair.model = Some("A2096".into());
        let advert = core::Batteries {
            headphone: Some(core::Battery {
                percent: Some(60),
                status: core::BatteryStatus::Discharging,
            }),
            ..Default::default()
        };
        let away = device(
            "AA:BB:CC:DD:EE:FF",
            &pair,
            Conn::Elsewhere,
            None,
            Some(&advert),
        );
        assert_eq!((away.model.as_str(), away.art), ("AirPods Max 1", Art::Max));
        assert_eq!(
            away.batteries.and_then(|b| b.headphone).map(|b| b.pct),
            Some(60)
        );
        assert!(away.caps.contains(&Capability::SingleBattery));
        let unknown = device(
            "AA:BB:CC:DD:EE:FF",
            &Pair::default(),
            Conn::Connecting,
            None,
            None,
        );
        assert_eq!(
            (unknown.model.as_str(), unknown.art, unknown.caps.len()),
            ("AirPods", Art::Airpods, 0)
        );
    }

    #[test]
    fn maps_tray_glyph_and_catalog() {
        let mut s = sample();
        // Left 80 charging, right 75: the lower bud.
        assert_eq!(
            glyph(Some(&s), true),
            Glyph {
                connected: true,
                level: Some(75),
                mic: true,
                ..Glyph::default()
            }
        );
        s.left_ear = Some(core::EarStatus::InCase);
        s.right_ear = Some(core::EarStatus::InCase);
        s.battery.case = Some(core::Battery {
            percent: Some(40),
            status: core::BatteryStatus::Charging,
        });
        let case = glyph(Some(&s), false);
        assert_eq!(
            (case.device, case.level, case.charging),
            (TrayDevice::Case, Some(40), true)
        );
        assert_eq!(glyph(None, true), Glyph::default());
        let c = catalog(&linpods_dsp::catalog(std::path::Path::new("/nonexistent")));
        assert!(c.standard.is_empty() && c.voice_isolation.is_empty());
        assert_eq!(
            c.wide_spectrum
                .iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>(),
            ["webrtc-ns", "wiener", "raw"]
        );
        assert_eq!(c.enhancement.len(), 3);
    }

    #[test]
    fn maps_commands_to_session_settings() {
        let parse = |v: serde_json::Value| setting(&serde_json::from_value(v).unwrap());
        assert_eq!(
            parse(json!({ "type": "setListeningMode", "mode": "adaptive" })),
            Some((0x0D, 4))
        );
        assert_eq!(
            parse(json!({ "type": "setListeningMode", "mode": "off" })),
            Some((0x0D, 1))
        );
        assert_eq!(
            parse(json!({ "type": "setToggle", "name": "earDetection", "value": false })),
            Some((0x0A, 2))
        );
        assert_eq!(
            parse(json!({ "type": "setToggle", "name": "allowOff", "value": true })),
            Some((0x34, 1))
        );
        assert_eq!(
            parse(json!({ "type": "setToggle", "name": "conversationAwareness", "value": true })),
            Some((0x28, 1))
        );
        assert_eq!(
            parse(json!({ "type": "setMicSide", "side": "left" })),
            Some((0x01, 2))
        );
        assert_eq!(
            parse(json!({ "type": "setMicSide", "side": "right" })),
            Some((0x01, 1))
        );
        assert_eq!(
            parse(json!({ "type": "setMicSide", "side": "automatic" })),
            Some((0x01, 0))
        );
        assert_eq!(
            parse(json!({ "type": "setPressSpeed", "value": "slowest" })),
            Some((0x17, 2))
        );
        assert_eq!(
            parse(json!({ "type": "setHoldDuration", "value": "shorter" })),
            Some((0x18, 1))
        );
        assert_eq!(
            parse(json!({ "type": "setToneVolume", "value": 5 })),
            Some((0x1F, 15))
        );
        assert_eq!(parse(json!({ "type": "setTheme", "theme": "dark" })), None);
    }
}
