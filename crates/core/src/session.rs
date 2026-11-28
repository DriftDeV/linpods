// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! One AAP channel over BlueZ L2CAP (port of AapSession.cs; the WPods.Service pipe is replaced by a SeqPacket socket).

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use bluer::l2cap::{SeqPacket, Socket, SocketAddr};
use bluer::{Address, AddressType, Uuid};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{sleep, sleep_until, timeout};

use crate::aap::{self, ProximityKeys};
use crate::devices::{apple_product_id, bluez_devices};
use crate::models;
use crate::state::{DEFAULT_STEM_MODES, DeviceState, HeartRateStatus, NoiseControl, SavedSettings, caps};

/// errno ENOTCONN (Linux).
const ENOTCONN: i32 = 107;
/// How long a just-connected channel may take to finish L2CAP configuration.
const CHANNEL_READY_TIMEOUT: Duration = Duration::from_secs(3);

/// AAP service UUID (Native.cs:28, RadioDriver.cs:21).
pub const AAP_UUID: Uuid = Uuid::from_u128(0x74ec2172_0bad_4d01_8f77_997b2be0722a);
const AAP_PSM: u16 = 0x1001;
/// Largest AAP packet, also the receive MTU WPods.Service configures (Protocol.cs:72, HciProxy.cs:17).
const MAX_PACKET: u16 = 1691;
// The service answers an open within 10 s (ServicePipes.cs:53, Protocol.cs: 121 timeout).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
// AapSession.cs:43-52.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const KEYS_TIMEOUT: Duration = Duration::from_secs(3);
const KEYS_REQUESTS: u32 = 2;
const INITIAL_REPORT_WINDOW: Duration = Duration::from_secs(1);
const INITIAL_REPORT_TIMEOUT: Duration = Duration::from_secs(60);
const HEART_RATE_FIRST_READING: Duration = Duration::from_secs(12);
const HEART_RATE_ATTEMPTS: u32 = 3;
const HEART_RATE_PERIOD_US: u32 = 1_000_000;
// Turning Hearing Assist on writes the modes first, off writes it first, 300 ms apart (AapSession.cs:380-445).
const HEARING_GAP: Duration = Duration::from_millis(300);
const EVENT_QUEUE: usize = 256;
// A START is resent when no audio came within 1 s, 5 tries in all (MicPipeline.cs:60-64).
const START_TRIES: u32 = 5;
const FIRST_AUDIO: Duration = Duration::from_secs(1);

// Stem cycle bits (StemModes, DeviceState.cs:95-104).
const STEM_OFF: u8 = 0x01;
const STEM_NOISE_CANCELLATION: u8 = 0x02;
const STEM_TRANSPARENCY: u8 = 0x04;
const STEM_ADAPTIVE: u8 = 0x08;

pub use crate::devices::{Device, connected_airpods};

#[derive(Debug)]
pub enum Event {
    /// After every change.
    State(DeviceState),
    /// Inbound 0x58 mic audio packet, header included, as received. Dropped when the receiver lags.
    MicPacket(Vec<u8>),
    /// Conversation-awareness level (AAP 0x4B byte 9), sent when it changes.
    Conversation(u8),
    /// The channel ended; the reason. Sent once, nothing follows.
    Closed(String),
}

struct Shared {
    socket: SeqPacket,
    state: Mutex<DeviceState>,
    events: mpsc::Sender<Event>,
    closed: AtomicBool,
    /// Between start_mic and stop_mic.
    mic_wanted: AtomicBool,
    /// 0x58 audio arrived since the last start_mic.
    mic_audio: AtomicBool,
    /// When the init packets were written (Ready).
    ready_at: OnceLock<Instant>,
    /// Last 0x31 reply: None = none yet, Some(None) = a reply without both keys.
    keys: watch::Sender<Option<Option<ProximityKeys>>>,
    /// Counts heart-rate readings.
    readings: watch::Sender<u32>,
    // Serialize the stem cycle (0x1A), Hearing Aid / Media Assist and heart-rate changes (AapSession.cs:59-64).
    stem_gate: tokio::sync::Mutex<()>,
    hearing_gate: tokio::sync::Mutex<()>,
    heart_rate_gate: tokio::sync::Mutex<()>,
    heart_rate_task: Mutex<Option<JoinHandle<()>>>,
    stream_sequence: AtomicU8,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, DeviceState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn emit_state(&self) {
        let state = self.state().clone();
        // A dropped receiver only means nobody listens.
        let _ = self.events.send(Event::State(state)).await;
    }

