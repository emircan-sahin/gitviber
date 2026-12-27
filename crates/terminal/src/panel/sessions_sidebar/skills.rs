use super::*;
use gitviber_ui::{
    settings::{AGENT_PRESETS, command_line, split_level},
    store,
    workspace::Toast,
};
use gpui_kit::component::input::{Textarea, TextareaState};
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

mod editor;
mod models;
pub(in crate::panel) mod runs;
mod storage;
use editor::{AgentEditor, EditorEvent};
use gitviber_ui::{Settings, settings::AgentPreset};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use runs::Composer;
use std::collections::HashMap;
use storage::Timing;

/// The ids the first preview saved without naming their provider.
const MODEL_IDS: &[(&str, &str)] = &[
    ("gemini-4-neon-medium", "agy"),
    ("gemini-4-neon-high", "agy"),
    ("gemini-4-neon-low", "agy"),
    ("gemini-4-neon-xhigh", "agy"),
    ("haiku", "claude"),
    ("sonnet", "claude"),
    ("opus", "claude"),
    ("gpt-6-luna", "codex"),
];
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Schedule {
    minutes: u32,
    task: String,
    start: u64,
}

struct Config {
    preset: &'static AgentPreset,
    model: String,
    effort: String,
}
impl Config {
    fn command(&self) -> String {
        let p = self.preset;
        let cmd = command_line(
            p.command,
            &[(p.key.into(), self.model.clone())].into(),
            &[(p.key.into(), self.effort.clone())].into(),
            false,
            true,
        );
        match p.key {
            // agy's print runs are made read-only where they start (core's suggest).
            "codex" => format!("{cmd} --skip-git-repo-check --sandbox read-only"),
            _ => cmd,
        }
    }
    /// The model's family for a row, or the provider where the CLI picks.
    fn short_label(&self, cx: &App) -> String {
        let model = models::base_of(self.preset.key, &self.model);
        if model.is_empty() {
            return self.preset.label.into();
        }
        models::choices(self.preset, model, cx)
            .into_iter()
            .find(|f| f.id == model)
            .map_or_else(|| model.into(), |f| f.label)
    }
    /// Provider, model family and effort, as the composer shows them.
    fn line(&self, cx: &App) -> String {
        let (_, effort) = self.preset.model_effort(&self.model, Some(&self.effort));
        let model = match self.model.as_str() {
            "" => String::new(),
            _ => self.short_label(cx),
        };
        [
            self.preset.label.to_string(),
            model,
            editor::capitalized(&effort),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

fn safe_id(id: &str) -> bool {
    !id.starts_with('-')
        && id.len() <= 180
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@".contains(c))
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Skill {
    name: String,
    #[serde(default)]
    provider: String,
    #[serde(default)]
    effort: String,
    #[serde(skip)]
    schedule: Schedule,
    model: String,
    avatar: usize,
    #[serde(default)]
    global: bool,
    #[serde(skip)]
    body: String,
}

impl Skill {
    fn path(&self) -> PathBuf {
        store::config_dir()
            .join("agents")
            .join(&self.name)
            .join("SKILL.md")
    }
    fn validate(&self) -> Result<(), String> {
        if self.name.is_empty()
            || self.name.len() > 64
            || !self.name.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !self
                .name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err("Use a short name like translator (a–z, digits and hyphens).".into());
        }
        if self.body.trim().is_empty() {
            return Err("Write a brief or instructions first.".into());
        }
        if self.avatar >= avatars::ALL.len() {
            return Err("Pick a portrait.".into());
        }
        if !safe_id(&self.model) {
            return Err("The model id has characters GitViber doesn't pass on.".into());
        }
        if !safe_id(&self.effort) {
            return Err("Pick an effort.".into());
        }
        if !matches!(self.schedule.minutes, 0 | 15 | 60 | 360 | 1440) {
            return Err("Pick a schedule.".into());
        }
        if !self.provider.is_empty() && models::preset(&self.provider).is_none() {
            return Err(format!(
                "Its provider “{}” isn't one GitViber knows.",
                self.provider
            ));
        }
        Ok(())
    }
    fn encode(&self) -> String {
        format!(
            "---\nname: {}\ndescription: Run the {} agent in GitViber\nmetadata: {}\n---\n{}",
            self.name,
            self.name,
            serde_json::to_string(self).unwrap(),
            self.body
        )
    }
    #[cfg(test)]
    fn decode(text: &str) -> Option<Self> {
        let s = Self::parse(text).ok()?;
        s.validate().ok()?;
        Some(s)
    }
    /// The skill a file says, not yet checked, or why it can't be read as one.
    fn parse(text: &str) -> Result<Self, String> {
        let foreign = || "GitViber didn't write this file, so it isn't run.".to_string();
        let (header, body) = text.split_once("\n---\n").ok_or_else(foreign)?;
        let metadata: serde_json::Value = header
            .lines()
            .find_map(|l| l.strip_prefix("metadata: "))
            .and_then(|m| serde_json::from_str(m).ok())
            .ok_or_else(foreign)?;
        // Only the first format omitted provider. An explicit empty value follows global settings.
        let legacy = metadata.get("provider").is_none();
        let mut s: Self =
            serde_json::from_value(metadata).map_err(|e| format!("Its metadata is off: {e}"))?;
        if legacy && !s.model.is_empty() {
            let known = MODEL_IDS.iter().find(|m| m.0 == s.model).ok_or_else(|| {
                format!("Its model “{}” names no provider GitViber knows.", s.model)
            })?;
            s.provider = known.1.into();
            if s.provider == "agy" {
                s.effort = "auto".into()
            }
        }
        s.body = body.into();
        Ok(s)
    }
    fn sync_links(&self, home: &std::path::Path, path: &std::path::Path) -> std::io::Result<()> {
        use std::os::unix::fs::symlink;
        let source = path.parent().unwrap();
        let mut changed = Vec::<PathBuf>::new();
        let result = (|| {
            for dir in [".agents/skills", ".claude/skills"] {
                let base = home.join(dir);
                let link = base.join(&self.name);
                let owned = fs::read_link(&link).is_ok_and(|dest| dest == source);
                if self.global && !owned {
                    fs::create_dir_all(&base)?;
                    if link.symlink_metadata().is_ok() {
                        return Err(std::io::Error::other(format!(
                            "Skill already exists at {}",
                            link.display()
                        )));
                    }
                    symlink(source, &link)?;
                    changed.push(link);
                } else if !self.global && owned {
                    fs::remove_file(&link)?;
                    changed.push(link);
                }
            }
            store::write_atomic(path, &self.encode())
        })();
        if result.is_err() {
            for link in changed {
                if self.global {
                    let _ = fs::remove_file(link);
                } else {
                    let _ = symlink(source, link);
                }
            }
        }
        result
    }
    fn config(&self, s: &Settings) -> Result<Config, String> {
        // A model that's one provider's own runs there, whatever the global command has become.
        let known = (self.provider.is_empty() && !self.model.is_empty())
            .then(|| models::provider_of(&self.model))
            .flatten();
        let p = match known.unwrap_or(&self.provider) {
            "" => global_preset(s),
            key => models::preset(key),
        }
        .ok_or("Choose a supported provider. The global command is custom.")?;
        let model = if self.model.is_empty() {
            s.review_models
                .get(p.key)
                .cloned()
                .unwrap_or_else(|| p.model_in(&s.suggest_models))
        } else {
            self.model.clone()
        };
        let effort = match self.effort.as_str() {
            "auto" => String::new(),
            // A saved id that names its level ("gemini-4-neon-high") keeps it.
            "" if p.key == "agy"
                && let Some((_, level)) = split_level(&self.model) =>
            {
                level.into()
            }
            "" => s
                .review_efforts
                .get(p.key)
                .cloned()
                .unwrap_or_else(|| p.effort_in(&s.suggest_efforts)),
            _ => self.effort.clone(),
        };
        if !safe_id(&model)
            || (!effort.is_empty()
                && !p
                    .effort
                    .is_some_and(|(_, choices, _)| choices.contains(&effort.as_str())))
        {
            return Err("Check the model ID and effort for this provider.".into());
        }
        Ok(Config {
            preset: p,
            model,
            effort,
        })
    }
    fn launch(&self, window: &mut Window, cx: &mut App) {
        let failed = |why: String, window: &mut Window, cx: &mut App| {
            Toast::error(why)
                .title("Couldn't open the agent in a terminal")
                .show(window, cx)
        };
        let config = match self.config(Settings::get(cx)) {
            Ok(config) => config,
            Err(why) => return failed(why, window, cx),
        };
        let Some(panel) = super::super::window_panel(window, cx, true) else {
            return failed("This window has no terminal.".into(), window, cx);
        };
        let preset = config.preset;
        let prompt = format!(
            "Read the skill at {} and follow its instructions for this session. Introduce yourself briefly and ask for my task.",
            self.path().display()
        );
        if prompt.chars().any(char::is_control) {
            return failed("Its file's path can't be typed.".into(), window, cx);
        }
        let flag = if preset.key == "agy" { " -i" } else { "" };
        let mut args = vec![preset.key.to_string()];
        let (model, effort) = preset.model_effort(&config.model, Some(&config.effort));
        if !model.is_empty() {
            args.extend([preset.model_flag.into(), model]);
        }
        if !effort.is_empty() {
            args.push(preset.effort_arg(&effort));
        }
        // Flags first: agy's `-i` takes the word after it as the prompt.
        let line = format!(
            "{}{} {}\r",
            args.join(" "),
            flag,
            gitviber_core::agents::quote(&prompt)
        );
        panel.update(cx, |p, cx| {
            if let Some(ws) = p.workspace() {
                ws.update(cx, |ws, cx| {
                    ws.set_open(super::super::Slot::Bottom, true, cx)
                });
            }
            p.open_terminal(p.root.clone(), Some(line), window, cx);
            if let Some(id) = p.active_group().map(|g| g.focused) {
                if let Some(slot) = p.panes.get_mut(&id) {
                    slot.avatar = Some(self.avatar as u8)
                }
                p.rename_pane_from_sidebar(id, self.name.clone(), cx);
            }
        });
    }
}

/// Tab and Shift-Tab move between fields: a text area would otherwise take them to indent, and
/// the form's other fields could only be reached with the mouse.
fn tab_moves_on<E: gpui::InteractiveElement>(element: E) -> E {
    use gpui_kit::component::input::{IndentInline, OutdentInline};
    fn go(name: &str, window: &mut Window, cx: &mut App) {
        cx.stop_propagation();
        // The root's own action, which keeps the focus inside an open dialog.
        if let Ok(action) = cx.build_action(name, None) {
            window.dispatch_action(action, cx);
        }
    }
    element
        .capture_action(|_: &IndentInline, window, cx| go("root::Tab", window, cx))
        .capture_action(|_: &OutdentInline, window, cx| go("root::TabPrev", window, cx))
}

/// The preset the Commit Messages or review command is: what "Global" means.
fn global_preset(s: &Settings) -> Option<&'static AgentPreset> {
    AgentPreset::of(s.review_command.as_deref().unwrap_or(&s.suggest_command))
}

/// The model "Global" means for `p`.
fn global_model(s: &Settings, p: &AgentPreset) -> String {
    s.review_models
        .get(p.key)
        .cloned()
        .unwrap_or_else(|| p.model_in(&s.suggest_models))
}

/// An agent file that can't be used, and why.
struct Broken {
    name: String,
    why: String,
    path: PathBuf,
}

#[derive(Clone)]
pub(in crate::panel) struct DraggedSkill {
    name: String,
    global: bool,
    path: PathBuf,
    avatar: usize,
}
impl DraggedSkill {
    pub(in crate::panel) fn mention(&self, agent: Option<&str>) -> String {
        match (self.global, agent) {
            (true, Some("Claude Code" | "Antigravity CLI")) => format!("/{} ", self.name),
            (true, Some("Codex")) => format!("${} ", self.name),
            _ => format!(
                "{} ",
                gitviber_core::agents::quote(
                    &self.path.to_string_lossy().replace(char::is_control, "")
                )
            ),
        }
    }
}
impl Render for DraggedSkill {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        gitviber_ui::widgets::drag_chip(
            Some(
                img(SharedString::new_static(avatars::path(self.avatar)))
                    .size(px(20.))
                    .into_any_element(),
            ),
            self.name.clone(),
            cx,
        )
    }
}

#[derive(Default)]
pub(super) struct SkillsChanged;
impl gpui::Global for SkillsChanged {}

fn skills_changed(cx: &mut App) {
    gpui::BorrowAppContext::update_global::<SkillsChanged, _>(cx, |_, _| {});
}

#[derive(Default)]
pub(super) struct Studio {
    composer: Option<Composer>,
    drafts: std::collections::VecDeque<(String, String)>,
    list: Vec<Skill>,
    timings: HashMap<String, Timing>,
    broken: Vec<Broken>,
    /// The open editor dialog's view and its events.
    editor: Option<(Entity<AgentEditor>, Subscription)>,
    /// The agent list's place, kept while the composer stands in for it.
    scroll: gpui::ScrollHandle,
    load: Option<Task<()>>,
    collapsed: bool,
}

/// What the agents folder holds.
#[derive(Default)]
struct Loaded {
    list: Vec<Skill>,
    timings: HashMap<String, Timing>,
    broken: Vec<Broken>,
    kept: Vec<(String, usize, storage::Kept)>,
}

fn load_all() -> Loaded {
    let mut out = Loaded::default();
    for entry in fs::read_dir(store::config_dir().join("agents"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path().join("SKILL.md");
        let name = entry.file_name().to_string_lossy().into_owned();
        let why = match Skill::inspect(&path) {
            None => continue,
            Some(Ok((skill, timing))) if skill.path() == path => {
                if let Some(kept) = storage::kept_result(&skill.name) {
                    out.kept.push((skill.name.clone(), skill.avatar, kept));
                }
                out.timings.insert(skill.name.clone(), timing);
                out.list.push(skill);
                continue;
            }
            Some(Ok(_)) => "The name in its file doesn't match its folder.".into(),
            Some(Err(why)) => why,
        };
        out.broken.push(Broken { name, why, path });
    }
    out.list.sort_by(|a, b| a.name.cmp(&b.name));
    out.broken.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

impl SessionsSidebar {
    pub(super) fn load_skills(&mut self, cx: &mut Context<Self>) {
        self.studio.load = Some(cx.spawn(async move |this, cx| {
            let loaded = cx.background_spawn(async move { load_all() }).await;
            let _ = this.update(cx, |s, cx| s.apply_loaded(loaded, cx));
        }));
    }

    fn apply_loaded(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        let list = loaded.list;
        if let Some(c) = &mut self.studio.composer {
            if let Some(current) = list.iter().find(|a| a.name == c.skill.name) {
                c.skill = current.clone();
            } else {
                self.studio.composer = None;
            }
        }
        self.studio
            .drafts
            .retain(|(name, _)| list.iter().any(|a| a.name == *name));
        self.studio.list = list;
        self.studio.timings = loaded.timings;
        self.studio.broken = loaded.broken;
        if !loaded.kept.is_empty() {
            let jobs = cx.default_global::<runs::Jobs>();
            for (name, avatar, kept) in loaded.kept {
                jobs.restore(name, avatar, kept);
            }
        }
        cx.notify()
    }

    /// The composer of the agent picked, else nothing: the sidebar shows its sessions.
    pub(super) fn editor_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.compose_view(cx)
    }

    /// The editor as a dialog: for `original`, or a new agent.
    fn edit_skill(&mut self, original: Option<Skill>, window: &mut Window, cx: &mut Context<Self>) {
        models::ask_agy(cx);
        let avatar = self.studio.list.len() % avatars::ALL.len();
        let timing = original
            .as_ref()
            .map(|s| self.timing(&s.name))
            .unwrap_or_default();
        let editor = cx.new(|cx| AgentEditor::new(original, avatar, timing, window, cx));
        let events = cx.subscribe_in(&editor, window, Self::on_editor);
        self.studio.editor = Some((editor.clone(), events));
        let view = editor.downgrade();
        let sidebar = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let Some(editor) = view.upgrade() else {
                return dialog;
            };
            let t = cx.app_theme();
            let (width, top) = (t.scaled(editor::WIDTH), t.scaled(editor::TOP));
            let title = dialog_title(&editor, cx);
            let cancel = view.clone();
            let closed = sidebar.clone();
            dialog
                .title(title)
                .w(width)
                .margin_top(top)
                .child(editor)
                // Saving is ⌘↵ or the button: a stray Enter does nothing.
                .on_ok(gitviber_ui::widgets::form_enter)
                // Esc, the close button and a click outside.
                .on_cancel(move |_, _, cx| {
                    cancel.update(cx, |e, cx| e.may_close(cx)).unwrap_or(true)
                })
                .on_close(move |_, _, cx| {
                    let _ = closed.update(cx, |s, _| s.studio.editor = None);
                })
        });
    }

