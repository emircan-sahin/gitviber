//! The sections that set what the app looks like and how its views and terminals behave:
//! Appearance, Editor, Diff, Terminal, Open In, Notifications, Obsidian, Browser and Updates.

use std::path::PathBuf;

use gitviber_core::notifications::Permission;
use gitviber_refs::names::thousands;
use gitviber_terminal::{lift_contrast, theme_from as terminal_theme_from};
use gitviber_ui::actions::browser as browser_cmds;
use gitviber_ui::backup::{Backup, Backups};
use gitviber_ui::keymap::IS_MAC;
use gitviber_ui::settings::*;
use gitviber_ui::theme::{ThemeId, appearance_floor};
use gitviber_ui::workspace::Toast;
use gitviber_ui::{ActiveAppTheme, Settings};
use gpui_kit::assets::IconName;
use gpui_kit::base::input::Rope;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::highlighter::SyntaxHighlighter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Entity, IntoElement, ParentElement as _, SharedString,
    Styled as _, StyledText, Subscription, Window, div, prelude::FluentBuilder as _, px, rems,
};

use super::SettingsWindow;
use super::fields::{
    action, choice, font_choice, note, options, pre, segmented, segments, stepper, switch, text,
    toggle, with_keys,
};
use super::shell::{Group, Page, Row};

/// What the System theme follows.
const DESKTOP: &str = if IS_MAC { "macOS" } else { "your desktop" };

fn themes(dark: bool) -> Vec<(String, String)> {
    ThemeId::ALL
        .iter()
        .filter(|t| t.is_dark() == dark)
        .map(|t| (t.as_str().to_string(), t.label().to_string()))
        .collect()
}

fn pairs(table: &[(&str, &str)]) -> Vec<(String, String)> {
    table
        .iter()
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect()
}

fn names<T: Copy>(
    all: impl Iterator<Item = T>,
    name: fn(T) -> &'static str,
) -> Vec<(String, String)> {
    all.map(|v| (name(v).to_string(), name(v).to_string()))
        .collect()
}

/// A custom font field's hint: the font it falls back to shows when the name isn't installed.
fn font_hint(custom: &str, resolved: &str) -> String {
    let name = custom.trim();
    if !name.is_empty() && name != resolved {
        "Not installed: the default font shows instead.".into()
    } else {
        "Any installed font's name.".into()
    }
}

fn slider_row(slider: &Entity<SliderState>, label: String, disabled: bool) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_3()
        .w(px(240.))
        .child(Slider::new(slider).disabled(disabled).flex_1())
        .child(div().w(px(48.)).text_right().child(label))
        .into_any_element()
}

/// Reading body size in pixels, formatted as a clean integer.
fn reading_px_label(s: &Settings) -> String {
    format!("{:.0}", s.reading_font_size.round())
}

/// Stepper for rendered Markdown, vault note, and embedded PR/issue text size.
fn reading_size_row(id: &'static str, title: &str, hint: super::shell::Hint) -> Row {
    Row::new(title.to_string(), move |_, _, cx| {
        let s = Settings::get(cx);
        let size = s.reading_font_size;
        let label = reading_px_label(s);
        let t = cx.app_theme();
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new((id, 0usize))
                    .small()
                    .label("−")
                    .disabled(size <= READING_FONT_MIN)
                    .on_click(|_, _, cx| Settings::step_reading_size(cx, -1)),
            )
            .child(
                div()
                    .w(px(40.))
                    .text_center()
                    .font_family(t.fonts.code.clone())
                    .text_size(rems(0.75))
                    .child(label),
            )
            .child(
                Button::new((id, 1usize))
                    .small()
                    .label("+")
                    .disabled(size >= READING_FONT_MAX)
                    .on_click(|_, _, cx| Settings::step_reading_size(cx, 1)),
            )
            .into_any_element()
    })
    .description(hint)
    .on_reset(
        |cx| Settings::get(cx).reading_font_size != DEFAULT_READING_FONT_SIZE,
        |cx| Settings::step_reading_size(cx, 0),
    )
}

/// All zoom and text size controls in one place so users can scale the interface, code/diffs,
/// terminals and reading views without hunting across pages.
fn zoom_and_text_size() -> Group {
    Group::new().title("Zoom & Text Size").items([
        segmented(
            "ui-scale",
            "App zoom",
            with_keys(
                "Scales the whole interface — tabs, sidebars, pull requests, issues and menus. \
                 Pinch on the trackpad to zoom too.",
                &["view.zoomIn", "view.zoomOut", "view.zoomReset"],
            ),
            options(UI_SCALES, |z| format!("{:.0}%", z * 100.)),
            |s| s.ui_scale.to_string(),
            |s, v| s.ui_scale = v.parse().unwrap_or(s.ui_scale),
        )
        .keywords([
            "interface scale",
            "ui scale",
            "zoom",
            "text size",
            "pull request",
            "issue",
            "sidebar",
            "tabs",
        ]),
        stepper(
            "appearance-code-size",
            "Code & diff size",
            with_keys(
                "Code views and diffs. Pinch over code or a diff to adjust.",
                &[
                    "editor.fontZoomIn",
                    "editor.fontZoomOut",
                    "editor.fontZoomReset",
                ],
            ),
            |s| s.code_font_size,
            |s, v| s.code_font_size = v,
            0.5,
            CODE_FONT_MIN,
            CODE_FONT_MAX,
        )
        .keywords([
            "code font size",
            "editor font size",
            "diff font size",
            "zoom",
        ]),
        stepper(
            "appearance-terminal-size",
            "Terminal size",
            with_keys(
                "Separate from code and diffs. Pinch over a terminal or use Ctrl+scroll.",
                &[
                    "terminal.fontZoomIn",
                    "terminal.fontZoomOut",
                    "terminal.fontZoomReset",
                ],
            ),
            |s| s.terminal_font_size,
            |s, v| s.terminal_font_size = v,
            1.0,
            TERMINAL_FONT_MIN,
            TERMINAL_FONT_MAX,
        )
        .keywords(["terminal font size", "zoom"]),
        reading_size_row(
            "appearance-reading-size",
            "Reading & Markdown size",
            with_keys(
                "Markdown previews, vault notes, and pull request & issue descriptions and \
                 comments. Pinch in previews to adjust.",
                &["markdown.zoomIn", "markdown.zoomOut", "markdown.zoomReset"],
            ),
        )
        .keywords([
            "markdown font size",
            "reading size",
            "preview",
            "vault",
            "notes",
            "pull request",
            "pr",
            "issue",
            "comment",
            "description",
            "zoom",
        ]),
        Row::new("Reset all sizes", |_, _, cx| {
            let custom = Settings::get(cx).has_custom_sizes();
            Button::new("reset-all-sizes")
                .small()
                .outline()
                .label("Reset")
                .disabled(!custom)
                .on_click(|_, _, cx| Settings::reset_all_sizes(cx))
                .into_any_element()
        })
        .description("Back to 100% app zoom and default code, terminal and reading sizes.")
        .keywords(["reset zoom", "default size", "actual size"]),
    ])
}

/// What Background blur stores when switched on: the old app's middle radius.
const BLUR_ON: f32 = 20.;

