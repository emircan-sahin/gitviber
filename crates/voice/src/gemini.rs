//! Gemini speech-to-text providers:
//! 1. **Gemini Live Transcribe (`gemini-transcribe-live-1`)** over WebSocket (`tungstenite` +
//!    `rustls-tls-webpki-roots`), streaming 16 kHz mono PCM frames for low-latency live preview
//!    and finalized transcripts.
//! 2. **Gemini Flash-Lite / Flash** REST `generateContent` via `ureq` for batch transcription
//!    or automatic fallback if the live WebSocket cannot connect.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest as _;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use crate::audio::{AudioChunk, TARGET_SAMPLE_RATE};

const LIVE_WS_URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
const REST_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/models";

/// Which Gemini model handles voice dictation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VoiceModel {
    #[default]
    GeminiLiveTranscribe,
    Flash,
    Pro,
}

impl VoiceModel {
    pub fn api_id(self) -> &'static str {
        match self {
            Self::GeminiLiveTranscribe => "gemini-transcribe-live-1",
            // Google's named successors of the 2.5 pair, shut down on 2026-12-01.
            Self::Flash => "gemini-3.5-flash-lite",
            Self::Pro => "gemini-3.8-flash",
        }
    }

    pub fn is_live(self) -> bool {
        matches!(self, Self::GeminiLiveTranscribe)
    }
}

/// Transcription cleanup mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptionStyle {
    #[default]
    Smart,
    Verbatim,
}

/// Options controlling one dictation session.
#[derive(Clone, Debug)]
pub struct TranscribeOptions {
    pub api_key: String,
    pub model: VoiceModel,
    pub style: TranscriptionStyle,
    /// Optional BCP-47 language code (e.g. `"tr-TR"`, `"en-US"`). Empty = auto-detect.
    pub language: Option<String>,
    /// Up to 1,000 domain terms (repo/branch/symbol names) to bias speech recognition.
    pub custom_vocabulary: Vec<String>,
}

/// Live events returned by the Gemini Live WebSocket worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveUpdate {
    Connected,
    Interim(String),
    Final(String),
}

/// Builds the JSON `setup` frame sent immediately after opening the Gemini Live WebSocket.
pub fn build_live_setup(opts: &TranscribeOptions) -> Value {
    let mode = match opts.style {
        TranscriptionStyle::Smart => "SMART",
        TranscriptionStyle::Verbatim => "VERBATIM",
    };
    let mut cfg = serde_json::Map::new();
    cfg.insert("mode".into(), json!(mode));
    if let Some(lang) = opts
        .language
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("auto"))
    {
        cfg.insert("languageCodes".into(), json!([lang]));
    }
    let vocab: Vec<&str> = opts
        .custom_vocabulary
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(1_000)
        .collect();
    if !vocab.is_empty() {
        cfg.insert("customVocabulary".into(), json!(vocab));
    }

    json!({
        "setup": {
            "model": format!("models/{}", opts.model.api_id()),
            "generationConfig": {
                "responseModalities": ["TEXT"]
            },
            "inputAudioTranscription": Value::Object(cfg),
        }
    })
}

/// Encodes raw 16 kHz mono 16-bit PCM bytes into a `realtimeInput` WebSocket JSON payload.
pub fn build_live_audio_frame(pcm_le: &[u8]) -> String {
    json!({
        "realtimeInput": {
            "audio": {
                "mimeType": format!("audio/pcm;rate={TARGET_SAMPLE_RATE}"),
                "data": BASE64.encode(pcm_le),
            }
        }
    })
    .to_string()
}

/// Parsed subset of a Gemini Live server JSON message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedLiveMessage {
    pub setup_complete: bool,
    pub interim: Option<String>,
    pub finalized: Option<String>,
    pub turn_complete: bool,
}

