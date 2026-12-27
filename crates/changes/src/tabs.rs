//! The center tabs of Changes' kinds: a file's unstaged, staged, conflicted or branch-review
//! diff, and a whole list as one scroll. Each follows the repo on disk, walks the Changes list
//! with J/K, marks its file viewed with V, and hands the app's diff commands to its view.

use crate::conflict::ConflictView;
use crate::panel::{self, ChangesPanel};
use crate::store;
use crate::toasts::{git_error, with_undo};
use gitviber_core::api;
use gitviber_core::git::FileChange;
use gitviber_diff::{
    Compare, DiffEvent, DiffSource, DiffView, FileFacts, LineAction, NoticeLevel, StackedDiff,
    StackedEvent, StackedFile,
};
use gitviber_ui::actions::{diff, file, review};
use gitviber_ui::kept_edits;
use gitviber_ui::memory::Live;
use gitviber_ui::workspace::{
    ChangesOf, ProjectEvent, Selection, TabHandle, TabIcon, TabItem, Toast, Workspace,
    register_opener, selection_path,
};
use gpui_kit::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Task, WeakEntity, Window, div,
};
use std::sync::Arc;

/// The kinds Changes opens.
pub fn register(cx: &mut App) {
    for kind in ["unstaged", "staged", "conflict", "branch"] {
        register_opener(cx, kind, open);
    }
    // The unstaged, staged and branch lists; a commit's or a range's list opens as
    // "changes-commit" / "changes-range", History's (Selection::opener_kind).
    register_opener(cx, "changes", open);
}

fn open(sel: &Selection, window: &mut Window, cx: &mut App) -> Option<TabHandle> {
    let workspace = Workspace::for_window(window, cx)?.downgrade();
    if !matches!(sel, Selection::Changes { .. }) && source_of(sel).is_none() {
        return None;
    }
    let sel = sel.clone();
    Some(TabHandle::new(
        cx.new(|cx| ChangeTab::new(sel, workspace, window, cx)),
    ))
}

/// What a selection compares, for the diff view.
pub fn source_of(sel: &Selection) -> Option<DiffSource> {
    let (compare, file) = match sel {
        Selection::Unstaged { file } | Selection::Conflict { file } => (Compare::Unstaged, file),
        Selection::Staged { file } => (Compare::Staged, file),
        Selection::Branch { base, file, .. } => (Compare::Base { base: base.clone() }, file),
        _ => return None,
    };
    Some(DiffSource::from_change(compare, file))
}

fn facts(f: &FileChange) -> FileFacts {
    FileFacts {
        status: f.status.clone(),
        mode: f.mode.clone(),
        submodule: f.submodule.clone(),
    }
}

enum Body {
    Diff(Entity<DiffView>),
    Stacked(Entity<StackedDiff>),
    Conflict(Entity<ConflictView>),
}

pub struct ChangeTab {
    sel: Selection,
    workspace: WeakEntity<Workspace>,
    body: Body,
    focus: FocusHandle,
    /// The worktree the tab's typing is kept under, once attached.
    root: Option<String>,
    /// `kept_edits::mark` as it was made.
    made_at: usize,
    /// Typing not written to the store yet.
    edit_pending: bool,
    /// The review notes on the diff's lines (a local diff's).
    _notes: Option<Entity<gitviber_review::DiffNotes>>,
    /// The same for Open All of the working tree or a branch: notes on any of its files.
    _stacked_notes: Option<Entity<gitviber_review::StackedNotes>>,
    _subscriptions: Vec<Subscription>,
    _load: Task<()>,
    _keep: Task<()>,
    _live: Live,
}

/// How long typing must pause before what's typed is kept for the next launch.
const KEEP_AFTER: std::time::Duration = std::time::Duration::from_millis(300);