pub fn appearance(w: &SettingsWindow, cx: &App) -> Page {
    let s = Settings::get(cx);
    let mut theme = vec![segmented(
        "appearance",
        "Theme",
        format!("System follows {DESKTOP} between your light and dark themes."),
        vec![
            ("system".into(), "System".into()),
            ("light".into(), "Light".into()),
            ("dark".into(), "Dark".into()),
        ],
        |s| s.appearance.as_str().into(),
        |s, v| s.appearance = Appearance::parse(v).unwrap_or(s.appearance),
    )];
    // Picking a theme picks its own syntax theme too; either can be changed after.
    if s.appearance != Appearance::Light {
        theme.push(choice(
            "Dark theme",
            "The whole app's colors while it's dark. Dimmed is a softer, lighter dark.",
            themes(true),
            |s| s.dark_theme.as_str().into(),
            |s, v| {
                if let Some(t) = ThemeId::parse(v) {
                    s.dark_theme = t;
                    s.syntax_theme = t.syntax().into();
                }
            },
        ));
    }
    if s.appearance != Appearance::Dark {
        theme.push(choice(
            "Light theme",
            "The whole app's colors while it's light.",
            themes(false),
            |s| s.light_theme.as_str().into(),
            |s, v| {
                if let Some(t) = ThemeId::parse(v) {
                    s.light_theme = t;
                    s.light_syntax_theme = t.syntax().into();
                }
            },
        ));
    }
    // macOS only: elsewhere the window can't be made clear this way.
    let mut glass = Vec::new();
    if IS_MAC {
        let floor = appearance_floor(s);
        let opacity = w.opacity.clone();
        let solid = s.window_opacity >= 100.;
        glass.push(
            Row::new("Window opacity", move |_, _, cx| {
                let floor = appearance_floor(Settings::get(cx));
                let v = Settings::get(cx).window_opacity.max(floor);
                slider_row(&opacity, format!("{v:.0}%"), false)
            })
            .on_reset(
                |cx| Settings::get(cx).window_opacity != 100.,
                |cx| Settings::update(cx, |s| s.window_opacity = 100.),
            )
            .description(format!(
                "Below 100%, the desktop shows through the whole window, down to {floor:.0}%, the \
                 lowest the chosen light and dark themes both stay readable at. Text, dialogs and \
                 menus stay solid, as does the window in full screen."
            )),
        );
        // macOS blurs at one strength (an NSVisualEffectView): on or off. The setting keeps the
        // old app's radius, any of which is on.
        glass.push(
            switch(
                "Background blur",
                "Blurs the desktop behind a see-through window. Off, it shows sharp.",
                |s| s.background_blur > 0.,
                |s, v| s.background_blur = if v { BLUR_ON } else { 0. },
            )
            .disabled_because(solid, SOLID),
        );
        glass.push(
            switch(
                "Terminal too",
                "Lets the desktop show through the terminal at the same opacity and blur. Colored \
                 cells (a diff, Claude Code's prompt box) stay solid, and so does a maximized terminal.",
                |s| s.terminal_glass,
                |s, v| s.terminal_glass = v,
            )
            .disabled_because(solid, SOLID),
        );
    }
    let t = cx.app_theme();
    let mut interface = vec![font_choice(
        "Interface font",
        "The code font is under Editor, the terminal's under Terminal.",
        names(UiFont::choices(), UiFont::as_str),
        |v, _| match UiFont::parse(v)? {
            UiFont::System => Some(".SystemUIFont".into()),
            UiFont::Custom => None,
            f => Some(f.as_str().into()),
        },
        |s| s.ui_font.as_str().into(),
        |s, v| s.ui_font = UiFont::parse(v).unwrap_or(s.ui_font),
    )];
    if s.ui_font == UiFont::Custom {
        interface.push(text(
            "custom-ui-font",
            "Custom interface font",
            font_hint(&s.custom_ui_font, &t.fonts.ui),
            "Installed font name",
            true,
            |s| s.custom_ui_font.clone(),
            |s, v| s.custom_ui_font = clean_font_name(v),
        ));
    }
    interface.extend([
        segmented(
            "ui-weight",
            "Interface font weight",
            "Labels set in medium or semibold stay a step bolder.",
            UI_FONT_WEIGHTS
                .iter()
                .map(|(w, l)| (w.to_string(), l.to_string()))
                .collect(),
            |s| s.ui_font_weight.to_string(),
            |s, v| s.ui_font_weight = v.parse().unwrap_or(s.ui_font_weight),
        ),
        segmented(
            "project-rail",
            "Project rail",
            "Your projects in a column at the window's left edge. On hover: hidden until the pointer gets there.",
            [("always", "Always"), ("hover", "On hover"), ("off", "Off")]
                .map(|(v, l)| (v.to_string(), l.to_string()))
                .to_vec(),
            |s| {
                match (s.sidebar_projects, s.project_rail_on_hover) {
                    (false, _) => "off",
                    (true, true) => "hover",
                    (true, false) => "always",
                }
                .to_string()
            },
            |s, v| {
                s.sidebar_projects = v != "off";
                s.project_rail_on_hover = v == "hover";
            },
        ),
    ]);
    let mut page = Page::new().groups([
        Group::new().title("Theme").items(theme),
        zoom_and_text_size(),
        Group::new().title("Interface").items(interface),
    ]);
    // Last: set once, if ever.
    if !glass.is_empty() {
        page = page.group(Group::new().title("Transparency").items(glass));
    }
    page
}

const SOLID: &str = "Needs Window opacity below 100%.";

const CODE_SAMPLE: &str = "const total = items.filter((x) => x.price >= 10)\n  .reduce((sum, x) => sum + x.price, 0); // != === =>";

/// The Editor preview's code parsed for its colors; blocking, so run it in the background.
pub fn parse_sample() -> SyntaxHighlighter {
    let mut h = SyntaxHighlighter::new("javascript");
    h.update(None, &Rope::from(CODE_SAMPLE), None);
    h
}

/// The code font as set, on a sample in the syntax theme in use.
fn sample(text: &'static str, w: Option<&SettingsWindow>, cx: &App) -> Row {
    let colors = w.and_then(|w| w.sample.as_ref()).map(|h| {
        let theme = gitviber_ui::theme::syntax::current(cx);
        let styles = h.styles(&(0..text.len()), &*theme);
        (theme.style.editor_foreground, styles)
    });
    Row::custom(move |_, cx| sample_text(text, colors.clone(), cx))
}

type Colors = (
    Option<gpui_kit::Hsla>,
    Vec<(std::ops::Range<usize>, gpui_kit::HighlightStyle)>,
);

fn sample_text(text: &'static str, colors: Option<Colors>, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    let s = Settings::get(cx);
    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(px(6.))
        .border_1()
        .border_color(t.border)
        .bg(t.code(t.background))
        .font_family(t.fonts.code.clone())
        .font_weight(t.fonts.code_weight)
        .text_size(t.fonts.code_size)
        .line_height(t.fonts.code_size * s.line_height)
        .map(|d| match colors {
            Some((fg, styles)) => d
                .text_color(fg.unwrap_or(t.foreground))
                .child(StyledText::new(text).with_highlights(styles)),
            None => d.text_color(t.muted_foreground).child(text),
        })
        .into_any_element()
}

