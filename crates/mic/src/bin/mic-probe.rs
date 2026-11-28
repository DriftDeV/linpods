// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use linpods_mic::ducking::Ducker;
use linpods_mic::mixer::{Mixer, list_devices};
use linpods_mic::{VirtualMic, check_decoder, decode_dump, keep_alive};
use serde_json::Value;

const USAGE: &str = "usage:
  mic-probe check-decoder            open avdec_aac with the AirPods' AAC-ELD config
  mic-probe tone <seconds>           440 Hz sine through the linpods-mic PipeWire source
  mic-probe file <in.bin> <out.wav>  decode an `aap-probe mic` dump to a 48 kHz WAV
  mic-probe capture-test             on_capture follows pw-record opening and closing linpods-mic
  mic-probe processor-test           set_processor changes what pw-record gets from linpods-mic
  mic-probe mixer-test               list_devices, and a mixer loopback appears and goes with Drop
  mic-probe duck-test                ducking and keep_alive on real streams, volumes put back";

/// 440 Hz, -18 dBFS before the +12 dB gain, in 64 kHz frames of 480 samples sent 4 at a time every 30 ms, as the
/// AirPods send them, until `stop`.
fn play_tone(mic: &VirtualMic, stop: impl Fn() -> bool) -> Result<f64> {
    let start = Instant::now();
    let mut n: u64 = 0;
    let mut burst: u32 = 0;
    while !stop() {
        let frames: Vec<i16> = (0..4 * 480)
            .map(|i| {
                let t = (n + i) as f64 / 64_000.0;
                ((t * 440.0 * std::f64::consts::TAU).sin() * 4_096.0) as i16
            })
            .collect();
        for frame in frames.chunks(480) {
            mic.push_pcm(frame)?;
        }
        n += 4 * 480;
        burst += 1;
        if let Some(wait) =
            (start + Duration::from_millis(30) * burst).checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
    }
    Ok(n as f64 / 64_000.0)
}

/// A child process killed (and reaped) on drop.
struct Child(std::process::Child);

impl Child {
    fn spawn(command: &mut Command) -> Result<Child> {
        Ok(Child(
            command
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .with_context(|| format!("running {:?}", command.get_program()))?,
        ))
    }

    /// SIGINT, so pw-record finishes its file, then waits.
    fn interrupt(mut self) -> Result<()> {
        Command::new("kill")
            .args(["-INT", &self.0.id().to_string()])
            .status()
            .context("kill -INT")?;
        self.0.wait().context("waiting for the child")?;
        Ok(())
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A scratch directory under $HOME/.cache/tmp, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Scratch> {
        let home = std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME not set"))?;
        let dir = Path::new(&home)
            .join(".cache/tmp")
            .join(format!("linpods-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Scratch(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn pw_dump() -> Result<Vec<Value>> {
    let out = Command::new("pw-dump")
        .output()
        .context("running pw-dump")?;
    ensure!(out.status.success(), "pw-dump failed");
    match serde_json::from_slice(&out.stdout).context("parsing pw-dump")? {
        Value::Array(objects) => Ok(objects),
        _ => bail!("pw-dump did not print an array"),
    }
}

fn prop<'a>(object: &'a Value, key: &str) -> Option<&'a str> {
    object["info"]["props"][key].as_str()
}

fn node<'a>(dump: &'a [Value], name: &str) -> Option<&'a Value> {
    dump.iter()
        .find(|o| o["type"] == "PipeWire:Interface:Node" && prop(o, "node.name") == Some(name))
}

fn id(object: &Value) -> Option<u64> {
    object["id"].as_u64()
}

/// A link from node `from` to node `to`.
fn linked(dump: &[Value], from: u64, to: u64) -> bool {
    dump.iter().any(|o| {
        o["type"] == "PipeWire:Interface:Link"
            && o["info"]["output-node-id"].as_u64() == Some(from)
            && o["info"]["input-node-id"].as_u64() == Some(to)
    })
}

fn volumes(object: &Value) -> Option<Vec<f64>> {
    object["info"]["params"]["Props"]
        .as_array()?
        .iter()
        .find_map(|p| p["channelVolumes"].as_array())
        .map(|v| v.iter().filter_map(Value::as_f64).collect::<Vec<_>>())
        .filter(|v| !v.is_empty())
}

