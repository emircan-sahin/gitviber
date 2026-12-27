//! Cross-platform voice dictation backend for GitViber (macOS + Linux).
//!
//! - [`secret`]: AES-256-GCM encrypted API key storage + `GEMINI_API_KEY` env var fallback.
//! - [`audio`]: `cpal` microphone capture with 16 kHz mono PCM software resampling & RMS metering.
//! - [`gemini`]: Gemini Live streaming, the text cleanup and batch transcription.
//! - `tidy`: whether a cleaned-up dictation still says what was said.
//! - [`hotkey`]: Debounced modifier-tap / hold state machine + macOS local `NSEvent` monitor.
//! - [`session`]: Orchestrated [`VoiceSession`] with fallback and text sanitization.

pub mod audio;
pub mod gemini;
pub mod hotkey;
pub mod secret;
pub mod session;
mod tidy;

pub use audio::list_input_devices;
pub use gemini::{KEY_REFUSED, TranscribeOptions, TranscriptionStyle, test_api_key};
pub use hotkey::{
    HotkeyAction, LocalKeyEvent, MicPermission, ModifierKey, ModifierTapMachine, TriggerMode,
    mic_permission,
};
pub use secret::{clear_api_key, has_env_key, has_saved_key, load_api_key, save_api_key};
pub use session::{
    DEFAULT_MAX_DURATION, VoiceEvent, VoiceSession, sanitize_for_field, sanitize_for_terminal,
};