pub fn editor(w: &SettingsWindow, cx: &App) -> Page {
    let s = Settings::get(cx);
    let t = cx.app_theme();
    let mut font = vec![font_choice(
        "Font",
        "",
        names(CodeFont::choices(), CodeFont::as_str),
        |v, _| (v != CodeFont::Custom.as_str()).then(|| v.to_string().into()),
        |s| s.code_font.as_str().into(),
        |s, v| s.code_font = CodeFont::parse(v).unwrap_or(s.code_font),
    )];
    if s.code_font == CodeFont::Custom {
        font.push(text(
            "custom-code-font",
            "Custom font",
            font_hint(&s.custom_code_font, &t.fonts.code),
            "Installed font name",
            true,
            |s| s.custom_code_font.clone(),
            |s, v| s.custom_code_font = clean_font_name(v),
        ));
    }
    font.extend([
        stepper(
            "code-size",
            "Font size",
            with_keys(
                "Also under Appearance → Zoom & Text Size. Pinch over code or a diff to adjust.",
                &[
                    "editor.fontZoomIn",
                    "editor.fontZoomOut",
                    "editor.fontZoomReset",
                ],
            ),
            |s| s.code_font_size,
            |s, v| s.code_font_size = v,
            0.5,
            CODE_FONT_MIN,
            CODE_FONT_MAX,
        ),
        segmented(
            "code-weight",
            "Font weight",
            "The code view and diffs. Bold text stays bolder.",
            CODE_FONT_WEIGHTS
                .iter()
                .map(|(w, l)| (w.to_string(), l.to_string()))
                .collect(),
            |s| s.code_font_weight.to_string(),
            |s, v| s.code_font_weight = v.parse().unwrap_or(s.code_font_weight),
        ),
        segmented(
            "line-height",
            "Line height",
            "",
            LINE_HEIGHTS
                .iter()
                .map(|(h, l)| (h.to_string(), l.to_string()))
                .collect(),
            |s| s.line_height.to_string(),
            |s, v| s.line_height = v.parse().unwrap_or(s.line_height),
        ),
        switch(
            "Font ligatures",
            "Joins pairs like => and != in fonts that have them (JetBrains Mono).",
            |s| s.ligatures,
            |s, v| s.ligatures = v,
        ),
    ]);
    let dark = cx.app_theme().dark;
    let in_use = |on: bool| if on { " The preview shows it." } else { "" };
    Page::new().groups([
        Group::new().plain().item(sample(CODE_SAMPLE, Some(w), cx)),
        // Each appearance keeps its own syntax theme, so switching back restores it.
        Group::new().title("Code colors").items([
            choice(
                "Dark syntax theme",
                format!("Code colors while the app is dark.{}", in_use(dark)),
                pairs(SYNTAX_THEMES),
                |s| s.syntax_theme.clone(),
                |s, v| s.syntax_theme = v.into(),
            ),
            choice(
                "Light syntax theme",
                format!("Code colors while the app is light.{}", in_use(!dark)),
                pairs(LIGHT_SYNTAX_THEMES),
                |s| s.light_syntax_theme.clone(),
                |s, v| s.light_syntax_theme = v.into(),
            ),
        ]),
        Group::new().title("Font").items(font),
        Group::new().title("Behavior").items([switch(
            "Word wrap",
            with_keys(
                "Wrap long lines instead of scrolling sideways.",
                &["editor.toggleWrap"],
            ),
            |s| s.word_wrap,
            |s, v| s.word_wrap = v,
        )]),
    ])
}

/// A Markdown preview's and a vault note's reading: its font and how wide its text runs.
pub fn markdown(cx: &App) -> Page {
    let s = Settings::get(cx);
    let t = cx.app_theme();
    let mut markdown = vec![font_choice(
        "Reading font",
        with_keys(
            "The text of a Markdown preview and a vault note; code keeps the code font. A pinch \
             sizes it too.",
            &["markdown.zoomIn", "markdown.zoomOut", "markdown.zoomReset"],
        ),
        names(ReadingFont::choices(), ReadingFont::as_str),
        |v, cx| match ReadingFont::parse(v)? {
            ReadingFont::Interface => Some(cx.app_theme().fonts.ui.clone()),
            ReadingFont::Custom => None,
            f => Some(f.as_str().into()),
        },
        |s| s.markdown_font.as_str().into(),
        |s, v| s.markdown_font = ReadingFont::parse(v).unwrap_or(s.markdown_font),
    )];
    if s.markdown_font == ReadingFont::Custom {
        markdown.push(text(
            "custom-reading-font",
            "Custom reading font",
            font_hint(&s.custom_reading_font, &t.fonts.reading),
            "Installed font name",
            true,
            |s| s.custom_reading_font.clone(),
            |s, v| s.custom_reading_font = clean_font_name(v),
        ));
    }
    markdown.push(
        reading_size_row(
            "markdown-reading-size",
            "Text size",
            with_keys(
                "Also under Appearance → Zoom & Text Size. Markdown previews, vault notes, and \
                 pull request & issue descriptions and comments. Pinch in previews to adjust.",
                &["markdown.zoomIn", "markdown.zoomOut", "markdown.zoomReset"],
            ),
        )
        .keywords([
            "markdown font size",
            "reading size",
            "pull request",
            "pr",
            "issue",
            "comment",
            "description",
            "zoom",
        ]),
    );
    let layout = segmented(
        "markdown-width",
        "Width",
        "Readable keeps lines near 70 characters; a share of the pane follows its width.",
        names(MarkdownWidth::ALL.iter().copied(), MarkdownWidth::as_str),
        |s| s.markdown_width.as_str().into(),
        |s, v| s.markdown_width = MarkdownWidth::parse(v).unwrap_or(s.markdown_width),
    );
    Page::new().groups([
        Group::new().title("Font").items(markdown),
        Group::new().title("Layout").items([layout]),
    ])
}

pub fn diff() -> Page {
    Page::new().group(Group::new().items([
        segmented(
            "diff-layout",
            "Layout",
            with_keys(
                "Unified shows one column, split shows before and after side by side.",
                &["diff.toggleSplit"],
            ),
            vec![
                ("unified".into(), "Unified".into()),
                ("split".into(), "Split".into()),
            ],
            |s| if s.side_by_side { "split" } else { "unified" }.into(),
            |s, v| s.side_by_side = v == "split",
        ),
        switch(
            "Collapse unchanged lines",
            with_keys(
                "Fold long runs of unchanged code between changes.",
                &["diff.toggleCollapse"],
            ),
            |s| s.hide_unchanged,
            |s, v| s.hide_unchanged = v,
        ),
        segmented(
            "whitespace",
            "Ignore whitespace",
            with_keys(
                "Changes hides re-indented lines and trailing spaces, like git diff -b. All \
                     ignores every space, like git diff -w.",
                &["diff.toggleWhitespace"],
            ),
            vec![
                ("off".into(), "Off".into()),
                ("amount".into(), "Changes".into()),
                ("all".into(), "All".into()),
            ],
            |s| match s.diff_whitespace() {
                None => "off".into(),
                Some(w) => w.as_str().into(),
            },
            |s, v| match Whitespace::parse(v) {
                Some(w) => {
                    s.ignore_whitespace = true;
                    s.whitespace_mode = w;
                }
                None => s.ignore_whitespace = false,
            },
        ),
    ]))
}

fn restore_terminal_defaults(cx: &mut App) {
    let before = Settings::get(cx).clone();
    Settings::update(cx, Settings::reset_terminal_appearance);
    if *Settings::get(cx) == before {
        return;
    }
    let toast = Toast::success("Restored the terminal's default look.").undo(move |_, cx| {
        // The look alone: what else changed since stays.
        Settings::update(cx, |s| s.take_terminal_appearance(&before))
    });
    crate::help::toast(toast, cx);
}

fn terminal_preview(cx: &App) -> AnyElement {
    let t = cx.app_theme();
    let s = Settings::get(cx);
    let term = terminal_theme_from(s, t);
    let mut font = gpui_kit::font(t.fonts.terminal.clone());
    font.weight = t.fonts.terminal_weight;
    let ts = cx.text_system();
    let id = ts.resolve_font(&font);
    let size = t.fonts.terminal_size;
    let height = ts.ascent(id, size) + px(f32::from(ts.descent(id, size)).abs());
    let bold_w = gpui_kit::FontWeight(gitviber_terminal::terminal_bold_weight(
        t.fonts.terminal_weight.0,
    ));
    let adj = |c: gpui_kit::Hsla| lift_contrast(c, term.background, term.minimum_contrast);
    let fg = adj(term.foreground);
    let bold_blue = adj(if s.terminal_bold_is_bright {
        term.ansi[12]
    } else {
        term.ansi[4]
    });
    let blue = adj(term.ansi[4]);
    let green = adj(term.ansi[2]);
    let muted = adj(term.ansi[8]);
    let text = concat!(
        "• Build: packages/shared · tests passed\n",
        "  Module           │ Role\n",
        "  ─────────────────┼────────────────────\n",
        "  packages/shared  │ Core rules & types"
    );
    let mut styles = Vec::new();
    let mut push = |needle: &str, color: Option<gpui_kit::Hsla>, bold: bool| {
        if let Some(start) = text.find(needle) {
            styles.push((
                start..start + needle.len(),
                gpui_kit::HighlightStyle {
                    color,
                    font_weight: bold.then_some(bold_w),
                    ..Default::default()
                },
            ));
        }
    };
    push("Build:", Some(fg), true);
    push("packages/shared", Some(bold_blue), true);
    push("tests passed", Some(green), false);
    push("│", Some(muted), false);
    push("─────────────────┼────────────────────", Some(muted), false);
    if let Some(pos) = text.rfind("packages/shared") {
        styles.push((
            pos..pos + "packages/shared".len(),
            gpui_kit::HighlightStyle {
                color: Some(blue),
                ..Default::default()
            },
        ));
    }
    if let Some(pos) = text.rfind('│') {
        styles.push((
            pos..pos + '│'.len_utf8(),
            gpui_kit::HighlightStyle {
                color: Some(muted),
                ..Default::default()
            },
        ));
    }
    styles.sort_by_key(|(r, _)| r.start);
    div()
        .w_full()
        .px_3()
        .py_2p5()
        .rounded(px(6.))
        .border_1()
        .border_color(t.border)
        .bg(term.background)
        .text_color(fg)
        .font_family(t.fonts.terminal.clone())
        .font_weight(t.fonts.terminal_weight)
        .text_size(t.fonts.terminal_size)
        .line_height(height * s.terminal_line_height)
        .child(StyledText::new(text).with_highlights(styles))
        .into_any_element()
}