    async fn emit_if(&self, changed: bool) {
        if changed {
            self.emit_state().await;
        }
    }

    /// Writes one AAP packet (one L2CAP SDU).
    async fn send(&self, packet: &[u8]) -> Result<()> {
        ensure!(!self.closed.load(Ordering::SeqCst), "AAP session closed");
        let written = timeout(WRITE_TIMEOUT, self.socket.send(packet))
            .await
            .context("AAP write timed out after 5 s")?
            .context("AAP write failed")?;
        ensure!(written == packet.len(), "short AAP write: {written} of {} bytes", packet.len());
        Ok(())
    }

    /// Writes a 0x09 setting, then applies the same bytes as the device echo would (AapSession.cs:1042-1059).
    async fn send_setting(&self, packet: &[u8]) -> Result<()> {
        self.send(packet).await?;
        let changed = aap::apply_setting(packet, &mut self.state());
        self.emit_if(changed).await;
        Ok(())
    }

    /// Writes a 0x53 record, then applies it as the device report would; the AirPods do not echo it
    /// (AapSession.cs:1061-1078).
    async fn send_media_assist(&self, packet: &[u8]) -> Result<()> {
        self.send(packet).await?;
        let changed = aap::apply(packet, &mut self.state());
        self.emit_if(changed).await;
        Ok(())
    }

    async fn set_heart_rate_status(&self, status: HeartRateStatus, clear_reading: bool) {
        let changed = {
            let mut state = self.state();
            let changed = state.heart_rate != status || (clear_reading && state.heart_rate_bpm.is_some());
            state.heart_rate = status;
            if clear_reading {
                state.heart_rate_bpm = None;
            }
            changed
        };
        self.emit_if(changed).await;
    }

    fn next_sequence(&self) -> u8 {
        self.stream_sequence.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
    }

    async fn close(&self, reason: String) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
        let _ = self.events.send(Event::Closed(reason)).await;
    }
}

struct Inner {
    shared: Arc<Shared>,
    tasks: Mutex<Vec<AbortHandle>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        for task in self.tasks.get_mut().unwrap_or_else(PoisonError::into_inner).iter() {
            task.abort();
        }
    }
}

/// An open AAP channel. Dropping the last clone closes it.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

