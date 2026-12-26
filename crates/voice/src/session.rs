//! High-level dictation session orchestrator: combines microphone capture, a 1.5 s pre-roll
//! buffer, runaway-duration guard, Gemini Live streaming with automatic batch fallback, and
//! clean cancellation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::audio::{
    AudioCapture, AudioChunk, CaptureEvent, CaptureStats, Feed, Resampler, Severity,
};
use crate::gemini::{
    LiveTranscript, LiveUpdate, TranscribeOptions, VoiceModel, run_live_stream,
    transcribe_batch_pcm,
};

/// Hard cap on a single continuous recording to protect against runaway API spend.
pub const DEFAULT_MAX_DURATION: Duration = Duration::from_secs(5 * 60);
/// Maximum PCM kept in memory for retry / fallback (~5 min at 32 KB/s ≈ 9.6 MB).
const MAX_BUFFERED_PCM_BYTES: usize = 32_000 * 300;
/// Threshold below which a chunk counts as silence (`0.0..=1.0` scaled RMS).
const SILENCE_RMS: f32 = 0.035;
/// After Stop: how long to wait for a Live connection that isn't up, and for one that is.
const CONNECT_WAIT: Duration = Duration::from_secs(3);
const LIVE_WAIT: Duration = Duration::from_secs(12);
/// A microphone that delivers nothing for this long has stopped, whether or not it said so.
const AUDIO_STALL: Duration = Duration::from_secs(4);

/// Events streamed from a running [`VoiceSession`] to the UI overlay.
#[derive(Clone, Debug)]
pub enum VoiceEvent {
    Connecting,
    Listening,
    Level(f32),
    Interim(String),
    Transcript(String),
    Finalizing,
    /// Dictation finished cleanly with the full transcript (may be empty on silence).
    Finished(String),
    /// Something broke off and `text` is what could be saved: to be offered, not inserted.
    Salvaged {
        text: String,
        warning: String,
    },
    /// Cancelled by the user; nothing should be inserted.
    Cancelled,
    /// Recoverable error message (API key, mic, network).
    Error(String),
    /// The recording couldn't be transcribed; it is handed back to be tried again.
    Untranscribed {
        message: String,
        pcm: Arc<Vec<u8>>,
    },
}

/// Handle to an active dictation session. Call [`stop_and_commit`] to finalize or [`cancel`] to
/// discard immediately.
pub struct VoiceSession {
    stop_flag: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
    events_rx: mpsc::Receiver<VoiceEvent>,
    worker: Option<JoinHandle<()>>,
}

impl VoiceSession {
    /// Starts capturing audio immediately and connects to Gemini off the UI thread.
    pub fn start(
        opts: TranscribeOptions,
        preferred_device: Option<String>,
        max_duration: Duration,
    ) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let (events_tx, events_rx) = mpsc::channel::<VoiceEvent>();

        let stop_w = stop_flag.clone();
        let cancel_w = cancel_flag.clone();
        let worker = thread::Builder::new()
            .name("gitviber-voice".into())
            .spawn(move || {
                run_session_worker(
                    opts,
                    preferred_device,
                    max_duration,
                    stop_w,
                    cancel_w,
                    events_tx,
                );
            })
            .ok();

