//! Cross-platform microphone capture via `cpal`, software downsampling to 16 kHz mono 16-bit
//! little-endian PCM, and live RMS amplitude metering. Runs exclusively off the UI thread.

use std::f64::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use cpal::SampleFormat;
use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};

/// Target sample rate required by Gemini Live API (`audio/pcm;rate=16000`).
pub const TARGET_SAMPLE_RATE: u32 = 16_000;
/// 100 ms of 16 kHz mono 16-bit PCM = 1,600 samples = 3,200 bytes.
pub const CHUNK_SAMPLES: usize = 1_600;

/// One 100 ms chunk of captured 16 kHz mono PCM audio plus its normalized RMS meter (`0.0..=1.0`).
#[derive(Clone, Debug)]
pub struct AudioChunk {
    pub pcm_le: Vec<u8>,
    pub rms: f32,
}

/// Messages emitted from the audio capture callbacks to the voice session worker.
#[derive(Clone, Debug)]
pub enum CaptureEvent {
    /// Mono samples at the stream's own rate: resampling happens on the worker, not on the
    /// real-time audio thread.
    Samples(Vec<f32>),
    Error {
        severity: Severity,
        detail: String,
    },
}

/// What a stream error means for the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// The stream goes on: a glitch on a busy machine, or news of the route.
    Glitch,
    /// The stream has to be opened again.
    Reopen,
    /// No audio can follow; the words for why.
    Gone(&'static str),
}

pub fn severity(kind: cpal::ErrorKind) -> Severity {
    use cpal::ErrorKind as Kind;
    match kind {
        Kind::DeviceNotAvailable => Severity::Gone("Microphone disconnected."),
        Kind::PermissionDenied => Severity::Gone("GitViber lost access to the microphone."),
        Kind::HostUnavailable => Severity::Gone("The sound system stopped."),
        Kind::StreamInvalidated => Severity::Reopen,
        // Buffer under/overruns and the like. An unknown error that does end the audio shows
        // as silence, which the recorder watches for.
        _ => Severity::Glitch,
    }
}

/// What went wrong without ending a recording, counted for one line in the log.
#[derive(Default)]
pub struct CaptureStats {
    pub glitches: AtomicUsize,
    /// Buffers the worker was too far behind to take.
    pub dropped: AtomicUsize,
}

/// The callbacks' end of the channel.
#[derive(Clone)]
pub struct Feed {
    pub tx: mpsc::SyncSender<CaptureEvent>,
    pub stats: Arc<CaptureStats>,
}

impl Feed {
    pub fn samples(&self, mono: Vec<f32>) {
        if self.tx.try_send(CaptureEvent::Samples(mono)).is_err() {
            self.stats.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn error(&self, error: &cpal::Error) {
        match severity(error.kind()) {
            // Not sent: a burst of them must not crowd the audio out of the channel.
            Severity::Glitch => {
                self.stats.glitches.fetch_add(1, Ordering::Relaxed);
            }
            severity => {
                let _ = self.tx.try_send(CaptureEvent::Error {
                    severity,
                    detail: error.to_string(),
                });
            }
        }
    }
}

/// Interleaved frames averaged to mono.
fn mixdown<T: Copy>(interleaved: &[T], channels: usize, to_f32: impl Fn(T) -> f32) -> Vec<f32> {
    let channels = channels.max(1);
    interleaved
        .chunks_exact(channels)
        .map(|frame| {
            let sum: f32 = frame.iter().map(|&s| to_f32(s)).sum();
            (sum / channels as f32).clamp(-1.0, 1.0)
        })
        .collect()
}

fn from_i16(s: i16) -> f32 {
    f32::from(s) / 32768.0
}

fn from_u16(s: u16) -> f32 {
    (f32::from(s) - 32768.0) / 32768.0
}

fn from_i32(s: i32) -> f32 {
    s as f32 / 2_147_483_648.0
}

/// Lists available microphone input device names (system default first when present).
pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    let default_name = host
        .default_input_device()
        .and_then(|d| d.description().ok().map(|desc| desc.name().to_string()));
    let mut names: Vec<String> = host
        .input_devices()
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|d| d.description().ok().map(|desc| desc.name().to_string()))
        .collect();
    names.sort();
    names.dedup();
    if let Some(def) = default_name {
        names.retain(|n| n != &def);
        names.insert(0, def);
    }
    names
}

/// Above this, sound would fold down into the speech range when resampled to 16 kHz.
const CUTOFF_HZ: f64 = 7_200.0;
/// How fast the filter rolls off, from pass to stop.
const TRANSITION_HZ: f64 = 1_800.0;

