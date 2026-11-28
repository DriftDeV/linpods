// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! WPods' decision rules as plain state, no I/O: media pause on ear removal (EarPause.cs), the low battery notice
//! (TrayApp.cs CheckLowBattery), conversation ducking levels (ConversationDucker.cs), nearby offers
//! (NearbyService.cs) and hotkey groups, statuses and targets (Hotkeys.cs, TrayApp.Hotkeys.cs).

use std::collections::BTreeMap;
use std::time::Duration;

use linpods_core::models::AirPodsModel;
use linpods_core::nearby::{GONE, Nearby};
use linpods_core::state::{self as core, DeviceState, caps};
use tokio::time::Instant;

use crate::protocol::{
    HotkeyAction, HotkeyItem, HotkeyStatus, ListeningMode, MicMode, OfferState, Shortcut,
};

// ---- Ear pause ----

/// After both buds left the ears, a bud back within this resumes what was paused (EarPause.cs ResumeWindow).
pub const RESUME_WINDOW: Duration = Duration::from_secs(15);

/// What the ear pause worker does next.
#[derive(Debug, PartialEq, Eq)]
pub enum Ear {
    Nothing,
    /// Pause what plays (only when `act`), then start the resume window if no bud is left in.
    Pause {
        act: bool,
        none_left: bool,
    },
    /// Play again what was paused, `act` false = forget it instead.
    Resume {
        act: bool,
    },
    /// Drop what was paused, never resume it.
    Forget,
}

/// In-ear count bookkeeping of EarPause.cs; the caller owns the paused players and the window timer.
#[derive(Debug, Default)]
pub struct EarPause {
    applied: Option<u8>,
    ear_detection: bool,
    /// Players were paused and not yet resumed or forgotten.
    pub pending: bool,
}

impl EarPause {
    /// Attach or detach: the next count is a first report.
    pub fn reset(&mut self, ear_detection: bool) -> Ear {
        self.applied = None;
        self.ear_detection = ear_detection;
        self.forget()
    }

    pub fn ear_detection(&mut self, on: bool) -> Ear {
        let was = std::mem::replace(&mut self.ear_detection, on);
        if was && !on {
            self.forget()
        } else {
            Ear::Nothing
        }
    }

    /// Buds in ears now.
    pub fn in_ear(&mut self, count: u8) -> Ear {
        let Some(previous) = self.applied.replace(count) else {
            return Ear::Nothing;
        };
        if count == previous {
            Ear::Nothing
        } else if count < previous {
            Ear::Pause {
                act: self.ear_detection,
                none_left: count == 0,
            }
        } else if self.pending {
            self.pending = false;
            Ear::Resume {
                act: self.ear_detection,
            }
        } else {
            Ear::Nothing
        }
    }

    /// The resume window ended without a bud back.
    pub fn expired(&mut self) -> Ear {
        self.forget()
    }

    fn forget(&mut self) -> Ear {
        if std::mem::take(&mut self.pending) {
            Ear::Forget
        } else {
            Ear::Nothing
        }
    }
}

// ---- Low battery ----

pub const LOW_BATTERY: u8 = 10;
/// Labels of the parts in check order.
pub const PARTS: [&str; 4] = [
    "battery.left",
    "battery.right",
    "battery.case",
    "battery.max",
];

/// Once per discharge per part; re-armed at 10 % or above, or while charging.
#[derive(Debug, Default)]
pub struct LowBattery([bool; 4]);

impl LowBattery {
    /// The lowest newly low part (index into PARTS) and its percent.
    pub fn check(&mut self, b: &core::Batteries) -> Option<(usize, u8)> {
        let mut lowest: Option<(usize, u8)> = None;
        for (i, part) in [b.left, b.right, b.case, b.headphone].iter().enumerate() {
            let Some(core::Battery {
                percent: Some(pct),
                status,
            }) = *part
            else {
                continue;
            };
            if pct >= LOW_BATTERY || status == core::BatteryStatus::Charging {
                self.0[i] = false;
            } else if !self.0[i] {
                self.0[i] = true;
                if lowest.is_none_or(|(_, l)| pct < l) {
                    lowest = Some((i, pct));
                }
            }
        }
        lowest
    }
}

