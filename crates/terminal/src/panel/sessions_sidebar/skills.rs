use super::*;
use gitviber_ui::{
    settings::{AGENT_PRESETS, command_line, split_level},
    store,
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

pub(in crate::panel) mod runs;
mod storage;
use gitviber_ui::{Settings, settings::AgentPreset};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use runs::Composer;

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
    fn label(&self) -> String {
        [self.preset.label, self.model.as_str(), self.effort.as_str()]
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
        if self.avatar >= avatars::ALL.len()
            || !safe_id(&self.model)
            || !safe_id(&self.effort)
            || !matches!(self.schedule.minutes, 0 | 15 | 60 | 360 | 1440)
            || (!self.provider.is_empty() && !AGENT_PRESETS.iter().any(|p| p.key == self.provider))
        {
            return Err("Select a model and portrait.".into());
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
    fn decode(text: &str) -> Option<Self> {
        let (header, body) = text.split_once("\n---\n")?;
        let metadata: serde_json::Value =
            serde_json::from_str(header.lines().find_map(|l| l.strip_prefix("metadata: "))?)
                .ok()?;
        // Only the first format omitted provider. An explicit empty value follows global settings.
        let legacy = metadata.get("provider").is_none();
        let mut s: Self = serde_json::from_value(metadata).ok()?;
        if legacy && !s.model.is_empty() {
            s.provider = MODEL_IDS.iter().find(|m| m.0 == s.model)?.1.into();
            if s.provider == "agy" {
                s.effort = "auto".into()
            }
        }
        s.body = body.into();
        s.validate().ok()?;
        Some(s)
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
        let p = if self.provider.is_empty() {
            AgentPreset::of(s.review_command.as_deref().unwrap_or(&s.suggest_command))
        } else {
            AGENT_PRESETS.iter().find(|p| p.key == self.provider)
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
        let Ok(config) = self.config(Settings::get(cx)) else {
            return;
        };
        let Some(panel) = super::super::window_panel(window, cx, true) else {
            return;
        };
        let preset = config.preset;
        let prompt = format!(
            "Read the skill at {} and follow its instructions for this session. Introduce yourself briefly and ask for my task.",
            self.path().display()
        );
        if prompt.chars().any(char::is_control) {
            return;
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

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Save,
    Draft,
    Test,
}
fn picker(
    id: &'static str,
    value: &str,
    items: Vec<(String, String)>,
    busy: bool,
    cx: &mut Context<SessionsSidebar>,
) -> impl IntoElement {
    use gpui_kit::component::Disableable as _;
    let weak = cx.weak_entity();
    let selected = value.to_owned();
    let label = items.iter().find(|m| m.0 == value).map_or_else(
        || {
            if value.is_empty() {
                "Choose…".into()
            } else {
                value.into()
            }
        },
        |m| m.1.clone(),
    );
    Button::new(id)
        .small()
        .disabled(busy)
        .label(label)
        .icon(IconName::ChevronDown)
        .dropdown_menu(move |mut menu, _, _| {
            for (value, label) in &items {
                let weak = weak.clone();
                let value = value.clone();
                menu = menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(value == selected)
                        .on_click(move |_, w, cx| {
                            let _ = weak.update(cx, |s, cx| {
                                if let Some(e) = s.studio.editor.as_mut() {
                                    match id {
                                        "provider" => {
                                            e.provider = value.clone();
                                            e.effort.clear();
                                            e.model.update(cx, |m, cx| m.set_value("", w, cx));
                                        }
                                        "model" => e
                                            .model
                                            .update(cx, |m, cx| m.set_value(value.clone(), w, cx)),
                                        "effort" => e.effort = value.clone(),
                                        _ => e.minutes = value.parse().unwrap_or_default(),
                                    }
                                    e.test = None;
                                    cx.notify()
                                }
                            });
                        }),
                );
            }
            menu
        })
}
struct Editor {
    global: bool,
    original: Option<Skill>,
    name: Entity<InputState>,
    body: Entity<TextareaState>,
    avatar: usize,
    provider: String,
    model: Entity<InputState>,
    effort: String,
    minutes: u32,
    task: Entity<TextareaState>,
    test: Option<String>,
    _changes: Vec<Subscription>,
    busy: Option<Task<()>>,
    cancel: Option<Arc<AtomicBool>>,
    error: Option<String>,
}
#[derive(Default)]
pub(super) struct SkillsChanged;
impl gpui::Global for SkillsChanged {}

#[derive(Default)]
pub(super) struct Studio {
    composer: Option<Composer>,
    drafts: std::collections::VecDeque<(String, String)>,
    list: Vec<Skill>,
    editor: Option<Editor>,
    load: Option<Task<()>>,
    collapsed: bool,
}
impl SessionsSidebar {
    pub(super) fn load_skills(&mut self, cx: &mut Context<Self>) {
        self.studio.load = Some(cx.spawn(async move |this, cx| {
            let list = cx
                .background_spawn(async move {
                    let mut list = Vec::new();
                    for entry in fs::read_dir(store::config_dir().join("agents"))
                        .into_iter()
                        .flatten()
                        .flatten()
                    {
                        let path = entry.path().join("SKILL.md");
                        if let Some(skill) = Skill::load(&path)
                            && skill.path() == path
                        {
                            list.push(skill)
                        }
                    }
                    list.sort_by(|a, b| a.name.cmp(&b.name));
                    list
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if let Some(c) = &mut s.studio.composer {
                    if let Some(current) = list.iter().find(|a| a.name == c.skill.name) {
                        c.skill = current.clone();
                    } else {
                        s.studio.composer = None;
                    }
                }
                s.studio
                    .drafts
                    .retain(|(name, _)| list.iter().any(|a| a.name == *name));
                s.studio.list = list;
                cx.notify()
            });
        }));
    }
    fn edit_skill(&mut self, original: Option<Skill>, window: &mut Window, cx: &mut Context<Self>) {
        let skill = original.as_ref();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("translator")
                .default_value(skill.map(|s| s.name.clone()).unwrap_or_default())
        });
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(10)
                .placeholder("Describe the role, tasks and output…")
                .default_value(skill.map(|s| s.body.clone()).unwrap_or_default())
        });
        let model = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Use global model")
                .default_value(skill.map(|s| s.model.clone()).unwrap_or_default())
        });
        let task = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("Task to repeat…")
                .default_value(skill.map(|s| s.schedule.task.clone()).unwrap_or_default())
        });
        let changes = vec![
            cx.subscribe(&model, |s, _, event: &InputEvent, cx| {
                s.clear_test(event, cx)
            }),
            cx.subscribe(&body, |s, _, event: &InputEvent, cx| {
                s.clear_test(event, cx)
            }),
            cx.subscribe(&task, |s, _, event: &InputEvent, cx| {
                s.clear_test(event, cx)
            }),
        ];
        self.studio.editor = Some(Editor {
            _changes: changes,
            global: skill.is_some_and(|s| s.global),
            name,
            body,
            avatar: skill.map_or(self.studio.list.len() % avatars::ALL.len(), |s| s.avatar),
            provider: skill.map(|s| s.provider.clone()).unwrap_or_default(),
            model,
            effort: skill.map(|s| s.effort.clone()).unwrap_or_default(),
            minutes: skill.map_or(0, |s| s.schedule.minutes),
            task,
            test: None,
            original,
            busy: None,
            cancel: None,
            error: None,
        });
        cx.notify();
    }
    fn clear_test(&mut self, event: &InputEvent, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::Change)
            && let Some(editor) = &mut self.studio.editor
        {
            editor.test = None;
            editor.error = None;
            cx.notify();
        }
    }
    fn submit_skill(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.studio.editor.as_mut() else {
            return;
        };
        if e.busy.is_some() {
            return;
        }
        let task = if e.minutes == 0 {
            String::new()
        } else {
            e.task.read(cx).value().trim().to_owned()
        };
        let old = e.original.as_ref().map(|s| &s.schedule);
        let start = old
            .filter(|s| s.start > 0 && s.minutes == e.minutes && s.task == task)
            .map_or_else(|| now_secs() as u64, |s| s.start);
        if action != Action::Draft && e.minutes > 0 && task.is_empty() {
            e.error = Some("Add a task before enabling a schedule.".into());
            cx.notify();
            return;
        }

        let skill = Skill {
            global: e.global,
            name: e.name.read(cx).value().trim().to_ascii_lowercase(),
            provider: e.provider.clone(),
            model: e.model.read(cx).value().trim().into(),
            effort: e.effort.clone(),
            schedule: Schedule {
                minutes: e.minutes,
                task,
                start,
            },
            avatar: e.avatar,
            body: e.body.read(cx).value().to_string(),
        };
        if let Err(err) = skill.validate() {
            e.error = Some(err);
            cx.notify();
            return;
        }
        e.error = None;
        let original = e.original.clone();
        let command = match skill.config(Settings::get(cx)) {
            Err(_) if action == Action::Save && e.minutes == 0 => String::new(),
            Ok(c) => c.command(),
            Err(err) => {
                e.error = Some(err);
                cx.notify();
                return;
            }
        };
        e.test = None;
        let weak = cx.weak_entity();
        let cancel = Arc::new(AtomicBool::new(false));
        e.cancel = (action != Action::Save).then(|| cancel.clone());
        e.busy = Some(window.spawn(cx, async move |cx| {
            let result = cx
                .background_spawn(async move {
                    if action == Action::Test {
                        let task = if skill.schedule.task.is_empty() {
                            "Reply briefly to confirm you received the request."
                        } else {
                            &skill.schedule.task
                        };
                        gitviber_core::suggest::run_skill(&command, &skill.body, task, &cancel)
                            .map(Some)
                    } else if action == Action::Draft {
                        gitviber_core::suggest::draft_skill(&command, &skill.body, &cancel)
                            .map(Some)
                    } else {
                        skill.save(original.as_ref()).map(|_| None)
                    }
                })
                .await;
            let _ = cx.update(|window, cx| {
                weak.update(cx, |s, cx| {
                    let Some(e) = s.studio.editor.as_mut() else {
                        return;
                    };
                    e.busy = None;
                    e.cancel = None;
                    match result {
                        Ok(Some(text)) if action == Action::Test => e.test = Some(text),
                        Ok(Some(text)) => e.body.update(cx, |b, cx| b.set_value(text, window, cx)),
                        Ok(None) => {
                            s.studio.editor = None;
                            s.studio.collapsed = false;
                            gpui::BorrowAppContext::update_global::<SkillsChanged, _>(
                                cx,
                                |_, _| {},
                            );
                        }
                        Err(err) if err == gitviber_core::suggest::CANCELLED => {}
                        Err(err) => e.error = Some(err),
                    }
                    cx.notify()
                })
            });
        }));
        cx.notify()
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
                            .text_size(px(12.))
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
            if self.studio.list.is_empty() {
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
                                .text_size(px(13.))
                                .font_weight(t.medium())
                                .child("Create an agent")
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.muted_foreground)
                                        .child("Choose a role and model"),
                                ),
                        )
                        .on_click(cx.listener(|s, _, w, cx| s.edit_skill(None, w, cx))),
                );
            } else {
                section = section.child(
                    v_flex()
                        .id("agent-list")
                        .max_h(px(176.))
                        .overflow_y_scroll()
                        .children(self.studio.list.iter().enumerate().map(|(i, a)| {
                            let group: SharedString = format!("skill-row-{i}").into();
                            let run = a.clone();
                            let edit = a.clone();
                            h_flex()
                                .flex_none()
                                .group(group.clone())
                                .h(t.scaled(44.))
                                .px_1()
                                .rounded(px(5.))
                                .hover(|s| s.bg(t.hover))
                                .child(
                                    h_flex()
                                        .id(("launch-agent", i))
                                        .pressable(cx)
                                        .flex_1()
                                        .min_w_0()
                                        .gap_2()
                                        .child(
                                            img(SharedString::new_static(avatars::path(a.avatar)))
                                                .size(t.scaled(30.))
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
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(11.))
                                                        .text_color(t.muted_foreground)
                                                        .child(Self::subtitle(a, cx)),
                                                ),
                                        )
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
                                        .tooltip(|w, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
                                                "Write a task · Drag to a terminal",
                                            )
                                            .build(w, cx)
                                        })
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.compose(run.clone(), w, cx)
                                        })),
                                )
                                .child(
                                    div().invisible().group_hover(group, |s| s.visible()).child(
                                        Button::new(("edit-agent", i))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Pencil)
                                            .tooltip("Edit agent")
                                            .on_click(cx.listener(move |s, _, w, cx| {
                                                s.edit_skill(Some(edit.clone()), w, cx)
                                            })),
                                    ),
                                )
                        })),
                );
            }
        }
        section.into_any_element()
    }
    pub(super) fn editor_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use gpui_kit::component::Disableable as _;
        let Some(e) = self.studio.editor.as_ref() else {
            return self.compose_view(cx);
        };
        let t = cx.app_theme().clone();
        let busy = e.busy.is_some();
        let settings = Settings::get(cx);
        let default = AgentPreset::of(
            settings
                .review_command
                .as_deref()
                .unwrap_or(&settings.suggest_command),
        );
        let p = if e.provider.is_empty() {
            default
        } else {
            AGENT_PRESETS.iter().find(|p| p.key == e.provider)
        };
        let mut providers = vec![(
            String::new(),
            format!("Global · {}", default.map_or("Custom", |p| p.label)),
        )];
        providers.extend(AGENT_PRESETS.iter().map(|p| (p.key.into(), p.label.into())));
        let mut models = vec![];
        let mut efforts = vec![];
        if let Some(p) = p {
            let id = settings
                .review_models
                .get(p.key)
                .cloned()
                .unwrap_or_else(|| p.model_in(&settings.suggest_models));
            models.push((String::new(), format!("Global · {id}")));
            for m in [p.model, id.as_str()]
                .into_iter()
                .chain(MODEL_IDS.iter().filter(|m| m.1 == p.key).map(|m| m.0))
            {
                if !m.is_empty() && !models.iter().any(|(k, _)| k == m) {
                    models.push((m.into(), m.into()));
                }
            }
            let level = settings
                .review_efforts
                .get(p.key)
                .cloned()
                .unwrap_or_else(|| p.effort_in(&settings.suggest_efforts));
            efforts.push((String::new(), format!("Global · {level}")));
            efforts.push(("auto".into(), "CLI default".into()));
            if let Some((_, levels, _)) = p.effort {
                efforts.extend(levels.iter().map(|v| ((*v).into(), (*v).into())))
            }
        }
        let periods = [
            ("0", "Off"),
            ("15", "Every 15 minutes"),
            ("60", "Hourly"),
            ("360", "Every 6 hours"),
            ("1440", "Every 24 hours"),
        ]
        .into_iter()
        .map(|(v, l)| (v.into(), l.into()))
        .collect();

        let label = |name: &'static str| {
            div()
                .text_size(px(12.))
                .text_color(t.muted_foreground)
                .child(name)
        };
        Some(
            v_flex()
                .id("skill-editor")
                .size_full()
                .overflow_y_scroll()
                .p_3()
                .gap_2()
                .child(
                    h_flex()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(t.semibold())
                                .child(if e.original.is_some() {
                                    "Edit agent"
                                } else {
                                    "New agent"
                                }),
                        )
                        .child(
                            Button::new("cancel-agent")
                                .ghost()
                                .small()
                                .label(if e.cancel.is_some() { "Stop" } else { "Cancel" })
                                .disabled(busy && e.cancel.is_none())
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(cancel) =
                                        s.studio.editor.as_ref().and_then(|e| e.cancel.as_ref())
                                    {
                                        cancel.store(true, Ordering::Relaxed);
                                        return;
                                    }
                                    s.studio.editor = None;
                                    cx.notify()
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .children((0..avatars::ALL.len()).map(|i| {
                            div()
                                .id(("portrait", i))
                                .pressable(cx)
                                .p_0p5()
                                .rounded_full()
                                .border_2()
                                .border_color(if i == e.avatar {
                                    t.primary
                                } else {
                                    t.primary.opacity(0.)
                                })
                                .hover(|s| s.bg(t.hover))
                                .child(
                                    img(SharedString::new_static(avatars::path(i))).size(px(26.)),
                                )
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if !busy && let Some(e) = &mut s.studio.editor {
                                        e.avatar = i;
                                        cx.notify()
                                    }
                                }))
                        })),
                )
                .child(label("Name"))
                .child(
                    Input::new(&e.name)
                        .small()
                        .disabled(busy || e.original.is_some()),
                )
                .child(label("Provider"))
                .child(picker("provider", &e.provider, providers, busy, cx))
                .child(label("Model"))
                .child(picker("model", &e.model.read(cx).value(), models, busy, cx))
                .child(Input::new(&e.model).small().disabled(busy))
                .child(label("Effort"))
                .child(picker("effort", &e.effort, efforts, busy, cx))
                .child(
                    Button::new("skill-scope")
                        .small()
                        .disabled(busy)
                        .label(if e.global {
                            "Global skill · On"
                        } else {
                            "Global skill · Off"
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(e) = &mut s.studio.editor {
                                e.global = !e.global;
                                cx.notify()
                            }
                        })),
                )
                .child(label(if e.global {
                    "Claude & Antigravity /name · Codex $name"
                } else {
                    "GitViber only · Drag to insert file path"
                }))
                .child(label("Instructions"))
                .child(Textarea::new(&e.body).small().h(px(200.)).disabled(busy))
                .child(
                    Button::new("draft-agent")
                        .small()
                        .label(if busy {
                            "Working…"
                        } else {
                            "Rewrite with model"
                        })
                        .disabled(busy)
                        .on_click(cx.listener(|s, _, w, cx| s.submit_skill(Action::Draft, w, cx))),
                )
                .child(label("Schedule · while GitViber is open"))
                .child(picker(
                    "schedule",
                    &e.minutes.to_string(),
                    periods,
                    busy,
                    cx,
                ))
                .when(e.minutes > 0, |d| {
                    d.child(Textarea::new(&e.task).small().h(px(76.)).disabled(busy))
                })
                .child(
                    Button::new("test-agent")
                        .small()
                        .disabled(busy)
                        .label("Test it")
                        .on_click(cx.listener(|s, _, w, cx| s.submit_skill(Action::Test, w, cx))),
                )
                .child(label(if e.minutes > 0 {
                    "Runs the scheduled task once. Uses model credits."
                } else {
                    "Checks model access with a live request. Uses model credits."
                }))
                .when_some(e.test.clone(), |d, answer| {
                    d.child(div().text_color(t.added).child("Model responded"))
                        .child(div().text_size(px(12.)).child(answer))
                })
                .when_some(e.error.clone(), |d, err| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.destructive)
                            .child(err),
                    )
                })
                .child(
                    Button::new("save-agent")
                        .primary()
                        .small()
                        .label("Save agent")
                        .disabled(busy)
                        .on_click(cx.listener(|s, _, w, cx| s.submit_skill(Action::Save, w, cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn editor_opens_with_saved_role_and_rejects_empty_input(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let (sidebar, cx) = cx.add_window_view(SessionsSidebar::new);
        sidebar.update_in(cx, |s, w, cx| {
            s.compose(translator(), w, cx);
            assert!(s.studio.composer.is_some());
            s.edit_skill(None, w, cx);
            s.submit_skill(Action::Save, w, cx);
            assert!(s.studio.editor.as_ref().unwrap().error.is_some());
            s.edit_skill(Some(translator()), w, cx);
            let e = s.studio.editor.as_ref().unwrap();
            assert_eq!(e.body.read(cx).value().to_string(), translator().body);
            assert!(e.global);
            assert_eq!(e.provider, "agy");
        });
        cx.update(|w, cx| w.draw(cx).clear(cx));
        cx.update(|w, _| w.remove_window());
        cx.run_until_parked();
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