/// Parses one JSON text/binary message from Gemini Live without ever panicking.
/// Intentionally ignores `modelTurn` replies so conversational model chatter is never injected
/// into the user's terminal.
pub fn parse_live_message(raw: &str) -> ParsedLiveMessage {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return ParsedLiveMessage::default();
    };
    let setup_complete = val.get("setupComplete").is_some();
    let Some(content) = val.get("serverContent") else {
        return ParsedLiveMessage {
            setup_complete,
            ..Default::default()
        };
    };
    let finalized = content
        .pointer("/inputTranscription/text")
        .and_then(Value::as_str)
        .map(String::from);
    let interim = content
        .pointer("/interimInputTranscription/text")
        .and_then(Value::as_str)
        .filter(|t| !t.trim().is_empty())
        .map(String::from);
    let turn_complete = content
        .get("turnComplete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    ParsedLiveMessage {
        setup_complete,
        interim,
        finalized,
        turn_complete,
    }
}

/// Joins streamed transcript chunks without splitting subwords or adding spaces before punctuation.
fn append_transcript_chunk(acc: &mut String, chunk: &str) {
    if chunk.trim().is_empty() {
        return;
    }
    if acc.is_empty() {
        acc.push_str(chunk.trim_start());
        return;
    }
    let first = chunk.chars().next().unwrap_or(' ');
    let last = acc.chars().last().unwrap_or(' ');
    let starts_punct = matches!(first, '.' | ',' | '!' | '?' | ';' | ':' | ')' | ']' | '\'');
    if !first.is_whitespace() && !last.is_whitespace() && !starts_punct {
        acc.push(' ');
    }
    acc.push_str(chunk);
}

/// Wraps raw 16 kHz mono 16-bit little-endian PCM into a standard 44-byte RIFF/WAVE container.
pub fn encode_wav_16k_mono(pcm_le: &[u8]) -> Vec<u8> {
    let data_len = u32::try_from(pcm_le.len()).unwrap_or(u32::MAX);
    let riff_len = data_len.saturating_add(36);
    let byte_rate = TARGET_SAMPLE_RATE * 2;
    let mut out = Vec::with_capacity(44 + pcm_le.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1_u16.to_le_bytes()); // mono
    out.extend_from_slice(&TARGET_SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes()); // block align
    out.extend_from_slice(&16_u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm_le);
    out
}

/// Verifies that a Gemini API key is accepted by Google's API (never logs the key).
pub fn test_api_key(api_key: &str) -> Result<String, String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err("Enter a Gemini API key first.".into());
    }
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .new_agent();
    let url = format!("{REST_BASE}?pageSize=1");
    match agent.get(&url).header("x-goog-api-key", trimmed).call() {
        Ok(_) => Ok("Gemini API key verified.".into()),
        Err(ureq::Error::StatusCode(400 | 401 | 403)) => {
            Err("Gemini rejected this API key. Check that it is valid and enabled.".into())
        }
        Err(ureq::Error::StatusCode(code)) => Err(format!("Gemini API returned HTTP {code}.")),
        Err(e) => Err(format!("Could not reach Gemini API: {e}")),
    }
}

