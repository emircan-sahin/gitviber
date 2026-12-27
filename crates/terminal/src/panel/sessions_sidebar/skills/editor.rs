//! The agent editor, shown in a dialog: portrait and name; provider, model and effort side by
//! side; the instructions; then Test, Cancel and Save. Schedule and sharing sit under "More
//! options". What was typed is never dropped without asking.

use super::models::{self, Family};
use super::runs::{answer_text, every, schedule_story};
use super::*;
use gitviber_ui::widgets::{clock_time, name_field};
use gitviber_ui::{AppTheme, memory::Live};
use gpui::{EventEmitter, Focusable as _, MouseButton, NavigationDirection, Pixels};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::input::{Enter, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use std::time::Instant;

/// The dialog's width and how far down the window it opens, at 100%.
pub(super) const WIDTH: f32 = 640.;
pub(super) const TOP: f32 = 32.;

pub(super) enum EditorEvent {
    Close,
    /// With the agent itself when it's a new one.
    Saved(Option<Box<Skill>>),
    Deleted(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Save,
    Draft,
    Test,
    Delete,
}

/// What the footer asks before it goes on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
    Discard,
    Delete,
}

/// The field a problem belongs under.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Field {
    Name,
    Model,
    Instructions,
    Task,
    Other,
}

/// What a test run came to.
struct Tested {
    result: Result<String, String>,
    seconds: f32,
}

/// Everything typed or picked, to tell whether closing would lose any of it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Fields {
    name: String,
    body: String,
    task: String,
    provider: String,
    model: String,
    effort: String,
    avatar: usize,
    minutes: u32,
    global: bool,
}

const PERIODS: [u32; 5] = [0, 15, 60, 360, 1440];

pub(super) struct AgentEditor {
    original: Option<Skill>,
    /// The new agent being saved.
    made: Option<Box<Skill>>,
    name: Entity<InputState>,
    body: Entity<TextareaState>,
    task: Entity<TextareaState>,
    /// The model id typed under "Custom…".
    custom: Entity<InputState>,
    typing: bool,
    provider: String,
    model: String,
    effort: String,
    avatar: usize,
    minutes: u32,
    global: bool,
    /// "More options" is open: schedule and sharing.
    more: bool,
    portraits: bool,
    ask: Option<Ask>,
    tested: Option<Tested>,
    error: Option<(Field, String)>,
    /// The instructions before the last rewrite, and as it left them.
    undo: Option<(String, String)>,
    busy: Option<(Action, Task<()>)>,
    cancel: Arc<AtomicBool>,
    initial: Fields,
    timing: Timing,
    _changes: Vec<Subscription>,
    _live: Live,
}

impl EventEmitter<EditorEvent> for AgentEditor {}

impl Drop for AgentEditor {
    fn drop(&mut self) {
        // A test or rewrite still running would bill for an answer nobody sees.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// A name as it's typed: what a file and a `/command` can be called.
fn slug(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => '-',
        })
        .collect()
}