// ---- Conversation ducking ----

/// A 3..7 step with no newer level for this long restores (ConversationDucker.cs QuietMs).
pub const QUIET: Duration = Duration::from_secs(2);
const LOWEST_LEVEL: u8 = 2;
const LAST_STEP_LEVEL: u8 = 7;

#[derive(Debug, PartialEq, Eq)]
pub enum Duck {
    Nothing,
    /// Playback to this percent (slider scale) of its volume at the episode start.
    Set(u8),
    Restore,
}

/// One conversation episode at a time; the quiet timer is armed while `quiet` is true.
#[derive(Debug, Default)]
pub struct Ducking {
    active: bool,
    level: u8,
    pub quiet: bool,
    capturing: bool,
}

impl Ducking {
    /// Share of the way back to the start volume for levels 3..7, in sixths.
    fn percent(&self, duck: u8) -> u8 {
        let duck = u16::from(duck.clamp(10, 90));
        let steps = u16::from(self.level.saturating_sub(LOWEST_LEVEL));
        (duck + (100 - duck) * steps / 6) as u8
    }

    /// A 0x4B level: 1/2 start or deepen an episode, 3..7 step a running one back up, 8/9 restore.
    pub fn level(&mut self, level: u8, duck: u8) -> Duck {
        match level {
            1..=LAST_STEP_LEVEL => {}
            8 | 9 => return self.restore(),
            _ => return Duck::Nothing,
        }
        if self.capturing {
            return self.restore();
        }
        if !self.active && level > LOWEST_LEVEL {
            return Duck::Nothing;
        }
        self.active = true;
        self.level = level;
        self.quiet = level > LOWEST_LEVEL;
        Duck::Set(self.percent(duck))
    }

    /// The quiet timer fired.
    pub fn quiet(&mut self) -> Duck {
        self.quiet = false;
        if self.active && self.level > LOWEST_LEVEL {
            self.restore()
        } else {
            Duck::Nothing
        }
    }

    /// The pair's "Lower media to" changed: the current level again.
    pub fn duck_percent(&mut self, duck: u8) -> Duck {
        if self.active {
            Duck::Set(self.percent(duck))
        } else {
            Duck::Nothing
        }
    }

    /// An app records from the mic: no episode meanwhile.
    pub fn capture(&mut self, on: bool) -> Duck {
        self.capturing = on;
        if on { self.restore() } else { Duck::Nothing }
    }

    /// Conversation awareness off, detach, exit.
    pub fn restore(&mut self) -> Duck {
        self.quiet = false;
        if std::mem::take(&mut self.active) {
            Duck::Restore
        } else {
            Duck::Nothing
        }
    }
}

// ---- Nearby offers ----

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub model: &'static AirPodsModel,
    pub batteries: core::Batteries,
    pub state: OfferState,
}

#[derive(Debug)]
struct Seen {
    present: bool,
    last: Instant,
    lid_open: bool,
    elsewhere: bool,
    offer: Option<Offer>,
}

/// Offers for paired AirPods with keys whose link to this computer is down: on the lid opening (AirPods Max, without a
/// lid: on arriving after being gone); the lid closing removes one unless connecting; "Not now" lasts until the next
/// opening; 45 s without adverts = gone. ponytail: the advert's "bud in case" flag is not in linpods_core::Nearby, so a
/// lid opened with both buds out also offers; add it to Nearby to match WPods exactly.
#[derive(Debug, Default)]
pub struct Offers(BTreeMap<String, Seen>);