pub fn terminal(cx: &App) -> Page {
    let s = Settings::get(cx);
    let t = cx.app_theme();
    let fonts: Vec<(String, String)> = TerminalFont::ALL
        .iter()
        .copied()
        .filter(|f| IS_MAC || !f.mac_only())
        .map(|f| {
            let label = if f == TerminalFont::Editor {
                "Same as editor"
            } else {
                f.as_str()
            };
            (f.as_str().to_string(), label.to_string())
        })
        .collect();
    let mut font = vec![font_choice(
        "Font",
        "Same as editor follows the code font.",
        fonts,
        |v, cx| match TerminalFont::parse(v)? {
            TerminalFont::Editor => Some(cx.app_theme().fonts.code.clone()),
            TerminalFont::Custom => None,
            f => Some(f.as_str().into()),
        },
        |s| s.terminal_font.as_str().into(),
        |s, v| s.terminal_font = TerminalFont::parse(v).unwrap_or(s.terminal_font),
    )];
    if s.terminal_font == TerminalFont::Custom {
        font.push(text(
            "custom-terminal-font",
            "Custom font",
            font_hint(&s.custom_terminal_font, &t.fonts.terminal),
            "Installed font name",
            true,
            |s| s.custom_terminal_font.clone(),
            |s, v| s.custom_terminal_font = clean_font_name(v),
        ));
    }
    font.extend([
        stepper(
            "terminal-size",
            "Font size",
            with_keys(
                "Also under Appearance → Zoom & Text Size. Pinch over a terminal or use \
                 Ctrl+scroll.",
                &[
                    "terminal.fontZoomIn",
                    "terminal.fontZoomOut",
                    "terminal.fontZoomReset",
                ],
            ),
            |s| s.terminal_font_size,
            |s, v| s.terminal_font_size = v,
            1.0,
            TERMINAL_FONT_MIN,
            TERMINAL_FONT_MAX,
        ),
        segmented(
            "terminal-weight",
            "Font weight",
            "Light keeps body text thin and uses Bold for emphasis.",
            CODE_FONT_WEIGHTS
                .iter()
                .map(|(w, l)| (w.to_string(), l.to_string()))
                .collect(),
            |s| s.terminal_font_weight.to_string(),
            |s, v| s.terminal_font_weight = v.parse().unwrap_or(s.terminal_font_weight),
        ),
        segmented(
            "terminal-line-height",
            "Line height",
            "1.0 uses the font’s own spacing. Increase it to leave more room between rows.",
            options(TERMINAL_LINE_HEIGHTS, |h| format!("{h:.1}")),
            |s| s.terminal_line_height.to_string(),
            |s, v| s.terminal_line_height = v.parse().unwrap_or(s.terminal_line_height),
        ),
    ]);
    let color_themes: Vec<(String, String)> = TerminalColorTheme::ALL
        .iter()
        .map(|th| (th.as_str().to_string(), th.label().to_string()))
        .collect();
    let colors = vec![
        choice(
            "Theme",
            "A palette holds in dark mode. In light mode the terminal follows the app.",
            color_themes,
            |s| s.terminal_theme.as_str().into(),
            |s, v| s.terminal_theme = TerminalColorTheme::parse(v).unwrap_or(s.terminal_theme),
        ),
        switch(
            "Brighten bold text",
            "Use bright ANSI colors for bold text.",
            |s| s.terminal_bold_is_bright,
            |s, v| s.terminal_bold_is_bright = v,
        ),
        segmented(
            "terminal-min-contrast",
            "Minimum contrast",
            "Increase text contrast. Off preserves the colors sent by the program; in light mode \
             a picked dark palette still gets 3.0.",
            options(TERMINAL_MINIMUM_CONTRASTS, |r| {
                if *r <= 1.0 {
                    "Off".into()
                } else {
                    format!("{r:.1}")
                }
            }),
            |s| s.terminal_minimum_contrast.to_string(),
            |s, v| s.terminal_minimum_contrast = v.parse().unwrap_or(s.terminal_minimum_contrast),
        ),
    ];
    let mut shell = vec![
        switch(
            "Shell integration",
            with_keys(
                "Lets zsh and bash 4.4+ mark where each command starts and ends, without changing \
                 your dotfiles: a dot beside each command, red when it failed, keys to jump \
                 between them, and Copy Last Command Output. fish marks its own. Terminals opened \
                 after a change pick it up.",
                &["terminal.prevCommand", "terminal.nextCommand"],
            ),
            |s| s.shell_integration,
            |s, v| s.shell_integration = v,
        ),
        segmented(
            "resume",
            "Resume agents on restore",
            "A terminal restored from last session that was running Claude Code, Gemini CLI, \
             Codex, opencode or Antigravity CLI gets the command that resumes its conversation: \
             typed at the prompt for you to run with Enter, or run at once. An agent you exited \
             isn't resumed.",
            vec![
                ("type".into(), "Type it".into()),
                ("run".into(), "Run it".into()),
                ("off".into(), "Off".into()),
            ],
            |s| s.resume_agents.as_str().into(),
            |s, v| s.resume_agents = ResumeMode::parse(v).unwrap_or(s.resume_agents),
        ),
        switch(
            "Ask before quitting while agents are working",
            "Quitting GitViber or closing its window asks first while an agent is working or a \
             command runs in a terminal, or a push, pull or commit is on its way. An agent done \
             with its turn is resumed on the next run, so it isn't asked about. Quitting again \
             while it asks quits at once.",
            |s| s.ask_before_quit,
            |s, v| s.ask_before_quit = v,
        ),
    ];
    if IS_MAC {
        shell.push(segmented(
            "option-meta",
            "Option as Meta",
            "Off, ⌥ types characters like @ or œ. As Meta, ⌥ keys go to the shell and agents \
             instead (Claude Code's ⌥P, readline's ⌥B and ⌥F). One side as Meta keeps the other \
             for typing characters: pick the side you don't use for @ { [ and the like.",
            vec![
                ("off".into(), "Off".into()),
                ("left".into(), "Left ⌥".into()),
                ("right".into(), "Right ⌥".into()),
                ("both".into(), "Both ⌥".into()),
            ],
            |s| s.option_as_meta.as_str().into(),
            |s, v| s.option_as_meta = OptionKey::parse(v).unwrap_or(s.option_as_meta),
        ));
    }
    Page::new().groups([
        Group::new()
            .plain()
            .item(Row::custom(|_, cx| terminal_preview(cx))),
        Group::new().item(action(
            "terminal-defaults",
            "Terminal defaults",
            "JetBrains Mono 14 Light, Gruber Darker, a blinking bar and smooth trackpad scrolling.",
            "Restore defaults",
            |_, cx| restore_terminal_defaults(cx),
        )),
        Group::new().title("Font").items(font),
        Group::new().title("Colors").items(colors),
        Group::new().title("Cursor").items([
            segmented(
                "cursor",
                "Style",
                "",
                vec![
                    ("block".into(), "Block".into()),
                    ("bar".into(), "Bar".into()),
                    ("underline".into(), "Underline".into()),
                ],
                |s| s.terminal_cursor.as_str().into(),
                |s, v| s.terminal_cursor = TerminalCursor::parse(v).unwrap_or(s.terminal_cursor),
            ),
            switch(
                "Blink",
                "",
                |s| s.terminal_cursor_blink,
                |s, v| s.terminal_cursor_blink = v,
            ),
        ]),
        Group::new().title("Panes").items([
            segmented(
                "dim",
                "Dim unfocused panes",
                with_keys(
                    "In a split terminal, the panes other than the one you type into fade, \
                         so it's clear where the keys go.",
                    &["terminal.split", "terminal.splitDown"],
                ),
                options(DIM_LEVELS, |d| {
                    if *d == 0 {
                        "Off".into()
                    } else {
                        format!("{d}%")
                    }
                }),
                |s| s.terminal_inactive_dim.to_string(),
                |s, v| s.terminal_inactive_dim = v.parse().unwrap_or(s.terminal_inactive_dim),
            ),
            switch(
                "Smooth scrolling",
                "Move through terminal history pixel by pixel. Turn off to move one full row at a time.",
                |s| s.terminal_smooth_scroll,
                |s, v| s.terminal_smooth_scroll = v,
            ),
            segmented(
                "terminal-swipe",
                "Trackpad swipe",
                "Swipe horizontally with two fingers in the terminal to move across split panes and tabs.",
                vec![
                    ("off".into(), "Off".into()),
                    ("natural".into(), "Natural".into()),
                    ("reversed".into(), "Reversed".into()),
                ],
                |s| s.terminal_swipe.as_str().into(),
                |s, v| s.terminal_swipe = TerminalSwipe::parse(v).unwrap_or(s.terminal_swipe),
            ),
            choice(
                "Scrollback",
                "Lines of history each terminal keeps. After a restart, a terminal comes back \
                     with its last 1,000.",
                options(SCROLLBACK_LINES, |n| {
                    format!("{} lines", thousands(*n as usize))
                }),
                |s| s.terminal_scrollback.to_string(),
                |s, v| s.terminal_scrollback = v.parse().unwrap_or(s.terminal_scrollback),
            ),
        ]),
        Group::new().title("Shell").items(shell),
        Group::new().title("Accessibility").items([switch(
            "Screen reader mode",
            "Lets VoiceOver read the terminal's output and the line you type. Open terminals \
                 switch at once.",
            |s| s.terminal_screen_reader,
            |s, v| s.terminal_screen_reader = v,
        )]),
    ])
}

