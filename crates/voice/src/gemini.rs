//! Gemini speech-to-text providers:
//! 1. **Gemini Live Transcribe (`gemini-transcribe-live-1`)** over WebSocket (`tungstenite` +
//!    `rustls-tls-webpki-roots`), streaming 16 kHz mono PCM frames for low-latency live preview
//!    and finalized transcripts.
//! 2. **Gemini 2.5 Flash / Gemini 2.5 Pro** REST `generateContent` via `ureq` for batch cleanup
//!    or automatic fallback if the live WebSocket cannot connect.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::mpsc;
use std::time::Duration;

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
    Gemini25Flash,
    Gemini25Pro,
}

impl VoiceModel {
    pub fn api_id(self) -> &'static str {
        match self {
            Self::GeminiLiveTranscribe => "gemini-transcribe-live-1",
            Self::Gemini25Flash => "gemini-2.5-flash",
            Self::Gemini25Pro => "gemini-2.5-pro",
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

/// Transcribes a complete 16 kHz mono PCM recording using Gemini 2.5 Flash or Pro REST API.
pub fn transcribe_batch_pcm(
    opts: &TranscribeOptions,
    pcm_le: &[u8],
    model_override: Option<VoiceModel>,
) -> Result<String, String> {
    if pcm_le.len() < 3_200 {
        return Ok(String::new());
    }
    let model = model_override.unwrap_or(match opts.model {
        VoiceModel::GeminiLiveTranscribe => VoiceModel::Gemini25Flash,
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

    let gen_config = if matches!(model, VoiceModel::Gemini25Flash) {
        json!({
            "temperature": 0.0,
            "thinkingConfig": { "thinkingBudget": 0 }
        })
    } else {
        json!({ "temperature": 0.0 })
    };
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
        }],
        "generationConfig": gen_config
    });

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(45)))
        .build()
        .new_agent();
    let url = format!("{REST_BASE}/{}:generateContent", model.api_id());
    let mut resp = agent
        .post(&url)
        .header("x-goog-api-key", opts.api_key.trim())
        .send_json(&body)
        .map_err(|e| match e {
            ureq::Error::StatusCode(401 | 403) => {
                "Gemini API key was rejected (HTTP 401/403).".to_string()
            }
            ureq::Error::StatusCode(429) => {
                "Gemini rate limit reached. Wait a moment and try again.".to_string()
            }
            ureq::Error::StatusCode(code) => format!("Gemini transcription failed (HTTP {code})."),
            other => format!("Network error contacting Gemini: {other}"),
        })?;
    let val: Value = resp
        .body_mut()
        .read_json()
        .map_err(|e| format!("Invalid JSON from Gemini: {e}"))?;
    Ok(extract_rest_transcript(&val))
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

/// Runs a live Gemini WebSocket streaming session until `audio_rx` closes or fails.
/// Returns all finalized text collected during the live stream.
pub fn run_live_stream(
    opts: &TranscribeOptions,
    audio_rx: &mpsc::Receiver<AudioChunk>,
    on_update: impl Fn(LiveUpdate),
) -> Result<String, String> {
    let key = opts.api_key.trim();
    let ws_url = format!("{LIVE_WS_URL}?key={key}");
    let mut req = ws_url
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
    let mut closed_audio = false;

    loop {
        if !closed_audio {
            match audio_rx.recv_timeout(Duration::from_millis(20)) {
                Ok(chunk) => {
                    let frame = build_live_audio_frame(&chunk.pcm_le);
                    ws.send(Message::Text(frame.into()))
                        .map_err(|e| format!("Gemini Live send failed: {e}"))?;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    closed_audio = true;
                    // Signal end of audio stream so server flushes the final utterance.
                    let end_frame =
                        json!({ "realtimeInput": { "audioStreamEnd": true } }).to_string();
                    let _ = ws.send(Message::Text(end_frame.into()));
                    set_ws_read_timeout(&mut ws, Some(Duration::from_millis(1200)));
                }
            }
        }

        // Drain any ready server messages; exit immediately once TurnComplete arrives after stop.
        let mut saw_turn_end = false;
        loop {
            match ws.read() {
                Ok(Message::Text(txt)) => {
                    handle_server_event(
                        parse_live_message(txt.as_str()),
                        opts.style,
                        &mut finalized,
                        &mut saw_turn_end,
                        &on_update,
                    );
                    if closed_audio && saw_turn_end {
                        break;
                    }
                }
                Ok(Message::Binary(bin)) => {
                    if let Ok(txt) = std::str::from_utf8(&bin) {
                        handle_server_event(
                            parse_live_message(txt),
                            opts.style,
                            &mut finalized,
                            &mut saw_turn_end,
                            &on_update,
                        );
                        if closed_audio && saw_turn_end {
                            break;
                        }
                    }
                }
                Ok(Message::Ping(p)) => {
                    let _ = ws.send(Message::Pong(p));
                }
                Ok(Message::Close(_)) => {
                    let _ = ws.close(None);
                    return finish_live(finalized);
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(ref io))
                    if matches!(io.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    break;
                }
                Err(e) => {
                    if closed_audio {
                        break;
                    }
                    return Err(format!("Gemini Live stream error: {e}"));
                }
            }
        }

        if closed_audio {
            break;
        }
    }

    let _ = ws.close(None);
    finish_live(finalized)
}

fn finish_live(finalized: Option<String>) -> Result<String, String> {
    finalized
        .map(|s| s.trim().to_owned())
        .ok_or_else(|| "No finalized Live transcript.".into())
}

fn handle_server_event(
    ev: ParsedLiveMessage,
    style: TranscriptionStyle,
    finalized: &mut Option<String>,
    saw_turn_end: &mut bool,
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
    if ev.turn_complete {
        *saw_turn_end = true;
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
                    &mut false,
                    &|u| *preview.borrow_mut() = Some(u),
                );
            }
            assert_eq!(
                preview.into_inner(),
                Some(LiveUpdate::Final(expected.into()))
            );
            assert_eq!(finish_live(transcript).unwrap(), expected);
        }
        assert!(finish_live(None).is_err());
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