impl Session {
    /// Connects PSM 0x1001 and runs the AapSession.cs init: handshake, any reply, 100 ms, feature flags,
    /// notification filter (AapSession.cs:737-765). Returns once that is written; then call [`Session::apply_saved`].
    pub async fn open(address: &str) -> Result<(Session, mpsc::Receiver<Event>)> {
        let addr: Address = address.parse().with_context(|| format!("invalid Bluetooth address {address:?}"))?;
        let socket = Socket::<SeqPacket>::new_seq_packet()?;
        socket.bind(SocketAddr::any_br_edr())?;
        socket.set_recv_mtu(MAX_PACKET)?;
        let socket = timeout(CONNECT_TIMEOUT, socket.connect(SocketAddr::new(addr, AddressType::BrEdr, AAP_PSM)))
            .await
            .context("AAP channel (L2CAP PSM 0x1001): no answer within 10 s")?
            .context("AAP channel (L2CAP PSM 0x1001) not opened; is the device connected?")?;
        // bluer's connect() returns before L2CAP configuration completes; until then writes fail with ENOTCONN.
        // The handshake goes out here, retried until the channel is ready (the reply waits in the socket).
        let ready_by = tokio::time::Instant::now() + CHANNEL_READY_TIMEOUT;
        loop {
            match socket.send(&aap::HANDSHAKE).await {
                Ok(_) => break,
                Err(e) if e.raw_os_error() == Some(ENOTCONN) && tokio::time::Instant::now() < ready_by => {
                    sleep(Duration::from_millis(20)).await;
                }
                Err(e) => return Err(e).context("handshake not written"),
            }
        }

        let mut state = DeviceState::default();
        // Until 0x1D arrives the product ID stands in for the model (AapSession.cs:104-109).
        let product = match bluez_devices().await {
            Ok(devices) => match devices.iter().find(|d| d.address() == addr) {
                Some(device) => apple_product_id(device).await,
                None => None,
            },
            Err(_) => None,
        };
        if let Some(model) = product.and_then(models::from_product_id) {
            state.model_number = model.numbers.first().map(|n| n.to_string());
            state.model_name = Some(model.name.to_string());
            state.set_baseline(model.capabilities);
        }
        // The notification filter below tells the buds ear detection is on (AapSession.cs:113, 759).
        state.ear_detection = Some(true);

        let (events, receiver) = mpsc::channel(EVENT_QUEUE);
        let shared = Arc::new(Shared {
            socket,
            state: Mutex::new(state),
            events,
            closed: AtomicBool::new(false),
            mic_wanted: AtomicBool::new(false),
            mic_audio: AtomicBool::new(false),
            ready_at: OnceLock::new(),
            keys: watch::Sender::new(None),
            readings: watch::Sender::new(0),
            stem_gate: tokio::sync::Mutex::new(()),
            hearing_gate: tokio::sync::Mutex::new(()),
            heart_rate_gate: tokio::sync::Mutex::new(()),
            heart_rate_task: Mutex::new(None),
            stream_sequence: AtomicU8::new(0),
        });
        let session = Session { inner: Arc::new(Inner { shared: shared.clone(), tasks: Mutex::new(Vec::new()) }) };
        let (first_packet, first_packet_rx) = oneshot::channel();
        let (first_setting, first_setting_rx) = oneshot::channel();
        session.spawn(read_loop(shared.clone(), first_packet, first_setting));

        match timeout(HANDSHAKE_TIMEOUT, first_packet_rx).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => bail!("the AirPods closed the AAP channel during the handshake"),
            Err(_) => bail!("no reply to the AAP handshake within 10 s"),
        }
        sleep(Duration::from_millis(100)).await;
        session.send(&aap::FEATURE_FLAGS).await.context("feature flags not written")?;
        session.send(&aap::request_notifications(true)).await.context("notification request not written")?;
        let _ = shared.ready_at.set(Instant::now());
        shared.state().ready = true;
        shared.emit_state().await;
        session.spawn(initial_report(shared, first_setting_rx));
        Ok((session, receiver))
    }

    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        drop(self.spawn_tracked(task));
    }

    /// Spawns a task that ends with the session.
    fn spawn_tracked(&self, task: impl Future<Output = ()> + Send + 'static) -> JoinHandle<()> {
        let handle = tokio::spawn(task);
        self.inner.tasks.lock().unwrap_or_else(PoisonError::into_inner).push(handle.abort_handle());
        handle
    }

    /// Writes one AAP packet (one L2CAP SDU).
    pub async fn send(&self, packet: &[u8]) -> Result<()> {
        self.inner.shared.send(packet).await
    }

    /// The newest request stays shown until reported back, so echoes of earlier requests cause no flicker; requests
    /// not reported back within 3 s give way to the device's latest report (AapSession.cs:205-249, 907-937).
    pub async fn set_noise_control(&self, mode: NoiseControl) -> Result<()> {
        let shared = &self.inner.shared;
        let id = {
            let mut state = shared.state();
            let id = state.push_listening_mode(mode as u8, Instant::now());
            if !state.watching_modes {
                state.watching_modes = true;
                self.spawn(watch_listening_modes(shared.clone()));
            }
            id
        };
        let packet = aap::setting(aap::LISTENING_MODE, mode as u8, 0);
        if let Err(e) = shared.send(&packet).await {
            let changed = shared.state().drop_listening_mode(id);
            shared.emit_if(changed).await;
            return Err(e);
        }
        // Optimistic update, unless a newer request was made meanwhile.
        let changed = {
            let mut state = shared.state();
            state.is_newest_listening_mode(id) && aap::apply_setting(&packet, &mut state)
        };
        shared.emit_if(changed).await;
        Ok(())
    }

    /// Writes a 0x09 control setting, then applies it as the device echo would (AapSession.cs:1042-1058). Listening
    /// mode, allow off and stem modes go through their own methods; Hearing Aid / Hearing Assist through
    /// [`Session::set_hearing_modes`].
    pub async fn set_setting(&self, id: u8, value: u8) -> Result<()> {
        match id {
            aap::LISTENING_MODE => {
                let mode = NoiseControl::from_byte(value).with_context(|| format!("listening mode {value} is not 1..=4"))?;
                return self.set_noise_control(mode).await;
            }
            aap::ALLOW_OFF => {
                ensure!(matches!(value, 1 | 2), "allow off {value}: 1 on, 2 off");
                return self.set_allow_off(value == 1).await;
            }
            aap::STEM_MODES => return self.set_stem_modes(value).await,
            aap::HEARING_AID | aap::HEARING_ASSIST => bail!("0x{id:02X}: use set_hearing_modes"),
            aap::TONE_VOLUME => ensure!(value <= 100, "tone volume {value} is over 100"),
            aap::MIC_SIDE | aap::PRESS_SPEED | aap::HOLD_DURATION => ensure!(value <= 2, "setting 0x{id:02X}: {value} is over 2"),
            _ => {}
        }
        let extra = if id == aap::TONE_VOLUME { 0x50 } else { 0x00 };
        self.inner.shared.send_setting(&aap::setting(id, value, extra)).await
    }

    /// Writes the stem press-and-hold cycle 0x1A (AapSession.cs:326-365). Store it with [`SavedSettings::update`].
    pub async fn set_stem_modes(&self, modes: u8) -> Result<()> {
        ensure!(aap::is_valid_stem_modes(modes), "stem modes 0x{modes:02X}: pick at least two of 0x01/0x02/0x04/0x08");
        let capabilities = self.inner.shared.state().capabilities;
        ensure!(capabilities & caps::LISTENING_MODE != 0, "this AirPods device has no listening modes");
        ensure!(
            modes & STEM_ADAPTIVE == 0 || capabilities & caps::ADAPTIVE != 0,
            "this AirPods device has no Adaptive listening mode"
        );
        let _gate = self.inner.shared.stem_gate.lock().await;
        self.inner.shared.send_setting(&aap::setting(aap::STEM_MODES, modes, 0)).await
    }

    /// Writes 0x34. Off also drops Off from the stem cycle and moves an Off listening mode to Transparency
    /// (AapSession.cs:271-291, 1001-1040). Store it with [`SavedSettings::update`].
    pub async fn set_allow_off(&self, on: bool) -> Result<()> {
        let shared = &self.inner.shared;
        ensure!(shared.state().capabilities & caps::ALLOW_OFF != 0, "this AirPods device has no Allow Off setting");
        shared.send_setting(&aap::setting(aap::ALLOW_OFF, aap::bool_byte(on), 0)).await?;
        if on {
            return Ok(());
        }
        {
            let _gate = shared.stem_gate.lock().await;
            let current = shared.state().stem_modes.filter(|&m| aap::is_valid_stem_modes(m)).unwrap_or(DEFAULT_STEM_MODES);
            if current & STEM_OFF != 0 {
                shared.send_setting(&aap::setting(aap::STEM_MODES, without_off(current), 0)).await?;
            }
        }
        if shared.state().noise_control == Some(NoiseControl::Off) {
            self.set_noise_control(NoiseControl::Transparency).await?;
        }
        Ok(())
    }

    /// The attach writes of AapSession.cs init (737-801), from 1 s after Ready: the notification filter again when
    /// ear detection is off, allow off (when supported), the stem cycle, ear detection, mic side. The AirPods never
    /// report these on attach. Then keep `saved` current with [`SavedSettings::update`]; keys: [`Session::proximity_keys`].
    pub async fn apply_saved(&self, saved: &SavedSettings) -> Result<()> {
        let shared = &self.inner.shared;
        if let Some(&ready) = shared.ready_at.get() {
            sleep_until((ready + INITIAL_REPORT_WINDOW).into()).await;
        }
        if !saved.ear_detection {
            shared.send(&aap::request_notifications(false)).await.context("notification request not written")?;
        }
        if shared.state().capabilities & caps::ALLOW_OFF != 0 {
            shared.send_setting(&aap::setting(aap::ALLOW_OFF, aap::bool_byte(saved.allow_off), 0)).await.context("allow off not written")?;
        }
        self.write_stem_modes_on_attach(saved.stem_modes).await.context("stem modes not written")?;
        let ear_detection = aap::setting(aap::EAR_DETECTION, aap::bool_byte(saved.ear_detection), 0);
        shared.send_setting(&ear_detection).await.context("ear detection not written")?;
        let mic_side = if saved.mic_side <= 2 { saved.mic_side } else { 0 };
        shared.send_setting(&aap::setting(aap::MIC_SIDE, mic_side, 0)).await.context("mic side not written")?;
        shared.state().saved_applied = true;
        shared.emit_state().await;
        Ok(())
    }

    // iOS writes 0x1A on every reconnect and the AirPods never report it on attach, so the stored mask is written,
    // without Adaptive when the pair lacks it and without Off when allow off is off (AapSession.cs:951-995).
    async fn write_stem_modes_on_attach(&self, stored: u8) -> Result<()> {
        let shared = &self.inner.shared;
        let (capabilities, allow_off) = {
            let state = shared.state();
            (state.capabilities, state.allow_off)
        };
        if capabilities & caps::LISTENING_MODE == 0 {
            return Ok(());
        }
        let _gate = shared.stem_gate.lock().await;
        shared.send_setting(&aap::setting(aap::STEM_MODES, attach_stem_modes(stored, capabilities, allow_off), 0)).await
    }

    /// Hearing Aid (0x2C) and Media Assist (0x53 calls / media flags) share Hearing Assist (0x33), on while any is on;
    /// None keeps the shown value (AapSession.cs:374-461).
    pub async fn set_hearing_modes(&self, hearing_aid: Option<bool>, calls: Option<bool>, media: Option<bool>) -> Result<()> {
        let shared = &self.inner.shared;
        ensure!(
            shared.state().hearing_aid_enrolled == Some(true),
            "Hearing Aid has not been reported as configured on this AirPods device"
        );
        let _gate = shared.hearing_gate.lock().await;
        let (modes, assist, assist_now) = {
            let state = shared.state();
            let record = state.media_assist.clone();
            ensure!(
                record.is_some() || (calls.is_none() && media.is_none()),
                "Media Assist has not been reported by this AirPods device"
            );
            let aid = hearing_aid.unwrap_or(state.hearing_aid_enabled);
            let calls = calls.unwrap_or(state.media_assist_calls == Some(true));
            let media = media.unwrap_or(state.media_assist_media == Some(true));
            let mut modes = Vec::new();
            if state.hearing_aid_byte != Some(aap::bool_byte(aid)) {
                modes.push(aap::hearing_aid(aid).to_vec());
            }
            if let Some(record) = record
                && (record[aap::MEDIA_ASSIST_CALLS] != aap::bool_byte(calls)
                    || record[aap::MEDIA_ASSIST_MEDIA] != aap::bool_byte(media))
            {
                modes.push(aap::media_assist(&record, calls, media));
            }
            (modes, aid || calls || media, state.hearing_assist)
        };
        if assist_now == Some(assist) {
            return send_hearing_modes(shared, &modes).await;
        }
        let hearing_assist = aap::setting(aap::HEARING_ASSIST, aap::bool_byte(assist), 0);
        if assist {
            send_hearing_modes(shared, &modes).await?;
        } else {
            shared.send_setting(&hearing_assist).await?;
        }
        if !modes.is_empty() {
            sleep(HEARING_GAP).await;
        }
        if assist { shared.send_setting(&hearing_assist).await } else { send_hearing_modes(shared, &modes).await }
    }

    /// Starts (3 attempts of 12 s each for a first reading) or stops the heart-rate stream; the last call wins
    /// (AapSession.cs:463-499, 858-899). Only for devices reporting heart-rate support (AirPods Pro 3).
    pub async fn set_heart_rate(&self, on: bool) -> Result<()> {
        let shared = &self.inner.shared;
        ensure!(
            !on || shared.state().capabilities & caps::HEART_RATE != 0,
            "heart-rate streaming needs a device that reports AirPods Pro 3 support"
        );
        let _gate = shared.heart_rate_gate.lock().await;
        let running = shared.heart_rate_task.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(task) = running {
            task.abort();
            let _ = task.await;
        }
        if on {
            shared.set_heart_rate_status(HeartRateStatus::Starting, false).await;
            let task = self.spawn_tracked(run_heart_rate(shared.clone()));
            *shared.heart_rate_task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
            return Ok(());
        }
        shared.set_heart_rate_status(HeartRateStatus::Off, true).await;
        shared.send(&aap::heart_rate_stream(shared.next_sequence(), aap::HEART_RATE_SERVICE, 0)).await?;
        shared.send(&aap::heart_rate_stream(shared.next_sequence(), aap::HEART_RATE_LEGACY_SERVICE, 0)).await
    }

    /// Asks for the pair's proximity keys (0x30) and waits 3 s for the 0x31 reply, two requests in all
    /// (AapSession.cs:802-812). Store them in [`SavedSettings::keys`] for [`crate::nearby::scan`].
    pub async fn proximity_keys(&self) -> Result<ProximityKeys> {
        let shared = &self.inner.shared;
        let mut replies = shared.keys.subscribe();
        for _ in 0..KEYS_REQUESTS {
            replies.mark_unchanged();
            shared.send(&aap::REQUEST_KEYS).await?;
            match timeout(KEYS_TIMEOUT, replies.changed()).await {
                Ok(Ok(())) => {
                    let reply = replies.borrow_and_update().clone();
                    return reply.flatten().context("keys reply without IRK and ENC_KEY");
                }
                Ok(Err(_)) => bail!("AAP session closed"),
                Err(_) => {}
            }
        }
        bail!("no keys reply within 3 s ({KEYS_REQUESTS} requests)")
    }

    /// StartMicrophone (MicPipeline.cs:86); 0x58 audio then arrives as [`Event::MicPacket`]. Returns once the first
    /// START is written; it is resent in the background each second until audio comes, 5 STARTs in all, or stop_mic.
    pub async fn start_mic(&self) -> Result<()> {
        let shared = self.inner.shared.clone();
        shared.mic_audio.store(false, Ordering::SeqCst);
        shared.mic_wanted.store(true, Ordering::SeqCst);
        shared.send(&aap::START_MIC).await?;
        let pending = shared.clone();
        self.spawn(resend_start(
            START_TRIES - 1,
            FIRST_AUDIO,
            move || pending.mic_wanted.load(Ordering::SeqCst) && !pending.mic_audio.load(Ordering::SeqCst),
            move || {
                let shared = shared.clone();
                async move { shared.send(&aap::START_MIC).await }
            },
        ));
        Ok(())
    }

    /// StopMicrophone (MicPipeline.cs:88); also ends the START resends.
    pub async fn stop_mic(&self) -> Result<()> {
        self.inner.shared.mic_wanted.store(false, Ordering::SeqCst);
        self.send(&aap::STOP_MIC).await
    }
}

