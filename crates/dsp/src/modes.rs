// Derived from WPods src/WPods/Audio/Modes/{DfnStage,ResidualFilterStage}.cs and DeepFilter.cs (GPL-3.0). DFN3 runs
// through the deep_filter crate (libDF v0.5.6, the source of WPods' deepfilter.dll) instead of its C API.

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};

use crate::dsp::{Stft, Window};
use crate::{FRAME, Stage};

/// DeepFilterNet 3 with the standard model: no attenuation limit, libDF post filter beta 0.02, libDF stage
/// thresholds. Measured delay 1440 samples (10 ms STFT + 2 frames lookahead).
pub(crate) struct Dfn {
    df: DfTract,
    output: Vec<f32>,
}

// Length of models/DeepFilterNet3_onnx.tar.gz at libDF v0.5.6: a truncated file would make libDF fail deep inside.
const DFN_MODEL_LENGTH: u64 = 7_983_136;

impl Dfn {
    pub const LATENCY: usize = 1440;

    pub fn new(path: &Path) -> Result<Self> {
        let length = std::fs::metadata(path).map_err(|e| anyhow!("DeepFilterNet model {}: {e}", path.display()))?.len();
        if length != DFN_MODEL_LENGTH {
            bail!("DeepFilterNet model is {length} bytes, expected {DFN_MODEL_LENGTH}: {}", path.display());
        }
        // >= 100 dB = no limit in libDF (full suppression).
        let params = RuntimeParams::default_with_ch(1).with_atten_lim(100.0).with_post_filter(0.02);
        let df = DfTract::new(DfParams::new(path.to_path_buf())?, &params)?;
        if df.hop_size != FRAME {
            bail!("DeepFilterNet hop size {}, expected {FRAME}", df.hop_size);
        }
        Ok(Self { df, output: vec![0.0; FRAME] })
    }
}

// SAFETY: DfTract is !Send only because tract's run states hold Rc<Tensor> values and boxed op states. Dfn owns its
// DfTract exclusively and only calls process on it, so no Rc clone or state ever escapes it: moving the whole
// self-contained value to another thread cannot race on a reference count. Dfn is never shared (no Sync).
unsafe impl Send for Dfn {}

impl Stage for Dfn {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        let input = ArrayView2::from_shape((1, FRAME), &*frame)?;
        let output = ArrayViewMut2::from_shape((1, FRAME), &mut self.output[..])?;
        self.df.process(input, output)?;
        frame.copy_from_slice(&self.output);
        Ok(())
    }
}

const FFT: usize = 960;
const POWER_SMOOTHING: f32 = 0.8;
const NOISE_RISE_PER_HOP: f32 = 1.0116; // 10^(5 dB/s * 0.01 s / 10)
const POWER_FLOOR: f32 = 1e-12;
const SILENCE: f32 = 1e-6; // about -120 dBFS
const OVERSUBTRACTION: f32 = 2.0;
const GAIN_SMOOTHING: f32 = 0.7;
const FLOOR: f32 = 0.1; // -20 dB

/// Residual spectral post-filter (Wiener-type) for noise a model lets through while speech is present. Wraps the
/// model: the noise power is tracked on the NOISY input (delayed by the model latency), the per-bin gain
/// G = max(1 - a N / |Y|^2, floor) is smoothed over time and applied to the model output. Without a model it is a
/// plain Wiener-type suppressor. STFT 960 / 480 sqrt-Hann, adds 480 samples to the model latency.
/// Noise tracking: power smoothed over about 45 ms, continuous minimum rising at most 5 dB/s.
pub(crate) struct ResidualFilter {
    model: Option<Box<dyn Stage>>,
    output: Stft,
    reference: Stft,
    delay: Vec<f32>,
    output_spectrum: Vec<f32>,
    reference_spectrum: Vec<f32>,
    power: Vec<f32>,
    noise: Vec<f32>,
    gain: Vec<f32>,
    started: bool,
}

impl ResidualFilter {
    /// `model_latency`: input-to-output delay of `model` in samples.
    pub fn new(model: Option<Box<dyn Stage>>, model_latency: usize) -> Self {
        let output = Stft::new(FFT, FRAME, Window::SqrtHann, 0);
        let bins = output.bins();
        Self {
            model,
            output,
            reference: Stft::new(FFT, FRAME, Window::SqrtHann, 0),
            delay: vec![0.0; model_latency + FRAME],
            output_spectrum: vec![0.0; 2 * bins],
            reference_spectrum: vec![0.0; 2 * bins],
            power: vec![0.0; bins],
            noise: vec![0.0; bins],
            gain: vec![1.0; bins],
            started: false,
        }
    }

    fn update_gains(&mut self) {
        for k in 0..self.gain.len() {
            let (re, im) = (self.reference_spectrum[2 * k], self.reference_spectrum[2 * k + 1]);
            let p = re * re + im * im + POWER_FLOOR;
            let power = if self.started { POWER_SMOOTHING * self.power[k] + (1.0 - POWER_SMOOTHING) * p } else { p };
            self.power[k] = power;
            self.noise[k] = if self.started { power.min(self.noise[k] * NOISE_RISE_PER_HOP) } else { power };
            let gain = (1.0 - OVERSUBTRACTION * self.noise[k] / p).max(FLOOR);
            self.gain[k] = GAIN_SMOOTHING * self.gain[k] + (1.0 - GAIN_SMOOTHING) * gain;
        }
        self.started = true;
    }
}

impl Stage for ResidualFilter {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        // Digital silence (stream start, delay line still empty) would pin the minimum tracker at zero: such frames
        // keep the previous estimate and gains.
        let track;
        if let Some(model) = self.model.as_mut() {
            // Delay line: after the shift, delay[..FRAME] is the input from model_latency samples ago.
            let d = self.delay.len() - FRAME;
            self.delay.copy_within(FRAME.., 0);
            self.delay[d..].copy_from_slice(frame);
            let reference = &self.delay[..FRAME];
            track = reference.iter().any(|x| x.abs() > SILENCE);
            self.reference.analyze(reference, &mut self.reference_spectrum);
            model.process(frame)?;
            self.output.analyze(frame, &mut self.output_spectrum);
        } else {
            track = frame.iter().any(|x| x.abs() > SILENCE);
            self.output.analyze(frame, &mut self.output_spectrum);
            self.reference_spectrum.copy_from_slice(&self.output_spectrum);
        }
        if track {
            self.update_gains();
        }
        for (pair, g) in self.output_spectrum.as_chunks_mut::<2>().0.iter_mut().zip(&self.gain) {
            pair[0] *= g;
            pair[1] *= g;
        }
        self.output.synthesize(&self.output_spectrum, frame);
        Ok(())
    }
}
