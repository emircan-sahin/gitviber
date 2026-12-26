use super::*;

use gpui_kit::component::Disableable as _;

pub(super) struct Composer {
    pub(super) skill: Skill,
    input: Entity<TextareaState>,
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
        {
            j.unread = false;
        }
    }
}

impl Schedule {
    fn slot(&self, now: u64) -> Option<(u64, u64)> {
        if self.minutes == 0 || self.task.trim().is_empty() || self.start == 0 {
            return None;
        }
        let period = u64::from(self.minutes) * 60;
        let elapsed = now.checked_sub(self.start)?;
        let n = elapsed / period;
        // Never replay missed runs on launch or after sleep.
        (n > 0 && elapsed % period < 60).then_some((self.start, n))
    }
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
        let result = cx
            .background_spawn(async move {
                if let Some(slot) = slot {
                    match snapshot.claim(slot) {
                        Ok(false) => return None,
                        Err(e) => return Some(Err(format!("Cannot start scheduled task: {e}"))),
                        Ok(true) => {}
                    }
                }
                Some(command.and_then(|cmd| {
                    gitviber_core::suggest::run_skill(&cmd, &snapshot.body, &task, &cancel)
                }))
            })
            .await;
        cx.update(|cx| {
            if let Some(j) = cx.global_mut::<Jobs>().0.get_mut(&name) {
                j.worker = None;
                if let Some(result) = result
                    && result.as_ref().err().map(String::as_str)
                        != Some(gitviber_core::suggest::CANCELLED)
                {
                    j.ended = now_secs();
                    j.scheduled = slot.is_some();
                    j.unread = true;
                    j.result = Some(result);
                }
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
}

impl SessionsSidebar {
    pub(in crate::panel::sessions_sidebar) fn watch_jobs(cx: &mut Context<Self>) -> Subscription {
        cx.default_global::<Jobs>();
        cx.observe_global::<Jobs>(|_, cx| cx.notify())
    }
    pub(in crate::panel::sessions_sidebar) fn scheduled(&self, cx: &mut Context<Self>) {
        let now = now_secs() as u64;
        for skill in &self.studio.list {
            if let Some(slot) = skill.schedule.slot(now) {
                run(skill, skill.schedule.task.clone(), Some(slot), cx)
            }
        }
    }
    fn leave_composer(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = self.studio.composer.take() {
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
        w.focus(&input.read(cx).focus_handle(cx), cx);
        cx.global_mut::<Jobs>().mark_viewed(&skill.name);
        let changes = cx.observe(&input, |_, _, cx| cx.notify());
        self.studio.composer = Some(Composer {
            skill,
            input,
            _changes: changes,
        });
        cx.notify();
    }
    pub(super) fn subtitle(skill: &Skill, cx: &App) -> String {
        if let Some(job) = cx.global::<Jobs>().0.get(&skill.name) {
            let status = job.status();
            if !status.is_empty() {
                return status;
            }
        }
        let model = skill
            .config(Settings::get(cx))
            .map_or_else(|e| e, |c| c.label());
        if skill.schedule.minutes > 0 {
            format!("Every {}m · {model}", skill.schedule.minutes)
        } else if skill.global {
            format!("Global · {model}")
        } else {
            model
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
        let scheduled = job.is_some_and(Job::is_scheduled);
        let status = job.map(Job::status).unwrap_or_default();
        let config = a.config(Settings::get(cx));
        let terminal = config
            .as_ref()
            .is_ok_and(|c| matches!(c.preset.key, "agy" | "claude" | "codex"));
        let model = config.map_or_else(|e| e, |c| c.label());
        let edit = a.clone();
        let open = a.clone();
        Some(
            v_flex()
                .id("agent-task")
                .size_full()
                .overflow_y_scroll()
                .p_3()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("back")
                                .ghost()
                                .xsmall()
                                .label("Back")
                                .on_click(cx.listener(|s, _, _, cx| s.leave_composer(cx))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(t.semibold())
                                .child(a.name.clone()),
                        )
                        .child(
                            Button::new("agent-settings")
                                .ghost()
                                .small()
                                .label("Settings")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.edit_skill(Some(edit.clone()), w, cx)
                                })),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.muted_foreground)
                        .child(model),
                )
                .child(Textarea::new(&c.input).small().h(px(126.)).disabled(busy))
                .child(
                    Button::new("run-task")
                        .primary()
                        .small()
                        .disabled(busy || c.input.read(cx).value().trim().is_empty())
                        .label(if busy { "Working…" } else { "Run task" })
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(c) = &s.studio.composer {
                                let text = c.input.read(cx).value().to_string();
                                run(&c.skill, text, None, cx);
                            }
                        })),
                )
                .when_some(cancel, |d, flag| {
                    d.child(
                        Button::new("stop-agent")
                            .small()
                            .label("Stop task")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                flag.store(true, Ordering::Relaxed);
                                cx.notify()
                            })),
                    )
                })
                .when(terminal, |d| {
                    d.child(
                        Button::new("open-terminal")
                            .ghost()
                            .small()
                            .label("Open separate terminal")
                            .tooltip("Start a fresh session with this role only")
                            .on_click(move |_, w, cx| open.launch(w, cx)),
                    )
                })
                .when(!status.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.muted_foreground)
                            .child(if scheduled {
                                format!("Scheduled · {status}")
                            } else {
                                status
                            }),
                    )
                })
                .when_some(result, |d, r| {
                    let failed = r.is_err();
                    let answer = r.unwrap_or_else(|e| e);
                    let copy = answer.clone();
                    d.child(
                        div()
                            .text_size(t.ui_text())
                            .text_color(if failed { t.destructive } else { t.foreground })
                            .child(answer),
                    )
                    .child(Button::new("copy-answer").small().label("Copy").on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()))
                        },
                    ))
                    .when(job.is_some_and(|j| j.unread), |d| {
                        d.child(
                            Button::new("seen")
                                .small()
                                .label("Mark as viewed")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(c) = &s.studio.composer
                                        && let Some(j) =
                                            cx.global_mut::<Jobs>().0.get_mut(&c.skill.name)
                                    {
                                        j.unread = false;
                                    }
                                })),
                        )
                    })
                })
                .into_any_element(),
        )
    }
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
            s.leave_composer(cx);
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
    fn schedules_skip_missed_slots_and_coalesce_ticks() {
        let s = Schedule {
            minutes: 15,
            start: 100,
            task: "Review".into(),
        };
        assert_eq!(s.slot(999), None);
        assert_eq!(s.slot(1000), Some((100, 1)));
        assert_eq!(s.slot(1030), s.slot(1000));
        assert_eq!(s.slot(1100), None);
        assert_eq!(s.slot(1900), Some((100, 2)));
        assert_eq!(Schedule::default().slot(1000), None);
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
