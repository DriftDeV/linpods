// Derived from WPods src/WPods/Audio/Onnx/*.cs and native/export/export_nsnet2.py (GPL-3.0). ONNX Runtime through
// the ort crate instead of WPods' hand-written C API bindings; the NSNet2 streaming graph surgery runs in Rust at load.

use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow, bail};
use ort::environment::Environment;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::{Session, SessionInputValue};
use ort::value::{Tensor, ValueType};

use crate::dsp::{Biquad, Downsampler, FACTOR, FrameFifo, Stft, Upsampler, Window, delay, delay_in_place};
use crate::{FRAME, Stage};

static ENV: OnceLock<Environment> = OnceLock::new();

fn environment() -> Result<&'static Environment> {
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let env = ort::init().with_name("linpods").build().map_err(|e| anyhow!("ONNX Runtime: {e}"))?;
    Ok(ENV.get_or_init(|| env))
}

/// One ONNX Runtime session (CPU) of a streaming model whose tensors are all float with static shapes (a dynamic
/// dimension counts as 1). Tensor 0 is the signal; inputs 1..n are recurrent states that the next `run` takes from
/// outputs 1..n (same index, same size). States start at zero; `state` exposes them for other initial values.
pub(crate) struct OnnxModel {
    session: Session,
    inputs: Vec<Tensor<f32>>,
    output: Vec<f32>,
}

impl OnnxModel {
    pub fn open(path: &Path, threads: usize) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("ONNX model {}", path.display()))?;
        Self::from_bytes(&bytes, threads).with_context(|| format!("ONNX model {}", path.display()))
    }

    pub fn from_bytes(bytes: &[u8], threads: usize) -> Result<Self> {
        let err = |e: ort::Error<_>| anyhow!("ONNX Runtime: {e}");
        let session = Session::builder(environment()?)?
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(err)?
            .with_intra_threads(threads)
            .map_err(err)?
            .with_inter_threads(1)
            .map_err(err)?
            // Worker threads sleep between the 10 ms frames instead of spinning on a core.
            .with_config_entry("session.intra_op.allow_spinning", "0")
            .map_err(err)?
            // Some models run several times slower on subnormal floats.
            .with_flush_to_zero()
            .map_err(err)?
            .commit_from_memory(bytes)?;
        let shape = |t: &ValueType| -> Result<Vec<i64>> {
            match t {
                ValueType::Tensor { ty: ort::value::TensorElementType::Float32, shape, .. } => {
                    Ok(shape.iter().map(|&d| d.max(1)).collect())
                }
                other => bail!("tensor is not float: {other:?}"),
            }
        };
        let inputs = session
            .inputs()
            .iter()
            .map(|i| {
                let s = shape(i.dtype())?;
                let len = s.iter().product::<i64>() as usize;
                Ok(Tensor::from_array((s, vec![0f32; len]))?)
            })
            .collect::<Result<Vec<_>>>()?;
        let outputs = session.outputs().iter().map(|o| shape(o.dtype())).collect::<Result<Vec<_>>>()?;
        if inputs.len() != outputs.len() {
            bail!("{} inputs but {} outputs", inputs.len(), outputs.len());
        }
        for (i, (input, output)) in inputs.iter().zip(&outputs).enumerate().skip(1) {
            if input.shape().iter().product::<i64>() != output.iter().product::<i64>() {
                bail!("state {i} input and output sizes differ");
            }
        }
        let output = vec![0.0; outputs[0].iter().product::<i64>() as usize];
        Ok(Self { session, inputs, output })
    }

    /// Input tensor 0 (the signal); fill it before `run`.
    pub fn input(&mut self) -> &mut [f32] {
        self.state(0)
    }

    pub fn input_len(&self) -> usize {
        self.inputs[0].shape().iter().product::<i64>() as usize
    }

    /// Output tensor 0 after `run`.
    pub fn output(&self) -> &[f32] {
        &self.output
    }

    pub fn state(&mut self, index: usize) -> &mut [f32] {
        self.inputs[index].extract_tensor_mut().1
    }

    pub fn metadata(&self, key: &str) -> Result<Option<String>> {
        Ok(self.session.metadata()?.custom(key))
    }

    /// Runs the model once and makes the state outputs the next run's state inputs.
    pub fn run(&mut self) -> Result<()> {
        let values: Vec<SessionInputValue<'_>> = self.inputs.iter().map(SessionInputValue::from).collect();
        let outputs = self.session.run(values.as_slice())?;
        drop(values);
        self.output.copy_from_slice(outputs[0].try_extract_tensor::<f32>()?.1);
        for (i, input) in self.inputs.iter_mut().enumerate().skip(1) {
            input.extract_tensor_mut().1.copy_from_slice(outputs[i].try_extract_tensor::<f32>()?.1);
        }
        Ok(())
    }
}