impl Offers {
    /// A resolved advert of `address`; true when the offers changed.
    pub fn advert(
        &mut self,
        address: &str,
        n: &Nearby,
        model: &'static AirPodsModel,
        link_up: bool,
        now: Instant,
    ) -> bool {
        let seen = self.0.entry(address.to_string()).or_insert(Seen {
            present: false,
            last: now,
            lid_open: false,
            elsewhere: false,
            offer: None,
        });
        if seen.last + GONE <= now {
            gone(seen);
        }
        let arrived = !std::mem::replace(&mut seen.present, true);
        seen.last = now;
        let was_open = std::mem::replace(&mut seen.lid_open, n.lid_open);
        seen.elsewhere = n.connected_elsewhere;
        if let Some(offer) = &mut seen.offer {
            if !offer.model.single_battery && !n.lid_open && offer.state != OfferState::Connecting {
                seen.offer = None;
                return true;
            }
            if link_up || offer.batteries == n.batteries {
                return false;
            }
            offer.batteries = n.batteries.clone();
            return true;
        }
        if link_up
            || !(if model.single_battery {
                arrived
            } else {
                n.lid_open && !was_open
            })
        {
            return false;
        }
        seen.offer = Some(Offer {
            model,
            batteries: n.batteries.clone(),
            state: OfferState::Offer,
        });
        true
    }

    /// The pair's link came up: an idle or failed offer goes (connected here).
    pub fn link_up(&mut self, address: &str) -> bool {
        match self.0.get_mut(address) {
            Some(seen)
                if matches!(
                    seen.offer,
                    Some(Offer {
                        state: OfferState::Offer | OfferState::Failed,
                        ..
                    })
                ) =>
            {
                seen.offer = None;
                true
            }
            _ => false,
        }
    }

    /// Pairs unseen for 45 s are gone; their idle or failed offers go. True when the offers changed.
    pub fn expire(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for seen in self
            .0
            .values_mut()
            .filter(|s| s.present && s.last + GONE <= now)
        {
            changed |= gone(seen);
        }
        changed
    }

    pub fn set_state(&mut self, address: &str, state: OfferState) -> bool {
        match self.0.get_mut(address).and_then(|s| s.offer.as_mut()) {
            Some(offer) if offer.state != state => {
                offer.state = state;
                true
            }
            _ => false,
        }
    }

    /// "Not now", or the popup closing a Connected offer.
    pub fn dismiss(&mut self, address: &str) -> bool {
        self.0
            .get_mut(address)
            .is_some_and(|s| s.offer.take().is_some())
    }

    /// Connecting offers back to Offer.
    pub fn cancel(&mut self) -> Vec<String> {
        let mut cancelled = Vec::new();
        for (address, seen) in &mut self.0 {
            if let Some(offer) = &mut seen.offer
                && offer.state == OfferState::Connecting
            {
                offer.state = OfferState::Offer;
                cancelled.push(address.clone());
            }
        }
        cancelled
    }

    pub fn get(&self, address: &str) -> Option<&Offer> {
        self.0.get(address)?.offer.as_ref()
    }

    pub fn list(&self) -> impl Iterator<Item = (&String, &Offer)> {
        self.0
            .iter()
            .filter_map(|(a, s)| s.offer.as_ref().map(|o| (a, o)))
    }

    /// Advertising to another device (Conn "elsewhere").
    pub fn elsewhere(&self, address: &str, now: Instant) -> bool {
        self.0
            .get(address)
            .is_some_and(|s| s.present && s.elsewhere && s.last + GONE > now)
    }
}

/// No advert for 45 s: lid state forgotten, an idle or failed offer removed (true then).
fn gone(seen: &mut Seen) -> bool {
    seen.present = false;
    seen.lid_open = false;
    seen.elsewhere = false;
    let idle = matches!(
        seen.offer,
        Some(Offer {
            state: OfferState::Offer | OfferState::Failed,
            ..
        })
    );
    if idle {
        seen.offer = None;
    }
    idle
}

// ---- Hotkeys ----

/// Hotkeys.Actions: groups of one shortcut run in this order.
pub const ACTIONS: [HotkeyAction; 26] = {
    use HotkeyAction::*;
    [
        NoiseCycle,
        NoiseOff,
        NoiseTransparency,
        NoiseAdaptive,
        NoiseNoiseCancellation,
        MicCycle,
        MicStandard,
        MicVoiceIsolation,
        MicWideSpectrum,
        MixerOn,
        MixerOff,
        LowLatencyOn,
        LowLatencyOff,
        LowLatencyMicOn,
        LowLatencyMicOff,
        HandsFreeOn,
        HandsFreeOff,
        ConversationOn,
        ConversationOff,
        HearingAidOn,
        HearingAidOff,
        MediaAssistOn,
        MediaAssistOff,
        ConnectionOn,
        ConnectionOff,
        WindowToggle,
    ]
};

