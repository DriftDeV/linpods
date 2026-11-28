// Derived from WPods src/WPods/Audio/Enhance/*.cs, WebRtcApm.cs and SoftLimiter.cs (GPL-3.0). The leveller's voice
// probability comes from nnnoiseless (Rust port of RNNoise) instead of rnnoise.dll; AGC2 comes from the
// webrtc-audio-processing crate (same WebRTC AudioProcessing 2.x module as WPods' webrtc_apm.dll).

use anyhow::{Result, anyhow};
use nnnoiseless::DenoiseState;
use webrtc_audio_processing::Processor;
use webrtc_audio_processing::config::{
    AdaptiveDigital, Config, FixedDigital, GainController, GainController2, HighPassFilter, NoiseSuppression,
    NoiseSuppressionLevel,
};

use crate::dsp::Biquad;
use crate::{FRAME, Stage};

const RATE: f32 = 48000.0;
// dB of a power from its log2 (10 log10 2); log2 of a gain from its dB (log2(10) / 20).
const POWER_DB_PER_LOG2: f32 = 3.010_3;
const LOG2_PER_DB: f32 = 0.166_096_4;

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Power (mean square) to dBFS, floored at -120 dBFS.
fn power_to_db(power: f32) -> f32 {
    10.0 * (power + 1e-12).log10()
}

/// One-pole smoothing coefficient for a time constant in ms at 48 kHz per sample.
fn coefficient(ms: f32) -> f32 {
    (-1.0 / (ms * 0.001 * RATE)).exp()
}

/// WPods' float -> 16-bit end stage without the conversion: up to the knee (-3 dBFS) samples pass unchanged, above it
/// a tanh curve bends them towards full scale (value and slope match at the knee), never beyond it.
/// Memoryless, no latency. NaN becomes silence.
pub fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.707_945_8;
    const HEADROOM: f32 = 1.0 - KNEE;
    if x.is_nan() {
        return 0.0;
    }
    let m = x.abs();
    if m > KNEE { (KNEE + HEADROOM * ((m - KNEE) / HEADROOM).tanh()).copysign(x) } else { x }
}

/// Fixed gain.
pub(crate) struct Gain(f32);

impl Gain {
    pub fn db(db: f32) -> Self {
        Self(db_to_gain(db))
    }
}

impl Stage for Gain {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        frame.iter_mut().for_each(|x| *x *= self.0);
        Ok(())
    }
}

/// Static EQ: a cascade of biquads applied in order.
struct Equalizer(Vec<Biquad>);

impl Stage for Equalizer {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        self.0.iter_mut().for_each(|f| f.process(frame));
        Ok(())
    }
}

/// Feed-forward downward compressor: RMS detector (10 ms), soft knee, gain smoothed in dB with separate attack and
/// release. No latency.
struct Compressor {
    threshold_db: f32,
    slope: f32,
    knee_db: f32,
    detect: f32,
    attack: f32,
    release: f32,
    knee_start_power: f32,
    power: f32,
    gain_db: f32,
}

impl Compressor {
    fn new(threshold_db: f32, ratio: f32, knee_db: f32, attack_ms: f32, release_ms: f32) -> Self {
        Self {
            threshold_db,
            slope: 1.0 - 1.0 / ratio,
            knee_db,
            detect: coefficient(10.0),
            attack: coefficient(attack_ms),
            release: coefficient(release_ms),
            knee_start_power: 10f32.powf((threshold_db - knee_db / 2.0) / 10.0),
            power: 0.0,
            gain_db: 0.0,
        }
    }

    fn gain_db(&self, level_db: f32) -> f32 {
        let over = level_db - self.threshold_db;
        if 2.0 * over <= -self.knee_db {
            0.0
        } else if 2.0 * over < self.knee_db {
            let x = over + self.knee_db / 2.0;
            -self.slope * x * x / (2.0 * self.knee_db)
        } else {
            -self.slope * over
        }
    }
}

impl Stage for Compressor {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        for x in frame.iter_mut() {
            let p = *x * *x;
            self.power = p + self.detect * (self.power - p);
            let target = if self.power <= self.knee_start_power {
                0.0
            } else {
                self.gain_db(POWER_DB_PER_LOG2 * (self.power + 1e-12).log2())
            };
            let c = if target < self.gain_db { self.attack } else { self.release };
            self.gain_db = target + c * (self.gain_db - target);
            *x *= (self.gain_db * LOG2_PER_DB).exp2();
        }
        Ok(())
    }
}

/// Split-band de-esser: side chain 5-9 kHz, peak envelope (1 ms attack, 50 ms release); above the threshold the part
/// above the 5 kHz split (signal - low-pass, so the bands sum back) is turned down by (1 - 1/ratio) dB per dB, at
/// most the max reduction. No latency.
struct DeEsser {
    split: Biquad,
    side_hp: Biquad,
    side_lp: Biquad,
    low: Vec<f32>,
    side: Vec<f32>,
    threshold_db: f32,
    threshold_lin: f32,
    slope: f32,
    max_reduction_db: f32,
    attack: f32,
    release: f32,
    envelope: f32,
}

