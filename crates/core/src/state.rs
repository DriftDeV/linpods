// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! Device-reported state of one session (port of DeviceState.cs).

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::aap::{self, ProximityKeys};

/// Feature bits of [`DeviceState::capabilities`] (DeviceCapabilities, DeviceState.cs:32-54).
pub mod caps {
    /// Listening mode 0x0D: Off, Noise Cancellation, Transparency.
    pub const LISTENING_MODE: u32 = 1 << 0;
    /// Adaptive listening mode: strength 0x2E reported, or listening mode 4 seen.
    pub const ADAPTIVE: u32 = 1 << 1;
    pub const EAR_DETECTION: u32 = 1 << 2;
    pub const CONVERSATION_AWARENESS: u32 = 1 << 3;
    pub const ONE_BUD_ANC: u32 = 1 << 4;
    pub const PERSONALIZED_VOLUME: u32 = 1 << 5;
    pub const ALLOW_OFF: u32 = 1 << 6;
    pub const MIC_SIDE: u32 = 1 << 7;
    pub const PRESS_SPEED: u32 = 1 << 8;
    pub const HOLD_DURATION: u32 = 1 << 9;
    pub const TONE_VOLUME: u32 = 1 << 10;
    pub const HEARING_AID: u32 = 1 << 11;
    pub const HEART_RATE: u32 = 1 << 12;
    pub const MEDIA_ASSIST: u32 = 1 << 13;
}

/// Listening mode, setting 0x0D (ListeningMode, DeviceState.cs:64-70).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NoiseControl {
    Off = 1,
    NoiseCancellation = 2,
    Transparency = 3,
    Adaptive = 4,
}