/// An effort level as shown: "Medium", "Extra high".
pub(super) fn capitalized(level: &str) -> String {
    if level == "xhigh" {
        return "Extra high".into();
    }
    let mut chars = level.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl AgentEditor {
    /// For `original`, or a new agent.
    pub(super) fn new(
        original: Option<Skill>,
        avatar: usize,
        timing: Timing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let from = original.as_ref();
        let text = |v: Option<&str>| v.unwrap_or_default().to_string();
        let name = text(from.map(|s| s.name.as_str()));
        let body = text(from.map(|s| s.body.as_str()));
        let task = text(from.map(|s| s.schedule.task.as_str()));
        let mut provider = text(from.map(|s| s.provider.as_str()));
        let mut model = text(from.map(|s| s.model.as_str()));
        let mut effort = text(from.map(|s| s.effort.as_str()));
        // A new agent has to work as it stands: a custom global command runs none.
        if original.is_none() && global_preset(Settings::get(cx)).is_none() {
            provider = "claude".into();
        }
        // A model that's one provider's own is shown, and saved, under it.
        if provider.is_empty()
            && !model.is_empty()
            && let Some(known) = models::provider_of(&model)
        {
            provider = known.into();
        }
        // An older agy id names its level ("gemini-4-neon-medium"): shown split.
        let agy = match provider.as_str() {
            "" => global_preset(Settings::get(cx)).is_some_and(|p| p.key == "agy"),
            key => key == "agy",
        };
        if agy && let Some((family, level)) = split_level(&model) {
            if matches!(effort.as_str(), "" | "auto") {
                effort = level.into();
            }
            model = family.into();
        }
        let new = original.is_none();
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g. translator")
                .default_value(name)
        });
        let body_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(8)
                .placeholder("What it does, how it answers, what it must never do…")
                .default_value(body)
        });
        let task_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("What should it do each time?")
                .default_value(task)
        });
        let custom = cx.new(|cx| InputState::new(window, cx).placeholder("Model id"));
        // Dictation says where the words go; these placeholders are examples, not names.
        name_field(&name_input, "Name", cx);
        name_field(&body_input, "Instructions", cx);
        name_field(&task_input, "Task", cx);
        let changes = vec![
            cx.subscribe_in(&name_input, window, Self::renamed),
            cx.subscribe_in(&body_input, window, Self::changed_area),
            cx.subscribe_in(&task_input, window, Self::changed_area),
            cx.subscribe_in(&custom, window, Self::changed),
        ];
        let first = if new {
            name_input.focus_handle(cx)
        } else {
            body_input.focus_handle(cx)
        };
        // After the dialog has taken the focus for itself.
        window.defer(cx, move |window, cx| window.focus(&first, cx));
        let mut this = Self {
            more: from.is_some_and(|s| s.global || s.schedule.minutes > 0),
            global: from.is_some_and(|s| s.global),
            avatar: from.map_or(avatar, |s| s.avatar),
            minutes: from.map_or(0, |s| s.schedule.minutes),
            original,
            made: None,
            name: name_input,
            body: body_input,
            task: task_input,
            custom,
            typing: false,
            provider,
            model,
            effort,
            portraits: false,
            ask: None,
            tested: None,
            error: None,
            undo: None,
            busy: None,
            cancel: Arc::default(),
            initial: Fields::default(),
            timing,
            _changes: changes,
            _live: Live::new("AgentEditor"),
        };
        this.initial = this.fields(cx);
        this
    }

    fn renamed(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let typed = input.read(cx).value().to_string();
        let fixed = slug(&typed);
        if fixed != typed {
            input.update(cx, |input, cx| {
                let at = input.cursor_position();
                input.set_value(fixed, window, cx);
                input.set_cursor_position(at, window, cx);
            });
        }
        self.touched(cx);
    }

    fn changed(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::Change) {
            self.touched(cx);
        }
    }

    fn changed_area(
        &mut self,
        _: &Entity<TextareaState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        // Undoing the rewrite would now drop what was typed on top of it.
        if self
            .undo
            .as_ref()
            .is_some_and(|(_, after)| self.body.read(cx).value().as_ref() != after)
        {
            self.undo = None;
        }
        self.touched(cx);
    }

    /// Something changed: what the last test or save said is about other text.
    fn touched(&mut self, cx: &mut Context<Self>) {
        self.tested = None;
        self.error = None;
        cx.notify();
    }

    pub(super) fn title(&self) -> &'static str {
        if self.original.is_some() {
            "Edit agent"
        } else {
            "New agent"
        }
    }

    /// Whether the title bar offers to delete: a saved agent with nothing else in progress.
    pub(super) fn can_delete(&self) -> bool {
        self.original.is_some() && self.busy.is_none() && self.ask.is_none()
    }

    fn preset(&self, cx: &App) -> Option<&'static AgentPreset> {
        match self.provider.as_str() {
            "" => global_preset(Settings::get(cx)),
            key => models::preset(key),
        }
    }

    /// The model picked or typed; "" follows Settings.
    fn picked_model(&self, cx: &App) -> String {
        if self.typing {
            self.custom.read(cx).value().trim().into()
        } else {
            self.model.clone()
        }
    }

    fn fields(&self, cx: &App) -> Fields {
        Fields {
            name: self.name.read(cx).value().to_string(),
            body: self.body.read(cx).value().to_string(),
            task: self.task.read(cx).value().to_string(),
            provider: self.provider.clone(),
            model: self.picked_model(cx),
            effort: self.effort.clone(),
            avatar: self.avatar,
            minutes: self.minutes,
            global: self.global,
        }
    }

    /// Esc, the close button, a click outside or Cancel: true closes now, else the footer asks.
    pub(super) fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        if matches!(self.busy, Some((Action::Save | Action::Delete, _))) {
            return false;
        }
        if self.ask.take().is_some() {
            // A second Esc keeps editing: only the button discards.
            cx.notify();
            return false;
        }
        if self.fields(cx) == self.initial {
            return true;
        }
        self.ask = Some(Ask::Discard);
        cx.notify();
        false
    }

    pub(super) fn ask_delete(&mut self, cx: &mut Context<Self>) {
        self.ask = Some(Ask::Delete);
        cx.notify();
    }

    fn set_provider(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        if key != self.provider {
            self.provider = key;
            self.model.clear();
            self.effort.clear();
            self.typing = false;
            self.custom.update(cx, |c, cx| c.set_value("", window, cx));
        }
        self.touched(cx);
    }

    /// A model belongs to a provider, so picking one stops the agent following another.
    fn keep_provider(&mut self, cx: &App) {
        if self.provider.is_empty()
            && let Some(p) = self.preset(cx)
        {
            self.provider = p.key.into();
        }
    }

    fn set_model(&mut self, id: String, cx: &mut Context<Self>) {
        self.typing = false;
        if !id.is_empty() {
            self.keep_provider(cx);
        }
        self.model = id;
        self.drop_unused_effort(cx);
        self.touched(cx);
    }

    fn drop_unused_effort(&mut self, cx: &App) {
        let Some(p) = self.preset(cx) else {
            return;
        };
        let model = match self.picked_model(cx) {
            m if m.is_empty() => global_model(Settings::get(cx), p),
            m => m,
        };
        if !matches!(self.effort.as_str(), "" | "auto")
            && !models::levels_of(p, &model, cx).contains(&self.effort)
        {
            self.effort.clear();
        }
    }

    fn type_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = match (self.model.as_str(), self.preset(cx)) {
            ("", Some(p)) => global_model(Settings::get(cx), p),
            _ => self.model.clone(),
        };
        self.keep_provider(cx);
        self.typing = true;
        self.custom.update(cx, |c, cx| {
            c.set_value(now, window, cx);
            c.focus(window, cx);
        });
        self.touched(cx);
    }

    fn skill(&self, cx: &App) -> Skill {
        let task = match self.minutes {
            0 => String::new(),
            _ => self.task.read(cx).value().trim().to_owned(),
        };
        let old = self.original.as_ref().map(|s| &s.schedule);
        let start = old
            .filter(|s| s.start > 0 && s.minutes == self.minutes && s.task == task)
            .map_or_else(|| now_secs() as u64, |s| s.start);
        Skill {
            global: self.global,
            name: self.name.read(cx).value().trim().into(),
            provider: self.provider.clone(),
            model: self.picked_model(cx),
            effort: self.effort.clone(),
            schedule: Schedule {
                minutes: self.minutes,
                task,
                start,
            },
            avatar: self.avatar,
            body: self.body.read(cx).value().to_string(),
        }
    }

    /// The first thing that stops `action`, and the field it's about.
    fn problem(&self, skill: &Skill, action: Action) -> Option<(Field, String)> {
        let at = |field, why: &str| Some((field, why.to_string()));
        // A rewrite needs only the instructions and a model to ask.
        if action != Action::Draft {
            if skill.name.is_empty() {
                return at(Field::Name, "Give it a name.");
            }
            if skill.name.len() > 64 || !skill.name.starts_with(|c: char| c.is_ascii_alphanumeric())
            {
                return at(
                    Field::Name,
                    "Start with a letter or digit, and keep it under 65.",
                );
            }
        }
        if !safe_id(&skill.model) {
            return at(
                Field::Model,
                "That model id has characters GitViber doesn't pass on.",
            );
        }
        if skill.body.trim().is_empty() {
            return at(Field::Instructions, "Write its instructions first.");
        }
        if action != Action::Draft && skill.schedule.minutes > 0 && skill.schedule.task.is_empty() {
            return at(
                Field::Task,
                "Add a task to repeat, or turn the schedule off.",
            );
        }
        None
    }

    fn focus_field(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        match field {
            Field::Name => self.name.update(cx, |i, cx| i.focus(window, cx)),
            Field::Model if self.typing => self.custom.update(cx, |i, cx| i.focus(window, cx)),
            Field::Instructions => self.body.update(cx, |i, cx| i.focus(window, cx)),
            Field::Task => self.task.update(cx, |i, cx| i.focus(window, cx)),
            Field::Model | Field::Other => {}
        }
    }

    pub(super) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A key while the footer asks something answers nothing.
        if self.ask.is_none() {
            self.submit(Action::Save, window, cx);
        }
    }

    fn submit(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let mut skill = self.skill(cx);
        if action == Action::Draft && skill.name.is_empty() {
            skill.name = "agent".into();
        }
        let failed = |this: &mut Self, field, why, window: &mut Window, cx: &mut Context<Self>| {
            this.error = Some((field, why));
            this.focus_field(field, window, cx);
            cx.notify();
        };
        if let Some((field, why)) = self.problem(&skill, action) {
            return failed(self, field, why, window, cx);
        }
        // The task belongs to the run, not to a rewrite or a test without a schedule.
        if action != Action::Draft
            && let Err(why) = skill.validate()
        {
            return failed(self, Field::Other, why, window, cx);
        }
        let command = match skill.config(Settings::get(cx)) {
            // A custom global command can't run an agent, but shouldn't stop it being saved.
            Err(_) if action == Action::Save && skill.schedule.minutes == 0 => String::new(),
            Ok(c) => c.command(),
            Err(why) => return failed(self, Field::Model, why, window, cx),
        };
        let original = self.original.clone();
        self.made = original.is_none().then(|| Box::new(skill.clone()));
        self.run(action, window, cx, move |cancel| match action {
            Action::Test => {
                let task = match skill.schedule.task.as_str() {
                    "" => "Reply briefly to confirm you received the request.",
                    task => task,
                };
                gitviber_core::suggest::run_skill(&command, &skill.body, task, cancel)
            }
            Action::Draft => gitviber_core::suggest::draft_skill(&command, &skill.body, cancel),
            _ => skill.save(original.as_ref()).map(|()| String::new()),
        });
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(skill) = self.original.clone().filter(|_| self.busy.is_none()) else {
            return;
        };
        self.run(Action::Delete, window, cx, move |_| {
            skill.delete().map(|()| skill.name.clone())
        });
    }

    fn run(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&AtomicBool) -> Result<String, String> + Send + 'static,
    ) {
        self.cancel = Arc::default();
        let cancel = self.cancel.clone();
        self.error = None;
        self.tested = None;
        let started = Instant::now();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { work(&cancel) }).await;
            let seconds = started.elapsed().as_secs_f32();
            let _ = this.update_in(cx, |this, window, cx| {
                this.done(action, result, seconds, window, cx)
            });
        });
        self.busy = Some((action, task));
        cx.notify();
    }

    fn done(
        &mut self,
        action: Action,
        result: Result<String, String>,
        seconds: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = None;
        match result {
            Err(why) if why == gitviber_core::suggest::CANCELLED => {}
            result if action == Action::Test => self.tested = Some(Tested { result, seconds }),
            Ok(text) => match action {
                Action::Save => cx.emit(EditorEvent::Saved(self.made.take())),
                Action::Delete => cx.emit(EditorEvent::Deleted(text)),
                Action::Draft => {
                    let before = self.body.read(cx).value().to_string();
                    // One edit, so undo brings back what was typed.
                    self.body
                        .update(cx, |b, cx| b.replace_all(text, window, cx));
                    let after = self.body.read(cx).value().to_string();
                    self.undo = Some((before, after));
                }
                Action::Test => {}
            },
            Err(why) => {
                self.ask = None;
                let field = match action {
                    Action::Draft => Field::Instructions,
                    Action::Save if why.contains("folder with this name") => Field::Name,
                    _ => Field::Other,
                };
                self.error = Some((field, why));
                self.focus_field(field, window, cx);
            }
        }
        cx.notify();
    }

    fn undo_rewrite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((before, _)) = self.undo.take() {
            self.body
                .update(cx, |b, cx| b.replace_all(before, window, cx));
            self.touched(cx);
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        cx.notify();
    }

    /// Puts the dialog in a state worth a picture.
    pub(super) fn preview(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        match what {
            "portraits" => self.portraits = true,
            "more" => self.more = true,
            "custom" => self.type_model(window, cx),
            "schedule" => {
                self.more = true;
                self.minutes = 60;
                self.task.update(cx, |t, cx| {
                    t.set_value("Summarize what changed since yesterday.", window, cx)
                });
            }
            "result" => {
                self.tested = Some(Tested {
                    result: Ok(
                        "I received the request and I'm ready.\n\nSend me the text to \
                                translate and name the language you want."
                            .into(),
                    ),
                    seconds: 3.2,
                })
            }
            "error" => {
                self.tested = Some(Tested {
                    result: Err("agy: invalid model selection (--model \"pro\" --effort \
                                 \"medium\"): --effort is not supported for model \"pro\""
                        .into()),
                    seconds: 1.1,
                })
            }
            "invalid" => self.submit(Action::Save, window, cx),
            "testing" => self.busy = Some((Action::Test, Task::ready(()))),
            "discard" => self.ask = Some(Ask::Discard),
            _ => {}
        }
        cx.notify();
    }
}

