use super::*;

use super::storage::{Claim, Kept, Timing, keep_result};
use gitviber_ui::widgets::{clock_time, relative_time};
use gpui::{Focusable as _, MouseButton, NavigationDirection};
use gpui_kit::base::text::{TextView, TextViewStyle};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::input::Enter;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use std::sync::atomic::AtomicU64;
use std::time::Duration;

pub(super) struct Composer {
    pub(super) skill: Skill,
    pub(super) input: Entity<TextareaState>,
    /// Where the focus was, to go back to.
    from: Option<gpui::FocusHandle>,
    _changes: Subscription,
}

#[derive(Default)]
pub(in crate::panel) struct Job {
    pub(in crate::panel) avatar: usize,
    slot: Option<(u64, u64)>,
    worker: Option<RunningTask>,
    cancel: Arc<AtomicBool>,
    result: Option<Result<String, String>>,
    unread: bool,
    ended: f64,
    scheduled: bool,
    /// What's kept on disk is behind.
    dirty: bool,
}

struct RunningTask {
    _task: Task<()>,
    scheduled: bool,
    started: f64,
}

#[derive(Default)]
pub(in crate::panel) struct Jobs(HashMap<String, Job>);
impl gpui::Global for Jobs {}

impl Jobs {
    pub(in crate::panel) fn iter(&self) -> impl Iterator<Item = (&String, &Job)> {
        self.0
            .iter()
            .filter(|(_, j)| j.worker.is_some() || j.result.is_some())
    }

    pub(in crate::panel) fn get(&self, name: &str) -> Option<&Job> {
        self.0.get(name)
    }

    pub(in crate::panel) fn mark_viewed(&mut self, name: &str) {
        if let Some(j) = self.0.get_mut(name)
            && j.worker.is_none()
            && j.unread
        {
            j.unread = false;
            j.dirty = true;
        }
    }

    /// An answer kept from an earlier launch, unless this one has its own.
    pub(super) fn restore(&mut self, name: String, avatar: usize, kept: Kept) {
        let job = self.0.entry(name).or_default();
        if job.worker.is_none() && job.result.is_none() {
            job.avatar = avatar;
            job.ended = kept.ended;
            job.scheduled = kept.scheduled;
            job.unread = kept.unread;
            job.result = Some(if kept.ok {
                Ok(kept.text)
            } else {
                Err(kept.text)
            });
        }
    }

