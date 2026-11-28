// Derived from WPods src/WPods/Audio/Dsp/{Biquad,Stft,FrameFifo,Resampler}.cs (GPL-3.0). The FFT is the realfft
// crate instead of WPods' own mixed-radix RealFft (same unnormalized forward, 1/N inverse).

use std::f64::consts::PI;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

/// Second-order IIR filter, RBJ Audio EQ Cookbook coefficients, transposed direct form II. Shelves take Q like the
/// other shapes (Q = 0.7071 equals the cookbook's shelf slope S = 1). Works in place on any block length.
pub(crate) struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn new(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0: (b0 / a0) as f32,
            b1: (b1 / a0) as f32,
            b2: (b2 / a0) as f32,
            a1: (a1 / a0) as f32,
            a2: (a2 / a0) as f32,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn angle(rate: f32, hz: f32, q: f32) -> (f64, f64) {
        let w0 = 2.0 * PI * hz as f64 / rate as f64;
        (w0.cos(), w0.sin() / (2.0 * q as f64))
    }

    pub fn low_pass(rate: f32, hz: f32, q: f32) -> Self {
        let (c, a) = Self::angle(rate, hz, q);
        Self::new((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    pub fn high_pass(rate: f32, hz: f32, q: f32) -> Self {
        let (c, a) = Self::angle(rate, hz, q);
        Self::new((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    pub fn peaking(rate: f32, hz: f32, q: f32, gain_db: f32) -> Self {
        let (c, a) = Self::angle(rate, hz, q);
        let g = 10f64.powf(gain_db as f64 / 40.0);
        Self::new(1.0 + a * g, -2.0 * c, 1.0 - a * g, 1.0 + a / g, -2.0 * c, 1.0 - a / g)
    }

    pub fn high_shelf(rate: f32, hz: f32, q: f32, gain_db: f32) -> Self {
        let (c, alpha) = Self::angle(rate, hz, q);
        let a = 10f64.powf(gain_db as f64 / 40.0);
        let k = 2.0 * a.sqrt() * alpha;
        Self::new(
            a * ((a + 1.0) + (a - 1.0) * c + k),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - k),
            (a + 1.0) - (a - 1.0) * c + k,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - k,
        )
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        let (mut z1, mut z2) = (self.z1, self.z2);
        for s in samples.iter_mut() {
            let x = *s;
            let y = self.b0 * x + z1;
            z1 = self.b1 * x - self.a1 * y + z2;
            z2 = self.b2 * x - self.a2 * y;
            *s = y;
        }
        // Flush denormals once per block (digital silence after a gate would otherwise decay into them).
        self.z1 = if z1.abs() < 1e-25 { 0.0 } else { z1 };
        self.z2 = if z2.abs() < 1e-25 { 0.0 } else { z2 };
    }
}

/// Analysis and synthesis window of an [`Stft`] (periodic, the same shape on both sides).
#[derive(Clone, Copy)]
pub(crate) enum Window {
    /// sqrt(Hann): power-complementary at 50 % overlap.
    SqrtHann,
    /// Vorbis power-complementary window (DeepFilterNet's choice): sin(pi/2 sin^2(pi (n + 0.5) / W)).
    Vorbis,
}

/// Streaming STFT / inverse STFT (weighted overlap-add). Each `analyze` takes `hop` new samples and returns the
/// spectrum of the last `window` samples (windowed, zero-padded to the FFT size, unnormalized, `bins` interleaved
/// re/im pairs). Each `synthesize` takes one spectrum and returns `hop` samples. The synthesis window is divided by
/// the overlap-added product of both windows, so an unmodified spectrum reconstructs the input exactly, delayed by
/// `latency()` = window - hop. Analysis and synthesis states are independent.
pub(crate) struct Stft {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    hop: usize,
    analysis: Vec<f32>,
    synthesis: Vec<f32>,
    input: Vec<f32>,
    frame: Vec<f32>,
    overlap: Vec<f32>,
    spectrum: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Stft {
    /// `window_size` 0 means `fft_size`.
    pub fn new(fft_size: usize, hop: usize, window: Window, window_size: usize) -> Self {
        let w = if window_size == 0 { fft_size } else { window_size };
        assert!(w <= fft_size && hop >= 1 && hop <= w, "invalid STFT geometry");
        let mut planner = RealFftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(fft_size);
        let inverse = planner.plan_fft_inverse(fft_size);
        let analysis: Vec<f32> = (0..w)
            .map(|n| {
                let hann = 0.5 - 0.5 * (2.0 * PI * n as f64 / w as f64).cos();
                let sine = (PI * (n as f64 + 0.5) / w as f64).sin();
                (match window {
                    Window::SqrtHann => hann.sqrt(),
                    Window::Vorbis => (0.5 * PI * sine * sine).sin(),
                }) as f32
            })
            .collect();
        // Output sample n of a frame is summed with the frames hop, 2 hop, ... away: divide by that window sum.
        let synthesis = (0..w)
            .map(|n| {
                let sum: f64 = (n % hop..w).step_by(hop).map(|j| (analysis[j] as f64).powi(2)).sum();
                assert!(sum > 1e-9, "window and hop do not overlap-add");
                (analysis[n] as f64 / sum / fft_size as f64) as f32
            })
            .collect();
        let scratch_len = forward.get_scratch_len().max(inverse.get_scratch_len());
        Self {
            spectrum: forward.make_output_vec(),
            scratch: vec![Complex32::default(); scratch_len],
            forward,
            inverse,
            hop,
            analysis,
            synthesis,
            input: vec![0.0; w],
            frame: vec![0.0; fft_size],
            overlap: vec![0.0; w],
        }
    }

    pub fn hop(&self) -> usize {
        self.hop
    }

    /// Complex bins per spectrum (fft / 2 + 1); a spectrum slice holds 2 * bins floats.
    pub fn bins(&self) -> usize {
        self.spectrum.len()
    }

    pub fn latency(&self) -> usize {
        self.analysis.len() - self.hop
    }

    pub fn analyze(&mut self, input: &[f32], spectrum: &mut [f32]) {
        let w = self.analysis.len();
        self.input.copy_within(self.hop.., 0);
        self.input[w - self.hop..].copy_from_slice(input);
        for ((f, x), a) in self.frame.iter_mut().zip(&self.input).zip(&self.analysis) {
            *f = x * a;
        }
        self.frame[w..].fill(0.0);
        self.forward
            .process_with_scratch(&mut self.frame, &mut self.spectrum, &mut self.scratch)
            .expect("FFT sizes are fixed at construction");
        for (pair, c) in spectrum.as_chunks_mut::<2>().0.iter_mut().zip(&self.spectrum) {
            pair[0] = c.re;
            pair[1] = c.im;
        }
    }

    pub fn synthesize(&mut self, spectrum: &[f32], output: &mut [f32]) {
        for (c, pair) in self.spectrum.iter_mut().zip(spectrum.as_chunks::<2>().0.iter()) {
            *c = Complex32::new(pair[0], pair[1]);
        }
        // The imaginary parts of bin 0 and N/2 do not exist for a real signal.
        let last = self.spectrum.len() - 1;
        self.spectrum[0].im = 0.0;
        self.spectrum[last].im = 0.0;
        self.inverse
            .process_with_scratch(&mut self.spectrum, &mut self.frame, &mut self.scratch)
            .expect("FFT sizes are fixed at construction");
        let w = self.analysis.len();
        for ((o, f), s) in self.overlap.iter_mut().zip(&self.frame).zip(&self.synthesis) {
            *o += f * s;
        }
        output.copy_from_slice(&self.overlap[..self.hop]);
        self.overlap.copy_within(self.hop.., 0);
        self.overlap[w - self.hop..].fill(0.0);
    }
}

/// Re-blocks a stream of fixed-size frames into blocks of another size (a model hop) and back. Per frame:
/// `push_input` once, then `pop_block` / `push_block` while a block is available, then `pop_output` once. The output
/// starts with `latency` zeros (hop - gcd(frame, hop), the least that keeps a full frame always ready).
pub(crate) struct FrameFifo {
    frame: usize,
    hop: usize,
    latency: usize,
    input: Vec<f32>,
    output: Vec<f32>,
}

impl FrameFifo {
    pub fn new(frame: usize, hop: usize) -> Self {
        let latency = hop - gcd(frame, hop);
        let mut output = Vec::with_capacity(latency + frame + hop);
        output.resize(latency, 0.0);
        Self { frame, hop, latency, input: Vec::with_capacity(frame + hop), output }
    }

    pub fn latency(&self) -> usize {
        self.latency
    }

    pub fn push_input(&mut self, frame: &[f32]) {
        debug_assert_eq!(frame.len(), self.frame);
        self.input.extend_from_slice(frame);
    }

    pub fn pop_block(&mut self, block: &mut [f32]) -> bool {
        if self.input.len() < self.hop {
            return false;
        }
        block.copy_from_slice(&self.input[..self.hop]);
        self.input.drain(..self.hop);
        true
    }

    pub fn push_block(&mut self, block: &[f32]) {
        debug_assert_eq!(block.len(), self.hop);
        self.output.extend_from_slice(block);
    }

    pub fn pop_output(&mut self, frame: &mut [f32]) {
        frame.copy_from_slice(&self.output[..self.frame]);
        self.output.drain(..self.frame);
    }
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Delay line: `line` holds (delay + block) samples; writes the input delayed by `line.len() - input.len()`.
pub(crate) fn delay(line: &mut [f32], input: &[f32], output: &mut [f32]) {
    let d = line.len() - input.len();
    line[d..].copy_from_slice(input);
    output.copy_from_slice(&line[..output.len()]);
    line.copy_within(output.len().., 0);
}

/// Same as [`delay`] in place.
pub(crate) fn delay_in_place(line: &mut [f32], samples: &mut [f32]) {
    let d = line.len() - samples.len();
    line[d..].copy_from_slice(samples);
    samples.copy_from_slice(&line[..samples.len()]);
    line.copy_within(samples.len().., 0);
}

/// Resampler factor between 48 kHz and 16 kHz.
pub(crate) const FACTOR: usize = 3;
const HALF_ORDER_16K: usize = 45;
const TAPS: usize = 6 * HALF_ORDER_16K + 1;

/// Linear-phase low-pass shared by the resamplers: Kaiser-windowed sinc at 48 kHz, 271 taps (delay 135 samples at
/// 48 kHz = 45 at 16 kHz), cutoff 7.5 kHz, Kaiser beta 8.96 (about 90 dB stopband), DC gain 1.
fn resampler_filter() -> Vec<f32> {
    let center = (TAPS / 2) as f64;
    let fc = 7500.0 / 48000.0;
    let beta = 8.96;
    let taps: Vec<f64> = (0..TAPS)
        .map(|n| {
            let t = n as f64 - center;
            let sinc = if t == 0.0 { 2.0 * fc } else { (2.0 * PI * fc * t).sin() / (PI * t) };
            let r = t / center;
            sinc * bessel_i0(beta * (1.0 - r * r).sqrt()) / bessel_i0(beta)
        })
        .collect();
    let total: f64 = taps.iter().sum();
    taps.iter().map(|t| (t / total) as f32).collect()
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..50 {
        let f = x / (2.0 * k as f64);
        term *= f * f;
        sum += term;
    }
    sum
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Streaming 48 kHz to 16 kHz decimator: filter, keep every third sample. Input a multiple of 3, at most 480.
/// Delay 45 samples at 16 kHz.
pub(crate) struct Downsampler {
    filter: Vec<f32>,
    buffer: Vec<f32>,
}

impl Downsampler {
    pub const LATENCY: usize = HALF_ORDER_16K;

    pub fn new() -> Self {
        Self { filter: resampler_filter(), buffer: vec![0.0; TAPS - 1 + crate::FRAME] }
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let history = TAPS - 1;
        self.buffer[history..history + input.len()].copy_from_slice(input);
        for (i, o) in output.iter_mut().enumerate() {
            *o = dot(&self.filter, &self.buffer[FACTOR * i..FACTOR * i + TAPS]);
        }
        self.buffer.copy_within(input.len()..input.len() + history, 0);
    }
}

/// Streaming 16 kHz to 48 kHz interpolator: polyphase zero-stuffing by 3 and the same filter (gain 3). Input at most
/// 160. Delay 135 samples at 48 kHz.
pub(crate) struct Upsampler {
    phases: [Vec<f32>; FACTOR],
    buffer: Vec<f32>,
}

const PHASE_TAPS: usize = TAPS.div_ceil(FACTOR);

impl Upsampler {
    pub const LATENCY: usize = HALF_ORDER_16K * FACTOR;

    pub fn new() -> Self {
        let filter = resampler_filter();
        // y[3n + r] = 3 sum_k h[3k + r] x[n - k]; stored reversed so each output is one dot product with the history.
        let phases = std::array::from_fn(|r| {
            (0..PHASE_TAPS)
                .rev()
                .map(|k| filter.get(FACTOR * k + r).map_or(0.0, |h| FACTOR as f32 * h))
                .collect()
        });
        Self { phases, buffer: vec![0.0; PHASE_TAPS - 1 + crate::FRAME / FACTOR] }
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let history = PHASE_TAPS - 1;
        self.buffer[history..history + input.len()].copy_from_slice(input);
        for n in 0..input.len() {
            let window = &self.buffer[n..n + PHASE_TAPS];
            for (r, phase) in self.phases.iter().enumerate() {
                output[FACTOR * n + r] = dot(phase, window);
            }
        }
        self.buffer.copy_within(input.len()..input.len() + history, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / 48000.0).sin()).collect()
    }

    #[test]
    fn stft_round_trip_is_exact_after_latency() {
        for (fft, hop, window, w) in [(960, 480, Window::SqrtHann, 0), (960, 480, Window::Vorbis, 0), (1024, 512, Window::SqrtHann, 960)] {
            let mut stft = Stft::new(fft, hop, window, w);
            let input = sine(440.0, hop * 20);
            let mut spec = vec![0.0; 2 * stft.bins()];
            let mut out = vec![0.0; input.len()];
            for (i, o) in input.chunks(hop).zip(out.chunks_mut(hop)) {
                stft.analyze(i, &mut spec);
                stft.synthesize(&spec, o);
            }
            let lat = stft.latency();
            let err = input.iter().zip(&out[lat..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(err < 1e-4, "fft {fft}: error {err}");
        }
    }

    #[test]
    fn stft_spectrum_peaks_at_tone_bin() {
        let mut stft = Stft::new(960, 480, Window::SqrtHann, 0);
        let mut spec = vec![0.0; 2 * stft.bins()];
        let input = sine(1000.0, 960);
        stft.analyze(&input[..480], &mut spec);
        stft.analyze(&input[480..], &mut spec);
        let peak = (0..stft.bins()).max_by(|&a, &b| {
            let m = |k: usize| spec[2 * k].hypot(spec[2 * k + 1]);
            m(a).total_cmp(&m(b))
        });
        assert_eq!(peak, Some(20)); // 1000 Hz / 50 Hz per bin
    }

    #[test]
    fn biquad_high_pass_blocks_dc_and_passes_high() {
        let mut hp = Biquad::high_pass(48000.0, 100.0, std::f32::consts::FRAC_1_SQRT_2);
        let mut dc = vec![1.0; 48000];
        hp.process(&mut dc);
        assert!(dc[47999].abs() < 1e-3);
        let mut hp = Biquad::high_pass(48000.0, 100.0, std::f32::consts::FRAC_1_SQRT_2);
        let mut tone = sine(5000.0, 4800);
        hp.process(&mut tone);
        let peak = tone[2400..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((peak - 1.0).abs() < 0.01, "peak {peak}");
    }

    #[test]
    fn biquad_peaking_gain_at_center() {
        let mut eq = Biquad::peaking(48000.0, 3000.0, 1.0, 6.0);
        let mut tone = sine(3000.0, 9600);
        eq.process(&mut tone);
        let peak = tone[4800..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((20.0 * peak.log10() - 6.0).abs() < 0.1, "peak {peak}");
    }

    #[test]
    fn fifo_reblocks_with_declared_latency() {
        let mut fifo = FrameFifo::new(480, 512);
        assert_eq!(fifo.latency(), 512 - 32);
        let input: Vec<f32> = (0..480 * 40).map(|i| i as f32).collect();
        let mut out = vec![0.0; input.len()];
        let mut block = vec![0.0; 512];
        for (i, o) in input.chunks(480).zip(out.chunks_mut(480)) {
            fifo.push_input(i);
            while fifo.pop_block(&mut block) {
                fifo.push_block(&block);
            }
            fifo.pop_output(o);
        }
        assert!(out[..480].iter().all(|&x| x == 0.0));
        assert_eq!(&out[480..], &input[..input.len() - 480]);
    }

    #[test]
    fn resampler_round_trip_keeps_low_band() {
        let mut down = Downsampler::new();
        let mut up = Upsampler::new();
        let input = sine(1000.0, 480 * 50);
        let mut out = vec![0.0; input.len()];
        let mut low = [0.0; 160];
        for (i, o) in input.chunks(480).zip(out.chunks_mut(480)) {
            down.process(i, &mut low);
            up.process(&low, o);
        }
        let lat = Downsampler::LATENCY * FACTOR + Upsampler::LATENCY;
        let err = input[..input.len() - lat].iter().zip(&out[lat..]).skip(1000).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 1e-3, "error {err}");
    }

    #[test]
    fn resampler_rejects_above_8k() {
        let mut down = Downsampler::new();
        let input = sine(10000.0, 480 * 20);
        let mut low = [0.0; 160];
        let mut peak = 0.0f32;
        for (n, i) in input.chunks(480).enumerate() {
            down.process(i, &mut low);
            if n > 2 {
                peak = low.iter().fold(peak, |m, x| m.max(x.abs()));
            }
        }
        assert!(peak < 1e-3, "alias {peak}");
    }
}
