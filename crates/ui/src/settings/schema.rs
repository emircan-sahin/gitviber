use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::keymap::{IS_MAC, Overrides, Preset, clean_overrides};
use crate::theme::ThemeId;

pub const DEFAULT_FONT_SIZE: f32 = 13.5;
pub const CODE_FONT_MIN: f32 = 10.0;
pub const CODE_FONT_MAX: f32 = 24.0;
pub const DEFAULT_TERMINAL_FONT_SIZE: f32 = 14.0;
pub const TERMINAL_FONT_MIN: f32 = 8.0;
pub const TERMINAL_FONT_MAX: f32 = 32.0;
pub const DEFAULT_READING_FONT_SIZE: f32 = 18.0;
pub const READING_FONT_MIN: f32 = 12.0;
pub const READING_FONT_MAX: f32 = 32.0;
/// Whole-app zoom steps. Separate from the code font size.
pub const UI_SCALES: &[f32] = &[0.8, 0.9, 1.0, 1.1, 1.2, 1.3, 1.4, 1.5];
pub const CODE_FONT_WEIGHTS: &[(u16, &str)] = &[
    (300, "Light"),
    (400, "Regular"),
    (500, "Medium"),
    (600, "Semibold"),
];
pub const UI_FONT_WEIGHTS: &[(u16, &str)] = &[(400, "Regular"), (500, "Medium")];
/// The window's opacity in percent, 100 solid; each theme stops higher where its text keeps 3:1
/// over any desktop (theme::opacity_floor).
pub const WINDOW_OPACITY: Range = Range {
    min: 50.0,
    max: 100.0,
    step: 5.0,
};
/// The radius the desktop behind a see-through window is blurred by; 0 leaves it sharp.
pub const BACKGROUND_BLUR: Range = Range {
    min: 0.0,
    max: 40.0,
    step: 1.0,
};
/// Minutes between background fetches; 0 is off.
pub const FETCH_INTERVALS: &[u32] = &[0, 5, 15, 30];
/// Seconds a command runs before its end is news.
pub const LONG_COMMAND_SECONDS: &[u32] = &[5, 10, 30, 60, 300];
/// Percent a split terminal's other panes fade; 0 is off.
pub const DIM_LEVELS: &[u32] = &[0, 10, 20, 35, 50];
/// Lines of history each terminal keeps.
pub const SCROLLBACK_LINES: &[u32] = &[1_000, 10_000, 50_000, 100_000];
pub const TERMINAL_LINE_HEIGHTS: &[f32] = &[1.0, 1.1, 1.2, 1.3, 1.4];
/// Minimum WCAG contrast ratio enforced on terminal foregrounds; 1.0 disables adjustment (Ghostty's default).
pub const TERMINAL_MINIMUM_CONTRASTS: &[f32] = &[1.0, 1.5, 3.0, 4.5];
/// Browser tabs out of sight whose pages stay alive; the rest park.
pub const BROWSER_LIVE_HIDDEN: &[u32] = &[0, 1, 2, 3, 4];
/// Minutes a browser tab's page stays alive out of sight; 0 is until the cap parks it.
pub const BROWSER_PARK_AFTER: &[u32] = &[0, 5, 10, 30, 60];
/// Agents' tabs drawing out of sight at once; past it the longest unused sleeps.
pub const BROWSER_AGENT_DRAWN: &[u32] = &[4, 8, 12, 16, 24];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub min: f32,
    pub max: f32,
    pub step: f32,
}

impl Range {
    /// `v` on the range's steps, inside it.
    pub fn snap(self, v: f32) -> f32 {
        if !v.is_finite() {
            return self.min;
        }
        let snapped = self.min + ((v - self.min) / self.step).round() * self.step;
        snapped.clamp(self.min, self.max)
    }
}

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant,)*
        }

        impl $name {
            pub const ALL: &[$name] = &[$($name::$variant),*];

            /// The name settings store it under, which is also its label.
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text,)* }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some($name::$variant),)* _ => None }
            }
        }
    };
}

string_enum!(
    /// System follows the OS between `light_theme` and `dark_theme`.
    Appearance { System = "system", Light = "light", Dark = "dark" }
);
string_enum!(CodeFont {
    SfMono = "SF Mono",
    GeistMono = "Geist Mono",
    JetBrainsMono = "JetBrains Mono",
    Menlo = "Menlo",
    Monaco = "Monaco",
    CourierNew = "Courier New",
    Custom = "Custom",
});
string_enum!(
    /// "Editor" follows the code font; the rest are its presets, or Custom by name.
    TerminalFont {
        Editor = "Editor",
        SfMono = "SF Mono",
        GeistMono = "Geist Mono",
        JetBrainsMono = "JetBrains Mono",
        Menlo = "Menlo",
        Monaco = "Monaco",
        CourierNew = "Courier New",
        Custom = "Custom",
    }
);
string_enum!(
    /// Terminal color palette: follow the app theme or pick a standalone theme.
    TerminalColorTheme {
        App = "app",
        GruberDarker = "gruber-darker",
        TokyoNight = "tokyo-night",
        CatppuccinMocha = "catppuccin-mocha",
        Nord = "nord",
        RosePine = "rose-pine",
        SolarizedDark = "solarized-dark",
    }
);

impl TerminalColorTheme {
    pub fn label(self) -> &'static str {
        match self {
            Self::App => "Follow app theme",
            Self::GruberDarker => "Gruber Darker",
            Self::TokyoNight => "Tokyo Night",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::Nord => "Nord",
            Self::RosePine => "Rosé Pine",
            Self::SolarizedDark => "Solarized Dark",
        }
    }
}