impl NoiseControl {
    pub fn from_byte(value: u8) -> Option<NoiseControl> {
        match value {
            1 => Some(NoiseControl::Off),
            2 => Some(NoiseControl::NoiseCancellation),
            3 => Some(NoiseControl::Transparency),
            4 => Some(NoiseControl::Adaptive),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EarStatus {
    InEar,
    OutOfEar,
    InCase,
    Disconnected,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BatteryStatus {
    Unknown,
    Charging,
    Discharging,
    Disconnected,
}

/// Heart-rate stream state (HeartRateStatus, DeviceState.cs:147-156).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HeartRateStatus {
    #[default]
    Off,
    Starting,
    Streaming,
    /// No sensor reading after every start attempt.
    NoReading,
    /// A start packet could not be written.
    Failed,
}

/// One reported battery component; `percent` is None while the component is disconnected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Battery {
    pub percent: Option<u8>,
    pub status: BatteryStatus,
}

/// None = not reported or absent (AAP level 0xFF).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Batteries {
    pub left: Option<Battery>,
    pub right: Option<Battery>,
    pub case: Option<Battery>,
    /// Over-ear models (AirPods Max).
    pub headphone: Option<Battery>,
}

/// Device-reported state of one session; settings are None until reported or written.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceState {
    /// Handshake answered and init packets written.
    pub ready: bool,
    /// The initial settings report ended: 1 s after the first 0x09 setting.
    pub initial_report_done: bool,
    pub name: Option<String>,
    pub model_number: Option<String>,
    pub model_name: Option<String>,
    /// [`caps`] bits: reported on this session plus the model baseline.
    pub capabilities: u32,
    pub battery: Batteries,
    /// Null while the primary bud is unknown, and for over-ear models.
    pub left_ear: Option<EarStatus>,
    pub right_ear: Option<EarStatus>,
    pub noise_control: Option<NoiseControl>,
    pub ear_detection: Option<bool>,
    pub conversation_awareness: Option<bool>,
    pub personalized_volume: Option<bool>,
    pub one_bud_anc: Option<bool>,
    pub allow_off: Option<bool>,
    /// Setting 0x1A bitmask: 0x01 Off, 0x02 Noise Cancellation, 0x04 Transparency, 0x08 Adaptive.
    pub stem_modes: Option<u8>,
    /// Setting 0x01: 0 automatic, 1 right, 2 left.
    pub mic_side: Option<u8>,
    /// Setting 0x17: 0 default, 1 slower, 2 slowest.
    pub press_speed: Option<u8>,
    /// Setting 0x18: 0 default, 1 shorter, 2 shortest.
    pub hold_duration: Option<u8>,
    /// Setting 0x1F, 0..=100.
    pub tone_volume: Option<u8>,
    /// Setting 0x2C byte 7: Hearing Aid configured on the AirPods.
    pub hearing_aid_enrolled: Option<bool>,
    /// Hearing Aid enabled byte (0x2C byte 8) and Hearing Assist (0x33) both on (DeviceState.cs:259-260).
    pub hearing_aid_enabled: bool,
    /// Media Assist for calls: 0x53 calls flag and Hearing Assist both on; None until 0x53 is reported.
    pub media_assist_calls: Option<bool>,
    /// Media Assist for music and video: 0x53 media flag and Hearing Assist both on; None until 0x53 is reported.
    pub media_assist_media: Option<bool>,
    pub heart_rate: HeartRateStatus,
    pub heart_rate_bpm: Option<u8>,
    pub heart_rate_confidence: u8,
    /// A heart-rate reading arrived at least once in this session.
    pub heart_rate_available: bool,
    /// Raw 0x2C enabled byte (01 on, 02 off); None until reported.
    #[serde(skip)]
    pub(crate) hearing_aid_byte: Option<u8>,
    /// Raw Hearing Assist 0x33, shared by Hearing Aid and Media Assist.
    #[serde(skip)]
    pub(crate) hearing_assist: Option<bool>,
    /// Latest valid 0x53 record, replaced whole.
    #[serde(skip)]
    pub(crate) media_assist: Option<Vec<u8>>,
    /// Sent listening modes not yet reported back, oldest first: (id, mode) (DeviceState.cs:180-186).
    #[serde(skip)]
    sent_modes: Vec<(u32, u8)>,
    #[serde(skip)]
    sent_mode_id: u32,
    #[serde(skip)]
    sent_modes_until: Option<Instant>,
    /// Latest listening mode the device reported, applied or not; 0 = none yet.
    #[serde(skip)]
    device_mode: u8,
    /// `Session::apply_saved` wrote the saved settings.
    #[serde(skip)]
    pub(crate) saved_applied: bool,
    /// The session's listening-mode expiry task runs.
    #[serde(skip)]
    pub(crate) watching_modes: bool,
    #[serde(skip)]
    pub(crate) primary_ear: Option<EarStatus>,
    #[serde(skip)]
    pub(crate) secondary_ear: Option<EarStatus>,
    /// Battery component of the primary bud (aap::LEFT / RIGHT / HEADPHONE); 0 = unknown.
    #[serde(skip)]
    primary_pod: u8,
    #[serde(skip)]
    bud_role_seen: bool,
    #[serde(skip)]
    reported: u32,
    #[serde(skip)]
    baseline: u32,
}

/// How long sent listening modes wait for their reports, counted from the last request or report (DeviceState.cs:381).
pub(crate) const LISTENING_MODE_QUIET: Duration = Duration::from_secs(3);

/// Apple default stem cycle: Noise Cancellation and Transparency (SettingsStore.cs:158-159).
pub const DEFAULT_STEM_MODES: u8 = 0x06;

/// Host-side settings the AirPods keep per host and never report on attach; [`crate::Session::apply_saved`] writes
/// them on every attach (AapSession.cs:111-115, 780-801). Defaults per SettingsStore.cs:159, 352-357.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SavedSettings {
    pub ear_detection: bool,
    pub allow_off: bool,
    /// 0 automatic, 1 right, 2 left.
    pub mic_side: u8,
    /// Setting 0x1A bitmask, at least two of 0x01 Off, 0x02 NC, 0x04 Transparency, 0x08 Adaptive.
    pub stem_modes: u8,
    /// From [`crate::Session::proximity_keys`]; [`crate::nearby::scan`] needs them.
    pub keys: Option<ProximityKeys>,
}