/// "None: show the list", then the apps found here (unless hidden) and the user's own.
fn open_in_choices(apps: &[gitviber_ui::open_in::OpenApp], s: &Settings) -> Vec<(String, String)> {
    let mut out = vec![(String::new(), "None: show the list".to_string())];
    out.extend(apps.iter().map(|a| (a.id.clone(), a.name.clone())));
    // The default stays listed while what it names isn't found, so it can be seen and changed.
    if !s.open_in_app.is_empty() && !out.iter().any(|(id, _)| *id == s.open_in_app) {
        out.push((s.open_in_app.clone(), s.open_in_app.clone()));
    }
    out
}

struct AppRowState {
    name: Entity<InputState>,
    command: Entity<InputState>,
    _subs: [Subscription; 2],
}

/// One of the user's own apps: name and command, saved on Enter or leaving a field.
fn custom_app_row(i: usize, app: CustomApp, window: &mut Window, cx: &mut App) -> AnyElement {
    let key = SharedString::from(format!("open-in-{}", app.id));
    let id = app.id.clone();
    let state = window.use_keyed_state(key, cx, |window, cx| {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name")
                .default_value(app.name.clone())
        });
        let command = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("nvim-qt {file}")
                .default_value(app.command.clone())
        });
        let commit = |field: fn(&mut CustomApp, String), id: String| {
            move |_: &mut AppRowState,
                  input: Entity<InputState>,
                  e: &InputEvent,
                  cx: &mut gpui_kit::Context<AppRowState>| {
                if matches!(e, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = input.read(cx).value().to_string();
                    let id = id.clone();
                    Settings::update(cx, move |s| {
                        if let Some(a) = s.open_in_custom.iter_mut().find(|a| a.id == id) {
                            field(a, v);
                        }
                    });
                }
            }
        };
        let subs = [
            cx.subscribe(&name, commit(|a, v| a.name = v, app.id.clone())),
            cx.subscribe(&command, commit(|a, v| a.command = v, app.id.clone())),
        ];
        AppRowState {
            name,
            command,
            _subs: subs,
        }
    });
    let (name, command) = {
        let s = state.read(cx);
        (s.name.clone(), s.command.clone())
    };
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .w_full()
        .child(div().w(px(140.)).child(Input::new(&name).small()))
        .child(div().flex_1().child(Input::new(&command).small()))
        .child(
            Button::new(("open-in-remove", i))
                .ghost()
                .small()
                .icon(IconName::X)
                .tooltip("Remove")
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    Settings::update(cx, move |s| s.open_in_custom.retain(|a| a.id != id))
                }),
        )
        .into_any_element()
}

pub fn open_in(cx: &App) -> Page {
    let choices = open_in_choices(&gitviber_ui::open_in::apps(cx), Settings::get(cx));
    Page::new().groups([
        Group::new().title("Default").items([
            choice(
                "Default app",
                with_keys(
                    "What a click on Open in (in the status bar) runs. It opens the worktree \
                         as a project, and editors that can also show the open file in it. \
                         Picking an app from its list makes that one the default.",
                    &["file.openIn"],
                ),
                choices,
                |s| s.open_in_app.clone(),
                |s, v| s.open_in_app = v.into(),
            ),
            switch(
                "Show detected apps",
                "Editors, terminals and git clients found on this computer. Turn off to list \
                     only your own apps.",
                |s| !s.open_in_hide_builtins,
                |s, v| s.open_in_hide_builtins = !v,
            ),
        ]),
        Group::new().title("Your apps").items([
            Row::custom(|_, cx| {
                note(
                    "A command run directly, not through a shell. {path} is the worktree, \
                         {file} the open file (the worktree when none is), {line} the line in \
                         view. With none of them, the worktree goes last, or from a file's \
                         right-click menu, that file. Example: code -g {file}:{line}",
                    cx,
                )
            })
            .keywords(["custom", "command", "path", "file", "line"]),
            Row::custom(|window, cx| {
                let list = Settings::get(cx).open_in_custom.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .w_full()
                    .children(
                        list.into_iter()
                            .enumerate()
                            .map(|(i, app)| custom_app_row(i, app, window, cx)),
                    )
                    .child(
                        div().flex().child(
                            Button::new("open-in-add")
                                .small()
                                .outline()
                                .icon(IconName::Plus)
                                .label("Add app")
                                .on_click(|_, _, cx| {
                                    let ms = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map_or(0, |d| d.as_millis() as u64);
                                    let id = format!("custom:{}", radix36(ms));
                                    Settings::update(cx, move |s| {
                                        s.open_in_custom.push(CustomApp {
                                            id,
                                            name: String::new(),
                                            command: String::new(),
                                        })
                                    })
                                }),
                        ),
                    )
                    .into_any_element()
            })
            .keywords(["add app"]),
        ]),
    ])
}

/// `n` in base 36, as the old app made an app's id from the time.
fn radix36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The line under the switch while notifications are on and something is in the way, and how
/// to fix it.
pub fn permission_notice(
    on: bool,
    state: Option<Permission>,
) -> Option<(&'static str, Option<&'static str>)> {
    if !on {
        return None;
    }
    Some(match state? {
        Permission::Denied => (
            "macOS isn't allowing GitViber to show notifications. Turn them on in System \
             Settings → Notifications → GitViber.",
            Some("settings"),
        ),
        Permission::Quiet => (
            "Banners are off: GitViber's alert style is None in System Settings → \
             Notifications, so they only go to Notification Center.",
            Some("settings"),
        ),
        Permission::Prompt => (
            "macOS hasn't been asked yet. Ask it, then allow GitViber in its prompt.",
            Some("ask"),
        ),
        Permission::Unbundled => (
            "This development build isn't an app bundle, so macOS can't be asked: notifications \
             can't be posted from it.",
            None,
        ),
        Permission::Granted => return None,
    })
}