fn label(text: impl Into<SharedString>, t: &AppTheme) -> gpui::Div {
    div()
        .text_size(t.scaled(11.))
        .text_color(t.muted_foreground)
        .child(text.into())
}

fn problem_line(why: String, t: &AppTheme) -> gpui::Div {
    div()
        .debug_selector(|| "agent-editor-error".into())
        .text_size(t.scaled(11.))
        .text_color(t.destructive)
        .child(why)
}

/// One cell of the provider, model and effort row, `share` of its width.
fn cell(share: f32, name: &'static str, t: &AppTheme, field: impl IntoElement) -> gpui::Div {
    let mut cell = v_flex()
        .min_w_0()
        .flex_basis(px(0.))
        .gap_1()
        .child(label(name, t))
        .child(field);
    cell.style().flex_grow = Some(share);
    cell
}

/// What a picker shows: the choice, and what "App default" comes to, muted.
struct Shown {
    text: String,
    resolved: String,
    mark: Option<String>,
}

impl Shown {
    fn plain(text: impl Into<String>) -> Self {
        Shown {
            text: text.into(),
            resolved: String::new(),
            mark: None,
        }
    }
}

/// A provider's initial on a small tile: there's no artwork for them.
fn mark(label: &str, t: &AppTheme) -> gpui::Div {
    div()
        .flex_none()
        .size(t.scaled(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(t.hover)
        .border_1()
        .border_color(t.border)
        .text_size(t.scaled(9.))
        .child(label.chars().take(1).collect::<String>())
}

/// A button showing what's picked, its menu the choices.
fn picker(id: &'static str, shown: Shown, disabled: bool, t: &AppTheme) -> Button {
    Button::new(id)
        .small()
        .outline()
        .w_full()
        .disabled(disabled)
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .children(shown.mark.map(|m| mark(&m, t)))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .overflow_hidden()
                        .when(!shown.text.is_empty(), |d| {
                            d.child(div().flex_none().max_w_full().truncate().child(shown.text))
                        })
                        .when(!shown.resolved.is_empty(), |d| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.muted_foreground)
                                    .child(shown.resolved),
                            )
                        }),
                )
                .child(Icon::new(IconName::ChevronDown).xsmall().flex_none()),
        )
}

type Pick = fn(&mut AgentEditor, String, &mut Window, &mut Context<AgentEditor>);

