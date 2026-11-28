//! Mic noise reduction and voice enhancement of linpods, derived from WPods (GPL-3.0) src/WPods/Audio
//! (MicCatalog.cs, MicChain.cs, MicPipeline.cs). No audio I/O: [`Chain::process`] takes 48 kHz mono f32 PCM in place.

mod dsp;
mod enhance;
mod modes;
mod onnx;

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};

pub use enhance::soft_limit;

/// Samples per 10 ms frame at 48 kHz: every stage works on whole frames.
pub(crate) const FRAME: usize = 480;

/// WPods' fixed make-up gain (MicPipeline.cs MakeUpGain, +12 dB), applied by the caller after [`Chain::process`].
pub const MAKE_UP_GAIN: f32 = 4.0;

pub(crate) const NSNET2_FILE: &str = "nsnet2-20ms-48k-baseline.onnx";
const DFN_FILE: &str = "DeepFilterNet3_onnx.tar.gz";

/// One processing step on 480-sample frames, in place.
pub(crate) trait Stage: Send {
    fn process(&mut self, frame: &mut [f32]) -> Result<()>;
}

/// Model compute class from MMAC/s: <500, 500-2500, 2500-10000, >10000 (DSP-only stages are light).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Light,
    Medium,
    Heavy,
    VeryHeavy,
}

/// One entry of a mic picker (WPods MicOption). `mmacs` 0 for DSP-only stages; `latency_ms` the added delay.
#[derive(Debug, Clone, PartialEq)]
pub struct MicOption {
    pub id: String,
    pub name: String,
    pub weight: Weight,
    pub threads: u32,
    pub mmacs: f32,
    pub latency_ms: f32,
}

/// The models of each mic mode and the voice enhancements, in picker order.
#[derive(Debug, Clone, PartialEq)]
pub struct Catalog {
    pub standard: Vec<MicOption>,
    pub voice_isolation: Vec<MicOption>,
    pub wide_spectrum: Vec<MicOption>,
    pub enhancement: Vec<MicOption>,
}

/// Mic mode, for [`default_model`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Standard,
    VoiceIsolation,
    WideSpectrum,
}

/// The model a mode uses until the user picks another (WPods MicCatalog.DefaultModel).
pub fn default_model(mode: Mode) -> &'static str {
    match mode {
        Mode::Standard => "gtcrn-vd",
        Mode::VoiceIsolation => "dpdfnet8",
        Mode::WideSpectrum => "webrtc-ns",
    }
}

struct Entry {
    id: &'static str,
    name: &'static str,
    weight: Weight,
    threads: u32,
    mmacs: f32,
    latency_ms: f32,
    /// Model file in the models folder; None when nothing has to be downloaded.
    file: Option<&'static str>,
}

const fn e(id: &'static str, name: &'static str, weight: Weight, threads: u32, mmacs: f32, latency_ms: f32, file: Option<&'static str>) -> Entry {
    Entry { id, name, weight, threads, mmacs, latency_ms, file }
}

use Weight::{Heavy, Light, Medium, VeryHeavy};

// WPods MicCatalog.cs, same order, ids, names, weights, threads, MMAC/s and delays.
const STANDARD: &[Entry] = &[
    e("gtcrn-vd", "GTCRN-vd 16k + HB gain", Light, 1, 55.0, 35.6, Some("fevd_gtcrn_spec.onnx")),
    e("gtcrn-hbpass", "GTCRN 16k + HB passthrough", Light, 1, 62.0, 35.6, Some("gtcrn_simple.onnx")),
];

const VOICE_ISOLATION: &[Entry] = &[
    e("dpdfnet8-t4", "DPDFNet-8 48k, 4 threads", Heavy, 4, 8224.0, 50.0, Some("dpdfnet8_48khz_hr.onnx")),
    e("dpdfnet8", "DPDFNet-8 48k", Heavy, 1, 8224.0, 50.0, Some("dpdfnet8_48khz_hr.onnx")),
    e("dpdfnet2", "DPDFNet-2 48k", Heavy, 1, 2689.0, 50.0, Some("dpdfnet2_48khz_hr.onnx")),
    e("nsnet2", "NSNet2 48k", Medium, 1, 592.0, 19.3, Some(NSNET2_FILE)),
    e("fastenhancer-l", "FastEnhancer-L 48k", VeryHeavy, 1, 37549.0, 20.5, Some("fastenhancer48k_l.onnx")),
    e("fastenhancer-m", "FastEnhancer-M 48k", Heavy, 1, 9628.0, 18.0, Some("fastenhancer48k_m.onnx")),
    e("fastenhancer-s", "FastEnhancer-S 48k", Medium, 1, 2302.0, 20.7, Some("fastenhancer48k_s.onnx")),
    e("fastenhancer-b", "FastEnhancer-B 48k", Medium, 1, 1016.0, 20.7, Some("fastenhancer48k_b.onnx")),
    e("fastenhancer-t", "FastEnhancer-T 48k", Light, 1, 289.0, 20.7, Some("fastenhancer48k_t.onnx")),
    e("dfn3-residual", "DFN3 + residual filter", Light, 1, 359.0, 40.0, Some(DFN_FILE)),
];