pub fn notifications(w: &SettingsWindow, cx: &App) -> Page {
    let s = Settings::get(cx);
    let weak = w.weak.clone();
    let mut desktop = String::from(
        "While GitViber isn't the app in front. Clicking one brings it back, at the terminal it's about.",
    );
    if w.data.asking {
        desktop.push_str(" Waiting for your answer to macOS's prompt…");
    }
    let notice = if IS_MAC {
        permission_notice(s.notify, w.data.permission)
    } else {
        None
    };
    let mut top = vec![{
        let weak = weak.clone();
        Row::new("Desktop notifications", move |off, _, cx| {
            let weak = weak.clone();
            toggle(
                "Desktop notifications".into(),
                Settings::get(cx).notify,
                off,
                move |v, cx| {
                    Settings::update(cx, |s| s.notify = v);
                    if v {
                        let _ = weak.update(cx, |w, cx| w.ask_notifications(true, cx));
                    }
                },
                cx,
            )
        })
        .description(desktop)
        .on_reset(
            |cx| Settings::get(cx).notify,
            |cx| Settings::update(cx, |s| s.notify = false),
        )
    }];
    if let Some((text, fix)) = notice {
        let weak = weak.clone();
        top.push(
            Row::custom(move |_, cx| {
                let t = cx.app_theme();
                let weak = weak.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .text_size(rems(0.71875))
                            .text_color(t.modified)
                            .child(text),
                    )
                    .when_some(fix, |d, fix| {
                        d.child(
                            Button::new("notify-fix")
                                .small()
                                .outline()
                                .label(if fix == "ask" {
                                    "Ask macOS"
                                } else {
                                    "Open System Settings"
                                })
                                .on_click(move |_, _, cx| {
                                    if fix == "ask" {
                                        let _ =
                                            weak.update(cx, |w, cx| w.ask_notifications(false, cx));
                                    } else {
                                        super::open_notification_settings(cx);
                                    }
                                }),
                        )
                    })
                    .into_any_element()
            })
            .keywords(["permission", "macos"]),
        );
    }
    // These only post notifications; a long command also marks its tab, so it stays on.
    let off = !s.notify;
    const OFF: &str = "Desktop notifications are off.";
    top.push(
        switch(
            "Play sound",
            "Play a chime when a notification arrives. Off by default, even when desktop \
             notifications are on.",
            |s| s.notify_sound,
            |s, v| s.notify_sound = v,
        )
        .disabled_because(off, OFF),
    );
    if IS_MAC && s.notify && s.notify_sound {
        top.push(
            Row::new("Sound", |off, _, cx| {
                let current = Settings::get(cx).notify_sound_name.as_str().to_string();
                let items: Vec<(String, String)> = [
                    "Glass",
                    "Pop",
                    "Hero",
                    "Ping",
                    "Purr",
                    "Submarine",
                    "System",
                ]
                .into_iter()
                .map(|n| (n.to_string(), n.to_string()))
                .collect();
                segments(
                    "notify-sound-name",
                    &items,
                    &current,
                    off,
                    |v, _, cx| {
                        let next = NotifySound::parse(v).unwrap_or(NotifySound::Glass);
                        Settings::update(cx, |s| s.notify_sound_name = next);
                        super::preview_notification_sound(next.as_str().into(), cx);
                    },
                    cx,
                )
            })
            .description("Click a sound to preview it.")
            .on_reset(
                |cx| Settings::get(cx).notify_sound_name != NotifySound::Glass,
                |cx| Settings::update(cx, |s| s.notify_sound_name = NotifySound::Glass),
            )
            .keywords(["chime", "audio", "bell"]),
        );
    }
    top.push(action(
        "notify-test",
        "Test notification",
        if IS_MAC {
            "Shows one now. If macOS won't show it, this says why."
        } else {
            "Shows one now, to see how they look."
        },
        "Send Test",
        move |_, cx| super::send_test_notification(weak.clone(), cx),
    ));
    let mut when = vec![
        switch(
            "An agent finishes",
            "Claude Code, or another agent that reports its state, stops working in a terminal.",
            |s| s.notify_agent_done,
            |s, v| s.notify_agent_done = v,
        )
        .disabled_because(off, OFF),
        switch(
            "An agent asks for you",
            "It waits for an answer or a permission before it goes on.",
            |s| s.notify_agent_waiting,
            |s, v| s.notify_agent_waiting = v,
        )
        .disabled_because(off, OFF),
        switch(
            "A terminal rings or notifies",
            "Any other program ringing the bell or sending a notification (OSC 9, 777 or 99). An \
             agent that reports its state goes by the two switches above.",
            |s| s.notify_terminal,
            |s, v| s.notify_terminal = v,
        )
        .disabled_because(off, OFF),
        switch(
            "A long command finishes",
            format!(
                "A command in a terminal you aren't looking at ends after running longer than {}: \
                 its tab gets a dot, and a notification while they're on. Needs shell integration \
                 (zsh, bash 4.4+). An agent goes by the switches above.",
                duration(s.long_command_seconds)
            ),
            |s| s.notify_long_command,
            |s, v| s.notify_long_command = v,
        ),
    ];
    if s.notify_long_command {
        when.push(segmented(
            "long-command",
            "Long means longer than",
            "",
            options(LONG_COMMAND_SECONDS, |n| duration(*n)),
            |s| s.long_command_seconds.to_string(),
            |s, v| s.long_command_seconds = v.parse().unwrap_or(s.long_command_seconds),
        ));
    }
    when.push(
        switch(
            "A git command ends",
            "A push, pull, fetch, clone or commit finishes or fails.",
            |s| s.notify_git,
            |s, v| s.notify_git = v,
        )
        .disabled_because(off, OFF),
    );
    Page::new().groups([
        Group::new().items(top),
        Group::new().title("Notify when").items(when),
    ])
}

/// 5 → "5 s", 300 → "5 min".
fn duration(seconds: u32) -> String {
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min", seconds / 60)
    }
}

pub fn updates(cx: &App) -> Page {
    let status = crate::updates::status_line(cx);
    let available = crate::updates::available(cx);
    let enabled = crate::updates::enabled(cx);
    let checking = crate::updates::checking(cx);
    let mut groups = vec![
        Group::new().items([
            switch(
                "Check for updates automatically",
                "At launch, every few hours and when this page opens, GitViber asks GitHub \
                 Releases whether a newer version is out. Nothing downloads until you choose to \
                 update.",
                |s| s.auto_update,
                |s, v| s.auto_update = v,
            ),
            Row::new(
                format!("GitViber {}", env!("CARGO_PKG_VERSION")),
                move |_, _, _| {
                    let button = if available {
                        Button::new("whats-new")
                            .small()
                            .outline()
                            .label("What's New…")
                            .on_click(|_, _, cx| crate::updates::show(cx))
                    } else {
                        Button::new("check-now")
                            .small()
                            .outline()
                            .label(if checking { "Checking…" } else { "Check Now" })
                            .disabled(!enabled || checking)
                            .on_click(|_, _, cx| crate::updates::check(true, cx))
                    };
                    button.into_any_element()
                },
            )
            .description(status),
        ]),
    ];
    if let Some(backups) = cx.try_global::<Backups>().filter(|b| !b.0.is_empty()) {
        groups.push(
            Group::new().title("Settings from before an update").items(
                backups
                    .0
                    .iter()
                    .enumerate()
                    .map(|(ix, b)| backup_row(ix, b)),
            ),
        );
    }
    Page::new().groups(groups)
}

