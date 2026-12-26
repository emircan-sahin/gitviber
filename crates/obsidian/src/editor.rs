//! A vault file's text in gpui-component's code editor, saved back through core with ⌘S and its
//! own line endings. What's typed is compared with the file as it was read (`base`): typing
//! undone is clean again, and a save first checks the disk still has `base`, else asks before
//! overwriting what Obsidian or a sync wrote meanwhile. Unsaved typing is kept in the vault edits
//! store when the view goes and at quit. Read-only for what can't be written back as it was
//! (lossy text, mixed line endings), as the repo's code view.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gitviber_core::{Core, api};
use gitviber_files::code::{OnDisk, indent};
use gitviber_files::text;
use gitviber_ui::ActiveAppTheme as _;
use gitviber_ui::keymap::{editor, file};
use gitviber_ui::memory::Live;
use gitviber_ui::settings::PinchZoom;
use gitviber_ui::workspace::{SaveDone, Toast, Workspace};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Editor, EditorState, InputEvent, TabSize};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, PinchEvent, Render, Styled as _,
    Subscription, Task, WeakEntity, Window, div, prelude::FluentBuilder as _, relative,
};

use crate::edits::{self, Edit};

/// Past this the text isn't parsed for colors or folds.
const MAX_HIGHLIGHT_BYTES: usize = 2_000_000;
/// Typing goes to the edits store once it pauses this long.
const KEEP_AFTER: Duration = Duration::from_millis(500);

pub enum EditorEvent {
    DirtyChanged,
    /// Written to disk: the text as it now is there.
    Saved(Arc<str>),
    /// The note is under this path now, found as it was saved: the tab follows.
    Moved(String),
}

pub struct NoteEditor {
    workspace: WeakEntity<Workspace>,
    core: Arc<Core>,
    vault: String,
    path: String,
    state: Entity<EditorState>,
    /// The file as it was read or last saved, as it holds it (its line endings on).
    base: Arc<str>,
    lossy: bool,
    readonly: bool,
    crlf: bool,
    /// Spaces a level the text is indented with that show 4 wide (`indent::widen`); 0: as it is.
    wide: usize,
    dirty: bool,
    /// How the file on disk stands against the typing (the header says so).
    disk: OnDisk,
    /// The edits store has this view's typing.
    kept: bool,
    /// A write is on its way, of this text: its change on disk isn't someone else's.
    saving: Option<Arc<str>>,
    /// ⌘S came during it: what's typed since is written next, and answers these.
    again: Option<Vec<SaveDone>>,
    /// What was typed was dropped (Don't Save): it isn't kept as the view goes.
    forgotten: bool,
    focus: FocusHandle,
    pinch: PinchZoom,
    _change: Subscription,
    _keep_on_exit: [Subscription; 2],
    _save: Task<()>,
    _keep: Task<()>,
    _live: Live,
}

impl EventEmitter<EditorEvent> for NoteEditor {}

/// What came of a write.
enum Written {
    Done,
    /// The file has another text than the typing began from.
    Changed,
    /// The note was moved here meanwhile; nothing was written.
    Moved(String),
}

fn readonly_for(lossy: bool, text: &str) -> bool {
    lossy || !text::keeps_line_endings(text)
}

/// A file's text as the editor holds it: lines joined with \n (the file's \r\n goes back on at
/// save), its indentation widened by `wide`.
fn held(text: &str, crlf: bool, wide: usize) -> String {
    let text = if crlf {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    };
    if wide > 0 {
        indent::widen(&text, wide)
    } else {
        text
    }
}

