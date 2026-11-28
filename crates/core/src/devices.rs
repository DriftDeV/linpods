// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! BlueZ device side: connected AirPods, their changes from D-Bus signals, connect and disconnect
//! (port of BluetoothLink.cs and the link handling of ConnectionManager.cs / TrayApp.Commands.cs).

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use bluer::{Address, AdapterEvent, DeviceEvent, DeviceProperty};
use futures::stream::{self, BoxStream, SelectAll};
use futures::{Stream, StreamExt};
use tokio::time::{Instant, timeout};

use crate::models;
use crate::session::AAP_UUID;

const APPLE_VENDOR: u32 = 0x004C;
// Connect: the whole attempt has 10 s; the page is asked again when the first request ends without a link, as
// WPods asks Windows again after 6 s (TrayApp.Commands.cs:17-18, 390-404).
const LINK_WAIT: Duration = Duration::from_secs(10);
const CONNECT_REQUESTS: u32 = 2;
// Disconnect: the host may keep the ACL up after a request; a second one follows 3 s later (ConnectionManager.cs:33-34).
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const DISCONNECT_REQUESTS: u32 = 2;

/// A connected AirPods device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// "AA:BB:CC:DD:EE:FF"
    pub address: String,
    pub name: String,
}

async fn bluez() -> Result<bluer::Session> {
    bluer::Session::new().await.context("cannot reach bluetoothd over D-Bus")
}

/// Connected BlueZ devices that offer AAP or carry an Apple product ID from the model table.
pub async fn connected_airpods() -> Result<Vec<Device>> {
    airpods(&bluez().await?).await
}

async fn airpods(session: &bluer::Session) -> Result<Vec<Device>> {
    let mut found = Vec::new();
    for device in devices(session).await? {
        if !device.is_connected().await.unwrap_or(false) {
            continue;
        }
        let aap = device.uuids().await.ok().flatten().is_some_and(|uuids| uuids.contains(&AAP_UUID));
        if aap || apple_product_id(&device).await.is_some_and(|id| models::from_product_id(id).is_some()) {
            let name = device.alias().await.unwrap_or_default();
            found.push(Device { address: device.address().to_string(), name });
        }
    }
    Ok(found)
}

pub(crate) async fn bluez_devices() -> Result<Vec<bluer::Device>> {
    devices(&bluez().await?).await
}

async fn devices(session: &bluer::Session) -> Result<Vec<bluer::Device>> {
    let mut devices = Vec::new();
    for name in session.adapter_names().await? {
        let adapter = session.adapter(&name)?;
        for address in adapter.device_addresses().await? {
            devices.push(adapter.device(address)?);
        }
    }
    Ok(devices)
}

// Device ID record "bluetooth:v004Cp2024d...": vendor source Bluetooth SIG, Apple (BluetoothLink.cs:365-373).
pub(crate) async fn apple_product_id(device: &bluer::Device) -> Option<u16> {
    let modalias = device.modalias().await.ok().flatten()?;
    (modalias.source == "bluetooth" && modalias.vendor == APPLE_VENDOR).then_some(modalias.product as u16)
}

/// A D-Bus signal that may change the connected list; added objects carry what to subscribe to next.
enum Change {
    Adapter(String),
    Device(String, Address),
    Other,
}

/// The connected AirPods now, then again after every change. Driven by BlueZ D-Bus signals (adapter and device
/// added or removed, PropertiesChanged Connected / UUIDs / Modalias), no polling, as BluetoothLink.cs.
/// Ends only if bluetoothd goes away.
pub async fn connected_airpods_stream() -> Result<impl Stream<Item = Vec<Device>>> {
    let session = bluez().await?;
    let mut changes: SelectAll<BoxStream<'static, Change>> = SelectAll::new();
    let adapters = session.events().await?.map(|event| match event {
        bluer::SessionEvent::AdapterAdded(name) => Change::Adapter(name),
        bluer::SessionEvent::AdapterRemoved(_) => Change::Other,
    });
    changes.push(adapters.boxed());
    for name in session.adapter_names().await? {
        watch_adapter(&session, &name, &mut changes).await;
    }
    let first = airpods(&session).await?;
    let state = (session, changes, first.clone());
    let updates = stream::unfold(state, |(session, mut changes, mut last)| async move {
        loop {
            match changes.next().await? {
                Change::Adapter(name) => watch_adapter(&session, &name, &mut changes).await,
                Change::Device(adapter, address) => watch_device(&session, &adapter, address, &mut changes).await,
                Change::Other => {}
            }
            // An adapter or device can vanish while the list is read; the next signal reads it again.
            let Ok(list) = airpods(&session).await else { continue };
            if list != last {
                last = list.clone();
                return Some((list, (session, changes, last)));
            }
        }
    });
    Ok(stream::once(async { first }).chain(updates))
}