    /// Stops the skill's task and forgets it.
    pub(super) fn forget(&mut self, name: &str) {
        if let Some(job) = self.0.remove(name) {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Writes the answers that changed, off the UI thread.
fn keep(cx: &mut App) {
    if !cx.global::<Jobs>().0.values().any(|j| j.dirty) {
        return;
    }
    let changed: Vec<(String, Kept)> = cx
        .global_mut::<Jobs>()
        .0
        .iter_mut()
        .filter(|(_, j)| j.dirty)
        .filter_map(|(name, j)| {
            j.dirty = false;
            let (ok, text) = match j.result.as_ref()? {
                Ok(text) => (true, text.clone()),
                Err(text) => (false, text.clone()),
            };
            Some((
                name.clone(),
                Kept {
                    ok,
                    text,
                    ended: j.ended,
                    scheduled: j.scheduled,
                    unread: j.unread,
                },
            ))
        })
        .collect();
    static TURN: AtomicU64 = AtomicU64::new(0);
    let turn = TURN.fetch_add(1, Ordering::Relaxed);
    cx.background_spawn(async move {
        for (name, kept) in changed {
            if let Err(e) = keep_result(&name, turn, kept) {
                eprintln!("gitviber: couldn't keep {name}'s answer: {e}");
            }
        }
    })
    .detach();
}

/// How often a schedule of `minutes` runs, in words.
pub(super) fn every(minutes: u32) -> &'static str {
    match minutes {
        15 => "Every 15 minutes",
        60 => "Hourly",
        360 => "Every 6 hours",
        1440 => "Every 24 hours",
        _ => "Off",
    }
}

/// How long a task has been running: "0:42", "1:02:07".
fn elapsed(seconds: f64) -> String {
    let s = seconds.max(0.) as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Tone {
    Muted,
    New,
    Failed,
}

/// What an agent's row says beside or under its name.
#[derive(Debug, PartialEq)]
pub(super) struct Fact {
    pub text: String,
    pub tone: Tone,
    /// Under the name rather than at the row's end.
    pub below: bool,
}

/// What a row says of a schedule: a missed run, the last one and the next. None without one.
pub(super) fn schedule_line(schedule: &Schedule, timing: Timing, now: i64) -> Option<String> {
    if timing.paused {
        return Some("Schedule paused · file changed".into());
    }
    if !schedule.on() {
        return None;
    }
    let at = |t: u64| clock_time(t as i64, now);
    let next = at(schedule.next(now as u64));
    Some(
        if let Some(due) = schedule.overdue(timing.last, now as u64) {
            format!("Missed {} · runs shortly", at(due))
        } else if timing.missed > 0 {
            format!("Missed {} · next {next}", at(timing.missed))
        } else if timing.ran > 0 {
            format!(
                "Ran {} · next {next}",
                relative_time(timing.ran as i64, now)
            )
        } else {
            format!("Next {next}")
        },
    )
}

/// As `schedule_line`, in full, for the composer and the editor.
pub(super) fn schedule_story(schedule: &Schedule, timing: Timing, now: i64) -> Option<String> {
    if timing.paused {
        return Some(
            "Schedule paused: the file changed outside GitViber. Open the agent, set the schedule \
             again and save."
                .into(),
        );
    }
    if !schedule.on() {
        return None;
    }
    let at = |t: u64| clock_time(t as i64, now);
    let mut story = vec![every(schedule.minutes).to_string()];
    story.push(if timing.ran > 0 {
        format!(
            "Last ran {} ({})",
            at(timing.ran),
            relative_time(timing.ran as i64, now)
        )
    } else {
        "Hasn't run yet".into()
    });
    if let Some(due) = schedule.overdue(timing.last, now as u64) {
        story.push(format!("Missed {}: runs shortly", at(due)));
    } else {
        if timing.missed > 0 {
            story.push(format!(
                "Missed the {} run, made up since",
                at(timing.missed)
            ));
        }
        story.push(format!("Next {}", at(schedule.next(now as u64))));
    }
    Some(format!(
        "{}. Runs while GitViber is open.",
        story.join(". ")
    ))
}

impl Job {
    pub(in crate::panel) fn is_scheduled(&self) -> bool {
        self.worker
            .as_ref()
            .map_or(self.scheduled, |run| run.scheduled)
    }

    pub(in crate::panel) fn since(&self) -> f64 {
        self.worker.as_ref().map_or(self.ended, |run| run.started)
    }

    pub(in crate::panel) fn active_cancel(&self) -> Option<&Arc<AtomicBool>> {
        self.worker.as_ref().map(|_| &self.cancel)
    }

    pub(in crate::panel) fn answer(&self) -> Option<&Result<String, String>> {
        self.result.as_ref().filter(|_| self.worker.is_none())
    }

    pub(in crate::panel) fn unread(&self) -> bool {
        self.worker.is_none() && self.unread
    }

    pub(in crate::panel) fn status(&self) -> String {
        if self.worker.is_some() {
            return if self.cancel.load(Ordering::Relaxed) {
                "Stopping…"
            } else {
                "Working…"
            }
            .into();
        }
        let status = match (&self.result, self.unread) {
            (Some(Err(_)), true) => "Failed · Unread",
            (Some(Err(_)), false) => "Failed · Viewed",
            (Some(Ok(_)), true) => "Finished · Unread",
            (Some(Ok(_)), false) => "Finished · Viewed",
            _ => return String::new(),
        };
        format!("{status} · {}", format_age(now_secs(), self.ended))
    }
}

/// What a task's background run came to.
enum Outcome {
    Answer(Result<String, String>),
    /// The period was run already, or isn't to run as saved.
    Not,
}

fn run(skill: &Skill, task: String, slot: Option<(u64, u64)>, cx: &mut App) {
    if task.trim().is_empty() {
        return;
    }
    let command = skill.config(Settings::get(cx)).map(|c| c.command());
    let name = skill.name.clone();
    let job = cx.global_mut::<Jobs>().0.entry(name.clone()).or_default();
    if job.worker.is_some() || (slot.is_some() && slot == job.slot) {
        return;
    }
    if slot.is_some() {
        job.slot = slot
    }
    job.avatar = skill.avatar;
    job.cancel = Arc::new(AtomicBool::new(false));
    let cancel = job.cancel.clone();
    let snapshot = skill.clone();
    let worker = cx.spawn(async move |cx| {
        let outcome = cx
            .background_spawn(async move {
                if let Some(slot) = slot {
                    match snapshot.claim(slot, now_secs() as u64) {
                        Ok(Claim::Run) => {}
                        Ok(Claim::Taken | Claim::Changed) => return Outcome::Not,
                        Err(e) => {
                            return Outcome::Answer(Err(format!(
                                "Cannot start scheduled task: {e}"
                            )));
                        }
                    }
                }
                Outcome::Answer(command.and_then(|cmd| {
                    gitviber_core::suggest::run_skill(&cmd, &snapshot.body, &task, &cancel)
                }))
            })
            .await;
        cx.update(|cx| {
            if let Some(j) = cx.global_mut::<Jobs>().0.get_mut(&name) {
                j.worker = None;
                if let Outcome::Answer(result) = outcome
                    && result.as_ref().err().map(String::as_str)
                        != Some(gitviber_core::suggest::CANCELLED)
                {
                    j.ended = now_secs();
                    j.scheduled = slot.is_some();
                    j.unread = true;
                    j.dirty = true;
                    let how = if result.is_ok() { "finished" } else { "failed" };
                    j.result = Some(result);
                    // Not the answer: it may show on a locked screen.
                    gitviber_ui::notify_if_away(
                        |s| s.notify_agent_done,
                        format!("{name} {how}"),
                        "Its answer is in Agent Inbox.".into(),
                        None,
                        cx,
                    );
                }
            }
            // The list reads when it ran, was missed or stopped matching.
            if slot.is_some() {
                gpui::BorrowAppContext::update_global::<SkillsChanged, _>(cx, |_, _| {});
            }
        });
    });
    cx.global_mut::<Jobs>()
        .0
        .get_mut(&skill.name)
        .unwrap()
        .worker = Some(RunningTask {
        _task: worker,
        scheduled: slot.is_some(),
        started: now_secs(),
    });
    tick(skill.name.clone(), cx);
}

/// Redraws the elapsed time once a second, for as long as the task runs.
fn tick(name: String, cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let running = cx.update(|cx| {
                let running = cx.global::<Jobs>().0.get(&name);
                let running = running.is_some_and(|j| j.worker.is_some());
                if running {
                    cx.global_mut::<Jobs>();
                }
                running
            });
            if !running {
                break;
            }
        }
    })
    .detach();
}