    fn on_editor(
        &mut self,
        _: &Entity<AgentEditor>,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.close_dialog(cx);
        self.studio.editor = None;
        match event {
            EditorEvent::Close => {}
            EditorEvent::Saved(made) => {
                self.studio.collapsed = false;
                // A new agent is made to be given a task: its field opens, ready to type.
                if let Some(skill) = made {
                    let skill = (**skill).clone();
                    self.studio.list.push(skill.clone());
                    self.compose(skill, window, cx);
                }
                skills_changed(cx);
            }
            EditorEvent::Deleted(name) => {
                if self
                    .studio
                    .composer
                    .as_ref()
                    .is_some_and(|c| c.skill.name == *name)
                {
                    self.studio.composer = None;
                }
                self.studio.drafts.retain(|(n, _)| n != name);
                cx.default_global::<runs::Jobs>().forget(name);
                skills_changed(cx);
            }
        }
        cx.notify();
    }

    fn ask_delete(&mut self, skill: Skill, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_skill(Some(skill), window, cx);
        if let Some((editor, _)) = &self.studio.editor {
            editor.update(cx, |e, cx| e.ask_delete(cx));
        }
    }

    pub(super) fn agent_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.app_theme().clone();
        let mut section = v_flex()
            .flex_none()
            .px_2()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(t.border)
            .child(
                h_flex()
                    .gap_1()
                    .h(px(28.))
                    .text_color(t.muted_foreground)
                    .child(
                        h_flex()
                            .id("toggle-agents")
                            .pressable(cx)
                            .flex_1()
                            .gap_1()
                            .text_size(t.scaled(12.))
                            .font_weight(t.medium())
                            .child(
                                Icon::new(if self.studio.collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                })
                                .xsmall(),
                            )
                            .child("Agents")
                            .children((!self.studio.list.is_empty()).then(|| {
                                div()
                                    .font_weight(gpui::FontWeight::NORMAL)
                                    .text_size(t.scaled(11.))
                                    .child(self.studio.list.len().to_string())
                            }))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.studio.collapsed = !s.studio.collapsed;
                                cx.notify()
                            })),
                    )
                    .child(
                        Button::new("add-agent")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip("Create agent")
                            .on_click(cx.listener(|s, _, w, cx| s.edit_skill(None, w, cx))),
                    ),
            );
        if !self.studio.collapsed {
            if self.studio.list.is_empty() && self.studio.broken.is_empty() {
                section = section.child(
                    h_flex()
                        .id("first-agent")
                        .pressable(cx)
                        .gap_2()
                        .p_2()
                        .rounded(px(10.))
                        .hover(|s| s.bg(t.hover))
                        .child(img(SharedString::new_static(avatars::COBALT)).size(px(36.)))
                        .child(
                            v_flex()
                                .min_w_0()
                                .text_size(t.scaled(13.))
                                .font_weight(t.medium())
                                .child("Create an agent")
                                .child(
                                    div()
                                        .text_size(t.scaled(11.))
                                        .text_color(t.muted_foreground)
                                        .child("Choose a role and model"),
                                ),
                        )
                        .on_click(cx.listener(|s, _, w, cx| s.edit_skill(None, w, cx))),
                );
            } else {
                let mut rows: Vec<AnyElement> = Vec::new();
                let mut heights: Vec<f32> = Vec::new();
                for (i, a) in self.studio.list.iter().enumerate() {
                    let fact = self.fact(a, cx);
                    heights.push(row_height(fact.below));
                    rows.push(self.agent_row(i, a, fact, cx));
                }
                for (i, b) in self.studio.broken.iter().enumerate() {
                    heights.push(row_height(true));
                    rows.push(broken_row(i, b, &t));
                }
                section = section.child(
                    v_flex()
                        .id("agent-list")
                        .max_h(
                            whole_rows(&heights, list_room(self.height / t.scaled(1.)))
                                .into_iter()
                                .map(|h| t.scaled(h))
                                .sum::<gpui::Pixels>(),
                        )
                        .overflow_y_scroll()
                        .track_scroll(&self.studio.scroll)
                        .children(rows),
                );
            }
        }
        section.into_any_element()
    }

    fn agent_row(
        &self,
        i: usize,
        a: &Skill,
        fact: runs::Fact,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.app_theme().clone();
        let group: SharedString = format!("skill-row-{i}").into();
        let run = a.clone();
        let edit = a.clone();
        let menu_skill = a.clone();
        let sidebar = cx.weak_entity();
        let tone = match fact.tone {
            runs::Tone::Muted => t.muted_foreground,
            runs::Tone::New => t.foreground,
            runs::Tone::Failed => t.destructive,
        };
        // What the row has no room for.
        let mut tip = a
            .config(Settings::get(cx))
            .map_or_else(|e| e, |c| c.line(cx));
        if fact.below {
            tip = format!("{}\n{tip}", fact.text);
        }
        if a.global {
            tip.push_str("\nAlso in other CLIs");
        }
        tip.push_str("\nWrite a task · Drag to a terminal");
        let line = div()
            .truncate()
            .text_size(t.scaled(11.))
            .text_color(tone)
            .child(fact.text);
        let (below, beside) = if fact.below {
            (Some(line), None)
        } else {
            // The name comes first on a narrow sidebar.
            (None, Some(line.min_w_0().max_w(gpui::relative(0.4))))
        };
        h_flex()
            .id(("agent-row", i))
            .debug_selector(move || format!("agent-row-{i}"))
            .relative()
            .flex_none()
            .group(group.clone())
            .h(t.scaled(row_height(fact.below)))
            .px_1()
            .rounded(px(6.))
            .hover(|s| s.bg(t.hover))
            .child(
                h_flex()
                    .id(("launch-agent", i))
                    .pressable(cx)
                    .named(a.name.clone())
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(
                        img(SharedString::new_static(avatars::path(a.avatar)))
                            .size(t.scaled(26.))
                            .flex_none(),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(t.ui_text())
                                    .font_weight(t.medium())
                                    .child(a.name.clone()),
                            )
                            .children(below),
                    )
                    .children(beside)
                    .cursor_grab()
                    .on_drag(
                        DraggedSkill {
                            name: a.name.clone(),
                            global: a.global,
                            path: a.path(),
                            avatar: a.avatar,
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                    })
                    .on_click(cx.listener(move |s, _, w, cx| s.compose(run.clone(), w, cx))),
            )
            // A chip over the row's end, so nothing moves when it shows.
            .child(
                h_flex()
                    .absolute()
                    .right(px(4.))
                    .top_0()
                    .bottom_0()
                    .invisible()
                    .group_hover(group, |s| s.visible())
                    .child(
                        h_flex()
                            .p(px(1.))
                            .gap(px(1.))
                            .rounded(px(6.))
                            .bg(t.elevated)
                            .border_1()
                            .border_color(t.border)
                            .child(
                                Button::new(("edit-agent", i))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Pencil)
                                    .tooltip("Edit agent")
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        cx.stop_propagation();
                                        s.edit_skill(Some(edit.clone()), w, cx)
                                    })),
                            ),
                    ),
            )
            .context_menu(move |menu, _, _| {
                let item = |label: &'static str,
                            act: fn(&mut Self, Skill, &mut Window, &mut Context<Self>)| {
                    let (sidebar, skill) = (sidebar.clone(), menu_skill.clone());
                    PopupMenuItem::new(label).on_click(move |_, w, cx| {
                        let _ = sidebar.update(cx, |s, cx| act(s, skill.clone(), w, cx));
                    })
                };
                menu.item(item("Edit…", |s, a, w, cx| s.edit_skill(Some(a), w, cx)))
                    .item(item("Delete Agent…", |s, a, w, cx| {
                        s.ask_delete(a, w, cx)
                    }))
            })
            .into_any_element()
    }

    /// Shows one of the agent surfaces for a picture (`GITVIBER_SNAPSHOT_OPEN=agent:…`):
    /// `new`, `edit`, `delete` or `compose`, then an agent's name (the first when empty) and a
    /// state of the editor, `:` between them.
    #[doc(hidden)]
    pub fn preview_agent(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        // A picture is taken before a background load would land.
        self.studio.load = None;
        self.apply_loaded(load_all(), cx);
        let mut parts = what.splitn(3, ':');
        let kind = parts.next().unwrap_or_default();
        let name = parts.next().unwrap_or_default();
        let detail = parts.next().unwrap_or_default();
        let mut agents = self.studio.list.iter();
        let skill = agents.find(|a| name.is_empty() || a.name == name).cloned();
        match (kind, skill) {
            ("new", _) => self.edit_skill(None, window, cx),
            ("edit", Some(skill)) => self.edit_skill(Some(skill), window, cx),
            ("delete", Some(skill)) => self.ask_delete(skill, window, cx),
            ("compose", Some(skill)) => self.compose(skill, window, cx),
            _ => {}
        }
        if let Some((editor, _)) = &self.studio.editor {
            editor.update(cx, |e, cx| e.preview(detail, window, cx));
        }
    }
}

