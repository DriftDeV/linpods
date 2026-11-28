// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! AirPods stereo mic (AAP opcode 0x58, AAC-ELD) to a PipeWire source named `linpods-mic`.
//!
//! One GStreamer pipeline, two chains:
//! `appsrc(AAC-ELD) ! avdec_aac ! audioconvert ! appsink` decodes; the appsink hands each frame to
//! `appsrc(64 kHz) ! audioresample ! [processor] volume (+12 dB) ! audioconvert ! audiomixer ! pipewiresink`. The bridge exists for the rate: the ASC declares
//! 48 kHz (the decoder needs that to open), but the AirPods' 480-sample frames are 64 kHz audio, so the decoded PCM
//! is relabelled 64 kHz there and resampled to 48 kHz, as WPods does with its swresample input rate.
//!
//! PipeWire buffers the rest. pipewiresink in provide mode drives the graph, one cycle per buffer it gets, so the
//! output must be steady: the 64 kHz frames are stamped on a timeline (`PLAYOUT_LATENCY` behind the first AU of a
//! talk spurt) and audiomixer mixes them with a live silence source, which keeps 10 ms cycles going while the
//! AirPods send nothing (they are quiet) and fills lost AUs.
//!
//! The processor (`VirtualMic::set_processor`) sees the 48 kHz mono f32 PCM before the gain, where WPods runs its mic
//! mode model (MicPipeline.cs Emit). Also here: capture detection, the mixer, ducking and the keep-alive stream.

mod capture;
pub mod ducking;
pub mod mixer;
mod pw;

pub use mixer::{KeepAlive, keep_alive};

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

/// ER AAC-ELD (AOT 39), 48 kHz index, mono, 480-sample frames (AacDecoder.cs StereoMicConfig).
const ASC: [u8; 4] = [0xF8, 0xE6, 0x30, 0x00];
/// Rate the ASC declares, given to the decoder.
const ASC_RATE: i32 = 48_000;
/// Rate the decoded frames really are.
const STREAM_RATE: i32 = 64_000;
const OUTPUT_RATE: i32 = 48_000;
/// AAP header before the records: 04 00 04 00 58 00 01 00 ...
const HEADER_LEN: usize = 22;
/// Record: u32 LE timestamp (24 kHz ticks), u8 AU length, AU.
const RECORD_HEADER_LEN: usize = 5;
/// 7.5 ms per AU: 480 samples at 64 kHz, 180 ticks at 24 kHz.
const AU_TICKS: u32 = 180;
/// The AirPods send nothing while it is quiet: an AU this much later than expected (40 ms, WPods' ShortGap) starts
/// a new talk spurt, which resets the decoder and the output timeline.
const SPURT_GAP_TICKS: i32 = 960;
/// WPods' make-up gain, +12 dB (MicPipeline.cs MakeUpGain): AirPods Pro 2 speech decodes at -33..-40 dBFS RMS.
const MAKE_UP_GAIN: f64 = 4.0;
/// Playout delay behind the first AU of a spurt: covers the 30 ms packets' uneven arrival (WPods' starting spread).
const PLAYOUT_LATENCY: gst::ClockTime = gst::ClockTime::from_mseconds(40);

/// PipeWire node name of the virtual mic.
const NODE_NAME: &str = "linpods-mic";