impl NoteEditor {
    /// `text`: the file as read; `lossy`: that isn't the file's own bytes, so it's never written
    /// back. Typing kept from before (edits store) comes back over it.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workspace: WeakEntity<Workspace>,
        vault: String,
        path: String,
        text: String,
        lossy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let kept = (!readonly_for(lossy, &text))
            .then(|| edits::get(&vault, &path, cx))
            .flatten()
            .filter(|e| text::keeps_line_endings(&e.text));
        let was_kept = kept.is_some();
        let (shown, base, disk) = match kept {
            // The file has come to hold what was typed: nothing is unsaved.
            Some(Edit { text: typed, .. }) if typed == text => (typed, text, OnDisk::Same),
            Some(Edit { text: typed, base }) => {
                let disk = if base == text {
                    OnDisk::Same
                } else {
                    OnDisk::Changed
                };
                (typed, base, disk)
            }
            None => (text.clone(), text, OnDisk::Same),
        };
        let big = shown.len() > MAX_HIGHLIGHT_BYTES;
        let language = if big {
            "text"
        } else {
            gitviber_files::language::language_for(&path, Some(&shown))
        };
        let readonly = readonly_for(lossy, &shown);
        let crlf = text::uses_crlf(&shown);
        let unit = text::indent_unit(&shown);
        // 2-space levels show 4 wide, as in the code view; saves get the file's own back.
        let wide = indent::indent_unit([shown.as_str()]);
        let wrap = gitviber_ui::Settings::get(cx).word_wrap;
        let dirty = shown != base;
        let value = held(&shown, crlf, wide);
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .folding(!big)
                .soft_wrap(wrap)
                .tab_size(TabSize {
                    tab_size: if wide > 0 || unit == 0 {
                        indent::TAB
                    } else {
                        unit
                    },
                    hard_tabs: false,
                })
                .default_value(value)
        });
        if readonly {
            state.update(cx, |s, cx| s.set_readonly(true, cx));
        }
        let change = cx.subscribe(&state, |this: &mut Self, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.typed(cx);
            }
        });
        // What's typed and not saved outlives the view: its tab closing, a repo switch, a quit.
        let keep_on_exit = [
            cx.on_release(|this, cx| this.keep(usize::MAX, cx)),
            cx.on_app_quit(|this, cx| {
                this.keep(usize::MAX, cx);
                gitviber_ui::store::flush(cx);
                async {}
            }),
        ];
        NoteEditor {
            workspace,
            core: gitviber_ui::core(cx),
            vault,
            path,
            state,
            base: base.into(),
            lossy,
            readonly,
            crlf,
            wide,
            dirty,
            disk,
            kept: was_kept,
            saving: None,
            again: None,
            forgotten: false,
            focus: cx.focus_handle(),
            pinch: PinchZoom::new(),
            _change: change,
            _keep_on_exit: keep_on_exit,
            _save: Task::ready(()),
            _keep: Task::ready(()),
            _live: Live::new("NoteEditor"),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// How the file on disk stands against what's typed.
    pub fn on_disk(&self) -> OnDisk {
        self.disk
    }

    pub(crate) fn set_on_disk(&mut self, disk: OnDisk, cx: &mut Context<Self>) {
        if disk != self.disk {
            self.disk = disk;
            cx.emit(EditorEvent::DirtyChanged);
            cx.notify();
        }
    }

    /// The note is under `path` now: a save writes there, and what's kept goes along.
    pub(crate) fn moved_to(&mut self, path: String, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.kept) {
            edits::set(&self.vault, &self.path, None, cx);
        }
        self.path = path;
        self.keep(usize::MAX, cx);
        self.set_on_disk(OnDisk::Same, cx);
    }

    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// The file as it was read or last saved.
    pub fn base(&self) -> Arc<str> {
        self.base.clone()
    }

    pub fn editor_focus(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).focus_handle(cx)
    }

    /// The text as the file would hold it (its indentation and line endings back on).
    pub fn content(&self, cx: &App) -> String {
        let text = indent::narrow(&self.state.read(cx).text().to_string(), self.wide);
        if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text
        }
    }

    /// Something was typed (or undone): dirty while it differs from the file as read.
    fn typed(&mut self, cx: &mut Context<Self>) {
        self.forgotten = false;
        let dirty = self.content(cx) != *self.base;
        if dirty != self.dirty {
            self.dirty = dirty;
            cx.emit(EditorEvent::DirtyChanged);
        }
        self._keep = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEEP_AFTER).await;
            _ = this.update(cx, |this, cx| this.keep(edits::MAX_PAUSE_BYTES, cx));
        });
        cx.notify();
    }

    /// Types `text` over everything inside the caller's update, for tests that need typing and
    /// saves without the executor running between them.
    #[cfg(test)]
    pub(crate) fn type_now(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.state.update(cx, |s, cx| s.set_value(text, window, cx));
        self.typed(cx);
    }

    /// Puts what's typed in the edits store, unless it's past `max` bytes; or, with nothing
    /// unsaved, takes out what this view put there. Only that: another view of the note may have
    /// typing of its own.
    fn keep(&mut self, max: usize, cx: &mut App) {
        if self.readonly || self.forgotten {
            return;
        }
        let text = self.content(cx);
        if text == *self.base {
            if std::mem::take(&mut self.kept) {
                edits::set(&self.vault, &self.path, None, cx);
            }
            return;
        }
        if text.len() + self.base.len() > max {
            return;
        }
        let edit = Edit {
            text,
            base: self.base.to_string(),
        };
        self.kept = true;
        edits::set(&self.vault, &self.path, Some(edit), cx);
    }

    /// The file was read again (it changed on disk): shown as it is now unless there's typing,
    /// which stays (a save then asks). `lossy` is the new read's.
    pub fn file_changed(
        &mut self,
        text: &str,
        lossy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lossy = lossy;
        let same = self.dirty && self.content(cx) == text;
        if same {
            // What's typed is what's on disk now.
            self.base = text.into();
            self.dirty = false;
            self.keep(usize::MAX, cx);
        }
        let ours = self.saving.as_deref() == Some(text);
        let disk = if self.dirty && *self.base != *text && !ours {
            OnDisk::Changed
        } else {
            OnDisk::Same
        };
        if same || disk != self.disk {
            self.disk = disk;
            cx.emit(EditorEvent::DirtyChanged);
        }
        if !self.dirty {
            if self.content(cx) != text {
                self.crlf = text::uses_crlf(text);
                // Kept as shown before: the Tab key's step stays, and it saves back exactly.
                let value = held(text, self.crlf, self.wide);
                // set_value says nothing of its own: it isn't typing.
                self.state
                    .update(cx, |s, cx| s.set_value(value, window, cx));
            }
            self.base = text.into();
        }
        let readonly = readonly_for(self.lossy, &self.content(cx));
        if readonly != self.readonly {
            self.readonly = readonly;
            self.state.update(cx, |s, cx| s.set_readonly(readonly, cx));
        }
        cx.notify();
    }

    /// Drops what's typed for good (Don't Save): out of the edits store, and not kept again as
    /// the view goes. Typing after it is kept as any is.
    pub fn forget(&mut self, cx: &mut Context<Self>) {
        self.forgotten = true;
        self.dirty = false;
        self.disk = OnDisk::Same;
        self.kept = false;
        self._keep = Task::ready(());
        edits::set(&self.vault, &self.path, None, cx);
        cx.emit(EditorEvent::DirtyChanged);
        cx.notify();
    }

    /// ⌘S: writes what's typed, unless the file changed on disk since it was read (then it asks).
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_then(None, window, cx);
    }

    /// `save`, answering `done` (true once written) for the ask before edits would be lost.
    pub fn save_then(
        &mut self,
        done: Option<SaveDone>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.readonly || (!self.dirty && self.saving.is_none()) {
            if let Some(done) = done {
                done.done(!self.dirty);
            }
            return;
        }
        // Another ⌘S waits for the write on its way rather than racing it.
        if self.saving.is_some() {
            self.again.get_or_insert_default().extend(done);
            return;
        }
        self.write(false, done.into_iter().collect(), window, cx);
    }

    fn write(
        &mut self,
        force: bool,
        done: Vec<SaveDone>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keep(usize::MAX, cx);
        let content = self.content(cx);
        let saved: Arc<str> = content.as_str().into();
        let expected = self.base.clone();
        let (core, vault, path) = (self.core.clone(), self.vault.clone(), self.path.clone());
        self.saving = Some(saved.clone());
        self._save = cx.spawn_in(window, async move |this, cx| {
            let written = cx
                .background_spawn(async move {
                    // Cut short by a crash, the text is still in the edits store.
                    edits::settle();
                    let now = api::obsidian::vault_read_file(&core, vault.clone(), path.clone())?;
                    if !now.exists {
                        // Moved by Obsidian or a sync: written there, not as a second note here.
                        let moved = api::obsidian::vault_moved_file(
                            &core,
                            vault.clone(),
                            path.clone(),
                            expected.to_string(),
                            vec![],
                        );
                        if let Ok(Some(moved)) = moved {
                            return Ok(Written::Moved(moved));
                        }
                        return api::obsidian::vault_restore_file(&core, vault, path, content)
                            .map(|()| Written::Done);
                    }
                    // Obsidian or a sync may have written it meanwhile: its change would be lost.
                    if !force && (now.lossy || now.text != *expected) {
                        return Ok(Written::Changed);
                    }
                    api::obsidian::vault_write_file(&core, vault, path, content)
                        .map(|()| Written::Done)
                })
                .await;
            _ = this.update_in(cx, |this, window, cx| {
                this.saving = None;
                let again = this.again.take();
                match written {
                    Ok(Written::Done) => {
                        this.base = saved.clone();
                        this.disk = OnDisk::Same;
                        // Typing during the write stays unsaved.
                        this.dirty = this.content(cx) != *this.base;
                        this.keep(usize::MAX, cx);
                        cx.emit(EditorEvent::Saved(saved));
                        cx.emit(EditorEvent::DirtyChanged);
                        cx.notify();
                        done.into_iter().for_each(|d| d.done(true));
                        match again {
                            Some(waiting) if this.dirty => this.write(false, waiting, window, cx),
                            Some(waiting) => waiting.into_iter().for_each(|d| d.done(true)),
                            None => {}
                        }
                    }
                    Ok(Written::Moved(path)) => {
                        this.moved_to(path.clone(), cx);
                        cx.emit(EditorEvent::Moved(path));
                        let done = done
                            .into_iter()
                            .chain(again.into_iter().flatten())
                            .collect();
                        this.write(false, done, window, cx);
                    }
                    Ok(Written::Changed) => {
                        this.set_on_disk(OnDisk::Changed, cx);
                        let done = done
                            .into_iter()
                            .chain(again.into_iter().flatten())
                            .collect();
                        this.ask_overwrite(done, window, cx);
                    }
                    Err(e) => {
                        _ = this.workspace.update(cx, |ws, cx| {
                            ws.toast(Toast::error(e).title("Could not save"), cx)
                        });
                    }
                }
            });
        });
    }

    fn ask_overwrite(&mut self, done: Vec<SaveDone>, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let name = self
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&self.path)
            .to_string();
        // Answered by the button chosen; a dialog closed otherwise drops it, which is a no.
        let done = Rc::new(RefCell::new(done));
        let no = done.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (weak, done, no) = (weak.clone(), done.clone(), no.clone());
            alert
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .title("Changed on disk")
                .description(format!(
                    "{name} changed on disk since you started editing it. Overwrite it with your edits?"
                ))
                .ok_text("Overwrite")
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let done = done.take();
                    weak.update(cx, |this, cx| this.write(true, done, window, cx)).ok();
                    true
                })
                .on_cancel(move |_, _, _| {
                    no.take().into_iter().for_each(|d| d.done(false));
                    true
                })
        });
    }
}