/// Transcribes a complete 16 kHz mono PCM recording with a `generateContent` request.
pub fn transcribe_batch_pcm(
    opts: &TranscribeOptions,
    pcm_le: &[u8],
    model_override: Option<VoiceModel>,
) -> Result<String, String> {
    if pcm_le.len() < 3_200 {
        return Ok(String::new());
    }
    let model = model_override.unwrap_or(match opts.model {
        VoiceModel::GeminiLiveTranscribe => VoiceModel::Flash,
        other => other,
    });
    let wav = encode_wav_16k_mono(pcm_le);
    let mut instruction = match opts.style {
        TranscriptionStyle::Smart => String::from(
            "Transcribe the user's speech accurately. Remove filler words (um, uh, şey, ıı), \
             fix punctuation and capitalization, preserve code/technical terms, and output ONLY \
             the final transcript with no commentary.",
        ),
        TranscriptionStyle::Verbatim => String::from(
            "Transcribe the user's speech verbatim. Output ONLY the transcript text with no \
             commentary or formatting.",
        ),
    };
    if let Some(lang) = opts
        .language
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("auto"))
    {
        instruction.push_str(&format!(" Primary language hint: {lang}."));
    }
    if !opts.custom_vocabulary.is_empty() {
        let terms: Vec<&str> = opts
            .custom_vocabulary
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(100)
            .collect();
        if !terms.is_empty() {
            instruction.push_str(" Prefer these exact spellings when heard: ");
            instruction.push_str(&terms.join(", "));
            instruction.push('.');
        }
    }

    // No `generationConfig`: thinking options differ by model and one it doesn't take is a
    // refused request, and Gemini 3 wants the default temperature.
    let body = json!({
        "contents": [{
            "parts": [
                { "text": instruction },
                {
                    "inline_data": {
                        "mime_type": "audio/wav",
                        "data": BASE64.encode(&wav),
                    }
                }
            ]
        }]
    });

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(45)))
        // The body says why a request was refused.
        .http_status_as_error(false)
        .build()
        .new_agent();
    let url = format!("{REST_BASE}/{}:generateContent", model.api_id());
    let mut resp = agent
        .post(&url)
        .header("x-goog-api-key", opts.api_key.trim())
        .send_json(&body)
        .map_err(|e| {
            eprintln!("gitviber: voice: couldn't reach Gemini: {e}");
            "Couldn't reach Gemini. Check your connection.".to_string()
        })?;
    let status = resp.status().as_u16();
    if status >= 400 {
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        let detail: String = body.chars().take(500).collect();
        eprintln!("gitviber: voice: Gemini answered {status}: {detail}");
        return Err(batch_error(status, &body));
    }
    let val: Value = resp.body_mut().read_json().map_err(|e| {
        eprintln!("gitviber: voice: unreadable Gemini answer: {e}");
        "Gemini's answer couldn't be read.".to_string()
    })?;
    Ok(extract_rest_transcript(&val))
}

/// What a refused batch request means to the user.
fn batch_error(status: u16, body: &str) -> String {
    match status {
        // A malformed or unknown key is a 400, not a 401.
        400 if body.contains("API_KEY") || body.contains("API key") => {
            "Gemini rejected your API key.".into()
        }
        401 | 403 => "Gemini rejected your API key.".into(),
        429 => "Gemini rate limit reached. Wait a moment and try again.".into(),
        _ => format!("Gemini couldn't transcribe this (HTTP {status})."),
    }
}

/// Extracts plain text from a Gemini `generateContent` JSON response.
pub fn extract_rest_transcript(val: &Value) -> String {
    let Some(parts) = val
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut out = String::new();
    for part in parts {
        if part
            .get("thought")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        if let Some(t) = part.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }
    out.trim().to_string()
}

/// Silence this long in the recording may end a sentence for the server.
const PAUSE: Duration = Duration::from_millis(500);
/// Such a pause this close to Stop: the sentence before it may still be on its way back.
const IN_FLIGHT: Duration = Duration::from_secs(6);
/// Silence this long before Stop, with nothing unheard: the server has had it all.
const TAIL_SILENCE: Duration = Duration::from_millis(1500);
/// How long the server must be quiet after its last word, and after a pause near Stop.
const SETTLE: Duration = Duration::from_millis(800);
const SETTLE_SPLIT: Duration = Duration::from_millis(2500);
/// How long to wait for words known to be missing, and at the very most after Stop.
const STALL: Duration = Duration::from_secs(3);
const END_LIMIT: Duration = Duration::from_secs(10);

/// What a live stream had transcribed when it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveTranscript {
    pub text: String,
    /// False when words may be missing: the caller has the whole recording to fall back on.
    pub complete: bool,
}

/// Decides when a stopped stream has said all it will. A turn's end alone doesn't: it may belong
/// to an earlier sentence than the last one spoken. Times in the recording are counted in audio,
/// so a slow upload doesn't stretch or squeeze them.
#[derive(Default)]
struct LiveEnd {
    /// Audio handed to the server so far.
    sent: Duration,
    /// Where speech was last heard, and where it last started again after a pause.
    speech: Option<Duration>,
    resumed: Option<Duration>,
    /// The quietest chunk yet: speech is told from the room's noise.
    floor: Option<f32>,
    /// Audio that had been sent when the last final text came: later speech can't be in it.
    covered: Duration,
    /// Words heard after the last final text.
    interim: String,
    /// Final text or a turn's end arrived since Stop.
    answered: bool,
    stopped: Option<Instant>,
    last_word: Option<Instant>,
}