string_enum!(
    /// Where URLs clicked in a terminal open by default.
    OpenLinksIn {
        LocalInApp = "local_in_app",
        BuiltIn = "built_in",
        External = "external",
    }
);
string_enum!(
    /// Whether voice dictation cleans filler words or transcribes verbatim.
    VoiceStyleSetting {
        Smart = "smart",
        Verbatim = "verbatim",
    }
);
string_enum!(
    /// Tap once to toggle recording, or hold while speaking.
    VoiceTriggerSetting {
        TapToToggle = "tap",
        HoldToTalk = "hold",
    }
);
string_enum!(
    /// Quick single-modifier key for in-app voice dictation (macOS Left/Right Command or Option,
    /// Linux Alt/Super, or Off to use the chord shortcut only).
    VoiceModifierSetting {
        LeftCommand = "left-cmd",
        RightCommand = "right-cmd",
        LeftOption = "left-opt",
        RightOption = "right-opt",
        Off = "off",
    }
);
string_enum!(
    /// Two-finger horizontal trackpad swipe direction for switching terminal panes and tabs.
    TerminalSwipe {
        Natural = "natural",
        Reversed = "reversed",
        Off = "off",
    }
);

string_enum!(
    /// System chime played when notification sound is turned on.
    NotifySound {
        Glass = "Glass",
        Pop = "Pop",
        Hero = "Hero",
        Ping = "Ping",
        Purr = "Purr",
        Submarine = "Submarine",
        System = "System",
    }
);

string_enum!(UiFont {
    System = "System",
    Geist = "Geist",
    HelveticaNeue = "Helvetica Neue",
    AvenirNext = "Avenir Next",
    Custom = "Custom",
});
string_enum!(
    /// A rendered document's body text. "Interface" follows the interface font.
    ReadingFont {
        Charter = "Charter",
        IowanOldStyle = "Iowan Old Style",
        Georgia = "Georgia",
        Interface = "Interface",
        Custom = "Custom",
    }
);
string_enum!(
    /// How wide a rendered document's text runs: a readable column of about 70 characters, or a
    /// share of the pane.
    MarkdownWidth {
        Readable = "Readable",
        Half = "50%",
        ThreeQuarters = "75%",
        Full = "100%",
    }
);
string_enum!(Whitespace { Amount = "amount", All = "all" });
string_enum!(
    /// What ⌥ does in the terminal on macOS: type characters, or send Meta from the left ⌥, the
    /// right one or either.
    OptionKey { Off = "off", Left = "left", Right = "right", Both = "both" }
);
string_enum!(
    /// A restored terminal an agent was running in: its resume command typed at the prompt, run, or neither.
    ResumeMode { Type = "type", Run = "run", Off = "off" }
);
string_enum!(TerminalCursor { Block = "block", Bar = "bar", Underline = "underline" });
string_enum!(
    /// How a changed image shows its two versions.
    ImageCompare { Side = "side", Swipe = "swipe", Onion = "onion" }
);

impl CodeFont {
    /// Only macOS has these; elsewhere they'd render as the system monospace under a wrong name.
    pub fn mac_only(self) -> bool {
        matches!(self, Self::SfMono | Self::Menlo | Self::Monaco)
    }

    /// The presets this platform can show.
    pub fn choices() -> impl Iterator<Item = CodeFont> {
        Self::ALL
            .iter()
            .copied()
            .filter(|f| IS_MAC || !f.mac_only())
    }

    /// SF Mono on macOS; elsewhere a font that looks the same on every desktop.
    pub fn platform_default() -> Self {
        if IS_MAC {
            Self::SfMono
        } else {
            Self::JetBrainsMono
        }
    }
}

impl UiFont {
    pub fn mac_only(self) -> bool {
        matches!(self, Self::HelveticaNeue | Self::AvenirNext)
    }

    pub fn choices() -> impl Iterator<Item = UiFont> {
        Self::ALL
            .iter()
            .copied()
            .filter(|f| IS_MAC || !f.mac_only())
    }
}

impl MarkdownWidth {
    /// The share of the pane, or None for the readable column.
    pub fn fraction(self) -> Option<f32> {
        match self {
            Self::Readable => None,
            Self::Half => Some(0.5),
            Self::ThreeQuarters => Some(0.75),
            Self::Full => Some(1.),
        }
    }
}

impl ReadingFont {
    /// The serif presets ship with macOS; elsewhere they'd fall back to some other face.
    pub fn mac_only(self) -> bool {
        matches!(self, Self::Charter | Self::IowanOldStyle | Self::Georgia)
    }

    pub fn choices() -> impl Iterator<Item = ReadingFont> {
        Self::ALL
            .iter()
            .copied()
            .filter(|f| IS_MAC || !f.mac_only())
    }
}

impl TerminalFont {
    pub fn mac_only(self) -> bool {
        matches!(self, Self::SfMono | Self::Menlo | Self::Monaco)
    }
}

/// The syntax themes for a dark app, by id, with their labels. Colors come with the code view.
pub const SYNTAX_THEMES: &[(&str, &str)] = &[
    ("github-dark-default", "GitHub Dark"),
    ("dark-plus", "VS Code Dark+"),
    ("one-dark-pro", "One Dark Pro"),
    ("vitesse-dark", "Vitesse Dark"),
    ("tokyo-night", "Tokyo Night"),
    ("solarized-dark", "Solarized Dark"),
    ("catppuccin-mocha", "Catppuccin Mocha"),
    ("vesper", "Vesper"),
    ("houston", "Houston"),
    // Muted, low-saturation palettes.
    ("nord", "Nord"),
    ("rose-pine", "Rosé Pine"),
    ("kanagawa-wave", "Kanagawa Wave"),
    ("everforest-dark", "Everforest Dark"),
    ("poimandres", "Poimandres"),
];

pub const LIGHT_SYNTAX_THEMES: &[(&str, &str)] = &[
    ("github-light-default", "GitHub Light"),
    ("light-plus", "VS Code Light+"),
    ("one-light", "One Light"),
    ("vitesse-light", "Vitesse Light"),
    ("catppuccin-latte", "Catppuccin Latte"),
    ("min-light", "Min Light"),
    ("solarized-light", "Solarized Light"),
    ("rose-pine-dawn", "Rosé Pine Dawn"),
    ("kanagawa-lotus", "Kanagawa Lotus"),
    ("everforest-light", "Everforest Light"),
];