        Self {
            stop_flag,
            cancel_flag,
            events_rx,
            worker,
        }
    }

    /// Transcribes a recording that failed to go through, without the microphone.
    pub fn retry(opts: TranscribeOptions, pcm: Arc<Vec<u8>>) -> Self {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let (events_tx, events_rx) = mpsc::channel::<VoiceEvent>();
        let cancel = cancel_flag.clone();
        let worker = thread::Builder::new()
            .name("gitviber-voice".into())
            .spawn(move || {
                let _ = events_tx.send(VoiceEvent::Finalizing);
                let outcome = transcribe_batch_pcm(&opts, &pcm, None).map(|text| (text, None));
                let _ = events_tx.send(if cancel.load(Ordering::Relaxed) {
                    VoiceEvent::Cancelled
                } else {
                    last_event(outcome, None, pcm)
                });
            })
            .ok();
        Self {
            stop_flag: Arc::new(AtomicBool::new(true)),
            cancel_flag,
            events_rx,
            worker,
        }
    }

    /// Stops recording and finalizes transcription.
    pub fn stop_and_commit(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    /// Cancels recording immediately without inserting any text.
    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    /// Drains all pending [`VoiceEvent`]s without blocking the UI thread.
    pub fn poll_events(&self) -> Vec<VoiceEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.events_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

impl Drop for VoiceSession {
    fn drop(&mut self) {
        self.cancel();
        let _ = self.worker.take();
    }
}

fn run_session_worker(
    opts: TranscribeOptions,
    preferred_device: Option<String>,
    max_duration: Duration,
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    ui_tx: mpsc::Sender<VoiceEvent>,
) {
    let _ = ui_tx.send(VoiceEvent::Connecting);

    // Bounded, in buffers of about 10 ms: some ten seconds of a stalled worker.
    let (cap_tx, cap_rx) = mpsc::sync_channel::<CaptureEvent>(1024);
    let mut mic = DeviceMic {
        device: preferred_device,
        feed: Feed {
            tx: cap_tx,
            stats: Arc::default(),
        },
        capture: None,
    };
    let rate = match mic.open() {
        Ok(rate) => rate,
        Err(err) => {
            let _ = ui_tx.send(VoiceEvent::Error(err));
            return;
        }
    };

    let mut recording = Recording::default();

    // Enter Listening immediately once the microphone is live so the waveform, timer, and stop
    // button are always responsive even if Gemini Live WebSocket is still connecting or falls back.
    let _ = ui_tx.send(VoiceEvent::Listening);

    // Live mode: stream while recording, buffering PCM locally for the batch fallback.
    let live = opts.model.is_live().then(|| {
        let (ws_tx, ws_rx) = mpsc::sync_channel::<AudioChunk>(64);
        let (done_tx, done_rx) = mpsc::channel();
        let connected = Arc::new(AtomicBool::new(false));
        let opts_ws = opts.clone();
        let ui_ws = ui_tx.clone();
        let cancel_ws = cancel.clone();
        let connected_ws = connected.clone();
        let _ = thread::Builder::new()
            .name("gitviber-voice-ws".into())
            .spawn(move || {
                let result = run_live_stream(&opts_ws, &ws_rx, &cancel_ws, |update| {
                    if cancel_ws.load(Ordering::Relaxed) {
                        return;
                    }
                    match update {
                        LiveUpdate::Connected => connected_ws.store(true, Ordering::Relaxed),
                        LiveUpdate::Interim(t) => {
                            let _ = ui_ws.send(VoiceEvent::Interim(t));
                        }
                        LiveUpdate::Final(t) => {
                            let _ = ui_ws.send(VoiceEvent::Transcript(t));
                        }
                    }
                });
                let _ = done_tx.send(result);
            });
        (ws_tx, done_rx, connected)
    });
    let (mut ws_tx, done) = match live {
        Some((ws_tx, done_rx, connected)) => (Some(ws_tx), Some((done_rx, connected))),
        None => (None, None),
    };
    let mut ws_dropped = false;
    let mut take = |chunk: AudioChunk| {
        let _ = ui_tx.send(VoiceEvent::Level(chunk.rms));
        recording.push(&chunk);
        if ws_tx.as_ref().is_some_and(|tx| tx.try_send(chunk).is_err()) {
            ws_tx = None;
            ws_dropped = true;
        }
    };

    let limits = Limits {
        max_duration,
        stall: AUDIO_STALL,
    };
    let lost = record(&mut mic, rate, &cap_rx, &stop, limits, &mut take);
    log_stats(&mic.feed.stats);
    drop(ws_tx);

    if cancel.load(Ordering::Relaxed) {
        let _ = ui_tx.send(VoiceEvent::Cancelled);
        return;
    }
    let outcome = if let Some((done, connected)) = done {
        let _ = ui_tx.send(VoiceEvent::Finalizing);
        let live = wait_for_live(&done, &connected, &cancel);
        if cancel.load(Ordering::Relaxed) {
            let _ = ui_tx.send(VoiceEvent::Cancelled);
            return;
        }
        choose_transcript(live, ws_dropped, &recording, |pcm| {
            transcribe_batch_pcm(&opts, pcm, Some(VoiceModel::Gemini25Flash))
        })
    } else if !recording.has_words() {
        Ok((String::new(), None))
    } else {
        // Batch mode (Gemini 2.5 Flash or Gemini 2.5 Pro): transcribe once.
        let _ = ui_tx.send(VoiceEvent::Finalizing);
        transcribe_batch_pcm(&opts, &recording.pcm, None).map(|text| (text, None))
    };
    let _ = ui_tx.send(last_event(outcome, lost, Arc::new(recording.pcm)));
}

/// The audio kept for the batch fallback, and whether any of it was more than silence.
#[derive(Default)]
struct Recording {
    pcm: Vec<u8>,
    saw_speech: bool,
}

impl Recording {
    fn push(&mut self, chunk: &AudioChunk) {
        self.saw_speech |= chunk.rms >= SILENCE_RMS;
        if self.pcm.len() + chunk.pcm_le.len() <= MAX_BUFFERED_PCM_BYTES {
            self.pcm.extend_from_slice(&chunk.pcm_le);
        }
    }

    fn has_words(&self) -> bool {
        self.saw_speech && self.pcm.len() >= 3_200
    }
}

/// The microphone as the recorder drives it.
trait Mic {
    /// Opens the stream and returns its sample rate, or says in a sentence why it couldn't.
    fn open(&mut self) -> Result<u32, String>;
    fn close(&mut self);
}

struct DeviceMic {
    device: Option<String>,
    feed: Feed,
    capture: Option<AudioCapture>,
}

impl Mic for DeviceMic {
    fn open(&mut self) -> Result<u32, String> {
        let capture = AudioCapture::start(self.device.as_deref(), self.feed.clone())?;
        let rate = capture.sample_rate();
        self.capture = Some(capture);
        Ok(rate)
    }

    fn close(&mut self) {
        self.capture = None;
    }
}

#[derive(Clone, Copy)]
struct Limits {
    max_duration: Duration,
    stall: Duration,
}

/// Feeds the open microphone's audio to `take` until Stop, the length cap or the loss of the
/// microphone, opening it once more if that may help. Returns why it was lost: what was captured
/// until then still counts. Closes the microphone and takes all it had delivered.
fn record(
    mic: &mut impl Mic,
    rate: u32,
    events: &mpsc::Receiver<CaptureEvent>,
    stop: &AtomicBool,
    limits: Limits,
    mut take: impl FnMut(AudioChunk),
) -> Option<&'static str> {
    const SILENT: &str = "The microphone stopped sending audio.";
    let started = Instant::now();
    let mut heard = started;
    let mut reopened = false;
    let mut resampler = Resampler::new(rate, 1);
    let lost = loop {
        if stop.load(Ordering::Relaxed) || started.elapsed() >= limits.max_duration {
            break None;
        }
        let problem = match events.recv_timeout(Duration::from_millis(30)) {
            Ok(CaptureEvent::Samples(samples)) => {
                heard = Instant::now();
                resampler.push_f32(&samples).into_iter().for_each(&mut take);
                continue;
            }
            Ok(CaptureEvent::Error { severity, detail }) => {
                eprintln!("gitviber: voice: microphone: {detail}");
                match severity {
                    Severity::Glitch => continue,
                    Severity::Reopen => SILENT,
                    Severity::Gone(words) => break Some(words),
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) if heard.elapsed() >= limits.stall => SILENT,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
        };
        if reopened {
            break Some(problem);
        }
        reopened = true;
        mic.close();
        finish_stream(&mut resampler, events, &mut take);
        match mic.open() {
            Ok(rate) => {
                resampler = Resampler::new(rate, 1);
                heard = Instant::now();
            }
            Err(_) => break Some(problem),
        }
    };
    mic.close();
    finish_stream(&mut resampler, events, &mut take);
    lost
}

/// What a closed stream left behind: its queued buffers and the last partial chunk.
fn finish_stream(
    resampler: &mut Resampler,
    events: &mpsc::Receiver<CaptureEvent>,
    take: &mut impl FnMut(AudioChunk),
) {
    while let Ok(event) = events.try_recv() {
        if let CaptureEvent::Samples(samples) = event {
            resampler
                .push_f32(&samples)
                .into_iter()
                .for_each(&mut *take);
        }
    }
    resampler.flush().into_iter().for_each(take);
}

fn log_stats(stats: &CaptureStats) {
    let glitches = stats.glitches.load(Ordering::Relaxed);
    let dropped = stats.dropped.load(Ordering::Relaxed);
    if glitches + dropped > 0 {
        eprintln!("gitviber: voice: {glitches} audio glitches, {dropped} buffers dropped");
    }
}

/// The stream's result, or None when it is taking too long to be worth waiting for. Its thread
/// is left to end by itself: a connect that hangs has no timeout of its own.
fn wait_for_live(
    done: &mpsc::Receiver<Result<LiveTranscript, String>>,
    connected: &AtomicBool,
    cancel: &AtomicBool,
) -> Option<Result<LiveTranscript, String>> {
    let since = Instant::now();
    loop {
        match done.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => return Some(result),
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let waited = since.elapsed();
        if cancel.load(Ordering::Relaxed)
            || waited >= LIVE_WAIT
            || (waited >= CONNECT_WAIT && !connected.load(Ordering::Relaxed))
        {
            return None;
        }
    }
}

/// A finished dictation's text, and what to warn of when some of it may be missing: the live
/// stream's when it got every word, else the whole recording's, else what the stream did get.
fn choose_transcript(
    live: Option<Result<LiveTranscript, String>>,
    dropped: bool,
    recording: &Recording,
    batch: impl FnOnce(&[u8]) -> Result<String, String>,
) -> Result<(String, Option<String>), String> {
    let live = live.unwrap_or_else(|| Err("Gemini Live didn't answer in time.".into()));
    match &live {
        Ok(t) if !dropped && (t.complete || !recording.saw_speech) => {
            return Ok((t.text.clone(), None));
        }
        _ => {}
    }
    if !recording.has_words() {
        return Ok((String::new(), None));
    }
    batch(&recording.pcm)
        .map(|text| (text, None))
        .or_else(|err| match live {
            Ok(t) if !t.text.is_empty() => {
                Ok((t.text, Some(format!("Some words may be missing. {err}"))))
            }
            _ => Err(err),
        })
}

/// What the overlay is told last.
fn last_event(
    outcome: Result<(String, Option<String>), String>,
    lost: Option<&str>,
    pcm: Arc<Vec<u8>>,
) -> VoiceEvent {
    match (outcome, lost) {
        (Ok((text, _)), Some(lost)) if text.trim().is_empty() => VoiceEvent::Error(lost.into()),
        (Ok((text, _)), Some(lost)) => VoiceEvent::Salvaged {
            text,
            warning: format!("{lost} Kept what you said until then."),
        },
        (Ok((text, Some(warning))), None) => VoiceEvent::Salvaged { text, warning },
        (Ok((text, None)), None) => VoiceEvent::Finished(text),
        (Err(error), lost) => VoiceEvent::Untranscribed {
            message: match lost {
                Some(lost) => format!("{lost} {error}"),
                None => error,
            },
            pcm,
        },
    }
}

/// Sanitizes dictated text before inserting into a terminal pane: strips ANSI/control characters
/// and collapses newlines to spaces so voice input never accidentally executes a shell command.
pub fn sanitize_for_terminal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = false;
    for ch in text.chars() {
        if matches!(ch, '\x1b' | '\u{9b}' | '\0') {
            continue;
        }
        if matches!(ch, '\r' | '\n' | '\t') {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        prev_space = ch == ' ';
        out.push(ch);
    }
    out.trim().to_string()
}

/// Dictated text for a text field: control characters stripped, line breaks kept where the field
/// takes them and turned into single spaces where it doesn't.
pub fn sanitize_for_field(text: &str, multi_line: bool) -> String {
    if !multi_line {
        return sanitize_for_terminal(text);
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let kept: String = text
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    kept.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loud() -> AudioChunk {
        AudioChunk {
            pcm_le: vec![1; 3_200],
            rms: 0.5,
        }
    }

    /// A microphone fed by the test: each `open` queues the next of `streams`.
    struct FakeMic {
        feed: Feed,
        streams: Vec<Vec<Option<cpal::ErrorKind>>>,
        opened: usize,
    }

    impl Mic for FakeMic {
        fn open(&mut self) -> Result<u32, String> {
            if self.streams.is_empty() {
                return Err("No microphone found.".into());
            }
            self.opened += 1;
            // None is 100 ms of speech, Some an error from the audio system.
            for event in self.streams.remove(0) {
                match event {
                    None => self.feed.samples(vec![0.5; 1_600]),
                    Some(kind) => self.feed.error(&cpal::Error::new(kind)),
                }
            }
            Ok(16_000)
        }

        fn close(&mut self) {}
    }

    /// Records from `streams` until the microphone is lost or `stall` passes twice.
    fn recorded(
        streams: Vec<Vec<Option<cpal::ErrorKind>>>,
    ) -> (usize, Option<&'static str>, usize) {
        let (tx, rx) = mpsc::sync_channel(64);
        let mut mic = FakeMic {
            feed: Feed {
                tx,
                stats: Arc::default(),
            },
            streams,
            opened: 0,
        };
        let rate = mic.open().unwrap();
        let limits = Limits {
            max_duration: Duration::from_millis(600),
            stall: Duration::from_millis(100),
        };
        let mut chunks = 0;
        let lost = record(&mut mic, rate, &rx, &AtomicBool::new(false), limits, |_| {
            chunks += 1
        });
        (chunks, lost, mic.opened)
    }

    #[test]
    fn glitches_keep_the_session_and_all_of_its_audio() {
        let glitch = Some(cpal::ErrorKind::Xrun);
        let (tx, rx) = mpsc::sync_channel(64);
        let feed = Feed {
            tx,
            stats: Arc::default(),
        };
        feed.samples(vec![0.5; 1_600]);
        for _ in 0..5 {
            feed.error(&cpal::Error::new(glitch.unwrap()));
        }
        feed.samples(vec![0.5; 1_600]);
        let stop = AtomicBool::new(false);
        let mut mic = FakeMic {
            feed: feed.clone(),
            streams: Vec::new(),
            opened: 0,
        };
        let limits = Limits {
            max_duration: Duration::from_millis(100),
            stall: AUDIO_STALL,
        };
        let mut recording = Recording::default();
        let lost = record(&mut mic, 16_000, &rx, &stop, limits, |c| recording.push(&c));
        assert_eq!(lost, None);
        assert_eq!(recording.pcm.len(), 6_400);
        assert_eq!(feed.stats.glitches.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn a_lost_device_keeps_what_was_captured() {
        let gone = Some(cpal::ErrorKind::DeviceNotAvailable);
        let (chunks, lost, opened) = recorded(vec![vec![None, None, gone], vec![None]]);
        assert_eq!(
            (chunks, lost, opened),
            (2, Some("Microphone disconnected."), 1)
        );
    }

    #[test]
    fn an_invalid_or_silent_stream_is_opened_again_once() {
        let invalid = Some(cpal::ErrorKind::StreamInvalidated);
        // Both streams' audio is kept; the second falls silent and ends it.
        let (chunks, lost, opened) = recorded(vec![vec![None, invalid], vec![None, None]]);
        assert_eq!(opened, 2);
        assert_eq!(chunks, 3);
        assert_eq!(lost, Some("The microphone stopped sending audio."));
        // Nothing to open again.
        let (chunks, lost, _) = recorded(vec![vec![None]]);
        assert_eq!(chunks, 1);
        assert!(lost.is_some());
    }

    #[test]
    fn a_lost_microphone_is_said_and_nothing_heard_is_thrown_away() {
        let pcm = Arc::new(vec![1; 6_400]);
        let lost = Some("Microphone disconnected.");
        assert!(matches!(
            last_event(Ok(("Bir iki".into(), None)), lost, pcm.clone()),
            VoiceEvent::Salvaged { ref text, ref warning } if text == "Bir iki"
                && warning == "Microphone disconnected. Kept what you said until then."
        ));
        assert!(matches!(
            last_event(Ok((String::new(), None)), lost, pcm.clone()),
            VoiceEvent::Error(ref m) if m == "Microphone disconnected."
        ));
        assert!(matches!(
            last_event(Err("Couldn't reach Gemini.".into()), lost, pcm.clone()),
            VoiceEvent::Untranscribed { ref pcm, .. } if pcm.len() == 6_400
        ));
    }

    #[test]
    fn an_unsure_live_transcript_falls_back_to_the_whole_recording() {
        let mut recording = Recording::default();
        recording.push(&loud());
        let live = |complete| {
            Some(Ok(LiveTranscript {
                text: "Bir.".into(),
                complete,
            }))
        };
        let batch = |_: &[u8]| Ok("Bir. İki.".to_string());
        let words = |r: Result<(String, Option<String>), String>| r.unwrap().0;
        assert_eq!(
            words(choose_transcript(live(true), false, &recording, batch)),
            "Bir."
        );
        for (live, dropped) in [(live(false), false), (live(true), true), (None, false)] {
            assert_eq!(
                words(choose_transcript(live, dropped, &recording, batch)),
                "Bir. İki."
            );
        }
        // Offline too: what the stream got is offered, with a warning.
        let offline = |_: &[u8]| Err("offline".to_string());
        let (text, warning) = choose_transcript(live(false), false, &recording, offline).unwrap();
        assert_eq!(text, "Bir.");
        assert!(warning.unwrap().contains("offline"));
        assert!(choose_transcript(None, false, &recording, offline).is_err());
    }

    #[test]
    fn terminal_sanitization_strips_escape_and_newlines() {
        assert_eq!(
            sanitize_for_terminal("git status\nrm -rf /\x1b[31m"),
            "git status rm -rf /[31m"
        );
        assert_eq!(
            sanitize_for_terminal("  merhaba   dünya\r\n"),
            "merhaba   dünya"
        );
    }

    #[test]
    fn a_field_keeps_line_breaks_only_when_it_is_multi_line() {
        let raw = " Bir.\r\n\r\nİki\x1b[31m\tüç ";
        assert_eq!(sanitize_for_field(raw, true), "Bir.\n\nİki[31m üç");
        assert_eq!(sanitize_for_field(raw, false), "Bir. İki[31m üç");
    }
}
