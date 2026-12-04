//! The opening's sounds: Minecraft's own, read from this computer, never shipped with the
//! launcher. They come from a Horizon version's prepared resources (which copy the player's
//! vanilla sounds), else from a vanilla asset store (the official launcher's, `.minecraft`).
//! Without either, or with `HORIZON_NO_AUDIO` set, the opening is silent.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::rekindle_opening::{cues, REVEAL_SOUND};

type Cue = (Instant, &'static str, f32, f32);

/// Plays the opening's cues as its clock passes them.
pub struct Sound {
    tx: Sender<Cue>,
    cues: Vec<(f32, &'static str, f32, f32)>,
    next: usize,
    revealed: bool,
}

impl Sound {
    pub fn start() -> Option<Self> {
        if std::env::var_os("HORIZON_NO_AUDIO").is_some() {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("opening sound".into())
            .spawn(move || play(rx))
            .ok()?;
        let mut cues = cues();
        cues.sort_by(|a, b| a.0.total_cmp(&b.0));
        Some(Self {
            tx,
            cues,
            next: 0,
            revealed: false,
        })
    }

    /// The opening is `t` seconds in; `revealing` once the launcher starts to show.
    pub fn at(&mut self, t: f32, revealing: bool) {
        while let Some(&(at, name, pitch, volume)) = self.cues.get(self.next) {
            if at > t {
                break;
            }
            self.next += 1;
            // A cue long past (a stalled first frame) is dropped, not played late.
            if t - at < 0.15 {
                let _ = self.tx.send((Instant::now(), name, pitch, volume));
            }
        }
        if revealing && !self.revealed {
            self.revealed = true;
            let (name, pitch, volume) = REVEAL_SOUND;
            let _ = self.tx.send((Instant::now(), name, pitch, volume));
        }
    }
}

struct Clip {
    samples: Arc<Vec<f32>>,
    rate: u32,
}

struct Voice {
    samples: Arc<Vec<f32>>,
    pos: f64,
    step: f64,
    volume: f32,
}

fn play(rx: Receiver<Cue>) {
    let mut names: Vec<&str> = cues().into_iter().map(|c| c.1).collect();
    names.push(REVEAL_SOUND.0);
    names.sort_unstable();
    names.dedup();
    let clips: Vec<(&str, Clip)> = names
        .into_iter()
        .filter_map(|name| Some((name, decode(&find(name)?)?)))
        .collect();
    if clips.is_empty() {
        return;
    }
    let voices: Arc<Mutex<Vec<Voice>>> = Arc::default();
    let Some((_stream, out_rate)) = open(voices.clone()) else {
        return;
    };
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok((sent, name, pitch, volume)) => {
                if sent.elapsed() > Duration::from_millis(150) {
                    continue;
                }
                if let Some((_, clip)) = clips.iter().find(|c| c.0 == name) {
                    let voice = Voice {
                        samples: clip.samples.clone(),
                        pos: 0.,
                        step: f64::from(pitch) * f64::from(clip.rate) / f64::from(out_rate),
                        volume,
                    };
                    voices.lock().unwrap_or_else(|e| e.into_inner()).push(voice);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let quiet_by = Instant::now() + Duration::from_secs(4);
    // The opening is gone: let the last sounds ring out, then close the output.
    while Instant::now() < quiet_by && !voices.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The default output, mixing `voices` into every channel. Returns the stream (playing while
/// held) and its sample rate.
fn open(voices: Arc<Mutex<Vec<Voice>>>) -> Option<(cpal::Stream, u32)> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let device = cpal::default_host().default_output_device()?;
    let supported = device.default_output_config().ok()?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        return None;
    }
    let config: cpal::StreamConfig = supported.into();
    let channels = usize::from(config.channels).max(1);
    let rate = config.sample_rate.0;
    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _| {
                data.fill(0.);
                let mut voices = voices.lock().unwrap_or_else(|e| e.into_inner());
                for frame in data.chunks_mut(channels) {
                    let mut sum = 0.;
                    for v in voices.iter_mut() {
                        let i = v.pos as usize;
                        if i + 1 < v.samples.len() {
                            let f = (v.pos - i as f64) as f32;
                            sum += (v.samples[i] * (1. - f) + v.samples[i + 1] * f) * v.volume;
                        }
                        v.pos += v.step;
                    }
                    frame.fill(sum.clamp(-1., 1.));
                }
                voices.retain(|v| (v.pos as usize) + 1 < v.samples.len());
            },
            |_| {},
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some((stream, rate))
}

/// Where `name` (a path under `sounds/`, no extension) is on this computer.
fn find(name: &str) -> Option<PathBuf> {
    let file = format!("{name}.ogg");
    for tag in crate::backend::installed() {
        let path = crate::backend::resources(&tag)
            .join("assets/minecraft/sounds")
            .join(&file);
        if path.is_file() {
            return Some(path);
        }
    }
    let key = format!("minecraft/sounds/{file}");
    vanilla_stores()
        .iter()
        .find_map(|store| in_store(store, &key))
}

fn vanilla_stores() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        out.push(home.join("Library/Application Support/minecraft/assets"));
        out.push(home.join(".minecraft/assets"));
        // Mod development's Gradle plugins (ForgeGradle, NeoForm...) keep a store of their own.
        if let Ok(caches) = std::fs::read_dir(home.join(".gradle/caches")) {
            out.extend(caches.flatten().map(|e| e.path().join("assets")));
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        out.push(appdata.join(".minecraft/assets"));
    }
    out
}

/// `key`'s object in a vanilla asset store, by the newest index that lists it.
fn in_store(store: &Path, key: &str) -> Option<PathBuf> {
    let mut indexes: Vec<_> = std::fs::read_dir(store.join("indexes"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    indexes.sort_by_key(|p| std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok()));
    indexes.into_iter().find_map(|index| {
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(index).ok()?).ok()?;
        let hash = json["objects"][key]["hash"].as_str()?;
        let path = store.join("objects").join(hash.get(..2)?).join(hash);
        path.is_file().then_some(path)
    })
}

/// An Ogg Vorbis file, mixed down to one channel.
fn decode(path: &Path) -> Option<Clip> {
    use symphonia::core::{
        audio::SampleBuffer, codecs::DecoderOptions, formats::FormatOptions, io::MediaSourceStream,
        meta::MetadataOptions, probe::Hint,
    };
    let file = std::fs::File::open(path).ok()?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("ogg");
    let mut format = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?
        .format;
    let track = format.default_track()?;
    let (id, rate) = (track.id, track.codec_params.sample_rate?);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .ok()?;
    let mut samples = Vec::new();
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != id {
            continue;
        }
        let Ok(buffer) = decoder.decode(&packet) else {
            continue;
        };
        let spec = *buffer.spec();
        let channels = spec.channels.count().max(1);
        let mut buf = SampleBuffer::<f32>::new(buffer.capacity() as u64, spec);
        buf.copy_interleaved_ref(buffer);
        samples.extend(
            buf.samples()
                .chunks(channels)
                .map(|f| f.iter().sum::<f32>() / channels as f32),
        );
    }
    (!samples.is_empty()).then(|| Clip {
        samples: Arc::new(samples),
        rate,
    })
}