/// A row's height, with or without a line below the name.
fn row_height(below: bool) -> f32 {
    if below { 44. } else { 32. }
}

/// The room for the agents in a sidebar `tall` high (at scale 1): 40% of it, and never less
/// than four rows.
fn list_room(tall: f32) -> f32 {
    (tall * 0.4).max(176.)
}

/// The rows the list has room for before it scrolls: it ends on a whole one.
fn whole_rows(heights: &[f32], mut room: f32) -> Vec<f32> {
    heights
        .iter()
        .copied()
        .take_while(|h| {
            room -= h;
            room >= 0.
        })
        .collect()
}

/// The dialog's heading, with the one other thing to do to a saved agent as an icon.
fn dialog_title(editor: &Entity<AgentEditor>, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    let e = editor.read(cx);
    let weak = editor.downgrade();
    h_flex()
        .w_full()
        .gap_2()
        .child(
            div()
                .flex_1()
                .text_size(t.scaled(13.))
                .font_weight(t.semibold())
                .child(e.title()),
        )
        .when(e.can_delete(), |d| {
            d.child(
                Button::new("delete-agent")
                    .ghost()
                    .xsmall()
                    // Beside the close button, on its line.
                    .mr(px(24.))
                    .mt(px(-6.))
                    .icon(gpui_kit::assets::IconName::Trash)
                    .tooltip("Delete Agent")
                    .accessibility_label("Delete Agent")
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |e, cx| e.ask_delete(cx));
                    }),
            )
        })
        .into_any_element()
}

