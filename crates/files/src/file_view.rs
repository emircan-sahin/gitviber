//! A file tab: its text in the code view, a markdown or SVG file rendered (Code / Preview),
//! media in the media view, or why it can't show (binary, too large, gone, an LFS pointer). It
//! reads the file and HEAD's version in one go off the main thread, and again only when the
//! file's modification time moved or git's state changed.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gitviber_core::git::{DiffPair, FileText};
use gitviber_core::{Core, api};
use gitviber_markdown::{
    FindBar, FindBarEvent, FindChanged, FindQuery, MarkdownBase, MarkdownEvent, MarkdownView,
    is_markdown, reading,
};
use gitviber_ui::ActiveAppTheme as _;
use gitviber_ui::Settings;
use gitviber_ui::keymap::{editor, file, find};
use gitviber_ui::memory::Live;
use gitviber_ui::settings::PinchZoom;
use gitviber_ui::widgets::{Toggle as _, segmented};
use gitviber_ui::workspace::{
    Project, ProjectEvent, Selection, TabIcon, TabItem, Toast, Workspace,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{
    AnyElement, AnyEntity, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity,
    FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, PinchEvent, PromptLevel,
    Render, SharedString, Styled as _, Subscription, Task, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::code::{CodeEvent, CodeSource, CodeView, OnDisk, text_hash};
use crate::edits::{self, Edit};
use crate::media::{MediaKind, MediaView, media_kind};
use crate::svg::SvgPreview;
use crate::text::{self, Bar};
use crate::{OpenOptions, Reveal, backend, open_file};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileSource {
    /// A file in the open repo, by its repo-relative path.
    Repo(String),
    /// A file outside it, by its absolute path: shown read-only.
    External(String),
}

impl FileSource {
    pub fn path(&self) -> &str {
        match self {
            FileSource::Repo(p) | FileSource::External(p) => p,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Code,
    Preview,
}

enum Content {
    Loading,
    Notice {
        title: SharedString,
        detail: SharedString,
        open: bool,
    },
    Media(Entity<MediaView>),
    Text {
        code: Entity<CodeView>,
        preview: Option<Entity<MarkdownView>>,
        svg: Option<Entity<SvgPreview>>,
        _subs: Vec<Subscription>,
        /// What another crate keeps on the code (review notes), dropped with it.
        _attached: Option<AnyEntity>,
    },
}

type AttachCode = Rc<dyn Fn(&Entity<CodeView>, &mut App) -> Option<AnyEntity>>;

struct CodeAttacher(AttachCode);

impl gpui_kit::Global for CodeAttacher {}

/// What a repo file's code view gets from another crate as it opens (the review crate: notes
/// between its lines). What `attach` returns is kept with the view and dropped with it.
pub fn set_code_attacher(
    cx: &mut App,
    attach: impl Fn(&Entity<CodeView>, &mut App) -> Option<AnyEntity> + 'static,
) {
    cx.set_global(CodeAttacher(Rc::new(attach)));
}

pub struct FileView {
    workspace: WeakEntity<Workspace>,
    core: Arc<Core>,
    source: FileSource,
    root: Option<PathBuf>,
    content: Content,
    mode: Mode,
    /// A line asked for before the text was there.
    reveal: Option<Reveal>,
    /// The file's modification time when read, to skip re-reading it on others' changes.
    mtime: Option<f64>,
    /// It differs from HEAD (or is new): the header offers its diff.
    changed: bool,
    /// Its Git LFS object isn't here: the notice offers to download it.
    lfs: bool,
    /// ⌘F's box over the rendered preview, made the first time; its query stays for the next.
    find: Option<PreviewFind>,
    find_open: bool,
    /// origin's page on GitHub, looked up as the project opens; None off GitHub.
    web: Option<String>,
    pinch: PinchZoom,
    focus: FocusHandle,
    _load: Task<()>,
    /// Waits for Discard's answer: apart from `_load`, which each read of the file replaces.
    _discard: Task<()>,
    _web: Task<()>,
    _link: Task<()>,
    _subs: Vec<Subscription>,
    _live: Live,
}

struct PreviewFind {
    bar: Entity<FindBar>,
    _sub: Subscription,
}

/// A read whose text can be written back as the file has it.
fn text_saves_back(file: &FileText) -> bool {
    !file.lossy && text::keeps_line_endings(&file.text)
}

/// What a header says and offers while the file on disk isn't what the unsaved typing began from.
/// `save`: write it back to a deleted file; `reload`: drop the typing. Nothing while it's the same.
pub fn on_disk_bar(
    disk: OnDisk,
    save: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    reload: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Option<AnyElement> {
    let t = cx.app_theme();
    let (what, color) = match disk {
        OnDisk::Same => return None,
        OnDisk::Changed => ("Changed on disk", t.modified),
        OnDisk::Deleted => ("Deleted on disk", t.removed),
    };
    let button = |id: &'static str, label: &'static str, tip: &'static str| {
        Button::new(id).ghost().xsmall().label(label).tooltip(tip)
    };
    let bar = div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .child(div().text_size(px(11.5)).text_color(color).child(what));
    let bar = match disk {
        OnDisk::Deleted => bar
            .child(button("recreate", "Save", "Write your version back to the file").on_click(save))
            .child(button("discard", "Discard", "Discard your changes").on_click(reload)),
        _ => bar.child(
            button(
                "reload",
                "Reload",
                "Discard your changes and show the file as it is on disk",
            )
            .on_click(reload),
        ),
    };
    Some(bar.into_any_element())
}

/// What reading the file found.
enum Loaded {
    Pair(DiffPair),
    External(FileText),
    Failed(String),
}

impl FileView {
    /// A file tab of `workspace`'s project. Openers run while the workspace is being updated, so
    /// the project is read a moment later, before the file is.
    pub fn new(
        workspace: WeakEntity<Workspace>,
        source: FileSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path = source.path();
        let mode = if (is_markdown(path) && gitviber_ui::Settings::get(cx).markdown_preview)
            || (path.to_ascii_lowercase().ends_with(".svg")
                && gitviber_ui::Settings::get(cx).svg_preview)
        {
            Mode::Preview
        } else {
            Mode::Code
        };
        cx.defer_in(window, |this: &mut Self, window, cx| {
            this.attach(window, cx)
        });
        FileView {
            workspace,
            core: backend::core(cx),
            source,
            root: None,
            content: Content::Loading,
            mode,
            reveal: None,
            mtime: None,
            changed: false,
            lfs: false,
            find: None,
            find_open: false,
            web: None,
            pinch: PinchZoom::new(),
            focus: cx.focus_handle(),
            _load: Task::ready(()),
            _discard: Task::ready(()),
            _web: Task::ready(()),
            _link: Task::ready(()),
            _subs: Vec::new(),
            _live: Live::new("FileView"),
        }
    }

    /// Follows the project (its root, its changes) and reads the file.
    fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self
            .workspace
            .upgrade()
            .and_then(|ws| ws.read(cx).project().cloned());
        if let (Some(project), FileSource::Repo(_)) = (&project, &self.source) {
            self.set_root(project.read(cx).root().to_path_buf());
            self._subs.push(cx.subscribe_in(
                project,
                window,
                |this, project: &Entity<Project>, e: &ProjectEvent, window, cx| match e {
                    ProjectEvent::RepoChanged(change)
                        if this.root.as_deref() == Some(Path::new(&change.root)) =>
                    {
                        this.repo_changed(change.git, window, cx)
                    }
                    // By git's top level now, rather than the folder that was asked for.
                    ProjectEvent::Opened => {
                        this.set_root(project.read(cx).root().to_path_buf());
                        this.load_web(cx);
                        this.load(window, cx);
                    }
                    // Another worktree in its place: this file stays the one it was opened from.
                    ProjectEvent::Switched { .. }
                    | ProjectEvent::RepoChanged(_)
                    | ProjectEvent::Switching
                    | ProjectEvent::Failed(_) => {}
                },
            ));
            self.load_web(cx);
        }
        self.load(window, cx);
    }

    /// The repo its path is in, for good: a popped-out tab outlives its project here, and reads
    /// and saves in its own.
    fn set_root(&mut self, root: PathBuf) {
        self.core = self.core.at(&root);
        self.root = Some(root);
    }

    /// Looks up origin's GitHub page in the background, for Copy GitHub Link / Open on GitHub.
    fn load_web(&mut self, cx: &mut Context<Self>) {
        let core = self.core.clone();
        self._web = cx.spawn(async move |this, cx| {
            let web = cx
                .background_spawn(async move {
                    let url = gitviber_core::git::remote_url(&core.repo().ok()?, "origin")?;
                    let g = gitviber_core::github::parse_remote(&url)?;
                    Some(format!("https://github.com/{}/{}", g.owner, g.name))
                })
                .await;
            _ = this.update(cx, |this, cx| {
                this.web = web;
                if let Content::Text { code, .. } = &this.content {
                    let on = this.web.is_some();
                    code.update(cx, |c, _| c.set_github(on));
                }
            });
        });
    }

    /// The code view, while it's what shows (not a preview).
    fn shown_code(&self) -> Option<&Entity<CodeView>> {
        match &self.content {
            Content::Text {
                code, preview, svg, ..
            } if self.mode == Mode::Code || (preview.is_none() && svg.is_none()) => Some(code),
            _ => None,
        }
    }

    /// Copy GitHub Link (`open`: Open on GitHub): the code's selected lines at the newest pushed
    /// commit where they're the same, else the file (also for a preview or media).
    fn github_link(&mut self, open: bool, cx: &mut Context<Self>) {
        let (Some(web), FileSource::Repo(path)) = (self.web.clone(), &self.source) else {
            return cx.propagate();
        };
        let (lines, dirty) = self.shown_code().map_or((None, false), |code| {
            let code = code.read(cx);
            (code.selected_lines(cx), code.is_dirty())
        });
        // The saved file's lines are what's matched against GitHub's.
        if lines.is_some() && dirty {
            let toast = Toast::info("The link goes by the saved file's line numbers.")
                .title("Save the file first");
            _ = self.workspace.update(cx, |ws, cx| ws.toast(toast, cx));
            return;
        }
        let (core, path) = (self.core.clone(), path.clone());
        self._link = cx.spawn(async move |this, cx| {
            let link = cx
                .background_spawn({
                    let path = path.clone();
                    async move { api::github::github_permalink(&core, path, lines) }
                })
                .await;
            _ = this.update(cx, |this, cx| {
                let toast = match link {
                    Ok(p) => {
                        let url =
                            gitviber_diff::permalink_url(&web, &p.sha, &path, p.tree, p.lines);
                        if open {
                            cx.open_url(&url);
                            return;
                        }
                        cx.write_to_clipboard(ClipboardItem::new_string(url));
                        Toast::success("Link copied")
                    }
                    Err(e) => Toast::info(e).title("Not on GitHub yet"),
                };
                _ = this.workspace.update(cx, |ws, cx| ws.toast(toast, cx));
            });
        });
    }

    pub(crate) fn code(&self) -> Option<Entity<CodeView>> {
        match &self.content {
            Content::Text { code, .. } => Some(code.clone()),
            _ => None,
        }
    }

    /// The language of the code on screen, for the status bar; None while a preview, media or
    /// a notice shows.
    pub fn shown_language(&self, cx: &App) -> Option<&'static str> {
        self.shown_code().map(|code| code.read(cx).language())
    }

    pub fn source(&self) -> &FileSource {
        &self.source
    }

    fn abs_path(&self) -> PathBuf {
        match (&self.source, &self.root) {
            (FileSource::Repo(p), Some(root)) => root.join(p),
            (s, _) => PathBuf::from(s.path()),
        }
    }

    /// Its file was renamed to `path`: unsaved typing stays, to be saved under the new name; a
    /// clean file is read again, as its name may make it another language or kind.
    pub(crate) fn moved_to(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.source = FileSource::Repo(path.clone());
        match &mut self.content {
            Content::Text {
                code, preview, svg, ..
            } if code.read(cx).is_dirty() => {
                code.update(cx, |c, cx| c.moved_to(path, cx));
                // Built for the old name: its kind, and the folder its links and images are from.
                *preview = None;
                *svg = None;
                if !self.previewable() {
                    self.mode = Mode::Code;
                } else if self.mode == Mode::Preview {
                    self.build_preview(window, cx);
                }
            }
            _ => self.content = Content::Loading,
        }
        self.load(window, cx);
        cx.notify();
    }

    fn previewable(&self) -> bool {
        let p = self.source.path().to_ascii_lowercase();
        is_markdown(&p) || p.ends_with(".svg")
    }

    /// Shows `reveal` once the text is there (in the code: a rendered preview switches to it).
    pub fn reveal(&mut self, reveal: Reveal, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == Mode::Preview {
            self.set_mode(Mode::Code, window, cx);
        }
        match &self.content {
            Content::Text { code, .. } => {
                let code = code.clone();
                self.reveal_in(&code, reveal, window, cx)
            }
            _ => self.reveal = Some(reveal),
        }
    }

    /// Reveals in the code, which focuses the editor: focus outside this tab (the Search
    /// panel's results, stepped through) goes back where it was.
    fn reveal_in(
        &self,
        code: &Entity<CodeView>,
        reveal: Reveal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = window
            .focused(cx)
            .filter(|f| *f != self.focus && !self.focus.contains(f, window));
        code.update(cx, |c, cx| c.reveal(reveal, window, cx));
        if let Some(before) = before {
            before.focus(window, cx);
        }
    }

    fn read(core: Arc<Core>, source: FileSource) -> (Loaded, Option<f64>) {
        match source {
            FileSource::Repo(path) => {
                let mtime = api::files::file_mtimes(&core, vec![path.clone()])
                    .ok()
                    .and_then(|m| m.into_iter().next().flatten());
                let pair =
                    api::files::diff_pair(&core, "worktree".into(), path, None, None, None, None);
                (pair.map_or_else(Loaded::Failed, Loaded::Pair), mtime)
            }
            FileSource::External(path) => (
                api::files::external_read_file(&core, path)
                    .map_or_else(Loaded::Failed, Loaded::External),
                None,
            ),
        }
    }

    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (core, source) = (self.core.clone(), self.source.clone());
        self._load = cx.spawn_in(window, async move |this, cx| {
            let (loaded, mtime) = cx
                .background_spawn(async move { Self::read(core, source) })
                .await;
            _ = this.update_in(cx, |this, window, cx| {
                this.mtime = mtime;
                this.show(loaded, window, cx);
            });
        });
    }

    /// Something in the repo changed: the file is read again if it did, or HEAD moved.
    fn repo_changed(&mut self, git: bool, window: &mut Window, cx: &mut Context<Self>) {
        let FileSource::Repo(path) = self.source.clone() else {
            return;
        };
        let (core, was) = (self.core.clone(), self.mtime);
        self._load = cx.spawn_in(window, async move |this, cx| {
            let now = {
                let (core, path) = (core.clone(), path.clone());
                cx.background_spawn(async move {
                    api::files::file_mtimes(&core, vec![path])
                        .ok()
                        .and_then(|m| m.into_iter().next().flatten())
                })
                .await
            };
            if now == was && !git {
                return;
            }
            let (loaded, mtime) = cx
                .background_spawn(async move { Self::read(core, FileSource::Repo(path)) })
                .await;
            _ = this.update_in(cx, |this, window, cx| {
                this.mtime = mtime;
                this.show(loaded, window, cx);
            });
        });
    }

    /// The header's Reload (or Discard), after the file changed (or went) on disk under unsaved
    /// typing: the typing goes, once the user says so, and the file shows as it is on disk.
    pub(crate) fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let FileSource::Repo(path) = self.source.clone() else {
            return;
        };
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        let gone = self
            .code()
            .is_some_and(|c| c.read(cx).on_disk() == OnDisk::Deleted);
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Discard your changes to {name}?"),
            Some(if gone {
                "It was deleted on disk, so your changes are the only copy."
            } else {
                "It changed on disk. It shows as it is there now."
            }),
            &["Discard Changes", "Cancel"],
            cx,
        );
        let core = self.core.clone();
        self._discard = cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let (loaded, mtime) = cx
                .background_spawn(async move { Self::read(core, FileSource::Repo(path)) })
                .await;
            _ = this.update_in(cx, |this, window, cx| {
                if let Content::Text { code, .. } = &this.content {
                    code.update(cx, |c, cx| c.forget(cx));
                }
                this.mtime = mtime;
                this.show(loaded, window, cx);
            });
        });
    }

    /// ⌘G / ⇧⌘G with the find box open over the rendered preview; otherwise the key goes on.
    fn preview_step(&mut self, dir: isize, cx: &mut Context<Self>) {
        match self.shown_preview().filter(|_| self.find_open) {
            Some(preview) => {
                preview.update(cx, |p, cx| p.step_match(dir, cx));
                self.show_found(cx);
            }
            None => cx.propagate(),
        }
    }

    /// This file's uncommitted diff: the unstaged one, else the staged one.
    fn open_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let FileSource::Repo(path) = self.source.clone() else {
            return;
        };
        let core = self.core.clone();
        self._load = cx.spawn_in(window, async move |this, cx| {
            let status = cx
                .background_spawn(async move { api::changes::status(&core) })
                .await;
            _ = this.update_in(cx, |this, window, cx| {
                let selection = status.ok().and_then(|st| {
                    let find = |list: &[gitviber_core::git::FileChange]| {
                        list.iter().find(|f| f.path == path).cloned().map(Arc::new)
                    };
                    find(&st.unstaged)
                        .map(|file| Selection::Unstaged { file })
                        .or_else(|| find(&st.staged).map(|file| Selection::Staged { file }))
                });
                match selection {
                    Some(selection) => {
                        _ = this
                            .workspace
                            .update(cx, |ws, cx| ws.open(selection, false, window, cx));
                    }
                    None => {
                        _ = this.workspace.update(cx, |ws, cx| {
                            ws.toast(Toast::info("No uncommitted changes."), cx)
                        });
                    }
                }
            });
        });
    }

    /// Fetches the file's Git LFS object, then shows the file.
    fn download_lfs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let FileSource::Repo(path) = self.source.clone() else {
            return;
        };
        let core = self.core.clone();
        self._load = cx.spawn_in(window, async move |this, cx| {
            let op = format!("lfs-pull:{path}");
            let shown = path.clone();
            let pulled = cx
                .background_spawn(async move { api::sync::lfs_pull(&core, path, op, |_| {}) })
                .await;
            _ = this.update_in(cx, |this, window, cx| {
                let toast = match pulled {
                    Ok(()) => Toast::success(format!("Downloaded {shown}")),
                    Err(e) => Toast::error(e).title("Could not download the LFS file"),
                };
                _ = this.workspace.update(cx, |ws, cx| ws.toast(toast, cx));
                this.load(window, cx);
            });
        });
    }

    fn notice(
        &mut self,
        title: &str,
        detail: impl Into<SharedString>,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        self.content = Content::Notice {
            title: title.to_string().into(),
            detail: detail.into(),
            open,
        };
        cx.notify();
    }

    fn show(&mut self, loaded: Loaded, window: &mut Window, cx: &mut Context<Self>) {
        // The tab took the keyboard while it loaded (⌘P): it goes into what shows now.
        let had_focus = self.focus.is_focused(window);
        self.show_loaded(loaded, window, cx);
        if had_focus && let Some(focus) = self.tab_focus(cx) {
            focus.focus(window, cx);
        }
    }

    fn show_loaded(&mut self, loaded: Loaded, window: &mut Window, cx: &mut Context<Self>) {
        // Unsaved typing never goes for what the disk holds now: it stays, and the header says
        // the file is gone or changed.
        let typed = match &self.content {
            Content::Text { code, .. } if code.read(cx).is_dirty() => Some(code.clone()),
            _ => None,
        };
        let (head, file, rows) = match loaded {
            Loaded::Failed(_) if typed.is_some() => return,
            Loaded::Failed(e) => return self.notice("Could not read the file", e, false, cx),
            Loaded::External(f) => (None, f, vec![]),
            Loaded::Pair(DiffPair {
                original,
                modified,
                rows,
                ..
            }) => {
                let head = original.exists.then_some(original.text);
                (head, modified, rows)
            }
        };
        let path = self.source.path().to_string();
        let media = media_kind(&path)
            .filter(|k| *k != MediaKind::Image || !path.to_ascii_lowercase().ends_with(".svg"));
        if let Some(code) = &typed {
            let disk = if !file.exists {
                OnDisk::Deleted
            } else if file.lfs_missing.is_some() || file.too_large || file.binary {
                OnDisk::Changed
            } else {
                OnDisk::Same
            };
            if disk != OnDisk::Same {
                code.update(cx, |c, cx| c.set_on_disk(disk, cx));
                return;
            }
        }
        // Typing renamed to a media name (x.txt to x.png) stays text until saved, and the disk
        // is compared as text: nothing changed there.
        let media = media.filter(|_| typed.is_none());
        self.lfs = false;
        // Typing from before a switch, a quit or a crash comes back as it was, over whatever the
        // file holds now.
        let kept = self.kept_typing(&file, cx);
        if !file.exists && kept.is_none() {
            return self.notice(
                "This file is not on disk",
                "It was deleted or moved since it opened.",
                false,
                cx,
            );
        }
        if let Some(size) = file.lfs_missing {
            self.notice(
                "Git LFS file not downloaded",
                format!("Its object ({size}) isn't here."),
                false,
                cx,
            );
            self.lfs = true;
            return;
        }
        if let Some(kind) = media {
            match &self.content {
                Content::Media(media) => media.update(cx, |m, cx| m.reload(cx)),
                _ => {
                    let abs = self.abs_path();
                    let media = cx.new(|cx| MediaView::new(abs, kind, window, cx));
                    self.content = Content::Media(media);
                }
            }
            cx.notify();
            return;
        }
        if file.too_large {
            return self.notice(
                "This file is too large to show",
                "Files over 8 MB open in another app.",
                true,
                cx,
            );
        }
        if file.binary {
            return self.notice("Binary file", "It has no text to show.", true, cx);
        }
        let bars: Vec<Bar> = if head.is_some() {
            text::change_bars(&rows)
        } else {
            vec![]
        };
        // Differs from HEAD, or isn't in it: there's an uncommitted change to open.
        self.changed = matches!(self.source, FileSource::Repo(_))
            && (head.is_none() || rows.iter().any(|r| r.k != 0));
        drop(rows);
        let readonly = !matches!(self.source, FileSource::Repo(_)) || !text_saves_back(&file);
        if let Content::Text {
            code, preview, svg, ..
        } = &self.content
        {
            let (code, preview, svg) = (code.clone(), preview.clone(), svg.clone());
            // A preview built from unsaved typing keeps showing it.
            if typed.is_none() {
                if let Some(preview) = &preview {
                    preview.update(cx, |p, cx| p.set_source(&file.text, cx));
                }
                if let Some(svg) = &svg {
                    svg.update(cx, |p, cx| p.set_source(&file.text, cx));
                }
            }
            code.update(cx, |c, cx| {
                c.file_changed(file.text, head, bars, window, cx)
            });
            // `changed` is drawn in the header; a preview ignoring same text won't notify.
            cx.notify();
            return;
        }
        let source = CodeSource {
            path: path.clone(),
            root: self.root.clone(),
        };
        let ws = self.workspace.clone();
        let (text, kept) = match kept {
            Some(kept) => {
                let disk = if !file.exists {
                    OnDisk::Deleted
                } else if text_hash(&file.text) != kept.base {
                    OnDisk::Changed
                } else {
                    OnDisk::Same
                };
                (kept.text, Some((kept.base, disk)))
            }
            None => (file.text, None),
        };
        let code = cx.new(|cx| {
            let mut code = CodeView::new(ws, source, text, head, bars, readonly, window, cx);
            if let Some((base, disk)) = kept {
                code.restored(base, disk, cx);
            }
            code
        });
        let github = self.web.is_some();
        code.update(cx, |c, _| c.set_github(github));
        let sub = cx.subscribe(&code, |_, _, e: &CodeEvent, cx| {
            if matches!(e, CodeEvent::DirtyChanged | CodeEvent::Saved) {
                cx.notify()
            }
        });
        let attached = match (&self.source, cx.try_global::<CodeAttacher>()) {
            (FileSource::Repo(_), Some(attach)) => (attach.0.clone())(&code, cx),
            _ => None,
        };
        self.content = Content::Text {
            code: code.clone(),
            preview: None,
            svg: None,
            _subs: vec![sub],
            _attached: attached,
        };
        if let Some(reveal) = self.reveal.take() {
            self.mode = Mode::Code;
            self.reveal_in(&code, reveal, window, cx);
        }
        if self.mode == Mode::Preview {
            self.build_preview(window, cx);
        }
        cx.notify();
    }

    /// The unsaved typing kept for this file, when no code view is up to hold it and it can be
    /// written back; one the file has come to hold is done with.
    fn kept_typing(&self, file: &FileText, cx: &mut App) -> Option<Edit> {
        let (FileSource::Repo(path), Some(root)) = (&self.source, &self.root) else {
            return None;
        };
        if matches!(self.content, Content::Text { .. }) || !text_saves_back(file) {
            return None;
        }
        let root = root.to_string_lossy();
        let kept = edits::get(&root, path, cx).filter(|e| text::keeps_line_endings(&e.text))?;
        if file.exists && kept.text == file.text {
            edits::set(&root, path, None, cx);
            return None;
        }
        Some(kept)
    }

    fn build_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Content::Text {
            code,
            preview,
            svg,
            _subs,
            ..
        } = &mut self.content
        else {
            return;
        };
        // From the code's text: typing not saved yet shows.
        if svg.is_none() && self.source.path().to_ascii_lowercase().ends_with(".svg") {
            let text = code.read(cx).text(cx).to_string();
            *svg = Some(cx.new(|cx| SvgPreview::new(&text, cx)));
            return;
        }
        if preview.is_some() || !is_markdown(self.source.path()) {
            return;
        }
        let text = code.read(cx).text(cx).to_string();
        let base = match (&self.root, &self.source) {
            (Some(root), FileSource::Repo(path)) => MarkdownBase::file(root.clone(), path.clone()),
            _ => MarkdownBase::default(),
        };
        let view = cx.new(|cx| MarkdownView::new(&text, base, window, cx));
        let ws = self.workspace.clone();
        _subs.push(cx.subscribe_in(
            &view,
            window,
            move |_, _, e: &MarkdownEvent, window, cx| match e {
                MarkdownEvent::OpenFile { path, line } => {
                    let reveal = line.map(|line| Reveal::Line { line, column: 0 });
                    open_file(
                        &ws,
                        path,
                        OpenOptions {
                            preview: false,
                            reveal,
                            focus: true,
                        },
                        window,
                        cx,
                    );
                }
            },
        ));
        // The file changed on disk: the find's count follows.
        _subs.push(cx.subscribe(&view, |this, _, _: &FindChanged, cx| this.show_found(cx)));
        *preview = Some(view);
    }

    pub(crate) fn shown_preview(&self) -> Option<Entity<MarkdownView>> {
        match &self.content {
            Content::Text {
                preview: Some(p), ..
            } if self.mode == Mode::Preview => Some(p.clone()),
            _ => None,
        }
    }

    /// ⌘F on the rendered preview: the find box, focused with its text selected.
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown_preview().is_none() {
            return;
        }
        let find = self.find.get_or_insert_with(|| {
            let bar = cx.new(|cx| FindBar::new(window, cx));
            let sub = cx.subscribe_in(
                &bar,
                window,
                |this, _, e: &FindBarEvent, window, cx| match e {
                    FindBarEvent::Changed => this.find_again(cx),
                    FindBarEvent::Step(dir) => {
                        if let Some(preview) = this.shown_preview() {
                            preview.update(cx, |p, cx| p.step_match(*dir, cx));
                            this.show_found(cx);
                        }
                    }
                    FindBarEvent::Close => this.close_find(window, cx),
                },
            );
            PreviewFind { bar, _sub: sub }
        });
        let bar = find.bar.clone();
        if !self.find_open {
            self.find_open = true;
            // The last query, marked again.
            self.find_again(cx);
        }
        bar.update(cx, |b, cx| b.focus(window, cx));
        cx.notify();
    }

    /// Runs the box's query on the preview, from its first match.
    fn find_again(&mut self, cx: &mut Context<Self>) {
        let (Some(f), Some(preview)) = (&self.find, self.shown_preview()) else {
            return;
        };
        if !self.find_open {
            return;
        }
        let query = f.bar.read(cx).query().clone();
        let found = preview.update(cx, |p, cx| {
            let found = p.find(&query, cx);
            p.select_match(Some(0), true, cx);
            found.map(|_| p.matches())
        });
        f.bar.update(cx, |b, cx| b.set_found(found, cx));
    }

    /// The box's count, from the preview (stepped, or its text changed).
    fn show_found(&mut self, cx: &mut Context<Self>) {
        if let (Some(f), Some(preview)) = (&self.find, self.shown_preview()) {
            let found = Ok(preview.read(cx).matches());
            f.bar.update(cx, |b, cx| b.set_found(found, cx));
        }
    }

    /// The preview find's current match and count; None while its box is closed.
    #[cfg(test)]
    pub(crate) fn preview_find(&self, cx: &App) -> Option<(Option<usize>, usize)> {
        self.find_open.then_some(())?;
        Some(self.shown_preview()?.read(cx).matches())
    }

    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.find_open) {
            return;
        }
        if let Some(preview) = self.shown_preview() {
            preview.update(cx, |p, cx| {
                _ = p.find(&FindQuery::default(), cx);
            });
            gpui_kit::Focusable::focus_handle(preview.read(cx), cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        // The keyboard was in the tab: it goes into what shows now, so the preview's scroll keys
        // or the editor's take it.
        let had_focus = self.focus.contains_focused(window, cx);
        self.mode = mode;
        // The box searches the rendered copy, which goes or comes anew.
        self.find_open = false;
        let lower = self.source.path().to_ascii_lowercase();
        gitviber_ui::Settings::update(cx, |s| {
            if lower.ends_with(".svg") {
                s.svg_preview = mode == Mode::Preview;
            } else {
                s.markdown_preview = mode == Mode::Preview;
            }
        });
        match mode {
            Mode::Preview => self.build_preview(window, cx),
            // The rendered copy goes; the code keeps the text (and any typing).
            Mode::Code => {
                if let Content::Text { preview, svg, .. } = &mut self.content {
                    *preview = None;
                    *svg = None;
                }
            }
        }
        if had_focus && let Some(focus) = self.tab_focus(cx) {
            focus.focus(window, cx);
        }
        cx.notify();
    }

    fn reveal_in_file_manager(&self, cx: &Context<Self>) {
        let abs = self.abs_path();
        let core = self.core.clone();
        let rel = self.source.path().to_string();
        let external = matches!(self.source, FileSource::External(_));
        cx.background_spawn(async move {
            _ = if external {
                api::files::external_reveal(&core, abs.to_string_lossy().into_owned())
            } else {
                api::files::reveal_path(&core, rel)
            };
        })
        .detach();
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme();
        let path = self.source.path().to_string();
        let (dir, name) = path
            .rsplit_once('/')
            .map(|(d, n)| (d.to_string(), n.to_string()))
            .unwrap_or((String::new(), path.clone()));
        let (readonly, on_disk) = match &self.content {
            Content::Text { code, .. } => {
                let code = code.read(cx);
                (code.is_readonly(), code.on_disk())
            }
            _ => (false, OnDisk::Same),
        };
        let svg = path.to_ascii_lowercase().ends_with(".svg");
        div()
            .debug_selector(|| "file-header".into())
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.))
            .px_3()
            .border_b_1()
            .border_color(t.border)
            .text_size(px(12.))
            // A long name gives way before the buttons, its folder first.
            .child(
                div()
                    .debug_selector(|| "file-name".into())
                    .min_w_0()
                    .truncate()
                    .text_color(t.foreground)
                    .child(name),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.subtle)
                    .map(|mut d| {
                        d.style().flex_shrink = Some(1000.);
                        d
                    })
                    .child(dir),
            )
            .when(readonly, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_1()
                        .rounded(px(3.))
                        .bg(t.elevated)
                        .text_size(px(10.5))
                        .text_color(t.muted_foreground)
                        .child("Read-only"),
                )
            })
            .child(div().flex_1())
            .children(on_disk_bar(
                on_disk,
                cx.listener(|this, _, window, cx| {
                    if let Some(code) = this.code() {
                        code.update(cx, |c, cx| c.save(window, cx));
                    }
                }),
                cx.listener(|this, _, window, cx| this.reload(window, cx)),
                cx,
            ))
            .when(self.changed, |d| {
                d.child(
                    Button::new("changes")
                        .debug_selector(|| "open-changes".into())
                        .ghost()
                        .xsmall()
                        .label("Changes")
                        .tooltip("This file's uncommitted changes")
                        .on_click(cx.listener(|this, _, window, cx| this.open_changes(window, cx))),
                )
            })
            // Who last changed each line (View → Blame), for the file in the repo as code.
            .when(
                matches!(self.source, FileSource::Repo(_))
                    && matches!(self.content, Content::Text { .. })
                    && self.mode == Mode::Code,
                |d| {
                    let on = gitviber_ui::Settings::get(cx).blame;
                    d.child(
                        Button::new("blame")
                            .ghost()
                            .xsmall()
                            .label("Blame")
                            .toggle(on, cx)
                            .on_click(|_, _, cx| {
                                gitviber_ui::Settings::update(cx, |s| s.blame = !s.blame)
                            }),
                    )
                },
            )
            .when(
                self.previewable() && matches!(self.content, Content::Text { .. }) || svg,
                |d| {
                    let modes = [
                        Button::new("mode-code")
                            .ghost()
                            .xsmall()
                            .icon(IconName::FileCode)
                            .label("Code")
                            .toggle(self.mode == Mode::Code, cx)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_mode(Mode::Code, window, cx)
                            })),
                        Button::new("mode-preview")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Eye)
                            .label("Preview")
                            .toggle(self.mode == Mode::Preview, cx)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_mode(Mode::Preview, window, cx)
                            })),
                    ];
                    d.child(segmented(modes, cx))
                },
            )
            .child(
                Button::new("file-copy-path")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Copy)
                    .tooltip("Copy path")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let full = this.abs_path().to_string_lossy().into_owned();
                        cx.write_to_clipboard(ClipboardItem::new_string(full));
                        Toast::info("Path copied").show(window, cx);
                    })),
            )
            .child(
                Button::new("file-reveal")
                    .ghost()
                    .xsmall()
                    .icon(IconName::FolderSearch)
                    .tooltip(
                        gitviber_ui::keymap::command("file.reveal")
                            .map(|c| c.title)
                            .unwrap_or("Reveal"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.reveal_in_file_manager(cx))),
            )
            .child(
                Button::new("file-open-default")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ExternalLink)
                    .tooltip("Open in Default App")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let abs = this.abs_path();
                        cx.open_with_system(&abs);
                    })),
            )
    }
}

