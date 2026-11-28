//! Runs every option of the catalog on 10 s of synthetic voice + noise and prints the noise reduction in the speech
//! pauses, the speech level change and the real-time factor. Prints ALL_OPTIONS_OK only when the whole WPods catalog
//! is available and every option runs with finite output and RTF < 1.

use std::time::Instant;

use linpods_dsp::{Chain, catalog, default_models_dir};

const RATE: usize = 48000;
const SECONDS: usize = 10;
const SYLLABLE: usize = RATE / 4; // 250 ms on, 250 ms off

fn speaking(i: usize) -> bool {
    (i / SYLLABLE).is_multiple_of(2)
}

/// Speech-like signal (a vowel per syllable with its formants, falling pitch contour with vibrato, glottal-like
/// -6 dB/octave harmonics, syllable envelope) and noise (white + low rumble), both at the AirPods' pre-gain level
/// (speech about -36 dBFS RMS, SNR about 5 dB).
fn signals() -> (Vec<f32>, Vec<f32>) {
    use std::f32::consts::PI;
    let n = RATE * SECONDS;
    // Formant frequencies and bandwidths of /a/, /e/, /i/, /o/, /u/.
    let vowels = [
        [(730.0f32, 90.0f32), (1090.0, 110.0), (2440.0, 170.0)],
        [(530.0, 60.0), (1840.0, 100.0), (2480.0, 120.0)],
        [(270.0, 60.0), (2290.0, 100.0), (3010.0, 120.0)],
        [(570.0, 70.0), (840.0, 80.0), (2410.0, 160.0)],
        [(300.0, 50.0), (870.0, 80.0), (2240.0, 150.0)],
    ];
    let mut phase = 0.0f32;
    let speech: Vec<f32> = (0..n)
        .map(|i| {
            let syllable = i / SYLLABLE;
            let pos = (i % SYLLABLE) as f32 / SYLLABLE as f32;
            let t = i as f32 / RATE as f32;
            let f0 = (150.0 + 15.0 * (syllable % 3) as f32) * (1.0 - 0.2 * pos) * (1.0 + 0.01 * (2.0 * PI * 5.5 * t).sin());
            phase = (phase + 2.0 * PI * f0 / RATE as f32) % (2.0 * PI * 1000.0);
            let formants = &vowels[(syllable / 2) % vowels.len()];
            let mut v = 0.0;
            for h in 1..=(7000.0 / f0) as usize {
                let f = f0 * h as f32;
                let resonance: f32 = formants.iter().map(|&(c, bw)| 1.0 / (1.0 + ((f - c) / bw).powi(2))).sum();
                v += (resonance + 0.01) / h as f32 * (phase * h as f32).sin();
            }
            let envelope = if speaking(i) { (PI * pos).sin().powf(0.3) } else { 0.0 };
            v * envelope
        })
        .collect();
    let mut seed = 0x2545_f491u32;
    let mut rumble = 0.0f32;
    let noise: Vec<f32> = (0..n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let white = seed as f32 / u32::MAX as f32 - 0.5;
            rumble = 0.995 * rumble + 0.05 * white;
            white + 2.0 * rumble
        })
        .collect();
    let scale = |x: &[f32], db: f32| {
        let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let g = 10f32.powf(db / 20.0) / rms;
        x.iter().map(|v| v * g).collect::<Vec<f32>>()
    };
    (scale(&speech, -36.0), scale(&noise, -41.0))
}

/// Mean power over the samples where `keep(i)` holds, skipping 40 ms at every speech edge.
fn power(x: &[f32], offset: usize, keep: impl Fn(bool) -> bool) -> f32 {
    let margin = RATE / 25;
    let (mut sum, mut count) = (0.0f64, 0usize);
    for i in RATE..x.len() - offset {
        let pos = i % SYLLABLE;
        if keep(speaking(i)) && pos > margin && pos < SYLLABLE - margin {
            sum += (x[i + offset] as f64).powi(2);
            count += 1;
        }
    }
    (sum / count.max(1) as f64) as f32
}

fn main() {
    let dir = default_models_dir();
    let c = catalog(&dir);
    let (speech, noise) = signals();
    let input: Vec<f32> = speech.iter().zip(&noise).map(|(s, n)| s + n).collect();
    let noise_in = power(&input, 0, |s| !s);
    let speech_in = power(&input, 0, |s| s);

    let mut runs: Vec<(String, &str, Option<&str>)> = Vec::new();
    for o in c.standard.iter().chain(&c.voice_isolation).chain(&c.wide_spectrum) {
        runs.push((o.id.clone(), o.id.as_str(), None));
    }
    for o in &c.enhancement {
        runs.push((format!("raw+{}", o.id), "raw", Some(o.id.as_str())));
    }

    println!("{:<26} {:>9} {:>10} {:>8} {:>9}", "option", "noise dB", "speech dB", "RTF", "delay ms");
    let mut ok = true;
    for (label, model, enhancement) in &runs {
        let mut chain = match Chain::new(&dir, model, *enhancement) {
            Ok(chain) => chain,
            Err(e) => {
                println!("{label:<26} FAILED: {e:#}");
                ok = false;
                continue;
            }
        };
        let mut output = input.clone();
        let start = Instant::now();
        for frame in output.chunks_mut(480) {
            chain.process(frame);
        }
        let rtf = start.elapsed().as_secs_f32() / SECONDS as f32;
        let finite = output.iter().all(|v| v.is_finite());
        let delay = (chain.latency_ms() * 48.0).round() as usize;
        let reduction = 10.0 * (noise_in / power(&output, delay, |s| !s).max(1e-20)).log10();
        let speech_change = 10.0 * (power(&output, delay, |s| s) / speech_in).log10();
        let pass = finite && rtf < 1.0;
        ok &= pass;
        println!(
            "{label:<26} {reduction:>9.1} {speech_change:>10.1} {rtf:>8.3} {:>9.1}{}",
            chain.latency_ms(),
            if pass { "" } else { "  FAIL" }
        );
    }
    // The whole WPods catalog: 2 standard, 10 voice isolation, 3 wide spectrum, 3 enhancements.
    if runs.len() != 18 {
        println!("catalog incomplete ({} of 18 options): run scripts/fetch-models.sh", runs.len());
        ok = false;
    }
    if ok {
        println!("ALL_OPTIONS_OK");
    }
}