impl Default for SavedSettings {
    fn default() -> SavedSettings {
        SavedSettings { ear_detection: true, allow_off: false, mic_side: 0, stem_modes: DEFAULT_STEM_MODES, keys: None }
    }
}

impl SavedSettings {
    /// Takes the host-side values the session wrote or the device reported (AapSession.cs:676-686, 1080-1103);
    /// true when any changed, i.e. time to store them. A no-op until `apply_saved` wrote the saved values, so the
    /// open-time defaults never overwrite them.
    pub fn update(&mut self, state: &DeviceState) -> bool {
        if !state.saved_applied {
            return false;
        }
        let before = self.clone();
        self.ear_detection = state.ear_detection.unwrap_or(self.ear_detection);
        self.allow_off = state.allow_off.unwrap_or(self.allow_off);
        self.mic_side = state.mic_side.unwrap_or(self.mic_side);
        self.stem_modes = state.stem_modes.filter(|&m| aap::is_valid_stem_modes(m)).unwrap_or(self.stem_modes);
        *self != before
    }
}

fn replace<T: PartialEq>(slot: &mut T, value: T) -> bool {
    if *slot == value {
        return false;
    }
    *slot = value;
    true
}

// 0xFF = never reported; WPods' Flag(): 1 = on, anything else = off (DeviceState.cs:496-501).
fn flag(value: u8) -> Option<bool> {
    (value != 0xFF).then_some(value == 1)
}

fn at_most_two(value: u8) -> Option<u8> {
    (value <= 2).then_some(value)
}

impl DeviceState {
    /// Applies one 0x09 setting; false when the id is not tracked or nothing changed (DeviceState.cs:246-257, Aap.cs:254-274).
    pub(crate) fn set_setting(&mut self, id: u8, value: u8) -> bool {
        match id {
            aap::LISTENING_MODE => replace(&mut self.noise_control, NoiseControl::from_byte(value)),
            aap::EAR_DETECTION => replace(&mut self.ear_detection, flag(value)),
            aap::CONVERSATION_AWARENESS => replace(&mut self.conversation_awareness, flag(value)),
            aap::PERSONALIZED_VOLUME => replace(&mut self.personalized_volume, flag(value)),
            aap::ONE_BUD_ANC => replace(&mut self.one_bud_anc, flag(value)),
            aap::ALLOW_OFF => replace(&mut self.allow_off, flag(value)),
            aap::STEM_MODES => replace(&mut self.stem_modes, (value != 0xFF).then_some(value)),
            aap::MIC_SIDE => replace(&mut self.mic_side, at_most_two(value)),
            aap::PRESS_SPEED => replace(&mut self.press_speed, at_most_two(value)),
            aap::HOLD_DURATION => replace(&mut self.hold_duration, at_most_two(value)),
            aap::TONE_VOLUME => replace(&mut self.tone_volume, (value != 0xFF).then_some(value.min(100))),
            aap::HEARING_AID => replace(&mut self.hearing_aid_enrolled, flag(value)),
            aap::HEARING_ASSIST => replace(&mut self.hearing_assist, flag(value)) | self.refresh_hearing(),
            _ => false,
        }
    }

    pub(crate) fn set_hearing_aid_byte(&mut self, value: u8) -> bool {
        replace(&mut self.hearing_aid_byte, Some(value)) | self.refresh_hearing()
    }

    pub(crate) fn set_media_assist(&mut self, record: &[u8]) -> bool {
        if self.media_assist.as_deref() == Some(record) {
            return false;
        }
        self.media_assist = Some(record.to_vec());
        self.refresh_hearing();
        true
    }