impl LiveEnd {
    fn audio(&mut self, chunk: &AudioChunk) {
        let samples = chunk.pcm_le.len() as u64 / 2;
        let start = self.sent;
        self.sent += Duration::from_micros(samples * 1_000_000 / u64::from(TARGET_SAMPLE_RATE));
        let floor = self.floor.map_or(chunk.rms, |f| f.min(chunk.rms));
        self.floor = Some(floor);
        if chunk.rms >= (floor * 2.0).clamp(0.15, 0.35) {
            if self.speech.is_some_and(|last| start >= last + PAUSE) {
                self.resumed = Some(start);
            }
            self.speech = Some(self.sent);
        }
    }

    fn message(&mut self, msg: &ParsedLiveMessage, now: Instant) {
        if let Some(text) = &msg.interim {
            self.interim.clone_from(text);
        }
        if msg.finalized.is_some() {
            self.interim.clear();
            self.covered = self.sent;
        }
        if msg.interim.is_some() || msg.finalized.is_some() || msg.turn_complete {
            self.last_word = Some(now);
            if self.stopped.is_some() && (msg.finalized.is_some() || msg.turn_complete) {
                self.answered = true;
            }
        }
    }

    fn stop(&mut self, now: Instant) {
        self.stopped = Some(now);
    }

    fn missing(&self) -> bool {
        !self.interim.is_empty() || self.speech.is_some_and(|at| at > self.covered)
    }

    /// Once stopped: None to keep listening, else whether every word is in.
    fn verdict(&self, now: Instant) -> Option<bool> {
        let stopped = self.stopped?;
        if now.saturating_duration_since(stopped) >= END_LIMIT {
            return Some(self.answered && !self.missing());
        }
        let quiet =
            now.saturating_duration_since(self.last_word.map_or(stopped, |at| at.max(stopped)));
        if self.missing() {
            return (quiet >= STALL).then_some(false);
        }
        let split = self
            .resumed
            .is_some_and(|at| self.sent.saturating_sub(at) < IN_FLIGHT);
        let paused = self
            .speech
            .is_none_or(|at| self.sent.saturating_sub(at) >= TAIL_SILENCE);
        if self.answered || paused {
            let settle = if split { SETTLE_SPLIT } else { SETTLE };
            (quiet >= settle).then_some(true)
        } else {
            (quiet >= STALL).then_some(false)
        }
    }
}

/// Runs a live Gemini WebSocket streaming session until `audio_rx` closes and the server has
/// answered for all of it, or `cancel` is set.
pub fn run_live_stream(
    opts: &TranscribeOptions,
    audio_rx: &mpsc::Receiver<AudioChunk>,
    cancel: &AtomicBool,
    on_update: impl Fn(LiveUpdate),
) -> Result<LiveTranscript, String> {
    let url = format!("{LIVE_WS_URL}?key={}", opts.api_key.trim());
    stream_from(&url, opts, audio_rx, cancel, on_update)
}