/// The agent CLIs Commit Messages knows, each with the reasoning efforts it takes.
pub const SUGGEST_PRESETS: &[(&str, &[&str])] = &[
    ("claude", &["low", "medium", "high", "xhigh", "max"]),
    ("codex", &["minimal", "low", "medium", "high", "xhigh"]),
    ("agy", &["none", "low", "medium", "high", "xhigh", "max"]),
    (
        "opencode",
        &["minimal", "low", "medium", "high", "xhigh", "max"],
    ),
    (
        "pi",
        &["off", "minimal", "low", "medium", "high", "xhigh", "max"],
    ),
    ("llm", &[]),
];

/// A known agent CLI as Settings shows it: what picking it types, how it takes a model and an
/// effort, and where its current model ids are listed. New models come out every few months, so
/// `model` is only the default and any id is taken.
#[derive(Debug)]
pub struct AgentPreset {
    pub key: &'static str,
    pub label: &'static str,
    pub command: &'static str,
    pub model_flag: &'static str,
    pub model: &'static str,
    /// The page that lists its models: label, url.
    pub models: (&'static str, &'static str),
    /// The flag (a trailing `=` takes the level joined), its levels, and the level until one is
    /// picked ("" is the CLI's own).
    pub effort: Option<(&'static str, &'static [&'static str], &'static str)>,
    /// Flags every run gets, for a faster start, then the tools a guided review may use (it reads
    /// a patch file), and the tools for the rest (none).
    pub lean: Option<(&'static str, &'static str, &'static str)>,
    /// Listed under Others, to keep the picker narrow.
    pub other: bool,
    /// Its bare program is an interactive session of its own, which Ask Agent opens.
    pub session: bool,
}

/// As SUGGEST_PRESETS, with what the settings page says about each.
pub const AGENT_PRESETS: &[AgentPreset] = &[
    AgentPreset {
        key: "claude",
        label: "Claude Code",
        command: "claude -p",
        model_flag: "--model",
        model: "sonnet",
        models: (
            "Anthropic's model list",
            "https://platform.claude.com/docs/en/about-claude/models/overview",
        ),
        effort: Some(("--effort", SUGGEST_PRESETS[0].1, "medium")),
        // Measured on a 5-line commit: 50 s and 6 turns with the user's MCP servers, skills and
        // xhigh effort; 8 s and 1 turn with these and medium. Read is all a guided review needs.
        lean: Some((
            "--strict-mcp-config --no-session-persistence --disable-slash-commands",
            "--tools Read,Grep,Glob",
            "--tools \"\"",
        )),
        other: false,
        session: false,
    },
    AgentPreset {
        key: "codex",
        label: "Codex",
        command: "codex exec",
        model_flag: "-m",
        model: "gpt-6-luna",
        models: (
            "OpenAI's Codex models",
            "https://developers.openai.com/codex/models",
        ),
        // A config override, one argument: core runs argv without a shell.
        effort: Some(("-c model_reasoning_effort=", SUGGEST_PRESETS[1].1, "medium")),
        lean: None,
        other: false,
        session: true,
    },
    AgentPreset {
        key: "agy",
        label: "Antigravity CLI",
        command: "agy -p",
        model_flag: "--model",
        model: "gemini-4-neon",
        models: ("Antigravity models (`agy models`)", "https://models.dev"),
        effort: Some(("--effort", SUGGEST_PRESETS[2].1, "medium")),
        lean: Some(("--disable-slash-commands", "", "")),
        other: false,
        session: true,
    },
    AgentPreset {
        key: "opencode",
        label: "opencode",
        command: "opencode run --agent plan",
        model_flag: "-m",
        model: "anthropic/claude-sonnet-5",
        models: ("models.dev", "https://models.dev"),
        effort: Some(("--variant", SUGGEST_PRESETS[3].1, "")),
        lean: None,
        other: true,
        session: true,
    },
    AgentPreset {
        key: "pi",
        label: "pi",
        command: "pi -p --no-tools --no-session",
        model_flag: "--model",
        model: "anthropic/claude-sonnet-5",
        models: ("pi's model list", "https://pi.dev/models"),
        effort: Some(("--thinking", SUGGEST_PRESETS[4].1, "medium")),
        lean: None,
        other: true,
        session: true,
    },
    AgentPreset {
        key: "llm",
        label: "llm",
        command: "llm",
        model_flag: "-m",
        model: "gpt-6-luna",
        models: (
            "llm models",
            "https://llm.datasette.io/en/stable/usage.html#listing-available-models",
        ),
        // Only `-o reasoning_effort` for some OpenAI models.
        effort: None,
        lean: None,
        other: true,
        session: false,
    },
];

/// Every provider's current model ids on one page, for a custom command.
pub const ALL_MODELS: (&str, &str) = ("models.dev", "https://models.dev");

impl AgentPreset {
    /// The preset a command is, typed exactly as picking it types it.
    pub fn of(command: &str) -> Option<&'static AgentPreset> {
        AGENT_PRESETS.iter().find(|p| p.command == command.trim())
    }

    /// The model it runs with: the user's id, or the default until they type one.
    pub fn model_in(&self, models: &BTreeMap<String, String>) -> String {
        models
            .get(self.key)
            .map_or(self.model, String::as_str)
            .trim()
            .to_string()
    }

    /// The effort it runs with: the user's, or its default until they pick one.
    pub fn effort_in(&self, efforts: &BTreeMap<String, String>) -> String {
        match self.effort {
            Some((_, _, default)) => efforts.get(self.key).map_or(default, String::as_str).into(),
            None => String::new(),
        }
    }

    /// The model and effort a run passes, from the model as saved and the effort picked (None:
    /// none yet, so the preset's own). Antigravity's ids may carry their level
    /// ("gemini-4-neon-high"), which `--effort` also sets and refuses to hear twice, and some of
    /// its models take no effort at all.
    pub fn model_effort(&self, model: &str, picked: Option<&str>) -> (String, String) {
        // A CLI with no effort flag gets none, whatever was saved under its name.
        let effort = self
            .effort
            .map_or("", |(_, _, default)| picked.unwrap_or(default))
            .to_string();
        let plain = |effort| (model.to_string(), effort);
        if self.key != "agy" {
            return plain(effort);
        }
        if model == "pro" || model.starts_with("gemini-pro-orchestrator") {
            return plain(String::new());
        }
        match (split_level(model), picked) {
            (Some((family, level)), None) => (family.into(), level.into()),
            (Some((family, _)), Some(picked)) if !picked.is_empty() => (family.into(), effort),
            _ => plain(effort),
        }
    }

    /// `--effort <level>`, or `-c model_reasoning_effort=<level>` for a flag taking it joined.
    pub fn effort_arg(&self, level: &str) -> String {
        let flag = self.effort.map_or("", |e| e.0);
        if flag.ends_with('=') {
            format!("{flag}{level}")
        } else {
            format!("{flag} {level}")
        }
    }
}

impl AgentPreset {
    /// The flags every run gets (`reads`: a guided review's, which may read files); "" for none.
    pub fn lean_flags(&self, reads: bool) -> String {
        match self.lean {
            Some((flags, tools, none)) => format!("{flags} {}", if reads { tools } else { none }),
            None => String::new(),
        }
    }
}

/// The command as run: a preset's with its lean flags (`reads`: a guided review's; `lean` false
/// leaves them out, for a CLI too old to know them), model and effort; a custom one carries its
/// own, as typed.
pub fn command_line(
    command: &str,
    models: &BTreeMap<String, String>,
    efforts: &BTreeMap<String, String>,
    reads: bool,
    lean: bool,
) -> String {
    let Some(p) = AgentPreset::of(command) else {
        return command.to_string();
    };
    // Antigravity's `-p` takes the word after it as the prompt, so it goes last.
    let (command, last) = match command.trim().strip_suffix(" -p") {
        Some(program) if p.key == "agy" => (program, Some("-p")),
        _ => (command.trim(), None),
    };
    let mut parts = vec![command.to_string()];
    if lean && p.lean.is_some() {
        parts.push(p.lean_flags(reads).trim().to_string());
    }
    let (model, effort) =
        p.model_effort(&p.model_in(models), efforts.get(p.key).map(String::as_str));
    if !model.is_empty() {
        parts.push(format!("{} {model}", p.model_flag));
    }
    if !effort.is_empty() {
        parts.push(p.effort_arg(&effort));
    }
    parts.extend(last.map(String::from));
    parts.join(" ")
}

/// Every effort level a model id may end with.
const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// "gemini-4-neon-high" as its family and level; None for an id without one.
pub fn split_level(id: &str) -> Option<(&str, &str)> {
    id.rsplit_once('-')
        .filter(|(family, level)| !family.is_empty() && LEVELS.contains(level))
}

/// The program a command runs, by name ("claude" from "~/.local/bin/claude -p").
pub fn program_of(command: &str) -> &str {
    command
        .split_whitespace()
        .next()
        .and_then(|w| w.rsplit('/').next())
        .unwrap_or("")
}

/// Guided reviews' languages by the name the prompt gives, each shown in its own.
pub const REVIEW_LANGUAGES: &[(&str, &str)] = &[
    ("English", "English"),
    ("Turkish", "Türkçe"),
    ("German", "Deutsch"),
    ("French", "Français"),
    ("Spanish", "Español"),
    ("Portuguese", "Português"),
    ("Italian", "Italiano"),
    ("Japanese", "日本語"),
    ("Chinese", "中文"),
    ("Korean", "한국어"),
    ("Russian", "Русский"),
];

/// The code view's line heights, named.
pub const LINE_HEIGHTS: &[(f32, &str)] =
    &[(1.4, "Compact"), (1.6, "Comfortable"), (1.8, "Relaxed")];

/// A user's own "Open in" entry: a command with {path}, {file} and {line}, run without a shell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomApp {
    pub id: String,
    pub name: String,
    pub command: String,
}