    // Hearing Aid and Media Assist count as on only while Hearing Assist (0x33) is on (DeviceState.cs:259-264, 493-494).
    fn refresh_hearing(&mut self) -> bool {
        let assist = self.hearing_assist == Some(true);
        let aid = self.hearing_aid_byte == Some(1) && assist;
        let flag_on = |offset: usize| self.media_assist.as_ref().map(|record| record[offset] == 1 && assist);
        let (calls, media) = (flag_on(aap::MEDIA_ASSIST_CALLS), flag_on(aap::MEDIA_ASSIST_MEDIA));
        replace(&mut self.hearing_aid_enabled, aid)
            | replace(&mut self.media_assist_calls, calls)
            | replace(&mut self.media_assist_media, media)
    }

    /// Records a listening mode being sent; returns its id (DeviceState.cs:383-390).
    pub(crate) fn push_listening_mode(&mut self, mode: u8, now: Instant) -> u32 {
        self.sent_mode_id = self.sent_mode_id.wrapping_add(1);
        self.sent_modes.push((self.sent_mode_id, mode));
        self.sent_modes_until = Some(now + LISTENING_MODE_QUIET);
        self.sent_mode_id
    }

    pub(crate) fn is_newest_listening_mode(&self, id: u32) -> bool {
        self.sent_modes.last().is_some_and(|&(newest, _)| newest == id)
    }

    /// Removes a sent mode that was not written; shows the newest one left or the device's latest report
    /// (DeviceState.cs:394-405).
    pub(crate) fn drop_listening_mode(&mut self, id: u32) -> bool {
        let Some(index) = self.sent_modes.iter().position(|&(sent, _)| sent == id) else { return false };
        self.sent_modes.remove(index);
        let shown = self.sent_modes.last().map_or(self.device_mode, |&(_, mode)| mode);
        shown != 0 && self.set_setting(aap::LISTENING_MODE, shown)
    }

    /// Clears the matching sent mode and all older ones. The report is shown only once no sent mode is left,
    /// otherwise it is remembered until the list times out (DeviceState.cs:407-430).
    pub(crate) fn report_listening_mode(&mut self, value: u8, now: Instant) -> bool {
        self.device_mode = value;
        if !self.sent_modes.is_empty() {
            if let Some(index) = self.sent_modes.iter().position(|&(_, mode)| mode == value) {
                self.sent_modes.drain(..=index);
            }
            if !self.sent_modes.is_empty() {
                self.sent_modes_until = Some(now + LISTENING_MODE_QUIET);
                return false;
            }
        }
        self.set_setting(aap::LISTENING_MODE, value)
    }

    /// Drops timed-out sent modes for the device's latest report. Returns (changed, time to the next check), None when
    /// nothing is waiting (DeviceState.cs:432-447).
    pub(crate) fn expire_listening_modes(&mut self, now: Instant) -> (bool, Option<Duration>) {
        if self.sent_modes.is_empty() {
            return (false, None);
        }
        if let Some(until) = self.sent_modes_until
            && until > now
        {
            return (false, Some(until - now));
        }
        self.sent_modes.clear();
        (self.device_mode != 0 && self.set_setting(aap::LISTENING_MODE, self.device_mode), None)
    }

    pub(crate) fn observe(&mut self, capabilities: u32) -> bool {
        self.reported |= capabilities;
        replace(&mut self.capabilities, self.reported | self.baseline)
    }

    pub(crate) fn set_baseline(&mut self, baseline: u32) -> bool {
        self.baseline = baseline;
        replace(&mut self.capabilities, self.reported | self.baseline)
    }

    pub(crate) fn set_battery(&mut self, component: u8, battery: Option<Battery>) -> bool {
        let slot = match component {
            aap::HEADPHONE => &mut self.battery.headphone,
            aap::RIGHT => &mut self.battery.right,
            aap::LEFT => &mut self.battery.left,
            aap::CASE => &mut self.battery.case,
            _ => return false,
        };
        replace(slot, battery)
    }

