//! High-level dictation session orchestrator: microphone capture, a runaway-duration guard,
//! Gemini Live streaming with automatic batch fallback, the cleanup of the words, and clean
//! cancellation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::audio::{
    AudioCapture, AudioChunk, CaptureEvent, CaptureStats, Feed, Resampler, Severity,
};
use crate::gemini::{
    LiveTranscript, LiveUpdate, TranscribeOptions, TranscriptionStyle, clean_up, run_live_stream,
    transcribe_batch_pcm,
};
use crate::tidy::lost_too_much;

/// Hard cap on a single continuous recording to protect against runaway API spend.
pub const DEFAULT_MAX_DURATION: Duration = Duration::from_secs(5 * 60);
/// Maximum PCM kept in memory for the fallback (~5 min at 32 KB/s ≈ 9.6 MB).
const MAX_BUFFERED_PCM_BYTES: usize = 32_000 * 300;
/// Threshold below which a chunk counts as silence (`0.0..=1.0` scaled RMS).
const SILENCE_RMS: f32 = 0.035;
/// After Stop: how long to wait for a Live connection that isn't up, and for one that is.
const CONNECT_WAIT: Duration = Duration::from_secs(3);
const LIVE_WAIT: Duration = Duration::from_secs(12);
/// Before asking once more when Gemini couldn't be reached.
const RETRY_AFTER: Duration = Duration::from_secs(2);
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
}

/// Handle to an active dictation session. Call [`stop_and_commit`] to finalize or [`cancel`] to
/// discard immediately; [`hold`](VoiceSession::hold) while a cancel can still be taken back.
pub struct VoiceSession {
    stop_flag: Arc<AtomicBool>,
    held_flag: Arc<AtomicBool>,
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
        let held_flag = Arc::new(AtomicBool::new(false));
        let (events_tx, events_rx) = mpsc::channel::<VoiceEvent>();

        let stop_w = stop_flag.clone();
        let held_w = held_flag.clone();
        let cancel_w = cancel_flag.clone();
        let worker = thread::Builder::new()
            .name("gitviber-voice".into())
            .spawn(move || {
                run_session_worker(
                    opts,
                    preferred_device,
                    max_duration,
                    stop_w,
                    Flags {
                        cancel: cancel_w,
                        held: held_w,
                    },
                    events_tx,
                );
            })
            .ok();