fn stream_from(
    url: &str,
    opts: &TranscribeOptions,
    audio_rx: &mpsc::Receiver<AudioChunk>,
    cancel: &AtomicBool,
    on_update: impl Fn(LiveUpdate),
) -> Result<LiveTranscript, String> {
    let key = opts.api_key.trim();
    let mut req = url
        .into_client_request()
        .map_err(|_| "Invalid Gemini Live WebSocket URL.".to_string())?;
    let header_val = HeaderValue::from_str(key)
        .map_err(|_| "Gemini API key contains invalid header characters.".to_string())?;
    req.headers_mut().insert("x-goog-api-key", header_val);

    let (mut ws, _) = tungstenite::connect(req)
        .map_err(|_| "Could not connect to Gemini Live WebSocket.".to_string())?;

    // Send setup frame and wait for setupComplete before streaming PCM.
    let setup = build_live_setup(opts).to_string();
    ws.send(Message::Text(setup.into()))
        .map_err(|e| format!("Failed sending Gemini Live setup: {e}"))?;

    set_ws_read_timeout(&mut ws, Some(Duration::from_secs(8)));
    let mut setup_ok = false;
    for _ in 0..8 {
        match ws.read() {
            Ok(Message::Text(txt)) => {
                if parse_live_message(txt.as_str()).setup_complete {
                    setup_ok = true;
                    break;
                }
            }
            Ok(Message::Binary(bin)) => {
                if let Ok(txt) = std::str::from_utf8(&bin)
                    && parse_live_message(txt).setup_complete
                {
                    setup_ok = true;
                    break;
                }
            }
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => {
                return Err("Gemini Live closed the connection during setup.".into());
            }
            Ok(_) => {}
            Err(e) => return Err(format!("Gemini Live setup failed: {e}")),
        }
    }
    if !setup_ok {
        return Err("Gemini Live did not confirm setup.".into());
    }
    on_update(LiveUpdate::Connected);

    // Switch socket to short read timeout so we interleave upstream PCM and downstream text.
    set_ws_read_timeout(&mut ws, Some(Duration::from_millis(25)));
    let mut finalized = None;
    let mut end = LiveEnd::default();
    let mut closed_audio = false;

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = ws.close(None);
            return Err("Cancelled.".into());
        }
        if !closed_audio {
            match audio_rx.recv_timeout(Duration::from_millis(20)) {
                Ok(chunk) => {
                    end.audio(&chunk);
                    let frame = build_live_audio_frame(&chunk.pcm_le);
                    ws.send(Message::Text(frame.into()))
                        .map_err(|e| format!("Gemini Live send failed: {e}"))?;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    closed_audio = true;
                    end.stop(Instant::now());
                    // Signal end of audio stream so server flushes the final utterance.
                    let end_frame =
                        json!({ "realtimeInput": { "audioStreamEnd": true } }).to_string();
                    let _ = ws.send(Message::Text(end_frame.into()));
                }
            }
        }

        // Drain any ready server messages.
        loop {
            let message = match ws.read() {
                Ok(Message::Text(txt)) => parse_live_message(txt.as_str()),
                Ok(Message::Binary(bin)) => match std::str::from_utf8(&bin) {
                    Ok(txt) => parse_live_message(txt),
                    Err(_) => continue,
                },
                Ok(Message::Ping(p)) => {
                    let _ = ws.send(Message::Pong(p));
                    continue;
                }
                Ok(Message::Close(_)) => {
                    let _ = ws.close(None);
                    let complete = closed_audio && end.answered && !end.missing();
                    return finish_live(finalized, &end, complete);
                }
                Ok(_) => continue,
                Err(tungstenite::Error::Io(ref io))
                    if matches!(io.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    break;
                }
                Err(e) => {
                    if closed_audio {
                        let complete = end.answered && !end.missing();
                        return finish_live(finalized, &end, complete);
                    }
                    return Err(format!("Gemini Live stream error: {e}"));
                }
            };
            end.message(&message, Instant::now());
            handle_server_event(message, opts.style, &mut finalized, &on_update);
            // A chatty server must not hold the verdict back.
            if end.verdict(Instant::now()).is_some() {
                break;
            }
        }

        if let Some(complete) = end.verdict(Instant::now()) {
            let _ = ws.close(None);
            return finish_live(finalized, &end, complete);
        }
    }
}

/// The finalized text, with the unfinished words after it when the stream didn't get them all.
fn finish_live(
    finalized: Option<String>,
    end: &LiveEnd,
    complete: bool,
) -> Result<LiveTranscript, String> {
    let interim = end.interim.trim();
    if finalized.is_none() && interim.is_empty() {
        return Err("No finalized Live transcript.".into());
    }
    let mut text = finalized.unwrap_or_default().trim().to_owned();
    if !complete {
        append_transcript_chunk(&mut text, interim);
    }
    Ok(LiveTranscript { text, complete })
}