/// Polls pw-dump until `check` holds (Ok(Some)), for up to 5 s.
fn wait_for<T>(what: &str, check: impl Fn(&[Value]) -> Option<T>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(found) = check(&pw_dump()?) {
            return Ok(found);
        }
        ensure!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn default_sink(dump: &[Value]) -> Option<String> {
    dump.iter()
        .filter(|o| o["type"] == "PipeWire:Interface:Metadata")
        .filter_map(|o| o["metadata"].as_array())
        .flatten()
        .find(|m| m["key"] == "default.audio.sink")
        .and_then(|m| m["value"]["name"].as_str())
        .map(str::to_owned)
}

fn capture_test() -> Result<()> {
    let mic = VirtualMic::new("linpods capture test")?;
    let (tx, rx) = mpsc::channel();
    mic.on_capture(move |capturing| {
        let _ = tx.send(capturing);
    })?;
    if let Ok(capturing) = rx.recv_timeout(Duration::from_millis(500)) {
        bail!("capture reported ({capturing}) before anything recorded");
    }
    let recorder = Child::spawn(Command::new("pw-record").args(["--target", "linpods-mic", "-"]))?;
    let started = rx.recv_timeout(Duration::from_secs(5));
    ensure!(
        started == Ok(true),
        "no capture start while pw-record ran ({started:?})"
    );
    println!("capture started");
    drop(recorder);
    let stopped = rx.recv_timeout(Duration::from_secs(5));
    ensure!(
        stopped == Ok(false),
        "no capture stop after pw-record ended ({stopped:?})"
    );
    println!("capture stopped");
    println!("CAPTURE_OK");
    Ok(())
}

/// Highest |sample| of a mono s16 WAV.
fn wav_peak(path: &Path) -> Result<i32> {
    let wav = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let data = wav
        .windows(4)
        .position(|w| w == b"data")
        .ok_or_else(|| anyhow!("no data chunk in {}", path.display()))?
        + 8;
    let samples: Vec<i32> = wav[data.min(wav.len())..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| i32::from(i16::from_le_bytes(b)).abs())
        .collect();
    ensure!(
        samples.len() > 24_000,
        "only {} samples recorded",
        samples.len()
    );
    Ok(samples.into_iter().max().unwrap_or(0))
}

/// Records 1.5 s from linpods-mic with pw-record and returns the peak.
fn record_peak(dir: &Path, name: &str) -> Result<i32> {
    let file = dir.join(name);
    let recorder = Child::spawn(
        Command::new("pw-record")
            .args([
                "--target",
                "linpods-mic",
                "--rate",
                "48000",
                "--channels",
                "1",
                "--format",
                "s16",
            ])
            .arg(&file),
    )?;
    std::thread::sleep(Duration::from_millis(1500));
    recorder.interrupt()?;
    wav_peak(&file)
}

fn processor_test() -> Result<()> {
    let scratch = Scratch::new()?;
    let mic = VirtualMic::new("linpods processor test")?;
    let stop = AtomicBool::new(false);
    let (plain, zeroed, halved) = std::thread::scope(|s| {
        let tone = s.spawn(|| play_tone(&mic, || stop.load(Ordering::Relaxed)));
        let peaks = (|| {
            let settle = || std::thread::sleep(Duration::from_millis(300));
            settle();
            let plain = record_peak(&scratch.0, "plain.wav")?;
            mic.set_processor(Some(Box::new(|frame: &mut [f32]| frame.fill(0.0))));
            settle();
            let zeroed = record_peak(&scratch.0, "zeroed.wav")?;
            // Swapped while running.
            mic.set_processor(Some(Box::new(|frame: &mut [f32]| {
                frame.iter_mut().for_each(|s| *s *= 0.5)
            })));
            settle();
            let halved = record_peak(&scratch.0, "halved.wav")?;
            mic.set_processor(None);
            Ok::<_, anyhow::Error>((plain, zeroed, halved))
        })();
        stop.store(true, Ordering::Relaxed);
        let played = tone.join().map_err(|_| anyhow!("tone thread panicked"))?;
        played?;
        peaks
    })?;
    println!("PEAK plain {plain}, zeroing processor {zeroed}, halving processor {halved}");
    ensure!(plain > 4_000, "the tone did not come through ({plain})");
    ensure!(zeroed == 0, "zeroing processor not applied (PEAK {zeroed})");
    let ratio = f64::from(halved) / f64::from(plain);
    ensure!(
        (0.4..0.6).contains(&ratio),
        "halving processor gave {ratio:.2} of the level"
    );
    println!("PROCESSOR_OK");
    Ok(())
}

fn mixer_test() -> Result<()> {
    let mic = VirtualMic::new("linpods mixer test")?;
    wait_for("linpods-mic", |dump| node(dump, "linpods-mic").map(|_| ()))?;
    let devices = list_devices()?;
    let dump = pw_dump()?;
    for d in &devices {
        let n =
            node(&dump, &d.id).ok_or_else(|| anyhow!("listed {} is not a PipeWire node", d.id))?;
        let class = prop(n, "media.class").unwrap_or_default();
        ensure!(
            class.starts_with(if d.input {
                "Audio/Source"
            } else {
                "Audio/Sink"
            }),
            "{} listed as input={} but is {class}",
            d.id,
            d.input
        );
    }
    let inputs = devices.iter().filter(|d| d.input).count();
    println!(
        "{} devices: {inputs} inputs, {} outputs",
        devices.len(),
        devices.len() - inputs
    );
    ensure!(
        devices.iter().any(|d| d.id == "linpods-mic" && d.input),
        "linpods-mic not listed"
    );
    ensure!(devices.iter().any(|d| !d.input), "no outputs listed");
    let target = default_sink(&dump).ok_or_else(|| anyhow!("no default sink"))?;
    let mixer = Mixer::new(&target)?;
    ensure!(
        mixer.set(&target, 0.5, true).is_err(),
        "mixer looped its own sink"
    );
    // Volume 0: the loopback exists but nothing is heard.
    mixer.set("linpods-mic", 0.0, true)?;
    wait_for("the mixer loopback", |dump| {
        let mic = id(node(dump, "linpods-mic")?)?;
        let input = id(node(dump, "linpods-mixer-in")?)?;
        let output = id(node(dump, "linpods-mixer")?)?;
        let sink = id(node(dump, &target)?)?;
        (linked(dump, mic, input) && linked(dump, output, sink)).then_some(())
    })?;
    println!("loopback linpods-mic -> {target} linked");
    mixer.set("linpods-mic", 0.0, true)?;
    drop(mixer);
    wait_for("the loopback to go", |dump| {
        (node(dump, "linpods-mixer-in").is_none() && node(dump, "linpods-mixer").is_none())
            .then_some(())
    })?;
    drop(mic);
    println!("loopback removed");
    println!("MIXER_OK");
    Ok(())
}

/// 20 s of silence, 48 kHz mono s16.
fn silent_wav(path: &Path) -> Result<()> {
    let data_len: u32 = 48_000 * 2 * 20;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    for field in [16u32, 1 | 1 << 16, 48_000, 96_000, 2 | 16 << 16] {
        wav.extend_from_slice(&field.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(44 + data_len as usize, 0);
    std::fs::write(path, wav).with_context(|| format!("writing {}", path.display()))
}

fn close(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 0.002)
}

fn duck_test() -> Result<()> {
    let scratch = Scratch::new()?;
    let target = default_sink(&pw_dump()?).ok_or_else(|| anyhow!("no default sink"))?;
    let keep = keep_alive(&target)?;
    let keep_volumes = wait_for("the keep-alive stream", |dump| {
        let keep = node(dump, "linpods-keepalive")?;
        linked(dump, id(keep)?, id(node(dump, &target)?)?).then(|| volumes(keep))?
    })?;
    println!("keep-alive playing into {target}");
    let file = scratch.0.join("silence.wav");
    silent_wav(&file)?;
    let player = Child::spawn(
        Command::new("pw-play")
            .args(["--target", &target, "-P", "{ node.name = ducktest-play }"])
            .arg(&file),
    )?;
    let before = wait_for("the test stream", |dump| {
        volumes(node(dump, "ducktest-play")?)
    })?;
    let ducker = Ducker::new();
    ducker.duck(50)?;
    let dump = pw_dump()?;
    let ducked = node(&dump, "ducktest-play").and_then(volumes);
    let kept = node(&dump, "linpods-keepalive").and_then(volumes);
    println!("test stream {before:?} -> ducked {ducked:?}");
    let expected: Vec<f64> = before.iter().map(|v| v * 0.125).collect();
    ensure!(
        ducked.as_deref().is_some_and(|d| close(d, &expected)),
        "not ducked to 50 % (want {expected:?})"
    );
    ensure!(
        kept == Some(keep_volumes.clone()),
        "keep-alive volume touched: {kept:?}"
    );
    ducker.restore()?;
    let restored = node(&pw_dump()?, "ducktest-play").and_then(volumes);
    println!("restored {restored:?}");
    ensure!(
        restored.as_deref().is_some_and(|r| close(r, &before)),
        "not restored"
    );
    drop(player);
    drop(keep);
    wait_for("the keep-alive stream to go", |dump| {
        node(dump, "linpods-keepalive").is_none().then_some(())
    })?;
    println!("keep-alive stopped");
    println!("DUCK_OK");
    Ok(())
}

fn run(args: &[String]) -> Result<()> {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["check-decoder"] => {
            check_decoder()?;
            println!("decoder ok");
        }
        ["tone", seconds] => {
            let seconds: f64 = seconds.parse().context("seconds must be a number")?;
            let mic = VirtualMic::new("linpods test tone")?;
            let start = Instant::now();
            let played = play_tone(&mic, || start.elapsed().as_secs_f64() >= seconds)?;
            println!("tone done: {played:.1} s");
        }
        ["file", input, output] => {
            let (packets, aus) = decode_dump(Path::new(input), Path::new(output))?;
            println!(
                "{packets} packets, {aus} AUs ({:.2} s) -> {output}",
                aus as f64 * 0.0075
            );
        }
        ["capture-test"] => capture_test()?,
        ["processor-test"] => processor_test()?,
        ["mixer-test"] => mixer_test()?,
        ["duck-test"] => duck_test()?,
        ["--help" | "-h" | "help"] => println!("{USAGE}"),
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mic-probe: {e:#}");
            ExitCode::FAILURE
        }
    }
}