/// Allow Off is off: Off leaves the cycle; one mode left gets Transparency, else Noise Cancellation
/// (AapSession.cs:1001-1010).
fn without_off(modes: u8) -> u8 {
    let modes = modes & !STEM_OFF;
    if aap::is_valid_stem_modes(modes) {
        return modes;
    }
    modes | if modes & STEM_TRANSPARENCY == 0 { STEM_TRANSPARENCY } else { STEM_NOISE_CANCELLATION }
}

/// The cycle written on attach (AapSession.cs:963-980).
fn attach_stem_modes(stored: u8, capabilities: u32, allow_off: Option<bool>) -> u8 {
    let mut modes = if aap::is_valid_stem_modes(stored) { stored } else { DEFAULT_STEM_MODES };
    if modes & STEM_ADAPTIVE != 0 && capabilities & caps::ADAPTIVE == 0 {
        modes &= !STEM_ADAPTIVE;
        if !aap::is_valid_stem_modes(modes) {
            modes = DEFAULT_STEM_MODES;
        }
    }
    // Allow Off known to be off: Off leaves the cycle.
    if modes & STEM_OFF != 0 && capabilities & caps::ALLOW_OFF != 0 && allow_off == Some(false) {
        modes = without_off(modes);
    }
    modes
}

// 0x2C settings and 0x53 records in order; stops at the first one not written (AapSession.cs:447-461).
async fn send_hearing_modes(shared: &Shared, packets: &[Vec<u8>]) -> Result<()> {
    for packet in packets {
        if aap::is_setting(packet) {
            shared.send_setting(packet).await?;
        } else {
            shared.send_media_assist(packet).await?;
        }
    }
    Ok(())
}