// Subscription failures mean the object vanished meanwhile; its removal is signalled anyway.
async fn watch_adapter(session: &bluer::Session, name: &str, changes: &mut SelectAll<BoxStream<'static, Change>>) {
    let Ok(adapter) = session.adapter(name) else { return };
    if let Ok(events) = adapter.events().await {
        let owner = name.to_string();
        changes.push(
            events
                .filter_map(move |event| {
                    let change = match event {
                        AdapterEvent::DeviceAdded(address) => Some(Change::Device(owner.clone(), address)),
                        AdapterEvent::DeviceRemoved(_) => Some(Change::Other),
                        AdapterEvent::PropertyChanged(_) => None,
                    };
                    async move { change }
                })
                .boxed(),
        );
    }
    for address in adapter.device_addresses().await.unwrap_or_default() {
        watch_device(session, name, address, changes).await;
    }
}

async fn watch_device(
    session: &bluer::Session,
    adapter: &str,
    address: Address,
    changes: &mut SelectAll<BoxStream<'static, Change>>,
) {
    let Ok(device) = session.adapter(adapter).and_then(|a| a.device(address)) else { return };
    let Ok(events) = device.events().await else { return };
    // RSSI and advert data change many times a second while anything scans; only these affect the list.
    let relevant = events.filter_map(|DeviceEvent::PropertyChanged(property)| async move {
        matches!(property, DeviceProperty::Connected(_) | DeviceProperty::Uuids(_) | DeviceProperty::Modalias(_))
            .then_some(Change::Other)
    });
    changes.push(relevant.boxed());
}

async fn paired_device(address: &str) -> Result<bluer::Device> {
    let wanted: Address = address.parse().with_context(|| format!("invalid Bluetooth address {address:?}"))?;
    for device in bluez_devices().await? {
        if device.address() == wanted && device.is_paired().await.unwrap_or(false) {
            return Ok(device);
        }
    }
    bail!("{address} is not paired with this computer")
}

/// Brings the audio link up, as WPods' Connect (TrayApp.Commands.cs:373-404, NearbyService.cs:107-182): nothing when
/// it is up already, else BlueZ Device.Connect (WPods: KSPROPERTY_ONESHOT_RECONNECT), asked twice within 10 s.
/// The page alone takes AirPods over from a phone; WPods sends nothing else first. Opening the AAP session (and
/// closing another pair's) stays with the caller.
pub async fn connect(address: &str) -> Result<()> {
    let device = paired_device(address).await?;
    if device.is_connected().await? {
        return Ok(());
    }
    let deadline = Instant::now() + LINK_WAIT;
    let mut refused = None;
    for _ in 0..CONNECT_REQUESTS {
        match timeout(deadline.saturating_duration_since(Instant::now()), device.connect()).await {
            Ok(Ok(())) => return Ok(()),
            // e.g. page timeout: ask again within the budget.
            Ok(Err(e)) => refused = Some(e),
            Err(_) => break,
        }
    }
    // BlueZ may report an error while a profile came up anyway (WPods waits for the link, not the answer).
    if device.is_connected().await.unwrap_or(false) {
        return Ok(());
    }
    Err(match refused {
        Some(e) => anyhow!(e).context(format!("{address}: no link within 10 s")),
        None => anyhow!("{address}: no link within 10 s"),
    })
}

/// Mac-like full disconnect (ConnectionManager.cs:191-298): BlueZ Device.Disconnect (WPods:
/// KSPROPERTY_ONESHOT_DISCONNECT), asked again when the link is still up 3 s later. Close the AAP session first.
pub async fn disconnect(address: &str) -> Result<()> {
    let device = paired_device(address).await?;
    // Subscribed before the request so the Connected=false signal cannot be missed.
    let mut events = device.events().await?.boxed();
    let mut refused = None;
    for _ in 0..DISCONNECT_REQUESTS {
        if !device.is_connected().await? {
            return Ok(());
        }
        if let Err(e) = device.disconnect().await {
            refused = Some(e);
            continue;
        }
        let down = async {
            while let Some(DeviceEvent::PropertyChanged(property)) = events.next().await {
                if matches!(property, DeviceProperty::Connected(false)) {
                    return;
                }
            }
        };
        if timeout(DISCONNECT_TIMEOUT, down).await.is_ok() {
            return Ok(());
        }
    }
    if !device.is_connected().await? {
        return Ok(());
    }
    Err(match refused {
        Some(e) => anyhow!(e).context(format!("{address}: link still up")),
        None => anyhow!("{address}: link still up after two disconnect requests"),
    })
}