impl ChangeTab {
    fn new(
        sel: Selection,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = vec![];
        let body = match &sel {
            Selection::Conflict { file } => {
                let code = file.conflict.clone().unwrap_or_else(|| "UU".into());
                Body::Conflict(cx.new(|cx| ConflictView::new(file.path.clone(), code, window, cx)))
            }
            Selection::Changes { .. } => {
                let view = cx.new(|cx| {
                    let mut s = StackedDiff::new(vec![], cx);
                    s.set_title(Some(sel.title()), cx);
                    s
                });
                subscriptions.push(cx.subscribe_in(
                    &view,
                    window,
                    |this, _, e: &StackedEvent, window, cx| this.stacked_event(e, window, cx),
                ));
                Body::Stacked(view)
            }
            _ => {
                let source = source_of(&sel).expect("checked by open");
                let view = cx.new(|cx| DiffView::new(source, cx));
                subscriptions.push(cx.subscribe_in(
                    &view,
                    window,
                    |this, _, e: &DiffEvent, window, cx| this.diff_event(e, window, cx),
                ));
                Body::Diff(view)
            }
        };
        // Typing still waiting for its pause goes to the store as the tab closes or the app quits.
        subscriptions.push(cx.on_release(|this, cx| this.keep_edit(cx)));
        subscriptions.push(cx.on_app_quit(|this, cx| {
            if this.edit_pending {
                this.keep_edit(cx);
                gitviber_ui::store::flush(cx);
            }
            async {}
        }));
        let tab = ChangeTab {
            sel,
            workspace,
            body,
            focus: cx.focus_handle(),
            root: None,
            made_at: kept_edits::mark(cx),
            edit_pending: false,
            _notes: None,
            _stacked_notes: None,
            _subscriptions: subscriptions,
            _load: Task::ready(()),
            _keep: Task::ready(()),
            _live: Live::new("ChangeTab"),
        };
        // Opened from inside the workspace's update: it can be read once that's done.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            this.update(cx, |this, cx| this.attach(cx)).ok();
        });
        tab
    }

    /// Follows the project's changes on disk, shows the viewed mark and the list's files, and
    /// brings back typing kept from before a restart.
    fn attach(&mut self, cx: &mut Context<Self>) {
        if let Some(project) = self
            .workspace
            .upgrade()
            .and_then(|ws| ws.read(cx).project().cloned())
        {
            let root = project.read(cx).root().to_path_buf();
            self.set_root(&root, cx);
            self._subscriptions.push(cx.subscribe(
                &project,
                |this, project, e: &ProjectEvent, cx| match e {
                    ProjectEvent::RepoChanged(change)
                        if this.root.as_deref() == Some(change.root.as_str()) =>
                    {
                        this.repo_changed(cx);
                    }
                    // By git's top level now, rather than the folder that was asked for.
                    ProjectEvent::Opened => {
                        let root = project.read(cx).root().to_path_buf();
                        this.set_root(&root, cx);
                    }
                    _ => {}
                },
            ));
        }
        self.sync_viewed(cx);
        self.repo_changed_stacked(cx);
        if let Body::Diff(view) = &self.body
            && matches!(
                self.sel,
                Selection::Unstaged { .. }
                    | Selection::Staged { .. }
                    | Selection::Branch { .. }
                    | Selection::Conflict { .. }
            )
        {
            self._notes = Some(gitviber_review::attach_notes(view, None, cx));
        }
        // On disk only: a commit's Open All has no notes store for its revision yet.
        if let Body::Stacked(view) = &self.body
            && matches!(
                self.sel,
                Selection::Changes {
                    of: ChangesOf::Unstaged | ChangesOf::Staged | ChangesOf::Branch,
                    ..
                }
            )
        {
            self._stacked_notes = Some(gitviber_review::attach_stacked_notes(view, cx));
        }
        if let (Some(root), Some(path), Body::Diff(view)) =
            (&self.root, self.sel.edit_path(), &self.body)
            && let Some(kept) = store::edit(root, &path, cx)
        {
            view.update(cx, |v, cx| v.restore_edit(kept.text, kept.base, cx));
        }
    }

    /// Core on this tab's repo, which another project may have replaced in the window.
    fn core(&self, cx: &App) -> Arc<gitviber_core::Core> {
        let core = crate::core(cx);
        match &self.root {
            Some(root) => core.at(root),
            None => core.here(),
        }
    }

    /// The tab's repo, for it and what it shows.
    fn set_root(&mut self, root: &std::path::Path, cx: &mut Context<Self>) {
        self.root = Some(root.to_string_lossy().into_owned());
        match &self.body {
            Body::Diff(v) => v.update(cx, |v, cx| v.set_root(root, cx)),
            Body::Stacked(v) => v.update(cx, |v, _| v.set_root(root)),
            Body::Conflict(v) => v.update(cx, |v, cx| v.set_root(root, cx)),
        }
    }

    fn keep_edit_soon(&mut self, cx: &mut Context<Self>) {
        self.edit_pending = true;
        self._keep = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEEP_AFTER).await;
            this.update(cx, |this, cx| this.keep_edit(cx)).ok();
        });
    }

    /// What's typed and not saved, kept under the file for the next launch; nothing once
    /// it's saved or dropped.
    fn keep_edit(&mut self, cx: &mut App) {
        if !std::mem::take(&mut self.edit_pending) {
            return;
        }
        let (Some(root), Some(path), Body::Diff(view)) =
            (&self.root, self.sel.edit_path(), &self.body)
        else {
            return;
        };
        if kept_edits::gone_since(self.made_at, root, &path, cx) {
            return;
        }
        let edit = view
            .read(cx)
            .unsaved_edit(cx)
            .map(|(text, base)| store::Edit { text, base });
        store::set_edit(root, &path, edit, cx);
    }

    fn repo_changed(&mut self, cx: &mut Context<Self>) {
        match &self.body {
            Body::Diff(v) => v.update(cx, |v, cx| v.repo_changed(cx)),
            Body::Conflict(v) => v.update(cx, |v, cx| v.repo_changed(cx)),
            Body::Stacked(_) => self.repo_changed_stacked(cx),
        }
        self.sync_viewed(cx);
    }

    /// A list's files, read again: they come and go with the work.
    fn repo_changed_stacked(&mut self, cx: &mut Context<Self>) {
        let (Body::Stacked(view), Selection::Changes { of }) = (&self.body, &self.sel) else {
            return;
        };
        let view = view.downgrade();
        let core = self.core(cx);
        let of = match of {
            ChangesOf::Unstaged => Some(false),
            ChangesOf::Staged => Some(true),
            _ => None,
        };
        let review = self
            .workspace
            .upgrade()
            .and_then(|ws| ws.read(cx).review_base().map(str::to_string));
        let workspace = self.workspace.clone();
        self._load = cx.spawn(async move |_, cx| {
            let files = cx
                .background_spawn(async move {
                    // With each file, what its diff is against: the index under an unstaged
                    // change, HEAD under a staged one; a reset moves them alone.
                    match of {
                        Some(staged) => api::changes::status(&core).map(|s| {
                            let head = s.head.clone().unwrap_or_default();
                            let (list, compare) = if staged {
                                (s.staged, Compare::Staged)
                            } else {
                                (s.unstaged, Compare::Unstaged)
                            };
                            list.into_iter()
                                .filter(|f| {
                                    f.nested.is_none() && !crate::model::list::untracked_folder(f)
                                })
                                .map(|f| {
                                    let against = if staged {
                                        head.clone()
                                    } else {
                                        f.index_oid.clone().unwrap_or_default()
                                    };
                                    (f, compare.clone(), against)
                                })
                                .collect::<Vec<_>>()
                        }),
                        None => match review {
                            Some(base) => api::changes::branch_review(&core, base).map(|r| {
                                let compare = Compare::Base {
                                    base: r.base.clone(),
                                };
                                let against = r.base.clone();
                                r.files
                                    .into_iter()
                                    .map(|f| (f, compare.clone(), against.clone()))
                                    .collect()
                            }),
                            None => Ok(vec![]),
                        },
                    }
                })
                .await;
            let Ok(files) = files else { return };
            cx.update(|cx| {
                let viewed = |sel: &Selection| {
                    workspace
                        .upgrade()
                        .is_some_and(|ws| panel::is_viewed(ws.read(cx), sel))
                };
                let list: Vec<StackedFile> = files
                    .into_iter()
                    .map(|(f, compare, against)| {
                        let file = Arc::new(f.clone());
                        let sel = match &compare {
                            Compare::Staged => Selection::Staged { file },
                            Compare::Base { base } => Selection::Branch {
                                base: base.clone(),
                                label: String::new(),
                                file,
                                fixed: false,
                            },
                            _ => Selection::Unstaged { file },
                        };
                        StackedFile {
                            viewed: viewed(&sel),
                            sig: crate::model::list::diff_sig(&f, &against),
                            additions: f.additions,
                            deletions: f.deletions,
                            source: DiffSource::new(compare, f.path.clone())
                                .old_path(f.old_path.clone())
                                .file(facts(&f)),
                        }
                    })
                    .collect();
                view.update(cx, |v, cx| v.set_files(list, cx)).ok();
            });
        });
    }

    fn file(&self) -> Option<&Arc<FileChange>> {
        match &self.sel {
            Selection::Unstaged { file }
            | Selection::Staged { file }
            | Selection::Conflict { file }
            | Selection::Branch { file, .. } => Some(file),
            _ => None,
        }
    }

    /// The Viewed button shows the mark as it is now; staged files count as viewed.
    fn sync_viewed(&mut self, cx: &mut Context<Self>) {
        let Body::Diff(view) = &self.body else { return };
        let shown = match (&self.sel, self.workspace.upgrade()) {
            (Selection::Staged { .. }, _) => Some(true),
            (Selection::Unstaged { .. } | Selection::Branch { .. }, Some(ws)) => {
                Some(panel::is_viewed(ws.read(cx), &self.sel))
            }
            _ => None,
        };
        view.update(cx, |v, cx| v.set_viewed(shown, cx));
    }

    fn toggle_viewed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(file), Some(ws)) = (self.file().cloned(), self.workspace.upgrade()) else {
            return;
        };
        let kind = self.sel.kind();
        if kind == "staged" {
            // Unchecking a staged file takes it back out of the commit.
            panel::unstage_in(
                self.core(cx),
                vec![file.as_ref().clone()],
                ws.downgrade(),
                cx,
            );
            return;
        }
        let on = !panel::is_viewed(ws.read(cx), &self.sel);
        let sel = self.sel.clone();
        ws.update(cx, |ws, cx| panel::set_viewed(ws, &sel, on, cx));
        self.sync_viewed(cx);
        let _ = window;
    }

    /// J / K: the next or previous file of the Changes list, in a preview tab.
    fn step_file(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.upgrade() else {
            return;
        };
        let Some(panel) = ws
            .read(cx)
            .built_panel("changes")
            .and_then(|p| p.view().downcast::<ChangesPanel>().ok())
        else {
            return;
        };
        let list = panel.read(cx).walk_list(&self.sel);
        let key = gitviber_ui::workspace::selection_key(&self.sel);
        let at = list
            .iter()
            .position(|s| gitviber_ui::workspace::selection_key(s) == key);
        let next = match (at, forward) {
            (Some(i), true) => list.get(i + 1),
            (Some(i), false) => i.checked_sub(1).and_then(|i| list.get(i)),
            (None, _) => list.first(),
        };
        if let Some(next) = next.cloned() {
            ws.update(cx, |ws, cx| ws.open(next, true, window, cx));
        }
    }

    fn toast(&self, toast: Toast, cx: &mut Context<Self>) {
        if let Some(ws) = self.workspace.upgrade() {
            ws.update(cx, |ws, cx| ws.toast(toast, cx));
        }
    }

    fn diff_event(&mut self, e: &DiffEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            DiffEvent::ToggleViewed => self.toggle_viewed(window, cx),
            DiffEvent::OpenFile(path) => {
                if let Some(ws) = self.workspace.upgrade() {
                    let sel = Selection::File { path: path.clone() };
                    ws.update(cx, |ws, cx| ws.open(sel, false, window, cx));
                }
            }
            DiffEvent::Notice(n) => {
                let detail = n.detail.clone().unwrap_or_default();
                let toast = match n.level {
                    // A line action's git failure, explained (another git holds the index lock).
                    NoticeLevel::Error => git_error(n.title.clone(), &detail, &vec![]),
                    NoticeLevel::Success => Toast::success(detail).title(n.title.clone()),
                    NoticeLevel::Info => Toast::info(detail).title(n.title.clone()),
                };
                self.toast(toast, cx);
            }
            DiffEvent::Discarded { path, entry } => {
                let done = Toast::success("The old version is in the Trash.")
                    .title(format!("Discarded lines of {path}"));
                let repo = self.core(cx).repo().ok();
                self.toast(with_undo(done, *entry, repo, self.workspace.clone()), cx);
            }
            DiffEvent::LinesChanged | DiffEvent::Saved(_) => self.refresh_project(cx),
            DiffEvent::Edited => self.keep_edit_soon(cx),
            DiffEvent::Loaded { .. } | DiffEvent::SelectionChanged(_) | DiffEvent::AddNote(_) => {}
        }
    }

    fn stacked_event(&mut self, e: &StackedEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.upgrade() else {
            return;
        };
        match e {
            StackedEvent::OpenFile(source) => {
                if let Some(sel) = panel::selection_for(&ws, source, cx) {
                    ws.update(cx, |ws, cx| ws.open(sel, false, window, cx));
                }
            }
            StackedEvent::ToggleViewed(source) => {
                let kind = match source.compare {
                    Compare::Staged => "staged",
                    Compare::Base { .. } => "branch",
                    _ => "unstaged",
                };
                if let Some(sel) = panel::selection_for(&ws, source, cx) {
                    if kind == "staged" {
                        if let Some(file) = sel.file().cloned() {
                            panel::unstage_in(self.core(cx), vec![file], ws.downgrade(), cx);
                        }
                    } else {
                        let on = !panel::is_viewed(ws.read(cx), &sel);
                        ws.update(cx, |ws, cx| panel::set_viewed(ws, &sel, on, cx));
                        self.repo_changed_stacked(cx);
                    }
                }
            }
            StackedEvent::AddNote { .. } | StackedEvent::Notice(_) => {}
        }
    }

    fn refresh_project(&mut self, cx: &mut Context<Self>) {
        let project = self
            .workspace
            .upgrade()
            .and_then(|ws| ws.read(cx).project().cloned())
            .filter(|p| self.root.as_deref().map(std::path::Path::new) == Some(p.read(cx).root()));
        match project {
            Some(project) => project.update(cx, |p, cx| p.repo_changed(cx)),
            // The window went on to another project: nobody else tells this tab.
            None => self.repo_changed(cx),
        }
    }

    fn view(&self) -> AnyView {
        match &self.body {
            Body::Diff(v) => v.clone().into(),
            Body::Stacked(v) => v.clone().into(),
            Body::Conflict(v) => v.clone().into(),
        }
    }

    #[cfg(test)]
    pub(crate) fn conflict_for_test(&self) -> Option<Entity<ConflictView>> {
        match &self.body {
            Body::Conflict(v) => Some(v.clone()),
            _ => None,
        }
    }

    pub(crate) fn diff(&self) -> Option<&Entity<DiffView>> {
        if let Body::Diff(v) = &self.body {
            Some(v)
        } else {
            None
        }
    }
}