/// A windowed-sinc low-pass run before downsampling, so that cymbals and other high sounds don't
/// land on top of speech.
struct LowPass {
    taps: Vec<f32>,
    /// The end of the last buffer, which the next one's first outputs still need.
    held: Vec<f32>,
}

impl LowPass {
    fn new(rate: f64) -> Self {
        // A Hamming window's length for this transition width; odd, to have a middle.
        let len = ((3.3 * rate / TRANSITION_HZ).ceil() as usize) | 1;
        let middle = (len / 2) as f64;
        let cutoff = CUTOFF_HZ / rate;
        let taps: Vec<f64> = (0..len)
            .map(|i| {
                let x = i as f64 - middle;
                let sinc = if x == 0.0 {
                    2.0 * cutoff
                } else {
                    (2.0 * PI * cutoff * x).sin() / (PI * x)
                };
                sinc * (0.54 - 0.46 * (2.0 * PI * i as f64 / (len - 1) as f64).cos())
            })
            .collect();
        let gain: f64 = taps.iter().sum();
        Self {
            taps: taps.into_iter().map(|t| (t / gain) as f32).collect(),
            held: vec![0.0; len - 1],
        }
    }

    /// As many samples out as in, late by half the filter (about a millisecond).
    fn run(&mut self, input: &[f32]) -> Vec<f32> {
        self.held.extend_from_slice(input);
        let out = self
            .held
            .windows(self.taps.len())
            .map(|w| w.iter().zip(&self.taps).map(|(a, b)| a * b).sum())
            .collect();
        self.held.drain(..self.held.len() + 1 - self.taps.len());
        out
    }
}

#[cfg(all(test, target_os = "macos"))]
impl Resampler {
    /// How it resampled before the low-pass, for the live check to compare.
    pub(crate) fn without_low_pass(mut self) -> Self {
        self.low_pass = None;
        self
    }
}

/// Stateful linear downsampler converting arbitrary native input rates & channels to 16 kHz mono
/// 16-bit signed PCM chunks.
pub struct Resampler {
    in_rate: f64,
    channels: usize,
    pos: f64,
    prev_mono: f32,
    has_prev: bool,
    pending: Vec<i16>,
    low_pass: Option<LowPass>,
}

impl Resampler {
    pub fn new(in_rate: u32, channels: u16) -> Self {
        Self {
            in_rate: f64::from(in_rate.max(1)),
            channels: usize::from(channels.max(1)),
            pos: 0.0,
            prev_mono: 0.0,
            has_prev: false,
            pending: Vec::with_capacity(CHUNK_SAMPLES * 2),
            low_pass: (in_rate > TARGET_SAMPLE_RATE).then(|| LowPass::new(f64::from(in_rate))),
        }
    }

    /// Pushes interleaved `f32` samples (`-1.0..=1.0`) and returns completed 100 ms `AudioChunk`s.
    pub fn push_f32(&mut self, interleaved: &[f32]) -> Vec<AudioChunk> {
        let mono = mixdown(interleaved, self.channels, |s| s);
        self.push_mono(&mono)
    }

    /// Pushes interleaved `i16` samples and returns completed 100 ms `AudioChunk`s.
    pub fn push_i16(&mut self, interleaved: &[i16]) -> Vec<AudioChunk> {
        let mono = mixdown(interleaved, self.channels, from_i16);
        self.push_mono(&mono)
    }

    /// Pushes interleaved `u16` samples and returns completed 100 ms `AudioChunk`s.
    pub fn push_u16(&mut self, interleaved: &[u16]) -> Vec<AudioChunk> {
        let mono = mixdown(interleaved, self.channels, from_u16);
        self.push_mono(&mono)
    }

    fn push_mono(&mut self, mono: &[f32]) -> Vec<AudioChunk> {
        if mono.is_empty() {
            return Vec::new();
        }
        let filtered;
        let mono = match &mut self.low_pass {
            Some(low_pass) => {
                filtered = low_pass.run(mono);
                &filtered[..]
            }
            None => mono,
        };
        let step = self.in_rate / f64::from(TARGET_SAMPLE_RATE);
        if (step - 1.0).abs() < 1e-6 {
            for &s in mono {
                self.pending.push(f32_to_i16(s));
            }
        } else {
            let mut idx = self.pos;
            let len = mono.len() as f64;
            while idx < len {
                let i = idx.floor() as isize;
                let frac = (idx - idx.floor()) as f32;
                let s0 = if i < 0 {
                    if self.has_prev {
                        self.prev_mono
                    } else {
                        mono[0]
                    }
                } else {
                    mono[i as usize]
                };
                let s1 = mono.get((i + 1).max(0) as usize).copied().unwrap_or(s0);
                let sample = s0 + (s1 - s0) * frac;
                self.pending.push(f32_to_i16(sample));
                idx += step;
            }
            self.pos = idx - len;
            self.prev_mono = *mono.last().unwrap_or(&0.0);
            self.has_prev = true;
        }
        self.drain_chunks()
    }

