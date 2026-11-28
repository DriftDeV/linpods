// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! aap-probe: list connected AirPods, watch their state, dump the 0x58 mic stream, read proximity keys, scan adverts.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures::StreamExt;
use linpods_core::{Event, ProximityKeys, Session, connected_airpods, connected_airpods_stream, nearby};
use tokio::time::{Instant, sleep, timeout_at};

const USAGE: &str = "usage:
  aap-probe list [seconds]                    connected AirPods; with seconds, again on every D-Bus change
  aap-probe watch <addr>                      print every DeviceState
  aap-probe mic <addr> <out.bin> [seconds]    START, save 0x58 packets, STOP (default 10 s)
  aap-probe connect <addr>                    bring the audio link up (takes the AirPods from a phone)
  aap-probe disconnect <addr>                 drop the audio link
  aap-probe keys <addr>                       proximity keys, printed as <addr>=<irk hex>:<enc key hex>
  aap-probe nearby <seconds> [<addr>=<irk>:<enc>]...
                                              Apple proximity adverts; keys from `keys` resolve and decrypt
dump format: repeated [u32 LE length][complete AAP packet]";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["list"] => list().await,
        ["list", seconds] => match seconds.parse() {
            Ok(seconds) => follow(seconds).await,
            Err(_) => Err(anyhow!("seconds must be a whole number, got {seconds:?}")),
        },
        ["watch", addr] => watch(addr).await,
        ["mic", addr, out] => mic(addr, out, 10).await,
        ["mic", addr, out, seconds] => match seconds.parse() {
            Ok(seconds) => mic(addr, out, seconds).await,
            Err(_) => Err(anyhow::anyhow!("seconds must be a whole number, got {seconds:?}")),
        },
        ["connect", addr] => linpods_core::connect(addr).await,
        ["disconnect", addr] => linpods_core::disconnect(addr).await,
        ["keys", addr] => keys(addr).await,
        ["nearby", seconds, pairs @ ..] => match seconds.parse() {
            Ok(seconds) => scan(seconds, pairs).await,
            Err(_) => Err(anyhow!("seconds must be a whole number, got {seconds:?}")),
        },
        ["--help" | "-h" | "help"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn list() -> Result<()> {
    let devices = connected_airpods().await?;
    if devices.is_empty() {
        println!("no AirPods connected");
    }
    for device in devices {
        println!("{}  {}", device.address, device.name);
    }
    Ok(())
}

async fn follow(seconds: u64) -> Result<()> {
    let lists = connected_airpods_stream().await?;
    tokio::pin!(lists);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while let Ok(Some(devices)) = timeout_at(deadline, lists.next()).await {
        let shown: Vec<String> = devices.iter().map(|d| format!("{} {}", d.address, d.name)).collect();
        println!("connected: [{}]", shown.join(", "));
    }
    Ok(())
}

async fn watch(addr: &str) -> Result<()> {
    let (_session, mut events) = Session::open(addr).await?;
    while let Some(event) = events.recv().await {
        match event {
            Event::State(state) => println!("{state:?}"),
            Event::Conversation(level) => println!("conversation level {level}"),
            Event::MicPacket(_) => {}
            Event::Closed(reason) => bail!("session closed: {reason}"),
        }
    }
    Ok(())
}

async fn mic(addr: &str, out: &str, seconds: u64) -> Result<()> {
    let (session, mut events) = Session::open(addr).await?;
    let mut file = BufWriter::new(File::create(out).with_context(|| format!("cannot create {out}"))?);
    // The session resends START until audio comes (5 tries, 1 s apart).
    session.start_mic().await.context("START not written")?;
    let deadline = sleep(Duration::from_secs(seconds));
    tokio::pin!(deadline);
    let (mut packets, mut bytes) = (0u64, 0u64);
    let closed = loop {
        tokio::select! {
            _ = &mut deadline => break None,
            event = events.recv() => match event {
                Some(Event::MicPacket(packet)) => {
                    let length = u32::try_from(packet.len()).context("packet over 4 GiB")?;
                    file.write_all(&length.to_le_bytes())?;
                    file.write_all(&packet)?;
                    packets += 1;
                    bytes += packet.len() as u64;
                }
                Some(Event::State(_) | Event::Conversation(_)) => {}
                Some(Event::Closed(reason)) => break Some(reason),
                None => break Some("event channel ended".to_string()),
            },
        }
    };
    if closed.is_none() {
        session.stop_mic().await.context("STOP not written")?;
    }
    file.flush().with_context(|| format!("cannot write {out}"))?;
    println!("{packets} packets, {bytes} bytes -> {out}");
    if packets == 0 {
        eprintln!("no 0x58 audio: only H2 models stream it (Models.cs), or the AirPods ignored START");
    }
    match closed {
        Some(reason) => bail!("session closed: {reason}"),
        None => Ok(()),
    }
}

async fn keys(addr: &str) -> Result<()> {
    let (session, _events) = Session::open(addr).await?;
    let keys = session.proximity_keys().await?;
    println!("{addr}={}:{}", hex(&keys.irk), hex(&keys.enc_key));
    Ok(())
}

async fn scan(seconds: u64, pairs: &[&str]) -> Result<()> {
    let keys = pairs.iter().map(|pair| parse_pair(pair)).collect::<Result<Vec<_>>>()?;
    let adverts = nearby::scan(keys).await?;
    tokio::pin!(adverts);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut seen = 0u32;
    while let Ok(Some(advert)) = timeout_at(deadline, adverts.next()).await {
        seen += 1;
        let model = advert.model.map_or("unknown model", |m| m.name);
        let who = advert.address.as_deref().unwrap_or("unresolved");
        println!(
            "{who}  {model}  lid {}  elsewhere {}  {:?}",
            if advert.lid_open { "open" } else { "closed" },
            advert.connected_elsewhere,
            advert.batteries
        );
    }
    if seen == 0 {
        println!("none");
    }
    Ok(())
}

// "<addr>=<32 hex>:<32 hex>"
fn parse_pair(pair: &str) -> Result<(String, ProximityKeys)> {
    let parsed = pair.split_once('=').and_then(|(addr, keys)| {
        let (irk, enc_key) = keys.split_once(':')?;
        Some((addr.to_string(), ProximityKeys { irk: unhex(irk)?, enc_key: unhex(enc_key)? }))
    });
    parsed.with_context(|| format!("expected <addr>=<irk hex>:<enc key hex>, got {pair:?}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}