fn handle_server_event(
    ev: ParsedLiveMessage,
    style: TranscriptionStyle,
    finalized: &mut Option<String>,
    on_update: &impl Fn(LiveUpdate),
) {
    if let Some(text) = ev.interim {
        on_update(LiveUpdate::Interim(text));
    }
    if let Some(text) = ev.finalized
        && (!text.trim().is_empty() || (style == TranscriptionStyle::Smart && finalized.is_some()))
    {
        // Smart can rewrite or erase earlier turns. Only Verbatim sends deltas.
        let transcript = finalized.get_or_insert_default();
        match style {
            TranscriptionStyle::Smart => *transcript = text,
            TranscriptionStyle::Verbatim => append_transcript_chunk(transcript, &text),
        }
        on_update(LiveUpdate::Final(transcript.clone()));
    }
}

fn set_ws_read_timeout(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, timeout: Option<Duration>) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(timeout);
        }
        MaybeTlsStream::Rustls(tls) => {
            let _ = tls.sock.set_read_timeout(timeout);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_preview_and_result_follow_the_selected_mode() {
        for (style, chunks, expected) in [
            (
                TranscriptionStyle::Smart,
                ["Salı.", "Çarşamba.", "Çarşamba. Saat üç."],
                "Çarşamba. Saat üç.",
            ),
            (
                TranscriptionStyle::Verbatim,
                ["Salı", ",", "çarşamba."],
                "Salı, çarşamba.",
            ),
            (TranscriptionStyle::Smart, ["Salı.", "Çarşamba.", ""], ""),
        ] {
            let mut transcript = None;
            let preview = std::cell::RefCell::new(None);
            for text in chunks {
                let frame = json!({"serverContent":{"inputTranscription":{"text":text},"turnComplete":true}});
                handle_server_event(
                    parse_live_message(&frame.to_string()),
                    style,
                    &mut transcript,
                    &|u| *preview.borrow_mut() = Some(u),
                );
            }
            assert_eq!(
                preview.into_inner(),
                Some(LiveUpdate::Final(expected.into()))
            );
            let end = LiveEnd::default();
            assert_eq!(finish_live(transcript, &end, true).unwrap().text, expected);
        }
        assert!(finish_live(None, &LiveEnd::default(), true).is_err());
    }

    /// 100 ms of audio at a meter level: speech is about 0.5, a quiet room 0.05.
    fn chunk(rms: f32) -> AudioChunk {
        AudioChunk {
            pcm_le: vec![0; 3_200],
            rms,
        }
    }

    fn said(
        finalized: Option<&str>,
        interim: Option<&str>,
        turn_complete: bool,
    ) -> ParsedLiveMessage {
        ParsedLiveMessage {
            setup_complete: false,
            finalized: finalized.map(String::from),
            interim: interim.map(String::from),
            turn_complete,
        }
    }

    /// Speech, then `quiet` chunks of silence.
    fn spoke(end: &mut LiveEnd, speech: usize, quiet: usize) {
        for _ in 0..speech {
            end.audio(&chunk(0.5));
        }
        for _ in 0..quiet {
            end.audio(&chunk(0.05));
        }
    }

    #[test]
    fn an_earlier_sentences_end_does_not_end_the_dictation() {
        let mut end = LiveEnd::default();
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        end.audio(&chunk(0.05));
        spoke(&mut end, 10, 8);
        spoke(&mut end, 10, 0);
        end.stop(at(0));
        // The first sentence's answer, late: the second was spoken after a pause.
        end.message(&said(Some("Bir."), None, true), at(100));
        assert_eq!(end.verdict(at(1_500)), None);
        end.message(&said(None, Some("iki"), false), at(1_600));
        assert_eq!(end.verdict(at(3_000)), None, "words still unfinished");
        end.message(&said(Some("İki."), None, true), at(3_200));
        assert_eq!(end.verdict(at(3_300)), None);
        assert_eq!(end.verdict(at(5_800)), Some(true));
    }

    #[test]
    fn missing_words_and_a_silent_server_are_not_complete() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        // Unfinished words that never settle.
        let mut end = LiveEnd::default();
        spoke(&mut end, 10, 0);
        end.message(&said(None, Some("yarım"), false), at(0));
        end.stop(at(0));
        assert_eq!(end.verdict(at(2_000)), None);
        assert_eq!(end.verdict(at(3_000)), Some(false));
        // Speech after the last final text, and no word of it.
        let mut end = LiveEnd::default();
        end.audio(&chunk(0.05));
        spoke(&mut end, 5, 2);
        end.message(&said(Some("Bir."), None, true), at(0));
        spoke(&mut end, 5, 0);
        end.stop(at(100));
        assert_eq!(end.verdict(at(3_100)), Some(false));
        // Turn ends forever while words are missing: the limit still ends it.
        let mut end = LiveEnd::default();
        spoke(&mut end, 5, 0);
        end.stop(at(0));
        for i in 0..20 {
            end.message(&said(None, None, true), at(i * 1_000));
        }
        assert_eq!(end.verdict(at(10_000)), Some(false));
    }

    #[test]
    fn a_dictation_already_heard_ends_at_once() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        // Paused, then stopped: the server has nothing more to say.
        let mut end = LiveEnd::default();
        end.audio(&chunk(0.05));
        spoke(&mut end, 10, 0);
        end.message(&said(Some("Bir."), None, true), at(0));
        spoke(&mut end, 0, 20);
        end.stop(at(2_000));
        assert_eq!(end.verdict(at(2_500)), None);
        assert_eq!(end.verdict(at(2_800)), Some(true));
        // Stopped while speaking: the answer that follows ends it.
        let mut end = LiveEnd::default();
        end.audio(&chunk(0.05));
        spoke(&mut end, 10, 0);
        end.stop(at(0));
        assert_eq!(end.verdict(at(900)), None);
        end.message(&said(Some("Bir."), None, true), at(1_000));
        assert_eq!(end.verdict(at(1_800)), Some(true));
    }

    /// Gemini Live's side of one dictation, on a local socket: after the audio ends, each reply
    /// that many milliseconds later, then silence until the client leaves.
    fn fake_server(replies: Vec<(u64, Value)>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            while let Ok(message) = ws.read() {
                let Message::Text(text) = message else {
                    continue;
                };
                if text.contains("\"setup\"") {
                    let ready = json!({ "setupComplete": {} }).to_string();
                    ws.send(Message::Text(ready.into())).unwrap();
                } else if text.contains("audioStreamEnd") {
                    break;
                }
            }
            for (after, reply) in replies {
                std::thread::sleep(Duration::from_millis(after));
                if ws.send(Message::Text(reply.to_string().into())).is_err() {
                    return;
                }
            }
            while ws.read().is_ok() {}
        });
        url
    }

    /// Two sentences with a pause between, stopped right after the second.
    fn dictate(replies: Vec<(u64, Value)>) -> LiveTranscript {
        let url = fake_server(replies);
        let (tx, rx) = mpsc::sync_channel(64);
        for (rms, chunks) in [(0.05, 1), (0.5, 3), (0.05, 6), (0.5, 3)] {
            for _ in 0..chunks {
                tx.send(chunk(rms)).unwrap();
            }
        }
        drop(tx);
        let opts = TranscribeOptions {
            api_key: "test".into(),
            model: VoiceModel::GeminiLiveTranscribe,
            style: TranscriptionStyle::Verbatim,
            language: None,
            custom_vocabulary: Vec::new(),
        };
        stream_from(&url, &opts, &rx, &AtomicBool::new(false), |_| {}).unwrap()
    }

    fn sentence(text: &str) -> Value {
        json!({"serverContent":{"inputTranscription":{"text":text},"turnComplete":true}})
    }

    #[test]
    fn a_last_sentence_two_seconds_late_is_still_heard() {
        let heard = dictate(vec![(0, sentence("Bir.")), (2_000, sentence("İki."))]);
        assert_eq!(
            heard,
            LiveTranscript {
                text: "Bir. İki.".into(),
                complete: true
            }
        );
    }

    #[test]
    fn an_unfinished_last_sentence_is_reported_as_missing_words() {
        let interim = json!({"serverContent":{"interimInputTranscription":{"text":"iki"}}});
        let heard = dictate(vec![(0, sentence("Bir.")), (100, interim)]);
        assert_eq!(
            heard,
            LiveTranscript {
                text: "Bir. iki".into(),
                complete: false
            }
        );
    }

    #[test]
    fn setup_frame_includes_model_mode_language_and_vocab() {
        let opts = TranscribeOptions {
            api_key: "test".into(),
            model: VoiceModel::GeminiLiveTranscribe,
            style: TranscriptionStyle::Smart,
            language: Some("tr-TR".into()),
            custom_vocabulary: vec!["GitViber".into(), "nextest".into()],
        };
        let setup = build_live_setup(&opts);
        assert_eq!(setup["setup"]["model"], "models/gemini-transcribe-live-1");
        assert_eq!(setup["setup"]["inputAudioTranscription"]["mode"], "SMART");
        assert_eq!(
            setup["setup"]["inputAudioTranscription"]["languageCodes"][0],
            "tr-TR"
        );
        assert_eq!(
            setup["setup"]["inputAudioTranscription"]["customVocabulary"][0],
            "GitViber"
        );
    }

    #[test]
    fn parses_live_messages_and_ignores_hostile_json() {
        assert!(parse_live_message(r#"{"setupComplete":{}}"#).setup_complete);
        assert_eq!(
            parse_live_message(
                r#"{"serverContent":{"interimInputTranscription":{"text":"merhaba dünya"}}}"#
            )
            .interim
            .as_deref(),
            Some("merhaba dünya")
        );
        let combined = parse_live_message(
            r#"{"serverContent":{"inputTranscription":{"text":"Merhaba dünya."},"turnComplete":true}}"#,
        );
        assert_eq!(combined.finalized.as_deref(), Some("Merhaba dünya."));
        assert!(combined.turn_complete);
        // Model replies must never leak into dictated terminal input.
        assert_eq!(
            parse_live_message(
                r#"{"serverContent":{"modelTurn":{"parts":[{"text":"Sure, I can help!"}]}}}"#
            )
            .finalized,
            None
        );
        assert_eq!(
            parse_live_message("not valid json {{{"),
            ParsedLiveMessage::default()
        );
    }

    #[test]
    fn wav_header_is_valid_16khz_mono_pcm() {
        let pcm = vec![0_u8; 3_200];
        let wav = encode_wav_16k_mono(&pcm);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 3_200);
        assert_eq!(wav[24..28], 16_000_u32.to_le_bytes());
        assert_eq!(wav[40..44], 3_200_u32.to_le_bytes());
    }

    #[test]
    fn batch_requests_use_current_models_and_say_when_the_key_is_the_problem() {
        assert_eq!(VoiceModel::Flash.api_id(), "gemini-3.5-flash-lite");
        assert_eq!(VoiceModel::Pro.api_id(), "gemini-3.8-flash");
        let bad_key = r#"{"error":{"code":400,"message":"API key not valid."}}"#;
        assert!(batch_error(400, bad_key).contains("API key"));
        assert!(batch_error(403, "").contains("API key"));
        assert!(!batch_error(400, "bad audio").contains("API key"));
    }

    #[test]
    fn extracts_rest_transcript_safely() {
        let json = json!({
            "candidates": [{
                "content": {
                    "parts": [
                        { "text": "internal thought", "thought": true },
                        { "text": "  fix the terminal rename bug  " }
                    ]
                }
            }]
        });
        assert_eq!(
            extract_rest_transcript(&json),
            "fix the terminal rename bug"
        );
        assert_eq!(extract_rest_transcript(&json!({})), "");
    }
}