impl Render for NoteEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme();
        div()
            .id("vault-code")
            .key_context("CodeView")
            .track_focus(&self.focus)
            .size_full()
            .bg(t.code(t.background))
            .map(|el| gitviber_files::code::indent_clipboard(el, &self.state, self.wide))
            .on_action(cx.listener(|this, _: &file::Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &editor::Find, _, cx| {
                this.state.update(cx, |s, cx| s.open_search(false, cx))
            }))
            .on_action(cx.listener(|_, _: &editor::ToggleWrap, _, cx| {
                gitviber_ui::Settings::update(cx, |s| s.word_wrap = !s.word_wrap);
            }))
            .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                cx.stop_propagation();
                let dir = this.pinch.step(e);
                if dir != 0 {
                    gitviber_ui::Settings::step_code_font(cx, dir);
                }
            }))
            .child(
                Editor::new(&self.state)
                    .size_full()
                    .bordered(false)
                    .appearance(false)
                    .font_family(t.fonts.code.clone())
                    .text_size(t.fonts.code_size)
                    .line_height(relative(t.fonts.code_line_height)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AnyView, TestAppContext};

    struct Host(Option<AnyView>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(self.0.clone())
        }
    }

    /// 2-space levels show 4 wide, as in the code view and the diff; a save, what's kept and a
    /// copy have the file's own.
    #[gpui_kit::test]
    fn two_space_levels_show_four_wide_and_save_as_they_were(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("obsidian-editor-indent");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
        });
        let file = "{\r\n  \"nodes\": [\r\n    1\r\n  ]\r\n}\r\n";
        let (host, cx) = cx.add_window_view(|_, _| Host(None));
        let editor = cx.update(|window, cx| {
            let editor = cx.new(|cx| {
                NoteEditor::new(
                    WeakEntity::new_invalid(),
                    "vault".into(),
                    "Board.canvas".into(),
                    file.into(),
                    false,
                    window,
                    cx,
                )
            });
            host.update(cx, |h, _| h.0 = Some(editor.clone().into()));
            editor
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let shown = cx.update(|_, cx| editor.read(cx).state.read(cx).text().to_string());
        assert_eq!(shown, "{\n    \"nodes\": [\n        1\n    ]\n}\n");
        assert_eq!(cx.update(|_, cx| editor.read(cx).content(cx)), file);
        assert!(!cx.update(|_, cx| editor.read(cx).is_dirty()));
        cx.update(|window, cx| {
            let state = editor.read(cx).state.clone();
            state.update(cx, |s, cx| s.set_selected_range(2..shown.len(), cx));
            editor.read(cx).editor_focus(cx).focus(window, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(gpui_kit::component::input::Copy);
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
        assert_eq!(copied.as_deref(), Some("  \"nodes\": [\n    1\n  ]\n}\n"));
    }
}