/// How a value is read from the file: None when it can't be, and the field keeps its default.
pub trait FromSetting: Sized {
    fn from_setting(value: &Value) -> Option<Self>;
}

macro_rules! via_serde {
    ($($ty:ty),*) => {
        $(impl FromSetting for $ty {
            fn from_setting(value: &Value) -> Option<Self> {
                <$ty>::deserialize(value).ok()
            }
        })*
    };
}

via_serde!(
    bool,
    f32,
    u16,
    u32,
    String,
    Appearance,
    CodeFont,
    TerminalFont,
    TerminalColorTheme,
    UiFont,
    ReadingFont,
    MarkdownWidth,
    Whitespace,
    OptionKey,
    ResumeMode,
    TerminalCursor,
    TerminalSwipe,
    ImageCompare,
    OpenLinksIn,
    VoiceStyleSetting,
    VoiceTriggerSetting,
    VoiceModifierSetting,
    NotifySound,
    ThemeId,
    Preset
);

impl FromSetting for Option<String> {
    fn from_setting(value: &Value) -> Option<Self> {
        Some(value.as_str().map(str::to_string))
    }
}

/// The strings of a list, the rest dropped.
impl FromSetting for Vec<String> {
    fn from_setting(value: &Value) -> Option<Self> {
        let list = value.as_array()?;
        Some(
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
        )
    }
}

impl FromSetting for BTreeMap<String, String> {
    fn from_setting(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        Some(
            map.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect(),
        )
    }
}

