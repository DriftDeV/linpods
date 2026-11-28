// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! Apple proximity adverts over BLE: scan, resolve with the pair's IRK, decrypt with its ENC_KEY
//! (port of Nearby/Proximity.cs and the advert path of Nearby/NearbyService.cs).

use std::collections::HashMap;
use std::time::Duration;

use aes::Aes128;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use anyhow::{Context, Result, ensure};
use bluer::{Address, AddressType, DiscoveryFilter, DiscoveryTransport};
use futures::{Stream, StreamExt, stream};
use tokio::time::Instant;

use crate::aap::ProximityKeys;
use crate::models::{self, AirPodsModel};
use crate::state::{Batteries, Battery, BatteryStatus};

/// No advert of a pair for this long = gone (NearbyService.cs:26, 32).
pub const GONE: Duration = Duration::from_secs(45);
/// An unchanged [`Nearby`] is sent again this often, so a caller can expire pairs after [`GONE`].
pub const REPEAT: Duration = Duration::from_secs(10);

const APPLE: u16 = 0x004C;
const LENGTH: usize = 27;
const MAX_NIBBLE: u8 = 10;
const MAX_LEVEL: u8 = 100;
const ABSENT: u8 = 0xFF;
// Advertising address -> pair; RPAs rotate about every 15 min (NearbyService.cs:35, 44-45, 355-358).
const MAX_ADDRESSES: usize = 256;

/// One proximity advert, sent when it differs from the last one of the same pair, or [`REPEAT`] after it.
#[derive(Clone, Debug, PartialEq)]
pub struct Nearby {
    /// The paired AirPods whose IRK resolves the advert; None = an Apple pair none of the given keys resolves.
    pub address: Option<String>,
    /// From the advert's product ID (bytes 3-4).
    pub model: Option<&'static AirPodsModel>,
    /// Resolved pairs: exact levels from the encrypted block. Others: the clear 10 % steps.
    pub batteries: Batteries,
    pub lid_open: bool,
    /// "Connected to another device": a resolved pair with no link to this computer, unless the advert says both
    /// buds are in the closed case (NearbyService.cs:83-86, 692).
    pub connected_elsewhere: bool,
}

struct Pair {
    address: Address,
    irk: Aes128,
    enc: Aes128,
    previous: Batteries,
}