impl Focusable for ChangeTab {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.body {
            Body::Diff(v) => v.focus_handle(cx),
            Body::Stacked(v) => v.focus_handle(cx),
            Body::Conflict(v) => v.focus_handle(cx),
        }
    }
}

impl TabItem for ChangeTab {
    fn tab_title(&self, _: &App) -> SharedString {
        match &self.sel {
            Selection::Changes { .. } => self.sel.title(),
            sel => selection_path(sel)
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_string()
                .into(),
        }
    }

    fn tab_detail(&self, _: &App) -> Option<SharedString> {
        self.sel.detail()
    }

    fn tab_icon(&self, _: &App) -> TabIcon {
        match &self.sel {
            Selection::Changes { .. } => self.sel.icon(),
            sel => TabIcon::File(selection_path(sel).into()),
        }
    }

    fn tab_tooltip(&self, _: &App) -> Option<SharedString> {
        Some(selection_path(&self.sel).into())
    }

    fn is_dirty(&self, cx: &App) -> bool {
        match &self.body {
            Body::Diff(v) => v.read(cx).has_unsaved_edits(cx),
            Body::Conflict(v) => v.read(cx).is_dirty(cx),
            Body::Stacked(_) => false,
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Task<bool>> {
        match &self.body {
            Body::Diff(v) => v.update(cx, |v, cx| v.save_task(window, cx)),
            Body::Conflict(v) => Some(v.update(cx, |v, cx| v.save_progress(window, cx))),
            Body::Stacked(_) => None,
        }
    }

    fn can_save(&self, cx: &App) -> bool {
        self.is_dirty(cx)
    }

    /// Don't Save: what's typed goes, here and in the store that would bring it back.
    fn discard(&mut self, cx: &mut Context<Self>) {
        self.edit_pending = false;
        if let (Some(root), Some(path)) = (&self.root, self.sel.edit_path()) {
            store::set_edit(root, &path, None, cx);
        }
        if let Body::Conflict(v) = &self.body {
            v.update(cx, |v, cx| v.discard(cx));
        }
    }

    /// Typing in a diff is kept in the store as the tab goes and comes back with it; a conflict's
    /// choices aren't, nor is a secret file's text.
    fn keeps_edits(&self, _: &App) -> bool {
        !matches!(self.body, Body::Conflict(_))
            && !self.sel.edit_path().is_some_and(|p| store::is_secret(&p))
    }

    fn tab_focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(Focusable::focus_handle(self, cx))
    }
}

impl Render for ChangeTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("change-tab")
            .track_focus(&self.focus)
            .size_full()
            .child(self.view())
            .on_action(cx.listener(move |this, _: &review::NextFile, window, cx| {
                if let Body::Stacked(v) = &this.body {
                    v.update(cx, |v, cx| v.step(true, cx));
                } else {
                    this.step_file(true, window, cx);
                }
            }))
            .on_action(cx.listener(move |this, _: &review::PrevFile, window, cx| {
                if let Body::Stacked(v) = &this.body {
                    v.update(cx, |v, cx| v.step(false, cx));
                } else {
                    this.step_file(false, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &review::ToggleViewed, window, cx| {
                if let Body::Stacked(v) = &this.body {
                    v.update(cx, |v, cx| v.toggle_top_viewed(cx));
                } else {
                    this.toggle_viewed(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &diff::NextChange, _, cx| {
                if let Some(v) = this.diff() {
                    v.update(cx, |v, cx| v.next_change(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &diff::PrevChange, _, cx| {
                if let Some(v) = this.diff() {
                    v.update(cx, |v, cx| v.prev_change(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &diff::StageChange, _, cx| {
                this.line_action(LineAction::Stage, cx)
            }))
            .on_action(cx.listener(|this, _: &diff::UnstageChange, _, cx| {
                this.line_action(LineAction::Unstage, cx)
            }))
            .on_action(cx.listener(|this, _: &diff::DiscardChange, _, cx| {
                this.line_action(LineAction::Discard, cx)
            }))
            .on_action(cx.listener(|this, _: &file::Save, window, cx| {
                if let Some(v) = this.diff() {
                    v.update(cx, |v, cx| v.save(window, cx));
                }
            }))
    }
}

impl ChangeTab {
    fn line_action(&mut self, action: LineAction, cx: &mut Context<Self>) {
        if let Some(v) = self.diff() {
            v.update(cx, |v, cx| v.line_action(action, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use std::path::{Path, PathBuf};

    struct Host(Entity<Workspace>, Option<AnyView>);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(self.1.clone())
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }

    /// Two repos alike to the byte, `a.txt` changed in each.
    fn repo(name: &str) -> PathBuf {
        let dir = gitviber_ui::test_support::temp_dir(name);
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.email", "t@example.com"]);
        git(&dir, &["config", "user.name", "T"]);
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "one"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        dir.canonicalize().unwrap()
    }

    fn staged(dir: &Path) -> String {
        let out = std::process::Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    /// A diff tab that outlives its project in the window (popped out) saves what's typed and
    /// stages in its own repo, not in the one open now.
    #[gpui_kit::test]
    fn a_diff_writes_into_its_own_repo_after_a_switch(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("changes-own-repo");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            crate::init(cx);
        });
        let (a, b) = (repo("own-diff-a"), repo("own-diff-b"));
        let mut host = None;
        let handle = cx.add_window(|window, cx| {
            let h = cx.new(|cx| Host(cx.new(Workspace::new), None));
            host = Some(h.clone());
            gpui_kit::base::Root::new(h, window, cx)
        });
        let cx = VisualTestContext::from_window(*handle, cx).into_mut();
        let host = host.unwrap();
        let ws = host.read_with(cx, |h, _| h.0.clone());
        cx.update(|window, cx| {
            Workspace::register_window(&ws, window, cx);
            ws.update(cx, |ws, cx| ws.open_project(a.clone(), window, cx));
        });
        cx.run_until_parked();
        let core = cx.update(|_, cx| crate::core(cx));
        let file = Arc::new(api::changes::status(&core).unwrap().unstaged[0].clone());
        let tab = cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let sel = Selection::Unstaged { file };
                assert!(ws.open(sel.clone(), false, window, cx));
                let view = ws.tab_for(&sel).unwrap().item.view().unwrap();
                view.downcast::<ChangeTab>().unwrap()
            })
        });
        let draw = |cx: &mut VisualTestContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
            }
            cx.run_until_parked();
        };
        host.update(cx, |h, cx| {
            h.1 = Some(tab.clone().into());
            cx.notify();
        });
        draw(cx);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.open_project(b.clone(), window, cx));
        });
        draw(cx);
        assert_eq!(core.repo().unwrap(), b);

        let diff = tab.read_with(cx, |t, _| t.diff().cloned().unwrap());
        cx.update(|window, cx| {
            diff.update(cx, |d, cx| {
                d.toggle_edit(window, cx);
                d.set_edit_text("typed\n", window, cx);
            })
        });
        draw(cx);
        cx.update(|window, cx| diff.update(cx, |d, cx| d.save(window, cx)));
        draw(cx);
        let read = |dir: &Path| std::fs::read_to_string(dir.join("a.txt")).unwrap();
        assert_eq!(
            (read(&a), read(&b)),
            ("typed\n".into(), "one\ntwo\n".into())
        );

        cx.update(|window, cx| {
            diff.update(cx, |d, cx| {
                d.toggle_edit(window, cx);
                d.next_change(cx);
            })
        });
        draw(cx);
        cx.update(|_, cx| tab.update(cx, |t, cx| t.line_action(LineAction::Stage, cx)));
        draw(cx);
        assert_eq!((staged(&a), staged(&b)), ("a.txt\n".into(), String::new()));
    }

    struct Plain;
    impl Render for Plain {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    impl TabItem for Plain {
        fn tab_title(&self, _: &App) -> SharedString {
            "file".into()
        }
    }

    /// J, K and Open file open another tab while the diff tab that asks is being updated.
    #[gpui_kit::test]
    fn a_diff_tab_opens_others_from_its_own_keys_and_button(cx: &mut TestAppContext) {
        use gitviber_ui::test_support::{center_window, opens_from_tab, settle};
        gitviber_ui::test_support::config_dir("changes-own-open");
        cx.update(|cx| {
            gitviber_ui::init(cx);
            gitviber_ui::install_core(cx);
            crate::init(cx);
            gitviber_ui::workspace::register_opener(cx, "file", |_, _, cx| {
                Some(gitviber_ui::workspace::TabHandle::new(cx.new(|_| Plain)))
            });
        });
        let dir = repo("own-open");
        std::fs::write(dir.join("b.txt"), "new\n").unwrap();
        let ws = cx.update(|cx| cx.new(Workspace::new));
        let cx = center_window(&ws, cx);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.open_project(dir.clone(), window, cx)));
        settle(cx);
        cx.update(|window, cx| {
            Workspace::ensure_panel(&ws, "changes", window, cx).unwrap();
        });
        settle(cx);
        let core = cx.update(|_, cx| crate::core(cx));
        let file = Arc::new(api::changes::status(&core).unwrap().unstaged[0].clone());
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                assert!(ws.open(Selection::Unstaged { file }, true, window, cx));
                ws.focus_center(window, cx);
            })
        });
        let tabs = |cx: &mut VisualTestContext| cx.update(|_, cx| ws.read(cx).tabs().len());
        opens_from_tab(&ws, "unstaged::b.txt", cx, |cx| cx.simulate_keystrokes("j"));
        assert_eq!(tabs(cx), 1, "a preview takes the preview's place");
        opens_from_tab(&ws, "unstaged::a.txt", cx, |cx| cx.simulate_keystrokes("k"));
        opens_from_tab(&ws, "file::a.txt", cx, |cx| {
            let button = cx.debug_bounds("open-file").expect("the button shows");
            cx.simulate_click(button.center(), Default::default());
        });
        assert_eq!(tabs(cx), 2);
    }
}
