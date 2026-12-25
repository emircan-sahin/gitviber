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
    LiveUpdate, TranscribeOptions, VoiceModel, run_live_stream, transcribe_batch_pcm,
};

/// Hard cap on a single continuous recording to protect against runaway API spend.
pub const DEFAULT_MAX_DURATION: Duration = Duration::from_secs(5 * 60);
/// Maximum PCM kept in memory for retry / fallback (~5 min at 32 KB/s ≈ 9.6 MB).
const MAX_BUFFERED_PCM_BYTES: usize = 32_000 * 300;
/// Threshold below which a chunk counts as silence (`0.0..=1.0` scaled RMS).
const SILENCE_RMS: f32 = 0.035;

/// Events streamed from a running [`VoiceSession`] to the UI overlay.
#[derive(Clone, Debug)]
pub enum VoiceEvent {
    Connecting,
    Listening,
    Level(f32),
    Interim(String),
    Segment(String),
    Finalizing,
    /// Dictation finished cleanly with the full transcript (may be empty on silence).
    Finished(String),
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

    let started = Instant::now();
    let mut recorded_pcm = Vec::<u8>::with_capacity(32_000 * 10);
    let mut saw_speech = false;

    // Enter Listening immediately once the microphone is live so the waveform, timer, and stop
    // button are always responsive even if Gemini Live WebSocket is still connecting or falls back.
    let _ = ui_tx.send(VoiceEvent::Listening);

    if opts.model.is_live() {
        // Spawn Live WebSocket streamer concurrently while we buffer PCM locally for fallback.
        let (ws_tx, ws_rx) = mpsc::sync_channel::<AudioChunk>(64);
        let opts_ws = opts.clone();
        let ui_ws = ui_tx.clone();
        let cancel_ws = cancel.clone();
        let live_handle = thread::Builder::new()
            .name("gitviber-voice-ws".into())
            .spawn(move || {
                run_live_stream(&opts_ws, &ws_rx, |update| {
                    if cancel_ws.load(Ordering::Relaxed) {
                        return;
                    }
                    match update {
                        LiveUpdate::Connected => {}
                        LiveUpdate::Interim(t) => {
                            let _ = ui_ws.send(VoiceEvent::Interim(t));
                        }
                        LiveUpdate::Final(t) => {
                            let _ = ui_ws.send(VoiceEvent::Segment(t));
                        }
                    }
                })
            })
            .ok();

        let mut ws_alive = live_handle.is_some();
        let mut ws_dropped = false;
        while !stop.load(Ordering::Relaxed) {
            if started.elapsed() >= max_duration {
                break;
            }
            match cap_rx.recv_timeout(Duration::from_millis(30)) {
                Ok(CaptureEvent::Chunk(chunk)) => {
                    if chunk.rms >= SILENCE_RMS {
                        saw_speech = true;
                    }
                    let _ = ui_tx.send(VoiceEvent::Level(chunk.rms));
                    if recorded_pcm.len() + chunk.pcm_le.len() <= MAX_BUFFERED_PCM_BYTES {
                        recorded_pcm.extend_from_slice(&chunk.pcm_le);
                    }
                    if ws_alive && ws_tx.try_send(chunk).is_err() {
                        ws_alive = false;
                        ws_dropped = true;
                    }
                }
                Ok(CaptureEvent::Error(err)) => {
                    drop(ws_tx);
                    drop(capture);
                    let _ = ui_tx.send(VoiceEvent::Error(err));
                    return;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        // Stop mic and drain any already-queued trailing audio chunks before closing WS.
        capture.stop();
        drop(capture);
        while let Ok(CaptureEvent::Chunk(chunk)) = cap_rx.try_recv() {
            if chunk.rms >= SILENCE_RMS {
                saw_speech = true;
            }
            if recorded_pcm.len() + chunk.pcm_le.len() <= MAX_BUFFERED_PCM_BYTES {
                recorded_pcm.extend_from_slice(&chunk.pcm_le);
            }
            if ws_alive && ws_tx.try_send(chunk).is_err() {
                ws_alive = false;
                ws_dropped = true;
            }
        }
        drop(ws_tx);

        if cancel.load(Ordering::Relaxed) {
            let _ = ui_tx.send(VoiceEvent::Cancelled);
            return;
        }
        let _ = ui_tx.send(VoiceEvent::Finalizing);

        let live_res = live_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_else(|| Err("Gemini Live worker stopped unexpectedly.".into()));

        match live_res {
            Ok(text) if !text.is_empty() && !ws_dropped => {
                let _ = ui_tx.send(VoiceEvent::Finished(text));
            }
            Ok(_) if !saw_speech => {
                let _ = ui_tx.send(VoiceEvent::Finished(String::new()));
            }
            Ok(_) | Err(_) => {
                // Automatic graceful fallback to Gemini 2.5 Flash REST on full buffered PCM so the
                // user never loses spoken words if Live WebSocket stalled or dropped chunks.
                if !saw_speech || recorded_pcm.len() < 3_200 {
                    let _ = ui_tx.send(VoiceEvent::Finished(String::new()));
                    return;
                }
                match transcribe_batch_pcm(&opts, &recorded_pcm, Some(VoiceModel::Gemini25Flash)) {
                    Ok(text) => {
                        let _ = ui_tx.send(VoiceEvent::Finished(text));
                    }
                    Err(err) => {
                        let _ = ui_tx.send(VoiceEvent::Error(err));
                    }
                }
            }
        }
    } else {
        // Batch mode (Gemini 2.5 Flash or Gemini 2.5 Pro): record cleanly, then transcribe once.
        while !stop.load(Ordering::Relaxed) {
            if started.elapsed() >= max_duration {
                break;
            }
            match cap_rx.recv_timeout(Duration::from_millis(30)) {
                Ok(CaptureEvent::Chunk(chunk)) => {
                    if chunk.rms >= SILENCE_RMS {
                        saw_speech = true;
                    }
                    let _ = ui_tx.send(VoiceEvent::Level(chunk.rms));
                    if recorded_pcm.len() + chunk.pcm_le.len() <= MAX_BUFFERED_PCM_BYTES {
                        recorded_pcm.extend_from_slice(&chunk.pcm_le);
                    }
                }
                Ok(CaptureEvent::Error(err)) => {
                    drop(capture);
                    let _ = ui_tx.send(VoiceEvent::Error(err));
                    return;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        capture.stop();
        drop(capture);
        while let Ok(CaptureEvent::Chunk(chunk)) = cap_rx.try_recv() {
            if chunk.rms >= SILENCE_RMS {
                saw_speech = true;
            }
            if recorded_pcm.len() + chunk.pcm_le.len() <= MAX_BUFFERED_PCM_BYTES {
                recorded_pcm.extend_from_slice(&chunk.pcm_le);
            }
        }

        if cancel.load(Ordering::Relaxed) {
            let _ = ui_tx.send(VoiceEvent::Cancelled);
            return;
        }
        if !saw_speech || recorded_pcm.len() < 3_200 {
            let _ = ui_tx.send(VoiceEvent::Finished(String::new()));
            return;
        }
        let _ = ui_tx.send(VoiceEvent::Finalizing);
        match transcribe_batch_pcm(&opts, &recorded_pcm, None) {
            Ok(text) => {
                let _ = ui_tx.send(VoiceEvent::Finished(text));
            }
            Err(err) => {
                let _ = ui_tx.send(VoiceEvent::Error(err));
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