/// Decoding chain plus a raw-PCM chain whose head (`pcm64`) takes 64 kHz mono f32; `{sink}` takes 48 kHz mono s16.
/// The processor probe sits on the sink pad of `gain`, after the resampler.
/// Live: mixed with silence on the clock. Otherwise: as fast as it goes, timestamps left to the elements.
fn pipeline_description(live: bool, sink: &str) -> String {
    let out = format!("audio/x-raw,format=S16LE,rate={OUTPUT_RATE},channels=1");
    let (src, tail) = if live {
        (
            format!(
                "appsrc name=pcm64 format=time is-live=true min-latency={}",
                PLAYOUT_LATENCY.nseconds()
            ),
            format!(
                "mix. audiotestsrc wave=silence is-live=true samplesperbuffer=480 ! {out} ! mix. \
                 audiomixer name=mix ! {out} ! {sink}"
            ),
        )
    } else {
        ("appsrc name=pcm64 format=time".to_owned(), sink.to_owned())
    };
    format!(
        // No dither (WPods' SoftLimiter.ToPcm16 has none either): digital silence stays exactly 0.
        // ponytail: the float -> s16 audioconvert hard-clips where WPods' SoftLimiter bends samples above -3 dBFS; speech
        // with the gain peaks near -8..-14 dBFS, so add a soft limiter only if loud speech audibly clips.
        "appsrc name=aac format=time ! avdec_aac ! audioconvert ! audio/x-raw,format=F32LE,layout=interleaved,channels=1 \
         ! appsink name=decoded sync=false async=false \
         {src} caps=audio/x-raw,format=F32LE,layout=interleaved,rate={STREAM_RATE},channels=1 \
         ! audioresample ! audio/x-raw,format=F32LE,rate={OUTPUT_RATE},channels=1 ! volume name=gain volume={MAKE_UP_GAIN} \
         ! audioconvert dithering=none ! {out} ! {tail}"
    )
}

fn aac_caps() -> gst::Caps {
    gst::Caps::builder("audio/mpeg")
        .field("mpegversion", 4i32)
        .field("stream-format", "raw")
        .field("framed", true)
        .field("rate", ASC_RATE)
        .field("channels", 1i32)
        .field("codec_data", gst::Buffer::from_slice(ASC))
        .build()
}

/// The AUs of an AAP 0x58 audio packet as (timestamp, AU); None for anything else. A malformed record ends the
/// packet (MicPipeline.cs ProcessPacket).
fn audio_units(packet: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    if packet.len() < HEADER_LEN
        || packet[0] != 0x04
        || packet[2] != 0x04
        || packet[4] != 0x58
        || packet[6] != 0x01
        || packet[7] != 0x00
    {
        return None;
    }
    let mut units = Vec::new();
    let mut rest = &packet[HEADER_LEN..];
    while let Some((head, body)) = rest.split_first_chunk::<RECORD_HEADER_LEN>() {
        let len = usize::from(head[4]);
        if len == 0 || len > body.len() {
            break;
        }
        units.push((
            u32::from_le_bytes([head[0], head[1], head[2], head[3]]),
            &body[..len],
        ));
        rest = &body[len..];
    }
    Some(units)
}

/// Packets of an `aap-probe mic` dump: repeated `[u32 LE length][packet]`.
fn dump_packets(dump: &[u8]) -> Result<Vec<&[u8]>> {
    let mut packets = Vec::new();
    let mut rest = dump;
    while !rest.is_empty() {
        let (len, body) = rest
            .split_first_chunk::<4>()
            .context("dump truncated in a length")?;
        let len = u32::from_le_bytes(*len) as usize;
        if len > body.len() {
            bail!("dump truncated: packet of {len} bytes, {} left", body.len());
        }
        packets.push(&body[..len]);
        rest = &body[len..];
    }
    Ok(packets)
}

/// Next free spot on the live output timeline (running time), None until the first frame.
type Timeline = Arc<Mutex<Option<gst::ClockTime>>>;