/// One backup, with a button that puts its settings back.
fn backup_row(ix: usize, backup: &Backup) -> Row {
    let (dir, version) = (backup.dir.clone(), backup.version.clone());
    Row::new(format!("Before {version}"), move |_, _, _| {
        let (dir, version) = (dir.clone(), version.clone());
        Button::new(("restore-backup", ix))
            .small()
            .outline()
            .label("Restore")
            .on_click(move |_, _, cx| restore_backup(dir.clone(), version.clone(), cx))
            .into_any_element()
    })
    .description(gitviber_ui::widgets::full_date(backup.at as i64))
    .keywords([
        "restore settings",
        "backup",
        "undo update",
        "reset after update",
    ])
}

fn restore_backup(dir: PathBuf, version: String, cx: &mut App) {
    let read =
        cx.background_spawn(async move { std::fs::read_to_string(dir.join("settings.json")) });
    cx.spawn(async move |cx| {
        let text = read.await.map_err(|e| e.to_string());
        cx.update(|cx| {
            let before = Settings::get(cx).clone();
            let toast = match text.and_then(|t| before.restored(&t)) {
                Ok(old) if old == before => Toast::info("They are the settings you have now."),
                Ok(old) => {
                    Settings::update(cx, |s| *s = old);
                    Toast::success(format!("Restored your settings from before {version}"))
                        .undo(move |_, cx| Settings::update(cx, |s| *s = before.clone()))
                }
                Err(err) => Toast::error(err).title("Couldn't restore the settings"),
            };
            crate::help::toast(toast, cx);
        });
    })
    .detach();
}

/// Where Obsidian keeps its vault list, as shown when it has none.
const VAULT_LIST: &str = if IS_MAC {
    "~/Library/Application Support/obsidian/obsidian.json"
} else if cfg!(windows) {
    "%APPDATA%\\obsidian\\obsidian.json"
} else {
    "~/.config/obsidian/obsidian.json"
};

pub fn obsidian(w: &SettingsWindow, cx: &App) -> Page {
    let s = Settings::get(cx);
    let mut groups = vec![Group::new().item(switch(
        "Show vaults in the explorer",
        "A section beside the files lists your Obsidian vault. Its notes open in a tab, rendered \
         as Obsidian shows them.",
        |s| s.obsidian,
        |s, v| s.obsidian = v,
    ))];
    if s.obsidian {
        let items: Vec<Row> = match &w.data.vaults {
            Some(vaults) if !vaults.is_empty() => vaults
                .iter()
                .map(|v| {
                    let path = v.path.clone();
                    let shown = path.clone();
                    let name = SharedString::from(v.name.clone());
                    Row::new(name.clone(), move |off, _, cx| {
                        let path = path.clone();
                        toggle(
                            name.clone(),
                            !Settings::get(cx).hidden_vaults.contains(&shown),
                            off,
                            move |on, cx| {
                                let path = path.clone();
                                Settings::update(cx, move |s| {
                                    s.hidden_vaults.retain(|p| *p != path);
                                    if !on {
                                        s.hidden_vaults.push(path);
                                    }
                                })
                            },
                            cx,
                        )
                    })
                    .description(v.path.clone())
                })
                .collect(),
            found => {
                let text: SharedString = if found.is_some() {
                    format!(
                        "No vaults found. GitViber reads the ones Obsidian lists in {VAULT_LIST}."
                    )
                    .into()
                } else {
                    "Looking for vaults…".into()
                };
                vec![Row::custom(move |_, cx| note(text.clone(), cx))]
            }
        };
        groups.push(Group::new().title("Vaults").items(items));
    }
    Page::new().groups(groups)
}

fn minutes(n: u32) -> String {
    match n {
        0 => "Never".into(),
        n if n < 60 => format!("{n} min"),
        n => format!("{} h", n / 60),
    }
}