impl DeEsser {
    fn new(threshold_db: f32) -> Self {
        let (ratio, max_reduction_db) = (4.0, 6.0);
        Self {
            split: Biquad::low_pass(RATE, 5000.0, std::f32::consts::FRAC_1_SQRT_2),
            side_hp: Biquad::high_pass(RATE, 5000.0, std::f32::consts::FRAC_1_SQRT_2),
            side_lp: Biquad::low_pass(RATE, 9000.0, std::f32::consts::FRAC_1_SQRT_2),
            low: vec![0.0; FRAME],
            side: vec![0.0; FRAME],
            threshold_db,
            threshold_lin: db_to_gain(threshold_db),
            slope: 1.0 - 1.0 / ratio,
            max_reduction_db,
            attack: coefficient(1.0),
            release: coefficient(50.0),
            envelope: 0.0,
        }
    }
}

impl Stage for DeEsser {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        self.low.copy_from_slice(frame);
        self.split.process(&mut self.low);
        self.side.copy_from_slice(frame);
        self.side_hp.process(&mut self.side);
        self.side_lp.process(&mut self.side);
        for ((x, &low), &side) in frame.iter_mut().zip(&self.low).zip(&self.side) {
            let m = side.abs();
            self.envelope = m + (if m > self.envelope { self.attack } else { self.release }) * (self.envelope - m);
            if self.envelope <= self.threshold_lin {
                continue;
            }
            let over = POWER_DB_PER_LOG2 * (self.envelope * self.envelope + 1e-12).log2() - self.threshold_db;
            if over > 0.0 {
                let gain = (-(over * self.slope).min(self.max_reduction_db) * LOG2_PER_DB).exp2();
                *x = low + (*x - low) * gain;
            }
        }
        Ok(())
    }
}

/// Downward expander (noise floor guard): RMS detector (10 ms), envelope in dB with instant attack, 100 ms hold and
/// 100 dB/s release; below the threshold the signal sinks by (ratio - 1) dB per dB, at most the floor. No latency.
struct Expander {
    threshold_db: f32,
    ratio_minus_one: f32,
    floor_db: f32,
    hold_samples: u32,
    release_db_per_sample: f32,
    detect: f32,
    power: f32,
    envelope_db: f32,
    envelope_power: f32,
    hold: u32,
}

impl Expander {
    fn new(threshold_db: f32, ratio: f32, floor_db: f32) -> Self {
        Self {
            threshold_db,
            ratio_minus_one: ratio - 1.0,
            floor_db,
            hold_samples: (100.0 * RATE / 1000.0) as u32,
            release_db_per_sample: 100.0 / RATE,
            detect: coefficient(10.0),
            power: 0.0,
            envelope_db: -120.0,
            envelope_power: 0.0,
            hold: 0,
        }
    }
}

impl Stage for Expander {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        for x in frame.iter_mut() {
            let p = *x * *x;
            self.power = p + self.detect * (self.power - p);
            let power = self.power + 1e-12;
            if self.hold > 0 && power < self.envelope_power {
                self.hold -= 1;
            } else {
                let level = POWER_DB_PER_LOG2 * power.log2();
                if level >= self.envelope_db {
                    self.envelope_db = level;
                    self.envelope_power = power;
                    self.hold = self.hold_samples;
                } else {
                    self.envelope_db = level.max(self.envelope_db - self.release_db_per_sample);
                }
            }
            let under = self.envelope_db - self.threshold_db;
            if under < 0.0 {
                *x *= ((under * self.ratio_minus_one).max(self.floor_db) * LOG2_PER_DB).exp2();
            }
        }
        Ok(())
    }
}

/// Automatic speech leveller in the style of WebRTC AGC2 adaptive digital: an RNNoise voice probability per frame
/// keys a speech level estimate (voiced frames, ~0.5 s) and a noise floor estimate (falls fast, rises at most 5 dB/s,
/// starts at -60 dBFS). Gain = target - speech level within [-24 dB, max gain], capped so the noise floor stays under
/// the noise ceiling; moves at most 6 dB/s up and 20 dB/s down, ramped across the frame. The audio does not pass
/// through RNNoise: no latency.
struct Leveller {
    vad: Box<DenoiseState<'static>>,
    input: Vec<f32>,
    unused: Vec<f32>,
    target_db: f32,
    max_gain_db: f32,
    noise_ceiling_db: f32,
    speech_power: f32,
    noise_db: f32,
    gain_db: f32,
}

