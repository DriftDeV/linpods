// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! AAP packet bytes and the inbound parser (port of Aap.cs).
//!
//! Every packet is one L2CAP SDU on PSM 0x1001: WPods.Service forwards the PDU payload as is
//! (HciProxy.cs:1323), the pipe only prefixes its own kind byte.

use std::fmt;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::models;
use crate::state::{Battery, BatteryStatus, DeviceState, EarStatus, HeartRateStatus, caps};

// Control-setting ids, opcode 0x09 (Aap.cs:14-29).
pub const MIC_SIDE: u8 = 0x01;
pub const EAR_DETECTION: u8 = 0x0A;
pub const LISTENING_MODE: u8 = 0x0D;
pub const PRESS_SPEED: u8 = 0x17;
pub const HOLD_DURATION: u8 = 0x18;
pub const STEM_MODES: u8 = 0x1A;
pub const ONE_BUD_ANC: u8 = 0x1B;
pub const TONE_VOLUME: u8 = 0x1F;
pub const PERSONALIZED_VOLUME: u8 = 0x26;
pub const CONVERSATION_AWARENESS: u8 = 0x28;
pub const HEARING_AID: u8 = 0x2C;
pub const ADAPTIVE_STRENGTH: u8 = 0x2E;
pub const HEART_RATE_STATE: u8 = 0x30;
pub const HEARING_ASSIST: u8 = 0x33;
pub const ALLOW_OFF: u8 = 0x34;

// Battery components, 0x04 packet (Aap.cs:32-34).
pub const HEADPHONE: u8 = 0x01;
pub const RIGHT: u8 = 0x02;
pub const LEFT: u8 = 0x04;
pub const CASE: u8 = 0x08;

// Media Assist record, opcode 0x53: 04 00 04 00 53 00, length 84 00, version 02, enrolled, calls flag, media flag
// (01 on, 02 off), then four eight-float32 curves. Writes send the reported record back with only the flags changed
// (Aap.cs:36-41).
pub const MEDIA_ASSIST_LENGTH: usize = 140;
pub const MEDIA_ASSIST_CALLS: usize = 10;
pub const MEDIA_ASSIST_MEDIA: usize = 11;

// Heart-rate stream services (Aap.cs:43-44).
pub const HEART_RATE_SERVICE: u8 = 0x54;
pub const HEART_RATE_LEGACY_SERVICE: u8 = 0x13;

const HEADER: [u8; 4] = [0x04, 0x00, 0x04, 0x00];