/// What a 16 kHz model stage does with the 8-24 kHz band it cannot see.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum HighBand {
    /// Scaled by the model's own gain in the 4-8 kHz band (enhanced / noisy energy, per 10 ms frame).
    GainTransfer,
    /// Passed through unchanged (delayed to stay aligned).
    Pass,
}

const BLOCK: usize = FRAME / FACTOR;
const ROUND_TRIP: usize = Downsampler::LATENCY * FACTOR + Upsampler::LATENCY;

/// Runs a 16 kHz model on the low band of the 48 kHz stream. `split` turns a 480-sample frame into 160 samples at
/// 16 kHz and keeps the rest (input minus the 16 kHz round trip, so low + high = input); `merge` upsamples the model
/// output and adds the high band, delayed to match. Total delay = 270 + 3 x model latency at 48 kHz.
struct BandSplit16k {
    mode: HighBand,
    down: Downsampler,
    up_enhanced: Upsampler,
    up_noisy: Upsampler,
    noisy_band: Biquad,
    enhanced_band: Biquad,
    input_delay: Vec<f32>,
    high_delay: Vec<f32>,
    noisy_delay: Vec<f32>,
    high: Vec<f32>,
    low_up: Vec<f32>,
    scratch: Vec<f32>,
    gain: f32,
    noisy_energy: f32,
}

impl BandSplit16k {
    /// `model_latency` in 16 kHz samples.
    fn new(model_latency: usize, mode: HighBand) -> Self {
        Self {
            mode,
            down: Downsampler::new(),
            up_enhanced: Upsampler::new(),
            up_noisy: Upsampler::new(),
            noisy_band: Biquad::high_pass(16000.0, 4000.0, 0.707),
            enhanced_band: Biquad::high_pass(16000.0, 4000.0, 0.707),
            input_delay: vec![0.0; ROUND_TRIP + FRAME],
            high_delay: vec![0.0; FACTOR * model_latency + FRAME],
            noisy_delay: vec![0.0; model_latency + BLOCK],
            high: vec![0.0; FRAME],
            low_up: vec![0.0; FRAME],
            scratch: vec![0.0; BLOCK],
            gain: 1.0,
            noisy_energy: 0.0,
        }
    }

    fn split(&mut self, frame: &[f32], low: &mut [f32]) {
        self.down.process(frame, low);
        self.up_noisy.process(low, &mut self.low_up);
        delay(&mut self.input_delay, frame, &mut self.high);
        for (h, l) in self.high.iter_mut().zip(&self.low_up) {
            *h -= l;
        }
        delay_in_place(&mut self.high_delay, &mut self.high);
        if self.mode == HighBand::GainTransfer {
            delay(&mut self.noisy_delay, low, &mut self.scratch);
            self.noisy_band.process(&mut self.scratch);
            self.noisy_energy = self.scratch.iter().map(|v| v * v).sum();
        }
    }

    fn merge(&mut self, enhanced: &[f32], frame: &mut [f32]) {
        self.up_enhanced.process(enhanced, frame);
        let mut target = 1.0;
        if self.mode == HighBand::GainTransfer {
            self.scratch.copy_from_slice(enhanced);
            self.enhanced_band.process(&mut self.scratch);
            let e: f32 = self.scratch.iter().map(|v| v * v).sum();
            target = ((e + 1e-10) / (self.noisy_energy + 1e-10)).sqrt().min(1.0);
        }
        // Linear gain ramp across the frame avoids steps between frames.
        let step = (target - self.gain) / FRAME as f32;
        for (f, h) in frame.iter_mut().zip(&self.high) {
            self.gain += step;
            *f += self.gain * h;
        }
        self.gain = target;
    }
}