/// Pushes 64 kHz mono f32 into `pcm64`. Live: stamped right after the previous frame, or now (+ the latency the
/// sink adds) on a DISCONT (new spurt) or when that spot is already due. Otherwise unstamped.
fn push_pcm(
    src: &gst_app::AppSrc,
    timeline: Option<&Timeline>,
    mut buffer: gst::Buffer,
) -> Result<gst::FlowSuccess, gst::FlowError> {
    let duration = gst::ClockTime::from_nseconds(
        buffer.size() as u64 / 4 * 1_000_000_000 / STREAM_RATE as u64,
    );
    let b = buffer.make_mut();
    b.set_dts(gst::ClockTime::NONE);
    b.set_pts(gst::ClockTime::NONE);
    b.set_duration(gst::ClockTime::NONE);
    if let Some(timeline) = timeline {
        let now = src.current_running_time().unwrap_or(gst::ClockTime::ZERO);
        let mut next = timeline.lock().map_err(|_| gst::FlowError::Error)?;
        // ponytail: resync only on spurts and lateness; a long unbroken spurt from a faster AirPods clock grows the
        // delay (~3 ms/min at 50 ppm). Trim it here if continuous speech ever drifts audibly.
        let pts = match *next {
            Some(pts)
                if !b.flags().contains(gst::BufferFlags::DISCONT)
                    && pts + PLAYOUT_LATENCY >= now =>
            {
                pts
            }
            _ => {
                b.set_flags(gst::BufferFlags::DISCONT);
                now
            }
        };
        b.set_pts(pts);
        b.set_duration(duration);
        *next = Some(pts + duration);
    }
    src.push_buffer(buffer)
}

/// In-place processor of 48 kHz mono f32 PCM (see `VirtualMic::set_processor`).
pub type Processor = Box<dyn FnMut(&mut [f32]) + Send>;
type ProcessorSlot = Arc<Mutex<Option<Processor>>>;

/// Streaming thread: runs the processor on one buffer in place. A processor that panics is dropped and the buffer
/// passes as it is (MicPipeline.cs RunStage).
fn run_processor(slot: &ProcessorSlot, buffer: &mut gst::Buffer) {
    let Ok(mut guard) = slot.lock() else {
        return;
    };
    let Some(process) = guard.as_mut() else {
        return;
    };
    let Ok(mut map) = buffer.make_mut().map_writable() else {
        return;
    };
    // SAFETY: every bit pattern is a valid f32, and align_to_mut only hands out the aligned middle.
    let (head, samples, tail) = unsafe { map.as_mut_slice().align_to_mut::<f32>() };
    if !head.is_empty() || !tail.is_empty() {
        return;
    }
    if catch_unwind(AssertUnwindSafe(|| process(samples))).is_err() {
        *guard = None;
    }
}

/// First error a pipeline posts; every bus message is dropped, so a long session queues nothing.
type ErrorSlot = Arc<Mutex<Option<String>>>;

fn watch_errors(pipeline: &gst::Pipeline) -> Result<ErrorSlot> {
    let error = ErrorSlot::default();
    let sticky = error.clone();
    pipeline
        .bus()
        .ok_or_else(|| anyhow!("pipeline has no bus"))?
        .set_sync_handler(move |_, msg| {
            if let gst::MessageView::Error(e) = msg.view()
                && let Ok(mut slot) = sticky.lock()
            {
                slot.get_or_insert_with(|| error_text(e));
            }
            gst::BusSyncReply::Drop
        });
    Ok(error)
}

fn failure(error: &ErrorSlot) -> Option<String> {
    error
        .lock()
        .map_or_else(|_| Some("error state poisoned".to_owned()), |e| e.clone())
}

struct Chain {
    pipeline: gst::Pipeline,
    aac: gst_app::AppSrc,
    pcm64: gst_app::AppSrc,
    timeline: Option<Timeline>,
    processor: ProcessorSlot,
}

