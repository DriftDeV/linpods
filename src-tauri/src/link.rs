// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! The host (TrayApp.cs, ConnectionManager.cs, MicPipeline.cs wiring): one task owns every piece of state and handles
//! one message at a time. Anything that awaits (AAP commands, BlueZ, model loading, MPRIS) runs in its own task and
//! hands its result back as a closure run on this task, so no lock is ever held across an await and pages get their
//! messages in order.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use linpods_core::nearby::{self, Nearby};
use linpods_core::state::{DeviceState, caps};
use linpods_core::{Device, Event, Session, aap, models};
use linpods_mic::VirtualMic;
use linpods_mic::mixer::MixerDevice;
use tauri::{AppHandle, Emitter, LogicalSize, Manager};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::audio::{self, EarInput, Job, Wanted};
use crate::desktop::hotkeys::{self, Hotkeys};
use crate::desktop::tray::{self, TrayAction};
use crate::desktop::{autostart, notify, windows};
use crate::protocol::{
    self as p, Conn, HostSetting, HostToMain, HostToOsd, HostToPopup, HotkeyAction, ListeningMode,
    MicMode, MicSlot, MicStatus, MixerFlow, MixerState, OfferState, OsdItem, OsdTone, Page,
    Shortcut, StageLoad, ToastId, UiToHost,
};
use crate::rules::{self, Duck, Ducking, LowBattery, Offers};
use crate::store::{self, Binding, Pair, Settings};
use crate::{config, map};

/// The main window's size in tauri.conf.json.
pub const WIDTH: f64 = 400.0;
pub const HEIGHT: f64 = 640.0;
/// A failed AAP open is tried again after this (the M1 poll interval).
const ATTACH_RETRY: Duration = Duration::from_secs(3);
/// A failed virtual mic is created again at most this often.
const MIC_RETRY: Duration = Duration::from_secs(5);
/// No audio this long after START (5 STARTs a second apart, then 5 s): the mic is a problem (MicPipeline.cs M5).
const NO_AUDIO: Duration = Duration::from_secs(10);
/// A user connect: link and attach within this (TrayApp.Commands.cs LinkWait, plus the attach).
const CONNECT_WAIT: Duration = Duration::from_secs(12);
/// The AirPods' PipeWire sink appears a moment after the link; looked up again after this.
const SINK_LOOKUP: Duration = Duration::from_secs(3);

type Work = Box<dyn FnOnce(&mut Link) + Send>;

pub enum Msg {
    Page(UiToHost),
    Devices(Vec<Device>),
    Event(u64, Event),
    Nearby(Nearby),
    Capture(u64, bool),
    Hotkey(String),
    Tray(TrayAction),
    Run(Work),
    Quit,
}

pub type Tx = mpsc::UnboundedSender<Msg>;

type ChainKey = (String, Option<String>);

/// The pair with an open AAP session.
struct Attached {
    address: String,
    sid: u64,
    session: Session,
    state: Option<DeviceState>,
    /// The state the page has.
    sent: Option<p::State>,
    /// apply_saved, keys and the virtual mic were started (first ready state).
    started: bool,
    mic: Option<Arc<VirtualMic>>,
    mic_failed: bool,
    capturing: bool,
    /// START wanted; a task writes START/STOP in order.
    want: watch::Sender<bool>,
    epoch: u64,
    audio_seen: bool,
    start_failed: bool,
    no_audio: bool,
    chain_applied: Option<ChainKey>,
    chain_loading: Option<ChainKey>,
    chain_failed: Option<ChainKey>,
    in_ear: Option<u8>,
    ear_detection: Option<bool>,
    conversation: Option<bool>,
}

pub struct Link {
    app: AppHandle,
    tx: Tx,
    store: Settings,
    store_path: Option<PathBuf>,
    settings_reset: bool,
    locale: p::Locale,
    models_dir: PathBuf,
    catalog: linpods_dsp::Catalog,
    main_ready: bool,
    popup_ready: bool,
    osd_ready: bool,
    /// Connected AirPods in BlueZ.
    devices: Vec<Device>,
    sent_devices: Option<Vec<p::Device>>,
    attached: Option<Attached>,
    sid: u64,
    opening: Option<String>,
    failed: Option<(String, String)>,
    retry_at: Option<Instant>,
    mic: MicStatus,
    last_attached: Option<String>,
    /// User connects waiting for an attach, and who waits on them.
    connecting: HashMap<String, (u64, Vec<oneshot::Sender<bool>>)>,
    connect_seq: u64,
    cancelled: HashSet<String>,
    /// Connects started from the popup: their failure shows there, not as a toast.
    from_popup: HashSet<String>,
    /// Disconnected by the user: not attached again while BlueZ keeps the link.
    user_disconnected: HashSet<String>,
    sink: Option<String>,
    audio: std::sync::mpsc::Sender<Job>,
    audio_devices: Vec<MixerDevice>,
    preview: Option<(String, u8)>,
    ear: mpsc::UnboundedSender<EarInput>,
    ducking: Ducking,
    quiet_gen: u64,
    low_battery: LowBattery,
    offers: Offers,
    scan: Option<(Vec<String>, tauri::async_runtime::JoinHandle<()>)>,
    scan_error: Option<String>,
    popup_created: bool,
    popup_height: f64,
    hotkeys: Hotkeys,
    /// Portal/X11 binding id -> shortcut; None = the popup's Win+Shift+A.
    hotkey_ids: HashMap<String, Option<Shortcut>>,
    hotkeys_taken: Vec<Shortcut>,
    recording: bool,
    press: u64,
    osd_items: Vec<Option<OsdItem>>,
    osd_seq: u64,
    osd_message: Option<HostToOsd>,
    osd_created: bool,
    noise_last: Option<ListeningMode>,
    noise_previous: Option<ListeningMode>,
    mic_previous: Option<MicMode>,
    exiting: bool,
}

/// Starts the host task; `startup` = started at login (window stays hidden).
pub fn start(
    app: &AppHandle,
    tx: Tx,
    rx: mpsc::UnboundedReceiver<Msg>,
    settings: (Settings, bool),
    hotkeys: Hotkeys,
) {
    let (ear, ear_rx) = mpsc::unbounded_channel();
    tauri::async_runtime::spawn(audio::ear_pause(ear_rx));
    let failed = tx.clone();
    let audio = audio::spawn(move || {
        let _ = failed.send(Msg::Run(Box::new(|l: &mut Link| {
            let id = l.attached.as_ref().map(|a| a.address.clone());
            l.toast(ToastId::LowLatencyFailed, id, None);
        })));
    });
    let models_dir = linpods_dsp::default_models_dir();
    let catalog = linpods_dsp::catalog(&models_dir);
    let (store, settings_reset) = settings;
    let mut link = Link {
        app: app.clone(),
        tx: tx.clone(),
        locale: config::resolve(&store.language),
        store,
        store_path: store::path(),
        settings_reset,
        models_dir,
        catalog,
        main_ready: false,
        popup_ready: false,
        osd_ready: false,
        devices: Vec::new(),
        sent_devices: None,
        attached: None,
        sid: 0,
        opening: None,
        failed: None,
        retry_at: None,
        mic: MicStatus::NotActive,
        last_attached: None,
        connecting: HashMap::new(),
        connect_seq: 0,
        cancelled: HashSet::new(),
        from_popup: HashSet::new(),
        user_disconnected: HashSet::new(),
        sink: None,
        audio,
        audio_devices: Vec::new(),
        preview: None,
        ear,
        ducking: Ducking::default(),
        quiet_gen: 0,
        low_battery: LowBattery::default(),
        offers: Offers::default(),
        scan: None,
        scan_error: None,
        popup_created: false,
        popup_height: 0.0,
        hotkeys,
        hotkey_ids: HashMap::new(),
        hotkeys_taken: Vec::new(),
        recording: false,
        press: 0,
        osd_items: Vec::new(),
        osd_seq: 0,
        osd_message: None,
        osd_created: false,
        noise_last: None,
        noise_previous: None,
        mic_previous: None,
        exiting: false,
    };
    tauri::async_runtime::spawn(watch_devices(tx.clone()));
    tauri::async_runtime::spawn(watch_signals(tx.clone()));
    // Pairs gone for 45 s, checked at the advert repeat rate.
    let tick = tx.clone();
    tauri::async_runtime::spawn(async move {
        let mut every = tokio::time::interval(nearby::REPEAT);
        loop {
            every.tick().await;
            let expire: Work = Box::new(|l| {
                if l.offers.expire(Instant::now()) {
                    l.offers_changed();
                }
                l.restart_scan();
                l.send_devices(false);
            });
            if tick.send(Msg::Run(expire)).is_err() {
                return;
            }
        }
    });
    link.apply_hotkeys();
    link.list_audio();
    let mut rx = rx;
    tauri::async_runtime::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if link.handle(msg) {
                break;
            }
        }
        link.shutdown().await;
        link.app.exit(0);
    });
}

/// BlueZ's connected AirPods, from D-Bus signals; started again if bluetoothd goes away.
async fn watch_devices(tx: Tx) {
    let mut logged = None;
    loop {
        match linpods_core::connected_airpods_stream().await {
            Ok(stream) => {
                logged = None;
                let mut stream = std::pin::pin!(stream);
                while let Some(list) = stream.next().await {
                    if tx.send(Msg::Devices(list)).is_err() {
                        return;
                    }
                }
                eprintln!("linpods: BlueZ device stream ended");
            }
            Err(e) => {
                let text = format!("{e:#}");
                if logged.as_ref() != Some(&text) {
                    eprintln!("linpods: cannot watch Bluetooth devices: {text}");
                    logged = Some(text);
                }
            }
        }
        if tx.send(Msg::Devices(Vec::new())).is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// SIGTERM / SIGINT: the same clean exit as the tray's Quit.
async fn watch_signals(tx: Tx) {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        return eprintln!("linpods: signal handlers not installed");
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    eprintln!("linpods: signal received, quitting");
    let _ = tx.send(Msg::Quit);
}

fn emit<T: serde::Serialize + Clone>(app: &AppHandle, label: &str, message: T) {
    if let Err(e) = app.emit_to(label, "message", message) {
        eprintln!("linpods: cannot reach the {label} page: {e}");
    }
}

/// Runs a program detached (settings app, browser); its exit is reaped on a thread.
fn launch(program: &str, args: &[&str]) -> bool {
    match std::process::Command::new(program).args(args).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
            true
        }
        Err(_) => false,
    }
}