impl TabItem for FileView {
    /// A PDF's or a video's native view is placed from its paint, which a cached frame skips.
    fn cacheable(&self, cx: &App) -> bool {
        !matches!(&self.content, Content::Media(m) if m.read(cx).is_native())
    }

    fn tab_title(&self, _: &App) -> SharedString {
        let path = self.source.path();
        path.rsplit(['/', '\\'])
            .next()
            .unwrap_or(path)
            .to_string()
            .into()
    }

    fn tab_icon(&self, _: &App) -> TabIcon {
        TabIcon::File(self.source.path().to_string().into())
    }

    fn tab_tooltip(&self, _: &App) -> Option<SharedString> {
        Some(self.source.path().to_string().into())
    }

    fn tab_detail(&self, _: &App) -> Option<SharedString> {
        matches!(self.source, FileSource::External(_)).then(|| "read-only".into())
    }

    fn is_dirty(&self, cx: &App) -> bool {
        matches!(&self.content, Content::Text { code, .. } if code.read(cx).is_dirty())
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Task<bool>> {
        match &self.content {
            Content::Text { code, .. } => code.clone().update(cx, |c, cx| c.save_task(window, cx)),
            _ => None,
        }
    }

    /// Don't Save: the typing goes, here and in the copy that would bring it back.
    fn discard(&mut self, cx: &mut Context<Self>) {
        if let Content::Text { code, .. } = &self.content {
            code.update(cx, |c, cx| c.forget(cx));
        }
    }

    /// Typing outlives the tab in its recovery copy: only closing the tab asks about it.
    fn keeps_edits(&self, cx: &App) -> bool {
        matches!(&self.content, Content::Text { code, .. } if code.read(cx).keeps_edits())
    }

    /// An open repo file's text; never one outside the repo, which is read-only.
    fn can_save(&self, _: &App) -> bool {
        matches!(self.content, Content::Text { .. }) && matches!(self.source, FileSource::Repo(_))
    }

    fn tab_focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(match &self.content {
            Content::Text {
                preview: Some(p), ..
            } if self.mode == Mode::Preview => gpui_kit::Focusable::focus_handle(p.read(cx), cx),
            Content::Text { svg: Some(s), .. } if self.mode == Mode::Preview => {
                s.read(cx).focus_handle().clone()
            }
            Content::Text { code, .. } => code.read(cx).editor_focus(cx),
            Content::Media(m) => m.read(cx).focus_handle().clone(),
            _ => self.focus.clone(),
        })
    }
}

