// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! Mixer (Mixer.cs, native/helper/mixer.cpp): plays chosen inputs, or the monitors of outputs, into the AirPods, each
//! at its own volume. WPods mixes them itself into a WASAPI render stream; here every device gets a GStreamer
//! loopback `pipewiresrc ! volume ! pipewiresink` and PipeWire mixes. Also the keep-alive stream
//! (LowLatencyKeepAlive.cs): silence into the AirPods so their audio link never goes idle.

use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow, bail};
use gstreamer as gst;
use gstreamer::prelude::*;

use crate::pw::{Global, Session};
use crate::{ErrorSlot, failure, watch_errors};

/// An input (source) or output (sink, heard through its monitor). `id` is the PipeWire node.name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixerDevice {
    pub id: String,
    pub name: String,
    pub input: bool,
}

fn device(global: &Global) -> Option<MixerDevice> {
    let class = global.prop("media.class")?;
    let input = if class.starts_with("Audio/Source") {
        true
    } else if class.starts_with("Audio/Sink") {
        false
    } else {
        return None;
    };
    let id = global.prop("node.name")?.to_owned();
    let name = global
        .prop("node.description")
        .or_else(|| global.prop("node.nick"))
        .unwrap_or(&id)
        .to_owned();
    Some(MixerDevice { id, name, input })
}

/// Inputs first, then outputs, each by name (Mixer.cs).
fn sorted(mut devices: Vec<MixerDevice>) -> Vec<MixerDevice> {
    devices.sort_by(|a, b| b.input.cmp(&a.input).then_with(|| a.name.cmp(&b.name)));
    devices
}

/// PipeWire's audio sources and sinks (linpods-mic included: the AirPods' own mic).
pub fn list_devices() -> Result<Vec<MixerDevice>> {
    let globals = Session::connect()?.globals()?;
    Ok(sorted(
        globals
            .iter()
            .filter(|g| g.is_node())
            .filter_map(device)
            .collect(),
    ))
}

/// Stream properties shared by linpods' own streams: never moved to another device by the session manager.
fn stream_props(name: &str, description: &str) -> gst::Structure {
    gst::Structure::builder("props")
        .field("node.name", name)
        .field("node.description", description)
        .field("node.dont-fallback", "true")
        .field("node.dont-reconnect", "true")
        .build()
}

/// A pipeline in PLAYING until dropped.
struct Running {
    pipeline: gst::Pipeline,
    error: ErrorSlot,
}

