// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! Conversation awareness on the host (ConversationDucker.cs): lowers the playback streams to a share of their volume
//! and puts them back. WPods lowers the default endpoint's master volume; PipeWire has per-stream volumes, so every
//! `Stream/Output/Audio` node is lowered except linpods' own (keep-alive, mixer), which also play into the AirPods.
//! As in WPods, a stream whose volume the user changed while lowered keeps the user's volume.

use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::{Result, anyhow};

use crate::pw::{Global, Session};

/// The endpoint scalar volume WPods scales is the slider position; PipeWire's slider is the cube root of the linear
/// channel volume, so a percent of the slider is percent³ of the linear volume.
fn ducked(start: &[f32], percent: u8) -> Vec<f32> {
    let factor = (f32::from(percent.min(100)) / 100.0).powi(3);
    start.iter().map(|v| v * factor).collect()
}

/// `volumes` for `channels` channels: as they are, or their loudest for each channel when a stream renegotiated its
/// channel count meanwhile.
fn fit(volumes: &[f32], channels: usize) -> Vec<f32> {
    if volumes.len() == channels {
        return volumes.to_vec();
    }
    vec![volumes.iter().copied().fold(0.0, f32::max); channels]
}

/// The volume is still the one linpods set (ConversationDucker.cs IsStillOurs, same tolerance).
fn still_ours(current: &[f32], set: &[f32]) -> bool {
    current
        .iter()
        .zip(fit(set, current.len()))
        .all(|(c, s)| (c - s).abs() <= 0.005)
}

fn duckable(global: &Global) -> bool {
    global.is_node()
        && global.prop("media.class") == Some("Stream/Output/Audio")
        && !global
            .prop("node.name")
            .unwrap_or_default()
            .starts_with("linpods")
}

/// Volume before the first duck and the one last set; None once the user changed it.
struct Saved {
    start: Vec<f32>,
    set: Vec<f32>,
}

/// Lowers and restores playback streams; Drop restores.
#[derive(Default)]
pub struct Ducker {
    /// By object.serial, which PipeWire never reuses (node ids it does).
    saved: Mutex<HashMap<String, Option<Saved>>>,
}

impl Ducker {
    pub fn new() -> Ducker {
        Ducker::default()
    }

    /// Sets every playback stream to `percent` (0..100) of its volume before the first duck since the last restore;
    /// streams that started since are lowered too. Calling it again with another percent steps from the same start.
    pub fn duck(&self, percent: u8) -> Result<()> {
        let mut saved = self
            .saved
            .lock()
            .map_err(|_| anyhow!("ducker state poisoned"))?;
        let session = Session::connect()?;
        let streams: Vec<Global> = session.globals()?.into_iter().filter(duckable).collect();
        saved.retain(|serial, _| {
            streams
                .iter()
                .any(|g| g.prop("object.serial") == Some(serial))
        });
        for stream in &streams {
            let Some(serial) = stream.prop("object.serial") else {
                continue;
            };
            // A stream that just ended has no volume left to read.
            let Some(current) = session.volumes(stream)? else {
                continue;
            };
            let start = match saved.get(serial) {
                None => current,
                Some(Some(s)) if still_ours(&current, &s.set) => fit(&s.start, current.len()),
                Some(_) => {
                    saved.insert(serial.to_owned(), None);
                    continue;
                }
            };
            let set = ducked(&start, percent);
            session.set_volumes(stream, &set)?;
            saved.insert(serial.to_owned(), Some(Saved { start, set }));
        }
        Ok(())
    }

    /// Puts back the volumes from before the first duck, except where the user changed them meanwhile.
    pub fn restore(&self) -> Result<()> {
        let mut saved = self
            .saved
            .lock()
            .map_err(|_| anyhow!("ducker state poisoned"))?;
        let pending: HashMap<String, Saved> = saved
            .drain()
            .filter_map(|(serial, s)| s.map(|s| (serial, s)))
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        let session = Session::connect()?;
        // One stream failing does not keep the others lowered.
        let mut first_error = None;
        for stream in session.globals()?.iter().filter(|g| duckable(g)) {
            let Some(s) = stream
                .prop("object.serial")
                .and_then(|serial| pending.get(serial))
            else {
                continue;
            };
            let result = session.volumes(stream).and_then(|current| match current {
                Some(current) if still_ours(&current, &s.set) => {
                    session.set_volumes(stream, &fit(&s.start, current.len()))
                }
                _ => Ok(()),
            });
            if let Err(e) = result {
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

impl Drop for Ducker {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ducks_on_the_slider_scale() {
        assert_eq!(ducked(&[1.0, 0.5], 50), vec![0.125, 0.0625]);
        assert_eq!(ducked(&[0.8], 100), vec![0.8]);
        assert_eq!(ducked(&[0.8], 0), vec![0.0]);
        assert_eq!(ducked(&[0.8], 250), vec![0.8], "clamped to 100 %");
    }

    #[test]
    fn notices_user_changes() {
        assert!(still_ours(&[0.125, 0.125], &[0.125, 0.126]));
        assert!(!still_ours(&[0.3, 0.125], &[0.125, 0.125]));
        assert!(
            still_ours(&[0.125, 0.125], &[0.125]),
            "mono stream renegotiated to stereo"
        );
        assert!(!still_ours(&[0.5], &[0.125, 0.125]));
        assert_eq!(fit(&[0.2, 0.4], 2), vec![0.2, 0.4]);
        assert_eq!(fit(&[0.2, 0.4], 1), vec![0.4]);
    }

    #[test]
    fn leaves_linpods_streams_alone() {
        let node = |class: &str, name: &str| Global {
            id: 1,
            kind: pipewire::types::ObjectType::Node,
            props: [("media.class", class), ("node.name", name)]
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        };
        assert!(duckable(&node("Stream/Output/Audio", "Firefox")));
        assert!(!duckable(&node("Stream/Output/Audio", "linpods-keepalive")));
        assert!(!duckable(&node("Stream/Output/Audio", "linpods-mixer")));
        assert!(
            !duckable(&node("Stream/Input/Audio", "Firefox")),
            "recording"
        );
        assert!(!duckable(&node("Audio/Sink", "bluez_output.x")), "device");
    }
}