/// Win+Shift+A focuses the nearby popup (Hotkeys.PopupShortcut).
pub const POPUP_SHORTCUT: Shortcut = Shortcut { vk: 0x41, mods: 12 };

/// Win+Alt+N cycles noise control, Win+Alt+V mic modes. WPods' third default, Win+Alt+L for low mic latency, is left
/// out: linpods' settings page has no low mic latency.
pub fn default_bindings() -> Vec<(HotkeyAction, Shortcut)> {
    vec![
        (HotkeyAction::NoiseCycle, Shortcut { vk: 0x4E, mods: 9 }),
        (HotkeyAction::MicCycle, Shortcut { vk: 0x56, mods: 9 }),
    ]
}

/// "noise.cycle" -> ("noise.cycle", "noise").
pub fn name(action: HotkeyAction) -> String {
    wire(action)
}

/// A protocol string union value's wire name ("noiseCancellation").
fn wire<T: serde::Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

pub fn name_of(mode: ListeningMode) -> String {
    wire(mode)
}

pub fn mic_name(mode: MicMode) -> String {
    wire(mode)
}

pub fn setting(action: HotkeyAction) -> String {
    let n = name(action);
    n.split('.').next().unwrap_or_default().to_string()
}

/// The actions of one shortcut by setting, in ACTIONS order.
fn groups(actions: &[HotkeyAction]) -> Vec<Vec<HotkeyAction>> {
    let mut out: Vec<Vec<HotkeyAction>> = Vec::new();
    for a in ACTIONS.iter().filter(|a| actions.contains(a)) {
        match out.iter_mut().find(|g| setting(g[0]) == setting(*a)) {
            Some(g) => g.push(*a),
            None => out.push(vec![*a]),
        }
    }
    out
}

fn group_status(group: &[HotkeyAction], noise_and_mic: bool) -> HotkeyStatus {
    let s = setting(group[0]);
    let toggle = group.len() == 2
        && group.iter().all(|a| {
            let n = name(*a);
            n == format!("{s}.on") || n == format!("{s}.off")
        });
    if noise_and_mic && (s == "noise" || s == "mic") {
        HotkeyStatus::Conflict
    } else if group.len() == 1 {
        HotkeyStatus::Ok
    } else if toggle {
        HotkeyStatus::Toggle
    } else {
        HotkeyStatus::Conflict
    }
}

fn on_shortcut(bindings: &[(HotkeyAction, Shortcut)], shortcut: Shortcut) -> Vec<HotkeyAction> {
    bindings
        .iter()
        .filter(|(_, s)| *s == shortcut)
        .map(|(a, _)| *a)
        .collect()
}

fn statuses(actions: &[HotkeyAction]) -> Vec<(Vec<HotkeyAction>, HotkeyStatus)> {
    let groups = groups(actions);
    let has = |s: &str| groups.iter().any(|g| setting(g[0]) == s);
    let noise_and_mic = has("noise") && has("mic");
    groups
        .into_iter()
        .map(|g| {
            let status = group_status(&g, noise_and_mic);
            (g, status)
        })
        .collect()
}

/// The hotkeys page's items (Protocol.cs WriteHotkeys); `taken`: shortcuts the desktop refused.
pub fn hotkey_items(bindings: &[(HotkeyAction, Shortcut)], taken: &[Shortcut]) -> Vec<HotkeyItem> {
    bindings
        .iter()
        .map(|&(action, shortcut)| {
            let shared = on_shortcut(bindings, shortcut);
            let status = if shortcut == POPUP_SHORTCUT {
                HotkeyStatus::Reserved
            } else if taken.contains(&shortcut) {
                HotkeyStatus::Taken
            } else {
                statuses(&shared)
                    .into_iter()
                    .find(|(g, _)| g.contains(&action))
                    .map_or(HotkeyStatus::Ok, |(_, s)| s)
            };
            HotkeyItem {
                shortcut,
                action,
                char: None,
                status,
                with: shared.into_iter().filter(|a| *a != action).collect(),
            }
        })
        .collect()
}