const WIDE_SPECTRUM: &[Entry] = &[
    e("webrtc-ns", "WebRTC HPF + NS very high", Light, 1, 0.0, 7.0, None),
    e("wiener", "Residual filter (Wiener)", Light, 1, 0.0, 10.0, None),
    e("raw", "Raw", Light, 1, 0.0, 0.0, None),
];

const ENHANCEMENTS: &[Entry] = &[
    e("appleInspired", "Apple-inspired", Light, 1, 0.0, 0.0, None),
    e("clearAuto", "Clear voice, auto level", Light, 1, 0.0, 0.0, None),
    e("clearFull", "Clear voice, full-range level", Light, 1, 0.0, 0.0, None),
];

/// `$XDG_DATA_HOME/linpods/models` (`~/.local/share/linpods/models`, filled by scripts/fetch-models.sh) when it holds
/// any file, else the models shipped with the package (`<prefix>/lib/linpods/models` next to `<prefix>/bin/linpods`,
/// also inside an AppImage), else the user directory.
pub fn default_models_dir() -> PathBuf {
    let user = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"))
        .join("linpods/models");
    let has_files = |dir: &Path| std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some());
    if has_files(&user) {
        return user;
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("lib/linpods/models")))
        .filter(|dir| has_files(dir))
        .unwrap_or(user)
}

/// The catalog with only the options whose model file exists in `models_dir`.
pub fn catalog(models_dir: &Path) -> Catalog {
    let list = |entries: &[Entry]| -> Vec<MicOption> {
        entries
            .iter()
            .filter(|e| e.file.is_none_or(|f| models_dir.join(f).is_file()))
            .map(|e| MicOption {
                id: e.id.into(),
                name: e.name.into(),
                weight: e.weight,
                threads: e.threads,
                mmacs: e.mmacs,
                latency_ms: e.latency_ms,
            })
            .collect()
    };
    Catalog {
        standard: list(STANDARD),
        voice_isolation: list(VOICE_ISOLATION),
        wide_spectrum: list(WIDE_SPECTRUM),
        enhancement: list(ENHANCEMENTS),
    }
}

fn find(id: &str) -> Option<&'static Entry> {
    STANDARD.iter().chain(VOICE_ISOLATION).chain(WIDE_SPECTRUM).find(|e| e.id == id)
}

/// Creates the model stage of `id`; None for "raw".
fn model_stage(dir: &Path, entry: &Entry) -> Result<Option<Box<dyn Stage>>> {
    use onnx::{DpdfNet, FastEnhancer, HighBand, NsNet2, Spectrum16k};
    let path = entry.file.map(|f| dir.join(f)).unwrap_or_default();
    Ok(Some(match entry.id {
        "gtcrn-vd" => Box::new(Spectrum16k::new(&path, HighBand::GainTransfer)?),
        "gtcrn-hbpass" => Box::new(Spectrum16k::new(&path, HighBand::Pass)?),
        "dpdfnet8-t4" | "dpdfnet8" | "dpdfnet2" => Box::new(DpdfNet::new(&path, entry.threads as usize)?),
        "nsnet2" => Box::new(NsNet2::new(&path)?),
        "dfn3-residual" => Box::new(modes::ResidualFilter::new(Some(Box::new(modes::Dfn::new(&path)?)), modes::Dfn::LATENCY)),
        "webrtc-ns" => Box::new(enhance::WebRtc::noise_suppressor()?),
        "wiener" => Box::new(modes::ResidualFilter::new(None, 0)),
        "raw" => return Ok(None),
        _ => Box::new(FastEnhancer::new(&path)?),
    }))
}