impl SessionsSidebar {
    pub(in crate::panel::sessions_sidebar) fn watch_jobs(cx: &mut Context<Self>) -> Subscription {
        cx.default_global::<Jobs>();
        cx.observe_global::<Jobs>(|_, cx| {
            keep(cx);
            cx.notify()
        })
    }
    pub(in crate::panel::sessions_sidebar) fn scheduled(&self, cx: &mut Context<Self>) {
        let now = now_secs() as u64;
        for skill in &self.studio.list {
            let ran = self.studio.timings.get(&skill.name).map_or(0, |t| t.last);
            if let Some(slot) = skill.schedule.slot(now)
                && slot.1 > ran
            {
                run(skill, skill.schedule.task.clone(), Some(slot), cx)
            }
        }
    }
    /// One step back: to the list, focused where it was.
    fn leave_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(c) = self.studio.composer.take() {
            if let Some(from) = &c.from {
                window.focus(from, cx);
            }
            let text = c.input.read(cx).value();
            if !text.trim().is_empty() {
                self.studio
                    .drafts
                    .push_front((c.skill.name, text.to_string()));
                self.studio.drafts.truncate(8);
            }
        }
        cx.notify();
    }

    pub(super) fn compose(&mut self, skill: Skill, w: &mut Window, cx: &mut Context<Self>) {
        let drafts = &mut self.studio.drafts;
        let draft = drafts
            .iter()
            .position(|(name, _)| name == &skill.name)
            .and_then(|i| drafts.remove(i))
            .map(|(_, text)| text)
            .unwrap_or_default();
        let input = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(5)
                .default_value(draft)
                .placeholder("What should this agent do?")
        });
        gitviber_ui::widgets::name_field(&input, "Task", cx);
        let from = w.focused(cx);
        w.focus(&input.read(cx).focus_handle(cx), cx);
        cx.global_mut::<Jobs>().mark_viewed(&skill.name);
        let changes = cx.observe(&input, |_, _, cx| cx.notify());
        self.studio.composer = Some(Composer {
            skill,
            input,
            from,
            _changes: changes,
        });
        cx.notify();
    }
    /// The one fact a row says, the most pressing first: a task running, its failure, an answer
    /// not yet read, the schedule, the model.
    pub(super) fn fact(&self, skill: &Skill, cx: &App) -> Fact {
        let now = now_secs();
        let fact = |text: String, tone, below| Fact { text, tone, below };
        if let Some(job) = cx.try_global::<Jobs>().and_then(|j| j.0.get(&skill.name)) {
            if let Some(run) = &job.worker {
                let text = if job.cancel.load(Ordering::Relaxed) {
                    "Stopping…".into()
                } else {
                    format!("Working · {}", elapsed(now - run.started))
                };
                return fact(text, Tone::Muted, true);
            }
            if job.unread && job.result.is_some() {
                let age = relative_time(job.ended as i64, now as i64);
                return match job.result {
                    Some(Err(_)) => fact(format!("Failed · {age}"), Tone::Failed, true),
                    _ => fact(format!("New answer · {age}"), Tone::New, true),
                };
            }
        }
        let timing = self.timing(&skill.name);
        if let Some(line) = schedule_line(&skill.schedule, timing, now as i64) {
            // What has happened needs a line of its own; a bare next time sits beside the name.
            let below = !line.starts_with("Next ");
            let tone = if timing.paused {
                Tone::Failed
            } else {
                Tone::Muted
            };
            return fact(line, tone, below);
        }
        match skill.config(Settings::get(cx)) {
            Ok(config) => fact(config.short_label(cx), Tone::Muted, false),
            Err(_) => fact("No provider".into(), Tone::Failed, false),
        }
    }

    pub(super) fn timing(&self, name: &str) -> Timing {
        self.studio.timings.get(name).copied().unwrap_or_default()
    }

    fn run_composed(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = &self.studio.composer {
            let text = c.input.read(cx).value().to_string();
            run(&c.skill, text, None, cx);
        }
    }

    pub(super) fn compose_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.studio.composer.as_ref()?;
        let a = &c.skill;
        let t = cx.app_theme().clone();
        let job = cx.global::<Jobs>().0.get(&a.name);
        let busy = job.is_some_and(|j| j.worker.is_some());
        let cancel = job.filter(|_| busy).map(|j| j.cancel.clone());
        let result = job.filter(|_| !busy).and_then(|j| j.result.clone());
        let unread = job.is_some_and(Job::unread);
        let scheduled = job.is_some_and(Job::is_scheduled);
        let ended = job.map_or(0., |j| j.ended);
        let working = job.and_then(|j| {
            let run = j.worker.as_ref()?;
            Some(if j.cancel.load(Ordering::Relaxed) {
                "Stopping…".to_string()
            } else {
                format!("Working · {}", elapsed(now_secs() - run.started))
            })
        });
        let config = a.config(Settings::get(cx));
        let terminal = config
            .as_ref()
            .is_ok_and(|c| matches!(c.preset.key, "agy" | "claude" | "codex"));
        let model = config.map_or_else(|e| e, |c| c.line(cx));
        let story = schedule_story(&a.schedule, self.timing(&a.name), now_secs() as i64);
        let empty = c.input.read(cx).value().trim().is_empty();
        let open = a.clone();
        let focus = c.input.focus_handle(cx);
        let muted = |text: String| {
            div()
                .flex_none()
                .text_size(t.scaled(11.))
                .text_color(t.muted_foreground)
                .child(text)
        };
        let run_button = match cancel {
            Some(flag) => Button::new("stop-agent")
                .small()
                .flex_1()
                .label("Stop")
                .on_click(cx.listener(move |_, _, _, cx| {
                    flag.store(true, Ordering::Relaxed);
                    cx.notify()
                })),
            None => Button::new("run-task")
                .primary()
                .small()
                .flex_1()
                .disabled(empty)
                .label("Run")
                .tooltip(if cfg!(target_os = "macos") {
                    "⌘↵"
                } else {
                    "Ctrl+Enter"
                })
                .on_click(cx.listener(|s, _, _, cx| s.run_composed(cx))),
        };
        let card = result.map(|r| {
            let failed = r.is_err();
            let answer = r.unwrap_or_else(|e| e);
            let copy = answer.clone();
            let mut state = if failed { "Failed" } else { "Finished" }.to_string();
            if scheduled {
                state = format!("Scheduled · {state}");
            }
            if ended > 0. {
                state = format!(
                    "{state} · {}",
                    relative_time(ended as i64, now_secs() as i64)
                );
            }
            // As tall as the answer, up to the room left; then it scrolls.
            v_flex()
                .debug_selector(|| "agent-card".into())
                .flex_initial()
                .min_h_0()
                .rounded(px(9.))
                .border_1()
                .border_color(t.border)
                .child(
                    h_flex()
                        .flex_none()
                        .px_2()
                        .py_1()
                        .gap_1()
                        .border_b_1()
                        .border_color(t.border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(t.scaled(11.))
                                .text_color(if failed {
                                    t.destructive
                                } else {
                                    t.muted_foreground
                                })
                                .child(state),
                        )
                        .when(unread, |d| {
                            d.child(
                                Button::new("seen")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Check)
                                    .tooltip("Mark as viewed")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        if let Some(c) = &s.studio.composer {
                                            cx.global_mut::<Jobs>().mark_viewed(&c.skill.name);
                                        }
                                    })),
                            )
                        })
                        .child(
                            Button::new("copy-answer")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Copy)
                                .tooltip("Copy the answer")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        copy.clone(),
                                    ))
                                }),
                        ),
                )
                .child(
                    v_flex()
                        .id("agent-answer")
                        .debug_selector(|| "agent-answer".into())
                        .flex_initial()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_2()
                        .text_size(t.ui_text())
                        .child(div().flex_none().child(answer_text(answer, failed, cx))),
                )
        });
        Some(
            v_flex()
                .id("agent-task")
                .size_full()
                .p_2()
                .gap_2()
                .on_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, window, cx| {
                    if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                        cx.stop_propagation();
                        s.leave_composer(window, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Navigate(NavigationDirection::Back),
                    cx.listener(|s, _, window, cx| {
                        cx.stop_propagation();
                        s.leave_composer(window, cx);
                    }),
                )
                .child(
                    // Back, who it is, what else can be done: one line, icons for buttons.
                    h_flex()
                        .debug_selector(|| "agent-header".into())
                        .items_center()
                        .gap_1p5()
                        .child(
                            Button::new("back")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronLeft)
                                .text_color(t.foreground)
                                .tooltip("Back")
                                .accessibility_label("Back")
                                .on_click(
                                    cx.listener(|s, _, window, cx| s.leave_composer(window, cx)),
                                ),
                        )
                        .child(
                            img(SharedString::new_static(avatars::path(a.avatar)))
                                .size(t.scaled(22.))
                                .flex_none(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(t.scaled(13.))
                                .font_weight(t.semibold())
                                .child(a.name.clone()),
                        )
                        .child(self.agent_actions(a, cx)),
                )
                .child(muted(model))
                .child(
                    tab_moves_on(div())
                        .flex_none()
                        // ⌘↵ runs, before the field takes it as a line break.
                        .capture_action(cx.listener(move |s, enter: &Enter, window, cx| {
                            if enter.secondary && focus.is_focused(window) {
                                cx.stop_propagation();
                                s.run_composed(cx);
                            }
                        }))
                        .child(
                            Textarea::new(&c.input)
                                .small()
                                .h(t.scaled(112.))
                                .disabled(busy),
                        ),
                )
                // Run and Stop share one place; the terminal is the quieter way in.
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .child(run_button)
                        .when(terminal, |d| {
                            d.child(
                                Button::new("open-terminal")
                                    .ghost()
                                    .small()
                                    .flex_none()
                                    .icon(IconName::SquareTerminal)
                                    .label("Open in Terminal")
                                    .tooltip("Start a fresh session with this role only")
                                    .on_click(move |_, w, cx| open.launch(w, cx)),
                            )
                        }),
                )
                .children(working.map(muted))
                .children(story.map(muted))
                .children(card)
                .into_any_element(),
        )
    }

    /// The composer's "…": the same as a row's menu.
    fn agent_actions(&self, a: &Skill, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let skill = a.clone();
        let sidebar = cx.weak_entity();
        Button::new("agent-settings")
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .text_color(cx.app_theme().foreground)
            .tooltip("Edit or Delete Agent")
            .accessibility_label("Agent actions")
            .dropdown_menu(move |menu, _, _| {
                let item = |label: &'static str,
                            act: fn(&mut Self, Skill, &mut Window, &mut Context<Self>)| {
                    let (sidebar, skill) = (sidebar.clone(), skill.clone());
                    PopupMenuItem::new(label).on_click(move |_, w, cx| {
                        let _ = sidebar.update(cx, |s, cx| act(s, skill.clone(), w, cx));
                    })
                };
                menu.item(item("Edit…", |s, a, w, cx| s.edit_skill(Some(a), w, cx)))
                    .item(item("Delete Agent…", |s, a, w, cx| {
                        s.ask_delete(a, w, cx)
                    }))
            })
    }
}