/// Aap.cs:49.
pub const HANDSHAKE: [u8; 16] = [0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
/// Aap.cs:50.
pub const FEATURE_FLAGS: [u8; 14] = [0x04, 0x00, 0x04, 0x00, 0x4D, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
/// StartMicrophone, MicPipeline.cs:86.
pub const START_MIC: [u8; 19] =
    [0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x00, 0x00, 0x09, 0x00, 0x00, 0x01, 0x82, 0x00, 0x00, 0x00, 0x04, 0x96, 0x00];
/// StopMicrophone (AACP_STOP_AUDIO), MicPipeline.cs:88.
pub const STOP_MIC: [u8; 12] = [0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x00, 0x00, 0x02, 0x00, 0x03, 0x01];

/// Key request, mask 0x0005 = IRK | ENC_KEY; the reply is opcode 0x31 (Aap.cs:57-58).
pub const REQUEST_KEYS: [u8; 8] = [0x04, 0x00, 0x04, 0x00, 0x30, 0x00, 0x05, 0x00];

// Heart-rate start sequence (Aap.cs:60-64, AapSession.cs:885-899).
pub const HEART_RATE_CONNECT_SERVICE0: [u8; 16] =
    [0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
pub const HEART_RATE_CAPABILITIES_SERVICE0: [u8; 7] = [0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00];
pub const HEART_RATE_CONNECT_SERVICE4: [u8; 16] =
    [0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
pub const HEART_RATE_CAPABILITIES_SERVICE4: [u8; 7] = [0x04, 0x00, 0x04, 0x00, 0x01, 0x00, 0x00];
pub const HEART_RATE_POWER_ON: [u8; 11] = [0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x30, 0x01, 0x00, 0x00, 0x00];

/// Learned per device over AAP 0x31; resolves and decrypts its proximity adverts (Aap.cs:7-8).
/// `irk` as AAP delivers it (least-significant byte first), `enc_key` as received.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProximityKeys {
    pub irk: [u8; 16],
    pub enc_key: [u8; 16],
}

// Key material stays out of logs (AapSession.cs:726-729).
impl fmt::Debug for ProximityKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProximityKeys { .. }")
    }
}

/// 0x0F notification filter; byte 8 tells the buds the host's ear detection setting: FF on, FD off (Aap.cs:51-56).
pub fn request_notifications(ear_detection: bool) -> [u8; 10] {
    [0x04, 0x00, 0x04, 0x00, 0x0F, 0x00, 0xFF, 0xFF, if ear_detection { 0xFF } else { 0xFD }, 0xFF]
}

/// 0x09 control setting (Aap.cs:73). Tone volume uses extra 0x50 (Aap.cs:76).
pub fn setting(id: u8, value: u8, extra: u8) -> [u8; 11] {
    [0x04, 0x00, 0x04, 0x00, 0x09, 0x00, id, value, extra, 0x00, 0x00]
}

/// 0x2C: byte 7 = enrolled (always 01 when sent), byte 8 = enabled (Aap.cs:78-79).
pub fn hearing_aid(on: bool) -> [u8; 11] {
    setting(HEARING_AID, 0x01, bool_byte(on))
}

/// A reported 0x53 record with the calls and media flags set; every other byte unchanged (Aap.cs:81-88).
pub fn media_assist(record: &[u8], calls: bool, media: bool) -> Vec<u8> {
    let mut packet = record.to_vec();
    packet[MEDIA_ASSIST_CALLS] = bool_byte(calls);
    packet[MEDIA_ASSIST_MEDIA] = bool_byte(media);
    packet
}

/// 0x17 heart-rate stream request; period 0 stops it (Aap.cs:90-95).
pub fn heart_rate_stream(sequence: u8, service: u8, period_us: u32) -> [u8; 29] {
    let p = period_us.to_le_bytes();
    [
        0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, 0x11, 0x00, //
        0x08, sequence & 0x7F, 0x10, 0x02, 0x42, 0x0B, 0x08, service, 0x10, 0x02, 0x1A, 0x05, 0x01, //
        p[0], p[1], p[2], p[3],
    ]
}

/// AAP boolean: 01 on, 02 off (Aap.cs:66).
pub fn bool_byte(on: bool) -> u8 {
    if on { 0x01 } else { 0x02 }
}

/// Only Off / NC / Transparency / Adaptive bits, at least two of them (Aap.cs:69-71).
pub fn is_valid_stem_modes(modes: u8) -> bool {
    modes & !0x0F == 0 && modes.count_ones() >= 2
}

/// True for a 0x09 control-setting packet (Aap.cs:98-99).
pub fn is_setting(p: &[u8]) -> bool {
    p.len() >= 8 && p[..4] == HEADER && p[4] == 0x09 && p[5] == 0x00
}

/// Inbound 0x58 mic audio (04 00 04 00 58 00 01 00 ...). Host-sent START/STOP carry 00 00 at bytes 6-7.
/// HciProxy.cs:2134-2136, MicPipeline.cs:746-747.
pub fn is_mic_audio(p: &[u8]) -> bool {
    p.len() >= 8 && p[..4] == HEADER && p[4] == 0x58 && p[5] == 0x00 && p[6] == 0x01 && p[7] == 0x00
}

/// Applies one inbound packet to `state`; true when it changed (Aap.cs:102-146).
pub fn apply(p: &[u8], state: &mut DeviceState) -> bool {
    if p.len() < 6 || p[..4] != HEADER {
        return false;
    }
    match u16::from_le_bytes([p[4], p[5]]) {
        0x04 if p.len() >= 7 => apply_battery(p, state),
        0x06 if p.len() >= 8 => apply_ear(p, state),
        // Bud role: 01 = left is primary, 02 = right is primary.
        0x08 if p.len() >= 7 && matches!(p[6], 0x01 | 0x02) => {
            state.set_primary_pod(if p[6] == 0x01 { LEFT } else { RIGHT }, true)
        }
        0x09 if p.len() >= 8 => {
            let setting = if p[6] == LISTENING_MODE {
                state.report_listening_mode(p[7], Instant::now())
            } else {
                apply_setting(p, state)
            };
            setting | state.observe(capability_of(p[6], p[7]))
        }
        0x17 => apply_heart_rate(p, state),
        0x1D if p.len() >= 12 => apply_device_info(p, state),
        // 0x4B (conversation level) and 0x31 (keys) are events, see conversation_level and parse_keys.
        0x53 if is_media_assist_record(p) => state.set_media_assist(p) | state.observe(caps::MEDIA_ASSIST),
        _ => false,
    }
}

/// Applies a 0x09 setting packet (inbound, or one the host wrote) without recording capabilities (Aap.cs:253-274).
pub(crate) fn apply_setting(p: &[u8], state: &mut DeviceState) -> bool {
    match p[6] {
        HEARING_AID if p.len() < 9 => false,
        HEARING_AID => state.set_setting(HEARING_AID, p[7]) | state.set_hearing_aid_byte(p[8]),
        id => state.set_setting(id, p[7]),
    }
}

/// Conversation-awareness level, 0x4B byte 9 (Aap.cs:132-138).
pub fn conversation_level(p: &[u8]) -> Option<u8> {
    (p.len() >= 10 && p[..4] == HEADER && p[4] == 0x4B && p[5] == 0x00).then(|| p[9])
}

/// The 0x31 key reply: count, then {type u16, length u16, key} entries; type 1 = IRK, 4 = ENC_KEY, 16 bytes each.
/// None = not a key reply; Some(None) = a reply without both keys (Aap.cs:148-188).
pub fn parse_keys(p: &[u8]) -> Option<Option<ProximityKeys>> {
    if p.len() < 7 || p[..4] != HEADER || p[4] != 0x31 || p[5] != 0x00 {
        return None;
    }
    let (mut irk, mut enc_key) = (None, None);
    let mut offset = 7;
    for _ in 0..p[6] {
        let Some(head) = p.get(offset..offset + 4) else { break };
        let kind = u16::from_le_bytes([head[0], head[1]]);
        let length = u16::from_le_bytes([head[2], head[3]]) as usize;
        offset += 4;
        let Some(key) = p.get(offset..offset + length) else { break };
        offset += length;
        let Ok(key) = <[u8; 16]>::try_from(key) else { continue };
        match kind {
            0x0001 => irk = Some(key),
            0x0004 => enc_key = Some(key),
            _ => {}
        }
    }
    Some(irk.zip(enc_key).map(|(irk, enc_key)| ProximityKeys { irk, enc_key }))
}

// Length 0x84, version 02 and enrolled/calls/media bytes 00..02; other 0x53 messages are ignored (Aap.cs:224-227).
fn is_media_assist_record(p: &[u8]) -> bool {
    p.len() == MEDIA_ASSIST_LENGTH
        && p[6] == 0x84
        && p[7] == 0x00
        && p[8] == 0x02
        && p[9] <= 2
        && p[MEDIA_ASSIST_CALLS] <= 2
        && p[MEDIA_ASSIST_MEDIA] <= 2
}

// Entries of 5 bytes after the count: component, ?, level, status, ?. The first pod listed is the primary bud.
fn apply_battery(p: &[u8], state: &mut DeviceState) -> bool {
    let mut changed = false;
    let mut first_pod = 0;
    for i in 0..p[6] as usize {
        let Some(entry) = p.get(7 + i * 5..12 + i * 5) else { break };
        let (component, level) = (entry[0], entry[2]);
        // Level FF = component absent; status 04 = disconnected (level meaningless); 01/05 = charging.
        let battery = (level != 0xFF).then(|| match entry[3] {
            0x04 => Battery { percent: None, status: BatteryStatus::Disconnected },
            status => Battery {
                percent: Some(level.min(100)),
                status: match status {
                    0x01 | 0x05 => BatteryStatus::Charging,
                    0x02 => BatteryStatus::Discharging,
                    _ => BatteryStatus::Unknown,
                },
            },
        });
        changed |= state.set_battery(component, battery);
        if first_pod == 0 && matches!(component, LEFT | RIGHT | HEADPHONE) {
            first_pod = component;
        }
    }
    if first_pod != 0 {
        changed |= state.set_primary_pod(first_pod, false);
    }
    changed
}

fn apply_ear(p: &[u8], state: &mut DeviceState) -> bool {
    let primary = ear(p[6], state.primary_ear);
    let secondary = ear(p[7], state.secondary_ear);
    if primary == state.primary_ear && secondary == state.secondary_ear {
        return false;
    }
    state.primary_ear = primary;
    state.secondary_ear = secondary;
    state.refresh_ears();
    true
}

// 04 = bud in motion (transitional): keep the previous state.
fn ear(value: u8, previous: Option<EarStatus>) -> Option<EarStatus> {
    Some(match value {
        0x00 => EarStatus::InEar,
        0x01 => EarStatus::OutOfEar,
        0x02 => EarStatus::InCase,
        0x03 => EarStatus::Disconnected,
        0x04 => return previous,
        _ => EarStatus::Unknown,
    })
}

// Aap.cs:277-294.
fn capability_of(id: u8, value: u8) -> u32 {
    match id {
        LISTENING_MODE if value == 4 => caps::LISTENING_MODE | caps::ADAPTIVE,
        LISTENING_MODE => caps::LISTENING_MODE,
        ADAPTIVE_STRENGTH => caps::ADAPTIVE,
        EAR_DETECTION => caps::EAR_DETECTION,
        CONVERSATION_AWARENESS => caps::CONVERSATION_AWARENESS,
        ONE_BUD_ANC => caps::ONE_BUD_ANC,
        PERSONALIZED_VOLUME => caps::PERSONALIZED_VOLUME,
        ALLOW_OFF => caps::ALLOW_OFF,
        MIC_SIDE => caps::MIC_SIDE,
        PRESS_SPEED => caps::PRESS_SPEED,
        HOLD_DURATION => caps::HOLD_DURATION,
        TONE_VOLUME => caps::TONE_VOLUME,
        HEARING_AID => caps::HEARING_AID,
        HEART_RATE_STATE => caps::HEART_RATE,
        _ => 0,
    }
}

// Strings start at offset 11 (bytes 6..10 undecoded): name, model number, manufacturer, serial, ... (Aap.cs:296-323).
fn apply_device_info(p: &[u8], state: &mut DeviceState) -> bool {
    let mut parts = p[11..].split(|&b| b == 0).map(|s| String::from_utf8_lossy(s).trim().to_string());
    let name = parts.next().unwrap_or_default();
    let number = parts.next().unwrap_or_default();
    if state.name.as_deref() == Some(name.as_str()) && state.model_number.as_deref() == Some(number.as_str()) {
        return false;
    }
    let model = models::from_model_number(&number).unwrap_or(&models::UNKNOWN);
    state.name = Some(name);
    state.model_number = Some(number);
    state.model_name = Some(model.name.to_string());
    state.set_baseline(model.capabilities);
    true
}

// ---- Heart rate: 0x17 RTBuddy frame with a protobuf payload (Aap.cs:325-549) ----

const MAX_PROTO_LENGTH: usize = 16 * 1024;
const MAX_PROTO_FIELDS: usize = 96;
const MAX_PROTO_FIELD_NUMBER: u64 = 4096;
const MAX_DEPTH: u32 = 3;

fn apply_heart_rate(p: &[u8], state: &mut DeviceState) -> bool {
    let Some((bpm, confidence)) = parse_heart_rate(p) else { return false };
    state.heart_rate_bpm = Some(bpm);
    state.heart_rate_confidence = confidence;
    state.heart_rate_available = true;
    if state.heart_rate != HeartRateStatus::Off {
        state.heart_rate = HeartRateStatus::Streaming;
    }
    state.observe(caps::HEART_RATE);
    // A reading always counts as a change (DeviceChange.HeartRate, Aap.cs:345).
    true
}

/// (bpm, confidence) of a 0x17 heart-rate reading (Aap.cs:348-389).
pub fn parse_heart_rate(p: &[u8]) -> Option<(u8, u8)> {
    if p.len() < 12 || p[..4] != HEADER || p[4] != 0x17 || p[5] != 0x00 || p[8] != 0x10 || p[9] != 0x00 {
        return None;
    }
    let length = u16::from_le_bytes([p[10], p[11]]) as usize;
    let message = p.get(12..12 + length)?;
    if !is_message(message) {
        return None;
    }
    let log_type = fields(message).find(|f| f.number == 2 && f.wire == 0).map_or(0, |f| f.scalar);
    if !matches!(log_type, 1 | 3) {
        return None;
    }
    fields(message).filter(|f| f.wire == 2).find_map(|f| find_command(f.bytes, 0))
}

// A message whose field 1 is a heart-rate service (19, 20, 84) carrying the reading in field 3 (Aap.cs:391-428).
fn find_command(data: &[u8], depth: u32) -> Option<(u8, u8)> {
    if depth > MAX_DEPTH || !is_message(data) {
        return None;
    }
    if let Some(service) = fields(data).find(|f| f.number == 1 && f.wire == 0)
        && matches!(service.scalar, 19 | 20 | 84)
        && let Some(reading) = fields(data).filter(|f| f.number == 3 && f.wire == 2).find_map(|f| find_payload(f.bytes, 0))
    {
        return Some(reading);
    }
    fields(data).filter(|f| f.wire == 2).find_map(|f| find_command(f.bytes, depth + 1))
}

fn find_payload(data: &[u8], depth: u32) -> Option<(u8, u8)> {
    if data.len() == 18
        && let Some(reading) = reading(data)
    {
        return Some(reading);
    }
    if depth >= MAX_DEPTH || !is_message(data) {
        return None;
    }
    fields(data).filter(|f| f.wire == 2).find_map(|f| find_payload(f.bytes, depth + 1))
}

// 18-byte sensor record: bpm, confidence, ..., tail flags (Aap.cs:453-469).
fn reading(data: &[u8]) -> Option<(u8, u8)> {
    let (bpm, confidence) = (data[1], data[2]);
    let tail = (data[15], data[16], data[17]);
    let valid_tail = matches!(
        tail,
        (0x10, 0x00, 0x00 | 0x80) | (0x20, 0x00, 0x00) | (0x20, 0x80, 0x00) | (0x20, 0x02, 0x80) | (0x20, 0x82, 0x80)
    );
    ((30..=220).contains(&bpm) && confidence >= 0x80 && valid_tail).then_some((bpm, confidence))
}

fn is_message(data: &[u8]) -> bool {
    if data.len() > MAX_PROTO_LENGTH {
        return false;
    }
    let mut pos = 0;
    let mut count = 0;
    while pos < data.len() {
        if count >= MAX_PROTO_FIELDS || read_field(data, &mut pos).is_none() {
            return false;
        }
        count += 1;
    }
    true
}

struct Field<'a> {
    number: u64,
    wire: u8,
    scalar: u64,
    bytes: &'a [u8],
}