        Self {
            stop_flag,
            held_flag,
            cancel_flag,
            events_rx,
            worker,
        }
    }

    /// Stops recording and finalizes transcription.
    pub fn stop_and_commit(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    /// Closes the microphone and sends nothing more until [`resume`](Self::resume).
    pub fn hold(&self) {
        self.held_flag.store(true, Ordering::SeqCst);
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    /// Takes a [`hold`](Self::hold) back: the dictation finishes as if stopped.
    pub fn resume(&self) {
        self.held_flag.store(false, Ordering::SeqCst);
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

/// What the session's handle tells its worker besides Stop.
#[derive(Clone, Default)]
struct Flags {
    cancel: Arc<AtomicBool>,
    held: Arc<AtomicBool>,
}

impl Flags {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Waits out a cancel that can still be taken back. False when it wasn't.
    fn released(&self) -> bool {
        while self.held.load(Ordering::SeqCst) && !self.cancelled() {
            thread::sleep(Duration::from_millis(50));
        }
        !self.cancelled()
    }
}

fn run_session_worker(
    opts: TranscribeOptions,
    preferred_device: Option<String>,
    max_duration: Duration,
    stop: Arc<AtomicBool>,
    flags: Flags,
    ui_tx: mpsc::Sender<VoiceEvent>,
) {
    let _ = ui_tx.send(VoiceEvent::Connecting);

    // Bounded, in buffers of about 10 ms: some ten seconds of a stalled worker.
    let (cap_tx, cap_rx) = mpsc::sync_channel::<CaptureEvent>(1024);
    let stats = Arc::<CaptureStats>::default();
    let mut mic = DeviceMic {
        device: preferred_device,
        feed: Feed {
            tx: cap_tx,
            stats: stats.clone(),
        },
        capture: None,
    };
    dictate(&mut mic, &cap_rx, opts, max_duration, &stop, &flags, &ui_tx);
    log_stats(&stats);
}

/// One dictation from an opened microphone to the last event.
fn dictate(
    mic: &mut impl Mic,
    events: &mpsc::Receiver<CaptureEvent>,
    opts: TranscribeOptions,
    max_duration: Duration,
    stop: &AtomicBool,
    flags: &Flags,
    ui_tx: &mpsc::Sender<VoiceEvent>,
) {
    let cancel = &flags.cancel;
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

    // Stream while recording, buffering PCM locally for the batch fallback.
    let (ws_tx, ws_rx) = mpsc::sync_channel::<AudioChunk>(64);
    let (done_tx, done) = mpsc::channel();
    let connected = Arc::new(AtomicBool::new(false));
    {
        let opts = opts.clone();
        let ui_tx = ui_tx.clone();
        let cancel = cancel.clone();
        let connected = connected.clone();
        let _ = thread::Builder::new()
            .name("gitviber-voice-ws".into())
            .spawn(move || {
                let result = run_live_stream(&opts, &ws_rx, &cancel, |update| {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    match update {
                        LiveUpdate::Connected => connected.store(true, Ordering::Relaxed),
                        LiveUpdate::Interim(t) => {
                            let _ = ui_tx.send(VoiceEvent::Interim(t));
                        }
                        LiveUpdate::Final(t) => {
                            let _ = ui_tx.send(VoiceEvent::Transcript(t));
                        }
                    }
                });
                let _ = done_tx.send(result);
            });
    }
    let mut ws_tx = Some(ws_tx);
    let mut ws_dropped = false;
    let limits = Limits {
        max_duration,
        stall: AUDIO_STALL,
    };
    let lost = record(mic, rate, events, stop, limits, |chunk| {
        let _ = ui_tx.send(VoiceEvent::Level(chunk.rms));
        recording.push(&chunk);
        if ws_tx.as_ref().is_some_and(|tx| tx.try_send(chunk).is_err()) {
            ws_tx = None;
            ws_dropped = true;
        }
    });
    drop(ws_tx);

    if cancel.load(Ordering::Relaxed) {
        let _ = ui_tx.send(VoiceEvent::Cancelled);
        return;
    }
    let _ = ui_tx.send(VoiceEvent::Finalizing);
    let live = wait_for_live(&done, &connected, cancel);
    if cancel.load(Ordering::Relaxed) {
        let _ = ui_tx.send(VoiceEvent::Cancelled);
        return;
    }
    let mut outcome = choose_transcript(live, ws_dropped, &recording, |pcm| {
        if !flags.released() {
            return Err("Cancelled.".into());
        }
        eprintln!("gitviber: voice: sending the whole recording");
        transcribe_batch_pcm(&opts, pcm).or_else(|err| {
            if !err.starts_with("Couldn't reach") || cancel.load(Ordering::Relaxed) {
                return Err(err);
            }
            thread::sleep(RETRY_AFTER);
            transcribe_batch_pcm(&opts, pcm)
        })
    });
    if let Ok((text, _)) = &mut outcome
        && flags.released()
    {
        let since = Instant::now();
        *text = tidy(opts.style, std::mem::take(text), |said| {
            clean_up(&opts, said)
        });
        eprintln!(
            "gitviber: voice: tidied in {} ms",
            since.elapsed().as_millis()
        );
    }
    if flags.cancelled() {
        let _ = ui_tx.send(VoiceEvent::Cancelled);
        return;
    }
    let _ = ui_tx.send(last_event(outcome, lost));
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
/// microphone, which is first opened once more. Returns why it was lost: what was captured until
/// then still counts. Closes the microphone and takes all it had delivered.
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
                    Severity::Gone(words) => words,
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

/// A finished dictation's words as spoken, and what to warn of when some may be missing: the
/// live stream's when it got every word, else the whole recording's, else what the stream did
/// get.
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

/// The words cleaned up for the Smart style. They stay as spoken when the cleanup fails, is too
/// slow or says something else: nothing is asked of the user either way.
fn tidy(
    style: TranscriptionStyle,
    said: String,
    clean_up: impl FnOnce(&str) -> Result<String, String>,
) -> String {
    if style == TranscriptionStyle::Verbatim || said.trim().is_empty() {
        return said;
    }
    match clean_up(&said) {
        Ok(clean) if !lost_too_much(&said, &clean) => clean,
        Ok(_) => {
            eprintln!("gitviber: voice: the cleanup changed too much; keeping the words as said");
            said
        }
        Err(err) => {
            eprintln!("gitviber: voice: no cleanup: {err}");
            said
        }
    }
}

/// What the overlay is told last.
fn last_event(outcome: Result<(String, Option<String>), String>, lost: Option<&str>) -> VoiceEvent {
    match (outcome, lost) {
        (Ok((text, _)), Some(lost)) if text.trim().is_empty() => VoiceEvent::Error(lost.into()),
        (Ok((text, _)), Some(lost)) => VoiceEvent::Salvaged {
            text,
            warning: format!("{lost} Kept what you said until then."),
        },
        (Ok((text, Some(warning))), None) => VoiceEvent::Salvaged { text, warning },
        (Ok((text, None)), None) => VoiceEvent::Finished(text),
        (Err(error), Some(lost)) => VoiceEvent::Error(format!("{lost} {error}")),
        (Err(error), None) => VoiceEvent::Error(error),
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
        let (tx, rx) = mpsc::sync_channel(64);
        let feed = Feed {
            tx,
            stats: Arc::default(),
        };
        feed.samples(vec![0.5; 1_600]);
        for _ in 0..5 {
            feed.error(&cpal::Error::new(cpal::ErrorKind::Xrun));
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
    fn a_lost_device_is_reopened_and_said_only_when_that_fails() {
        let gone = Some(cpal::ErrorKind::DeviceNotAvailable);
        // Nothing to open again: what was captured stays, and it is said.
        let (chunks, lost, opened) = recorded(vec![vec![None, None, gone]]);
        assert_eq!(
            (chunks, lost, opened),
            (2, Some("Microphone disconnected."), 1)
        );
        // Another microphone takes over: recording goes on until that one falls silent.
        let (chunks, lost, opened) = recorded(vec![vec![None, gone], vec![None, None]]);
        assert_eq!((chunks, opened), (3, 2));
        assert_eq!(lost, Some("The microphone stopped sending audio."));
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
        let lost = Some("Microphone disconnected.");
        assert!(matches!(
            last_event(Ok(("Bir iki".into(), None)), lost),
            VoiceEvent::Salvaged { ref text, ref warning } if text == "Bir iki"
                && warning == "Microphone disconnected. Kept what you said until then."
        ));
        assert!(matches!(
            last_event(Ok((String::new(), None)), lost),
            VoiceEvent::Error(ref m) if m == "Microphone disconnected."
        ));
        assert!(matches!(
            last_event(Err("Couldn't reach Gemini.".into()), lost),
            VoiceEvent::Error(ref m) if m == "Microphone disconnected. Couldn't reach Gemini."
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
    fn the_words_stay_as_said_unless_the_cleanup_only_tidied_them() {
        let said = "um düğmeye etiket ekle sonra etiket yazısını sil";
        let smart = |clean: Result<&str, &str>| {
            tidy(TranscriptionStyle::Smart, said.into(), |given| {
                assert_eq!(given, said);
                clean.map(String::from).map_err(String::from)
            })
        };
        let good = "Düğmeye etiket ekle, sonra etiket yazısını sil.";
        assert_eq!(smart(Ok(good)), good);
        // Carried out, emptied, failed: as said.
        assert_eq!(smart(Ok("Düğmeye ekle.")), said);
        assert_eq!(smart(Ok("")), said);
        assert_eq!(smart(Err("timed out")), said);
        let kept = tidy(TranscriptionStyle::Verbatim, said.into(), |_| {
            panic!("verbatim is not cleaned")
        });
        assert_eq!(kept, said);
    }

    #[test]
    fn a_held_cancel_waits_until_it_is_taken_back_or_made_final() {
        assert!(Flags::default().released(), "nothing held");
        for undone in [true, false] {
            let flags = Flags::default();
            flags.held.store(true, Ordering::SeqCst);
            let (tx, rx) = mpsc::channel();
            let waiting = flags.clone();
            thread::spawn(move || tx.send(waiting.released()));
            assert!(rx.recv_timeout(Duration::from_millis(200)).is_err(), "held");
            if undone {
                flags.held.store(false, Ordering::SeqCst);
            } else {
                flags.cancel.store(true, Ordering::SeqCst);
            }
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(undone));
        }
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

/// A check against the real service, never run by CI and only on the owner's word: it uses
/// their Gemini key and is billed. Generated speech and noise go through the whole session.
///
/// `GITVIBER_CONFIG_DIR=/tmp/x cargo nextest run -p gitviber-voice live_check
/// --run-ignored only --no-capture`
///
/// The key is read with the app's own loader, which writes nothing, from the installed app's
/// folder (or `GITVIBER_VOICE_CHECK_KEY_DIR`), and is never printed.
/// `GITVIBER_VOICE_CHECK_DRY=1` only makes the clips, without the key or the network.
#[cfg(all(test, target_os = "macos"))]
mod live_check {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::*;
    use crate::gemini::{TranscriptionStyle, check};

    /// Plays a clip into the session at the speed a microphone would, then presses Stop.
    struct ClipMic {
        clip: Vec<f32>,
        feed: Feed,
        stop: Arc<AtomicBool>,
    }

    impl Mic for ClipMic {
        fn open(&mut self) -> Result<u32, String> {
            let (clip, feed, stop) = (self.clip.clone(), self.feed.clone(), self.stop.clone());
            thread::spawn(move || {
                let started = Instant::now();
                for (n, block) in clip.chunks(160).enumerate() {
                    feed.samples(block.to_vec());
                    let due = Duration::from_millis(10) * (n as u32 + 1);
                    thread::sleep(due.saturating_sub(started.elapsed()));
                }
                stop.store(true, Ordering::SeqCst);
            });
            Ok(16_000)
        }

        fn close(&mut self) {}
    }

    /// `text` in the Turkish system voice, as 48 kHz samples like a microphone's.
    fn said(dir: &Path, name: &str, text: &str) -> Vec<f32> {
        let path = dir.join(format!("{name}.wav"));
        let status = Command::new("say")
            .args(["-v", "Yelda", "--data-format=LEI16@48000", "-o"])
            .arg(&path)
            .arg(text)
            .status()
            .expect("say");
        assert!(
            status.success(),
            "say failed; is the Yelda voice installed?"
        );
        let wav = std::fs::read(&path).expect("clip");
        let mut at = 12;
        while at + 8 <= wav.len() {
            let len = u32::from_le_bytes(wav[at + 4..at + 8].try_into().unwrap()) as usize;
            if &wav[at..at + 4] == b"data" {
                return samples(&wav[at + 8..(at + 8 + len).min(wav.len())]);
            }
            at += 8 + len + (len & 1);
        }
        panic!("no audio in {}", path.display());
    }

    fn samples(pcm: &[u8]) -> Vec<f32> {
        pcm.as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
            .collect()
    }

    fn pcm(samples: &[f32]) -> Vec<u8> {
        samples
            .iter()
            .flat_map(|s| ((s * 32_767.0) as i16).to_le_bytes())
            .collect()
    }

    /// 48 kHz down to the 16 kHz that is sent, with the low-pass or as before it.
    fn sent(clip: &[f32], low_pass: bool) -> Vec<f32> {
        let mut resampler = Resampler::new(48_000, 1);
        if !low_pass {
            resampler = resampler.without_low_pass();
        }
        let mut chunks = resampler.push_f32(clip);
        chunks.extend(resampler.flush());
        chunks.iter().flat_map(|c| samples(&c.pcm_le)).collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    /// Music-like noise `snr_db` under the speech: a changing chord, steady hiss and cymbal
    /// strokes, most of the hiss above 8 kHz.
    fn with_noise(speech: &[f32], snr_db: f32) -> Vec<f32> {
        let mut seed = 0x2545_f491_u32;
        let noise: Vec<f32> = (0..speech.len())
            .map(|i| {
                let t = i as f32 / 48_000.0;
                let root = [220.0, 174.6, 196.0, 164.8][(t as usize / 2) % 4];
                let chord: f32 = [1.0, 1.25, 1.5, 2.0, 3.0]
                    .iter()
                    .map(|k| (std::f32::consts::TAU * root * k * t).sin())
                    .sum();
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let hiss = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
                chord * 0.15 + hiss * (0.35 + (-(t * 2.0).fract() * 12.0).exp())
            })
            .collect();
        let gain = rms(speech) / rms(&noise) / 10f32.powf(snr_db / 20.0);
        speech
            .iter()
            .zip(&noise)
            .map(|(s, n)| (s + n * gain).clamp(-1.0, 1.0))
            .collect()
    }

    struct Case {
        name: &'static str,
        /// What the voice was given to say.
        script: &'static str,
        clip: Vec<f32>,
        /// The socket in Smart mode, to compare: its finals are what it made of the speech.
        smart: bool,
        no_english: bool,
        no_vocabulary: bool,
        /// Also send the recording to the batch model.
        batch: bool,
    }

    const PAUSES: &str = "Merhaba, bugün arayüzü konuşalım. [[slnc 1500]] Kenar çubuğunu biraz \
        daha dar yapalım. [[slnc 2000]] Sonra terminale daha fazla yer kalsın.";
    const COMMANDS: &str = "Düğmeye bir etiket ekle ve yanında dursun. [[slnc 1200]] Etiket \
        yazısını sil, sadece ikonu kalsın. [[slnc 1200]] Sonra butonun rengini maviye değiştir.";
    const SHORTEN: &str = "Kullanıcı bir proje oluştururken klasör seçebilmeli, klasörler \
        açılıp kapanabilmeli ve her projenin bir simgesi olmalı. [[slnc 1200]] Bu cümleyi kısalt.";
    const ENGLISH: &str = "Subagent'ların session listesini provider'a göre sırala, sidebar'da \
        Antigravity ve worktree görünsün.";

    fn cases(dir: &Path) -> Vec<Case> {
        let pauses = said(dir, "pauses", PAUSES);
        let commands = sent(&said(dir, "commands", COMMANDS), true);
        let shorten = sent(&said(dir, "shorten", SHORTEN), true);
        let english = sent(&said(dir, "english", ENGLISH), true);
        let case = |name, script, clip: &[f32]| Case {
            name,
            script,
            clip: clip.to_vec(),
            smart: false,
            no_english: false,
            no_vocabulary: false,
            batch: false,
        };
        let smart = |name, script, clip: &[f32]| Case {
            smart: true,
            ..case(name, script, clip)
        };
        let english_as = |name, no_english, no_vocabulary| Case {
            no_english,
            no_vocabulary,
            batch: !no_english && !no_vocabulary,
            ..case(name, ENGLISH, &english)
        };
        let noisy =
            |name, snr, low_pass| case(name, PAUSES, &sent(&with_noise(&pauses, snr), low_pass));
        vec![
            case("pauses", PAUSES, &sent(&pauses, true)),
            Case {
                batch: true,
                ..case("sil/değiştir", COMMANDS, &commands)
            },
            smart("sil/değiştir, server SMART", COMMANDS, &commands),
            case("kısalt", SHORTEN, &shorten),
            smart("kısalt, server SMART", SHORTEN, &shorten),
            english_as("English, as shipped", false, false),
            english_as("English, no en-US", true, false),
            english_as("English, no vocabulary", false, true),
            english_as("English, neither", true, true),
            noisy("noise 10 dB under, low-pass", 10.0, true),
            noisy("noise 10 dB under, no low-pass", 10.0, false),
            noisy("noise 0 dB, low-pass", 0.0, true),
            noisy("noise 0 dB, no low-pass", 0.0, false),
        ]
    }

    fn key_folder() -> PathBuf {
        std::env::var_os("GITVIBER_VOICE_CHECK_KEY_DIR").map_or_else(
            || {
                PathBuf::from(std::env::var_os("HOME").expect("HOME"))
                    .join("Library/Application Support/app.gitviber.desktop")
            },
            PathBuf::from,
        )
    }

    #[test]
    #[ignore = "calls Gemini with the saved key: only on the owner's word"]
    fn live_check() {
        let dir = std::env::temp_dir().join(format!("gitviber-voice-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let cases = cases(&dir);
        let seconds = |clip: &[f32]| clip.len() as f32 / 16_000.0;
        let audio: f32 = cases
            .iter()
            .map(|c| seconds(&c.clip) * if c.batch { 2.0 } else { 1.0 })
            .sum();
        let requests = cases.len() + cases.iter().filter(|c| c.batch).count();
        println!("{requests} clips to send, {audio:.0} s of audio");
        assert!(requests <= 15 && audio <= 300.0, "more than was allowed");
        if std::env::var_os("GITVIBER_VOICE_CHECK_DRY").is_some() {
            for case in &cases {
                let (len, level) = (seconds(&case.clip), rms(&case.clip));
                println!("{}: {len:.1} s, rms {level:.3}", case.name);
            }
            return;
        }
        let api_key = crate::secret::load_api_key(&key_folder()).expect("no saved Gemini key");
        // Text only: what the cleanup makes of fillers, a correction and requests, which the
        // generated voice has none of.
        if std::env::var_os("GITVIBER_VOICE_CHECK_CLEANUP").is_some() {
            for said in [
                "um yani toplantı salı yok çarşamba saat üçte olsun ıı ve ve herkese haber ver",
                "Kullanıcı bir proje oluştururken klasör seçebilmeli. Bu cümleyi kısalt.",
                "Sub-agent'lerin session listesini provider'a göre sırala, antigravity görünsün.",
                "um add a delete button, no, sorry, a remove button and then delete the old one",
            ] {
                let opts = TranscribeOptions {
                    api_key: api_key.clone(),
                    style: TranscriptionStyle::Smart,
                    language: Some("tr-TR".into()),
                    custom_vocabulary: Vec::new(),
                };
                let since = Instant::now();
                let clean = clean_up(&opts, said);
                let took = since.elapsed().as_secs_f32();
                let kept = clean.as_ref().is_ok_and(|c| !lost_too_much(said, c));
                println!("said:    {said}\ncleaned: {clean:?} ({took:.2} s, used: {kept})");
                if check::REFUSED.load(Ordering::Relaxed) {
                    break;
                }
            }
            return;
        }
        check::TRACE.store(true, Ordering::Relaxed);
        let mut waits = Vec::new();
        for case in cases {
            check::SMART_SOCKET.store(case.smart, Ordering::Relaxed);
            check::NO_ENGLISH.store(case.no_english, Ordering::Relaxed);
            check::NO_VOCABULARY.store(case.no_vocabulary, Ordering::Relaxed);
            println!(
                "\n== {} ({:.1} s)\nsaid:    {}",
                case.name,
                seconds(&case.clip),
                case.script
            );
            let opts = TranscribeOptions {
                api_key: api_key.clone(),
                style: if case.smart {
                    TranscriptionStyle::Verbatim
                } else {
                    TranscriptionStyle::Smart
                },
                language: Some("tr-TR".into()),
                custom_vocabulary: Vec::new(),
            };
            let batch_opts = opts.clone();
            let recording = case.batch.then(|| pcm(&case.clip));
            let (tx, events) = mpsc::sync_channel(1024);
            let stop = Arc::new(AtomicBool::new(false));
            let mut mic = ClipMic {
                clip: case.clip,
                feed: Feed {
                    tx,
                    stats: Arc::default(),
                },
                stop: stop.clone(),
            };
            let (ui_tx, ui) = mpsc::channel();
            let flags = Flags::default();
            let since = Instant::now();
            let (mut stopped, mut ended, mut heard, mut failed) = (None, None, false, false);
            thread::scope(|scope| {
                scope.spawn(move || {
                    let max = DEFAULT_MAX_DURATION;
                    dictate(&mut mic, &events, opts, max, &stop, &flags, &ui_tx);
                });
                for event in ui {
                    let at = since.elapsed();
                    match &event {
                        VoiceEvent::Level(_) => continue,
                        VoiceEvent::Interim(_) | VoiceEvent::Transcript(_) => heard = true,
                        VoiceEvent::Finalizing => stopped = Some(at),
                        VoiceEvent::Finished(_) => ended = Some(at),
                        VoiceEvent::Error(_) | VoiceEvent::Salvaged { .. } => failed = true,
                        _ => {}
                    }
                    println!("{:6.2} s  {event:?}", at.as_secs_f32());
                }
            });
            if let (Some(stopped), Some(ended)) = (stopped, ended) {
                let wait = (ended - stopped).as_secs_f32();
                println!("stop to text: {wait:.2} s");
                if !case.smart {
                    waits.push(wait);
                }
            }
            if let Some(recording) = recording
                && !check::REFUSED.load(Ordering::Relaxed)
            {
                let since = Instant::now();
                let answer = transcribe_batch_pcm(&batch_opts, &recording);
                println!("batch ({:.2} s): {answer:?}", since.elapsed().as_secs_f32());
            }
            if check::REFUSED.load(Ordering::Relaxed) || failed || !heard {
                println!("\nSTOPPED: a refused or failed request. No more are sent.");
                break;
            }
        }
        waits.sort_by(f32::total_cmp);
        if let (Some(median), Some(worst)) = (waits.get(waits.len() / 2), waits.last()) {
            let n = waits.len();
            println!("\nstop to text over {n}: median {median:.2} s, worst {worst:.2} s");
        }
    }
}