impl Leveller {
    fn new(target_db: f32) -> Self {
        Self {
            vad: DenoiseState::new(),
            input: vec![0.0; FRAME],
            unused: vec![0.0; FRAME],
            target_db,
            max_gain_db: 18.0,
            noise_ceiling_db: -50.0,
            // As if speech were already measured at the level that gives the initial gain (0 dB).
            speech_power: 10f32.powf(target_db / 10.0),
            noise_db: -60.0,
            gain_db: 0.0,
        }
    }
}

impl Stage for Leveller {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        let mut power = 0.0;
        for (i, &x) in self.input.iter_mut().zip(frame.iter()) {
            power += x * x;
            *i = x * 32768.0;
        }
        power /= FRAME as f32;
        let voice = self.vad.process_frame(&mut self.unused, &self.input);
        if voice >= 0.90 {
            self.speech_power += 0.02 * (power - self.speech_power);
        } else if voice < 0.20 {
            let db = power_to_db(power);
            self.noise_db = if db < self.noise_db {
                self.noise_db + 0.5 * (db - self.noise_db)
            } else {
                db.min(self.noise_db + 5.0 / 100.0)
            };
        }
        let target = (self.target_db - power_to_db(self.speech_power))
            .clamp(-24.0, self.max_gain_db)
            .min(self.noise_ceiling_db - self.noise_db);
        let start = db_to_gain(self.gain_db);
        self.gain_db += (target - self.gain_db).clamp(-20.0 / 100.0, 6.0 / 100.0);
        let step = (db_to_gain(self.gain_db) - start) / FRAME as f32;
        for (i, x) in frame.iter_mut().enumerate() {
            *x *= start + step * (i + 1) as f32;
        }
        Ok(())
    }
}

/// WebRTC AudioProcessing capture path in one fixed setup; 480-sample frames, in place, no latency.
pub(crate) struct WebRtc(Processor);

impl WebRtc {
    fn new(config: Config) -> Result<Self> {
        let p = Processor::new(48000).map_err(|e| anyhow!("WebRTC audio processing: {e}"))?;
        p.set_config(config);
        Ok(Self(p))
    }

    /// High-pass filter, then the stationary noise suppressor at kVeryHigh. No AEC, no AGC.
    pub fn noise_suppressor() -> Result<Self> {
        Self::new(Config {
            high_pass_filter: Some(HighPassFilter::default()),
            noise_suppression: Some(NoiseSuppression { level: NoiseSuppressionLevel::VeryHigh, ..Default::default() }),
            ..Default::default()
        })
    }

    /// AGC2 adaptive digital controller + limiter; no high-pass, max gain 50 dB, 6 dB/s, max output noise -50 dBFS.
    fn agc2(headroom_db: f32, initial_gain_db: f32) -> Result<Self> {
        Self::new(Config {
            gain_controller: Some(GainController::GainController2(GainController2 {
                input_volume_controller_enabled: false,
                adaptive_digital: Some(AdaptiveDigital {
                    headroom_db,
                    max_gain_db: 50.0,
                    initial_gain_db,
                    max_gain_change_db_per_second: 6.0,
                    max_output_noise_level_dbfs: -50.0,
                }),
                fixed_digital: FixedDigital { gain_db: 0.0 },
            })),
            ..Default::default()
        })
    }
}

impl Stage for WebRtc {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        self.0.process_capture_frame([frame]).map_err(|e| anyhow!("WebRTC audio processing: {e}"))
    }
}

/// Stages run in order.
pub(crate) struct Seq(pub Vec<Box<dyn Stage>>);

impl Stage for Seq {
    fn process(&mut self, frame: &mut [f32]) -> Result<()> {
        self.0.iter_mut().try_for_each(|s| s.process(frame))
    }
}

fn hp(hz: f32) -> Biquad {
    Biquad::high_pass(RATE, hz, std::f32::consts::FRAC_1_SQRT_2)
}

fn peak(hz: f32, q: f32, db: f32) -> Biquad {
    Biquad::peaking(RATE, hz, q, db)
}

fn clean_eq() -> Seq {
    Seq(vec![Box::new(Equalizer(vec![hp(80.0), peak(275.0, 1.0, -3.0), peak(3500.0, 0.9, 2.5)])), Box::new(Gain::db(0.5))])
}