/// What one press of `shortcut` runs, one group per setting; true when a conflicting group was left out.
pub fn runnable(
    bindings: &[(HotkeyAction, Shortcut)],
    shortcut: Shortcut,
) -> (Vec<Vec<HotkeyAction>>, bool) {
    let mut conflicted = false;
    let mut out = Vec::new();
    for (group, status) in statuses(&on_shortcut(bindings, shortcut)) {
        if status == HotkeyStatus::Conflict {
            conflicted = true;
        } else {
            out.push(group);
        }
    }
    (out, conflicted)
}

/// Stem order of the home page.
const NOISE_ORDER: [ListeningMode; 4] = [
    ListeningMode::Off,
    ListeningMode::Transparency,
    ListeningMode::Adaptive,
    ListeningMode::NoiseCancellation,
];

pub fn stem_bit(mode: ListeningMode) -> u8 {
    match mode {
        ListeningMode::Off => 0x01,
        ListeningMode::NoiseCancellation => 0x02,
        ListeningMode::Transparency => 0x04,
        ListeningMode::Adaptive => 0x08,
    }
}

pub fn off_allowed(s: &DeviceState) -> bool {
    s.capabilities & caps::ALLOW_OFF == 0 || s.allow_off != Some(false)
}

pub fn noise_allowed(s: &DeviceState, mode: ListeningMode) -> bool {
    match mode {
        ListeningMode::Off => off_allowed(s),
        ListeningMode::Adaptive => s.capabilities & caps::ADAPTIVE != 0,
        _ => true,
    }
}

/// The mode after `from` in the stored press-and-hold cycle, as a stem press picks it.
pub fn next_noise(s: &DeviceState, cycle: u8, from: ListeningMode) -> ListeningMode {
    let start = NOISE_ORDER.iter().position(|m| *m == from).unwrap_or(0);
    (1..=NOISE_ORDER.len())
        .map(|i| NOISE_ORDER[(start + i) % NOISE_ORDER.len()])
        .find(|m| cycle & stem_bit(*m) != 0 && noise_allowed(s, *m))
        .unwrap_or(from)
}

/// The home page's rules: no change with both buds out, NC/Adaptive need both in unless one-bud ANC is on. The
/// label key of the reason, None when allowed.
pub fn noise_blocked(
    s: &DeviceState,
    single_battery: bool,
    target: ListeningMode,
) -> Option<&'static str> {
    use core::EarStatus::{Disconnected, InCase, InEar, OutOfEar};
    if single_battery {
        return None;
    }
    let (left, right) = (s.left_ear, s.right_ear);
    let out = |e: Option<core::EarStatus>| matches!(e, Some(OutOfEar | InCase));
    if left != Some(InEar) && right != Some(InEar) && (out(left) || out(right)) {
        return Some("nc.outOfEarNote");
    }
    if !matches!(
        target,
        ListeningMode::NoiseCancellation | ListeningMode::Adaptive
    ) || s.one_bud_anc == Some(true)
    {
        return None;
    }
    let present = |b: Option<core::Battery>, e| {
        b.and_then(|b| b.percent).is_some() && e != Some(Disconnected)
    };
    let present = present(s.battery.left, left) as u8 + present(s.battery.right, right) as u8;
    let in_ear = (left == Some(InEar)) as u8 + (right == Some(InEar)) as u8;
    (present < 2 || in_ear == 1).then_some("nc.oneBudNote")
}

const MIC_ORDER: [MicMode; 3] = [
    MicMode::Standard,
    MicMode::VoiceIsolation,
    MicMode::WideSpectrum,
];

/// MicConfig.EffectiveMode: the saved mode if on, else the next on in the fallback order.
pub fn effective_mic(modes: &[MicMode], saved: MicMode) -> MicMode {
    let mut mode = saved;
    for _ in 0..3 {
        if modes.contains(&mode) {
            return mode;
        }
        mode = match mode {
            MicMode::VoiceIsolation => MicMode::Standard,
            MicMode::Standard => MicMode::WideSpectrum,
            MicMode::WideSpectrum => MicMode::VoiceIsolation,
        };
    }
    saved
}