impl Link {
    // ---- Plumbing ----

    fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut Link, T) + Send + 'static,
    ) {
        let tx = self.tx.clone();
        tauri::async_runtime::spawn(async move {
            let out = work.await;
            let _ = tx.send(Msg::Run(Box::new(move |l| done(l, out))));
        });
    }

    fn after(&self, delay: Duration, done: impl FnOnce(&mut Link) + Send + 'static) {
        self.spawn(tokio::time::sleep(delay), move |l, ()| done(l));
    }

    fn sid(&self) -> Option<u64> {
        self.attached.as_ref().map(|a| a.sid)
    }

    fn to_main(&self, message: HostToMain) {
        if self.main_ready {
            emit(&self.app, "main", message);
        }
    }

    fn to_popup(&self, message: HostToPopup) {
        if self.popup_ready {
            emit(&self.app, windows::POPUP, message);
        }
    }

    fn to_osd(&self, message: HostToOsd) {
        if self.osd_ready {
            emit(&self.app, windows::OSD, message);
        }
    }

    fn toast(&self, toast: ToastId, device: Option<String>, code: Option<&str>) {
        eprintln!("linpods: toast {toast:?} {device:?} {code:?}");
        self.to_main(HostToMain::Toast {
            toast,
            device,
            code: code.map(String::from),
        });
    }

    fn text(&self, key: &str) -> String {
        self.locale
            .labels
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    fn save(&self) {
        let Some(path) = &self.store_path else {
            return eprintln!("linpods: no HOME or XDG_CONFIG_HOME, settings are not saved");
        };
        if let Err(e) = store::save(path, &self.store) {
            eprintln!("linpods: cannot save {}: {e}", path.display());
        }
    }

    fn pair(&self, address: &str) -> Pair {
        self.store
            .pairs
            .get(address)
            .cloned()
            .unwrap_or_else(|| Pair {
                name: self
                    .devices
                    .iter()
                    .find(|d| d.address == address)
                    .map(|d| d.name.clone())
                    .unwrap_or_default(),
                ..Pair::default()
            })
    }

    fn host(&self) -> Option<p::HostSettings> {
        let a = self.attached.as_ref()?;
        Some(self.pair(&a.address).host)
    }

    fn prefs(&self) -> p::Prefs {
        let visible = self
            .app
            .get_webview_window("main")
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false);
        p::Prefs {
            theme: self.store.theme,
            use_accent: self.store.use_accent,
            accent: None,
            visible,
        }
    }

    /// One message; true = quit.
    fn handle(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Page(m) => self.page(m),
            Msg::Devices(list) => self.devices_changed(list),
            Msg::Event(sid, e) if self.sid() == Some(sid) => self.event(e),
            Msg::Event(..) => {}
            Msg::Nearby(n) => self.nearby(n),
            Msg::Capture(sid, on) if self.sid() == Some(sid) => self.capture(on),
            Msg::Capture(..) => {}
            Msg::Hotkey(id) => self.hotkey(&id),
            Msg::Tray(TrayAction::Open) => self.show_main(),
            Msg::Tray(TrayAction::ToggleStartup) => self.set_startup(!autostart::is_enabled()),
            Msg::Tray(TrayAction::Quit) | Msg::Quit => return true,
            Msg::Run(work) => work(self),
        }
        false
    }

    // ---- Devices and sessions ----

    fn conn(&self, address: &str, now: Instant) -> Conn {
        let linked = self.devices.iter().any(|d| d.address == address);
        if self.attached.as_ref().is_some_and(|a| a.address == address) {
            Conn::Connected
        } else if self.connecting.contains_key(address)
            || self
                .offers
                .get(address)
                .is_some_and(|o| o.state == OfferState::Connecting)
        {
            Conn::Connecting
        } else if self.user_disconnected.contains(address) {
            Conn::NotConnected
        } else if linked && self.failed.as_ref().is_some_and(|(a, _)| a == address) {
            Conn::AttachFailed
        } else if linked {
            Conn::Connecting
        } else if self.offers.elsewhere(address, now) {
            Conn::Elsewhere
        } else {
            Conn::NotConnected
        }
    }

    /// Connected pairs first, in BlueZ's order, then the other stored ones.
    fn devices_view(&self) -> Vec<p::Device> {
        let now = Instant::now();
        let mut addresses: Vec<&str> = self.devices.iter().map(|d| d.address.as_str()).collect();
        let stored: Vec<&str> = self
            .store
            .pairs
            .keys()
            .map(String::as_str)
            .filter(|a| !addresses.contains(a))
            .collect();
        addresses.extend(stored);
        addresses
            .into_iter()
            .map(|address| {
                let conn = self.conn(address, now);
                let attached = self.attached.as_ref().filter(|a| a.address == address);
                let elsewhere = self
                    .offers
                    .get(address)
                    .map(|o| &o.batteries)
                    .filter(|_| conn == Conn::Elsewhere);
                map::device(
                    address,
                    &self.pair(address),
                    conn,
                    attached.and_then(|a| a.state.as_ref()),
                    elsewhere,
                )
            })
            .collect()
    }

    fn send_devices(&mut self, force: bool) {
        let devices = self.devices_view();
        if !force && self.sent_devices.as_ref() == Some(&devices) {
            return;
        }
        self.sent_devices = Some(devices.clone());
        self.to_main(HostToMain::Devices {
            devices,
            attached: self.attached.as_ref().map(|a| a.address.clone()),
        });
    }

    fn devices_changed(&mut self, list: Vec<Device>) {
        let names = |l: &[Device]| {
            l.iter()
                .map(|d| (d.address.clone(), d.name.clone()))
                .collect::<Vec<_>>()
        };
        if names(&self.devices) != names(&list) {
            eprintln!("linpods: connected AirPods: {:?}", names(&list));
        }
        let mut offers = false;
        for d in &list {
            if !self.devices.iter().any(|o| o.address == d.address) {
                offers |= self.offers.link_up(&d.address);
            }
        }
        self.user_disconnected
            .retain(|a| list.iter().any(|d| &d.address == a));
        self.devices = list;
        if offers {
            self.offers_changed();
        }
        self.send_devices(false);
        self.maybe_attach();
        self.restart_scan();
    }

    fn maybe_attach(&mut self) {
        if self.exiting || self.attached.is_some() || self.opening.is_some() {
            return;
        }
        if self.retry_at.is_some_and(|t| t > Instant::now()) {
            return;
        }
        let candidates: Vec<&Device> = self
            .devices
            .iter()
            .filter(|d| !self.user_disconnected.contains(&d.address))
            .collect();
        let Some(device) = candidates
            .iter()
            .find(|d| self.store.last_used.as_deref() == Some(d.address.as_str()))
            .or(candidates.first())
            .map(|d| (*d).clone())
        else {
            return;
        };
        self.opening = Some(device.address.clone());
        let address = device.address.clone();
        self.spawn(
            async move { Session::open(&address).await },
            move |l, opened| l.opened(device, opened),
        );
    }

    fn opened(&mut self, device: Device, opened: anyhow::Result<(Session, mpsc::Receiver<Event>)>) {
        self.opening = None;
        let (session, mut events) = match opened {
            Ok(opened) => opened,
            Err(e) => {
                let error = format!("{e:#}");
                if self.failed.as_ref() != Some(&(device.address.clone(), error.clone())) {
                    eprintln!(
                        "linpods: cannot open the AAP session to {}: {error}",
                        device.address
                    );
                }
                self.failed = Some((device.address.clone(), error));
                self.retry_at = Some(Instant::now() + ATTACH_RETRY);
                self.after(ATTACH_RETRY, Link::maybe_attach);
                self.send_devices(false);
                return;
            }
        };
        if self.exiting {
            return;
        }
        eprintln!(
            "linpods: AAP session open to {} ({})",
            device.name, device.address
        );
        self.sid += 1;
        let sid = self.sid;
        let tx = self.tx.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(event) = events.recv().await {
                if tx.send(Msg::Event(sid, event)).is_err() {
                    return;
                }
            }
        });
        let (want, mut want_rx) = watch::channel(false);
        let mic_session = session.clone();
        let tx = self.tx.clone();
        // START/STOP in the order wanted; a change made meanwhile is written next, the last one wins.
        tauri::async_runtime::spawn(async move {
            let mut on = false;
            while want_rx.changed().await.is_ok() {
                let wanted = *want_rx.borrow_and_update();
                if wanted == on {
                    continue;
                }
                let result = if wanted {
                    mic_session.start_mic().await
                } else {
                    mic_session.stop_mic().await
                };
                if let Err(e) = &result {
                    eprintln!(
                        "linpods: {} not written: {e:#}",
                        if wanted { "START" } else { "STOP" }
                    );
                }
                on = wanted;
                let failed = wanted && result.is_err();
                let _ = tx.send(Msg::Run(Box::new(move |l| {
                    if let Some(a) = l.attached.as_mut().filter(|a| a.sid == sid && failed) {
                        a.start_failed = true;
                        l.update_mic_status();
                    }
                })));
            }
        });
        self.failed = None;
        self.retry_at = None;
        let entry = self.store.pairs.entry(device.address.clone()).or_default();
        entry.name = device.name.clone();
        self.store.last_used = Some(device.address.clone());
        let saved = entry.saved.clone();
        self.save();
        if self.last_attached.as_deref() != Some(device.address.as_str()) {
            self.low_battery = LowBattery::default();
        }
        self.last_attached = Some(device.address.clone());
        let _ = self.ear.send(EarInput::Reset(saved.ear_detection));
        self.attached = Some(Attached {
            address: device.address.clone(),
            sid,
            session,
            state: None,
            sent: None,
            started: false,
            mic: None,
            mic_failed: false,
            capturing: false,
            want,
            epoch: 0,
            audio_seen: false,
            start_failed: false,
            no_audio: false,
            chain_applied: None,
            chain_loading: None,
            chain_failed: None,
            in_ear: None,
            ear_detection: None,
            conversation: None,
        });
        self.noise_last = None;
        self.noise_previous = None;
        self.connect_done(&device.address, true);
        self.send_devices(false);
        self.to_main(HostToMain::State { state: None });
        self.update_mic_status();
        self.list_audio();
        self.after(SINK_LOOKUP, move |l| {
            if l.sid() == Some(sid) {
                l.list_audio();
            }
        });
    }

    fn detach(&mut self, reason: &str) {
        let Some(a) = self.attached.take() else {
            return;
        };
        eprintln!("linpods: AAP session to {} closed: {reason}", a.address);
        if let Some(mic) = a.mic {
            // The node goes off this task: stopping the pipeline waits for its streaming thread.
            tauri::async_runtime::spawn_blocking(move || drop(mic));
        }
        let _ = self.ear.send(EarInput::Reset(false));
        self.duck(Duck::Restore);
        self.ducking = Ducking::default();
        self.sink = None;
        self.sync_audio();
        self.send_devices(false);
        self.to_main(HostToMain::State { state: None });
        self.update_mic_status();
        self.update_tray();
        self.retry_at = Some(Instant::now() + ATTACH_RETRY);
        self.after(ATTACH_RETRY, Link::maybe_attach);
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::State(state) => self.on_state(state),
            Event::MicPacket(packet) => self.mic_packet(&packet),
            Event::Conversation(level) => {
                let duck = self.host().map_or(40, |h| h.duck_percent);
                let action = self.ducking.level(level, duck);
                eprintln!("linpods: conversation level {level} -> {action:?}");
                self.duck(action);
                self.arm_quiet();
            }
            Event::Closed(reason) => self.detach(&reason),
        }
    }

    fn on_state(&mut self, state: DeviceState) {
        let Some(a) = self.attached.as_mut() else {
            return;
        };
        let new = map::state(&state);
        match &a.sent {
            Some(old) if self.main_ready => {
                for m in map::state_deltas(old, &new) {
                    emit(&self.app, "main", m);
                }
            }
            _ if self.main_ready => emit(
                &self.app,
                "main",
                HostToMain::State {
                    state: Some(Box::new(new.clone())),
                },
            ),
            _ => {}
        }
        a.sent = Some(new);
        let address = a.address.clone();
        let sid = a.sid;
        let first_ready = state.ready && !a.started;
        a.started |= state.ready;
        // Ear pause and ducking follow the device's own values.
        let in_ear = [state.left_ear, state.right_ear]
            .iter()
            .filter(|e| **e == Some(linpods_core::state::EarStatus::InEar))
            .count() as u8;
        if let Some(on) = state.ear_detection
            && a.ear_detection != Some(on)
        {
            a.ear_detection = Some(on);
            let _ = self.ear.send(EarInput::EarDetection(on));
        }
        if (state.left_ear.is_some() || state.right_ear.is_some()) && a.in_ear != Some(in_ear) {
            a.in_ear = Some(in_ear);
            let _ = self.ear.send(EarInput::InEar(in_ear));
        }
        let conversation_off =
            a.conversation == Some(true) && state.conversation_awareness == Some(false);
        a.conversation = state.conversation_awareness.or(a.conversation);
        let session = a.session.clone();
        let noise = state
            .noise_control
            .and_then(|n| map::listening_mode(Some(n)));
        a.state = Some(state.clone());
        if noise.is_some() && noise != self.noise_last {
            self.noise_previous = self.noise_last.or(self.noise_previous);
            self.noise_last = noise;
        }
        if conversation_off {
            let action = self.ducking.restore();
            self.duck(action);
        }
        // What the store keeps for the pair.
        let before = self.store.pairs.get(&address).cloned();
        let pair = self.store.pairs.entry(address.clone()).or_default();
        if let Some(number) = &state.model_number {
            pair.model = Some(number.clone());
        }
        pair.capabilities = state.capabilities;
        if let Some(name) = &state.name {
            pair.name = name.clone();
        }
        if state.initial_report_done {
            pair.pod = map::pod(&state);
        }
        pair.saved.update(&state);
        let saved = pair.saved.clone();
        let has_keys = pair.saved.keys.is_some();
        if before.as_ref() != Some(pair) {
            self.save();
            if before.is_some_and(|b| b.saved.keys.is_some() != has_keys) {
                self.restart_scan();
            }
        }
        if let Some((part, pct)) = self.low_battery.check(&state.battery) {
            let name = self.pair(&address).name;
            let text = self
                .text("battery.low")
                .replace("{name}", &name)
                .replace("{part}", &self.text(rules::PARTS[part]))
                .replace("{pct}", &pct.to_string());
            eprintln!("linpods: {text}");
            tauri::async_runtime::spawn(async move {
                if let Err(e) = notify::battery_low(&name, &text).await {
                    eprintln!("linpods: low battery notice: {e}");
                }
            });
        }
        if first_ready {
            let apply = session.clone();
            self.spawn(
                async move { apply.apply_saved(&saved).await },
                move |l, r| {
                    if let Err(e) = r {
                        eprintln!("linpods: saved settings not applied: {e:#}");
                    }
                    l.send_devices(false);
                },
            );
            if !has_keys {
                self.spawn(
                    async move { session.proximity_keys().await },
                    move |l, keys| match keys {
                        Ok(keys) => {
                            eprintln!("linpods: proximity keys stored for {address}");
                            l.store.pairs.entry(address).or_default().saved.keys = Some(keys);
                            l.save();
                            l.restart_scan();
                            l.send_devices(false);
                        }
                        Err(e) => eprintln!("linpods: no proximity keys from {address}: {e:#}"),
                    },
                );
            }
            if map::model(Some(&state)).stereo_mic {
                self.create_mic(sid);
            }
        }
        self.send_devices(false);
        self.update_mic_status();
        self.update_tray();
    }

    fn update_tray(&self) {
        let state = self.attached.as_ref().and_then(|a| a.state.as_ref());
        let glyph = map::glyph(state, self.mic == MicStatus::Live);
        if let Err(e) = tray::set_glyph(&self.app, glyph) {
            eprintln!("linpods: tray icon: {e}");
        }
    }

    /// A device command failed: the page gets the real state back and the noResponse toast.
    fn command_failed(&mut self, error: anyhow::Error) {
        eprintln!("linpods: device command failed: {error:#}");
        let Some(a) = self.attached.as_mut() else {
            return;
        };
        a.sent = a.state.as_ref().map(map::state);
        let state = a.sent.clone().map(Box::new);
        let device = Some(a.address.clone());
        self.to_main(HostToMain::State { state });
        self.toast(ToastId::NoResponse, device, None);
    }

    fn command<T: Send + 'static>(
        &self,
        work: impl FnOnce(Session) -> Pin<Box<dyn Future<Output = anyhow::Result<T>> + Send>>,
    ) {
        let Some(a) = &self.attached else {
            return eprintln!("linpods: no AirPods attached, command dropped");
        };
        let sid = a.sid;
        self.spawn(work(a.session.clone()), move |l, r| {
            if let Err(e) = r
                && l.sid() == Some(sid)
            {
                l.command_failed(e);
            }
        });
    }

    // ---- User connect / disconnect ----

    /// Pages the pair through BlueZ, then waits for the attach; the receiver tells whether it attached.
    fn connect(&mut self, address: String, popup: bool) -> oneshot::Receiver<bool> {
        let (done, rx) = oneshot::channel();
        if self.attached.as_ref().is_some_and(|a| a.address == address) {
            let _ = done.send(true);
            return rx;
        }
        if popup {
            self.from_popup.insert(address.clone());
        }
        self.user_disconnected.remove(&address);
        self.cancelled.remove(&address);
        if let Some((_, waiters)) = self.connecting.get_mut(&address) {
            waiters.push(done);
            return rx;
        }
        self.connect_seq += 1;
        let seq = self.connect_seq;
        self.connecting.insert(address.clone(), (seq, vec![done]));
        eprintln!("linpods: connect {address}");
        self.send_devices(false);
        let target = address.clone();
        self.spawn(async move { linpods_core::connect(&target).await }, {
            let address = address.clone();
            move |l, r| match r {
                Ok(()) => l.maybe_attach(),
                Err(e) => {
                    eprintln!("linpods: connect {address}: {e:#}");
                    l.connect_done(&address, false);
                }
            }
        });
        self.after(CONNECT_WAIT, move |l| {
            if l.connecting.get(&address).is_some_and(|(s, _)| *s == seq) {
                l.connect_done(&address, false);
            }
        });
        rx
    }

    fn connect_done(&mut self, address: &str, ok: bool) {
        let Some((_, waiters)) = self.connecting.remove(address) else {
            return;
        };
        for w in waiters {
            let _ = w.send(ok);
        }
        let cancelled = self.cancelled.remove(address);
        let popup = self.from_popup.remove(address);
        eprintln!("linpods: connect {address}: attached={ok} cancelled={cancelled}");
        let state = match (ok, cancelled) {
            (true, _) => OfferState::Connected,
            (false, true) => OfferState::Offer,
            (false, false) => OfferState::Failed,
        };
        if self
            .offers
            .get(address)
            .is_some_and(|o| o.state == OfferState::Connecting)
            && self.offers.set_state(address, state)
        {
            self.offers_changed();
        }
        if !ok && !cancelled && !popup {
            self.toast(ToastId::ConnectFailed, Some(address.to_string()), None);
        }
        self.send_devices(false);
    }

    fn cancel(&mut self, address: &str) {
        if self.connecting.contains_key(address) {
            self.cancelled.insert(address.to_string());
            self.connect_done(address, false);
        }
    }

    fn disconnect(&mut self, address: String, reconnect: bool) {
        self.user_disconnected.insert(address.clone());
        let session = self
            .attached
            .as_ref()
            .filter(|a| a.address == address)
            .map(|a| a.session.clone());
        if session.is_some() {
            self.detach("disconnected by the user");
        }
        self.send_devices(false);
        let target = address.clone();
        self.spawn(
            async move {
                if let Some(s) = session {
                    let _ = tokio::time::timeout(Duration::from_secs(2), s.stop_mic()).await;
                }
                linpods_core::disconnect(&target).await
            },
            move |l, r| match r {
                Ok(()) if reconnect => drop(l.connect(address, false)),
                Ok(()) => {}
                Err(e) => {
                    eprintln!("linpods: disconnect {address}: {e:#}");
                    l.user_disconnected.remove(&address);
                    l.toast(ToastId::DisconnectFailed, Some(address), None);
                    l.send_devices(true);
                    l.maybe_attach();
                }
            },
        );
    }

    // ---- Mic ----

    fn create_mic(&mut self, sid: u64) {
        let Some(a) = self.attached.as_ref().filter(|a| a.sid == sid) else {
            return;
        };
        let description = format!("{} (stereo mic)", self.pair(&a.address).name);
        let tx = self.tx.clone();
        self.spawn(
            async move {
                tauri::async_runtime::spawn_blocking(move || {
                    let mic = VirtualMic::new(&description)?;
                    mic.on_capture(move |on| {
                        let _ = tx.send(Msg::Capture(sid, on));
                    })?;
                    anyhow::Ok(Arc::new(mic))
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r)
            },
            move |l, created| {
                let Some(a) = l.attached.as_mut().filter(|a| a.sid == sid) else {
                    if let Ok(mic) = created {
                        tauri::async_runtime::spawn_blocking(move || drop(mic));
                    }
                    return;
                };
                match created {
                    Ok(mic) => {
                        eprintln!("linpods: virtual mic linpods-mic up");
                        a.mic = Some(mic);
                        a.mic_failed = false;
                        a.chain_applied = None;
                        l.update_chain();
                    }
                    Err(e) => l.mic_failed(sid, e),
                }
                l.update_mic_status();
            },
        );
    }

    fn mic_failed(&mut self, sid: u64, error: anyhow::Error) {
        eprintln!("linpods: virtual mic failed: {error:#}");
        let Some(a) = self.attached.as_mut().filter(|a| a.sid == sid) else {
            return;
        };
        a.mic_failed = true;
        if let Some(mic) = a.mic.take() {
            tauri::async_runtime::spawn_blocking(move || drop(mic));
        }
        // The capture monitor went with the node; the next one reports a recording app again.
        if a.capturing {
            self.capture(false);
        }
        self.update_mic_status();
        self.after(MIC_RETRY, move |l| l.create_mic(sid));
    }

    fn mic_packet(&mut self, packet: &[u8]) {
        let Some(a) = self.attached.as_mut() else {
            return;
        };
        let Some(mic) = &a.mic else {
            return;
        };
        match mic.push_packet(packet) {
            Ok(()) if !a.audio_seen => {
                a.audio_seen = true;
                a.no_audio = false;
                self.update_mic_status();
            }
            Ok(()) => {}
            Err(e) => {
                let sid = a.sid;
                self.mic_failed(sid, e);
            }
        }
    }

    fn capture(&mut self, on: bool) {
        eprintln!(
            "linpods: mic capture {}",
            if on { "started" } else { "stopped" }
        );
        if let Some(a) = self.attached.as_mut() {
            a.capturing = on;
        }
        let action = self.ducking.capture(on);
        self.duck(action);
        self.update_mic_status();
    }

    /// Streams while an app records from linpods-mic (the mixer playing it counts) or with low mic latency.
    fn update_streaming(&mut self) {
        let low_latency_mic = self.host().is_some_and(|h| h.low_latency_mic);
        let Some(a) = self.attached.as_mut() else {
            return;
        };
        let stereo = a
            .state
            .as_ref()
            .is_some_and(|s| s.ready && map::model(Some(s)).stereo_mic);
        let wanted = stereo && a.mic.is_some() && (a.capturing || low_latency_mic);
        if *a.want.borrow() == wanted {
            return;
        }
        a.want.send_replace(wanted);
        if wanted {
            a.epoch += 1;
            a.audio_seen = false;
            a.start_failed = false;
            a.no_audio = false;
            let (sid, epoch) = (a.sid, a.epoch);
            self.after(NO_AUDIO, move |l| {
                if let Some(a) = l
                    .attached
                    .as_mut()
                    .filter(|a| a.sid == sid && a.epoch == epoch)
                    && *a.want.borrow()
                    && !a.audio_seen
                {
                    eprintln!("linpods: no mic audio within {} s", NO_AUDIO.as_secs());
                    a.no_audio = true;
                    l.update_mic_status();
                }
            });
        }
    }

    fn mic_fault(&self) -> Option<&'static str> {
        let a = self.attached.as_ref()?;
        if a.mic_failed {
            Some("M1")
        } else if a.start_failed {
            Some("M2")
        } else if a.no_audio {
            Some("M5")
        } else {
            None
        }
    }

    fn mic_status(&self) -> MicStatus {
        let Some(a) = &self.attached else {
            return MicStatus::NotActive;
        };
        if a.state
            .as_ref()
            .is_some_and(|s| s.ready && !map::model(Some(s)).stereo_mic)
        {
            MicStatus::Unsupported
        } else if a.mic_failed {
            MicStatus::Problem
        } else if !a.capturing {
            MicStatus::NotActive
        } else if self.mic_fault().is_some() {
            MicStatus::Problem
        } else if a.audio_seen {
            MicStatus::Live
        } else {
            MicStatus::Starting
        }
    }

    fn update_mic_status(&mut self) {
        self.update_streaming();
        let status = self.mic_status();
        if status == self.mic {
            return;
        }
        eprintln!("linpods: mic {status:?}");
        let capturing = self.attached.as_ref().is_some_and(|a| a.capturing);
        if status == MicStatus::Problem && self.mic != MicStatus::Problem && capturing {
            let device = self.attached.as_ref().map(|a| a.address.clone());
            self.toast(ToastId::MicFailed, device, self.mic_fault());
        }
        self.mic = status;
        self.to_main(HostToMain::Mic { status });
        self.update_tray();
    }

    /// The model of the effective mic mode and the enhancement; a model whose file is not installed runs as none.
    fn chain_key(&self) -> Option<ChainKey> {
        let host = self.host()?;
        let mode = rules::effective_mic(&self.store.mic.modes, host.mic_mode);
        let model = map::mic_model(&self.store.mic, mode).to_string();
        let list = match mode {
            MicMode::Standard => &self.catalog.standard,
            MicMode::VoiceIsolation => &self.catalog.voice_isolation,
            MicMode::WideSpectrum => &self.catalog.wide_spectrum,
        };
        let model = if list.iter().any(|o| o.id == model) {
            model
        } else {
            "raw".to_string()
        };
        let enhancement = self
            .store
            .mic
            .enhancement
            .clone()
            .filter(|e| self.catalog.enhancement.iter().any(|o| &o.id == e));
        Some((model, enhancement))
    }

    /// Loads the chain for the current config off the audio thread and swaps it in when ready; a newer request
    /// supersedes an older one still loading, a failed one keeps the previous chain.
    fn update_chain(&mut self) {
        let Some(key) = self.chain_key() else {
            return;
        };
        let Some(a) = self.attached.as_mut().filter(|a| a.mic.is_some()) else {
            return;
        };
        if [&a.chain_applied, &a.chain_loading, &a.chain_failed].contains(&&Some(key.clone())) {
            return;
        }
        a.chain_loading = Some(key.clone());
        let sid = a.sid;
        let old = a.chain_applied.clone();
        let stages = |state| {
            let mut out = Vec::new();
            if old.as_ref().map(|o| &o.0) != Some(&key.0) {
                out.push(HostToMain::MicStage {
                    slot: MicSlot::Mode,
                    id: Some(key.0.clone()),
                    state,
                });
            }
            if old.as_ref().map(|o| &o.1) != Some(&key.1) {
                out.push(HostToMain::MicStage {
                    slot: MicSlot::Enhancement,
                    id: key.1.clone(),
                    state,
                });
            }
            out
        };
        for m in stages(StageLoad::Loading) {
            self.to_main(m);
        }
        let ready = stages(StageLoad::Ready);
        let failed = stages(StageLoad::Failed);
        let (dir, k) = (self.models_dir.clone(), key.clone());
        eprintln!("linpods: mic chain {key:?} loading");
        self.spawn(
            async move {
                tauri::async_runtime::spawn_blocking(move || {
                    linpods_dsp::Chain::new(&dir, &k.0, k.1.as_deref())
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r)
            },
            move |l, chain| {
                let Some(a) = l
                    .attached
                    .as_mut()
                    .filter(|a| a.sid == sid && a.chain_loading.as_ref() == Some(&key))
                else {
                    return;
                };
                a.chain_loading = None;
                match chain {
                    Ok(mut chain) => {
                        eprintln!(
                            "linpods: mic chain {key:?} ready, {:.1} ms",
                            chain.latency_ms()
                        );
                        if let Some(mic) = &a.mic {
                            mic.set_processor(Some(Box::new(move |frame: &mut [f32]| {
                                chain.process(frame)
                            })));
                        }
                        a.chain_applied = Some(key);
                        for m in ready {
                            l.to_main(m);
                        }
                    }
                    Err(e) => {
                        eprintln!("linpods: mic chain {key:?} failed: {e:#}");
                        let io = e.chain().any(|c| c.is::<std::io::Error>());
                        a.chain_failed = Some(key);
                        let device = Some(a.address.clone());
                        for m in failed {
                            l.to_main(m);
                        }
                        l.toast(
                            ToastId::MicModelFailed,
                            device,
                            Some(if io { "M4" } else { "M0" }),
                        );
                    }
                }
            },
        );
    }

    // ---- Audio: low latency, mixer, ducking ----

    fn wanted(&self) -> Wanted {
        let mixer = &self.store.mixer;
        let picks = if mixer.enabled && self.sink.is_some() {
            mixer
                .sources
                .iter()
                .filter(|id| Some(*id) != self.sink.as_ref())
                .map(|id| {
                    let pct = match &self.preview {
                        Some((p, v)) if p == id => *v,
                        _ => mixer.volume(id),
                    };
                    // Slider percent to linear amplitude, PipeWire's cubic volume curve.
                    (id.clone(), (f32::from(pct) / 100.0).powi(3))
                })
                .collect()
        } else {
            Vec::new()
        };
        Wanted {
            sink: self.sink.clone(),
            low_latency: self.host().is_some_and(|h| h.low_latency),
            mixer: picks,
        }
    }

    fn sync_audio(&self) {
        let _ = self.audio.send(Job::Sync(self.wanted()));
    }

    /// Refreshes PipeWire's device list: the AirPods' sink, the mixer page.
    fn list_audio(&self) {
        let tx = self.tx.clone();
        let _ = self.audio.send(Job::List(Box::new(move |list| {
            let _ = tx.send(Msg::Run(Box::new(move |l| l.audio_listed(list))));
        })));
    }

    fn audio_listed(&mut self, list: Vec<MixerDevice>) {
        let sink = self.attached.as_ref().and_then(|a| {
            let tag = a.address.replace(':', "_");
            list.iter()
                .find(|d| !d.input && d.id.starts_with("bluez_output.") && d.id.contains(&tag))
                .map(|d| d.id.clone())
        });
        self.audio_devices = list;
        if sink != self.sink {
            eprintln!("linpods: AirPods sink {sink:?}");
            self.sink = sink;
        }
        self.sync_audio();
        self.send_mixer();
    }

    fn mixer_view(&self) -> p::Mixer {
        let m = &self.store.mixer;
        let mut devices: Vec<p::MixerDevice> = self
            .audio_devices
            .iter()
            .filter(|d| Some(&d.id) != self.sink.as_ref())
            .map(|d| p::MixerDevice {
                id: d.id.clone(),
                name: d.name.clone(),
                flow: if d.input {
                    MixerFlow::Input
                } else {
                    MixerFlow::Output
                },
                state: MixerState::Active,
                on: m.sources.contains(&d.id),
                volume: m.volume(&d.id),
            })
            .collect();
        // ponytail: a picked device that is gone shows by its id; store names if that reads badly.
        for id in m
            .sources
            .iter()
            .filter(|id| !self.audio_devices.iter().any(|d| &d.id == *id))
        {
            devices.push(p::MixerDevice {
                id: id.clone(),
                name: id.clone(),
                flow: if id.contains("output") {
                    MixerFlow::Output
                } else {
                    MixerFlow::Input
                },
                state: MixerState::NotPresent,
                on: true,
                volume: m.volume(id),
            });
        }
        p::Mixer {
            devices,
            enabled: m.enabled,
            hide_disconnected: self.store.mixer_hide_disconnected,
            hide_disabled: self.store.mixer_hide_disabled,
        }
    }

    fn send_mixer(&self) {
        self.to_main(HostToMain::Mixer {
            mixer: self.mixer_view(),
        });
    }

    fn duck(&mut self, action: Duck) {
        match action {
            Duck::Nothing => {}
            Duck::Set(percent) => drop(self.audio.send(Job::Duck(percent))),
            Duck::Restore => drop(self.audio.send(Job::Restore)),
        }
    }

    /// After a level: a 3..7 step restores if no level follows within 2 s; any level replaces the wait.
    fn arm_quiet(&mut self) {
        self.quiet_gen += 1;
        if self.ducking.quiet {
            let sid = self.quiet_gen;
            self.after(rules::QUIET, move |l| {
                if l.quiet_gen == sid {
                    let action = l.ducking.quiet();
                    l.duck(action);
                }
            });
        }
    }

    // ---- Nearby ----

    /// Scans with the stored proximity keys; started again when they change (none = no scan).
    fn restart_scan(&mut self) {
        let keys: Vec<(String, linpods_core::ProximityKeys)> = self
            .store
            .pairs
            .iter()
            .filter_map(|(a, p)| p.saved.keys.clone().map(|k| (a.clone(), k)))
            .collect();
        let addresses: Vec<String> = keys.iter().map(|(a, _)| a.clone()).collect();
        if self.scan.as_ref().is_some_and(|(a, _)| *a == addresses) {
            return;
        }
        if let Some((_, task)) = self.scan.take() {
            task.abort();
        }
        if keys.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        let task = tauri::async_runtime::spawn(async move {
            let error = match nearby::scan(keys).await {
                Ok(stream) => {
                    let _ = tx.send(Msg::Run(Box::new(|l| {
                        eprintln!("linpods: nearby scan started");
                        l.scan_error = None;
                    })));
                    let mut stream = std::pin::pin!(stream);
                    while let Some(n) = stream.next().await {
                        if tx.send(Msg::Nearby(n)).is_err() {
                            return;
                        }
                    }
                    "scan ended".to_string()
                }
                Err(e) => format!("{e:#}"),
            };
            // Tried again on the next device change or tick (adapter off, bluetoothd restarted).
            let _ = tx.send(Msg::Run(Box::new(move |l| {
                if l.scan_error.as_ref() != Some(&error) {
                    eprintln!("linpods: nearby scan: {error}");
                }
                l.scan_error = Some(error);
                l.scan = None;
            })));
        });
        self.scan = Some((addresses, task));
    }

    fn nearby(&mut self, n: Nearby) {
        let Some(address) = n.address.clone() else {
            return;
        };
        let stored = self
            .store
            .pairs
            .get(&address)
            .and_then(|p| p.model.as_deref())
            .and_then(models::from_model_number);
        let model = n.model.or(stored).unwrap_or(&models::UNKNOWN);
        let link_up = self.devices.iter().any(|d| d.address == address);
        if self
            .offers
            .advert(&address, &n, model, link_up, Instant::now())
        {
            self.offers_changed();
        }
        self.send_devices(false);
    }

    fn offer_list(&self) -> Vec<p::Offer> {
        self.offers
            .list()
            .map(|(a, o)| map::offer(a, &self.pair(a).name, o))
            .collect()
    }

    /// Popup: created hidden for the first offers, shown at the page's height, hidden with no offers.
    fn offers_changed(&mut self) {
        let offers = self.offer_list();
        eprintln!(
            "linpods: offers {:?}",
            offers.iter().map(|o| (&o.id, o.state)).collect::<Vec<_>>()
        );
        if offers.is_empty() {
            if self.popup_created
                && let Err(e) = windows::hide_popup(&self.app)
            {
                eprintln!("linpods: popup: {e}");
            }
        } else if !self.popup_created {
            self.popup_created = true;
            if let Err(e) = windows::show_popup(&self.app, 0.0) {
                eprintln!("linpods: popup: {e}");
            }
        }
        self.to_popup(HostToPopup::Offers { offers });
    }

    fn popup_size(&mut self, height: f64) {
        self.popup_height = height;
        let shown = if height > 0.0 && self.offers.list().next().is_some() {
            windows::show_popup(&self.app, height)
        } else {
            windows::hide_popup(&self.app)
        };
        if let Err(e) = shown {
            eprintln!("linpods: popup: {e}");
        }
    }

    // ---- Main window ----

    fn show_main(&self) {
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.show();
            let _ = w.unminimize();
            let _ = w.set_focus();
        }
        self.to_main(HostToMain::Visibility { visible: true });
    }

    pub fn hide_main(&self) {
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.hide();
        }
        self.to_main(HostToMain::Visibility { visible: false });
    }

    fn toggle_main(&self) {
        let w = self.app.get_webview_window("main");
        let front = w.as_ref().is_some_and(|w| {
            w.is_visible().unwrap_or(false)
                && !w.is_minimized().unwrap_or(false)
                && w.is_focused().unwrap_or(false)
        });
        if front {
            self.hide_main()
        } else {
            self.show_main()
        }
    }

    fn set_startup(&mut self, on: bool) {
        if let Err(e) = autostart::set(on) {
            eprintln!("linpods: start at login not changed: {e}");
        }
        let enabled = autostart::is_enabled();
        if let Err(e) = tray::set_startup(&self.app, enabled) {
            eprintln!("linpods: tray: {e}");
        }
        self.to_main(HostToMain::Prefs(p::PrefsChange {
            startup: Some(enabled),
            ..Default::default()
        }));
    }

    fn init(&mut self) -> p::MainInit {
        self.catalog = linpods_dsp::catalog(&self.models_dir);
        let devices = self.devices_view();
        self.sent_devices = Some(devices.clone());
        let attached = self.attached.as_ref().map(|a| a.address.clone());
        let state = self.attached.as_mut().and_then(|a| {
            a.sent = a.state.as_ref().map(map::state);
            a.sent.clone()
        });
        p::MainInit {
            locale: self.locale.clone(),
            prefs: self.prefs(),
            languages: config::languages(),
            language: self.store.language.clone(),
            windows_language_name: config::system_language_name(),
            startup: autostart::is_enabled(),
            first_run: self.store.first_run,
            adapter_unsupported: false,
            restart_pending: false,
            update: p::UpdateInfo {
                version: env!("CARGO_PKG_VERSION").into(),
                available: None,
                status: p::UpdateStatus::Idle,
                checked: false,
                auto: false,
                dismissed: None,
            },
            selected: attached.clone().or(self.store.last_used.clone()),
            devices,
            attached,
            state,
            mic: self.mic,
            mic_catalog: map::catalog(&self.catalog),
            mic_config: self.store.mic.clone(),
            mixer: self.mixer_view(),
            hotkeys: self.hotkeys_view(),
        }
    }

    fn set_labels(&mut self) {
        self.locale = config::resolve(&self.store.language);
        eprintln!(
            "linpods: language {:?} -> {}",
            self.store.language, self.locale.lang
        );
        let labels = tray::Labels {
            open: &self.text("tray.open"),
            startup: &self.text("tray.startup"),
            quit: &self.text("tray.quit"),
        };
        if let Err(e) = tray::set_labels(&self.app, &labels) {
            eprintln!("linpods: tray: {e}");
        }
        self.to_main(HostToMain::Labels(self.locale.clone()));
        self.to_popup(HostToPopup::Labels(self.locale.clone()));
        self.to_osd(HostToOsd::Labels(self.locale.clone()));
    }

    fn prefs_change(&self, change: p::PrefsChange) {
        self.to_popup(HostToPopup::Prefs(change.clone()));
        self.to_osd(HostToOsd::Prefs(change));
    }

    // ---- Page commands ----

    fn page(&mut self, message: UiToHost) {
        if !matches!(message, UiToHost::PreviewMixerVolume { .. }) {
            eprintln!("linpods: page -> host {message:?}");
        }
        if let Some((id, value)) = map::setting(&message) {
            return self.command(move |s| Box::pin(async move { s.set_setting(id, value).await }));
        }
        match message {
            UiToHost::Ready { page: Page::Main } => {
                self.main_ready = true;
                let init = self.init();
                eprintln!(
                    "linpods: host -> main init ({} labels, lang {}, {} devices, attached {:?})",
                    init.locale.labels.len(),
                    init.locale.lang,
                    init.devices.len(),
                    init.attached
                );
                self.to_main(HostToMain::Init(Box::new(init)));
                if std::mem::take(&mut self.settings_reset) {
                    self.toast(ToastId::SettingsReset, None, Some("S1"));
                }
                self.list_audio();
            }
            UiToHost::Ready { page: Page::Popup } => {
                self.popup_ready = true;
                let init = p::PopupInit {
                    locale: self.locale.clone(),
                    prefs: self.prefs(),
                    offers: self.offer_list(),
                };
                self.to_popup(HostToPopup::Init(Box::new(init)));
            }
            UiToHost::Ready { page: Page::Osd } => {
                self.osd_ready = true;
                self.to_osd(HostToOsd::Init(Box::new(p::OsdInit {
                    locale: self.locale.clone(),
                    prefs: self.prefs(),
                })));
                if let Some(m) = self.osd_message.clone() {
                    self.to_osd(m);
                }
            }
            UiToHost::Connect { id } => drop(self.connect(id, false)),
            UiToHost::Cancel { id } => self.cancel(&id),
            UiToHost::Disconnect { id } => self.disconnect(id, false),
            UiToHost::Reconnect { id } => self.disconnect(id, true),
            UiToHost::SetHeartRate { value } => {
                self.command(move |s| Box::pin(async move { s.set_heart_rate(value).await }))
            }
            UiToHost::SetHearingAid { value } => self.command(move |s| {
                Box::pin(async move { s.set_hearing_modes(Some(value), None, None).await })
            }),
            UiToHost::SetMediaAssist { name, value } => self.command(move |s| {
                Box::pin(async move {
                    match name {
                        p::MediaAssistName::Calls => {
                            s.set_hearing_modes(None, Some(value), None).await
                        }
                        p::MediaAssistName::Media => {
                            s.set_hearing_modes(None, None, Some(value)).await
                        }
                    }
                })
            }),
            UiToHost::SetHostSetting { id, setting } => self.set_host_setting(&id, setting),
            UiToHost::SetStemModes { id, modes } => self.set_stem_modes(&id, &modes),
            UiToHost::SetMicModes { modes } if !modes.is_empty() => {
                self.store.mic.modes = modes;
                self.mic_config_changed();
            }
            UiToHost::SetMicModel { mode, name } => {
                let list = match mode {
                    MicMode::Standard => &self.catalog.standard,
                    MicMode::VoiceIsolation => &self.catalog.voice_isolation,
                    MicMode::WideSpectrum => &self.catalog.wide_spectrum,
                };
                if list.iter().any(|o| o.id == name) {
                    let m = &mut self.store.mic.models;
                    *match mode {
                        MicMode::Standard => &mut m.standard,
                        MicMode::VoiceIsolation => &mut m.voice_isolation,
                        MicMode::WideSpectrum => &mut m.wide_spectrum,
                    } = name;
                    self.mic_config_changed();
                }
            }
            UiToHost::SetEnhancement { value } => {
                if value
                    .as_ref()
                    .is_none_or(|v| self.catalog.enhancement.iter().any(|o| &o.id == v))
                {
                    self.store.mic.enhancement = value;
                    self.mic_config_changed();
                }
            }
            UiToHost::SetMixerSource { id, value } => {
                if value {
                    self.store.mixer.sources.insert(id);
                } else {
                    self.store.mixer.sources.remove(&id);
                }
                self.save();
                self.sync_audio();
                self.list_audio();
            }
            UiToHost::PreviewMixerVolume { id, value } if value <= 100 => {
                self.preview = Some((id, value));
                self.sync_audio();
            }
            UiToHost::SetMixerVolume { id, value } if value <= 100 => {
                self.preview = None;
                self.store.mixer.volumes.insert(id, value);
                self.save();
                self.sync_audio();
            }
            UiToHost::SetMixerEnabled { value } => self.set_mixer_enabled(value),
            UiToHost::SetMixerFilter { name, value } => {
                // The page sends "show"; the store keeps "hide".
                match name {
                    p::MixerFilterName::Disconnected => self.store.mixer_hide_disconnected = !value,
                    p::MixerFilterName::Disabled => self.store.mixer_hide_disabled = !value,
                }
                self.save();
                self.send_mixer();
            }
            UiToHost::SetHotkey { name, value } => self.set_hotkey(name, value),
            UiToHost::RecordHotkey { value } => {
                self.recording = value;
                self.apply_hotkeys();
                if !value {
                    self.to_main(HostToMain::Hotkeys {
                        hotkeys: self.hotkeys_view(),
                    });
                }
            }
            UiToHost::SetHotkeySounds { value } => {
                self.store.hotkeys.sounds = value;
                self.save();
                self.to_main(HostToMain::Hotkeys {
                    hotkeys: self.hotkeys_view(),
                });
            }
            UiToHost::SetTheme { theme } => {
                self.store.theme = theme;
                self.save();
                self.prefs_change(p::PrefsChange {
                    theme: Some(theme),
                    ..Default::default()
                });
            }
            UiToHost::SetAccent { value } => {
                self.store.use_accent = value;
                self.save();
                self.prefs_change(p::PrefsChange {
                    use_accent: Some(value),
                    ..Default::default()
                });
            }
            UiToHost::SetStartup { value } => self.set_startup(value),
            // "" = the desktop language.
            UiToHost::SetLanguage { code } if code.is_empty() || config::is_known(&code) => {
                self.store.language = code;
                self.save();
                self.set_labels();
            }
            UiToHost::OpenBluetoothSettings | UiToHost::OpenAddDevice => {
                let opened = [
                    ("systemsettings", &["kcm_bluetooth"][..]),
                    ("gnome-control-center", &["bluetooth"]),
                    ("blueman-manager", &[]),
                ]
                .iter()
                .any(|(program, args)| launch(program, args));
                if !opened {
                    eprintln!("linpods: no Bluetooth settings app found");
                }
            }
            UiToHost::OpenSupport => drop(launch(
                "xdg-open",
                &["https://github.com/FPNDev/wpods#support-wpods"],
            )),
            // No LICENSE file is installed next to the binary: the GPL text and the upstream project (its notices).
            UiToHost::OpenLegal { name } => drop(launch(
                "xdg-open",
                &[match name {
                    p::LegalName::License => "https://www.gnu.org/licenses/gpl-3.0.html",
                    p::LegalName::Notices => "https://github.com/FPNDev/wpods",
                }],
            )),
            UiToHost::GetStarted => {
                self.store.first_run = false;
                self.save();
                if let Some(w) = self.app.get_webview_window("main") {
                    let _ = w.set_size(LogicalSize::new(WIDTH, HEIGHT));
                }
            }
            // The welcome page's height, within the window's limits in tauri.conf.json.
            UiToHost::FitHeight { height } if self.store.first_run && height > 0.0 => {
                if let Some(w) = self.app.get_webview_window("main") {
                    let _ = w.set_size(LogicalSize::new(WIDTH, height.clamp(480.0, 960.0)));
                }
            }
            UiToHost::Close => self.hide_main(),
            UiToHost::PopupConnect { id }
                if self.attached.as_ref().is_some_and(|a| a.address == id) =>
            {
                if self.offers.set_state(&id, OfferState::Connected) {
                    self.offers_changed();
                }
            }
            UiToHost::PopupConnect { id } => {
                if self.offers.set_state(&id, OfferState::Connecting) {
                    self.offers_changed();
                    drop(self.connect(id, true));
                }
            }
            UiToHost::PopupCancel => {
                for address in self.offers.cancel() {
                    self.cancel(&address);
                }
                self.offers_changed();
            }
            UiToHost::PopupDismiss { ids } => {
                let mut changed = false;
                for id in ids {
                    self.cancel(&id);
                    changed |= self.offers.dismiss(&id);
                }
                if changed {
                    self.offers_changed();
                }
            }
            UiToHost::PopupSize { height } => self.popup_size(height),
            UiToHost::OsdSize { width, height } => {
                if self.osd_message.is_some() && width > 0.0 && height > 0.0 {
                    if let Err(e) = windows::show_osd(&self.app, width, height) {
                        eprintln!("linpods: osd: {e}");
                    }
                    self.to_osd(HostToOsd::OsdPlaced);
                }
            }
            UiToHost::OsdHidden { value } if value == self.osd_seq => {
                self.osd_message = None;
                if let Err(e) = windows::hide_osd(&self.app) {
                    eprintln!("linpods: osd: {e}");
                }
            }
            // Painted at its size: the window is already shown (no cloaking on Linux).
            UiToHost::OsdReady => {}
            // Minimize and BeginDrag run in the command (main thread, during the click).
            UiToHost::Minimize | UiToHost::BeginDrag => {}
            // Updates come from the distribution's package manager (PLAN.md, out of scope).
            UiToHost::SetAutoUpdate { .. }
            | UiToHost::CheckUpdate
            | UiToHost::UpdateNow
            | UiToHost::DismissUpdate
            | UiToHost::OpenReleaseNotes => {
                eprintln!("linpods: updates are the package manager's, ignored")
            }
            // WPods' usbip service and the restart it needs do not exist on Linux: BlueZ is used directly.
            UiToHost::RetryBluetooth | UiToHost::RestartWindows => {
                eprintln!("linpods: Windows-only command, ignored")
            }
            // Commands with values outside the protocol's range (empty mic modes, volume over 100, unknown language,
            // fitHeight after the welcome page, a stale osdHidden).
            other => eprintln!("linpods: {other:?} out of range, ignored"),
        }
    }

    fn mic_config_changed(&mut self) {
        self.save();
        self.to_main(HostToMain::MicConfig {
            config: self.store.mic.clone(),
        });
        self.update_chain();
    }

    fn set_mixer_enabled(&mut self, on: bool) {
        self.store.mixer.enabled = on;
        self.save();
        self.sync_audio();
        self.send_mixer();
    }

    /// Only the attached pair's settings change (TrayApp.Commands.cs ApplyHostSettingsAsync); the page always gets
    /// the stored value back.
    fn set_host_setting(&mut self, id: &str, setting: HostSetting) {
        if self.attached.as_ref().is_some_and(|a| a.address == id) {
            let Some(pair) = self.store.pairs.get_mut(id) else {
                return;
            };
            let previous_mode = pair.host.mic_mode;
            match setting {
                HostSetting::LowLatency(on) => pair.host.low_latency = on,
                HostSetting::LowLatencyMic(on) => pair.host.low_latency_mic = on,
                HostSetting::MicMode(mode) => pair.host.mic_mode = mode,
                HostSetting::DuckPercent(pct) if (10..=90).contains(&pct) => {
                    pair.host.duck_percent = pct
                }
                // Hands-Free and HD voice: PipeWire/WirePlumber own them on Linux (contrib/wireplumber), the settings
                // page shows neither.
                other => eprintln!("linpods: host setting {other:?} not applied"),
            }
            let host = pair.host;
            self.save();
            if host.mic_mode != previous_mode {
                self.mic_previous =
                    Some(rules::effective_mic(&self.store.mic.modes, previous_mode));
            }
            if let HostSetting::DuckPercent(pct) = setting {
                let action = self.ducking.duck_percent(pct);
                self.duck(action);
            }
            self.sync_audio();
            self.update_chain();
            self.update_mic_status();
        }
        let host = self.pair(id).host;
        self.to_main(HostToMain::HostSettings {
            id: id.to_string(),
            host,
            hands_free_applying: false,
        });
    }

    fn set_stem_modes(&mut self, id: &str, modes: &[ListeningMode]) {
        let mask = map::stem_mask(modes);
        match self.attached.as_ref().filter(|a| a.address == id) {
            Some(a) if aap::is_valid_stem_modes(mask) => {
                let (session, sid) = (a.session.clone(), a.sid);
                self.spawn(
                    async move { session.set_stem_modes(mask).await },
                    move |l, r| {
                        if let Err(e) = r
                            && l.sid() == Some(sid)
                        {
                            l.command_failed(e);
                        }
                        l.send_devices(true);
                    },
                );
            }
            _ => self.send_devices(true),
        }
    }

    // ---- Hotkeys ----

    fn bindings(&self) -> Vec<(HotkeyAction, Shortcut)> {
        match &self.store.hotkeys.bindings {
            Some(list) => list.iter().map(|b| (b.action, b.shortcut)).collect(),
            None => rules::default_bindings(),
        }
    }

    fn hotkeys_view(&self) -> p::Hotkeys {
        p::Hotkeys {
            sounds: self.store.hotkeys.sounds,
            items: rules::hotkey_items(&self.bindings(), &self.hotkeys_taken),
        }
    }

    /// Registers one binding per shortcut (the desktop fires its id), plus Win+Shift+A for the popup; none while
    /// the page records a shortcut.
    fn apply_hotkeys(&mut self) {
        self.hotkey_ids.clear();
        self.hotkeys_taken.clear();
        if self.recording {
            self.hotkeys.set(&[], |_| {});
            return;
        }
        let bindings = self.bindings();
        let mut shortcuts: Vec<Shortcut> = Vec::new();
        for (_, s) in &bindings {
            if !shortcuts.contains(s) && *s != rules::POPUP_SHORTCUT {
                shortcuts.push(*s);
            }
        }
        let mut list = Vec::new();
        for s in shortcuts {
            let Some(accel) = hotkeys::accelerator(s.vk, u32::from(s.mods)) else {
                self.hotkeys_taken.push(s);
                continue;
            };
            let id = bindings
                .iter()
                .filter(|(_, b)| *b == s)
                .map(|(a, _)| rules::name(*a))
                .collect::<Vec<_>>()
                .join(", ");
            self.hotkey_ids.insert(id.clone(), Some(s));
            list.push((id, accel));
        }
        let popup = rules::POPUP_SHORTCUT;
        if let Some(accel) = hotkeys::accelerator(popup.vk, u32::from(popup.mods)) {
            self.hotkey_ids.insert("popup.focus".into(), None);
            list.push(("popup.focus".into(), accel));
        }
        let tx = self.tx.clone();
        self.hotkeys.set(&list, move |id| {
            let _ = tx.send(Msg::Hotkey(id));
        });
    }

    /// A shortcut needs Ctrl, Alt or Win, so it never takes over typing; F13 to F24 may go alone.
    fn set_hotkey(&mut self, action: HotkeyAction, value: Option<Shortcut>) {
        let valid = value.is_none_or(|s| {
            (1..0xFF).contains(&s.vk)
                && s.mods <= 0xF
                && (s.mods & 0b1011 != 0 || (0x7C..=0x87).contains(&s.vk))
        });
        if valid {
            let mut bindings: Vec<Binding> = self
                .bindings()
                .into_iter()
                .filter(|(a, _)| *a != action)
                .map(|(action, shortcut)| Binding { action, shortcut })
                .collect();
            if let Some(shortcut) = value {
                bindings.push(Binding { action, shortcut });
            }
            self.store.hotkeys.bindings = Some(bindings);
            self.save();
            self.apply_hotkeys();
        }
        self.to_main(HostToMain::Hotkeys {
            hotkeys: self.hotkeys_view(),
        });
    }

    fn hotkey(&mut self, id: &str) {
        match self.hotkey_ids.get(id).copied() {
            Some(None) => {
                if let Some(w) = self
                    .app
                    .get_webview_window(windows::POPUP)
                    .filter(|w| w.is_visible().unwrap_or(false))
                {
                    let _ = w.set_focus();
                    self.to_popup(HostToPopup::Focus);
                }
            }
            Some(Some(shortcut)) if !self.exiting => self.run_hotkey(shortcut),
            _ => {}
        }
    }

    fn osd_item(icon: &str, title: String, detail: String, tone: OsdTone) -> OsdItem {
        OsdItem {
            icon: icon.into(),
            title,
            detail,
            tone,
        }
    }

    fn fail(&self, title: String, reason_key: &str) -> OsdItem {
        Link::osd_item("warning", title, self.text(reason_key), OsdTone::Fail)
    }

    /// One press: each setting's group in order, shown pending and then with its result (TrayApp.Hotkeys.cs).
    /// ponytail: no confirmation sounds (WPods synthesizes them); play them with libcanberra if missed.
    fn run_hotkey(&mut self, shortcut: Shortcut) {
        let (groups, conflicted) = rules::runnable(&self.bindings(), shortcut);
        eprintln!(
            "linpods: hotkey {groups:?}{}",
            if conflicted {
                " (conflicting actions skipped)"
            } else {
                ""
            }
        );
        self.press += 1;
        self.osd_items.clear();
        if groups.is_empty() && conflicted {
            let item = self.fail(self.text("app.name"), "osd.conflict");
            self.osd_items.push(Some(item));
        }
        for group in groups {
            let setting = rules::setting(group[0]);
            if setting == "window" {
                self.toggle_main();
                continue;
            }
            let slot = self.osd_items.len();
            let outcome = match setting.as_str() {
                "noise" => self.hotkey_noise(group[0]),
                "mic" => self.hotkey_mic(group[0]),
                "connection" => self.hotkey_connection(&group),
                _ => self.hotkey_toggle(&setting, &group),
            };
            match outcome {
                Outcome::Done(item) => self.osd_items.push(Some(item)),
                Outcome::Later(pending, work) => {
                    self.osd_items.push(Some(pending));
                    let press = self.press;
                    self.spawn(work, move |l, item| {
                        if l.press == press {
                            l.osd_items[slot] = Some(item);
                            l.show_osd();
                        }
                    });
                }
            }
        }
        if !self.osd_items.is_empty() {
            self.show_osd();
        }
    }

    fn show_osd(&mut self) {
        if self.exiting {
            return;
        }
        self.osd_seq += 1;
        let message = HostToOsd::Osd {
            seq: self.osd_seq,
            items: self.osd_items.iter().flatten().cloned().collect(),
        };
        self.osd_message = Some(message.clone());
        if self.osd_ready {
            self.to_osd(message);
        } else if !self.osd_created {
            self.osd_created = true;
            if let Err(e) = windows::show_osd(&self.app, 0.0, 0.0) {
                eprintln!("linpods: osd: {e}");
            }
        }
    }

    fn hotkey_noise(&mut self, action: HotkeyAction) -> Outcome {
        let group = self.text("nc.title");
        let Some(a) = &self.attached else {
            return Outcome::Done(self.fail(group, "osd.notConnected"));
        };
        let Some(s) = a.state.clone() else {
            return Outcome::Done(self.fail(group, "osd.notConnected"));
        };
        if s.capabilities & caps::LISTENING_MODE == 0 {
            return Outcome::Done(self.fail(group, "osd.notSupported"));
        }
        let name = |l: &Link, m: ListeningMode| l.text(&format!("nc.{}", rules::name_of(m)));
        let cycle = self.pair(&a.address).saved.stem_modes;
        let current = map::listening_mode(s.noise_control);
        let target = if action == HotkeyAction::NoiseCycle {
            rules::next_noise(
                &s,
                cycle,
                current.unwrap_or(ListeningMode::NoiseCancellation),
            )
        } else {
            let target = match action {
                HotkeyAction::NoiseOff => ListeningMode::Off,
                HotkeyAction::NoiseTransparency => ListeningMode::Transparency,
                HotkeyAction::NoiseAdaptive => ListeningMode::Adaptive,
                _ => ListeningMode::NoiseCancellation,
            };
            if target == ListeningMode::Off && !rules::off_allowed(&s) {
                return Outcome::Done(self.fail(name(self, target), "osd.offNotAllowed"));
            }
            if target == ListeningMode::Adaptive && s.capabilities & caps::ADAPTIVE == 0 {
                return Outcome::Done(self.fail(name(self, target), "osd.notSupported"));
            }
            if current == Some(target) {
                match self.noise_previous {
                    Some(p) if p != target && rules::noise_allowed(&s, p) => p,
                    _ => rules::next_noise(&s, cycle, target),
                }
            } else {
                target
            }
        };
        if let Some(reason) = rules::noise_blocked(&s, map::model(Some(&s)).single_battery, target)
        {
            return Outcome::Done(self.fail(name(self, target), reason));
        }
        let icon = match target {
            ListeningMode::Off => "nc-off",
            ListeningMode::Transparency => "nc-transparency",
            ListeningMode::Adaptive => "nc-adaptive",
            ListeningMode::NoiseCancellation => "nc-anc",
        };
        let done = Link::osd_item(icon, name(self, target), group, OsdTone::Mode);
        let fail = self.fail(name(self, target), "toast.noResponse");
        let pending = OsdItem {
            tone: OsdTone::Pending,
            ..done.clone()
        };
        let session = a.session.clone();
        let (id, value) =
            map::setting(&UiToHost::SetListeningMode { mode: target }).unwrap_or_default();
        Outcome::Later(
            pending,
            Box::pin(async move {
                match session.set_setting(id, value).await {
                    Ok(()) => done,
                    Err(e) => {
                        eprintln!("linpods: hotkey listening mode: {e:#}");
                        fail
                    }
                }
            }),
        )
    }

    fn hotkey_mic(&mut self, action: HotkeyAction) -> Outcome {
        let group = self.text("mic.mode");
        let Some(address) = self.attached.as_ref().map(|a| a.address.clone()) else {
            return Outcome::Done(self.fail(group, "osd.notConnected"));
        };
        let modes = self.store.mic.modes.clone();
        let name = |l: &Link, m: MicMode| l.text(&format!("mic.{}", rules::mic_name(m)));
        let current = rules::effective_mic(&modes, self.pair(&address).host.mic_mode);
        let target = if action == HotkeyAction::MicCycle {
            if modes.len() < 2 {
                return Outcome::Done(self.fail(group, "osd.oneMicMode"));
            }
            rules::next_mic(&modes, current)
        } else {
            let target = match action {
                HotkeyAction::MicStandard => MicMode::Standard,
                HotkeyAction::MicVoiceIsolation => MicMode::VoiceIsolation,
                _ => MicMode::WideSpectrum,
            };
            if !modes.contains(&target) {
                let text = self
                    .text("osd.micModeOff")
                    .replace("{mode}", &name(self, target));
                return Outcome::Done(Link::osd_item(
                    "warning",
                    name(self, target),
                    text,
                    OsdTone::Fail,
                ));
            }
            if current == target {
                match self.mic_previous {
                    Some(p) if p != target && modes.contains(&p) => p,
                    _ => rules::next_mic(&modes, target),
                }
            } else {
                target
            }
        };
        self.set_host_setting(&address, HostSetting::MicMode(target));
        let icon = match target {
            MicMode::Standard => "mic-standard",
            MicMode::VoiceIsolation => "mic-voice",
            MicMode::WideSpectrum => "mic-wide",
        };
        Outcome::Done(Link::osd_item(
            icon,
            name(self, target),
            group,
            OsdTone::Mode,
        ))
    }

    fn hotkey_toggle(&mut self, setting: &str, group: &[HotkeyAction]) -> Outcome {
        let (title, icon) = match setting {
            "mixer" => (self.text("mixer.title"), "mixer"),
            "lowLatency" => (self.text("windows.latency"), "latency"),
            "lowLatencyMic" => (self.text("windows.latencyMic"), "mic"),
            "handsFree" => (self.text("hotkeys.handsFree"), "hands-free"),
            "conversation" => (self.text("features.conversation"), "conversation"),
            "hearingAid" => (self.text("features.hearingAid"), "ear"),
            _ => (self.text("hearing.mediaAssist"), "media-assist"),
        };
        let attached = self.attached.as_ref().map(|a| {
            (
                a.address.clone(),
                a.session.clone(),
                a.state.clone().unwrap_or_default(),
            )
        });
        if setting != "mixer" && attached.is_none() {
            return Outcome::Done(self.fail(title, "osd.notConnected"));
        }
        let s = attached.as_ref().map(|a| a.2.clone()).unwrap_or_default();
        let hearing = match setting {
            "hearingAid" => caps::HEARING_AID,
            "mediaAssist" => caps::MEDIA_ASSIST,
            _ => 0,
        };
        if hearing != 0 && s.capabilities & hearing != 0 && s.hearing_aid_enrolled != Some(true) {
            return Outcome::Done(self.fail(title, "hearing.setup"));
        }
        let host = self.host().unwrap_or_default();
        let current = match setting {
            "mixer" => Some(self.store.mixer.enabled),
            "lowLatency" => Some(host.low_latency),
            "lowLatencyMic" if map::model(Some(&s)).stereo_mic => Some(host.low_latency_mic),
            "conversation" if s.capabilities & caps::CONVERSATION_AWARENESS != 0 => {
                Some(s.conversation_awareness == Some(true))
            }
            "hearingAid" if s.capabilities & caps::HEARING_AID != 0 => Some(s.hearing_aid_enabled),
            "mediaAssist" if s.capabilities & caps::MEDIA_ASSIST != 0 => s.media_assist_media,
            // Hands-Free is WirePlumber's on Linux (contrib/wireplumber).
            _ => None,
        };
        let Some(was) = current else {
            return Outcome::Done(self.fail(title, "osd.notSupported"));
        };
        let on = if group.len() == 2 {
            !was
        } else {
            rules::name(group[0]).ends_with(".on")
        };
        let done = Link::osd_item(
            icon,
            title.clone(),
            self.text(if on { "osd.on" } else { "osd.off" }),
            if on { OsdTone::On } else { OsdTone::Off },
        );
        let address = attached.as_ref().map(|a| a.0.clone()).unwrap_or_default();
        match setting {
            "mixer" => self.set_mixer_enabled(on),
            "lowLatency" => self.set_host_setting(&address, HostSetting::LowLatency(on)),
            "lowLatencyMic" => self.set_host_setting(&address, HostSetting::LowLatencyMic(on)),
            _ => {
                let Some((_, session, _)) = attached else {
                    return Outcome::Done(done);
                };
                let fail = self.fail(title, "toast.noResponse");
                let pending = OsdItem {
                    tone: OsdTone::Pending,
                    ..done.clone()
                };
                let setting = setting.to_string();
                return Outcome::Later(
                    pending,
                    Box::pin(async move {
                        let r = match setting.as_str() {
                            "conversation" => {
                                session
                                    .set_setting(aap::CONVERSATION_AWARENESS, aap::bool_byte(on))
                                    .await
                            }
                            "hearingAid" => session.set_hearing_modes(Some(on), None, None).await,
                            _ => session.set_hearing_modes(None, None, Some(on)).await,
                        };
                        match r {
                            Ok(()) => done,
                            Err(e) => {
                                eprintln!("linpods: hotkey {setting}: {e:#}");
                                fail
                            }
                        }
                    }),
                );
            }
        }
        Outcome::Done(done)
    }

    /// Connect: the last used pair; Disconnect: the attached one; one hotkey for both switches.
    fn hotkey_connection(&mut self, group: &[HotkeyAction]) -> Outcome {
        let attached = self.attached.as_ref().map(|a| a.address.clone());
        let connect = if group.len() == 2 {
            attached.is_none()
        } else {
            group[0] == HotkeyAction::ConnectionOn
        };
        let address = attached.clone().or(self.store.last_used.clone());
        let title = address
            .as_ref()
            .map(|a| self.pair(a).name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| self.text("app.name"));
        let status = |l: &Link, on: bool| {
            Link::osd_item(
                "bluetooth",
                title.clone(),
                l.text(if on {
                    "status.connected"
                } else {
                    "status.notConnected"
                }),
                if on { OsdTone::On } else { OsdTone::Off },
            )
        };
        let Some(address) = address else {
            return Outcome::Done(self.fail(title.clone(), "toast.connectFailed"));
        };
        if !connect && attached.is_none() && self.connecting.contains_key(&address) {
            self.cancel(&address);
            return Outcome::Done(status(self, false));
        }
        if connect == attached.is_some() {
            return Outcome::Done(status(self, connect));
        }
        if !connect {
            self.disconnect(address, false);
            return Outcome::Done(status(self, false));
        }
        let pending = Link::osd_item(
            "bluetooth",
            title.clone(),
            self.text("status.connecting"),
            OsdTone::Pending,
        );
        let (done, off, fail) = (
            status(self, true),
            status(self, false),
            self.fail(title.clone(), "toast.connectFailed"),
        );
        let wait = self.connect(address, false);
        Outcome::Later(
            pending,
            Box::pin(async move {
                match wait.await {
                    Ok(true) => done,
                    Ok(false) => fail,
                    Err(_) => off,
                }
            }),
        )
    }

    // ---- Exit ----

    async fn shutdown(&mut self) {
        eprintln!("linpods: quitting");
        self.exiting = true;
        if let Some(a) = self.attached.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), a.session.stop_mic()).await;
            if let Some(mic) = a.mic {
                let _ = tauri::async_runtime::spawn_blocking(move || drop(mic)).await;
            }
        }
        if let Some((_, task)) = self.scan.take() {
            task.abort();
        }
        let (done, wait) = oneshot::channel();
        if self.audio.send(Job::Quit(done)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(3), wait).await;
        }
        // The portal session closes when the hotkeys worker sees no bindings.
        self.hotkeys.set(&[], |_| {});
        tokio::time::sleep(Duration::from_millis(300)).await;
        eprintln!("linpods: bye");
    }
}

/// A hotkey group's result: now, or a pending item and the work that yields the final one.
enum Outcome {
    Done(OsdItem),
    Later(OsdItem, Pin<Box<dyn Future<Output = OsdItem> + Send>>),
}