impl Chain {
    fn new(live: bool, sink: &str) -> Result<Chain> {
        gst::init().context("GStreamer init")?;
        let pipeline = gst::parse::launch(&pipeline_description(live, sink))
            .context("building the mic pipeline (needs avdec_aac from gstreamer1-plugin-libav, and pipewiresink)")?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("mic pipeline is not a gst::Pipeline"))?;
        // The output drives the PipeWire graph, so the system clock paces it (pipewiresink's own clock follows it).
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let app_src = |name| {
            pipeline
                .by_name(name)
                .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
                .ok_or_else(|| anyhow!("mic pipeline has no appsrc {name}"))
        };
        let aac = app_src("aac")?;
        let pcm64 = app_src("pcm64")?;
        aac.set_caps(Some(&aac_caps()));
        let decoded = pipeline
            .by_name("decoded")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| anyhow!("mic pipeline has no appsink"))?;
        let timeline = live.then(Timeline::default);
        let to = pcm64.clone();
        let to_eos = pcm64.clone();
        let to_timeline = timeline.clone();
        decoded.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    // The decoder's 48 kHz timestamps are dropped; its DISCONT (a new spurt) is kept.
                    push_pcm(
                        &to,
                        to_timeline.as_ref(),
                        sample.buffer_owned().ok_or(gst::FlowError::Error)?,
                    )
                })
                .eos(move |_| {
                    let _ = to_eos.end_of_stream();
                })
                .build(),
        );
        let processor = ProcessorSlot::default();
        let slot = processor.clone();
        pipeline
            .by_name("gain")
            .and_then(|gain| gain.static_pad("sink"))
            .ok_or_else(|| anyhow!("mic pipeline has no gain"))?
            .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                if let Some(buffer) = info.buffer_mut() {
                    run_processor(&slot, buffer);
                }
                gst::PadProbeReturn::Ok
            })
            .ok_or_else(|| anyhow!("could not hook the mic processor"))?;
        Ok(Chain {
            pipeline,
            aac,
            pcm64,
            timeline,
            processor,
        })
    }

    /// Mono s16 at 64 kHz into the output chain, as decoded frames go.
    fn push_pcm(&self, samples: &[i16]) -> Result<()> {
        let bytes: Vec<u8> = samples
            .iter()
            .flat_map(|&s| (f32::from(s) / 32_768.0).to_le_bytes())
            .collect();
        push_pcm(
            &self.pcm64,
            self.timeline.as_ref(),
            gst::Buffer::from_slice(bytes),
        )
        .map_err(|e| anyhow!("mic output: {e:?}"))?;
        Ok(())
    }

    fn push_au(&self, au: &[u8], discont: bool) -> Result<()> {
        let mut buffer = gst::Buffer::from_slice(au.to_vec());
        if discont {
            buffer.make_mut().set_flags(gst::BufferFlags::DISCONT);
        }
        self.aac
            .push_buffer(buffer)
            .map_err(|e| anyhow!("mic decoder input: {e:?}"))?;
        Ok(())
    }
}

/// Tracks AU timestamps across packets: true when an AU starts a new talk spurt.
#[derive(Default)]
struct Spurts {
    next: Option<u32>,
}

impl Spurts {
    fn starts(&mut self, timestamp: u32) -> bool {
        let start = match self.next {
            None => true,
            // Lost AUs (a small gap) are not a new spurt; a long gap or a clock jump back is.
            Some(next) => !(0..SPURT_GAP_TICKS).contains(&(timestamp.wrapping_sub(next) as i32)),
        };
        self.next = Some(timestamp.wrapping_add(AU_TICKS));
        start
    }
}

fn error_text(e: &gst::message::Error) -> String {
    let src = e.src().map(|s| s.name().to_string()).unwrap_or_default();
    match e.debug() {
        Some(debug) => format!("{src}: {} ({debug})", e.error()),
        None => format!("{src}: {}", e.error()),
    }
}

/// PipeWire source `linpods-mic` (Audio/Source) fed with AirPods 0x58 packets. Drop removes the node.
pub struct VirtualMic {
    chain: Chain,
    spurts: Mutex<Spurts>,
    error: ErrorSlot,
    capture: Mutex<Option<capture::CaptureMonitor>>,
}