/// 16 kHz spectrum-to-spectrum streaming models (GTCRN, MIT; the GTCRN-vd spec2spec export of FastEnhancer onnx-vd,
/// MIT), sqrt-Hann 512 / 256, run on the low band through [`BandSplit16k`]. Delay at 16 kHz: 256 + FIFO 224 = 480.
pub(crate) struct Spectrum16k {
    model: OnnxModel,
    stft: Stft,
    fifo: FrameFifo,
    split: BandSplit16k,
    low: Vec<f32>,
    block: Vec<f32>,
}

impl Spectrum16k {
    pub fn new(path: &Path, high_band: HighBand) -> Result<Self> {
        let stft = Stft::new(512, 256, Window::SqrtHann, 0);
        let fifo = FrameFifo::new(BLOCK, 256);
        let model = OnnxModel::open(path, 1)?;
        if model.input_len() != 2 * stft.bins() || model.output().len() != 2 * stft.bins() {
            bail!("{}: spectrum tensors are not {} bins", path.display(), stft.bins());
        }
        let split = BandSplit16k::new(stft.latency() + fifo.latency(), high_band);
        Ok(Self { model, stft, fifo, split, low: vec![0.0; BLOCK], block: vec![0.0; 256] })
    }
}

impl Stage for Spectrum16k {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        self.split.split(frame, &mut self.low);
        self.fifo.push_input(&self.low);
        while self.fifo.pop_block(&mut self.block) {
            self.stft.analyze(&self.block, self.model.input());
            self.model.run()?;
            self.stft.synthesize(self.model.output(), &mut self.block);
            self.fifo.push_block(&self.block);
        }
        self.fifo.pop_output(&mut self.low);
        self.split.merge(&self.low, frame);
        Ok(())
    }
}

/// DPDFNet (Ceva, Apache-2.0) streaming export, 48 kHz: per hop the spectrum of a 960-sample Vorbis-windowed frame
/// plus one flat state vector (ERB and spectral normalization parts initialized from the model metadata).
/// Delay: one hop (STFT) plus the model's own 4 hops.
pub(crate) struct DpdfNet {
    model: OnnxModel,
    stft: Stft,
}

impl DpdfNet {
    pub fn new(path: &Path, threads: usize) -> Result<Self> {
        let mut model = OnnxModel::open(path, threads)?;
        let rate = model.metadata("sample_rate")?.unwrap_or_else(|| "48000".into());
        if rate.trim() != "48000" {
            bail!("{}: unsupported sample rate {rate}", path.display());
        }
        let stft = Stft::new(2 * FRAME, FRAME, Window::Vorbis, 0);
        if model.input_len() != 2 * stft.bins() {
            bail!("{}: spectrum input has {} floats, expected {}", path.display(), model.input_len(), 2 * stft.bins());
        }
        let init = |key: &str| -> Result<Vec<f32>> {
            let v = model.metadata(key)?.ok_or_else(|| anyhow!("DPDFNet model lacks {key}"))?;
            v.split(',').map(|s| s.trim().parse::<f32>().map_err(Into::into)).collect()
        };
        let values: Vec<f32> = init("erb_norm_init")?.into_iter().chain(init("spec_norm_init")?).collect();
        let state = model.state(1);
        if values.len() > state.len() {
            bail!("{}: state initialization longer than the state", path.display());
        }
        state[..values.len()].copy_from_slice(&values);
        Ok(Self { model, stft })
    }
}

impl Stage for DpdfNet {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        self.stft.analyze(frame, self.model.input());
        self.model.run()?;
        self.stft.synthesize(self.model.output(), frame);
        Ok(())
    }
}

/// FastEnhancer (SNU, MIT) waveform-to-waveform streaming export: per call one hop of new samples in (STFT, network
/// and overlap-add inside the graph), one hop out, delayed by n_fft - hop. Hops other than 480 go through a FIFO.
pub(crate) struct FastEnhancer {
    model: OnnxModel,
    fifo: FrameFifo,
    block: Vec<f32>,
}

impl FastEnhancer {
    pub fn new(path: &Path) -> Result<Self> {
        let model = OnnxModel::open(path, 1)?;
        let hop = model.output().len();
        Ok(Self { fifo: FrameFifo::new(FRAME, hop), block: vec![0.0; hop], model })
    }
}