    /// Flushes any partial trailing samples as a final chunk when recording stops.
    pub fn flush(&mut self) -> Option<AudioChunk> {
        if self.pending.is_empty() {
            return None;
        }
        let samples = std::mem::take(&mut self.pending);
        Some(chunk_from_samples(&samples))
    }

    fn drain_chunks(&mut self) -> Vec<AudioChunk> {
        let mut out = Vec::new();
        while self.pending.len() >= CHUNK_SAMPLES {
            let chunk_samples: Vec<i16> = self.pending.drain(..CHUNK_SAMPLES).collect();
            out.push(chunk_from_samples(&chunk_samples));
        }
        out
    }
}

fn f32_to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// Computes a perceptually scaled RMS amplitude in `0.0..=1.0` for the voice waveform widget.
pub fn rms_level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let n = f64::from(s) / 32768.0;
            n * n
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    // Boost quiet conversational speech (~0.02..0.25 RMS) smoothly into 0..1.
    (rms * 4.5).sqrt().clamp(0.0, 1.0)
}

fn chunk_from_samples(samples: &[i16]) -> AudioChunk {
    let mut pcm_le = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        pcm_le.extend_from_slice(&s.to_le_bytes());
    }
    AudioChunk {
        pcm_le,
        rms: rms_level(samples),
    }
}

/// Running microphone capture stream; dropping stops capture immediately.
pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    sample_rate: u32,
    _stream: cpal::Stream,
}