fn choice(
    menu: PopupMenu,
    editor: &WeakEntity<AgentEditor>,
    value: &str,
    text: String,
    now: &str,
    pick: Pick,
) -> PopupMenu {
    let editor = editor.clone();
    let value = value.to_string();
    menu.item(
        PopupMenuItem::new(text)
            .checked(value == now)
            .on_click(move |_, window, cx| {
                let _ = editor.update(cx, |e, cx| pick(e, value.clone(), window, cx));
            }),
    )
}

impl AgentEditor {
    fn error_for(&self, field: Field) -> Option<String> {
        self.error
            .as_ref()
            .filter(|(at, _)| *at == field)
            .map(|(_, why)| why.clone())
    }

    fn identity(&self, idle: bool, t: &AppTheme, cx: &mut Context<Self>) -> gpui::Div {
        let editor = cx.weak_entity();
        let avatar = self.avatar;
        let portrait = Popover::new("portraits")
            .open(self.portraits)
            .on_open_change(cx.listener(|s, open: &bool, _, cx| {
                s.portraits = *open;
                cx.notify()
            }))
            .trigger(
                Button::new("portrait-button")
                    .ghost()
                    .flex_none()
                    .size(t.scaled(56.))
                    // The button's own padding would squeeze the portrait.
                    .p_0()
                    .rounded_full()
                    .tooltip("Change portrait")
                    .disabled(!idle)
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .size(t.scaled(52.))
                            .child(
                                img(SharedString::new_static(avatars::path(avatar)))
                                    .size(t.scaled(52.)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .right(px(0.))
                                    .bottom(px(0.))
                                    .p(px(2.))
                                    .rounded_full()
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.border)
                                    .child(Icon::new(IconName::Pencil).xsmall()),
                            ),
                    ),
            )
            .content(move |_, _, cx| {
                let t = cx.app_theme().clone();
                let editor = editor.clone();
                h_flex().flex_wrap().w(t.scaled(4. * 48.)).gap_1().children(
                    (0..avatars::ALL.len()).map(move |i| {
                        let editor = editor.clone();
                        div()
                            .id(("portrait", i))
                            .cursor_pointer()
                            .p_0p5()
                            .rounded_full()
                            .border_2()
                            .border_color(if i == avatar {
                                t.primary
                            } else {
                                t.primary.opacity(0.)
                            })
                            .hover(|s| s.bg(t.hover))
                            .child(
                                img(SharedString::new_static(avatars::path(i))).size(t.scaled(40.)),
                            )
                            .on_click(move |_, _, cx| {
                                let _ = editor.update(cx, |e, cx| {
                                    e.avatar = i;
                                    e.portraits = false;
                                    cx.notify()
                                });
                            })
                    }),
                )
            });
        let name: AnyElement = match &self.original {
            // A saved agent's file, folder and command carry its name.
            Some(s) => div()
                .text_size(t.scaled(13.))
                .font_weight(t.semibold())
                .truncate()
                .child(s.name.clone())
                .into_any_element(),
            None => Input::new(&self.name)
                .small()
                .disabled(!idle)
                .into_any_element(),
        };
        let below = self.error_for(Field::Name);
        h_flex()
            .flex_none()
            .gap_3()
            .items_center()
            .child(div().flex_none().child(portrait))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(label("Name", t))
                    .child(name)
                    .when(self.original.is_none(), |d| {
                        d.child(match below {
                            Some(why) => problem_line(why, t),
                            None => label("Letters a–z, digits and hyphens", t),
                        })
                    }),
            )
    }

    fn brain(&self, idle: bool, t: &AppTheme, cx: &mut Context<Self>) -> gpui::Div {
        let settings = Settings::get(cx);
        let global = global_preset(settings);
        let preset = self.preset(cx);
        let editor = cx.weak_entity();

        let global_name = global.map_or("custom command", |p| p.label);
        let provider_shown = match self.provider.as_str() {
            "" => Shown {
                text: "App default".into(),
                resolved: format!("· {global_name}"),
                mark: global.map(|p| p.label.into()),
            },
            key => {
                let name = models::preset(key).map_or(key, |p| p.label);
                Shown {
                    mark: Some(name.into()),
                    ..Shown::plain(name)
                }
            }
        };
        let provider = {
            let (editor, now) = (editor.clone(), self.provider.clone());
            let default_label = format!("App default · {global_name}");
            picker("provider", provider_shown, !idle, t).dropdown_menu(move |mut menu, _, _| {
                menu = choice(
                    menu,
                    &editor,
                    "",
                    default_label.clone(),
                    &now,
                    AgentEditor::set_provider,
                )
                .separator();
                for p in AGENT_PRESETS {
                    menu = choice(
                        menu,
                        &editor,
                        p.key,
                        p.label.into(),
                        &now,
                        AgentEditor::set_provider,
                    );
                }
                menu
            })
        };

        let default = preset
            .map(|p| global_model(settings, p))
            .unwrap_or_default();
        let now = match self.picked_model(cx) {
            m if m.is_empty() => default.clone(),
            m => m,
        };
        let families: Vec<Family> = preset
            .map(|p| models::choices(p, &now, cx))
            .unwrap_or_default();
        let named = |id: &str| {
            let id = preset.map_or(id, |p| models::base_of(p.key, id));
            families
                .iter()
                .find(|f| f.id == id)
                .map_or_else(|| id.to_string(), |f| f.label.clone())
        };
        let model: AnyElement = if self.typing {
            h_flex()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.custom).small().disabled(!idle)),
                )
                .child(
                    Button::new("list-models")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Pick from the list")
                        .disabled(!idle)
                        .on_click(cx.listener(|s, _, _, cx| s.set_model(String::new(), cx))),
                )
                .into_any_element()
        } else {
            let default_name = match default.as_str() {
                "" => "CLI's own".to_string(),
                id => named(id),
            };
            let shown = match self.model.as_str() {
                "" => Shown {
                    resolved: format!("· {default_name}"),
                    ..Shown::plain("App default")
                },
                id => Shown::plain(named(id)),
            };
            let default_label = format!("App default · {default_name}");
            let (editor, now, families) = (editor.clone(), self.model.clone(), families.clone());
            picker("model", shown, !idle || preset.is_none(), t)
                .dropdown_menu(move |mut menu, _, _| {
                    let set: Pick = |e, v, _, cx| e.set_model(v, cx);
                    menu = choice(menu, &editor, "", default_label.clone(), &now, set).separator();
                    for f in &families {
                        menu = choice(menu, &editor, &f.id, f.label.clone(), &now, set);
                    }
                    let editor = editor.clone();
                    menu.separator()
                        .item(
                            PopupMenuItem::new("Custom…").on_click(move |_, window, cx| {
                                let _ = editor.update(cx, |e, cx| e.type_model(window, cx));
                            }),
                        )
                })
                .into_any_element()
        };

        let levels = preset
            .map(|p| models::levels_of(p, &now, cx))
            .unwrap_or_default();
        let effort: AnyElement = match preset {
            Some(p) if !levels.is_empty() => {
                let level = settings
                    .review_efforts
                    .get(p.key)
                    .cloned()
                    .unwrap_or_else(|| p.effort_in(&settings.suggest_efforts));
                // An agy id that names a level runs at that one.
                let level = match split_level(&default) {
                    Some((_, l)) if p.key == "agy" && self.model.is_empty() => l.to_string(),
                    _ => level,
                };
                let resolved = match level.as_str() {
                    "" => String::new(),
                    level => capitalized(level),
                };
                let default_label = match resolved.as_str() {
                    "" => "App default".to_string(),
                    level => format!("App default · {level}"),
                };
                let shown = match self.effort.as_str() {
                    "" if resolved.is_empty() => Shown::plain("App default"),
                    // The narrow cell has room for what the default comes to, muted to say so.
                    "" => Shown {
                        resolved: resolved.clone(),
                        ..Shown::plain("")
                    },
                    "auto" => Shown::plain("CLI default"),
                    level => Shown::plain(capitalized(level)),
                };
                let (editor, now) = (editor.clone(), self.effort.clone());
                picker("effort", shown, !idle, t)
                    .dropdown_menu(move |mut menu, _, _| {
                        let set: Pick = |e, v, _, cx| {
                            e.effort = v;
                            e.touched(cx);
                        };
                        menu = choice(menu, &editor, "", default_label.clone(), &now, set);
                        menu = choice(menu, &editor, "auto", "CLI default".into(), &now, set)
                            .separator();
                        for level in &levels {
                            menu = choice(menu, &editor, level, capitalized(level), &now, set);
                        }
                        menu
                    })
                    .into_any_element()
            }
            // The same shape, so the row never changes.
            _ => picker("effort", Shown::plain("Not adjustable"), true, t).into_any_element(),
        };

        v_flex()
            .flex_none()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(cell(5., "Provider", t, provider))
                    .child(cell(5., "Model", t, model))
                    .child(cell(3., "Effort", t, effort)),
            )
            .children(self.error_for(Field::Model).map(|why| problem_line(why, t)))
    }

    fn instructions(&self, tall: Pixels, t: &AppTheme, cx: &mut Context<Self>) -> gpui::Div {
        let action = self.busy.as_ref().map(|b| b.0);
        let idle = action.is_none();
        let drafting = action == Some(Action::Draft);
        let link = if drafting {
            Button::new("draft-agent")
                .label("Stop")
                .on_click(cx.listener(|s, _, _, cx| s.stop(cx)))
        } else if self.undo.is_some() {
            Button::new("draft-agent")
                .icon(IconName::Undo2)
                .label("Undo rewrite")
                .disabled(!idle)
                .on_click(cx.listener(|s, _, window, cx| s.undo_rewrite(window, cx)))
        } else {
            Button::new("draft-agent")
                .icon(Lucide::Sparkles)
                .label("Rewrite with model")
                .tooltip("Sends a live request: it uses your provider's credits")
                .disabled(!idle)
                .on_click(cx.listener(|s, _, window, cx| s.submit(Action::Draft, window, cx)))
        };
        v_flex()
            .flex_none()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .h(t.scaled(22.))
                    .child(label("Instructions", t))
                    .child(div().flex_1())
                    .when(drafting, |d| d.child(label("Rewriting…", t)))
                    .child(link.ghost().xsmall()),
            )
            .child(
                div()
                    .when(drafting, |d| d.opacity(0.6))
                    .child(Textarea::new(&self.body).small().h(tall).disabled(!idle)),
            )
            .children(
                self.error_for(Field::Instructions)
                    .map(|why| problem_line(why, t)),
            )
    }

    /// The closed line most agents never open, and what's under it.
    fn more_options(&self, idle: bool, t: &AppTheme, cx: &mut Context<Self>) -> gpui::Div {
        let open = self.more;
        let line = h_flex()
            .id("more-options")
            .debug_selector(|| "more-options".into())
            .pressable(cx)
            .gap_1()
            .text_color(t.muted_foreground)
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall(),
            )
            .child(div().text_size(t.ui_text()).child("More options"))
            .on_click(cx.listener(|s, _, _, cx| {
                s.more = !s.more;
                cx.notify()
            }));
        v_flex()
            .flex_none()
            .gap_2()
            .child(line)
            .when(open, |d| d.child(self.schedule(idle, t, cx)))
    }

    fn schedule(&self, idle: bool, t: &AppTheme, cx: &mut Context<Self>) -> gpui::Div {
        let editor = cx.weak_entity();
        let minutes = self.minutes;
        let shown = every(minutes);
        let period = picker("schedule", Shown::plain(shown), !idle, t).dropdown_menu(
            move |mut menu, _, _| {
                for m in PERIODS {
                    menu = choice(
                        menu,
                        &editor,
                        &m.to_string(),
                        every(m).into(),
                        &minutes.to_string(),
                        |e, v, _, cx| {
                            e.minutes = v.parse().unwrap_or_default();
                            e.touched(cx);
                        },
                    );
                }
                menu
            },
        );
        let name = match self.name.read(cx).value() {
            name if name.is_empty() => "name".into(),
            name => name,
        };
        let also =
            format!("Also available as /{name} in Claude Code and Antigravity, ${name} in Codex");
        v_flex()
            .flex_none()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(label("Schedule", t))
                    .child(div().w(t.scaled(156.)).flex_none().child(period))
                    .child(div().flex_1())
                    .child(div().text_size(t.ui_text()).child("Use in other CLIs"))
                    .child(
                        Switch::new("other-clis")
                            .small()
                            .checked(self.global)
                            .disabled(!idle)
                            .on_click(cx.listener(|s, on: &bool, _, cx| {
                                s.global = *on;
                                s.touched(cx);
                            })),
                    ),
            )
            // Under the switch it explains.
            .child(h_flex().justify_end().child(label(also, t)))
            .when(minutes > 0, |d| {
                let now = now_secs() as i64;
                // What a saved schedule has done; a new or changed one starts from now.
                let story = self
                    .original
                    .as_ref()
                    .filter(|s| {
                        s.schedule.minutes == minutes
                            && s.schedule.task == self.task.read(cx).value().trim()
                    })
                    .and_then(|s| schedule_story(&s.schedule, self.timing, now));
                let story = story.unwrap_or_else(|| {
                    format!(
                        "Next run at {}, while GitViber is open.",
                        clock_time(now + i64::from(minutes) * 60, now)
                    )
                });
                d.child(label("Task to repeat", t))
                    .child(
                        Textarea::new(&self.task)
                            .small()
                            .h(t.scaled(62.))
                            .disabled(!idle),
                    )
                    .child(match self.error_for(Field::Task) {
                        Some(why) => problem_line(why, t),
                        None => label(story, t),
                    })
            })
    }

    /// The running or finished test, above the footer.
    fn test_area(&self, t: &AppTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let testing = matches!(self.busy, Some((Action::Test, _)));
        let area = v_flex()
            .id("agent-test-result")
            .debug_selector(|| "agent-test-result".into())
            .flex_none()
            .max_h(t.scaled(120.))
            .overflow_y_scroll()
            .gap_1()
            .text_size(t.ui_text());
        if testing {
            return Some(
                area.child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .child(label("Testing…", t))
                        .child(
                            Button::new("stop-test")
                                .ghost()
                                .xsmall()
                                .label("Stop")
                                .on_click(cx.listener(|s, _, _, cx| s.stop(cx))),
                        ),
                )
                .into_any_element(),
            );
        }
        let tested = self.tested.as_ref()?;
        let (icon, color, headline, text) = match &tested.result {
            Ok(answer) => (
                IconName::CircleCheck,
                t.added,
                format!("Works · {:.1} s", tested.seconds),
                answer.clone(),
            ),
            Err(why) => (
                IconName::CircleX,
                t.destructive,
                "It didn't work".to_string(),
                why.clone(),
            ),
        };
        let failed = tested.result.is_err();
        let copy = text.clone();
        Some(
            area.child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(div().font_weight(t.medium()).child(headline))
                    .child(div().flex_1())
                    .child(
                        Button::new("copy-test")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .label("Copy")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()))
                            }),
                    ),
            )
            .child(div().flex_none().child(answer_text(text, failed, cx)))
            .into_any_element(),
        )
    }

    fn footer(&self, t: &AppTheme, cx: &mut Context<Self>) -> gpui::Div {
        let row = h_flex()
            .flex_none()
            .pt_3()
            .gap_2()
            .border_t_1()
            .border_color(t.border);
        if let Some(ask) = self.ask {
            let name = self.original.as_ref().map(|s| s.name.clone());
            let (question, keep, go) = match ask {
                Ask::Discard => ("Discard changes?".to_string(), "Keep Editing", "Discard"),
                Ask::Delete => (
                    format!(
                        "Delete {} with its instructions and schedule?",
                        name.unwrap_or_default()
                    ),
                    "Keep",
                    "Delete",
                ),
            };
            return row
                .debug_selector(|| "agent-confirm".into())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(t.ui_text())
                        .child(question),
                )
                .child(
                    Button::new("keep")
                        .small()
                        .label(keep)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.ask = None;
                            cx.notify()
                        })),
                )
                .child(
                    Button::new("confirm")
                        .small()
                        .danger()
                        .label(go)
                        .disabled(self.busy.is_some())
                        .on_click(cx.listener(move |s, _, window, cx| match ask {
                            Ask::Discard => cx.emit(EditorEvent::Close),
                            Ask::Delete => s.delete(window, cx),
                        })),
                );
        }
        let idle = self.busy.is_none();
        row.child(
            Button::new("test-agent")
                .small()
                .label("Test")
                .tooltip("Sends a live request: it uses your provider's credits")
                .disabled(!idle)
                .on_click(cx.listener(|s, _, window, cx| s.submit(Action::Test, window, cx))),
        )
        .child(div().flex_1())
        .child(
            Button::new("cancel-agent")
                .small()
                .label("Cancel")
                .on_click(cx.listener(|s, _, _, cx| {
                    if s.may_close(cx) {
                        cx.emit(EditorEvent::Close)
                    }
                })),
        )
        .child(
            Button::new("save-agent")
                .primary()
                .small()
                .label("Save")
                .tooltip(if cfg!(target_os = "macos") {
                    "⌘↵"
                } else {
                    "Ctrl+Enter"
                })
                .disabled(!idle)
                .on_click(cx.listener(|s, _, window, cx| s.save(window, cx))),
        )
    }
}