/// Scans LE (discovery filtered to Apple manufacturer data 0x004C, type 0x07 proximity pairing) on the default
/// adapter until the stream is dropped. `keys` = (paired address, its proximity keys).
pub async fn scan(keys: Vec<(String, ProximityKeys)>) -> Result<impl Stream<Item = Nearby>> {
    let mut pairs = Vec::new();
    for (address, keys) in keys {
        let address = address.parse().with_context(|| format!("invalid Bluetooth address {address:?}"))?;
        pairs.push(Pair { address, irk: irk_cipher(&keys.irk), enc: Aes128::new(&keys.enc_key.into()), previous: Batteries::default() });
    }
    let session = bluer::Session::new().await.context("cannot reach bluetoothd over D-Bus")?;
    let adapter = session.default_adapter().await.context("no Bluetooth adapter")?;
    ensure!(adapter.is_powered().await?, "Bluetooth adapter {} is off", adapter.name());
    // Duplicates on: every advert updates ManufacturerData, so lid and battery changes come through.
    adapter
        .set_discovery_filter(DiscoveryFilter {
            transport: DiscoveryTransport::Le,
            duplicate_data: true,
            ..Default::default()
        })
        .await
        .context("LE discovery filter refused")?;
    let events = adapter.discover_devices_with_changes().await.context("LE discovery not started")?.boxed();
    let resolved: HashMap<Address, Option<usize>> = HashMap::new();
    let sent: HashMap<String, (Nearby, Instant)> = HashMap::new();
    let state = (session, adapter, events, pairs, resolved, sent);
    Ok(stream::unfold(state, |(session, adapter, mut events, mut pairs, mut resolved, mut sent)| async move {
        loop {
            let bluer::AdapterEvent::DeviceAdded(address) = events.next().await? else { continue };
            let Ok(device) = adapter.device(address) else { continue };
            // Cached devices out of range keep their last advert but have no RSSI (BlueZ sets it only while seen),
            // like the RSSI -127 "lost" reports WPods skips (NearbyService.cs:299-307).
            if !matches!(device.rssi().await, Ok(Some(_))) {
                continue;
            }
            let Ok(Some(mut data)) = device.manufacturer_data().await else { continue };
            let Some(data) = data.remove(&APPLE) else { continue };
            let random = matches!(device.address_type().await, Ok(AddressType::LeRandom));
            if !is_valid(&address, random, &data) {
                continue;
            }
            if resolved.len() >= MAX_ADDRESSES && !resolved.contains_key(&address) {
                resolved.clear();
            }
            let pair = *resolved.entry(address).or_insert_with(|| pairs.iter().position(|p| resolves(&p.irk, &address)));
            let nearby = match pair {
                Some(index) => {
                    let pair = &mut pairs[index];
                    let model = models::from_product_id(model_id(&data));
                    let single = model.is_some_and(|m| m.single_battery);
                    // Bytes 5-8 are clear: an advert counts only when its encrypted levels confirm them
                    // (NearbyService.cs:366-373).
                    let Some(batteries) = read_batteries(&data, &pair.enc, single, &pair.previous) else { continue };
                    pair.previous = batteries.clone();
                    let link_up = match adapter.device(pair.address) {
                        Ok(device) => device.is_connected().await.unwrap_or(false),
                        Err(_) => false,
                    };
                    Nearby {
                        address: Some(pair.address.to_string()),
                        model,
                        batteries,
                        lid_open: lid_open(&data),
                        connected_elsewhere: !link_up && !in_closed_case(&data),
                    }
                }
                None => unresolved(&data),
            };
            let key = nearby.address.clone().unwrap_or_else(|| address.to_string());
            let now = Instant::now();
            if sent.get(&key).is_some_and(|(last, at)| *last == nearby && now - *at < REPEAT) {
                continue;
            }
            if sent.len() >= MAX_ADDRESSES && !sent.contains_key(&key) {
                sent.clear();
            }
            sent.insert(key, (nearby.clone(), now));
            return Some((nearby, (session, adapter, events, pairs, resolved, sent)));
        }
    }))
}

fn unresolved(data: &[u8]) -> Nearby {
    let model = models::from_product_id(model_id(data));
    Nearby {
        address: None,
        model,
        batteries: clear_batteries(data, model.is_some_and(|m| m.single_battery)),
        lid_open: lid_open(data),
        connected_elsewhere: false,
    }
}

/// A paired-state proximity advert (27 bytes, type 0x07, length 0x19, byte 2 = 01) from a resolvable private address
/// (random, top bits 01) (Proximity.cs:21-24).
fn is_valid(address: &Address, random: bool, data: &[u8]) -> bool {
    random && address[0] >> 6 == 0b01 && data.len() == LENGTH && data[0] == 0x07 && data[1] as usize == LENGTH - 2 && data[2] == 0x01
}

/// Bytes 3-4 little-endian: the Apple Bluetooth product ID (Proximity.cs:26-27).
fn model_id(data: &[u8]) -> u16 {
    u16::from_le_bytes([data[3], data[4]])
}

/// Byte 8 bit 3 set = lid closed (Proximity.cs:29).
fn lid_open(data: &[u8]) -> bool {
    data[8] & 0x08 == 0
}

/// Lid closed and status bit 2 (both buds in the case) (Proximity.cs:34-35, NearbyService.cs:446).
fn in_closed_case(data: &[u8]) -> bool {
    !lid_open(data) && data[5] & 0x04 != 0
}

/// AAP delivers the IRK least-significant byte first; AES takes it reversed (Proximity.cs:37-44).
fn irk_cipher(irk: &[u8; 16]) -> Aes128 {
    let mut key = *irk;
    key.reverse();
    Aes128::new(&key.into())
}

