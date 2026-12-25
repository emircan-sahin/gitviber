//! Bundled cute minimalist companion avatars for terminal & AI agent sessions.
//! Loaded through [`crate::assets::Assets`] as `avatars/<name>.png` so GPUI renders them as
//! full-color sprites (`img(...)`) rather than monochrome SVG masks.

use gpui_kit::SharedString;

pub const COBALT: &str = "avatars/cobalt.png";
pub const CORAL: &str = "avatars/coral.png";
pub const EMERALD: &str = "avatars/emerald.png";
pub const VIOLET: &str = "avatars/violet.png";
pub const AMBER: &str = "avatars/amber.png";
pub const PINK: &str = "avatars/pink.png";

pub const ALL: &[&str] = &[COBALT, CORAL, EMERALD, VIOLET, AMBER, PINK];

pub fn png(path: &str) -> Option<&'static [u8]> {
    match path {
        COBALT => Some(include_bytes!("../assets/avatars/cobalt.png")),
        CORAL => Some(include_bytes!("../assets/avatars/coral.png")),
        EMERALD => Some(include_bytes!("../assets/avatars/emerald.png")),
        VIOLET => Some(include_bytes!("../assets/avatars/violet.png")),
        AMBER => Some(include_bytes!("../assets/avatars/amber.png")),
        PINK => Some(include_bytes!("../assets/avatars/pink.png")),
        _ => None,
    }
}

pub fn list(path: &str) -> Vec<SharedString> {
    if path.is_empty() || path == "avatars" || path == "avatars/" {
        ALL.iter().copied().map(SharedString::new_static).collect()
    } else {
        Vec::new()
    }
}

/// Maps a known AI coding agent to its signature mascot avatar, or assigns a deterministic
/// buddy from `seed` (typically the terminal group id) for plain shell sessions.
pub fn index_for_agent(agent: Option<&str>, seed: u64) -> usize {
    if let Some(name) = agent {
        let lower = name.to_ascii_lowercase();
        if lower.contains("claude") {
            return 1; // coral cloud
        }
        if lower.contains("codex") || lower.contains("openai") {
            return 2; // emerald squircle
        }
        if lower.contains("gemini") {
            return 0; // cobalt circle
        }
        if lower.contains("antigravity") || lower.contains("cursor") || lower.contains("windsurf") {
            return 3; // violet hex
        }
        if lower.contains("opencode") || lower.contains("aider") || lower.contains("goose") {
            return 4; // amber triangle
        }
        if lower.contains("copilot") || lower.contains("amp") {
            return 5; // pink drop
        }
    }
    (seed as usize) % ALL.len()
}

pub fn path(index: usize) -> &'static str {
    ALL[index % ALL.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_avatar_is_valid_png() {
        for &p in ALL {
            let bytes = png(p).expect("avatar bundled");
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "{p} is not PNG");
        }
        assert_eq!(path(index_for_agent(Some("Claude Code"), 0)), CORAL);
        assert_eq!(path(index_for_agent(Some("Codex"), 0)), EMERALD);
        assert_eq!(path(index_for_agent(Some("Gemini CLI"), 0)), COBALT);
    }
}