impl AudioCapture {
    /// Starts capturing from `preferred_device` (or the OS default input device) at its native
    /// format and streams mono samples to `feed`. The error is a sentence for the user.
    pub fn start(preferred_device: Option<&str>, feed: Feed) -> Result<Self, String> {
        let failed = |e: cpal::Error| {
            eprintln!("gitviber: voice: couldn't open the microphone: {e}");
            match severity(e.kind()) {
                Severity::Gone(words) => words.to_string(),
                _ => "Couldn't start the microphone.".to_string(),
            }
        };
        let host = cpal::default_host();
        let device = preferred_device
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .and_then(|wanted| {
                host.input_devices().ok()?.find(|d| {
                    d.description()
                        .ok()
                        .is_some_and(|desc| desc.name() == wanted)
                })
            })
            .or_else(|| host.default_input_device())
            .ok_or_else(|| "No microphone found.".to_string())?;

        let default_cfg = device.default_input_config().map_err(failed)?;
        let sample_format = default_cfg.sample_format();
        let channels = usize::from(default_cfg.channels());
        let sample_rate = default_cfg.sample_rate();
        let config: cpal::StreamConfig = default_cfg.into();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_err = stop.clone();
        let feed_err = feed.clone();
        let err_fn = move |err: cpal::Error| {
            if !stop_err.load(Ordering::Relaxed) {
                feed_err.error(&err);
            }
        };

        let stop_cb = stop.clone();

        let stream = match sample_format {
            SampleFormat::F32 => device.build_input_stream(
                config,
                move |data: &[f32], _| {
                    if !stop_cb.load(Ordering::Relaxed) {
                        feed.samples(mixdown(data, channels, |s| s));
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                config,
                move |data: &[i16], _| {
                    if !stop_cb.load(Ordering::Relaxed) {
                        feed.samples(mixdown(data, channels, from_i16));
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                config,
                move |data: &[u16], _| {
                    if !stop_cb.load(Ordering::Relaxed) {
                        feed.samples(mixdown(data, channels, from_u16));
                    }
                },
                err_fn,
                None,
            ),
            // A raw ALSA device offering 16 and 32 bits is opened with 32.
            SampleFormat::I32 => device.build_input_stream(
                config,
                move |data: &[i32], _| {
                    if !stop_cb.load(Ordering::Relaxed) {
                        feed.samples(mixdown(data, channels, from_i32));
                    }
                },
                err_fn,
                None,
            ),
            other => {
                eprintln!("gitviber: voice: unsupported sample format {other:?}");
                return Err("This microphone's audio format isn't supported.".into());
            }
        }
        .map_err(failed)?;

        stream.play().map_err(failed)?;

        Ok(Self {
            stop,
            sample_rate,
            _stream: stream,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48khz_stereo_to_16khz_mono_chunks() {
        let mut r = Resampler::new(48_000, 2);
        // 100 ms at 48 kHz stereo = 4,800 frames = 9,600 interleaved samples -> 1 chunk of 1,600 samples.
        let input = vec![0.5_f32; 4_800 * 2];
        let chunks = r.push_f32(&input);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].pcm_le.len(), CHUNK_SAMPLES * 2);
        assert!(chunks[0].rms > 0.5);
    }

    #[test]
    fn thirty_two_bit_samples_fill_the_same_range_as_the_others() {
        assert_eq!(from_i32(0), 0.0);
        assert_eq!(from_i32(i32::MIN), -1.0);
        assert_eq!(from_i32(i32::MAX), 1.0);
        assert_eq!(from_i32(1 << 30), 0.5);
        assert_eq!(from_i32(-(1 << 30)), -0.5);
    }

    #[test]
    fn only_errors_that_end_the_audio_end_a_recording() {
        use cpal::ErrorKind as Kind;
        for kind in [
            Kind::Xrun,
            Kind::DeviceChanged,
            Kind::RealtimeDenied,
            Kind::DeviceBusy,
            Kind::BackendError,
        ] {
            assert_eq!(severity(kind), Severity::Glitch, "{kind:?}");
        }
        assert_eq!(severity(Kind::StreamInvalidated), Severity::Reopen);
        for kind in [Kind::DeviceNotAvailable, Kind::PermissionDenied] {
            assert!(matches!(severity(kind), Severity::Gone(_)), "{kind:?}");
        }
    }

    #[test]
    fn several_glitches_in_a_row_stay_quiet_and_are_counted() {
        let (tx, rx) = mpsc::sync_channel(1);
        let feed = Feed {
            tx,
            stats: Arc::default(),
        };
        for _ in 0..50 {
            feed.error(&cpal::Error::new(cpal::ErrorKind::Xrun));
        }
        assert!(rx.try_recv().is_err(), "nothing reaches the recorder");
        assert_eq!(feed.stats.glitches.load(Ordering::Relaxed), 50);
        // A full channel drops audio and says how often.
        feed.samples(vec![0.0]);
        feed.samples(vec![0.0]);
        assert_eq!(feed.stats.dropped.load(Ordering::Relaxed), 1);
    }

    /// The loudness of a second of `hz` at 48 kHz once resampled, against the input's.
    fn survives(hz: f64) -> f64 {
        let mut r = Resampler::new(48_000, 1);
        let tone: Vec<f32> = (0..48_000)
            .map(|i| (0.5 * (2.0 * PI * hz * i as f64 / 48_000.0).sin()) as f32)
            .collect();
        // In the capture's own small buffers: the filter carries over between them.
        let chunks: Vec<AudioChunk> = tone.chunks(512).flat_map(|b| r.push_f32(b)).collect();
        let out: Vec<f64> = chunks[1..]
            .iter()
            .flat_map(|c| c.pcm_le.as_chunks::<2>().0)
            .map(|b| f64::from(i16::from_le_bytes(*b)) / 32767.0)
            .collect();
        let rms = (out.iter().map(|s| s * s).sum::<f64>() / out.len() as f64).sqrt();
        rms / (0.5 / 2.0_f64.sqrt())
    }

    #[test]
    fn sound_above_8_khz_does_not_fold_into_speech() {
        for hz in [9_000.0, 10_000.0, 12_000.0, 15_000.0, 20_000.0] {
            assert!(survives(hz) < 0.01, "{hz}: {}", survives(hz));
        }
        for hz in [200.0, 1_000.0, 3_000.0, 6_000.0] {
            assert!((survives(hz) - 1.0).abs() < 0.05, "{hz}: {}", survives(hz));
        }
    }

    #[test]
    fn resamples_44100hz_mono_without_drift() {
        let mut r = Resampler::new(44_100, 1);
        // 1 second of 44.1 kHz mono -> ~10 chunks of 100 ms (16,000 samples total).
        let input = vec![0_i16; 44_100];
        let chunks = r.push_i16(&input);
        assert!(chunks.len() == 9 || chunks.len() == 10);
        assert_eq!(chunks[0].rms, 0.0);
    }
}
