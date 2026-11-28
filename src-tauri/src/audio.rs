// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! The host's audio side effects off the link task: one thread runs the blocking PipeWire work in order (keep-alive
//! of LowLatencyKeepAlive.cs, Mixer.cs loopbacks, ConversationDucker.cs volumes, the device list), and the ear pause
//! worker (EarPause.cs) pauses and resumes MPRIS players.

use std::collections::BTreeMap;
use std::sync::mpsc;

use linpods_mic::ducking::Ducker;
use linpods_mic::mixer::{self, Mixer, MixerDevice};
use linpods_mic::{KeepAlive, keep_alive};
use tokio::sync::{mpsc::UnboundedReceiver, oneshot};
use tokio::time::{Instant, sleep_until};

use crate::desktop::mpris;
use crate::rules::{Ear, EarPause, RESUME_WINDOW};

/// What should play into the attached AirPods.
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    /// The AirPods' PipeWire sink (node.name); None = nothing plays.
    pub sink: Option<String>,
    pub low_latency: bool,
    /// Mixer loopbacks: device id, linear volume.
    pub mixer: Vec<(String, f32)>,
}

pub enum Job {
    Sync(Wanted),
    Duck(u8),
    Restore,
    /// PipeWire's sources and sinks, for the mixer page and the AirPods' sink.
    List(Box<dyn FnOnce(Vec<MixerDevice>) + Send>),
    /// Restores volumes, stops every stream, then answers and ends the thread.
    Quit(oneshot::Sender<()>),
}

/// Starts the audio thread; `low_latency_failed` runs on it when the keep-alive cannot start.
pub fn spawn(low_latency_failed: impl Fn() + Send + 'static) -> mpsc::Sender<Job> {
    let (jobs, rx) = mpsc::channel::<Job>();
    let thread = std::thread::Builder::new()
        .name("linpods-audio".into())
        .spawn(move || {
            let ducker = Ducker::new();
            let mut sink: Option<String> = None;
            let mut keep: Option<KeepAlive> = None;
            let mut mix: Option<Mixer> = None;
            let mut playing: BTreeMap<String, f32> = BTreeMap::new();
            for job in rx {
                match job {
                    Job::Sync(wanted) => {
                        if wanted.sink != sink {
                            keep = None;
                            playing.clear();
                            sink = wanted.sink.clone();
                            mix = sink.as_deref().and_then(|s| {
                                Mixer::new(s)
                                    .map_err(|e| eprintln!("linpods: mixer: {e:#}"))
                                    .ok()
                            });
                        }
                        match (&sink, wanted.low_latency) {
                            (Some(s), true) if keep.is_none() => match keep_alive(s) {
                                Ok(k) => {
                                    eprintln!("linpods: low audio latency: keep-alive into {s}");
                                    keep = Some(k);
                                }
                                Err(e) => {
                                    eprintln!("linpods: keep-alive into {s} failed: {e:#}");
                                    low_latency_failed();
                                }
                            },
                            (_, false) => keep = None,
                            _ => {}
                        }
                        let Some(m) = &mix else { continue };
                        playing.retain(|id, _| {
                            let keep = wanted.mixer.iter().any(|(w, _)| w == id);
                            if !keep && let Err(e) = m.set(id, 0.0, false) {
                                eprintln!("linpods: mixer stop {id}: {e:#}");
                            }
                            keep
                        });
                        for (id, volume) in &wanted.mixer {
                            if playing.get(id) == Some(volume) {
                                continue;
                            }
                            // A device that is missing now is tried again on the next sync.
                            match m.set(id, *volume, true) {
                                Ok(()) => drop(playing.insert(id.clone(), *volume)),
                                Err(e) => eprintln!("linpods: mixer {id}: {e:#}"),
                            }
                        }
                    }
                    Job::Duck(percent) => {
                        if let Err(e) = ducker.duck(percent) {
                            eprintln!("linpods: ducking to {percent} %: {e:#}");
                        }
                    }
                    Job::Restore => {
                        if let Err(e) = ducker.restore() {
                            eprintln!("linpods: ducking restore: {e:#}");
                        }
                    }
                    Job::List(done) => match mixer::list_devices() {
                        Ok(list) => done(list),
                        Err(e) => eprintln!("linpods: audio devices: {e:#}"),
                    },
                    Job::Quit(done) => {
                        if let Err(e) = ducker.restore() {
                            eprintln!("linpods: ducking restore: {e:#}");
                        }
                        drop((keep, mix));
                        let _ = done.send(());
                        return;
                    }
                }
            }
        });
    if let Err(e) = thread {
        eprintln!("linpods: audio thread not started: {e}");
    }
    jobs
}

pub enum EarInput {
    /// Attach or detach, with the pair's ear detection.
    Reset(bool),
    EarDetection(bool),
    InEar(u8),
}

/// EarPause.cs's worker: one step at a time, so a resume never overtakes the pause before it.
/// ponytail: WPods acts only while the AirPods are the default output; here any player is paused. Check the default
/// sink (PipeWire metadata "default.audio.sink") if that bites.
pub async fn ear_pause(mut rx: UnboundedReceiver<EarInput>) {
    let mut state = EarPause::default();
    let mut paused: Vec<String> = Vec::new();
    let mut window: Option<Instant> = None;
    loop {
        let step = tokio::select! {
            input = rx.recv() => match input {
                None => return,
                Some(EarInput::Reset(on)) => state.reset(on),
                Some(EarInput::EarDetection(on)) => state.ear_detection(on),
                Some(EarInput::InEar(count)) => {
                    if count > 0 {
                        window = None;
                    }
                    state.in_ear(count)
                }
            },
            () = sleep_until(window.unwrap_or_else(Instant::now)), if window.is_some() => {
                window = None;
                eprintln!("linpods: ear pause: no bud back within 15 s, paused players forgotten");
                state.expired()
            }
        };
        match step {
            Ear::Nothing => {}
            Ear::Pause { act, none_left } => {
                if act {
                    for name in mpris::pause_all().await {
                        if !paused.contains(&name) {
                            paused.push(name);
                        }
                    }
                    state.pending = !paused.is_empty();
                    eprintln!("linpods: ear pause: paused {paused:?}");
                }
                if none_left && state.pending {
                    window = Some(Instant::now() + RESUME_WINDOW);
                }
            }
            Ear::Resume { act } => {
                let names = std::mem::take(&mut paused);
                if act {
                    eprintln!("linpods: ear pause: resume {names:?}");
                    mpris::resume(names).await;
                }
            }
            Ear::Forget => {
                paused.clear();
                window = None;
            }
        }
    }
}