/// Home page order: Standard, Voice Isolation, Wide Spectrum.
pub fn next_mic(modes: &[MicMode], from: MicMode) -> MicMode {
    let start = MIC_ORDER.iter().position(|m| *m == from).unwrap_or(0);
    (1..=3)
        .map(|i| MIC_ORDER[(start + i) % 3])
        .find(|m| modes.contains(m))
        .unwrap_or(from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use linpods_core::models;

    #[test]
    fn ear_pause_follows_wpods_rules() {
        let mut e = EarPause::default();
        assert_eq!(e.reset(true), Ear::Nothing);
        // First report: no action.
        assert_eq!(e.in_ear(2), Ear::Nothing);
        assert_eq!(
            e.in_ear(1),
            Ear::Pause {
                act: true,
                none_left: false
            }
        );
        e.pending = true;
        assert_eq!(
            e.in_ear(0),
            Ear::Pause {
                act: true,
                none_left: true
            }
        );
        // Back within the window: resume once.
        assert_eq!(e.in_ear(1), Ear::Resume { act: true });
        assert_eq!(e.in_ear(2), Ear::Nothing);
        // Removed, then the window ends: forgotten, a later return plays nothing.
        assert_eq!(
            e.in_ear(0),
            Ear::Pause {
                act: true,
                none_left: true
            }
        );
        e.pending = true;
        assert_eq!(e.expired(), Ear::Forget);
        assert_eq!(e.in_ear(2), Ear::Nothing);
        // Ear detection off: no pause; turning it off forgets what was paused.
        e.pending = true;
        assert_eq!(e.ear_detection(false), Ear::Forget);
        assert_eq!(
            e.in_ear(1),
            Ear::Pause {
                act: false,
                none_left: false
            }
        );
        e.pending = true;
        assert_eq!(e.in_ear(2), Ear::Resume { act: false });
        // Detach forgets, and the next count is a first report again.
        e.pending = true;
        assert_eq!(e.reset(true), Ear::Forget);
        assert_eq!(e.in_ear(0), Ear::Nothing);
    }

    fn battery(pct: u8, charging: bool) -> Option<core::Battery> {
        Some(core::Battery {
            percent: Some(pct),
            status: if charging {
                core::BatteryStatus::Charging
            } else {
                core::BatteryStatus::Discharging
            },
        })
    }

    #[test]
    fn low_battery_notifies_once_per_discharge() {
        let mut low = LowBattery::default();
        let mut b = core::Batteries {
            left: battery(30, false),
            right: battery(9, false),
            ..Default::default()
        };
        assert_eq!(low.check(&b), Some((1, 9)));
        b.right = battery(8, false);
        assert_eq!(low.check(&b), None);
        b.left = battery(5, false);
        assert_eq!(low.check(&b), Some((0, 5)));
        // Charging re-arms; discharging below 10 again notifies again.
        b.right = battery(8, true);
        assert_eq!(low.check(&b), None);
        b.right = battery(7, false);
        assert_eq!(low.check(&b), Some((1, 7)));
        b.case = battery(10, false);
        assert_eq!(low.check(&b), None);
    }

    #[test]
    fn ducking_levels_steps_and_restore() {
        let mut d = Ducking::default();
        // 3..7 never start an episode.
        assert_eq!(d.level(5, 40), Duck::Nothing);
        assert_eq!(d.level(1, 40), Duck::Set(40));
        assert!(!d.quiet);
        // 40 + 60 * (level - 2) / 6.
        assert_eq!(d.level(3, 40), Duck::Set(50));
        assert!(d.quiet);
        assert_eq!(d.level(7, 40), Duck::Set(90));
        assert_eq!(d.duck_percent(10), Duck::Set(85));
        assert_eq!(d.quiet(), Duck::Restore);
        assert_eq!(d.quiet(), Duck::Nothing);
        // 1/2 disarm the quiet restore; 8/9 restore.
        assert_eq!(d.level(4, 40), Duck::Nothing);
        assert_eq!(d.level(2, 40), Duck::Set(40));
        assert_eq!(d.quiet(), Duck::Nothing);
        assert_eq!(d.level(9, 40), Duck::Restore);
        assert_eq!(d.restore(), Duck::Nothing);
        // Recording from the mic restores and keeps episodes off.
        assert_eq!(d.level(1, 40), Duck::Set(40));
        assert_eq!(d.capture(true), Duck::Restore);
        assert_eq!(d.level(1, 40), Duck::Nothing);
        assert_eq!(d.capture(false), Duck::Nothing);
        assert_eq!(d.level(1, 40), Duck::Set(40));
        assert_eq!(d.level(0, 40), Duck::Nothing);
    }

    fn advert(lid_open: bool) -> Nearby {
        Nearby {
            address: Some("AA:BB:CC:DD:EE:FF".into()),
            model: None,
            batteries: core::Batteries::default(),
            lid_open,
            connected_elsewhere: true,
        }
    }

    #[test]
    fn nearby_offers_follow_the_lid() {
        let pro = models::from_model_number("A2698").expect("Pro 2");
        let a = "AA:BB:CC:DD:EE:FF";
        let t = Instant::now();
        let mut o = Offers::default();
        // Seen with the lid closed, then opened: offered.
        assert!(!o.advert(a, &advert(false), pro, false, t));
        assert!(o.elsewhere(a, t));
        assert!(o.advert(a, &advert(true), pro, false, t + Duration::from_secs(1)));
        assert_eq!(o.list().count(), 1);
        // Not now: hidden until the lid closes and opens again.
        assert!(o.dismiss(a));
        assert!(!o.advert(a, &advert(true), pro, false, t + Duration::from_secs(2)));
        assert!(!o.advert(a, &advert(false), pro, false, t + Duration::from_secs(3)));
        assert!(o.advert(a, &advert(true), pro, false, t + Duration::from_secs(4)));
        // Connecting survives the lid closing; Offer does not.
        assert!(o.set_state(a, OfferState::Connecting));
        assert!(!o.advert(a, &advert(false), pro, false, t + Duration::from_secs(5)));
        assert_eq!(o.cancel(), vec![a.to_string()]);
        assert!(o.advert(a, &advert(false), pro, false, t + Duration::from_secs(6)));
        assert_eq!(o.list().count(), 0);
        // Link up removes an idle offer; a pair connected here gets none.
        assert!(o.advert(
            a,
            &advert(true),
            pro,
            false,
            t + Duration::from_secs(7 + 45)
        ));
        assert!(o.link_up(a));
        assert!(!o.advert(a, &advert(false), pro, true, t + Duration::from_secs(53)));
        assert!(!o.advert(a, &advert(true), pro, true, t + Duration::from_secs(54)));
        // Gone after 45 s without adverts: the offer goes.
        assert!(!o.advert(a, &advert(false), pro, false, t + Duration::from_secs(55)));
        assert!(o.advert(a, &advert(true), pro, false, t + Duration::from_secs(56)));
        assert!(!o.expire(t + Duration::from_secs(56 + 44)));
        assert!(o.expire(t + Duration::from_secs(56 + 45)));
        assert!(!o.elsewhere(a, t + Duration::from_secs(56 + 45)));
        // AirPods Max: offered on arriving, kept with no lid.
        let max = models::from_model_number("A2096").expect("Max");
        let mut m = Offers::default();
        assert!(m.advert(a, &advert(false), max, false, t));
        assert!(!m.advert(a, &advert(false), max, false, t + Duration::from_secs(1)));
        assert!(m.dismiss(a));
        assert!(!m.advert(a, &advert(false), max, false, t + Duration::from_secs(2)));
        assert!(m.advert(a, &advert(false), max, false, t + Duration::from_secs(50)));
    }

    #[test]
    fn hotkey_statuses_and_groups() {
        use HotkeyAction::*;
        let n = Shortcut { vk: 0x4E, mods: 9 };
        let l = Shortcut { vk: 0x4C, mods: 9 };
        let bindings = vec![
            (NoiseCycle, n),
            (MixerOn, n),
            (LowLatencyOn, l),
            (LowLatencyOff, l),
            (MicCycle, POPUP_SHORTCUT),
        ];
        let items = hotkey_items(&bindings, &[]);
        let status = |a| items.iter().find(|i| i.action == a).map(|i| i.status);
        assert_eq!(status(NoiseCycle), Some(HotkeyStatus::Ok));
        assert_eq!(status(LowLatencyOff), Some(HotkeyStatus::Toggle));
        assert_eq!(status(MicCycle), Some(HotkeyStatus::Reserved));
        assert_eq!(items[0].with, vec![MixerOn]);
        assert_eq!(
            runnable(&bindings, n),
            (vec![vec![NoiseCycle], vec![MixerOn]], false)
        );
        assert_eq!(
            runnable(&bindings, l),
            (vec![vec![LowLatencyOn, LowLatencyOff]], false)
        );
        // Noise with a mic mode, or two noise actions, conflict; the rest still runs.
        let clash = vec![
            (NoiseOff, n),
            (MicStandard, n),
            (MixerOff, n),
            (NoiseCycle, l),
            (NoiseAdaptive, l),
        ];
        assert_eq!(runnable(&clash, n), (vec![vec![MixerOff]], true));
        assert_eq!(runnable(&clash, l), (vec![], true));
        assert_eq!(hotkey_items(&clash, &[l])[3].status, HotkeyStatus::Taken);
        assert_eq!(name(ConnectionOff), "connection.off");
        assert_eq!(setting(LowLatencyMicOn), "lowLatencyMic");
        assert_eq!(
            ACTIONS
                .iter()
                .map(|a| name(*a))
                .filter(|s| s.is_empty())
                .count(),
            0
        );
    }

    #[test]
    fn noise_and_mic_targets() {
        let mut s = DeviceState::default();
        s.capabilities = caps::LISTENING_MODE | caps::ALLOW_OFF;
        s.allow_off = Some(false);
        // Cycle NC + Transparency + Adaptive without the Adaptive capability, Off not allowed.
        assert_eq!(
            next_noise(&s, 0x0F, ListeningMode::Transparency),
            ListeningMode::NoiseCancellation
        );
        assert_eq!(
            next_noise(&s, 0x0F, ListeningMode::NoiseCancellation),
            ListeningMode::Transparency
        );
        s.allow_off = Some(true);
        assert_eq!(
            next_noise(&s, 0x0F, ListeningMode::NoiseCancellation),
            ListeningMode::Off
        );
        s.left_ear = Some(core::EarStatus::OutOfEar);
        s.right_ear = Some(core::EarStatus::InCase);
        assert_eq!(
            noise_blocked(&s, false, ListeningMode::Transparency),
            Some("nc.outOfEarNote")
        );
        assert_eq!(noise_blocked(&s, true, ListeningMode::Transparency), None);
        s.left_ear = Some(core::EarStatus::InEar);
        s.battery.left = battery(50, false);
        s.battery.right = battery(50, false);
        assert_eq!(
            noise_blocked(&s, false, ListeningMode::NoiseCancellation),
            Some("nc.oneBudNote")
        );
        assert_eq!(noise_blocked(&s, false, ListeningMode::Transparency), None);
        s.one_bud_anc = Some(true);
        assert_eq!(
            noise_blocked(&s, false, ListeningMode::NoiseCancellation),
            None
        );
        let modes = [MicMode::Standard, MicMode::WideSpectrum];
        assert_eq!(
            effective_mic(&modes, MicMode::VoiceIsolation),
            MicMode::Standard
        );
        assert_eq!(
            effective_mic(&[MicMode::VoiceIsolation], MicMode::Standard),
            MicMode::VoiceIsolation
        );
        assert_eq!(next_mic(&modes, MicMode::Standard), MicMode::WideSpectrum);
        assert_eq!(next_mic(&modes, MicMode::WideSpectrum), MicMode::Standard);
    }
}