impl Running {
    fn start(
        description: &str,
        setup: impl FnOnce(&gst::Pipeline) -> Result<()>,
    ) -> Result<Running> {
        gst::init().context("GStreamer init")?;
        let pipeline = gst::parse::launch(description)
            .context("building the pipeline (needs the GStreamer pipewire plugin)")?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("not a gst::Pipeline"))?;
        // pipewiresrc/pipewiresink offer a clock that stops while the stream renegotiates; a sink waiting on it then
        // deadlocks the state change to NULL. The system clock always runs (as for the virtual mic).
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let running = Running {
            error: watch_errors(&pipeline)?,
            pipeline,
        };
        setup(&running.pipeline)?;
        running
            .pipeline
            .set_state(gst::State::Playing)
            .context("starting the pipeline (is PipeWire running?)")?;
        if let Some(e) = failure(&running.error) {
            bail!("{e}");
        }
        Ok(running)
    }

    fn element(&self, name: &str) -> Result<gst::Element> {
        self.pipeline
            .by_name(name)
            .ok_or_else(|| anyhow!("pipeline has no {name}"))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn loopback(device: &MixerDevice, target: &str, volume: f64) -> Result<Running> {
    Running::start(
        "pipewiresrc name=src ! audioconvert ! audioresample ! volume name=vol \
         ! audioconvert ! pipewiresink name=out sync=false",
        |pipeline| {
            let get = |name| {
                pipeline
                    .by_name(name)
                    .ok_or_else(|| anyhow!("loopback has no {name}"))
            };
            let mut capture = stream_props(
                "linpods-mixer-in",
                &format!("linpods mixer: {}", device.name),
            );
            if !device.input {
                capture.set("stream.capture.sink", "true");
            }
            let src = get("src")?;
            src.set_property("target-object", &device.id);
            src.set_property("stream-properties", capture);
            let out = get("out")?;
            out.set_property("target-object", target);
            out.set_property(
                "stream-properties",
                stream_props("linpods-mixer", &format!("linpods mixer: {}", device.name)),
            );
            get("vol")?.set_property("volume", volume);
            Ok(())
        },
    )
}

/// Loopbacks into one sink (the AirPods); Drop removes them all.
pub struct Mixer {
    target: String,
    loops: Mutex<HashMap<String, Running>>,
}

impl Mixer {
    /// `target_sink`: node.name of the sink to play into.
    pub fn new(target_sink: &str) -> Result<Mixer> {
        gst::init().context("GStreamer init")?;
        Ok(Mixer {
            target: target_sink.to_owned(),
            loops: Mutex::default(),
        })
    }

    /// Plays device `id` (a `MixerDevice::id`) into the sink at `volume` (linear, 0..1), or stops it.
    pub fn set(&self, id: &str, volume: f32, enabled: bool) -> Result<()> {
        let mut loops = self
            .loops
            .lock()
            .map_err(|_| anyhow!("mixer state poisoned"))?;
        if !enabled {
            loops.remove(id);
            return Ok(());
        }
        if id == self.target {
            bail!("{id} is the mixer's own output");
        }
        let volume = f64::from(volume.clamp(0.0, 1.0));
        // A loopback whose device went away failed; it is built again.
        if let Some(running) = loops.get(id)
            && failure(&running.error).is_none()
        {
            running.element("vol")?.set_property("volume", volume);
            return Ok(());
        }
        loops.remove(id);
        let device = list_devices()?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or_else(|| anyhow!("no audio device {id}"))?;
        loops.insert(id.to_owned(), loopback(&device, &self.target, volume)?);
        Ok(())
    }
}

/// Silence playing into a sink; Drop stops it.
pub struct KeepAlive {
    _running: Running,
}

/// Low audio latency: plays silence into `sink` (node.name) so its Bluetooth link stays open.
pub fn keep_alive(sink: &str) -> Result<KeepAlive> {
    let running = Running::start(
        "audiotestsrc wave=silence is-live=true samplesperbuffer=480 \
         ! audio/x-raw,format=F32LE,rate=48000,channels=2 ! pipewiresink name=out sync=false",
        |pipeline| {
            let out = pipeline
                .by_name("out")
                .ok_or_else(|| anyhow!("keep-alive has no sink"))?;
            out.set_property("target-object", sink);
            out.set_property(
                "stream-properties",
                stream_props("linpods-keepalive", "linpods keep-alive"),
            );
            Ok(())
        },
    )?;
    Ok(KeepAlive { _running: running })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(props: &[(&str, &str)]) -> Global {
        Global {
            id: 7,
            kind: pipewire::types::ObjectType::Node,
            props: props
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn classifies_devices() {
        let mic = node(&[
            ("media.class", "Audio/Source"),
            ("node.name", "alsa_input.x"),
            ("node.description", "Built-in mic"),
        ]);
        assert_eq!(
            device(&mic),
            Some(MixerDevice {
                id: "alsa_input.x".into(),
                name: "Built-in mic".into(),
                input: true
            })
        );
        let sink = node(&[
            ("media.class", "Audio/Sink"),
            ("node.name", "bluez_output.y"),
            ("node.nick", "AirPods"),
        ]);
        assert_eq!(
            device(&sink).map(|d| (d.name, d.input)),
            Some(("AirPods".into(), false))
        );
        let bare = node(&[
            ("media.class", "Audio/Source/Virtual"),
            ("node.name", "echo"),
        ]);
        assert_eq!(
            device(&bare).map(|d| d.name),
            Some("echo".into()),
            "name falls back to node.name"
        );
        assert_eq!(
            device(&node(&[
                ("media.class", "Stream/Output/Audio"),
                ("node.name", "app")
            ])),
            None
        );
        assert_eq!(
            device(&node(&[
                ("media.class", "Video/Source"),
                ("node.name", "cam")
            ])),
            None
        );
    }

    #[test]
    fn inputs_come_first() {
        let d = |name: &str, input| MixerDevice {
            id: name.into(),
            name: name.into(),
            input,
        };
        let order: Vec<String> = sorted(vec![
            d("b", false),
            d("z", true),
            d("a", false),
            d("c", true),
        ])
        .into_iter()
        .map(|d| d.name)
        .collect();
        assert_eq!(order, ["c", "z", "a", "b"]);
    }

    #[test]
    fn own_streams_stay_put() {
        gst::init().expect("GStreamer init");
        let props = stream_props("linpods-mixer", "linpods mixer: mic");
        assert_eq!(props.get::<&str>("node.dont-fallback").ok(), Some("true"));
        assert_eq!(props.get::<&str>("node.dont-reconnect").ok(), Some("true"));
        assert_eq!(props.get::<&str>("node.name").ok(), Some("linpods-mixer"));
    }

    #[test]
    fn mixer_refuses_its_own_sink() {
        let mixer = Mixer::new("bluez_output.x").expect("mixer");
        assert!(mixer.set("bluez_output.x", 0.5, true).is_err());
        // Turning off a device that never played is a no-op.
        assert!(mixer.set("nothing", 0.5, false).is_ok());
    }
}