// Drops sent listening modes 3 s after the last request or report (AapSession.cs:907-937).
async fn watch_listening_modes(shared: Arc<Shared>) {
    loop {
        let (changed, wait) = {
            let mut state = shared.state();
            let result = state.expire_listening_modes(Instant::now());
            if result.1.is_none() {
                state.watching_modes = false;
            }
            result
        };
        shared.emit_if(changed).await;
        match wait {
            Some(wait) => sleep(wait).await,
            None => return,
        }
    }
}

async fn run_heart_rate(shared: Arc<Shared>) {
    for _ in 0..HEART_RATE_ATTEMPTS {
        let mut readings = shared.readings.subscribe();
        readings.mark_unchanged();
        if send_heart_rate_start(&shared).await.is_err() {
            return shared.set_heart_rate_status(HeartRateStatus::Failed, false).await;
        }
        if let Ok(Ok(())) = timeout(HEART_RATE_FIRST_READING, readings.changed()).await {
            return;
        }
    }
    shared.set_heart_rate_status(HeartRateStatus::NoReading, false).await;
}

// Init packets with 180/220 ms gaps, power-on, 120 ms, stream 0x54, 120 ms, stream 0x13 (AapSession.cs:885-899).
async fn send_heart_rate_start(shared: &Shared) -> Result<()> {
    shared.send(&aap::HEART_RATE_CONNECT_SERVICE0).await?;
    sleep(Duration::from_millis(180)).await;
    shared.send(&aap::HEART_RATE_CAPABILITIES_SERVICE0).await?;
    sleep(Duration::from_millis(220)).await;
    shared.send(&aap::HEART_RATE_CONNECT_SERVICE4).await?;
    sleep(Duration::from_millis(180)).await;
    shared.send(&aap::HEART_RATE_CAPABILITIES_SERVICE4).await?;
    sleep(Duration::from_millis(220)).await;
    shared.send(&aap::HEART_RATE_POWER_ON).await?;
    sleep(Duration::from_millis(120)).await;
    shared.send(&aap::heart_rate_stream(shared.next_sequence(), aap::HEART_RATE_SERVICE, HEART_RATE_PERIOD_US)).await?;
    sleep(Duration::from_millis(120)).await;
    shared.send(&aap::heart_rate_stream(shared.next_sequence(), aap::HEART_RATE_LEGACY_SERVICE, HEART_RATE_PERIOD_US)).await
}