impl VirtualMic {
    /// Creates the node, e.g. `VirtualMic::new("AirPods Pro (stereo mic)")`.
    pub fn new(description: &str) -> Result<VirtualMic> {
        let chain = Chain::new(true, "pipewiresink name=out mode=provide")?;
        let out = chain
            .pipeline
            .by_name("out")
            .ok_or_else(|| anyhow!("mic pipeline has no pipewiresink"))?;
        out.set_property(
            "stream-properties",
            gst::Structure::builder("props")
                .field("media.class", "Audio/Source")
                .field("node.name", NODE_NAME)
                .field("node.description", description)
                .build(),
        );
        let error = watch_errors(&chain.pipeline)?;
        let mic = VirtualMic {
            chain,
            spurts: Mutex::default(),
            error,
            capture: Mutex::default(),
        };
        mic.chain
            .pipeline
            .set_state(gst::State::Playing)
            .context("starting the mic pipeline (is PipeWire running?)")?;
        mic.check()?;
        Ok(mic)
    }

    /// Decodes one AAP 0x58 packet, header included, as it arrived. Other packets are ignored.
    pub fn push_packet(&self, packet: &[u8]) -> Result<()> {
        self.check()?;
        let Some(units) = audio_units(packet) else {
            return Ok(());
        };
        let mut spurts = self
            .spurts
            .lock()
            .map_err(|_| anyhow!("mic state poisoned"))?;
        for (timestamp, au) in units {
            self.chain.push_au(au, spurts.starts(timestamp))?;
        }
        Ok(())
    }

    /// Mono s16 at 64 kHz straight into the output chain, as decoded frames go (tone test, no decoder): it gets the
    /// processor and the +12 dB gain too.
    pub fn push_pcm(&self, samples: &[i16]) -> Result<()> {
        self.check()?;
        self.chain.push_pcm(samples)
    }

    /// Runs `processor` in place on the decoded 48 kHz mono f32 PCM, before the gain (e.g. `linpods_dsp::Chain::process`);
    /// None removes it. It runs on GStreamer's streaming thread, one ~360-sample buffer at a time; the swap waits for
    /// the buffer in progress and the old processor is dropped here, off that thread. One that panics is dropped.
    pub fn set_processor(&self, processor: Option<Processor>) {
        let old = match self.chain.processor.lock() {
            Ok(mut slot) => std::mem::replace(&mut *slot, processor),
            Err(poisoned) => std::mem::replace(&mut *poisoned.into_inner(), processor),
        };
        drop(old);
    }

    /// Calls `on(true)` when the first app starts recording from linpods-mic (a PipeWire link from its ports appears)
    /// and `on(false)` when the last one stops; `on(true)` at once if one already records. Replaces the previous
    /// callback. `on` runs on a PipeWire thread and must not call `on_capture` itself.
    pub fn on_capture(&self, on: impl Fn(bool) + Send + Sync + 'static) -> Result<()> {
        let mut slot = self
            .capture
            .lock()
            .map_err(|_| anyhow!("capture state poisoned"))?;
        // The old monitor stops first, so two callbacks never overlap.
        *slot = None;
        *slot = Some(capture::CaptureMonitor::start(NODE_NAME, Box::new(on))?);
        Ok(())
    }

    fn check(&self) -> Result<()> {
        match failure(&self.error) {
            Some(e) => bail!("mic pipeline failed: {e}"),
            None => Ok(()),
        }
    }
}

impl Drop for VirtualMic {
    fn drop(&mut self) {
        // NULL disconnects the PipeWire stream, which removes the node; the capture monitor stops after it.
        let _ = self.chain.pipeline.set_state(gst::State::Null);
    }
}

/// Opens avdec_aac with the AirPods' AAC-ELD config: Ok when the decoder takes it.
pub fn check_decoder() -> Result<()> {
    gst::init().context("GStreamer init")?;
    if !decoder_takes(&aac_caps())? {
        bail!("avdec_aac rejected the AAC-ELD config");
    }
    Ok(())
}

