// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! Model table keyed by AAP 0x1D model number and Bluetooth product ID (port of Models.cs).

use crate::state::caps::*;

/// `art` is the UI illustration key; `stereo_mic` = the AAP 0x58 mic stream (H2 chip).
#[derive(Debug, PartialEq, Eq)]
pub struct AirPodsModel {
    pub name: &'static str,
    pub art: &'static str,
    /// Baseline [`crate::state::caps`] bits.
    pub capabilities: u32,
    pub single_battery: bool,
    pub stereo_mic: bool,
    /// Device ID record product IDs (vendor 0x004C).
    pub product_ids: &'static [u16],
    /// AAP 0x1D model numbers; the first stands in for 0x1D until the AirPods send it.
    pub numbers: &'static [&'static str],
}

/// Model not in the table: plain illustration, no baseline, the stereo mic is tried (Models.cs:18).
pub const UNKNOWN: AirPodsModel = model("AirPods", "airpods", 0, false, true, &[], &[]);

// Baselines (Models.cs:27-38).
const AIRPODS12: u32 = EAR_DETECTION | MIC_SIDE;
const CONTROLS: u32 = PRESS_SPEED | HOLD_DURATION | TONE_VOLUME;
const AIRPODS3: u32 = AIRPODS12 | CONTROLS;
const AIRPODS4: u32 = AIRPODS3 | PERSONALIZED_VOLUME;
const AIRPODS4_ANC: u32 = AIRPODS4 | LISTENING_MODE | ADAPTIVE | CONVERSATION_AWARENESS | ONE_BUD_ANC;
const PRO1: u32 = AIRPODS3 | LISTENING_MODE | ONE_BUD_ANC;
const PRO2: u32 = AIRPODS4_ANC | ALLOW_OFF | HEARING_AID | MEDIA_ASSIST;
const MAX1: u32 = EAR_DETECTION | CONTROLS | LISTENING_MODE;
const MAX2: u32 = MAX1 | ADAPTIVE | CONVERSATION_AWARENESS | PERSONALIZED_VOLUME;

const fn model(
    name: &'static str,
    art: &'static str,
    capabilities: u32,
    single_battery: bool,
    stereo_mic: bool,
    product_ids: &'static [u16],
    numbers: &'static [&'static str],
) -> AirPodsModel {
    AirPodsModel { name, art, capabilities, single_battery, stereo_mic, product_ids, numbers }
}

/// Models.cs:40-54.
pub static MODELS: [AirPodsModel; 11] = [
    model("AirPods 1", "airpods", AIRPODS12, false, false, &[0x2002], &["A1523", "A1722"]),
    model("AirPods 2", "airpods", AIRPODS12, false, false, &[0x200F], &["A2032", "A2031"]),
    model("AirPods 3", "airpods", AIRPODS3, false, false, &[0x2013], &["A2565", "A2564"]),
    model("AirPods 4", "airpods4", AIRPODS4, false, true, &[0x2019], &["A3053", "A3050", "A3054"]),
    model("AirPods 4 (ANC)", "airpods4", AIRPODS4_ANC, false, true, &[0x201B], &["A3056", "A3055", "A3057"]),
    model(
        "AirPods 5",
        "airpods4",
        AIRPODS4_ANC,
        false,
        true,
        &[0x2030, 0x2036],
        &["A3531", "A3532", "A3533", "A3439", "A3440", "A3441"],
    ),
    model("AirPods Pro 1", "pro", PRO1, false, false, &[0x200E], &["A2084", "A2083"]),
    model(
        "AirPods Pro 2",
        "pro",
        PRO2,
        false,
        true,
        &[0x2014, 0x2024],
        &["A2931", "A2699", "A2698", "A3047", "A3048", "A3049"],
    ),
    model("AirPods Pro 3", "pro", PRO2 | HEART_RATE, false, true, &[0x2027], &["A3063", "A3064", "A3065"]),
    model("AirPods Max 1", "max", MAX1, true, false, &[0x200A, 0x201F], &["A2096", "A3184"]),
    model("AirPods Max 2", "max", MAX2, true, true, &[], &["A3454"]),
];

pub fn from_model_number(number: &str) -> Option<&'static AirPodsModel> {
    MODELS.iter().find(|m| m.numbers.iter().any(|n| n.eq_ignore_ascii_case(number)))
}

pub fn from_product_id(id: u16) -> Option<&'static AirPodsModel> {
    MODELS.iter().find(|m| m.product_ids.contains(&id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups() {
        // Models.cs:50: AirPods Pro 2, product IDs 0x2014/0x2024, model A2698.
        assert_eq!(from_product_id(0x2024).map(|m| m.name), Some("AirPods Pro 2"));
        assert_eq!(from_model_number("a2698").map(|m| m.name), Some("AirPods Pro 2"));
        assert!(from_product_id(0x1234).is_none());
        assert!(from_model_number("").is_none());
    }
}