fn fields(data: &[u8]) -> impl Iterator<Item = Field<'_>> {
    let mut pos = 0;
    std::iter::from_fn(move || read_field(data, &mut pos))
}

/// One protobuf field at `pos`; None at the end or on malformed data (Aap.cs:489-530).
fn read_field<'a>(data: &'a [u8], pos: &mut usize) -> Option<Field<'a>> {
    if *pos >= data.len() {
        return None;
    }
    let key = read_varint(data, pos)?;
    let (number, wire) = (key >> 3, (key & 7) as u8);
    if number == 0 || number > MAX_PROTO_FIELD_NUMBER {
        return None;
    }
    let mut field = Field { number, wire, scalar: 0, bytes: &[] };
    let size = match wire {
        0 => {
            field.scalar = read_varint(data, pos)?;
            return Some(field);
        }
        2 => usize::try_from(read_varint(data, pos)?).ok()?,
        1 => 8,
        5 => 4,
        _ => return None,
    };
    field.bytes = data.get(*pos..pos.checked_add(size)?)?;
    *pos += size;
    Some(field)
}

fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    let mut shift = 0;
    while *pos < data.len() && shift < 64 {
        let current = data[*pos];
        *pos += 1;
        if shift == 63 && current > 1 {
            return None;
        }
        value |= u64::from(current & 0x7F) << shift;
        if current & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::NoiseControl;

    #[test]
    fn handshake_matches_wpods() {
        // Aap.cs:49
        let wpods = [0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(HANDSHAKE, wpods);
    }

    #[test]
    fn init_packets_match_wpods() {
        // Aap.cs:50
        let flags = [0x04, 0x00, 0x04, 0x00, 0x4D, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(FEATURE_FLAGS, flags);
        // Aap.cs:55-56: byte 8 FF = ear detection on, FD = off.
        assert_eq!(request_notifications(true), [0x04, 0x00, 0x04, 0x00, 0x0F, 0x00, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(request_notifications(false), [0x04, 0x00, 0x04, 0x00, 0x0F, 0x00, 0xFF, 0xFF, 0xFD, 0xFF]);
    }

    #[test]
    fn setting_packets_match_wpods() {
        // Aap.cs:73 with ListeningModeId 0x0D (Aap.cs:16) and Adaptive = 4 (DeviceState.cs:69).
        assert_eq!(
            setting(LISTENING_MODE, NoiseControl::Adaptive as u8, 0),
            [0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x0D, 0x04, 0x00, 0x00, 0x00]
        );
        // Aap.cs:75 live capture "09 00 1F 50 50 00 00" (tone volume 0x50).
        assert_eq!(setting(TONE_VOLUME, 0x50, 0x50)[4..], [0x09, 0x00, 0x1F, 0x50, 0x50, 0x00, 0x00]);
        // Aap.cs:66: 01 on, 02 off.
        assert_eq!(setting(EAR_DETECTION, bool_byte(false), 0)[6..8], [0x0A, 0x02]);
    }

    #[test]
    fn mic_packets_match_wpods() {
        // MicPipeline.cs:86
        let start = [0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x00, 0x00, 0x09, 0x00, 0x00, 0x01, 0x82, 0x00, 0x00, 0x00, 0x04, 0x96, 0x00];
        assert_eq!(START_MIC, start);
        // MicPipeline.cs:88, same bytes in WPods.Service HciProxy.cs:79
        let stop = [0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x00, 0x00, 0x02, 0x00, 0x03, 0x01];
        assert_eq!(STOP_MIC, stop);
        assert!(!is_mic_audio(&START_MIC) && !is_mic_audio(&STOP_MIC));
    }

    #[test]
    fn mic_audio_classification() {
        // HciProxy.cs:2134 "04 00 04 00 58 00 01 00 ...", then records u32 timestamp + u8 length + AU (MicPipeline.cs:885).
        let audio = [0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0, 0, 1, 0xAA];
        assert!(is_mic_audio(&audio));
        assert!(!is_mic_audio(&audio[..7]));
        let mut state = DeviceState::default();
        assert!(!apply(&audio, &mut state));
    }

    // Battery layout per Aap.cs:195-213: count, then {component, 01, level, status, 01}.
    const BATTERY: [u8; 22] = [
        0x04, 0x00, 0x04, 0x00, 0x04, 0x00, 0x03, //
        RIGHT, 0x01, 0x50, 0x02, 0x01, // right 80 %, discharging (status 02)
        LEFT, 0x01, 0x64, 0x01, 0x01, // left 100 %, charging (status 01)
        CASE, 0x01, 0xFF, 0x04, 0x01, // case absent (level FF)
    ];

    #[test]
    fn battery() {
        let mut state = DeviceState::default();
        assert!(apply(&BATTERY, &mut state));
        assert_eq!(state.battery.right, Some(Battery { percent: Some(80), status: BatteryStatus::Discharging }));
        assert_eq!(state.battery.left, Some(Battery { percent: Some(100), status: BatteryStatus::Charging }));
        assert_eq!(state.battery.case, None);
        assert!(!apply(&BATTERY, &mut state), "same packet again changes nothing");
        // Status 04 = disconnected, level meaningless (Aap.cs:209).
        let mut gone = BATTERY;
        gone[10] = 0x04;
        assert!(apply(&gone, &mut state));
        assert_eq!(state.battery.right, Some(Battery { percent: None, status: BatteryStatus::Disconnected }));
    }

    #[test]
    fn ear_detection() {
        let mut state = DeviceState::default();
        // Ear packet 0x06: primary, secondary (Aap.cs:229-251). Primary bud unknown: no left/right yet.
        let ear_packet = [0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x00, 0x01];
        assert!(apply(&ear_packet, &mut state));
        assert_eq!((state.left_ear, state.right_ear), (None, None));
        // The battery packet lists the right bud first: it is primary (Aap.cs:193).
        apply(&BATTERY, &mut state);
        assert_eq!(state.right_ear, Some(EarStatus::InEar));
        assert_eq!(state.left_ear, Some(EarStatus::OutOfEar));
        // 04 = in motion, keep previous (Aap.cs:242-249).
        assert!(apply(&[0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x04, 0x02], &mut state));
        assert_eq!(state.right_ear, Some(EarStatus::InEar));
        assert_eq!(state.left_ear, Some(EarStatus::InCase));
    }

    #[test]
    fn bud_role_wins_over_battery_order() {
        let mut state = DeviceState::default();
        apply(&[0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x00, 0x01], &mut state);
        // 0x08 byte 6: 01 = left primary (Aap.cs:115-118).
        assert!(apply(&[0x04, 0x00, 0x04, 0x00, 0x08, 0x00, 0x01], &mut state));
        assert_eq!(state.left_ear, Some(EarStatus::InEar));
        // Battery order says right; the bud role stays (DeviceState.cs:360-366).
        apply(&BATTERY, &mut state);
        assert_eq!(state.left_ear, Some(EarStatus::InEar));
        assert_eq!(state.right_ear, Some(EarStatus::OutOfEar));
    }

    #[test]
    fn noise_control_report() {
        let mut state = DeviceState::default();
        // Inbound 0x09 with ListeningModeId 0x0D, value 04 = Adaptive (Aap.cs:119-127, 279).
        assert!(apply(&setting(LISTENING_MODE, 0x04, 0), &mut state));
        assert_eq!(state.noise_control, Some(NoiseControl::Adaptive));
        assert_eq!(state.capabilities, caps::LISTENING_MODE | caps::ADAPTIVE);
        assert!(apply(&setting(LISTENING_MODE, 0x02, 0), &mut state));
        assert_eq!(state.noise_control, Some(NoiseControl::NoiseCancellation));
        assert!(!apply(&setting(LISTENING_MODE, 0x02, 0), &mut state));
        // Other settings: conversation awareness 0x28 off (02), tone volume clamped to 100 (DeviceState.cs:257).
        assert!(apply(&setting(CONVERSATION_AWARENESS, 0x02, 0), &mut state));
        assert_eq!(state.conversation_awareness, Some(false));
        assert!(apply(&setting(TONE_VOLUME, 0xC8, 0x50), &mut state));
        assert_eq!(state.tone_volume, Some(100));
    }

    #[test]
    fn device_info() {
        // 0x1D: strings from offset 11, name then model number (Aap.cs:298-301).
        let mut p = vec![0x04, 0x00, 0x04, 0x00, 0x1D, 0x00, 0x02, 0xED, 0x00, 0x04, 0x00];
        p.extend_from_slice(b"Drift's AirPods\0A2698\0Apple Inc.\0");
        let mut state = DeviceState::default();
        assert!(apply(&p, &mut state));
        assert_eq!(state.name.as_deref(), Some("Drift's AirPods"));
        assert_eq!(state.model_number.as_deref(), Some("A2698"));
        assert_eq!(state.model_name.as_deref(), Some("AirPods Pro 2"));
        assert_ne!(state.capabilities & caps::ALLOW_OFF, 0);
        assert!(!apply(&p, &mut state));
    }

    #[test]
    fn stem_modes_validation() {
        // Aap.cs:69-71
        assert!(is_valid_stem_modes(0x06));
        assert!(!is_valid_stem_modes(0x02));
        assert!(!is_valid_stem_modes(0x16));
    }

    #[test]
    fn truncated_packets_do_not_panic() {
        let mut info = vec![0x04, 0x00, 0x04, 0x00, 0x1D, 0x00, 0, 0, 0, 0, 0];
        info.extend_from_slice(b"x\0A2698");
        let packets: [&[u8]; 6] = [&BATTERY, &[0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x00, 0x01], &setting(0x0D, 2, 0), &info, &START_MIC, &[0x04, 0x00, 0x04, 0x00, 0x08, 0x00, 0x02]];
        for p in packets {
            for end in 0..=p.len() {
                apply(&p[..end], &mut DeviceState::default());
                is_mic_audio(&p[..end]);
                is_setting(&p[..end]);
            }
        }
        // A count larger than the entries present stops at the last whole entry.
        let mut short = BATTERY;
        short[6] = 0xFF;
        let mut state = DeviceState::default();
        assert!(apply(&short[..20], &mut state));
        assert!(state.battery.left.is_some() && state.battery.case.is_none());
    }

    #[test]
    fn key_request_and_reply() {
        // Aap.cs:58: mask 0x0005 = IRK | ENC_KEY.
        assert_eq!(REQUEST_KEYS, [0x04, 0x00, 0x04, 0x00, 0x30, 0x00, 0x05, 0x00]);
        // Aap.cs:148-188: count 3, {type u16, length u16, key}: an unknown 4-byte entry, IRK (1), ENC_KEY (4).
        let irk: [u8; 16] = std::array::from_fn(|i| i as u8);
        let enc_key: [u8; 16] = std::array::from_fn(|i| 0xF0 | i as u8);
        let mut p = vec![0x04, 0x00, 0x04, 0x00, 0x31, 0x00, 0x03];
        p.extend_from_slice(&[0x02, 0x00, 0x04, 0x00, 0xAA, 0xBB, 0xCC, 0xDD]);
        p.extend_from_slice(&[0x01, 0x00, 0x10, 0x00]);
        p.extend_from_slice(&irk);
        p.extend_from_slice(&[0x04, 0x00, 0x10, 0x00]);
        p.extend_from_slice(&enc_key);
        assert_eq!(parse_keys(&p), Some(Some(ProximityKeys { irk, enc_key })));
        // Truncated: ENC_KEY entry cut, so the reply has no usable keys (Aap.cs:164-167, 183-187).
        assert_eq!(parse_keys(&p[..p.len() - 1]), Some(None));
        // Not a key reply.
        assert_eq!(parse_keys(&REQUEST_KEYS), None);
        assert_eq!(format!("{:?}", ProximityKeys { irk, enc_key }), "ProximityKeys { .. }");
    }

    #[test]
    fn conversation_level_packet() {
        // Aap.cs:132-138: 0x4B, level at byte 9, at least 10 bytes.
        let p = [0x04, 0x00, 0x04, 0x00, 0x4B, 0x00, 0x02, 0x00, 0x01, 0x03];
        assert_eq!(conversation_level(&p), Some(3));
        assert_eq!(conversation_level(&p[..9]), None);
        let mut state = DeviceState::default();
        assert!(!apply(&p, &mut state), "0x4B is an event, not state");
    }

    #[test]
    fn heart_rate_packets_match_wpods() {
        // Aap.cs:60-64
        assert_eq!(
            HEART_RATE_CONNECT_SERVICE0,
            [0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
        );
        assert_eq!(HEART_RATE_CAPABILITIES_SERVICE0, [0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00]);
        assert_eq!(
            HEART_RATE_CONNECT_SERVICE4,
            [0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
        );
        assert_eq!(HEART_RATE_CAPABILITIES_SERVICE4, [0x04, 0x00, 0x04, 0x00, 0x01, 0x00, 0x00]);
        assert_eq!(HEART_RATE_POWER_ON, [0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x30, 0x01, 0x00, 0x00, 0x00]);
        // Aap.cs:90-95 with sequence 0x81 (masked to 0x01), service 0x54, period 1 000 000 us = 40 42 0F 00.
        assert_eq!(
            heart_rate_stream(0x81, HEART_RATE_SERVICE, 1_000_000),
            [
                0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, 0x11, 0x00, 0x08, 0x01, 0x10, 0x02, 0x42,
                0x0B, 0x08, 0x54, 0x10, 0x02, 0x1A, 0x05, 0x01, 0x40, 0x42, 0x0F, 0x00
            ]
        );
    }

    // 0x17 frame (Aap.cs:352-361): bytes 8-9 = 10 00, u16 length, protobuf {2: log type, 4: {1: service, 3: record}}.
    fn heart_rate_frame(log_type: u8, service: u8, bpm: u8, confidence: u8) -> Vec<u8> {
        let mut record = [0u8; 18];
        record[1] = bpm;
        record[2] = confidence;
        record[15..].copy_from_slice(&[0x10, 0x00, 0x80]);
        let mut command = vec![0x08, service, 0x1A, 18];
        command.extend_from_slice(&record);
        let mut message = vec![0x10, log_type, 0x22, command.len() as u8];
        message.extend_from_slice(&command);
        let mut p = vec![0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00];
        p.extend_from_slice(&(message.len() as u16).to_le_bytes());
        p.extend_from_slice(&message);
        p
    }

    #[test]
    fn heart_rate_reading() {
        // Aap.cs:376 log type 1 or 3; Aap.cs:405 services 19/20/84; Aap.cs:457 30..=220 bpm, confidence >= 0x80.
        let p = heart_rate_frame(1, 84, 72, 0x90);
        assert_eq!(parse_heart_rate(&p), Some((72, 0x90)));
        assert_eq!(parse_heart_rate(&heart_rate_frame(3, 19, 220, 0x80)), Some((220, 0x80)));
        assert_eq!(parse_heart_rate(&heart_rate_frame(2, 84, 72, 0x90)), None, "log type 2");
        assert_eq!(parse_heart_rate(&heart_rate_frame(1, 21, 72, 0x90)), None, "service 21");
        assert_eq!(parse_heart_rate(&heart_rate_frame(1, 84, 29, 0x90)), None, "29 bpm");
        assert_eq!(parse_heart_rate(&heart_rate_frame(1, 84, 72, 0x7F)), None, "low confidence");
        // Aap.cs:338-345: a reading sets bpm and availability; Streaming only while heart rate is on.
        let mut state = DeviceState::default();
        assert!(apply(&p, &mut state));
        assert_eq!((state.heart_rate_bpm, state.heart_rate_available), (Some(72), true));
        assert_eq!(state.heart_rate, HeartRateStatus::Off);
        assert_ne!(state.capabilities & caps::HEART_RATE, 0);
        state.heart_rate = HeartRateStatus::Starting;
        assert!(apply(&p, &mut state));
        assert_eq!(state.heart_rate, HeartRateStatus::Streaming);
        // Malformed protobuf: a length past the end.
        let mut bad = p.clone();
        bad[15] = 0x7F;
        assert_eq!(parse_heart_rate(&bad), None);
    }

    #[test]
    fn hearing_aid_and_assist() {
        // Aap.cs:78-79: byte 7 enrolled 01, byte 8 enabled.
        assert_eq!(hearing_aid(true), [0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x2C, 0x01, 0x01, 0x00, 0x00]);
        assert_eq!(hearing_aid(false)[8], 0x02);
        let mut state = DeviceState::default();
        assert!(apply(&hearing_aid(true), &mut state));
        assert_eq!(state.hearing_aid_enrolled, Some(true));
        // DeviceState.cs:259-260: enabled only with Hearing Assist 0x33 on.
        assert!(!state.hearing_aid_enabled);
        assert!(apply(&setting(HEARING_ASSIST, 0x01, 0), &mut state));
        assert!(state.hearing_aid_enabled);
        assert!(apply(&setting(HEARING_ASSIST, 0x02, 0), &mut state));
        assert!(!state.hearing_aid_enabled);
        // Aap.cs:263-266: a 0x2C without byte 8 is ignored (capability still seen).
        let mut fresh = DeviceState::default();
        apply(&hearing_aid(true)[..8], &mut fresh);
        assert_eq!(fresh.hearing_aid_enrolled, None);
        assert_ne!(fresh.capabilities & caps::HEARING_AID, 0);
    }

    // Aap.cs:36-41: 140 bytes, length 84 00, version 02, enrolled, calls, media, then curves.
    fn media_assist_record(calls: u8, media: u8) -> Vec<u8> {
        let mut p = vec![0x04, 0x00, 0x04, 0x00, 0x53, 0x00, 0x84, 0x00, 0x02, 0x01, calls, media];
        p.extend((0..128).map(|i| i as u8));
        p
    }

    #[test]
    fn media_assist_record_and_write() {
        let record = media_assist_record(0x02, 0x01);
        let mut state = DeviceState::default();
        assert!(apply(&setting(HEARING_ASSIST, 0x01, 0), &mut state));
        assert!(apply(&record, &mut state));
        // DeviceState.cs:261-264, 493-494.
        assert_eq!((state.media_assist_calls, state.media_assist_media), (Some(false), Some(true)));
        assert_ne!(state.capabilities & caps::MEDIA_ASSIST, 0);
        assert!(!apply(&record, &mut state), "same record");
        // Aap.cs:81-88: only the two flags change.
        let write = media_assist(&record, true, false);
        assert_eq!(write[MEDIA_ASSIST_CALLS..=MEDIA_ASSIST_MEDIA], [0x01, 0x02]);
        assert_eq!(write[..10], record[..10]);
        assert_eq!(write[12..], record[12..]);
        // Aap.cs:224-227: other lengths or a flag over 2 are not records.
        assert!(!apply(&record[..139], &mut DeviceState::default()));
        assert!(!apply(&media_assist_record(0x03, 0x01), &mut DeviceState::default()));
    }

    #[test]
    fn listening_mode_report_is_queued() {
        // Aap.cs:124-125 routes inbound 0x0D through ReportListeningMode (DeviceState.cs:411-430).
        let mut state = DeviceState::default();
        let now = Instant::now();
        state.push_listening_mode(NoiseControl::Transparency as u8, now);
        // Echo of an older mode while Transparency waits: not shown (only the capability is recorded).
        assert!(apply(&setting(LISTENING_MODE, 0x02, 0), &mut state));
        assert_eq!(state.noise_control, None);
        assert!(!apply(&setting(LISTENING_MODE, 0x02, 0), &mut state));
        assert!(apply(&setting(LISTENING_MODE, 0x03, 0), &mut state));
        assert_eq!(state.noise_control, Some(NoiseControl::Transparency));
    }

    #[test]
    fn new_packets_truncated_do_not_panic() {
        let mut keys = vec![0x04, 0x00, 0x04, 0x00, 0x31, 0x00, 0x02, 0x01, 0x00, 0x10, 0x00];
        keys.extend_from_slice(&[0x11; 16]);
        let packets = [heart_rate_frame(1, 84, 72, 0x90), media_assist_record(1, 1), keys, hearing_aid(true).to_vec()];
        for p in &packets {
            for end in 0..=p.len() {
                apply(&p[..end], &mut DeviceState::default());
                parse_keys(&p[..end]);
                parse_heart_rate(&p[..end]);
                conversation_level(&p[..end]);
            }
        }
        // Varint over 64 bits and a zero field number are malformed (Aap.cs:502, 538).
        assert!(read_field(&[0x80; 11], &mut 0).is_none());
        assert!(read_field(&[0x00, 0x01], &mut 0).is_none());
    }
}