impl Stage for FastEnhancer {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        self.fifo.push_input(frame);
        let hop = self.block.len();
        while self.fifo.pop_block(&mut self.block) {
            let input = self.model.input();
            let n = input.len();
            input.copy_within(hop.., 0);
            input[n - hop..].copy_from_slice(&self.block);
            self.model.run()?;
            self.fifo.push_block(self.model.output());
        }
        self.fifo.pop_output(frame);
        Ok(())
    }
}

/// Microsoft NSNet2 48 kHz (DNS Challenge baseline; weights CC BY 4.0, code MIT), GRU gain mask on log10 power
/// spectra: 960-sample sqrt-Hann window zero-padded to 1024, hop 512 through a FIFO (delay 448 + 480 = 928 samples).
/// Gains floored at -80 dB as upstream.
pub(crate) struct NsNet2 {
    model: OnnxModel,
    stft: Stft,
    fifo: FrameFifo,
    block: Vec<f32>,
    spectrum: Vec<f32>,
}

impl NsNet2 {
    pub fn new(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("NSNet2 model {}", path.display()))?;
        let model = OnnxModel::from_bytes(&nsnet2_streaming(&bytes)?, 1)?;
        let stft = Stft::new(1024, 512, Window::SqrtHann, 960);
        if model.input_len() != stft.bins() || model.output().len() != stft.bins() {
            bail!("{}: gain tensors are not {} bins", path.display(), stft.bins());
        }
        Ok(Self { spectrum: vec![0.0; 2 * stft.bins()], block: vec![0.0; stft.hop()], fifo: FrameFifo::new(FRAME, stft.hop()), model, stft })
    }
}

impl Stage for NsNet2 {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        self.fifo.push_input(frame);
        while self.fifo.pop_block(&mut self.block) {
            self.stft.analyze(&self.block, &mut self.spectrum);
            for (f, pair) in self.model.input().iter_mut().zip(self.spectrum.as_chunks::<2>().0.iter()) {
                *f = (pair[0] * pair[0] + pair[1] * pair[1]).max(1e-12).log10();
            }
            self.model.run()?;
            for (pair, &g) in self.spectrum.as_chunks_mut::<2>().0.iter_mut().zip(self.model.output()) {
                let g = g.max(1e-4);
                pair[0] *= g;
                pair[1] *= g;
            }
            self.stft.synthesize(&self.spectrum, &mut self.block);
            self.fifo.push_block(&self.block);
        }
        self.fifo.pop_output(frame);
        Ok(())
    }
}

