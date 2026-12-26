//! High-level dictation session orchestrator: combines microphone capture, a 1.5 s pre-roll
//! buffer, runaway-duration guard, Gemini Live streaming with automatic batch fallback, and
//! clean cancellation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::audio::{AudioCapture, AudioChunk, CaptureEvent};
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
                    preferred_device.as_deref(),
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
    preferred_device: Option<&str>,
    max_duration: Duration,
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    ui_tx: mpsc::Sender<VoiceEvent>,
) {
    let _ = ui_tx.send(VoiceEvent::Connecting);

    // Bounded channel (128 * 100 ms = 12.8 s) prevents unbounded growth if network stalls.
    let (cap_tx, cap_rx) = mpsc::sync_channel::<CaptureEvent>(128);
    let capture = match AudioCapture::start(preferred_device, cap_tx) {
        Ok(c) => c,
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
    let mut take = |chunk: AudioChunk, level: bool| {
        if level {
            let _ = ui_tx.send(VoiceEvent::Level(chunk.rms));
        }
        recording.push(&chunk);
        if ws_tx.as_ref().is_some_and(|tx| tx.try_send(chunk).is_err()) {
            ws_tx = None;
            ws_dropped = true;
        }
    };

    let mic_error = record(&cap_rx, &stop, max_duration, |chunk| take(chunk, true));
    // Stop mic and drain any already-queued trailing audio chunks before closing WS.
    capture.stop();
    drop(capture);
    while let Ok(CaptureEvent::Chunk(chunk)) = cap_rx.try_recv() {
        take(chunk, false);
    }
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
    let _ = ui_tx.send(last_event(outcome, mic_error));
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

/// Feeds captured audio to `take` until Stop, the length cap or the end of capture. Returns the
/// microphone's error if that is what ended it: what was captured until then still counts.
fn record(
    cap_rx: &mpsc::Receiver<CaptureEvent>,
    stop: &AtomicBool,
    max_duration: Duration,
    mut take: impl FnMut(AudioChunk),
) -> Option<String> {
    let started = Instant::now();
    while !stop.load(Ordering::Relaxed) && started.elapsed() < max_duration {
        match cap_rx.recv_timeout(Duration::from_millis(30)) {
            Ok(CaptureEvent::Chunk(chunk)) => take(chunk),
            Ok(CaptureEvent::Error(err)) => return Some(err),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    None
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
    mic_error: Option<String>,
) -> VoiceEvent {
    match outcome {
        Ok((text, warning)) => match mic_error.or(warning) {
            None => VoiceEvent::Finished(text),
            Some(warning) if text.trim().is_empty() => VoiceEvent::Error(warning),
            Some(warning) => VoiceEvent::Salvaged { text, warning },
        },
        Err(err) => VoiceEvent::Error(mic_error.unwrap_or(err)),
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

    #[test]
    fn a_microphone_error_keeps_what_was_recorded() {
        let (tx, rx) = mpsc::sync_channel(8);
        tx.send(CaptureEvent::Chunk(loud())).unwrap();
        tx.send(CaptureEvent::Chunk(loud())).unwrap();
        tx.send(CaptureEvent::Error("Microphone gone.".into()))
            .unwrap();
        let mut recording = Recording::default();
        let error = record(&rx, &AtomicBool::new(false), DEFAULT_MAX_DURATION, |c| {
            recording.push(&c)
        });
        assert_eq!(error.as_deref(), Some("Microphone gone."));
        assert!(recording.has_words());
        assert_eq!(recording.pcm.len(), 6_400);

        let saved = last_event(Ok(("Bir iki".into(), None)), error.clone());
        assert!(matches!(
            saved,
            VoiceEvent::Salvaged { ref text, ref warning }
                if text == "Bir iki" && warning == "Microphone gone."
        ));
        for nothing in [Ok((String::new(), None)), Err("offline".into())] {
            assert!(matches!(
                last_event(nothing, error.clone()),
                VoiceEvent::Error(ref m) if m == "Microphone gone."
            ));
        }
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