/// Up to `tries` more STARTs, one per `period`, while `pending()` (no audio yet); stops at the first failed write.
async fn resend_start<F, Fut>(tries: u32, period: Duration, pending: impl Fn() -> bool, mut send: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<()>>,
{
    for _ in 0..tries {
        sleep(period).await;
        if !pending() || send().await.is_err() {
            return;
        }
    }
}

async fn read_loop(shared: Arc<Shared>, first_packet: oneshot::Sender<()>, first_setting: oneshot::Sender<()>) {
    let mut first_packet = Some(first_packet);
    let mut first_setting = Some(first_setting);
    let mut conversation = None;
    let mut buffer = vec![0u8; MAX_PACKET as usize];
    let reason = loop {
        let length = match shared.socket.recv(&mut buffer).await {
            Ok(0) => break "AAP channel closed by the AirPods".to_string(),
            Ok(length) => length,
            Err(e) => break format!("AAP read failed: {e}"),
        };
        let packet = &buffer[..length];
        if let Some(signal) = first_packet.take() {
            let _ = signal.send(());
        }
        if aap::is_mic_audio(packet) {
            shared.mic_audio.store(true, Ordering::SeqCst);
            // ponytail: drops audio when the consumer lags, as WPods.Service does (HciProxy.cs:1943-1955).
            let _ = shared.events.try_send(Event::MicPacket(packet.to_vec()));
            continue;
        }
        if aap::is_setting(packet)
            && let Some(signal) = first_setting.take()
        {
            let _ = signal.send(());
        }
        if let Some(keys) = aap::parse_keys(packet) {
            shared.keys.send_replace(Some(keys));
            continue;
        }
        if let Some(level) = aap::conversation_level(packet) {
            if conversation != Some(level) {
                conversation = Some(level);
                let _ = shared.events.send(Event::Conversation(level)).await;
            }
            continue;
        }
        let changed = aap::apply(packet, &mut shared.state());
        // 0x17 changes the state only with a heart-rate reading.
        if changed && packet.get(4) == Some(&0x17) {
            shared.readings.send_modify(|count| *count = count.wrapping_add(1));
        }
        shared.emit_if(changed).await;
    };
    shared.close(reason).await;
}

// The 0x09 report has no end marker: done 1 s after the first 0x09; none within 60 s closes the session so the
// caller reopens it (AapSession.cs:821-856).
async fn initial_report(shared: Arc<Shared>, first_setting: oneshot::Receiver<()>) {
    match timeout(INITIAL_REPORT_TIMEOUT, first_setting).await {
        Ok(Ok(())) => {}
        // The read loop ended and reported why.
        Ok(Err(_)) => return,
        Err(_) => return shared.close("no settings report within 60 s; reopen the session".to_string()).await,
    }
    sleep(INITIAL_REPORT_WINDOW).await;
    shared.state().initial_report_done = true;
    shared.emit_state().await;
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use super::*;

    #[tokio::test]
    async fn start_is_resent_until_audio() {
        let period = Duration::from_millis(1);
        // Audio after the second resend: two more STARTs, then none.
        let sent = AtomicU32::new(0);
        let count = || async {
            sent.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        resend_start(START_TRIES - 1, period, || sent.load(Ordering::SeqCst) < 2, count).await;
        assert_eq!(sent.load(Ordering::SeqCst), 2);
        // No audio ever: 4 resends after the first START, 5 in all.
        let sent = AtomicU32::new(0);
        let count = || async {
            sent.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        resend_start(START_TRIES - 1, period, || true, count).await;
        assert_eq!(sent.load(Ordering::SeqCst), START_TRIES - 1);
        // A failed write ends the resends.
        let sent = AtomicU32::new(0);
        let fail = || async {
            sent.fetch_add(1, Ordering::SeqCst);
            bail!("closed")
        };
        resend_start(START_TRIES - 1, period, || true, fail).await;
        assert_eq!(sent.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn allow_off_drops_off_from_the_cycle() {
        // AapSession.cs:1001-1010: Off leaves; one mode left gets Transparency, or NC when Transparency is the one.
        assert_eq!(without_off(STEM_OFF | STEM_NOISE_CANCELLATION | STEM_TRANSPARENCY), 0x06);
        assert_eq!(without_off(STEM_OFF | STEM_NOISE_CANCELLATION), STEM_NOISE_CANCELLATION | STEM_TRANSPARENCY);
        assert_eq!(without_off(STEM_OFF | STEM_TRANSPARENCY), STEM_TRANSPARENCY | STEM_NOISE_CANCELLATION);
        assert_eq!(without_off(STEM_OFF | STEM_ADAPTIVE), STEM_ADAPTIVE | STEM_TRANSPARENCY);
    }

    #[test]
    fn stem_cycle_written_on_attach() {
        let pro2 = models::from_product_id(0x2024).map_or(0, |m| m.capabilities);
        let pro1 = models::from_product_id(0x200E).map_or(0, |m| m.capabilities);
        // AapSession.cs:963-973: Adaptive dropped without the capability; invalid leftovers -> the default.
        assert_eq!(attach_stem_modes(0x0E, pro1, None), 0x06);
        assert_eq!(attach_stem_modes(0x0A, pro1, None), DEFAULT_STEM_MODES);
        assert_eq!(attach_stem_modes(0x0E, pro2, None), 0x0E);
        // AapSession.cs:974-980: Off dropped only once allow off is known off.
        assert_eq!(attach_stem_modes(0x07, pro2, None), 0x07);
        assert_eq!(attach_stem_modes(0x07, pro2, Some(false)), 0x06);
        assert_eq!(attach_stem_modes(0x07, pro2, Some(true)), 0x07);
        // A corrupt stored mask falls back to the Apple default (SettingsStore.cs:159).
        assert_eq!(attach_stem_modes(0x01, pro2, None), DEFAULT_STEM_MODES);
    }
}