/// The mic processing of WPods' MicPipeline for one model and an optional voice enhancement: model, x4 make-up gain,
/// enhancement, soft limiter, then the x4 undone, so the caller's own [`MAKE_UP_GAIN`] after `process` yields WPods'
/// output exactly (soft-limited below full scale, nothing for the float -> s16 conversion to clip).
/// Frames of any length: whole 480-sample frames are processed; lengths that are multiples of 480 add no delay, the
/// first other length adds 479 samples once (counted in `latency_ms`); without any stage nothing is delayed. A stage
/// that fails at run time (error or non-finite output) is dropped and the audio passes through without it, as in WPods.
pub struct Chain {
    model: Option<Box<dyn Stage>>,
    enhancement: Option<Box<dyn Stage>>,
    model_latency_ms: f32,
    input: Vec<f32>,
    output: Vec<f32>,
    reblock_latency: usize,
}

impl Chain {
    /// `model` an id of any mode's list ("raw" = no model), `enhancement` an id of the enhancement list.
    pub fn new(models_dir: &Path, model: &str, enhancement: Option<&str>) -> Result<Chain> {
        let entry = find(model).ok_or_else(|| anyhow!("unknown mic model {model}"))?;
        Ok(Chain {
            model: model_stage(models_dir, entry)?,
            enhancement: enhancement.map(enhance::enhancement).transpose()?,
            model_latency_ms: entry.latency_ms,
            input: Vec::with_capacity(4 * FRAME),
            output: Vec::with_capacity(4 * FRAME),
            reblock_latency: 0,
        })
    }

    /// 48 kHz mono, any length, in place; the output lags the input by `latency_ms`.
    pub fn process(&mut self, frame: &mut [f32]) {
        if self.model.is_none() && self.enhancement.is_none() && self.input.is_empty() && self.output.is_empty() {
            // No stage: as WPods, everything at once, no framing delay.
            frame.iter_mut().for_each(|x| *x = if x.is_finite() { soft_limit(*x * MAKE_UP_GAIN) / MAKE_UP_GAIN } else { 0.0 });
            return;
        }
        self.input.extend_from_slice(frame);
        let whole = self.input.len() / FRAME * FRAME;
        for block in self.input[..whole].as_chunks_mut::<FRAME>().0.iter_mut() {
            for x in block.iter_mut() {
                // NaN or inf from the decoder would poison every recurrent state downstream.
                if !x.is_finite() {
                    *x = 0.0;
                }
            }
            run(&mut self.model, block);
            block.iter_mut().for_each(|x| *x *= MAKE_UP_GAIN);
            run(&mut self.enhancement, block);
            block.iter_mut().for_each(|x| *x = soft_limit(*x) / MAKE_UP_GAIN);
        }
        self.output.extend_from_slice(&self.input[..whole]);
        self.input.drain(..whole);
        if self.output.len() < frame.len() {
            // A length that is not a multiple of 480: a delay of 479 samples keeps a full output ready whatever the
            // lengths that follow, so this happens once.
            let add = FRAME - 1 - self.reblock_latency;
            self.output.splice(0..0, std::iter::repeat_n(0.0, add));
            self.reblock_latency = FRAME - 1;
        }
        frame.copy_from_slice(&self.output[..frame.len()]);
        self.output.drain(..frame.len());
    }

    /// Delay from input to output in ms.
    pub fn latency_ms(&self) -> f32 {
        let model = if self.model.is_some() { self.model_latency_ms } else { 0.0 };
        model + self.reblock_latency as f32 / 48.0
    }
}