fn decoder_takes(caps: &gst::Caps) -> Result<bool> {
    let decoder = gst::ElementFactory::make("avdec_aac")
        .build()
        .context("avdec_aac missing (gstreamer1-plugin-libav)")?;
    decoder
        .set_state(gst::State::Paused)
        .context("avdec_aac would not start")?;
    let pad = decoder
        .static_pad("sink")
        .ok_or_else(|| anyhow!("avdec_aac has no sink pad"))?;
    pad.send_event(gst::event::StreamStart::new("linpods-mic"));
    // The decoder opens on caps and answers whether it could.
    let opened = pad.send_event(gst::event::Caps::new(caps));
    let _ = decoder.set_state(gst::State::Null);
    Ok(opened)
}

/// Decodes an `aap-probe mic` dump into a 48 kHz mono s16 WAV. Returns (packets, AUs).
pub fn decode_dump(input: &Path, output: &Path) -> Result<(usize, usize)> {
    let dump = std::fs::read(input).with_context(|| format!("reading {}", input.display()))?;
    let packets = dump_packets(&dump)?;
    let location = output
        .to_str()
        .ok_or_else(|| anyhow!("output path is not UTF-8"))?;
    // async=false: the appsink holds the decoder's output until PLAYING, so this sink cannot preroll before it.
    let chain = Chain::new(false, "wavenc ! filesink name=file async=false")?;
    let file = chain
        .pipeline
        .by_name("file")
        .ok_or_else(|| anyhow!("mic pipeline has no filesink"))?;
    file.set_property("location", location);
    chain
        .pipeline
        .set_state(gst::State::Playing)
        .context("starting the decode pipeline")?;
    let mut spurts = Spurts::default();
    let mut aus = 0;
    let result = (|| {
        for packet in &packets {
            for (timestamp, au) in audio_units(packet).unwrap_or_default() {
                chain.push_au(au, spurts.starts(timestamp))?;
                aus += 1;
            }
        }
        chain
            .aac
            .end_of_stream()
            .map_err(|e| anyhow!("decoder EOS: {e:?}"))?;
        let bus = chain
            .pipeline
            .bus()
            .ok_or_else(|| anyhow!("mic pipeline has no bus"))?;
        let msg = bus
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .ok_or_else(|| anyhow!("decoding did not finish within 60 s"))?;
        match msg.view() {
            gst::MessageView::Error(e) => Err(anyhow!("decode pipeline failed: {}", error_text(e))),
            _ => Ok(()),
        }
    })();
    let _ = chain.pipeline.set_state(gst::State::Null);
    result.map(|()| (packets.len(), aus))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(records: &[(u32, &[u8])]) -> Vec<u8> {
        let mut p = vec![0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x01, 0x00];
        p.resize(HEADER_LEN, 0);
        for (ts, au) in records {
            p.extend_from_slice(&ts.to_le_bytes());
            p.push(au.len() as u8);
            p.extend_from_slice(au);
        }
        p
    }

    #[test]
    fn parses_0x58_records() {
        let p = packet(&[(1000, &[1, 2, 3]), (1180, &[4, 5])]);
        assert_eq!(
            audio_units(&p),
            Some(vec![(1000, &[1u8, 2, 3][..]), (1180, &[4u8, 5][..])])
        );
        // A record running past the end, or a zero-length one, ends the packet.
        let mut cut = p.clone();
        cut.pop();
        assert_eq!(audio_units(&cut), Some(vec![(1000, &[1u8, 2, 3][..])]));
        let mut zero = packet(&[(1, &[9])]);
        zero.extend_from_slice(&[0, 0, 0, 0, 0, 7]);
        assert_eq!(audio_units(&zero).map(|u| u.len()), Some(1));
        // A trailing partial record header is ignored.
        let mut tail = packet(&[(1, &[9])]);
        tail.extend_from_slice(&[1, 2]);
        assert_eq!(audio_units(&tail).map(|u| u.len()), Some(1));
    }

    #[test]
    fn rejects_other_packets() {
        assert_eq!(audio_units(&[]), None);
        assert_eq!(audio_units(&packet(&[])[..HEADER_LEN - 1]), None);
        assert_eq!(audio_units(&packet(&[])), Some(vec![]));
        let mut stop = packet(&[(1, &[1])]);
        stop[6] = 0x02; // 0x58 control, not audio
        assert_eq!(audio_units(&stop), None);
        let mut other = packet(&[(1, &[1])]);
        other[4] = 0x0E;
        assert_eq!(audio_units(&other), None);
    }

    #[test]
    fn asc_is_eld_48k_mono_480() {
        let bits: Vec<u32> = ASC
            .iter()
            .flat_map(|b| (0..8).rev().map(move |i| u32::from(b >> i & 1)))
            .collect();
        let field =
            |from: usize, len: usize| bits[from..from + len].iter().fold(0, |v, b| v << 1 | b);
        assert_eq!(field(0, 5), 31, "escape to extended object type");
        assert_eq!(32 + field(5, 6), 39, "ER AAC-ELD");
        assert_eq!(field(11, 4), 3, "48 kHz index");
        assert_eq!(field(15, 4), 1, "mono");
        assert_eq!(field(19, 1), 1, "frameLengthFlag: 480 samples");
        gst::init().expect("GStreamer init");
        let caps = aac_caps();
        let s = caps.structure(0).expect("caps structure");
        assert_eq!(s.get::<i32>("rate").ok(), Some(ASC_RATE));
        assert_eq!(
            s.get::<gst::Buffer>("codec_data")
                .ok()
                .and_then(|b| b.map_readable().ok().map(|m| m.to_vec())),
            Some(ASC.to_vec())
        );
    }

    #[test]
    fn frames_are_480_samples_at_64k() {
        // 480 samples at 64 kHz = 7.5 ms = one AU's 180 ticks at 24 kHz = 360 samples at 48 kHz.
        assert_eq!(480 * 24_000 / STREAM_RATE as u32, AU_TICKS);
        assert_eq!(480 * OUTPUT_RATE / STREAM_RATE, 360);
        assert!(pipeline_description(true, "fakesink").contains("rate=64000"));
        // The +12 dB sits after the resampler (where the processor runs), on the way out.
        let description = pipeline_description(false, "fakesink");
        assert!(
            description.find("audioresample").unwrap()
                < description.find("volume name=gain volume=4").unwrap()
        );
        let mut s = Spurts::default();
        assert!(s.starts(5000), "first AU");
        assert!(!s.starts(5180), "next AU");
        assert!(!s.starts(5180 + 3 * AU_TICKS), "3 lost AUs");
        assert!(
            s.starts(5180 + 4 * AU_TICKS + SPURT_GAP_TICKS as u32),
            "silence"
        );
        assert!(s.starts(10), "clock jump back");
        assert!(
            !s.starts(190u32.wrapping_add(0)),
            "continues after the jump"
        );
        let mut wrap = Spurts::default();
        wrap.starts(u32::MAX - 100);
        assert!(
            !wrap.starts((u32::MAX - 100).wrapping_add(AU_TICKS)),
            "timestamp wraparound"
        );
    }

    #[test]
    fn reads_dump_format() {
        let mut dump = Vec::new();
        for p in [&[1u8, 2, 3][..], &[], &[4]] {
            dump.extend_from_slice(&(p.len() as u32).to_le_bytes());
            dump.extend_from_slice(p);
        }
        assert_eq!(
            dump_packets(&dump).expect("dump"),
            vec![&[1u8, 2, 3][..], &[], &[4]]
        );
        assert!(dump_packets(&dump[..dump.len() - 1]).is_err());
        assert!(dump_packets(&[1, 0]).is_err());
        assert!(dump_packets(&[]).expect("empty dump").is_empty());
    }

    #[test]
    fn virtual_mic_is_send_sync() {
        fn check<T: Send + Sync>() {}
        check::<VirtualMic>();
        check::<mixer::Mixer>();
        check::<ducking::Ducker>();
        check::<KeepAlive>();
    }

    #[test]
    fn decodes_silent_aus_to_48k() {
        // Hand-made ER ELD AU (no element tag in ER syntax): global_gain 100, max_sfb 0, no TNS: 480 samples of silence.
        let au: &[u8] = &[0x64, 0x00];
        let mut dump = Vec::new();
        for k in 0..25u32 {
            let ts = 7000 + k * 4 * AU_TICKS;
            let p = packet(&[
                (ts, au),
                (ts + AU_TICKS, au),
                (ts + 2 * AU_TICKS, au),
                (ts + 3 * AU_TICKS, au),
            ]);
            dump.extend_from_slice(&(p.len() as u32).to_le_bytes());
            dump.extend_from_slice(&p);
        }
        let dir = std::env::temp_dir();
        let (input, output) = (
            dir.join("linpods-mic-test.bin"),
            dir.join("linpods-mic-test.wav"),
        );
        std::fs::write(&input, &dump).expect("write dump");
        let result = decode_dump(&input, &output);
        let wav = std::fs::read(&output);
        let _ = std::fs::remove_file(&input);
        let _ = std::fs::remove_file(&output);
        assert_eq!(result.expect("decode"), (25, 100));
        let wav = wav.expect("wav written");
        assert_eq!(
            u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]),
            OUTPUT_RATE as u32
        );
        // 100 AUs * 7.5 ms at 48 kHz = 36000 samples (the decoder and resampler may hold back a few).
        let samples = (wav.len() - 44) / 2;
        assert!((35_000..=36_000).contains(&samples), "{samples} samples");
    }

    /// 64 kHz s16 through the output chain (no PipeWire) with `processor`: the 48 kHz s16 that comes out, and whether
    /// the processor is still installed.
    fn through_output(processor: Processor, input: &[i16]) -> (Vec<i16>, bool) {
        let chain = Chain::new(false, "appsink name=out sync=false async=false").expect("chain");
        *chain.processor.lock().expect("slot") = Some(processor);
        let out = chain
            .pipeline
            .by_name("out")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .expect("appsink");
        chain
            .pipeline
            .set_state(gst::State::Playing)
            .expect("playing");
        chain.push_pcm(input).expect("push");
        chain.pcm64.end_of_stream().expect("eos");
        let mut samples = Vec::new();
        while let Some(sample) = out.try_pull_sample(gst::ClockTime::from_seconds(5)) {
            let map = sample
                .buffer()
                .expect("buffer")
                .map_readable()
                .expect("map");
            samples.extend(
                map.as_slice()
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| i16::from_le_bytes(b)),
            );
        }
        let _ = chain.pipeline.set_state(gst::State::Null);
        let installed = chain.processor.lock().expect("slot").is_some();
        (samples, installed)
    }

    #[test]
    fn processor_runs_before_the_gain() {
        // The processor writes 0.1 at 48 kHz; the +12 dB makes it 0.4 of full scale.
        let (out, installed) = through_output(Box::new(|frame| frame.fill(0.1)), &[0; 4800]);
        assert!(installed);
        assert!((3500..=3600).contains(&out.len()), "{} samples", out.len());
        assert!(
            out.iter().all(|s| (13_000..=13_200).contains(s)),
            "{:?}",
            &out[..8]
        );
    }

    #[test]
    fn panicking_processor_is_dropped() {
        let (out, installed) = through_output(Box::new(|_| panic!("model failed")), &[1000; 4800]);
        assert!(!installed);
        // The audio passes as it is, gain applied: 1000 * 4.
        assert!(
            out[out.len() / 2].abs_diff(4000) < 40,
            "{}",
            out[out.len() / 2]
        );
    }

    #[test]
    fn decoder_opens() {
        check_decoder().expect("avdec_aac takes the AAC-ELD config");
        // The check is not vacuous: a broken ASC (object type 95) is refused.
        let mut bad = aac_caps();
        bad.make_mut()
            .set("codec_data", gst::Buffer::from_slice([0xFFu8, 0xFF]));
        assert!(!decoder_takes(&bad).expect("decoder element"));
    }
}