pub fn browser(w: &SettingsWindow, cx: &App) -> Page {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return Page::new().group(Group::new().item(Row::custom(|_, cx| {
            note("The browser tab isn't available on this platform yet.", cx)
        })));
    }
    let s = Settings::get(cx);
    let mut agents = vec![
        switch(
            "Let agents use the browser",
            "An agent in a terminal can open pages, read them, click, type and take screenshots \
             with the gitviber browser command. A terminal pane's agents get tabs of their own, \
             opened in the background without taking your active tab. Off, the command says so \
             and does nothing, except that an agent can still open a page for you with --show.",
            |s| s.browser_agent_control,
            |s, v| s.browser_agent_control = v,
        ),
        switch(
            "Skip confirmation prompts",
            "Off, agents ask before irreversible actions (paying, publishing, deleting, sending). \
             On, agents execute multi-step workflows without pausing for confirmation — logins, \
             2FA and CAPTCHAs still hand off privately via tab show --wait.",
            |s| s.browser_agent_autonomous,
            |s, v| s.browser_agent_autonomous = v,
        )
        .disabled_because(
            !s.browser_agent_control,
            "Needs \"Let agents use the browser\" on.",
        )
        .keywords(["autonomous", "confirm", "confirmation", "prompt"]),
    ];
    if s.browser_agent_control {
        let mut hint = String::from(
            "A skill on when and how to use the browser, rewritten as GitViber updates and deleted \
             when this or agent control is turned off. A file there of your own is never touched.",
        );
        if let Some(skill) = &w.data.skill {
            for line in &skill.lines {
                hint.push('\n');
                hint.push_str(line);
            }
        }
        agents.push(switch(
            "Teach Claude Code, Codex and Antigravity CLI (skill)",
            hint,
            |s| s.browser_agent_skill,
            |s, v| s.browser_agent_skill = v,
        ));
        let agent_note = w.data.skill.as_ref().map(|s| s.note.clone());
        if let Some(text) = agent_note {
            agents.push(
                Row::custom(move |_, cx| {
                    let text = text.clone();
                    let copy = text.clone();
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().min_w_0().child(note(
                                    "Other agents learn of it from their instructions: add this \
                                     to the project's CLAUDE.md or AGENTS.md.",
                                    cx,
                                )))
                                .child(
                                    Button::new("copy-agent-note")
                                        .small()
                                        .outline()
                                        .label("Copy")
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(
                                                gpui_kit::ClipboardItem::new_string(copy.clone()),
                                            );
                                            crate::help::toast(
                                                gitviber_ui::workspace::Toast::success(
                                                    "Paste it into CLAUDE.md or AGENTS.md.",
                                                )
                                                .title("Copied"),
                                                cx,
                                            );
                                        }),
                                ),
                        )
                        .child(pre(text, cx))
                        .into_any_element()
                })
                .keywords(["claude.md", "agents.md"]),
            );
        }
    }
    agents.extend([
        segmented(
            "agent-drawn",
            "Agent tabs drawing at once",
            "Agents' tabs out of sight keep drawing while they're used, each like an open page: \
             more uses more memory and energy. Past this many, the one an agent used longest ago \
             sleeps until its next command.",
            options(BROWSER_AGENT_DRAWN, |n| n.to_string()),
            |s| s.browser_agent_drawn.to_string(),
            |s, v| s.browser_agent_drawn = v.parse().unwrap_or(s.browser_agent_drawn),
        ),
        switch(
            "Show agents' tabs",
            "The tabs agents open appear in the tab strip. Off, they stay out of it and keep \
             running as they were; one you took over stays, and turning this on brings the rest back.",
            |s| s.browser_show_agent_tabs,
            |s, v| s.browser_show_agent_tabs = v,
        ),
        switch(
            "Mute agents' tabs",
            "Agent tabs make no sound for you; the page still plays. Tabs you open or take over \
             are never muted.",
            |s| s.browser_mute_agent_tabs,
            |s, v| s.browser_mute_agent_tabs = v,
        ),
        switch(
            "Reload when an agent finishes",
            "When an agent in a terminal finishes its turn, the pages of its worktree load again. \
             A page its dev server already reloads by itself (Vite, webpack, Next) is left as it is.",
            |s| s.browser_reload_on_agent_done,
            |s, v| s.browser_reload_on_agent_done = v,
        ),
    ]);
    Page::new().groups([
        Group::new().title("Links").item(
            segmented(
                "open-links-in",
                "Open terminal links in",
                "Where URLs clicked in a terminal open by default: localhost and dev-server \
                 ports inside GitViber with external sites in your system browser, always in \
                 GitViber's built-in browser, or always in your system browser.",
                vec![
                    ("local_in_app".into(), "Local in App".into()),
                    ("built_in".into(), "Built-in".into()),
                    ("external".into(), "System".into()),
                ],
                |s| s.browser_open_links.as_str().to_string(),
                |s, v| {
                    s.browser_open_links =
                        gitviber_ui::settings::OpenLinksIn::parse(v).unwrap_or(s.browser_open_links)
                },
            )
            .keywords([
                "link", "links", "url", "localhost", "port", "terminal", "internal", "external",
                "built-in", "system", "browser",
            ]),
        ),
        Group::new().title("Agents").items(agents),
        Group::new().title("Memory").items([
            segmented(
                "live-hidden",
                "Pages kept alive out of sight",
                "Each open page runs as a process of its own: about 20 MB for a plain one, 150 MB \
                 or more for a large app. Past this many, the one out of sight longest closes, and \
                 loads again from its address when its tab shows.",
                options(BROWSER_LIVE_HIDDEN, |n| n.to_string()),
                |s| s.browser_live_hidden.to_string(),
                |s, v| s.browser_live_hidden = v.parse().unwrap_or(s.browser_live_hidden),
            ),
            segmented(
                "park-after",
                "Close a page out of sight after",
                "However many are kept alive. Never leaves it to the count above.",
                options(BROWSER_PARK_AFTER, |n| minutes(*n)),
                |s| s.browser_park_after_min.to_string(),
                |s, v| s.browser_park_after_min = v.parse().unwrap_or(s.browser_park_after_min),
            ),
        ]),
        Group::new().title("Console").item(switch(
            "Keep the page's console",
            "A browser tab keeps what its page logs as errors and warnings, shows how many, and \
             sends the errors to the worktree's agent on request. Off, pages load without it.",
            |s| s.browser_console,
            |s, v| s.browser_console = v,
        )),
        Group::new().title("Data").items([
            switch(
                "Share auto-saved logins across all projects",
                "When on, logins auto-saved after a handoff are stored globally so every project \
                 and worktree reuses them without signing in again. Off, new logins stay in the \
                 current repository until you promote them to global in the lock menu or with \
                 `session scope <name> global`.",
                |s| s.browser_global_sessions,
                |s, v| s.browser_global_sessions = v,
            ),
            action(
                "clear-browsing",
                "Browsing data",
                "The browser tabs keep their own cookies, site storage and cache, apart from \
                 GitViber's settings. Saved agent sessions (project and global) are encrypted at \
                 rest (AES-256-GCM) and also cleared here.",
                "Clear Browsing Data…",
                |window, cx| window.dispatch_action(Box::new(browser_cmds::ClearData), cx),
            ),
            Row::custom(|_, cx| {
                const IMPORT_CMD: &str =
                    "gitviber browser session import <name> <cookies.json> --global --delete-source";
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(note(
                                "How to import logins from Chrome, Safari, Firefox, Edge, Brave or \
                                 Arc:\n\
                                 1. Export the site's cookies as JSON (e.g. Cookie-Editor or \
                                 EditThisCookie extension → Export → JSON, or Playwright \
                                 storageState).\n\
                                 2. In any Browser tab, click the lock icon (Sessions) → \"Import \
                                 Cookies JSON…\" (or \"Import Global Cookies JSON…\" to share \
                                 across all projects), or run the command below (`--delete-source` \
                                 deletes the plaintext export right after encrypting).\n\
                                 3. Any saved session can be promoted to global or moved back to \
                                 one project from the lock menu or `session scope <name> global`.",
                                cx,
                            )))
                            .child(
                                Button::new("copy-session-import")
                                    .small()
                                    .outline()
                                    .label("Copy")
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(
                                            gpui_kit::ClipboardItem::new_string(IMPORT_CMD.into()),
                                        );
                                        crate::help::toast(
                                            gitviber_ui::workspace::Toast::success(
                                                "Replace <name> and <cookies.json> in a GitViber terminal.",
                                            )
                                            .title("Copied"),
                                            cx,
                                        );
                                    }),
                            ),
                    )
                    .child(pre(IMPORT_CMD, cx))
                    .into_any_element()
            })
            .keywords([
                "session", "sessions", "global", "cookie", "cookies", "import", "export",
                "chrome", "safari", "firefox", "json", "encrypt",
            ]),
        ]),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_defaults_preserve_editor_and_history_settings() {
        let mut s = Settings {
            terminal_font_weight: 500,
            terminal_theme: TerminalColorTheme::App,
            terminal_font: TerminalFont::Editor,
            terminal_smooth_scroll: false,
            terminal_font_size: 15.,
            terminal_bold_is_bright: true,
            terminal_minimum_contrast: 4.5,
            ..Settings::default()
        };
        let original = s.clone();
        s.reset_terminal_appearance();
        s.normalize();
        assert_eq!(s.terminal_font, TerminalFont::JetBrainsMono);
        assert_eq!(s.terminal_theme, TerminalColorTheme::GruberDarker);
        assert_eq!(s.terminal_cursor, TerminalCursor::Bar);
        assert!(s.terminal_smooth_scroll);
        assert_eq!(s.terminal_font_weight, 300);
        assert_eq!(s.terminal_font_size, 14.);
        assert_eq!(s.terminal_line_height, 1.);
        assert!(!s.terminal_bold_is_bright);
        assert_eq!(s.terminal_minimum_contrast, 1.);
        assert_eq!(s.code_font, original.code_font);
        let mut undone = s.clone();
        undone.take_terminal_appearance(&original);
        assert_eq!(undone, original, "the Undo brings every changed value back");
        assert_eq!(s.terminal_scrollback, original.terminal_scrollback);
    }

    #[test]
    fn numbers_read_as_the_old_app_wrote_them() {
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(100_000), "100,000");
        assert_eq!(thousands(10), "10");
        assert_eq!(duration(30), "30 s");
        assert_eq!(duration(300), "5 min");
        assert_eq!(minutes(0), "Never");
        assert_eq!(minutes(60), "1 h");
        assert_eq!(radix36(35), "z");
        assert_eq!(radix36(36), "10");
    }

    #[test]
    fn the_default_app_list_keeps_a_missing_default() {
        let s = Settings {
            open_in_app: "custom:gone".into(),
            ..Settings::default()
        };
        let apps = vec![gitviber_ui::open_in::OpenApp {
            id: "zed".into(),
            name: "Zed".into(),
            group: gitviber_ui::open_in::Group::Editor,
            command: None,
        }];
        let list = open_in_choices(&apps, &s);
        let ids: Vec<&str> = list.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["", "zed", "custom:gone"]);
    }

    #[test]
    fn a_permission_notice_shows_only_while_on_and_in_the_way() {
        assert_eq!(permission_notice(false, Some(Permission::Denied)), None);
        assert_eq!(permission_notice(true, Some(Permission::Granted)), None);
        assert_eq!(permission_notice(true, None), None);
        assert_eq!(
            permission_notice(true, Some(Permission::Prompt)).unwrap().1,
            Some("ask")
        );
    }

    #[test]
    fn reading_size_labels_format_cleanly() {
        let mut s = Settings::default();
        assert_eq!(reading_px_label(&s), "18");
        s.reading_font_size = 19.0;
        assert_eq!(reading_px_label(&s), "19");
        s.reading_font_size = 24.0;
        assert_eq!(reading_px_label(&s), "24");
    }

    #[gpui_kit::test]
    fn zoom_and_text_size_group_matches_all_expected_search_terms(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        gitviber_ui::test_support::config_dir("settings-zoom-search");
        cx.update(gitviber_ui::init);
        cx.update(|cx| {
            for query in [
                "interface scale",
                "app zoom",
                "pull request",
                "code",
                "diff",
                "terminal",
                "markdown",
                "reading",
                "reset all sizes",
            ] {
                let mut page = Page::new().group(zoom_and_text_size());
                assert!(
                    page.filter(query, cx),
                    "expected Zoom & Text Size to match search query {query:?}"
                );
            }
        });
    }
}