fn run(stage: &mut Option<Box<dyn Stage>>, frame: &mut [f32]) {
    if let Some(s) = stage.as_mut() {
        let backup: [f32; FRAME] = frame.try_into().expect("whole frame");
        if let Err(e) = s.process(frame) {
            eprintln!("linpods-dsp: stage dropped: {e:#}");
            frame.copy_from_slice(&backup);
            *stage = None;
        } else if frame.iter().any(|x| !x.is_finite()) {
            eprintln!("linpods-dsp: stage dropped: non-finite output");
            frame.copy_from_slice(&backup);
            *stage = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const _: () = {
        const fn send<T: Send>() {}
        send::<Chain>();
    };

    #[test]
    fn catalog_matches_wpods_and_filters_missing_files() {
        let empty = catalog(Path::new("/nonexistent"));
        assert!(empty.standard.is_empty() && empty.voice_isolation.is_empty());
        let ids = |l: &[MicOption]| l.iter().map(|o| o.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&empty.wide_spectrum), ["webrtc-ns", "wiener", "raw"]);
        assert_eq!(ids(&empty.enhancement), ["appleInspired", "clearAuto", "clearFull"]);
        assert_eq!(STANDARD.len() + VOICE_ISOLATION.len(), 12);
        let dpdf8 = &VOICE_ISOLATION[0];
        assert_eq!((dpdf8.id, dpdf8.threads, dpdf8.mmacs, dpdf8.latency_ms), ("dpdfnet8-t4", 4, 8224.0, 50.0));
        // Default models exist in their lists.
        assert!(STANDARD.iter().any(|e| e.id == default_model(Mode::Standard)));
        assert!(VOICE_ISOLATION.iter().any(|e| e.id == default_model(Mode::VoiceIsolation)));
        assert!(WIDE_SPECTRUM.iter().any(|e| e.id == default_model(Mode::WideSpectrum)));
        // Weight follows MMAC/s.
        for e in STANDARD.iter().chain(VOICE_ISOLATION) {
            let w = match e.mmacs {
                m if m < 500.0 => Light,
                m if m <= 2500.0 => Medium,
                m if m <= 10000.0 => Heavy,
                _ => VeryHeavy,
            };
            assert_eq!(w, e.weight, "{}", e.id);
        }
    }

    #[test]
    fn catalog_lists_downloaded_models() {
        let dir = default_models_dir();
        if !dir.join(DFN_FILE).exists() {
            eprintln!("skipped: models not fetched");
            return;
        }
        let c = catalog(&dir);
        assert_eq!(c.standard.len(), 2);
        assert_eq!(c.voice_isolation.len(), 10);
    }

    #[test]
    fn chain_takes_any_frame_length() {
        let mut chain = Chain::new(Path::new("/nonexistent"), "raw", None).unwrap();
        let input: Vec<f32> = (0..4800).map(|i| 0.1 * (i as f32 * 0.01).sin()).collect();
        let mut out = Vec::new();
        for piece in input.chunks(333) {
            let mut buf = piece.to_vec();
            chain.process(&mut buf);
            out.extend(buf);
        }
        assert_eq!(chain.latency_ms(), 0.0);
        for (a, b) in input.iter().zip(&out) {
            assert!((a - b).abs() < 1e-6);
        }
        // With a stage, multiples of 480 add no delay, other lengths 479 samples.
        let mut chain = Chain::new(Path::new("/nonexistent"), "raw", Some("clearAuto")).unwrap();
        let mut buf = vec![0.01f32; 960];
        chain.process(&mut buf);
        assert_eq!(chain.latency_ms(), 0.0);
        assert!(buf[0] != 0.0);
        let mut odd = vec![0.01f32; 100];
        chain.process(&mut odd);
        assert_eq!((chain.latency_ms() * 48.0).round() as usize, FRAME - 1);
        assert!(odd.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn loud_input_never_reaches_full_scale_after_gain() {
        let mut chain = Chain::new(Path::new("/nonexistent"), "raw", Some("appleInspired")).unwrap();
        let mut buf: Vec<f32> = (0..9600).map(|i| if i % 2 == 0 { 0.9 } else { -0.9 }).collect();
        buf[100] = f32::NAN;
        chain.process(&mut buf);
        assert!(buf.iter().all(|x| x.is_finite() && (x * MAKE_UP_GAIN).abs() <= 1.0));
    }

    /// Every downloaded model of every mode loads and runs on tone + noise with finite output, without being dropped.
    #[test]
    fn every_available_model_runs() {
        let dir = default_models_dir();
        let c = catalog(&dir);
        let mut seed = 5u32;
        let input: Vec<f32> = (0..FRAME * 50)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                0.05 * (i as f32 * 0.03).sin() + ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.01
            })
            .collect();
        for o in c.standard.iter().chain(&c.voice_isolation).chain(&c.wide_spectrum) {
            let mut chain = Chain::new(&dir, &o.id, None).unwrap();
            let mut x = input.clone();
            x.chunks_mut(FRAME).for_each(|f| chain.process(f));
            assert!(chain.model.is_some() || o.id == "raw", "{} dropped at run time", o.id);
            assert!(x.iter().all(|v| v.is_finite()), "{}", o.id);
        }
    }

    #[test]
    fn unknown_ids_fail() {
        assert!(Chain::new(Path::new("/nonexistent"), "nope", None).is_err());
        assert!(Chain::new(Path::new("/nonexistent"), "raw", Some("nope")).is_err());
        assert!(Chain::new(Path::new("/nonexistent"), "dpdfnet8", None).is_err());
    }

    #[test]
    fn wiener_reduces_stationary_noise() {
        let mut chain = Chain::new(Path::new("/nonexistent"), "wiener", None).unwrap();
        let mut seed = 3u32;
        let mut noise: Vec<f32> = (0..FRAME * 300)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.02
            })
            .collect();
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let before = rms(&noise[FRAME * 200..]);
        chain.process(&mut noise);
        assert!(20.0 * (before / rms(&noise[FRAME * 200..])).log10() > 10.0);
    }
}