/// Core Vol 3 Part H 2.2.2: the low 24 bits (hash) equal ah(IRK, prand = the top 24 bits) (Proximity.cs:54-64).
fn resolves(irk: &Aes128, address: &Address) -> bool {
    let mut block = [0u8; 16];
    block[13..].copy_from_slice(&address[..3]);
    let mut block = block.into();
    irk.encrypt_block(&mut block);
    block[13..] == address[3..]
}

/// Levels from the clear nibbles: byte 6 pods (bit 5 of byte 5 = left in the low nibble), byte 7 high nibble
/// charging flags, low nibble the case (Proximity.cs:73-97).
fn clear_batteries(data: &[u8], single: bool) -> Batteries {
    let left_first = data[5] & 0x20 != 0;
    let (low, high, flags) = (data[6] & 0x0F, data[6] >> 4, data[7] >> 4);
    if single {
        return Batteries { headphone: from_nibble(low, flags & 1 != 0), ..Batteries::default() };
    }
    let (left, right) = if left_first { (low, high) } else { (high, low) };
    let (left_flag, right_flag) = if left_first { (1, 2) } else { (2, 1) };
    Batteries {
        left: from_nibble(left, flags & left_flag != 0),
        right: from_nibble(right, flags & right_flag != 0),
        case: from_nibble(data[7] & 0x0F, flags & 4 != 0),
        headphone: None,
    }
}

/// Exact levels from the encrypted payload (bytes 11..27, AES-128-ECB with ENC_KEY) when they confirm the clear
/// nibbles (within 10 %): none disagrees and at least one agrees; else None. A decrypted level that is neither valid
/// nor absent keeps the value from `previous` (Proximity.cs:66-106).
fn read_batteries(data: &[u8], enc: &Aes128, single: bool, previous: &Batteries) -> Option<Batteries> {
    let clear = clear_batteries(data, single);
    let mut plain = <[u8; 16]>::try_from(&data[11..]).ok()?.into();
    enc.decrypt_block(&mut plain);
    if single {
        let headphone = (1..=3)
            .find(|&i| plain[i] & 0x7F <= MAX_LEVEL)
            .map_or(previous.headphone, |i| from_level(plain[i], previous.headphone));
        return (agree(clear.headphone, headphone) == Some(true))
            .then(|| Batteries { headphone, ..Batteries::default() });
    }
    let left_first = data[5] & 0x20 != 0;
    let (left_at, right_at) = if left_first { (1, 2) } else { (2, 1) };
    let decrypted = Batteries {
        left: from_level(plain[left_at], previous.left),
        right: from_level(plain[right_at], previous.right),
        case: from_level(plain[3], previous.case),
        headphone: None,
    };
    let votes = [
        agree(clear.left, decrypted.left),
        agree(clear.right, decrypted.right),
        agree(clear.case, decrypted.case),
    ];
    (!votes.contains(&Some(false)) && votes.contains(&Some(true))).then_some(decrypted)
}

fn from_nibble(nibble: u8, charging: bool) -> Option<Battery> {
    (nibble <= MAX_NIBBLE).then(|| Battery { percent: Some(nibble * 10), status: status(charging) })
}

// Bit 7 = charging, bits 0-6 = level (Proximity.cs:111-120).
fn from_level(value: u8, previous: Option<Battery>) -> Option<Battery> {
    if value == ABSENT {
        return None;
    }
    let level = value & 0x7F;
    if level > MAX_LEVEL {
        return previous;
    }
    Some(Battery { percent: Some(level), status: status(value >= 0x80) })
}

fn status(charging: bool) -> BatteryStatus {
    if charging { BatteryStatus::Charging } else { BatteryStatus::Discharging }
}