    /// Sets the primary bud; once seen, the 0x08 bud role wins over the 0x04 battery order (DeviceState.cs:358-378).
    pub(crate) fn set_primary_pod(&mut self, component: u8, from_bud_role: bool) -> bool {
        if !from_bud_role && self.bud_role_seen {
            return false;
        }
        self.bud_role_seen |= from_bud_role;
        if !replace(&mut self.primary_pod, component) {
            return false;
        }
        self.refresh_ears()
    }

    /// Recomputes left/right from primary/secondary and the primary bud (DeviceState.cs:231-244).
    pub(crate) fn refresh_ears(&mut self) -> bool {
        let (left, right) = match self.primary_pod {
            aap::LEFT => (self.primary_ear, self.secondary_ear),
            aap::RIGHT => (self.secondary_ear, self.primary_ear),
            _ => (None, None),
        };
        replace(&mut self.left_ear, left) | replace(&mut self.right_ear, right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_mode_queue() {
        let t0 = Instant::now();
        let mut state = DeviceState::default();
        // DeviceState.cs:383-392: NC then Transparency requested; Transparency is the newest.
        let nc = state.push_listening_mode(2, t0);
        let transparency = state.push_listening_mode(3, t0);
        assert!(state.is_newest_listening_mode(transparency) && !state.is_newest_listening_mode(nc));
        // DeviceState.cs:411-430: the NC echo clears NC only; Transparency still waits, nothing shown.
        assert!(!state.report_listening_mode(2, t0));
        assert_eq!(state.noise_control, None);
        // DeviceState.cs:432-447: 3 s after the last report the device's latest report (NC) wins.
        assert_eq!(state.expire_listening_modes(t0 + Duration::from_secs(1)), (false, Some(Duration::from_secs(2))));
        assert_eq!(state.expire_listening_modes(t0 + LISTENING_MODE_QUIET), (true, None));
        assert_eq!(state.noise_control, Some(NoiseControl::NoiseCancellation));
        assert_eq!(state.expire_listening_modes(t0 + LISTENING_MODE_QUIET), (false, None));
        // DeviceState.cs:394-405: a request not written is dropped; the device's report shows again.
        state.set_setting(aap::LISTENING_MODE, 4);
        let off = state.push_listening_mode(1, t0);
        assert!(state.drop_listening_mode(off));
        assert_eq!(state.noise_control, Some(NoiseControl::NoiseCancellation));
        assert!(!state.drop_listening_mode(off));
        // A report matching the only request shows it at once.
        state.push_listening_mode(4, t0);
        assert!(state.report_listening_mode(4, t0));
        assert_eq!(state.noise_control, Some(NoiseControl::Adaptive));
    }

    #[test]
    fn saved_settings() {
        // SettingsStore.cs:159, 352-357: ear detection on, allow off off, mic side automatic, stem NC + Transparency.
        let saved = SavedSettings::default();
        assert_eq!((saved.ear_detection, saved.allow_off, saved.mic_side, saved.stem_modes), (true, false, 0, 0x06));
        // Stored fields missing from older files take their defaults.
        let parsed: SavedSettings = serde_json::from_str(r#"{"allowOff":true}"#).expect("json");
        assert_eq!(parsed, SavedSettings { allow_off: true, ..SavedSettings::default() });
        let keys = ProximityKeys { irk: [1; 16], enc_key: [2; 16] };
        let full = SavedSettings { keys: Some(keys), stem_modes: 0x07, ..SavedSettings::default() };
        let json = serde_json::to_string(&full).expect("json");
        assert_eq!(serde_json::from_str::<SavedSettings>(&json).expect("json"), full);
        // update(): nothing before apply_saved, then the session's values.
        let mut state = DeviceState { ear_detection: Some(false), stem_modes: Some(0x0C), mic_side: Some(2), ..DeviceState::default() };
        let mut saved = SavedSettings::default();
        assert!(!saved.update(&state));
        state.saved_applied = true;
        assert!(saved.update(&state));
        assert_eq!((saved.ear_detection, saved.stem_modes, saved.mic_side, saved.allow_off), (false, 0x0C, 2, false));
        assert!(!saved.update(&state));
    }
}
