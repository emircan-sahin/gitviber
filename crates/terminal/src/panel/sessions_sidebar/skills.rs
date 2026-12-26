use super::*;
use gitviber_ui::{
    settings::{AGENT_PRESETS, command_line},
    store,
};
use gpui_kit::component::input::{Textarea, TextareaState};
use std::{fs, path::PathBuf};

const MODELS: &[(&str, &str, &str)] = &[
    ("Neon Medium", "gemini-4-neon-medium", "agy"),
    ("Neon High", "gemini-4-neon-high", "agy"),
    ("Sonnet", "sonnet", "claude"),
    ("Opus", "opus", "claude"),
    ("GPT-6 Luna", "gpt-6-luna", "codex"),
];

fn provider(key: &str) -> &'static gitviber_ui::settings::AgentPreset {
    AGENT_PRESETS
        .iter()
        .find(|p| p.key == key)
        .expect("supported skill provider")
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Skill {
    name: String,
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
        if self.avatar >= avatars::ALL.len() || !MODELS.iter().any(|m| m.1 == self.model) {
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
        let mut s: Self =
            serde_json::from_str(header.lines().find_map(|l| l.strip_prefix("metadata: "))?)
                .ok()?;
        s.body = body.into();
        s.validate().ok()?;
        Some(s)
    }
    fn save(&self, original: Option<&Skill>) -> Result<(), String> {
        self.validate()?;
        let path = self.path();
        if let Some(old) = original {
            if fs::read_to_string(&path)
                .ok()
                .as_deref()
                .and_then(Self::decode)
                .as_ref()
                != Some(old)
            {
                return Err("Agent changed on disk. Reopen the editor.".into());
            }
        } else if path.exists() {
            return Err("That agent already exists.".into());
        }
        if !self.global && !original.is_some_and(|s| s.global) {
            return store::write_atomic(&path, &self.encode()).map_err(|e| e.to_string());
        }
        let home = std::env::home_dir().ok_or("No home directory")?;
        self.sync_links(&home, &path).map_err(|e| e.to_string())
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
    fn choice(&self) -> usize {
        MODELS.iter().position(|m| m.1 == self.model).unwrap_or(0)
    }
    fn launch(&self, window: &mut Window, cx: &mut App) {
        let Some(panel) = super::super::window_panel(window, cx, true) else {
            return;
        };
        let preset = provider(MODELS[self.choice()].2);
        let prompt = format!(
            "Read the skill at {} and follow its instructions for this session. Introduce yourself briefly and ask for my task.",
            self.path().display()
        );
        if prompt.chars().any(char::is_control) {
            return;
        }
        let flag = if preset.key == "agy" { " -i" } else { "" };
        let line = format!(
            "{} {} {}{} {}\r",
            preset.key,
            preset.model_flag,
            self.model,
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

struct Editor {
    global: bool,
    original: Option<Skill>,
    name: Entity<InputState>,
    body: Entity<TextareaState>,
    avatar: usize,
    model: usize,
    busy: Option<Task<()>>,
    error: Option<String>,
}
#[derive(Default)]
pub(super) struct Studio {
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
                        if let Ok(raw) = fs::read_to_string(&path)
                            && let Some(skill) = Skill::decode(&raw)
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
        self.studio.editor = Some(Editor {
            global: skill.is_some_and(|s| s.global),
            name,
            body,
            avatar: skill.map_or(self.studio.list.len() % avatars::ALL.len(), |s| s.avatar),
            model: skill.map_or(0, Skill::choice),
            original,
            busy: None,
            error: None,
        });
        cx.notify();
    }
    fn submit_skill(&mut self, draft: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.studio.editor.as_mut() else {
            return;
        };
        if e.busy.is_some() {
            return;
        }
        let (_, model, key) = MODELS[e.model];
        let skill = Skill {
            global: e.global,
            name: e.name.read(cx).value().trim().to_ascii_lowercase(),
            model: model.into(),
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
        let preset = provider(key);
        // Neon already specifies its reasoning level in the model id.
        let mut efforts = std::collections::BTreeMap::new();
        if key == "agy" {
            efforts.insert(key.into(), String::new());
        }
        let command = command_line(
            preset.command,
            &[(preset.key.into(), model.into())].into(),
            &efforts,
            false,
            true,
        );
        let weak = cx.weak_entity();
        e.busy = Some(window.spawn(cx, async move |cx| {
            let result = cx
                .background_spawn(async move {
                    if draft {
                        gitviber_core::suggest::draft_skill(&command, &skill.body).map(Some)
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
                    match result {
                        Ok(Some(text)) => e.body.update(cx, |b, cx| b.set_value(text, window, cx)),
                        Ok(None) => {
                            s.studio.editor = None;
                            s.studio.collapsed = false;
                            s.load_skills(cx)
                        }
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
                                                        .child(if a.global {
                                                            format!(
                                                                "{} · Global",
                                                                MODELS[a.choice()].0
                                                            )
                                                        } else {
                                                            MODELS[a.choice()].0.to_string()
                                                        }),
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
                                                "Click to start · Drag to a terminal",
                                            )
                                            .build(w, cx)
                                        })
                                        .on_click(move |_, w, cx| run.launch(w, cx)),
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
        let e = self.studio.editor.as_ref()?;
        let t = cx.app_theme().clone();
        let busy = e.busy.is_some();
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
                                .label("Cancel")
                                .disabled(busy)
                                .on_click(cx.listener(|s, _, _, cx| {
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
                .child(label("Model"))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .children(MODELS.iter().enumerate().map(|(i, m)| {
                            div()
                                .id(("agent-model", i))
                                .pressable(cx)
                                .px_2()
                                .py_1()
                                .rounded(px(6.))
                                .text_size(px(11.5))
                                .bg(if e.model == i {
                                    t.primary.opacity(0.16)
                                } else {
                                    t.hover
                                })
                                .text_color(if e.model == i {
                                    t.primary
                                } else {
                                    t.foreground
                                })
                                .child(m.0)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if !busy && let Some(e) = &mut s.studio.editor {
                                        e.model = i;
                                        cx.notify()
                                    }
                                }))
                        })),
                )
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
                        .on_click(cx.listener(|s, _, w, cx| s.submit_skill(true, w, cx))),
                )
                .when_some(e.error.clone(), |d, err| {
                    d.child(div().text_size(px(12.)).child(err))
                })
                .child(
                    Button::new("save-agent")
                        .primary()
                        .small()
                        .label("Save agent")
                        .disabled(busy)
                        .on_click(cx.listener(|s, _, w, cx| s.submit_skill(false, w, cx))),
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
            s.edit_skill(None, w, cx);
            s.submit_skill(false, w, cx);
            assert!(s.studio.editor.as_ref().unwrap().error.is_some());
            s.edit_skill(Some(translator()), w, cx);
            let e = s.studio.editor.as_ref().unwrap();
            assert_eq!(e.body.read(cx).value().to_string(), translator().body);
            assert!(e.global);
            assert_eq!(provider(MODELS[e.model].2).key, "agy");
        });
        cx.update(|w, cx| w.draw(cx).clear(cx));
        cx.update(|w, _| w.remove_window());
        cx.run_until_parked();
    }
    fn translator() -> Skill {
        Skill {
            name: "translator".into(),
            avatar: 1,
            model: MODELS[0].1.into(),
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