// None = nothing to compare (either side absent) (Proximity.cs:122-124).
fn agree(clear: Option<Battery>, decrypted: Option<Battery>) -> Option<bool> {
    let (Some(clear), Some(decrypted)) = (clear?.percent, decrypted?.percent) else { return None };
    Some(clear.abs_diff(decrypted) <= 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IRK: [u8; 16] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xF0, 0x01];
    const ENC: [u8; 16] = [0x0F, 0x1E, 0x2D, 0x3C, 0x4B, 0x5A, 0x69, 0x78, 0x87, 0x96, 0xA5, 0xB4, 0xC3, 0xD2, 0xE1, 0xF0];

    // Builds the RPA the way an advertiser does: prand with top bits 01, hash = ah(IRK, prand) (Proximity.cs:54-64).
    fn rpa(irk: &[u8; 16], prand: [u8; 3]) -> Address {
        let mut block = [0u8; 16];
        block[13..].copy_from_slice(&prand);
        let mut block = block.into();
        irk_cipher(irk).encrypt_block(&mut block);
        Address::new([prand[0], prand[1], prand[2], block[13], block[14], block[15]])
    }

    // Proximity.cs:10-12 layout: [0] 07, [1] 19, [2] 01, [3..4] model, [5] status, [6] pods, [7] flags|case, [8] lid,
    // [11..26] AES-128-ECB(ENC_KEY) of {?, level 1, level 2, case level, ...}.
    fn advert(model: u16, status: u8, pods: u8, flags_case: u8, lid: u8, levels: [u8; 3]) -> Vec<u8> {
        let mut data = vec![0x07, 0x19, 0x01];
        data.extend_from_slice(&model.to_le_bytes());
        data.extend_from_slice(&[status, pods, flags_case, lid, 0x00, 0x00]);
        let mut plain = [0u8; 16];
        plain[1..4].copy_from_slice(&levels);
        let mut block = plain.into();
        Aes128::new(&ENC.into()).encrypt_block(&mut block);
        data.extend_from_slice(&block);
        data
    }

    #[test]
    fn ah_matches_the_core_spec_vector() {
        // Core Vol 3 Part H D.7: IRK ec0234a3 57c8ad05 341010a6 0a397d9b, prand 708194 -> hash 0dfbaa. AAP sends the
        // IRK least-significant byte first, so it arrives reversed (Proximity.cs:37-44).
        let mut irk = [0xEC, 0x02, 0x34, 0xA3, 0x57, 0xC8, 0xAD, 0x05, 0x34, 0x10, 0x10, 0xA6, 0x0A, 0x39, 0x7D, 0x9B];
        irk.reverse();
        assert!(resolves(&irk_cipher(&irk), &Address::new([0x70, 0x81, 0x94, 0x0D, 0xFB, 0xAA])));
        assert!(!resolves(&irk_cipher(&irk), &Address::new([0x70, 0x81, 0x94, 0x0D, 0xFB, 0xAB])));
    }

    #[test]
    fn resolves_only_with_its_irk() {
        let address = rpa(&IRK, [0x5A, 0x12, 0x34]);
        assert!(resolves(&irk_cipher(&IRK), &address));
        let mut other = IRK;
        other[0] ^= 1;
        assert!(!resolves(&irk_cipher(&other), &address));
        // Top bits 01 = resolvable private address; random address type required (Proximity.cs:22-24).
        let data = advert(0x2024, 0x20, 0x98, 0x48, 0x00, [0x5A, 0x50, 0x64]);
        assert!(is_valid(&address, true, &data));
        assert!(!is_valid(&address, false, &data));
        assert!(!is_valid(&Address::new([0xC0, 0, 0, 0, 0, 0]), true, &data));
        assert!(!is_valid(&address, true, &data[..26]));
    }

    #[test]
    fn decrypted_levels_confirm_clear_nibbles() {
        let enc = Aes128::new(&ENC.into());
        // Status bit 5: left in the low nibble (8 = 80 %), right high (9 = 90 %); flags 4 = case charging, case 8.
        // Encrypted: left 0x52 = 82 %, right 0x5A = 90 %, case 0x80|0x50 = 80 % charging.
        let data = advert(0x2024, 0x20, 0x98, 0x48, 0x00, [0x52, 0x5A, 0xD0]);
        let batteries = read_batteries(&data, &enc, false, &Batteries::default()).expect("confirmed");
        assert_eq!(batteries.left, Some(Battery { percent: Some(82), status: BatteryStatus::Discharging }));
        assert_eq!(batteries.right, Some(Battery { percent: Some(90), status: BatteryStatus::Discharging }));
        assert_eq!(batteries.case, Some(Battery { percent: Some(80), status: BatteryStatus::Charging }));
        // Clear left nibble flipped to 20 %: the encrypted 82 % disagrees, the advert is dropped.
        let mut tampered = data.clone();
        tampered[6] = 0x92;
        assert_eq!(read_batteries(&tampered, &enc, false, &Batteries::default()), None);
        // Another pair's key decrypts noise: dropped.
        let mut wrong = ENC;
        wrong[15] ^= 0xFF;
        assert_eq!(read_batteries(&data, &Aes128::new(&wrong.into()), false, &Batteries::default()), None);
        // Absent level (FF) on the case: nothing to compare there, the pods still confirm.
        let no_case = advert(0x2024, 0x20, 0x98, 0x4F, 0x00, [0x52, 0x5A, 0xFF]);
        let batteries = read_batteries(&no_case, &enc, false, &Batteries::default()).expect("pods confirm");
        assert_eq!(batteries.case, None);
        // An invalid level (0x7F) keeps the previous value.
        let previous = Batteries { case: Some(Battery { percent: Some(77), status: BatteryStatus::Charging }), ..Batteries::default() };
        let stale = advert(0x2024, 0x20, 0x98, 0x4F, 0x00, [0x52, 0x5A, 0x7F]);
        assert_eq!(read_batteries(&stale, &enc, false, &previous).map(|b| b.case), Some(previous.case));
    }

    #[test]
    fn single_battery_and_clear_fallback() {
        let enc = Aes128::new(&ENC.into());
        // AirPods Max: low nibble 6 = 60 %, flag 1 = charging; encrypted 0xBE = 62 % charging (Proximity.cs:80-93).
        let data = advert(0x200A, 0x00, 0x06, 0x10, 0x00, [0xBE, 0xFF, 0xFF]);
        let batteries = read_batteries(&data, &enc, true, &Batteries::default()).expect("confirmed");
        assert_eq!(batteries.headphone, Some(Battery { percent: Some(62), status: BatteryStatus::Charging }));
        assert_eq!(batteries.left, None);
        // Unresolved adverts show the clear nibbles; status bit 5 clear = right in the low nibble.
        let data = advert(0x2024, 0x00, 0x98, 0x2A, 0x08, [0, 0, 0]);
        let nearby = unresolved(&data);
        assert_eq!(nearby.model.map(|m| m.name), Some("AirPods Pro 2"));
        assert_eq!(nearby.batteries.right.and_then(|b| b.percent), Some(80));
        assert_eq!(nearby.batteries.left, Some(Battery { percent: Some(90), status: BatteryStatus::Charging }));
        // Case nibble 0xA = 100 %, flags 2 = only the left bud charging.
        assert_eq!(nearby.batteries.case, Some(Battery { percent: Some(100), status: BatteryStatus::Discharging }));
        assert!(!nearby.lid_open && !nearby.connected_elsewhere);
    }

    #[test]
    fn lid_and_case_bits() {
        // Byte 8 bit 3 = lid closed; byte 5 bit 2 = both buds in the case (Proximity.cs:29-35).
        let closed = advert(0x2024, 0x04, 0x98, 0x48, 0x08, [0, 0, 0]);
        assert!(!lid_open(&closed) && in_closed_case(&closed));
        let open = advert(0x2024, 0x04, 0x98, 0x48, 0x00, [0, 0, 0]);
        assert!(lid_open(&open) && !in_closed_case(&open));
        assert_eq!(model_id(&open), 0x2024);
    }
}