/// The voice enhancements of the catalog. They run on the signal after the x4 make-up gain, tuned for AirPods speech
/// at about -24 dBFS RMS there, and are loudness matched to no enhancement.
pub(crate) fn enhancement(id: &str) -> Result<Box<dyn Stage>> {
    Ok(match id {
        "appleInspired" => Box::new(Seq(vec![
            Box::new(Equalizer(vec![
                hp(90.0),
                peak(300.0, 1.0, -2.0),
                peak(3000.0, 0.7, 2.0),
                Biquad::high_shelf(RATE, 10000.0, std::f32::consts::FRAC_1_SQRT_2, 1.5),
            ])),
            Box::new(Leveller::new(-23.6)),
            Box::new(DeEsser::new(-42.0)),
            Box::new(Compressor::new(-28.0, 2.5, 8.0, 5.0, 150.0)),
            Box::new(Expander::new(-48.0, 2.0, -10.0)),
            Box::new(Gain::db(3.9)),
        ])),
        // On the x4 signal: a booster for quiet speech, speech at the usual level passes at 0 dB.
        "clearAuto" => Box::new(Seq(vec![Box::new(clean_eq()), Box::new(WebRtc::agc2(8.0, 0.0)?)])),
        // Full range: input back at the x1 level, AGC2 sets the final level.
        "clearFull" => Box::new(Seq(vec![Box::new(Gain::db(-12.04)), Box::new(clean_eq()), Box::new(WebRtc::agc2(6.8, 15.0)?)])),
        _ => return Err(anyhow!("unknown voice enhancement {id}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amp: f32, hz: f32, frames: usize) -> Vec<f32> {
        (0..FRAME * frames).map(|i| amp * (2.0 * std::f32::consts::PI * hz * i as f32 / RATE).sin()).collect()
    }

    fn run(stage: &mut dyn Stage, x: &mut [f32]) {
        x.chunks_mut(FRAME).for_each(|f| stage.process(f).unwrap());
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn soft_limit_is_transparent_below_knee_and_bounded() {
        assert_eq!(soft_limit(0.5), 0.5);
        assert_eq!(soft_limit(-0.7), -0.7);
        assert!(soft_limit(10.0) <= 1.0 && soft_limit(10.0) > 0.99);
        assert!(soft_limit(1.0) < 0.98);
        assert!(soft_limit(-3.0) > -1.0);
        assert_eq!(soft_limit(f32::NAN), 0.0);
        // Continuous at the knee.
        assert!((soft_limit(0.708) - 0.708).abs() < 1e-4);
    }

    #[test]
    fn compressor_reduces_loud_tone() {
        let mut c = Compressor::new(-28.0, 2.5, 8.0, 5.0, 150.0);
        let mut x = tone(0.5, 1000.0, 100);
        run(&mut c, &mut x);
        let out_db = 20.0 * rms(&x[FRAME * 50..]).log10();
        // Input -9 dBFS RMS: 19 dB over, 2.5:1 removes about 11.4 dB.
        assert!((out_db - (-9.03 - 11.4)).abs() < 1.5, "out {out_db}");
    }

    #[test]
    fn expander_sinks_quiet_noise_keeps_loud() {
        let mut e = Expander::new(-48.0, 2.0, -10.0);
        let mut quiet = tone(0.001, 500.0, 100);
        run(&mut e, &mut quiet);
        assert!(rms(&quiet[FRAME * 50..]) < 0.001 / 2f32.sqrt() * 0.4);
        let mut e = Expander::new(-48.0, 2.0, -10.0);
        let mut loud = tone(0.1, 500.0, 100);
        let before = rms(&loud);
        run(&mut e, &mut loud);
        assert!((rms(&loud) - before).abs() < 1e-3);
    }

    #[test]
    fn deesser_cuts_sibilance_only() {
        let mut d = DeEsser::new(-42.0);
        let mut ess = tone(0.3, 7000.0, 50);
        run(&mut d, &mut ess);
        assert!(rms(&ess[FRAME * 20..]) < 0.3 / 2f32.sqrt() * 0.6);
        let mut d = DeEsser::new(-42.0);
        let mut low = tone(0.3, 500.0, 50);
        let before = rms(&low[FRAME * 20..]);
        run(&mut d, &mut low);
        assert!((rms(&low[FRAME * 20..]) - before).abs() < 0.01);
    }

    #[test]
    fn every_enhancement_runs_and_stays_finite() {
        for id in ["appleInspired", "clearAuto", "clearFull"] {
            let mut e = enhancement(id).unwrap();
            let mut x = tone(0.05, 300.0, 200);
            run(e.as_mut(), &mut x);
            assert!(x.iter().all(|v| v.is_finite()), "{id}");
            assert!(rms(&x[FRAME * 100..]) > 1e-3, "{id} silenced the signal");
        }
        assert!(enhancement("nope").is_err());
    }

    #[test]
    fn webrtc_ns_attenuates_stationary_noise() {
        let mut ns = WebRtc::noise_suppressor().unwrap();
        let mut seed = 1u32;
        let mut noise: Vec<f32> = (0..FRAME * 300)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .map(|v| v * 0.05)
            .collect();
        let before = rms(&noise[FRAME * 200..]);
        run(&mut ns, &mut noise);
        let after = rms(&noise[FRAME * 200..]);
        assert!(20.0 * (before / after).log10() > 6.0, "before {before} after {after}");
    }
}