impl Render for AgentEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme().clone();
        let idle = self.busy.is_none();
        let view = window.viewport_size().height;
        // The window less the dialog's margins, title and padding.
        let room = (view - t.scaled(TOP + 98.)).max(t.scaled(220.));
        // The instructions take what the other rows leave, within reason.
        let rest = if self.more { TOP + 420. } else { TOP + 350. };
        let tall = (view - t.scaled(rest))
            .max(t.scaled(180.))
            .min(t.scaled(320.));
        let identity = self.identity(idle, &t, cx);
        let brain = self.brain(idle, &t, cx);
        let instructions = self.instructions(tall, &t, cx);
        let more = self.more_options(idle, &t, cx);
        let tested = self.test_area(&t, cx);
        let footer = self.footer(&t, cx);
        tab_moves_on(v_flex())
            .id("agent-editor")
            .debug_selector(|| "agent-editor".into())
            .w_full()
            .max_h(room)
            .gap_3()
            // ⌘↵ saves from any field, before the field takes it as a line break.
            .capture_action(cx.listener(|s, enter: &Enter, window, cx| {
                if enter.secondary {
                    cx.stop_propagation();
                    s.save(window, cx);
                }
            }))
            .on_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, window, cx| {
                if e.keystroke.key == "enter" && e.keystroke.modifiers.secondary() {
                    cx.stop_propagation();
                    s.save(window, cx);
                }
            }))
            // The mouse's back button is Esc.
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|s, _, _, cx| {
                    cx.stop_propagation();
                    if s.may_close(cx) {
                        cx.emit(EditorEvent::Close)
                    }
                }),
            )
            .child(
                v_flex()
                    .id("agent-editor-body")
                    .min_h_0()
                    .flex_shrink(1.)
                    .overflow_y_scroll()
                    .gap_3()
                    .child(identity)
                    .child(brain)
                    .child(instructions)
                    .child(more)
                    .children(
                        self.error_for(Field::Other)
                            .map(|why| problem_line(why, &t).flex_none()),
                    ),
            )
            .children(tested)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::translator;
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use gpui_kit::base::Root;

    fn sidebar(cx: &mut TestAppContext) -> (Entity<SessionsSidebar>, &mut VisualTestContext) {
        gitviber_ui::test_support::config_dir("agent-editor");
        cx.update(|cx| {
            gpui_kit::init(cx);
            gitviber_ui::test_support::install_theme(cx);
            crate::init(cx);
        });
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let sidebar = cx.new(|cx| SessionsSidebar::new(window, cx));
            made = Some(sidebar.clone());
            Root::new(sidebar, window, cx)
        });
        cx.run_until_parked();
        (made.unwrap(), cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|w, cx| w.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn editor(
        sidebar: &Entity<SessionsSidebar>,
        cx: &mut VisualTestContext,
    ) -> Option<Entity<AgentEditor>> {
        sidebar.read_with(cx, |s, _| s.studio.editor.as_ref().map(|e| e.0.clone()))
    }

    fn open(
        sidebar: &Entity<SessionsSidebar>,
        skill: Option<Skill>,
        cx: &mut VisualTestContext,
    ) -> Entity<AgentEditor> {
        sidebar.update_in(cx, |s, w, cx| s.edit_skill(skill, w, cx));
        draw(cx);
        editor(sidebar, cx).unwrap()
    }

    fn dialog_up(cx: &mut VisualTestContext) -> bool {
        cx.update(|w, cx| w.has_active_dialog(cx))
    }

    const SAVE: &str = if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };

    #[gpui::test]
    fn an_old_agy_id_opens_split_and_unchanged(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let view = open(&sidebar, Some(translator()), cx);
        view.update(cx, |e, cx| {
            assert_eq!(e.provider, "agy");
            assert_eq!(e.model, "gemini-4-neon");
            assert_eq!(e.effort, "medium");
            assert!(e.global);
            assert_eq!(e.body.read(cx).value().to_string(), translator().body);
            assert_eq!(e.fields(cx), e.initial, "opening changes nothing");
        });
        // Untouched, Esc closes it at once.
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(!dialog_up(cx));
        assert!(editor(&sidebar, cx).is_none());
    }

    #[gpui::test]
    fn typed_text_is_never_lost_without_asking(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let view = open(&sidebar, None, cx);
        // The name has the focus, and is made a usable one as it's typed.
        cx.simulate_input("My Agent");
        view.update(cx, |e, cx| {
            assert_eq!(e.name.read(cx).value().as_ref(), "my-agent")
        });
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(dialog_up(cx));
        assert!(cx.debug_bounds("agent-confirm").is_some());
        // A second Esc keeps editing, as does a click outside, which asks again.
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("agent-confirm").is_none());
        assert!(dialog_up(cx));
        let body = cx.debug_bounds("agent-editor").unwrap();
        cx.simulate_click(
            gpui::point(body.left() - px(60.), body.bottom()),
            Modifiers::default(),
        );
        draw(cx);
        assert!(dialog_up(cx));
        assert_eq!(view.read_with(cx, |e, _| e.ask), Some(Ask::Discard));
        view.update(cx, |e, cx| {
            assert_eq!(e.name.read(cx).value().as_ref(), "my-agent");
            // Discard is the button's alone.
            cx.emit(EditorEvent::Close);
        });
        draw(cx);
        assert!(!dialog_up(cx));
    }

    #[gpui::test]
    fn save_is_cmd_enter_and_points_at_the_first_problem(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let view = open(&sidebar, None, cx);
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert!(view.read_with(cx, |e, _| e.error.is_none()), "Enter alone");
        assert!(dialog_up(cx));
        cx.simulate_keystrokes(SAVE);
        draw(cx);
        view.read_with(cx, |e, _| {
            assert_eq!(e.error.as_ref().unwrap().0, Field::Name)
        });
        assert!(cx.debug_bounds("agent-editor-error").is_some());
        cx.simulate_input("helper");
        cx.simulate_keystrokes(SAVE);
        view.read_with(cx, |e, _| {
            assert_eq!(e.error.as_ref().unwrap().0, Field::Instructions)
        });
        // The focus went there; Enter types, ⌘↵ adds no line.
        cx.simulate_input("one");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("two");
        // Tab moves on from the instructions rather than indenting them.
        cx.simulate_keystrokes("tab");
        draw(cx);
        view.update_in(cx, |e, window, cx| {
            assert_eq!(e.body.read(cx).value().as_ref(), "one\ntwo");
            assert!(!e.body.focus_handle(cx).is_focused(window));
            e.minutes = 15;
        });
        cx.simulate_keystrokes(SAVE);
        view.update(cx, |e, cx| {
            assert_eq!(e.body.read(cx).value().as_ref(), "one\ntwo");
            assert_eq!(e.error.as_ref().unwrap().0, Field::Task);
        });
    }

    #[gpui::test]
    fn saving_a_new_agent_opens_its_task_field(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let view = open(&sidebar, None, cx);
        view.update(cx, |e, cx| {
            e.provider = "claude".into();
            cx.notify();
        });
        cx.simulate_input("helper");
        view.update_in(cx, |e, window, cx| {
            e.body.focus_handle(cx).focus(window, cx)
        });
        cx.simulate_input("Help.");
        cx.simulate_keystrokes(SAVE);
        draw(cx);
        assert!(!dialog_up(cx));
        cx.simulate_input("the task");
        let task = sidebar.read_with(cx, |s, cx| {
            s.studio
                .composer
                .as_ref()
                .map(|c| (c.skill.name.clone(), c.input.read(cx).value().to_string()))
        });
        assert_eq!(task, Some(("helper".into(), "the task".into())));
    }

    #[gpui::test]
    fn a_rewrite_can_be_undone(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let view = open(&sidebar, Some(translator()), cx);
        let rewrite = |e: &mut AgentEditor, window: &mut Window, cx: &mut Context<AgentEditor>| {
            // As a run in progress leaves it.
            e.busy = Some((Action::Draft, Task::ready(())));
            e.done(
                Action::Draft,
                Ok("Rewritten by the model".into()),
                1.,
                window,
                cx,
            );
            assert_eq!(e.body.read(cx).value().as_ref(), "Rewritten by the model");
        };
        view.update_in(cx, |e, window, cx| {
            rewrite(e, window, cx);
            e.undo_rewrite(window, cx);
            assert_eq!(e.body.read(cx).value().to_string(), translator().body);
            assert!(e.undo.is_none());
            rewrite(e, window, cx);
        });
        draw(cx);
        // Typing on top keeps what was typed: only the field's own undo goes back then.
        cx.simulate_input("!");
        view.read_with(cx, |e, _| assert!(e.undo.is_none()));
    }

    #[gpui::test]
    fn picking_a_model_stores_its_provider(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let view = open(&sidebar, None, cx);
        view.update_in(cx, |e, window, cx| {
            assert_eq!(e.provider, "");
            e.set_model("sonnet".into(), cx);
            assert_eq!(e.provider, "claude", "the global command's");
            e.effort = "max".into();
            e.set_model("haiku".into(), cx);
            assert_eq!(e.effort, "", "haiku has no max");
            e.set_provider("agy".into(), window, cx);
            assert_eq!((e.model.as_str(), e.effort.as_str()), ("", ""));
            e.type_model(window, cx);
            assert_eq!(e.picked_model(cx), "gemini-4-neon");
        });
        draw(cx);
    }

    #[gpui::test]
    fn delete_asks_first(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let view = open(&sidebar, Some(translator()), cx);
        view.update_in(cx, |e, window, cx| {
            e.ask_delete(cx);
            // ⌘↵ must not answer it.
            e.save(window, cx);
            assert!(e.busy.is_none() && !e.can_delete());
        });
        draw(cx);
        assert!(cx.debug_bounds("agent-confirm").is_some());
    }

    /// A name and one sentence are enough, whatever the Commit Messages command is, and the
    /// rarely used choices stay out of sight until one is in use.
    #[gpui::test]
    fn a_new_agent_works_as_it_stands(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let view = open(&sidebar, None, cx);
        view.read_with(cx, |e, _| assert!(!e.more && e.provider.is_empty()));
        cx.simulate_keystrokes("escape");
        draw(cx);
        cx.update(|_, cx| Settings::update(cx, |s| s.suggest_command = "my-own-tool".into()));
        let view = open(&sidebar, None, cx);
        view.update(cx, |e, cx| {
            assert_eq!(e.provider, "claude");
            assert!(e.skill(cx).config(Settings::get(cx)).is_ok());
        });
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(
            !dialog_up(cx),
            "the preselected provider isn't an unsaved change"
        );
        let view = open(&sidebar, Some(translator()), cx);
        view.read_with(cx, |e, _| assert!(e.more, "it's shared with other CLIs"));
    }

    #[gpui::test]
    fn the_editor_gives_back_what_it_holds(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        // Once first: what the dialog layer makes and keeps.
        open(&sidebar, None, cx);
        cx.simulate_keystrokes("escape");
        draw(cx);
        let before = cx.update(|_, cx| cx.leak_detector_snapshot());
        for _ in 0..10 {
            let view = open(&sidebar, Some(translator()), cx);
            let weak = view.downgrade();
            drop(view);
            cx.simulate_keystrokes("escape");
            draw(cx);
            assert!(weak.upgrade().is_none());
        }
        cx.update(|_, cx| cx.assert_no_new_leaks(&before));
    }
    /// A saved agent that no CLI runs and no other folder links to.
    fn saved(name: &str, sidebar: &Entity<SessionsSidebar>, cx: &mut VisualTestContext) -> Skill {
        let mut skill = translator();
        skill.name = name.into();
        skill.global = false;
        skill.save(None).unwrap();
        sidebar.update(cx, |s, cx| s.load_skills(cx));
        draw(cx);
        skill
    }

    #[gpui::test]
    fn a_rows_chip_edits_without_opening_the_composer(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        saved("row-chip", &sidebar, cx);
        let row = cx.debug_bounds("agent-row-0").unwrap();
        // The pencil, at the row's end once the pointer is on it.
        let pencil = gpui::point(row.right() - px(16.), row.center().y);
        cx.simulate_mouse_move(pencil, None, Modifiers::default());
        draw(cx);
        cx.simulate_click(pencil, Modifiers::default());
        draw(cx);
        assert!(dialog_up(cx));
        let view = editor(&sidebar, cx).unwrap();
        view.read_with(cx, |e, _| {
            assert_eq!(e.original.as_ref().unwrap().name, "row-chip")
        });
        sidebar.read_with(cx, |s, _| assert!(s.studio.composer.is_none()));
    }

    #[gpui::test]
    fn a_file_gitviber_cant_use_is_listed_with_its_reason(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let folder = gitviber_ui::store::config_dir()
            .join("agents")
            .join("broken");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), "written by hand").unwrap();
        sidebar.update(cx, |s, cx| s.load_skills(cx));
        draw(cx);
        assert!(cx.debug_bounds("broken-agent-0").is_some());
        sidebar.read_with(cx, |s, _| {
            assert!(s.studio.list.is_empty());
            assert_eq!(s.studio.broken[0].name, "broken");
            assert!(s.studio.broken[0].why.contains("didn't write"));
        });
    }

    #[gpui::test]
    fn back_goes_one_step_and_keeps_what_was_typed(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        let skill = saved("go-back", &sidebar, cx);
        sidebar.update_in(cx, |s, w, cx| s.compose(skill.clone(), w, cx));
        draw(cx);
        cx.simulate_input("half a task");
        // The editor opened from the composer: Esc leaves only the editor.
        open(&sidebar, Some(skill.clone()), cx);
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(!dialog_up(cx));
        sidebar.read_with(cx, |s, _| assert!(s.studio.composer.is_some()));
        // The focus is back in the task, and the next Esc leaves the composer.
        cx.simulate_keystrokes("escape");
        draw(cx);
        sidebar.read_with(cx, |s, _| assert!(s.studio.composer.is_none()));
        // So does the mouse's back button, and the text is still there.
        sidebar.update_in(cx, |s, w, cx| s.compose(skill.clone(), w, cx));
        draw(cx);
        let header = cx.debug_bounds("agent-header").unwrap();
        cx.simulate_mouse_down(
            header.center(),
            MouseButton::Navigate(NavigationDirection::Back),
            Modifiers::default(),
        );
        draw(cx);
        sidebar.read_with(cx, |s, _| assert!(s.studio.composer.is_none()));
        sidebar.update_in(cx, |s, w, cx| s.compose(skill.clone(), w, cx));
        sidebar.read_with(cx, |s, cx| {
            let c = s.studio.composer.as_ref().unwrap();
            assert_eq!(c.input.read(cx).value().as_ref(), "half a task");
        });
        // And in the editor.
        open(&sidebar, Some(skill), cx);
        let body = cx.debug_bounds("agent-editor").unwrap();
        cx.simulate_mouse_down(
            body.center(),
            MouseButton::Navigate(NavigationDirection::Back),
            Modifiers::default(),
        );
        draw(cx);
        assert!(!dialog_up(cx));
    }

    #[gpui::test]
    fn cmd_enter_runs_the_composed_task_and_keeps_its_text(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(cx);
        // A custom global command answers no agent, so nothing is really started.
        cx.update(|_, cx| Settings::update(cx, |s| s.suggest_command = "my-own-tool".into()));
        let mut skill = translator();
        skill.provider.clear();
        skill.model.clear();
        skill.effort.clear();
        sidebar.update_in(cx, |s, w, cx| s.compose(skill, w, cx));
        draw(cx);
        cx.simulate_input("Say hi");
        cx.simulate_keystrokes(SAVE);
        draw(cx);
        sidebar.read_with(cx, |s, cx| {
            let c = s.studio.composer.as_ref().unwrap();
            assert_eq!(c.input.read(cx).value().as_ref(), "Say hi");
        });
        cx.update(|_, cx| {
            let job = cx.global::<super::super::runs::Jobs>().get("translator");
            let answer = job.unwrap().answer().unwrap();
            assert!(
                answer.as_ref().unwrap_err().contains("custom"),
                "{answer:?}"
            );
        });
    }
}