/// WPods export_nsnet2.py in Rust: upstream the two GRU layers start every call from zeros and keep their final state
/// internal. Each GRU's initial_h becomes graph input h<i>_in and its Y_h output graph output h<i>_out ([1, 1,
/// hidden]), the nodes that only built the zero state are removed, input / output get the static shape [1, 1, bins].
/// Weights and every other node are unchanged.
pub(crate) fn nsnet2_streaming(upstream: &[u8]) -> Result<Vec<u8>> {
    use prost::Message;
    use tract_onnx::pb::{
        ModelProto, TensorShapeProto, TypeProto, ValueInfoProto, tensor_shape_proto::Dimension,
        tensor_shape_proto::dimension, type_proto,
    };

    fn info(name: String, dims: [i64; 3]) -> ValueInfoProto {
        let dim = dims.iter().map(|&d| Dimension { value: Some(dimension::Value::DimValue(d)), ..Default::default() }).collect();
        ValueInfoProto {
            name,
            r#type: Some(TypeProto {
                value: Some(type_proto::Value::TensorType(type_proto::Tensor {
                    elem_type: 1, // FLOAT
                    shape: Some(TensorShapeProto { dim }),
                })),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    let mut model = ModelProto::decode(upstream).context("NSNet2: not an ONNX model")?;
    let graph = model.graph.as_mut().ok_or_else(|| anyhow!("NSNet2: no graph"))?;
    let bins = match graph.input.first().and_then(|i| i.r#type.as_ref()).and_then(|t| t.value.as_ref()) {
        Some(type_proto::Value::TensorType(t)) => match t.shape.as_ref().and_then(|s| s.dim.get(2)).and_then(|d| d.value.as_ref()) {
            Some(dimension::Value::DimValue(b)) => *b,
            _ => bail!("NSNet2: input has no static bin count"),
        },
        _ => bail!("NSNet2: input is not a tensor"),
    };
    let grus: Vec<usize> = (0..graph.node.len()).filter(|&i| graph.node[i].op_type == "GRU").collect();
    if grus.is_empty() {
        bail!("NSNet2: no GRU nodes");
    }
    for (i, &g) in grus.iter().enumerate() {
        let hidden = graph.node[g]
            .attribute
            .iter()
            .find(|a| a.name == "hidden_size")
            .map(|a| a.i)
            .ok_or_else(|| anyhow!("NSNet2: GRU without hidden_size"))?;
        let (name_in, name_out) = (format!("h{i}_in"), format!("h{i}_out"));
        let gru = &mut graph.node[g];
        if gru.input.len() < 6 {
            gru.input.resize(6, String::new());
        }
        gru.input[5] = name_in.clone();
        if gru.output.len() < 2 {
            gru.output.resize(2, String::new());
        }
        let old = std::mem::replace(&mut gru.output[1], name_out.clone());
        if !old.is_empty() {
            for value in graph.node.iter_mut().flat_map(|n| n.input.iter_mut()) {
                if *value == old {
                    *value = name_out.clone();
                }
            }
        }
        graph.input.push(info(name_in, [1, 1, hidden]));
        graph.output.push(info(name_out, [1, 1, hidden]));
    }
    let name0 = (graph.input[0].name.clone(), graph.output[0].name.clone());
    graph.input[0] = info(name0.0, [1, 1, bins]);
    graph.output[0] = info(name0.1, [1, 1, bins]);
    // Drop nodes whose outputs nothing uses any more (the zero-state builders), then unused initializers.
    loop {
        let used: std::collections::HashSet<String> =
            graph.node.iter().flat_map(|n| n.input.iter().cloned()).chain(graph.output.iter().map(|o| o.name.clone())).collect();
        let before = graph.node.len();
        graph.node.retain(|n| n.output.iter().any(|o| used.contains(o)));
        if graph.node.len() == before {
            break;
        }
    }
    let used: std::collections::HashSet<&String> = graph.node.iter().flat_map(|n| n.input.iter()).collect();
    let keep: Vec<bool> = graph.initializer.iter().map(|t| used.contains(&t.name)).collect();
    let mut keep = keep.into_iter();
    graph.initializer.retain(|_| keep.next().unwrap_or(false));
    graph.value_info.clear();
    Ok(model.encode_to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models() -> std::path::PathBuf {
        crate::default_models_dir()
    }

    /// The streamed NSNet2 (one frame per call, state fed back) reproduces the upstream model run on the whole
    /// sequence, as WPods' export check (max abs difference 1e-4).
    #[test]
    fn nsnet2_streaming_matches_upstream() {
        let path = models().join(crate::NSNET2_FILE);
        if !path.exists() {
            eprintln!("skipped: {} missing (scripts/fetch-models.sh)", path.display());
            return;
        }
        let upstream = std::fs::read(&path).unwrap();
        let mut stream = OnnxModel::from_bytes(&nsnet2_streaming(&upstream).unwrap(), 1).unwrap();
        let bins = stream.input_len();
        let frames = 200;
        let mut seed = 7u64;
        let feat: Vec<f32> = (0..frames * bins)
            .map(|i| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let x = ((seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.2;
                let boost = if (50..150).contains(&(i / bins)) && i % bins < bins / 4 { 4.0 } else { 0.0 };
                (x * x).max(1e-12).log10() + boost
            })
            .collect();
        let mut full = Session::builder(environment().unwrap()).unwrap().commit_from_memory(&upstream).unwrap();
        let input = Tensor::from_array((vec![1i64, frames as i64, bins as i64], feat.clone())).unwrap();
        let out = full.run(ort::inputs![input]).unwrap();
        let expected = out[0].try_extract_tensor::<f32>().unwrap().1.to_vec();
        let mut worst = 0f32;
        for t in 0..frames {
            stream.input().copy_from_slice(&feat[t * bins..(t + 1) * bins]);
            stream.run().unwrap();
            for (a, b) in stream.output().iter().zip(&expected[t * bins..(t + 1) * bins]) {
                worst = worst.max((a - b).abs());
            }
        }
        assert!(worst < 1e-4, "stream vs upstream {worst}");
    }
}