/// An answer or error as text that can be selected. An answer is read as markdown; an error is
/// shown as the CLI wrote it.
pub(super) fn answer_text(text: String, failed: bool, cx: &App) -> TextView {
    let t = cx.app_theme();
    let (id, text, color) = if failed {
        ("agent-error", verbatim(&text), t.destructive)
    } else {
        ("agent-result", text, t.foreground)
    };
    let style =
        TextViewStyle::from_theme(&gpui_kit::base::Theme::global(cx)).with_foreground(color);
    TextView::markdown(id, text).style(style).selectable(true)
}

/// Markdown that reads as `text` itself, its lines kept.
fn verbatim(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        if c == '\n' {
            out.push_str("\\\n");
            continue;
        }
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    impl Jobs {
        pub(in crate::panel) fn inbox_fixture() -> Self {
            let mut jobs = Jobs::default();
            jobs.0.insert(
                "translator".into(),
                Job {
                    result: Some(Ok("Merhaba".into())),
                    avatar: 2,
                    unread: true,
                    ..Default::default()
                },
            );
            jobs.0.insert(
                "reviewer".into(),
                Job {
                    result: Some(Err("Provider unavailable".into())),
                    avatar: 1,
                    unread: true,
                    scheduled: true,
                    ..Default::default()
                },
            );
            jobs.0.insert(
                "writer".into(),
                Job {
                    worker: Some(RunningTask {
                        _task: Task::ready(()),
                        scheduled: false,
                        started: 20.,
                    }),
                    ..Default::default()
                },
            );
            jobs.0.insert("cancelled".into(), Job::default());
            jobs
        }
    }
    #[gpui::test]
    fn opening_a_role_only_composes_and_acknowledges_its_own_result(cx: &mut gpui::TestAppContext) {
        gitviber_ui::test_support::config_dir("compose-agent");
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let (sidebar, cx) = cx.add_window_view(SessionsSidebar::new);
        sidebar.update_in(cx, |s, w, cx| {
            let role = Skill {
                name: "translator".into(),
                provider: "agy".into(),
                model: String::new(),
                effort: String::new(),
                body: "Translate into Turkish".into(),
                schedule: Schedule::default(),
                global: false,
                avatar: 0,
            };
            for name in ["translator", "reviewer"] {
                cx.global_mut::<Jobs>().0.insert(
                    name.into(),
                    Job {
                        result: Some(Ok("Done".into())),
                        unread: true,
                        ..Default::default()
                    },
                );
            }
            s.compose(role.clone(), w, cx);
            let c = s.studio.composer.as_ref().unwrap();
            c.input
                .update(cx, |input, cx| input.set_value("Hi, how are u?", w, cx));
            let jobs = &cx.global::<Jobs>().0;
            assert!(!jobs["translator"].unread);
            assert!(jobs["reviewer"].unread);
            assert!(jobs["translator"].worker.is_none());
            s.leave_composer(w, cx);
            s.compose(role, w, cx);
            assert_eq!(
                s.studio
                    .composer
                    .as_ref()
                    .unwrap()
                    .input
                    .read(cx)
                    .value()
                    .as_ref(),
                "Hi, how are u?"
            );
        });
        cx.update(|w, cx| w.draw(cx).clear(cx));
        cx.update(|w, _| w.remove_window());
        cx.run_until_parked();
    }
    #[test]
    fn only_the_newest_due_period_runs_however_late() {
        let s = Schedule {
            minutes: 15,
            start: 100,
            task: "Review".into(),
        };
        assert_eq!(s.slot(999), None);
        assert_eq!(s.slot(1000), Some((100, 1)));
        assert_eq!(s.slot(1100), Some((100, 1)));
        assert_eq!(s.slot(1900), Some((100, 2)));
        // Hours asleep leave one period to run, not one per period missed.
        assert_eq!(s.slot(100 + 40 * 900 + 7), Some((100, 40)));
        assert_eq!(Schedule::default().slot(1000), None);
        assert_eq!(s.next(100), 1000);
        assert_eq!(s.next(1000), 1900);
        assert_eq!(s.overdue(0, 1030), None);
        assert_eq!(s.overdue(0, 1200), Some(1000));
        assert_eq!(s.overdue(1, 1200), None);
    }

    #[test]
    fn a_row_tells_the_last_the_missed_and_the_next_run() {
        let s = Schedule {
            minutes: 60,
            start: 1_000_000,
            task: "Review".into(),
        };
        let now = 1_000_000 + 3 * 3600 + 600;
        let at = |t: u64| clock_time(t as i64, now as i64);
        let line = |timing| schedule_line(&s, timing, now as i64).unwrap();
        let ran = |last, ran, missed| Timing {
            last,
            ran,
            missed,
            paused: false,
        };
        assert_eq!(
            line(ran(1, 0, 0)),
            format!("Missed {} · runs shortly", at(s.due(3)))
        );
        assert_eq!(
            line(ran(3, now - 300, 0)),
            format!("Ran 5m ago · next {}", at(s.due(4)))
        );
        assert_eq!(
            line(ran(3, now - 300, s.due(2))),
            format!("Missed {} · next {}", at(s.due(2)), at(s.due(4)))
        );
        let story = schedule_story(&s, ran(3, now - 300, s.due(2)), now as i64).unwrap();
        assert!(story.starts_with("Hourly. Last ran "), "{story}");
        assert!(
            story.contains("Missed the ") && story.contains("Next "),
            "{story}"
        );
        let paused = Timing {
            paused: true,
            ..Default::default()
        };
        assert!(line(paused).contains("paused"));
        assert_eq!(
            schedule_line(&Schedule::default(), Timing::default(), 0),
            None
        );
    }
    #[test]
    fn active_task_origin_overrides_the_previous_result_until_cancelled() {
        for scheduled in [true, false] {
            let mut job = Job {
                scheduled: !scheduled,
                worker: Some(RunningTask {
                    _task: Task::ready(()),
                    started: 10.,
                    scheduled,
                }),
                ..Default::default()
            };
            assert_eq!(job.is_scheduled(), scheduled);
            job.worker = None;
            assert_eq!(job.is_scheduled(), !scheduled);
        }
    }

    #[gpui::test]
    fn a_row_says_the_most_pressing_thing(cx: &mut gpui::TestAppContext) {
        gitviber_ui::test_support::config_dir("agent-fact");
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let mut role = super::super::tests::translator();
        role.schedule = Schedule {
            minutes: 60,
            start: now_secs() as u64,
            task: "Review".into(),
        };
        let (sidebar, cx) = cx.add_window_view(SessionsSidebar::new);
        cx.run_until_parked();
        sidebar.update(cx, |s, cx| {
            let job = |result, unread, running: bool| Job {
                result: Some(result),
                unread,
                worker: running.then(|| RunningTask {
                    _task: Task::ready(()),
                    scheduled: false,
                    started: now_secs() - 42.,
                }),
                ended: now_secs(),
                ..Default::default()
            };
            let mut fact = |j: Option<Job>, role: &Skill| {
                let jobs = &mut cx.default_global::<Jobs>().0;
                jobs.clear();
                jobs.extend(j.map(|j| (role.name.clone(), j)));
                s.fact(role, cx)
            };
            let running = fact(Some(job(Err("old".into()), true, true)), &role);
            assert!(running.text.starts_with("Working · 0:4"), "{running:?}");
            let failed = fact(Some(job(Err("no".into()), true, false)), &role);
            assert!(failed.text.starts_with("Failed"), "{failed:?}");
            assert_eq!(failed.tone, Tone::Failed);
            let new = fact(Some(job(Ok("yes".into()), true, false)), &role);
            assert_eq!((new.tone, new.below), (Tone::New, true));
            // Once read, the schedule is what's left to say, and then the model.
            let next = fact(Some(job(Ok("yes".into()), false, false)), &role);
            assert!(next.text.starts_with("Next ") && !next.below, "{next:?}");
            role.schedule = Schedule::default();
            assert_eq!(fact(None, &role).text, "Gemini 4 Neon");
        });
    }

    #[test]
    fn elapsed_reads_as_a_clock() {
        assert_eq!(elapsed(-3.), "0:00");
        assert_eq!(elapsed(42.4), "0:42");
        assert_eq!(elapsed(605.), "10:05");
        assert_eq!(elapsed(3727.), "1:02:07");
    }

    #[test]
    fn a_kept_answer_comes_back_and_never_over_a_newer_one() {
        let kept = |text: &str| Kept {
            ok: false,
            text: text.into(),
            ended: 5.,
            scheduled: true,
            unread: true,
        };
        let mut jobs = Jobs::default();
        jobs.restore("a".into(), 2, kept("old failure"));
        assert_eq!(
            jobs.get("a").unwrap().answer(),
            Some(&Err("old failure".into()))
        );
        assert!(jobs.get("a").unwrap().unread());
        jobs.mark_viewed("a");
        assert!(jobs.0["a"].dirty && !jobs.0["a"].unread);
        jobs.restore("a".into(), 2, kept("older"));
        assert_eq!(
            jobs.get("a").unwrap().answer(),
            Some(&Err("old failure".into()))
        );
        jobs.forget("a");
        assert!(jobs.get("a").is_none());
    }

    #[test]
    fn reading_a_failure_does_not_turn_it_into_success() {
        let mut job = Job {
            result: Some(Err("Access denied".into())),
            unread: true,
            ..Default::default()
        };
        assert!(job.status().starts_with("Failed · Unread"));
        job.unread = false;
        assert!(job.status().starts_with("Failed · Viewed"));
    }
}