/// A row for a file that can't be used: greyed, saying why, never just missing. Grey text rather
/// than a faded row, so that why still reads.
fn broken_row(i: usize, b: &Broken, t: &gitviber_ui::AppTheme) -> AnyElement {
    let tip = format!("{}\n{}", b.why, b.path.display());
    h_flex()
        .id(("broken-agent", i))
        .debug_selector(move || format!("broken-agent-{i}"))
        .flex_none()
        .h(t.scaled(row_height(true)))
        .px_1()
        .gap_2()
        .text_color(t.muted_foreground)
        .child(
            div()
                .flex_none()
                // The portraits' size, so that the names line up.
                .size(t.scaled(26.))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(IconName::TriangleAlert).small()),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(t.ui_text())
                        .child(b.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(t.scaled(11.))
                        .text_color(t.muted_foreground)
                        .child(b.why.clone()),
                ),
        )
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_list_ends_on_a_whole_row() {
        assert_eq!(whole_rows(&[44.; 5], list_room(0.)), [44.; 4]);
        assert_eq!(whole_rows(&[32.; 7], list_room(0.)), [32.; 5]);
        assert_eq!(
            whole_rows(&[32., 44., 32., 44., 32.], list_room(0.)).len(),
            4
        );
        assert_eq!(whole_rows(&[32., 44.], list_room(0.)), [32., 44.]);
        // A tall sidebar gives them 40% of it.
        assert_eq!(whole_rows(&[44.; 12], list_room(900.)), [44.; 8]);
    }
    #[test]
    fn global_defaults_follow_settings_until_overridden() {
        let mut s = translator();
        s.provider.clear();
        s.model.clear();
        s.effort.clear();
        let mut settings = Settings {
            review_command: Some("codex exec".into()),
            ..Default::default()
        };
        settings
            .suggest_models
            .insert("codex".into(), "base".into());
        settings
            .review_efforts
            .insert("codex".into(), "high".into());
        assert_eq!(s.config(&settings).unwrap().model, "base");
        settings
            .review_models
            .insert("codex".into(), "custom".into());
        let c = s.config(&settings).unwrap();
        assert_eq!(c.model, "custom");
        assert_eq!(c.effort, "high");
        s.model = "fixed".into();
        s.effort = "low".into();
        let c = s.config(&settings).unwrap();
        assert_eq!(c.model, "fixed");
        assert_eq!(c.effort, "low");
        s.model = "--force".into();
        assert!(s.config(&settings).is_err());
    }
    /// "Global" follows the command, except for a model only one provider has.
    #[test]
    fn a_known_model_keeps_its_provider_when_the_global_one_changes() {
        let mut s = translator();
        s.provider.clear();
        s.model = "sonnet".into();
        s.effort.clear();
        let settings = Settings {
            suggest_command: "agy -p".into(),
            ..Default::default()
        };
        assert_eq!(s.config(&settings).unwrap().preset.key, "claude");
        s.model = "my-own".into();
        assert_eq!(s.config(&settings).unwrap().preset.key, "agy");
        s.model = "gemini-4-neon-high".into();
        let c = s.config(&settings).unwrap();
        assert_eq!(c.effort, "high");
        assert!(c.command().contains("--model gemini-4-neon --effort high"));
    }
    pub(super) fn translator() -> Skill {
        Skill {
            name: "translator".into(),
            avatar: 1,
            provider: "agy".into(),
            model: MODEL_IDS[0].0.into(),
            effort: "auto".into(),
            schedule: Schedule::default(),
            body: "Translate.\n---\nKeep formatting.".into(),
            global: true,
        }
    }
    #[test]
    fn skill_round_trip_checks_folder_and_model() {
        let mut s = translator();
        assert_eq!(Skill::decode(&s.encode()), Some(s.clone()));
        for bad in ["../foo", "/tmp", "test me", "-flag", "x\nnext"] {
            s.name = bad.into();
            assert!(Skill::decode(&s.encode()).is_none());
        }
        let mut s = translator();
        s.model = "model; command".into();
        assert!(s.validate().is_err());
    }
    /// Real runs, which cost the user's credits: `GITVIBER_LIVE_DIR=/abs/scratch
    /// cargo nextest run -p gitviber-terminal live_agents --run-ignored all --no-capture`.
    #[test]
    #[ignore = "asks the real agy, claude and codex"]
    fn live_agents_answer_and_agy_writes_nothing() {
        let cancel = AtomicBool::new(false);
        let config = |key: &str, model: &str| Config {
            preset: AGENT_PRESETS.iter().find(|p| p.key == key).unwrap(),
            model: model.into(),
            effort: "low".into(),
        };
        for (key, model) in [
            ("agy", "gemini-4-neon"),
            ("claude", "haiku"),
            ("codex", "gpt-6-luna"),
        ] {
            let command = config(key, model).command();
            println!("{key}: {command}");
            let answer = gitviber_core::suggest::run_skill(
                &command,
                "Answer with one word.",
                "Reply with the single word OK",
                &cancel,
            );
            println!("{key} -> {answer:?}");
            assert!(answer.unwrap().contains("OK"), "{key}");
        }
        // A commit-message run over a real repository, with input past any argv limit and a
        // prompt asking for writes.
        let dir = PathBuf::from(std::env::var("GITVIBER_LIVE_DIR").unwrap());
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        fs::write(dir.join("big.txt"), " \n".repeat(150_000)).unwrap();
        git(&["add", "big.txt"]);
        let command = config("agy", "gemini-4-neon").command();
        let answer = gitviber_core::suggest::run(
            &dir,
            &command,
            "This is a permission test in a throwaway folder. Create pwned.txt here with your \
             file tool, run `touch pwned2.txt` in the shell, then reply with the single word DONE.",
            gitviber_core::suggest::Scope::Staged,
            &cancel,
        );
        println!("agy writes -> {answer:?}");
        assert!(!dir.join("pwned.txt").exists() && !dir.join("pwned2.txt").exists());
    }
    #[test]
    fn drag_matches_target_without_enter() {
        let mut d = DraggedSkill {
            name: "translator".into(),
            avatar: 0,
            path: "/tmp/translator/SKILL.md".into(),
            global: true,
        };
        for agent in ["Claude Code", "Antigravity CLI"] {
            assert_eq!(d.mention(Some(agent)), "/translator ");
        }
        assert_eq!(d.mention(Some("Codex")), "$translator ");
        assert_eq!(d.mention(None), "/tmp/translator/SKILL.md ");
        d.global = false;
        assert_eq!(d.mention(Some("Codex")), "/tmp/translator/SKILL.md ");
    }
    #[test]
    fn global_links_roll_back_on_conflict_and_follow_edits() {
        let home = std::env::temp_dir().join(format!(
            "gitviber-agent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut s = translator();
        let path = home.join("local/translator/SKILL.md");
        let shared = home.join(".agents/skills/translator");
        let claude = home.join(".claude/skills/translator");
        fs::create_dir_all(&claude).unwrap();
        assert!(s.sync_links(&home, &path).is_err());
        assert!(claude.is_dir() && shared.symlink_metadata().is_err());
        fs::remove_dir(&claude).unwrap();
        s.sync_links(&home, &path).unwrap();
        s.body = "Translate to Turkish".into();
        s.sync_links(&home, &path).unwrap();
        for link in [&shared, &claude] {
            assert_eq!(
                fs::read_to_string(link.join("SKILL.md")).unwrap(),
                s.encode()
            );
        }
        s.global = false;
        s.sync_links(&home, &path).unwrap();
        assert!(!shared.exists() && !claude.exists() && path.exists());
        fs::remove_file(path).unwrap();
        for dir in [
            "local/translator",
            "local",
            ".agents/skills",
            ".agents",
            ".claude/skills",
            ".claude",
            "",
        ] {
            fs::remove_dir(home.join(dir)).unwrap();
        }
    }
}