impl FromSetting for Overrides {
    fn from_setting(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let raw = map
            .iter()
            .filter_map(|(k, v)| {
                let keys: Option<Vec<String>> = v
                    .as_array()?
                    .iter()
                    .map(|k| k.as_str().map(str::to_string))
                    .collect();
                Some((k.clone(), keys?))
            })
            .collect();
        Some(clean_overrides(&raw))
    }
}

impl FromSetting for Vec<CustomApp> {
    fn from_setting(value: &Value) -> Option<Self> {
        let list = value.as_array()?;
        Some(
            list.iter()
                .filter_map(|v| CustomApp::deserialize(v).ok())
                .collect(),
        )
    }
}

/// snake_case → the camelCase the file uses.
fn camel(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for c in name.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

macro_rules! settings {
    ($($(#[$doc:meta])* $field:ident: $ty:ty = $default:expr,)*) => {
        #[derive(Clone, Debug, PartialEq, Serialize)]
        #[serde(rename_all = "camelCase")]
        pub struct Settings {
            $($(#[$doc])* pub $field: $ty,)*
        }

        impl Default for Settings {
            fn default() -> Self {
                Self { $($field: $default,)* }
            }
        }

        impl Settings {
            /// The keys the file has, camelCase.
            pub fn keys() -> impl Iterator<Item = String> {
                [$(stringify!($field)),*].into_iter().map(camel)
            }

            pub(super) fn read(map: &Map<String, Value>) -> Self {
                let mut s = Self::default();
                $(
                    if let Some(v) = map.get(&camel(stringify!($field))).and_then(<$ty>::from_setting) {
                        s.$field = v;
                    }
                )*
                s
            }
        }
    };
}

settings! {
    code_font: CodeFont = CodeFont::platform_default(),
    custom_code_font: String = String::new(),
    code_font_size: f32 = DEFAULT_FONT_SIZE,
    /// Body text size in pixels for rendered markdown documents, vault notes, and embedded PR/issue prose.
    reading_font_size: f32 = DEFAULT_READING_FONT_SIZE,
    /// Read from `markdownFont`: 0.1.23 stored its Charter default as `readingFont`, so everyone
    /// starts again on the interface font.
    markdown_font: ReadingFont = ReadingFont::Interface,
    custom_reading_font: String = String::new(),
    markdown_width: MarkdownWidth = MarkdownWidth::Readable,
    /// One of CODE_FONT_WEIGHTS; bold text goes two steps up from it.
    code_font_weight: u16 = 500,
    line_height: f32 = 1.6,
    appearance: Appearance = Appearance::System,
    dark_theme: ThemeId = ThemeId::Dark,
    light_theme: ThemeId = ThemeId::Light,
    /// WINDOW_OPACITY's percent and BACKGROUND_BLUR's radius; applied on macOS only.
    window_opacity: f32 = 100.0,
    background_blur: f32 = 0.0,
    /// The terminal shows the desktop through at the window's opacity too; solid otherwise.
    terminal_glass: bool = false,
    ui_font: UiFont = UiFont::System,
    custom_ui_font: String = String::new(),
    /// One of UI_FONT_WEIGHTS; medium and semibold labels stay a step above it.
    ui_font_weight: u16 = 500,
    syntax_theme: String = "dark-plus".into(),
    light_syntax_theme: String = "github-light-default".into(),
    side_by_side: bool = false,
    hide_unchanged: bool = true,
    /// Diffs hide lines whose only change is whitespace, of the kind `whitespace_mode` says.
    ignore_whitespace: bool = false,
    whitespace_mode: Whitespace = Whitespace::Amount,
    word_wrap: bool = false,
    ligatures: bool = false,
    /// Whole-app zoom, one of UI_SCALES.
    ui_scale: f32 = 1.0,
    option_as_meta: OptionKey = OptionKey::Off,
    /// New terminals load the shell integration (zsh, bash 4.4+): command marks, ⌘↑ / ⌘↓ between prompts.
    shell_integration: bool = true,
    resume_agents: ResumeMode = ResumeMode::Type,
    /// ⌘Q and closing the window ask first while an agent is working, a command runs, or a push or pull is on its way.
    ask_before_quit: bool = true,
    /// One of DIM_LEVELS.
    terminal_inactive_dim: u32 = 20,
    terminal_font: TerminalFont = TerminalFont::JetBrainsMono,
    custom_terminal_font: String = String::new(),
    /// Its own, as in terminal apps: the terminal wants a bigger size than the dense diffs.
    terminal_font_size: f32 = DEFAULT_TERMINAL_FONT_SIZE,
    /// One of CODE_FONT_WEIGHTS. Light text pairs with Bold for emphasis.
    terminal_font_weight: u16 = 300,
    /// One of TERMINAL_LINE_HEIGHTS. 1.0 uses the font’s own spacing.
    terminal_line_height: f32 = 1.0,
    terminal_theme: TerminalColorTheme = TerminalColorTheme::GruberDarker,
    /// Shift bold ANSI 0..7 colors to bright 8..15. Off by default, matching Ghostty's `bold-color`.
    terminal_bold_is_bright: bool = false,
    /// One of TERMINAL_MINIMUM_CONTRASTS. 1.0 (off, Ghostty's default) keeps muted borders and dim output intact.
    terminal_minimum_contrast: f32 = 1.0,
    terminal_cursor: TerminalCursor = TerminalCursor::Bar,
    terminal_cursor_blink: bool = true,
    /// One of SCROLLBACK_LINES.
    terminal_scrollback: u32 = 10_000,
    terminal_smooth_scroll: bool = true,
    terminal_swipe: TerminalSwipe = TerminalSwipe::Natural,
    terminal_screen_reader: bool = false,
    /// Markdown files open rendered rather than as source, as the last one was switched to
    /// (diffs always start on the diff).
    markdown_preview: bool = true,
    /// The explorer shows Obsidian's vaults, when Obsidian lists any.
    obsidian: bool = true,
    /// Vaults (by path) the explorer leaves out.
    hidden_vaults: Vec<String> = Vec::new(),
    browser_live_hidden: u32 = 2,
    browser_park_after_min: u32 = 10,
    browser_agent_drawn: u32 = 12,
    /// A worktree's browser pages load again when an agent there finishes.
    browser_reload_on_agent_done: bool = false,
    browser_console: bool = true,
    /// Agents in the terminals may drive a browser tab of their pane's with `gitviber browser`.
    browser_agent_control: bool = false,
    browser_show_agent_tabs: bool = true,
    browser_mute_agent_tabs: bool = true,
    /// On, as agent control is the opt-in: an agent that doesn't know the command never uses it.
    browser_agent_skill: bool = true,
    /// Off by default: agents ask before irreversible actions (pay, publish, delete, send).
    /// On: agents execute multi-step workflows without pausing for confirmation prompts.
    browser_agent_autonomous: bool = false,
    /// Off by default: newly auto-saved logins stay in the current repository's shelf unless
    /// promoted to global. On: newly auto-saved logins are stored globally across all projects.
    browser_global_sessions: bool = false,
    /// Where URLs clicked in a terminal open (local in built-in vs always built-in vs system browser).
    browser_open_links: OpenLinksIn = OpenLinksIn::LocalInApp,
    /// The last Code / Preview choice on an SVG. Set from the viewer, not the settings.
    svg_preview: bool = false,
    /// The last mode picked on a changed image. Set from the viewer.
    image_compare: ImageCompare = ImageCompare::Side,
    /// The file view shows who last changed each line. Set from the viewer.
    blame: bool = false,
    /// Holding ⌘ by itself shows the shortcuts that apply.
    shortcut_overlay: bool = true,
    /// The default keys, which `keybindings` go over.
    keymap_preset: Preset = Preset::VsCode,
    /// Per-command overrides of the preset's key bindings; an empty list unbinds.
    keybindings: Overrides = Overrides::new(),
    /// Repos (main worktree paths) whose commits are signed off. Set from the commit box.
    sign_off_repos: Vec<String> = Vec::new(),
    /// Off until asked for: a fetch can prompt for an SSH key (1Password, a hardware key) every few minutes.
    background_fetch: u32 = 0,
    /// Off until asked for: turning it on is what asks the OS for permission.
    notify: bool = false,
    /// Off by default even when desktop notifications are on: silent unless opted in.
    notify_sound: bool = false,
    notify_sound_name: NotifySound = NotifySound::Glass,
    notify_agent_done: bool = true,
    notify_agent_waiting: bool = true,
    notify_terminal: bool = true,
    /// Off: an update shouldn't start notifying.
    notify_long_command: bool = false,
    /// 5 s is enough for a notification alone; here the tab's dot comes with it.
    long_command_seconds: u32 = 10,
    notify_git: bool = true,
    auto_update: bool = true,
    /// Where the last clone went; the next one offers the same folder.
    clone_parent: Option<String> = None,
    /// New worktrees go in `<worktree_root>/<project>/` rather than `<project>.worktrees` beside it.
    worktree_root: Option<String> = None,
    /// A ✦ button in the commit box runs `suggest_command` for a message. Off: nothing is ever run.
    suggest_enabled: bool = true,
    suggest_command: String = "claude -p".into(),
    /// Model ids typed per preset; a preset missing here runs its default.
    suggest_models: BTreeMap<String, String> = BTreeMap::new(),
    /// Reasoning effort per preset, "" for the CLI's own.
    suggest_efforts: BTreeMap<String, String> = BTreeMap::new(),
    /// Guided reviews' own agent CLI; None runs `suggest_command`.
    review_command: Option<String> = None,
    review_models: BTreeMap<String, String> = BTreeMap::new(),
    review_efforts: BTreeMap<String, String> = BTreeMap::new(),
    /// The language guided reviews are written in; commit messages and pull requests stay English.
    review_language: String = "English".into(),
    /// The app "Open in" runs on a click: a built-in id or a CustomApp's; "" until one is picked.
    open_in_app: String = String::new(),
    open_in_custom: Vec<CustomApp> = Vec::new(),
    open_in_hide_builtins: bool = false,
    /// Move the project switcher to a vertical rail beside the workspace.
    sidebar_projects: bool = false,
    /// With it: the rail is hidden until the pointer reaches the left edge.
    project_rail_on_hover: bool = false,
    /// Opt-in voice dictation powered by the user's own Gemini API key (stored encrypted, never here).
    voice_enabled: bool = false,
    voice_style: VoiceStyleSetting = VoiceStyleSetting::Smart,
    /// BCP-47 language code (e.g. "tr-TR", "en-US") or "auto" for automatic 88-language detection.
    voice_language: String = "auto".into(),
    /// Preferred input microphone name; empty uses the OS default input device.
    voice_device: String = String::new(),
    voice_trigger: VoiceTriggerSetting = VoiceTriggerSetting::TapToToggle,
    /// Off outside macOS: a bare Super tap is the desktop's, and a shortcut it takes itself would
    /// look like a clean tap here and start the microphone.
    voice_modifier: VoiceModifierSetting = if IS_MAC {
        VoiceModifierSetting::LeftCommand
    } else {
        VoiceModifierSetting::Off
    },
    /// Off by default: voice never presses Enter to execute a shell command unless opted in.
    voice_auto_submit: bool = false,
    /// Comma- or newline-separated technical terms to bias recognition accuracy.
    voice_vocabulary: String = String::new(),
}

/// A typed font name without the characters that could break out of a quoted family name.
fn strip_font_chars(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '"' | '\'' | '\\' | ';' | '{' | '}'))
        .collect()
}

pub fn clean_font_name(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '"' | '\'' | '\\' | ';' | '{' | '}'))
        .collect::<String>()
        .trim()
        .to_string()
}

fn one_of<T: Copy + PartialEq>(value: &mut T, allowed: &[T], fallback: T) {
    if !allowed.contains(value) {
        *value = fallback;
    }
}

fn keep_presets(map: &mut BTreeMap<String, String>, efforts: bool) {
    map.retain(|preset, value| {
        SUGGEST_PRESETS.iter().any(|(name, levels)| {
            name == preset && (!efforts || value.is_empty() || levels.contains(&value.as_str()))
        })
    });
}

impl Settings {
    /// The project rail keeps its column, so the top bar leaves the project to it.
    pub fn rail_docked(&self) -> bool {
        self.sidebar_projects && !self.project_rail_on_hover
    }

    /// Keeps every value in range, as the old app's load did.
    pub fn normalize(&mut self) {
        let d = Settings::default();
        if !IS_MAC && self.code_font.mac_only() {
            self.code_font = d.code_font;
        }
        if !IS_MAC && self.ui_font.mac_only() {
            self.ui_font = d.ui_font;
        }
        if !IS_MAC && self.markdown_font.mac_only() {
            self.markdown_font = d.markdown_font;
        }
        if !IS_MAC && self.terminal_font.mac_only() {
            self.terminal_font = d.terminal_font;
        }
        let weights: Vec<u16> = CODE_FONT_WEIGHTS.iter().map(|w| w.0).collect();
        one_of(&mut self.code_font_weight, &weights, d.code_font_weight);
        one_of(
            &mut self.terminal_font_weight,
            &weights,
            d.terminal_font_weight,
        );
        let weights: Vec<u16> = UI_FONT_WEIGHTS.iter().map(|w| w.0).collect();
        one_of(&mut self.ui_font_weight, &weights, d.ui_font_weight);
        self.code_font_size = clamp_half(
            self.code_font_size,
            CODE_FONT_MIN,
            CODE_FONT_MAX,
            d.code_font_size,
        );
        self.reading_font_size = if self.reading_font_size.is_finite() {
            self.reading_font_size
                .round()
                .clamp(READING_FONT_MIN, READING_FONT_MAX)
        } else {
            d.reading_font_size
        };
        self.terminal_font_size = if self.terminal_font_size.is_finite() {
            self.terminal_font_size
                .round()
                .clamp(TERMINAL_FONT_MIN, TERMINAL_FONT_MAX)
        } else {
            d.terminal_font_size
        };
        if !self.line_height.is_finite() || !(1.0..=3.0).contains(&self.line_height) {
            self.line_height = d.line_height;
        }
        // Not trimmed here: the field saves on every keystroke, and "Fira Code" has a space to
        // type. Fonts are looked up trimmed (`custom_*_font_name`).
        self.custom_code_font = strip_font_chars(&self.custom_code_font);
        self.custom_ui_font = strip_font_chars(&self.custom_ui_font);
        self.custom_reading_font = strip_font_chars(&self.custom_reading_font);
        self.custom_terminal_font = strip_font_chars(&self.custom_terminal_font);
        if !SYNTAX_THEMES.iter().any(|(id, _)| *id == self.syntax_theme) {
            self.syntax_theme = d.syntax_theme.clone();
        }
        if !LIGHT_SYNTAX_THEMES
            .iter()
            .any(|(id, _)| *id == self.light_syntax_theme)
        {
            self.light_syntax_theme = d.light_syntax_theme.clone();
        }
        if !self.dark_theme.is_dark() {
            self.dark_theme = d.dark_theme;
        }
        if self.light_theme.is_dark() {
            self.light_theme = d.light_theme;
        }
        self.window_opacity = WINDOW_OPACITY.snap(self.window_opacity);
        self.background_blur = BACKGROUND_BLUR.snap(self.background_blur);
        one_of(&mut self.ui_scale, UI_SCALES, d.ui_scale);
        one_of(
            &mut self.terminal_inactive_dim,
            DIM_LEVELS,
            d.terminal_inactive_dim,
        );
        one_of(
            &mut self.terminal_line_height,
            TERMINAL_LINE_HEIGHTS,
            d.terminal_line_height,
        );
        one_of(
            &mut self.terminal_minimum_contrast,
            TERMINAL_MINIMUM_CONTRASTS,
            d.terminal_minimum_contrast,
        );
        one_of(
            &mut self.terminal_scrollback,
            SCROLLBACK_LINES,
            d.terminal_scrollback,
        );
        one_of(
            &mut self.browser_live_hidden,
            BROWSER_LIVE_HIDDEN,
            d.browser_live_hidden,
        );
        one_of(
            &mut self.browser_park_after_min,
            BROWSER_PARK_AFTER,
            d.browser_park_after_min,
        );
        one_of(
            &mut self.browser_agent_drawn,
            BROWSER_AGENT_DRAWN,
            d.browser_agent_drawn,
        );
        one_of(
            &mut self.background_fetch,
            FETCH_INTERVALS,
            d.background_fetch,
        );
        one_of(
            &mut self.long_command_seconds,
            LONG_COMMAND_SECONDS,
            d.long_command_seconds,
        );
        self.keybindings = clean_overrides(&self.keybindings);
        keep_presets(&mut self.suggest_models, false);
        keep_presets(&mut self.suggest_efforts, true);
        keep_presets(&mut self.review_models, false);
        keep_presets(&mut self.review_efforts, true);
    }

    /// Whether the app is dark now: `system_dark` is the OS's appearance.
    pub fn is_dark(&self, system_dark: bool) -> bool {
        match self.appearance {
            Appearance::System => system_dark,
            Appearance::Dark => true,
            Appearance::Light => false,
        }
    }

    /// The palette in use for that appearance.
    pub fn theme(&self, system_dark: bool) -> ThemeId {
        if self.is_dark(system_dark) {
            self.dark_theme
        } else {
            self.light_theme
        }
    }

    /// The syntax theme id in use for that appearance.
    pub fn code_theme(&self, system_dark: bool) -> &str {
        if self.is_dark(system_dark) {
            &self.syntax_theme
        } else {
            &self.light_syntax_theme
        }
    }

    /// The whitespace diffs ignore now, or None.
    pub fn diff_whitespace(&self) -> Option<Whitespace> {
        self.ignore_whitespace.then_some(self.whitespace_mode)
    }
}

fn clamp_half(v: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if !v.is_finite() {
        return fallback;
    }
    ((v * 2.0).round() / 2.0).clamp(min, max)
}

#[cfg(test)]
mod preset_tests {
    use super::*;

    #[test]
    fn agent_presets_follow_suggest_presets() {
        assert_eq!(AGENT_PRESETS.len(), SUGGEST_PRESETS.len());
        for (p, (name, levels)) in AGENT_PRESETS.iter().zip(SUGGEST_PRESETS) {
            assert_eq!(p.key, *name);
            assert_eq!(p.effort.map_or(&[][..], |e| e.1), *levels);
            if let Some((_, levels, default)) = p.effort {
                assert!(default.is_empty() || levels.contains(&default), "{}", p.key);
            }
        }
        let codex = AgentPreset::of(" codex exec ").unwrap();
        assert_eq!(codex.effort_arg("high"), "-c model_reasoning_effort=high");
        assert_eq!(
            AgentPreset::of("claude -p").unwrap().effort_arg("max"),
            "--effort max"
        );
        assert!(AgentPreset::of("claude -p --model opus").is_none());
        let mut models = BTreeMap::new();
        assert_eq!(codex.model_in(&models), "gpt-6-luna");
        models.insert("codex".into(), " o5 ".into());
        assert_eq!(codex.model_in(&models), "o5");
        assert_eq!(codex.effort_in(&BTreeMap::new()), "medium");
        assert_eq!(program_of("~/.local/bin/claude -p"), "claude");
    }

    #[test]
    fn a_presets_command_line_carries_its_flags() {
        let none = BTreeMap::new();
        assert_eq!(
            command_line("claude -p", &none, &none, false, true),
            "claude -p --strict-mcp-config --no-session-persistence --disable-slash-commands \
             --tools \"\" --model sonnet --effort medium"
        );
        assert_eq!(
            command_line("claude -p", &none, &none, true, false),
            "claude -p --model sonnet --effort medium"
        );
        let mut efforts = BTreeMap::new();
        efforts.insert("codex".to_string(), "high".to_string());
        assert_eq!(
            command_line("codex exec", &none, &efforts, false, true),
            "codex exec -m gpt-6-luna -c model_reasoning_effort=high"
        );
        efforts.insert("claude".to_string(), String::new());
        let mut models = BTreeMap::new();
        models.insert("claude".to_string(), String::new());
        assert_eq!(
            command_line("claude -p", &models, &efforts, true, true),
            "claude -p --strict-mcp-config --no-session-persistence --disable-slash-commands \
             --tools Read,Grep,Glob"
        );
        assert_eq!(
            command_line("my-cli --x", &none, &none, false, true),
            "my-cli --x"
        );
    }

    /// Flags first and `-p` last; a level in the id and one picked never both reach agy.
    #[test]
    fn antigravitys_line_is_one_it_accepts() {
        let line = |model: Option<&str>, effort: Option<&str>| {
            let map = |v: Option<&str>| {
                v.map(|v| ("agy".to_string(), v.to_string()))
                    .into_iter()
                    .collect::<BTreeMap<_, _>>()
            };
            command_line("agy -p", &map(model), &map(effort), false, true)
        };
        let run = |flags: &str| format!("agy --disable-slash-commands {flags} -p");
        assert_eq!(
            line(None, None),
            run("--model gemini-4-neon --effort medium")
        );
        assert_eq!(
            line(Some("gemini-4-neon-high"), None),
            run("--model gemini-4-neon --effort high")
        );
        assert_eq!(
            line(Some("gemini-4-neon-high"), Some("low")),
            run("--model gemini-4-neon --effort low")
        );
        // "CLI default" leaves the saved id as it is.
        assert_eq!(
            line(Some("gemini-4-neon-high"), Some("")),
            run("--model gemini-4-neon-high")
        );
        assert_eq!(line(Some("pro"), None), run("--model pro"));
        assert_eq!(
            line(Some("gemini-pro-orchestrator-neon"), Some("high")),
            run("--model gemini-pro-orchestrator-neon")
        );
        assert_eq!(split_level("claude-opus-5-5"), None);
        assert_eq!(split_level("high"), None);
    }

    /// A leftover effort must not land on the line as a stray word.
    #[test]
    fn a_cli_with_no_effort_flag_is_given_none() {
        let efforts = BTreeMap::from([("llm".to_string(), "low".to_string())]);
        assert_eq!(
            command_line("llm", &BTreeMap::new(), &efforts, false, true),
            "llm -m gpt-6-luna"
        );
    }

    #[test]
    fn browser_agent_autonomous_defaults_off_and_reads_from_camel_case() {
        assert!(!Settings::default().browser_agent_autonomous);
        assert!(Settings::keys().any(|k| k == "browserAgentAutonomous"));
        // Existing settings files without the key default to false.
        let empty = Map::new();
        assert!(!Settings::read(&empty).browser_agent_autonomous);
        let mut on = Map::new();
        on.insert("browserAgentAutonomous".into(), Value::Bool(true));
        assert!(Settings::read(&on).browser_agent_autonomous);
        let mut bad = Map::new();
        bad.insert("browserAgentAutonomous".into(), Value::String("yes".into()));
        assert!(!Settings::read(&bad).browser_agent_autonomous);
    }
}

#[cfg(test)]
mod voice_tests {
    use crate::Settings;

    /// Dictation had a model picker: a file that saved a choice still loads, voice on.
    #[test]
    fn a_saved_voice_model_choice_still_loads() {
        for model in ["gemini-live", "gemini-2.5-flash", "gemini-2.5-pro"] {
            let file = format!(r#"{{"voiceModel":"{model}","voiceEnabled":true}}"#);
            assert!(Settings::from_json(&file).voice_enabled, "{model}");
        }
    }
}