impl Render for FileView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme();
        let body =
            match &self.content {
                Content::Loading => div().size_full().into_any_element(),
                Content::Notice {
                    title,
                    detail,
                    open,
                } => {
                    let abs = self.abs_path();
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(div().text_color(t.foreground).child(title.clone()))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.subtle)
                                .child(detail.clone()),
                        )
                        .when(*open, |d| {
                            d.child(
                                Button::new("open-default")
                                    .small()
                                    .label("Open in Default App")
                                    .on_click(move |_, _, cx| cx.open_with_system(&abs)),
                            )
                        })
                        .when(self.lfs, |d| {
                            d.child(
                                Button::new("lfs-pull")
                                    .small()
                                    .label("Download with Git LFS")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.download_lfs(window, cx)
                                    })),
                            )
                        })
                        .into_any_element()
                }
                Content::Media(m) => m.clone().into_any_element(),
                Content::Text {
                    preview: Some(p), ..
                } if self.mode == Mode::Preview => p.clone().into_any_element(),
                Content::Text { svg: Some(s), .. } if self.mode == Mode::Preview => {
                    s.clone().into_any_element()
                }
                Content::Text { code, .. } => div()
                    .id("file-code")
                    .size_full()
                    .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                        cx.stop_propagation();
                        let dir = this.pinch.step(e);
                        if dir != 0 {
                            Settings::step_code_font(cx, dir);
                        }
                    }))
                    .child(code.clone())
                    .into_any_element(),
            };
        let ws = self.workspace.clone();
        div()
            .id("file-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(t.code(t.background))
            .on_action(
                cx.listener(move |this, _: &file::RevealInExplorer, window, cx| {
                    if let FileSource::Repo(path) = &this.source {
                        crate::reveal_in_explorer(&ws, path, window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &file::Reveal, _, cx| {
                this.reveal_in_file_manager(cx);
            }))
            .on_action(
                cx.listener(|this, _: &editor::CopyGitHubLink, _, cx| this.github_link(false, cx)),
            )
            .on_action(
                cx.listener(|this, _: &editor::OpenOnGitHub, _, cx| this.github_link(true, cx)),
            )
            .on_action(cx.listener(|this, _: &find::Next, _, cx| this.preview_step(1, cx)))
            .on_action(cx.listener(|this, _: &find::Prev, _, cx| this.preview_step(-1, cx)))
            .on_action(cx.listener(|this, _: &editor::Find, window, cx| {
                if this.shown_preview().is_some() {
                    this.open_find(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(self.header(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    // The find bar sits over the preview, outside it: ⌘= there sizes the text too.
                    .when(self.shown_preview().is_some(), |d| {
                        reading::zoom_keys(d.key_context(reading::ZOOM_CONTEXT))
                    })
                    .child(body)
                    .children(
                        self.find
                            .as_ref()
                            .filter(|_| self.find_open && self.shown_preview().is_some())
                            .map(|f| div().absolute().top_2().right_4().child(f.bar.clone())),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui_kit::{TestAppContext, VisualTestContext, point};

    use super::*;

    struct PinchHost {
        _ws: Entity<Workspace>,
        view: Entity<FileView>,
        leaked: Rc<Cell<usize>>,
    }

    impl Render for PinchHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let leaked = self.leaked.clone();
            div()
                .size_full()
                .on_pinch(move |_: &PinchEvent, _, _| leaked.set(leaked.get() + 1))
                .child(self.view.clone())
        }
    }

    #[gpui_kit::test]
    fn trackpad_pinch_scales_code_font_on_text_file_and_stops_propagation(cx: &mut TestAppContext) {
        let dir = gitviber_ui::test_support::config_dir("file-view-pinch");
        let file = dir.join("sample.rs");
        std::fs::write(&file, "fn main() {\n    println!(\"hi\");\n}\n").unwrap();
        cx.update(gitviber_ui::init);
        let ws = cx.update(|cx| cx.new(Workspace::new));
        let leaked = Rc::new(Cell::new(0usize));
        let path = file.to_string_lossy().into_owned();
        let handle = cx.add_window(|window, cx| {
            Workspace::register_window(&ws, window, cx);
            let view =
                cx.new(|cx| FileView::new(ws.downgrade(), FileSource::External(path), window, cx));
            let host = cx.new(|_| PinchHost {
                _ws: ws.clone(),
                view,
                leaked: leaked.clone(),
            });
            gpui_kit::base::Root::new(host, window, cx)
        });
        let cx = VisualTestContext::from_window(*handle, cx).into_mut();
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let size = |cx: &mut VisualTestContext| cx.update(|_, cx| Settings::get(cx).code_font_size);
        let pinch = |delta: f32, cx: &mut VisualTestContext| {
            cx.simulate_event(PinchEvent {
                position: point(px(300.), px(250.)),
                delta,
                ..Default::default()
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        };
        let before = size(cx);
        pinch(0.05, cx);
        assert_eq!(size(cx), before, "below deadzone");
        pinch(0.05, cx);
        assert_eq!(size(cx), before + 0.5, "code font stepped up");
        pinch(-0.1, cx);
        assert_eq!(size(cx), before, "code font stepped back down");
        assert_eq!(
            leaked.get(),
            0,
            "pinch stopped at code container so workspace won't double-zoom"
        );
        cx.update(|_, cx| Settings::step_code_font(cx, 0));
    }
}
