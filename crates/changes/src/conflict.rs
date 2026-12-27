//! A conflicted file, block by block: each conflict's two sides with the merge base they both
//! changed a click away, and a choice for it (current, incoming, both, or written by hand). The
//! text between folds to a few lines; the result can be previewed whole. Once every block is
//! chosen, Mark resolved writes the file and stages it. A conflict with no blocks to choose in
//! (a deleted side, a binary, Git LFS files, markers already gone) keeps one side of the whole
//! file instead. The conflicts can also go to the worktree's agent, or to the merge tool git's
//! config names.

use crate::model::conflicts::{
    Choice, Pick, WholeFile, bases_for, ends_with_newline, for_terminal, is_crlf, lfs_file,
    merging_what, partly_resolved, resolve_prompt, result_lines, same_blocks, side_names,
    tool_can_open, tool_name, whole_file,
};
use crate::model::text::{Block, Parsed, Segment, parse_conflicts};
use crate::model::versions::{Lines, Version, choice_source, result_sources, versions};
use crate::toasts::{git_error, with_undo};
use gitviber_core::api;
use gitviber_core::git::Side as GitSide;
use gitviber_diff::highlight::{self, Highlighted, LineStyles};
use gitviber_diff::language::language_for;
use gitviber_diff::model::indent::indent_unit;
use gitviber_diff::{DiffStyle, code_line};
use gitviber_terminal::agent::{Handoff, handoff_to};
use gitviber_ui::actions::{conflict, diff};
use gitviber_ui::keymap::shortcut_label;
use gitviber_ui::memory::Live;
use gitviber_ui::settings::PinchZoom;
use gitviber_ui::widgets::{FileIcon, PathLabel, Toggle as _};
use gitviber_ui::workspace::{SaveDone, Toast, Workspace, save_signal};
use gitviber_ui::{ActiveAppTheme as _, AppTheme, Settings};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::input::Rope;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable, Font,
    Hsla, InteractiveElement as _, IntoElement, ParentElement as _, PinchEvent, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// Unchanged lines a fold between conflicts leaves on each side.
const CONTEXT: usize = 3;

struct Loaded {
    /// The file as read: a save checks nothing changed it since.
    text: String,
    lossy: bool,
    /// None when it can't be split into blocks: not UTF-8, or a marker left open.
    parsed: Option<Parsed>,
    /// Whether each side's file ends with a newline, for a conflict at the very end.
    sides: Option<(bool, bool)>,
    crlf: bool,
    /// Each side's size when a side is a Git LFS pointer: chosen whole, never by blocks.
    lfs: Option<[Option<u64>; 2]>,
    /// Spaces an indentation level, widened when drawn (model::indent).
    unit: usize,
    /// Where each segment is in ours, theirs and the base, and their syntax colors once parsed
    /// (boxed: a parse is large, and a State is mostly Loading).
    lines: Lines,
    colors: Box<[Option<Highlighted>; 3]>,
}

/// What a block's text box opens with: both sides, without the markers.
fn both_sides(b: &Block) -> String {
    let lines = b.ours.iter().chain(&b.theirs);
    lines
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a read gives, off the main thread.
struct Read {
    text: String,
    lossy: bool,
    parsed: Option<Parsed>,
    sides: Option<(bool, bool)>,
    lfs: Option<[Option<u64>; 2]>,
    unit: usize,
    bases: Vec<Option<Vec<String>>>,
    /// The versions to parse for colors, and their language.
    texts: [String; 3],
    lines: Lines,
    language: &'static str,
}

impl Read {
    fn of(core: &gitviber_core::Core, path: String) -> Result<Read, String> {
        let f = api::files::read_file(core, path.clone())?;
        let text = if f.exists && !f.binary && !f.too_large {
            f.text
        } else {
            String::new()
        };
        // The file merged again in diff3 style, for the bases git's default style doesn't
        // write, and how each side ends.
        let sides = api::changes::conflict_base(core, path.clone())
            .ok()
            .flatten();
        let lfs = sides.as_ref().and_then(|s| s.lfs);
        let parsed = if f.lossy || lfs.is_some() {
            None
        } else {
            parse_conflicts(&text)
        };
        let rebuilt = sides
            .as_ref()
            .and_then(|s| s.merged.as_deref())
            .and_then(parse_conflicts);
        let bases = bases_for(
            &parsed.as_ref().map(conflict_blocks).unwrap_or_default(),
            &rebuilt.as_ref().map(conflict_blocks).unwrap_or_default(),
        );
        let (texts, lines) = parsed
            .as_ref()
            .map(|p| versions(p, &bases))
            .unwrap_or_default();
        // Told from ours without the markers, which would make JSON look like YAML.
        let language = language_for(&path, Some(&texts[0]));
        Ok(Read {
            unit: indent_unit([text.as_str()]),
            lossy: f.lossy,
            sides: sides.map(|s| (s.ours_newline, s.theirs_newline)),
            lfs,
            parsed,
            text,
            bases,
            texts,
            lines,
            language,
        })
    }
}

enum State {
    Loading,
    Failed(String),
    Loaded(Loaded),
}

enum Saved {
    Done,
    /// The file changed on disk since it was read.
    Changed,
}

pub struct ConflictView {
    /// On the repo the conflict is in.
    core: Arc<gitviber_core::Core>,
    path: String,
    /// git's two-letter conflict status: UU, AA, UD, DU, AU, UA or DD.
    code: String,
    state: State,
    choices: HashMap<usize, Choice>,
    /// Blocks being written by hand, by block.
    editing: HashMap<usize, Entity<TextareaState>>,
    /// Text written by hand for blocks the file no longer has, shown to copy: it was read again
    /// after something else changed it.
    leftover: Vec<String>,
    /// Each block's merge base; None where it can't be told.
    bases: Vec<Option<Vec<String>>>,
    /// Blocks whose base is shown; the ones the file wrote a base for (diff3 style) start so.
    open_bases: HashSet<usize>,
    /// Folded runs of text between conflicts opened, by segment.
    open_runs: HashSet<usize>,
    preview: bool,
    /// The block the keys choose for (F7 / ⇧F7 move it), outlined while the view has focus.
    cursor: usize,
    /// Without blocks: the side 1 or 2 picked, outlined; ⌘↵ keeps it.
    whole_pick: Option<GitSide>,
    scroll: ScrollHandle,
    /// In a rebase the sides swap meaning: HEAD is the base, incoming the user's own commit.
    rebase: bool,
    /// The merge tool git's config names.
    merge_tool: Option<String>,
    /// The tool is open on the file: a second click waits for it.
    in_tool: bool,
    focus: FocusHandle,
    busy: bool,
    _load: Task<()>,
    pinch: PinchZoom,
    _save: Task<()>,
    _tool: Task<()>,
    _ask: Task<()>,
    _live: Live,
}

fn conflict_blocks(p: &Parsed) -> Vec<&Block> {
    p.segments
        .iter()
        .filter_map(|s| match s {
            Segment::Conflict(b) => Some(b),
            Segment::Text(_) => None,
        })
        .collect()
}

impl ConflictView {
    pub fn new(path: String, code: String, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = ConflictView {
            core: crate::core(cx).here(),
            path,
            code,
            state: State::Loading,
            choices: HashMap::new(),
            editing: HashMap::new(),
            leftover: vec![],
            bases: vec![],
            open_bases: HashSet::new(),
            open_runs: HashSet::new(),
            preview: false,
            cursor: 0,
            whole_pick: None,
            scroll: ScrollHandle::new(),
            rebase: false,
            merge_tool: None,
            in_tool: false,
            focus: cx.focus_handle(),
            busy: false,
            pinch: PinchZoom::new(),
            _load: Task::ready(()),
            _save: Task::ready(()),
            _tool: Task::ready(()),
            _ask: Task::ready(()),
            _live: Live::new("ConflictView"),
        };
        view.refresh(cx);
        view
    }

    /// Reads and writes in the repo at `root` from here on, the tab's own.
    pub fn set_root(&mut self, root: &Path, cx: &mut Context<Self>) {
        let same = self.core.repo().is_ok_and(|r| r == root);
        self.core = self.core.at(root);
        if !same {
            self.refresh(cx);
        }
    }

    /// The choices made, with what's typed in the boxes still open.
    fn choices_so_far(&self, cx: &App) -> HashMap<usize, Choice> {
        let mut all = self.choices.clone();
        let blocks = self.blocks();
        for (i, state) in &self.editing {
            let text = state.read(cx).value();
            if blocks
                .get(*i)
                .is_some_and(|b| both_sides(b) != text.as_ref())
            {
                all.insert(*i, Choice::custom(&text));
            }
        }
        all
    }

    /// Resolving has begun and the file doesn't have it yet.
    pub fn is_dirty(&self, cx: &App) -> bool {
        !self.leftover.is_empty() || !self.choices_so_far(cx).is_empty()
    }

    /// Don't Save: the choices and the text go.
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        self.choices.clear();
        self.editing.clear();
        self.leftover.clear();
        self.refresh(cx);
    }

    /// Save, when closing the tab would lose what's done so far: the blocks decided go into the
    /// file, the rest keep their markers. It stays in conflict: only Mark resolved stages it.
    pub fn save_progress(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let (done, saved) = save_signal(cx);
        let choices = self.choices_so_far(cx);
        if self.busy {
            return saved;
        }
        let State::Loaded(l) = &self.state else {
            return saved;
        };
        let complete = l
            .parsed
            .as_ref()
            .filter(|p| choices.len() == conflict_blocks(p).len() && !choices.is_empty());
        let out = match complete {
            Some(parsed) => resolved_text(l, parsed, &choices),
            None => partly_resolved(&l.text, &choices, l.crlf),
        };
        self.write(out, Some(done), window, cx);
        saved
    }

    /// The repo changed on disk: read again, unless the user started resolving.
    pub fn repo_changed(&mut self, cx: &mut Context<Self>) {
        if self.choices.is_empty() && self.editing.is_empty() {
            self.refresh(cx);
        }
    }

    /// Reads the file again, with its base, the merge tool and what operation is going on;
    /// then its syntax colors, which it's drawn without until they're in.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let (core, path) = (self.core.clone(), self.path.clone());
        let theme = DiffStyle::get(cx).syntax.clone();
        self._load = cx.spawn(async move |this, cx| {
            let (read, tools, rebase) = cx
                .background_spawn(async move {
                    let tools = api::changes::external_tools(&core).ok();
                    let rebase = api::changes::status(&core)
                        .ok()
                        .and_then(|s| s.operation)
                        .is_some_and(|o| o.kind == "rebase");
                    (Read::of(&core, path), tools, rebase)
                })
                .await;
            let to_color = this
                .update(cx, |this, cx| {
                    this.merge_tool = tools.and_then(|t| t.merge);
                    this.rebase = rebase;
                    cx.notify();
                    let r = match read {
                        // What was chosen stays, over the file as it was last read.
                        Err(_) if this.is_dirty(cx) => return None,
                        Err(e) => {
                            this.state = State::Failed(e);
                            return None;
                        }
                        Ok(r) => r,
                    };
                    let blocks = r.parsed.as_ref().map(conflict_blocks).unwrap_or_default();
                    this.open_bases = (0..blocks.len())
                        .filter(|&i| blocks[i].base.is_some())
                        .collect();
                    let n = blocks.len();
                    this.carry_over(&blocks, cx);
                    this.cursor = this.cursor.min(n.saturating_sub(1));
                    this.bases = r.bases;
                    this.state = State::Loaded(Loaded {
                        unit: r.unit,
                        crlf: is_crlf(&r.text),
                        lossy: r.lossy,
                        sides: r.sides,
                        lfs: r.lfs,
                        parsed: r.parsed,
                        text: r.text,
                        lines: r.lines,
                        colors: Box::default(),
                    });
                    Some((r.texts, r.language))
                })
                .ok()
                .flatten();
            let Some((texts, language)) = to_color else {
                return;
            };
            let parsed = cx
                .background_spawn(async move {
                    texts.map(|t| {
                        let rope = Rope::from(t.as_str());
                        let h = (!t.is_empty()).then(|| highlight::parse(language, &rope))?;
                        Some((h?, rope))
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                if let State::Loaded(l) = &mut this.state {
                    for (side, p) in l.colors.iter_mut().zip(parsed) {
                        *side = p.map(|(h, rope)| Highlighted::new(h, rope, theme.clone()));
                    }
                    cx.notify();
                }
            })
            .ok();
        });
    }

    /// Takes the choices along to the file's blocks as read again. Text written by hand for one
    /// that isn't there any more is kept to copy.
    fn carry_over(&mut self, blocks: &[&Block], cx: &App) {
        let old: Vec<Block> = self.blocks().into_iter().cloned().collect();
        let typed = self.choices_so_far(cx);
        let mut lost: Vec<(usize, String)> = vec![];
        let to = same_blocks(&old, blocks);
        let to = |i: usize| to.get(i).copied().flatten();
        for (i, c) in std::mem::take(&mut self.choices) {
            if let Some(at) = to(i) {
                self.choices.insert(at, c);
            }
        }
        for (i, state) in std::mem::take(&mut self.editing) {
            if let Some(at) = to(i) {
                self.editing.insert(at, state);
            }
        }
        for (i, c) in typed {
            if c.kind == Pick::Custom && to(i).is_none() {
                lost.push((i, c.lines.join("\n")));
            }
        }
        lost.sort();
        self.leftover.extend(lost.into_iter().map(|(_, text)| text));
    }

    fn blocks(&self) -> Vec<&Block> {
        match &self.state {
            State::Loaded(Loaded {
                parsed: Some(p), ..
            }) => conflict_blocks(p),
            _ => vec![],
        }
    }

    /// A card's buttons and the keys; a click there takes the keys' cursor along.
    fn choose(&mut self, block: usize, kind: Pick, cx: &mut Context<Self>) {
        self.cursor = block;
        if let Some(b) = self.blocks().get(block) {
            let choice = Choice::of(b, kind);
            self.choices.insert(block, choice);
            cx.notify();
        }
    }

    /// Every block takes a side, but those written by hand: as with the keys, only a click on
    /// their card undoes them.
    fn choose_all(&mut self, kind: Pick, window: &mut Window, cx: &mut Context<Self>) {
        let mut all: HashMap<usize, Choice> = self
            .blocks()
            .iter()
            .map(|b| Choice::of(b, kind))
            .enumerate()
            .collect();
        let by_hand = self.choices_so_far(cx);
        let by_hand = by_hand.iter().filter(|(_, c)| c.kind == Pick::Custom);
        let mut kept: Vec<usize> = by_hand.map(|(i, _)| *i).collect();
        kept.sort();
        for i in &kept {
            all.remove(i);
            all.extend(self.choices.remove_entry(i));
        }
        self.editing.retain(|i, _| kept.contains(i));
        self.choices = all;
        cx.notify();
        if !kept.is_empty() {
            let names: Vec<String> = kept.iter().map(|i| (i + 1).to_string()).collect();
            let what = if kept.len() == 1 {
                "Conflict"
            } else {
                "Conflicts"
            };
            let why = Toast::info("Written by hand. Undo it on its card to pick a side.");
            self.toast(
                why.title(format!("{what} {} kept", names.join(", "))),
                window,
                cx,
            );
        }
    }

    fn undo(&mut self, block: usize, cx: &mut Context<Self>) {
        self.cursor = block;
        self.choices.remove(&block);
        cx.notify();
    }

    /// Both sides in a text box, to write the block as it should be.
    fn edit(&mut self, block: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor = block;
        let Some(b) = self.blocks().get(block).copied() else {
            return;
        };
        let rows = (b.ours.len() + b.theirs.len() + 1).min(24);
        let text = both_sides(b);
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(rows)
                .default_value(text)
        });
        state.update(cx, |s, cx| s.focus(window, cx));
        self.editing.insert(block, state);
        cx.notify();
    }

    /// The box's text becomes the block's; the keys go on from the view.
    fn use_edit(&mut self, block: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor = block;
        if let Some(state) = self.editing.remove(&block) {
            let text = state.read(cx).value();
            self.choices.insert(block, Choice::custom(&text));
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn cancel_edit(&mut self, block: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor = block;
        self.editing.remove(&block);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn toggle_base(&mut self, block: usize, cx: &mut Context<Self>) {
        if !self.open_bases.remove(&block) {
            self.open_bases.insert(block);
        }
        cx.notify();
    }

    /// F7 / ⇧F7: the next or previous block, brought into view.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.blocks().len();
        if n == 0 || self.leave_preview(cx) {
            return;
        }
        self.cursor = self.cursor.saturating_add_signed(by).min(n - 1);
        self.show_cursor();
        cx.notify();
    }

    /// The keys act on blocks in sight: the first key in Preview goes back to them, to the
    /// keys' block, and does nothing else.
    fn leave_preview(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.preview {
            return false;
        }
        self.preview = false;
        self.show_cursor();
        cx.notify();
        true
    }

    /// The scroll's children are the file's segments, one each.
    fn show_cursor(&self) {
        let State::Loaded(Loaded {
            parsed: Some(p), ..
        }) = &self.state
        else {
            return;
        };
        let seg = p
            .segments
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s, Segment::Conflict(_)))
            .nth(self.cursor);
        if let Some((seg, _)) = seg.filter(|_| !self.preview) {
            self.scroll.scroll_to_top_of_item(seg);
        }
    }

    /// The first block after `from` with no choice yet, going round.
    fn next_open(&self, from: usize) -> Option<usize> {
        let n = self.blocks().len();
        (1..=n)
            .map(|d| (from + d) % n)
            .find(|i| !self.choices.contains_key(i))
    }

    /// The keys decided block `from`: on to the next one left.
    fn advance(&mut self, from: usize) {
        if let Some(next) = self.next_open(from) {
            self.cursor = next;
            self.show_cursor();
        }
    }

    /// 1, 2, 3: the cursor's block takes a side; an open one then hands the cursor to the next
    /// block left. A side chosen before is replaced; text written by hand never is, only a
    /// click on its card undoes it. Without blocks the key only picks a side of the whole file.
    fn pick(&mut self, kind: Pick, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !matches!(self.state, State::Loaded(_)) || self.leave_preview(cx) {
            return;
        }
        if self.blocks().is_empty() {
            self.whole_pick = match kind {
                Pick::Ours => Some(GitSide::Ours),
                Pick::Theirs => Some(GitSide::Theirs),
                _ => return,
            };
            return cx.notify();
        }
        let at = self.cursor;
        let by_hand = self.editing.contains_key(&at)
            || self
                .choices
                .get(&at)
                .is_some_and(|c| c.kind == Pick::Custom);
        if by_hand {
            let why = Toast::info("It was written by hand. Undo it on its card to pick a side.");
            return self.toast(why.title(format!("Conflict {} kept", at + 1)), window, cx);
        }
        let open = !self.choices.contains_key(&at);
        self.choose(at, kind, cx);
        if open {
            self.advance(at);
        }
    }

    /// ⌘↵ in the box a block is written in: Use this, and on to the next block left.
    fn done_editing(&mut self, block: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.use_edit(block, window, cx);
        self.advance(block);
    }

    /// ⌘↵: Mark resolved, or the side 1 or 2 picked of a whole file. With blocks left, the
    /// cursor goes to the first and the toast says so.
    fn mark_resolved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Loaded(l) = &self.state else {
            return;
        };
        let as_is = self.whole_choice(l).as_is;
        if self.busy {
            return;
        }
        let n = self.blocks().len();
        if n == 0 {
            if self.whole_pick.is_some() || as_is {
                self.resolve_whole(self.whole_pick, window, cx);
            } else {
                let why = Toast::info("Pick the side of the file to keep.");
                self.toast(why.title("Not marked resolved yet"), window, cx);
            }
            return;
        }
        let Some(first) = (0..n).find(|i| !self.choices.contains_key(i)) else {
            return self.save(window, cx);
        };
        let left = n - self.choices.len();
        self.preview = false;
        self.cursor = first;
        self.show_cursor();
        cx.notify();
        let why = Toast::info(format!(
            "{left} {} no choice yet.",
            if left == 1 {
                "block has"
            } else {
                "blocks have"
            }
        ));
        self.toast(why.title("Not marked resolved yet"), window, cx);
    }

    /// Resolved: the tab goes on to the next conflicted file in Changes.
    fn move_on(&self, window: &Window, cx: &mut App) {
        // Another project open by now: the list there isn't this file's.
        if self.core.repo().ok() != crate::core(cx).repo().ok() {
            return;
        }
        let panel = Workspace::for_window(window, cx).and_then(|ws| {
            let p = ws.read(cx).built_panel("changes")?.view();
            p.downcast::<crate::ChangesPanel>().ok()
        });
        if let Some(p) = panel {
            p.update(cx, |p, cx| p.resolved(&self.path, cx));
        }
    }

    fn toast(&self, toast: Toast, window: &Window, cx: &mut App) {
        if let Some(ws) = Workspace::for_window(window, cx) {
            ws.update(cx, |ws, cx| ws.toast(toast, cx));
        }
    }

    /// Mark resolved: writes the file the choices make and stages it.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Loaded(l) = &self.state else {
            return;
        };
        let Some(parsed) = &l.parsed else { return };
        let n = conflict_blocks(parsed).len();
        if n == 0 || self.choices.len() < n {
            return;
        }
        let out = resolved_text(l, parsed, &self.choices);
        self.write(out, None, window, cx);
    }

    /// Writes `out` and stages it, or with `progress` only writes it and answers there. Nothing
    /// is overwritten when something changed the file since it was read: it's read again, and
    /// the choices stay on the conflicts that are still the same. A write that failed changes
    /// nothing here.
    fn write(
        &mut self,
        out: String,
        progress: Option<SaveDone>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let State::Loaded(l) = &self.state else {
            return;
        };
        let (core, path, read) = (self.core.clone(), self.path.clone(), l.text.clone());
        let stage = progress.is_none();
        self.busy = true;
        cx.notify();
        self._save = cx.spawn_in(window, async move |this, cx| {
            let p = path.clone();
            let result = cx
                .background_spawn(async move {
                    let now = api::files::read_file(&core, p.clone())?;
                    // Written already, by a try whose staging failed.
                    if now.text != read && now.text != out {
                        return Ok(Saved::Changed);
                    }
                    api::files::write_file(&core, p.clone(), out)?;
                    if stage {
                        api::changes::stage(&core, vec![p], false)?;
                    }
                    Ok::<_, String>(Saved::Done)
                })
                .await;
            let saved = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                cx.notify();
                let written = matches!(result, Ok(Saved::Done));
                let toast = match result {
                    Ok(Saved::Done) => {
                        if stage {
                            this.move_on(window, cx);
                        }
                        this.choices.clear();
                        this.editing.clear();
                        this.refresh(cx);
                        stage.then(|| Toast::success(path.clone()).title("Conflict resolved"))
                    }
                    Ok(Saved::Changed) => {
                        this.refresh(cx);
                        Some(
                            Toast::error("Nothing was overwritten. Your choices stay on the conflicts that are still the same.")
                                .title("File changed on disk"),
                        )
                    }
                    Err(e) => Some(git_error("Could not save resolution", &e, &vec![])),
                };
                if let Some(toast) = toast {
                    this.toast(toast, window, cx);
                }
                // Text left over has no place in the file: the tab stays for it.
                written && this.leftover.is_empty()
            });
            if let Some(done) = progress {
                done.done(saved.unwrap_or(false));
            }
        });
    }

    /// For a conflict with no blocks: one side of the whole file, or the file as it is.
    fn resolve_whole(
        &mut self,
        side: Option<GitSide>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (core, path) = (self.core.clone(), self.path.clone());
        let ws = Workspace::for_window(window, cx).map(|ws| ws.downgrade());
        let as_is = side.is_none();
        self.whole_pick = None;
        self.busy = true;
        cx.notify();
        self._save = cx.spawn_in(window, async move |this, cx| {
            let p = path.clone();
            let result = cx
                .background_spawn(async move {
                    let entry = match side {
                        Some(side) => api::changes::resolve_sides(&core, vec![p], side)?,
                        None => {
                            api::changes::stage(&core, vec![p], false)?;
                            None
                        }
                    };
                    Ok::<_, String>((entry, core.repo().ok()))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                if result.is_ok() {
                    this.move_on(window, cx);
                }
                let toast = match (result, as_is) {
                    (Ok(_), true) => Toast::success(path.clone()).title("Marked resolved"),
                    (Ok((entry, repo)), false) => {
                        let done = Toast::success(path.clone()).title("Conflict resolved");
                        match ws {
                            Some(ws) => with_undo(done, entry, repo, ws),
                            None => done,
                        }
                    }
                    (Err(e), true) => git_error("Could not mark resolved", &e, &vec![]),
                    (Err(e), false) => git_error("Could not resolve", &e, &vec![]),
                };
                this.toast(toast, window, cx);
                this.refresh(cx);
            })
            .ok();
        });
    }

    /// Hands every conflicted file to the agent running in this worktree's terminal; without
    /// one, or while it's busy, the toast offers the prompt to copy.
    fn ask_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (core, path) = (self.core.clone(), self.path.clone());
        let theirs = self.blocks().first().map(|b| b.theirs_label.clone());
        self._ask = cx.spawn_in(window, async move |this, cx| {
            let status = cx
                .background_spawn(async move { api::changes::status(&core) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let Ok(status) = status else {
                    return;
                };
                let mut files: Vec<String> =
                    status.conflicted.iter().map(|f| f.path.clone()).collect();
                if files.is_empty() {
                    files.push(path.clone());
                }
                let op = status.operation.as_ref();
                let merging = merging_what(
                    op.map(|o| o.kind.as_str()),
                    op.and_then(|o| o.subject.as_deref()),
                    status.branch.as_deref(),
                    theirs.as_deref(),
                );
                let prompt = resolve_prompt(&files, merging.as_deref());
                let root = Path::new(&status.root);
                let agent = gitviber_terminal::worktree_agent(root, cx);
                let offer = |title: String, why: &str| {
                    let prompt = prompt.clone();
                    Toast::info(format!("{why}, or copy the prompt for it."))
                        .title(title)
                        .action("Copy prompt", move |_, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(prompt.clone()))
                        })
                };
                let toast = match handoff_to(agent.as_ref()) {
                    Handoff::Paste
                        if gitviber_terminal::paste_to_agent(
                            root,
                            &for_terminal(&prompt),
                            window,
                            cx,
                        ) =>
                    {
                        return;
                    }
                    Handoff::Wait { name, working } => offer(
                        format!(
                            "{name} is {}",
                            if working {
                                "working"
                            } else {
                                "asking something"
                            }
                        ),
                        "Ask again once it's free",
                    ),
                    _ => offer(
                        "No agent running in this worktree".into(),
                        "Start one in a terminal here",
                    ),
                };
                this.toast(toast, window, cx);
            })
            .ok();
        });
    }

    /// Opens the merge tool on the file; it's read again once the tool is closed, git having
    /// staged it if it was merged.
    fn open_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tool) = self.merge_tool.clone().filter(|_| !self.in_tool) else {
            return;
        };
        let (core, path) = (self.core.clone(), self.path.clone());
        self.in_tool = true;
        cx.notify();
        self._tool = cx.spawn_in(window, async move |this, cx| {
            let p = path.clone();
            let result = cx
                .background_spawn(async move { api::changes::open_merge_tool(&core, p) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.in_tool = false;
                let name = tool_name(&tool);
                let toast = match result {
                    Ok(()) => {
                        Toast::success(format!("{path}, in {name}")).title("Conflict resolved")
                    }
                    Err(e) => Toast::info(e).title(format!("{path} is still in conflict")),
                };
                this.toast(toast, window, cx);
                // Its blocks gone, text written by hand for them is kept to copy.
                this.refresh(cx);
            })
            .ok();
        });
    }
}

/// The whole file, every block chosen.
fn resolved_text(l: &Loaded, parsed: &Parsed, choices: &HashMap<usize, Choice>) -> String {
    let n = conflict_blocks(parsed).len();
    let last = match parsed.segments.last() {
        Some(Segment::Conflict(_)) => choices.get(&(n - 1)).map(|c| c.kind),
        _ => None,
    };
    let mut out = result_lines(parsed, choices, l.crlf).join("\n");
    if ends_with_newline(parsed, last, l.sides) {
        out.push('\n');
    }
    out
}

#[cfg(test)]
impl ConflictView {
    pub(crate) fn bases_for_test(&self) -> Vec<Option<Vec<String>>> {
        self.bases.clone()
    }

    pub(crate) fn leftover_for_test(&self) -> &[String] {
        &self.leftover
    }

    pub(crate) fn ask_agent_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_agent(window, cx);
    }

    pub(crate) fn act_for_test(
        &mut self,
        act: TestAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match act {
            TestAct::Choose(b, kind) => self.choose(b, kind, cx),
            TestAct::All(kind) => self.choose_all(kind, window, cx),
            TestAct::Edit(b, text) => {
                self.edit(b, window, cx);
                if let Some(s) = self.editing.get(&b) {
                    s.update(cx, |s, cx| s.set_value(text, window, cx));
                }
                self.use_edit(b, window, cx);
            }
            TestAct::Open(b, text) => {
                self.edit(b, window, cx);
                if let Some(s) = self.editing.get(&b) {
                    s.update(cx, |s, cx| s.set_value(text, window, cx));
                }
            }
            TestAct::Preview => self.preview = true,
            TestAct::Save => self.save(window, cx),
            TestAct::Whole(side) => self.resolve_whole(side, window, cx),
        }
    }

    pub(crate) fn styles_for_test(
        &self,
        at: (usize, Version, usize),
        cx: &App,
    ) -> Option<LineStyles> {
        let State::Loaded(l) = &self.state else {
            return None;
        };
        let style = DiffStyle::get(cx);
        let look = Look {
            style,
            font: style.code_font(cx),
            unit: l.unit,
            colors: Some((&l.lines, &*l.colors)),
        };
        look.styles(at)
    }

    pub(crate) fn indent_unit_for_test(&self) -> Option<usize> {
        match &self.state {
            State::Loaded(l) => Some(l.unit),
            _ => None,
        }
    }

    pub(crate) fn whole_file_for_test(&self) -> Option<crate::model::conflicts::WholeFile> {
        match &self.state {
            State::Loaded(l) if self.blocks().is_empty() => Some(self.whole_choice(l)),
            _ => None,
        }
    }
}

#[cfg(test)]
pub(crate) enum TestAct {
    Choose(usize, Pick),
    All(Pick),
    Edit(usize, String),
    /// The block's edit box open with this text in it, and focused.
    Open(usize, String),
    Preview,
    Save,
    Whole(Option<GitSide>),
}

impl Focusable for ConflictView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// How code is drawn here, as in the diffs: in its syntax colors, ligatures as Settings has
/// them, and indentation widened to 4 columns a level (`unit`: the file's own step), tabs to
/// the next stop.
struct Look<'a> {
    style: &'a DiffStyle,
    font: Font,
    unit: usize,
    /// Where each segment is in the versions, and their colors (None before they're parsed).
    colors: Option<(&'a Lines, &'a [Option<Highlighted>; 3])>,
}

impl Look<'_> {
    /// The colors of line `ix` of segment `seg`'s part in `v`.
    fn styles(&self, (seg, v, ix): (usize, Version, usize)) -> Option<LineStyles> {
        let (lines, sides) = self.colors?;
        sides[v as usize]
            .as_ref()?
            .line(lines.at(seg, v, ix)?, &self.style.syntax)
    }
}

/// `lines` in `color` (the theme's foreground for None), each in its syntax colors: `from`
/// says where line `i` is in the versions.
fn code_lines(
    lines: &[String],
    color: Option<Hsla>,
    look: &Look,
    from: impl Fn(usize) -> Option<(usize, Version, usize)>,
) -> gpui_kit::Div {
    let style = look.style;
    let fg = color.unwrap_or(style.colors.foreground);
    v_flex()
        .w_full()
        .py_0p5()
        .font_family(style.font_family.clone())
        .font_features(look.font.features.clone())
        .text_size(style.font_size)
        .line_height(style.line_px())
        .children(lines.iter().enumerate().map(|(i, l)| {
            let l = l.strip_suffix('\r').unwrap_or(l);
            let styles = from(i).and_then(|at| look.styles(at));
            div()
                .px_4()
                .min_h(style.line_px())
                .whitespace_nowrap()
                .child(code_line(l, styles.as_ref(), look.unit, &look.font, fg))
        }))
}

impl ConflictView {
    /// Unchanged text between conflicts, folded to a few lines each side.
    fn text_run(
        &self,
        seg: usize,
        lines: &[String],
        t: &AppTheme,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dim = Some(t.foreground.opacity(0.7));
        let from = |skip: usize| move |i: usize| Some((seg, Version::Ours, skip + i));
        if self.open_runs.contains(&seg) || lines.len() <= CONTEXT * 2 + 1 {
            return code_lines(lines, dim, look, from(0)).into_any_element();
        }
        let last = lines.len() - CONTEXT;
        v_flex()
            .child(code_lines(&lines[..CONTEXT], dim, look, from(0)))
            .child(
                h_flex()
                    .id(("fold", seg))
                    .gap_2()
                    .px_4()
                    .py_1()
                    .border_y_1()
                    .border_color(t.border)
                    .bg(t.panel)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.elevated))
                    .text_size(px(11.5))
                    .text_color(t.subtle)
                    .child(Icon::new(Lucide::ChevronsUpDown).xsmall())
                    .child(format!("{} unchanged lines", lines.len() - CONTEXT * 2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_runs.insert(seg);
                        cx.notify();
                    })),
            )
            .child(code_lines(&lines[last..], dim, look, from(last)))
            .into_any_element()
    }

    /// One side of block segment `seg`, its version `v`.
    fn side(
        title: &str,
        label: &str,
        tone: Hsla,
        (seg, v, lines): (usize, Version, &[String]),
        t: &AppTheme,
        look: &Look,
    ) -> gpui_kit::Div {
        v_flex()
            .border_l_2()
            .border_color(tone)
            .bg(tone.opacity(0.1))
            .child(
                h_flex()
                    .gap_2()
                    .px_4()
                    .pt_1p5()
                    .text_size(px(10.5))
                    .text_color(t.muted_foreground)
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(title.to_uppercase()),
                    )
                    .when(!label.is_empty(), |el| {
                        el.child(
                            div()
                                .font_family(look.style.font_family.clone())
                                .text_color(t.subtle)
                                .child(label.to_string()),
                        )
                    }),
            )
            .child(if lines.is_empty() {
                div()
                    .px_4()
                    .pb_1p5()
                    .text_size(px(11.5))
                    .italic()
                    .text_color(t.subtle)
                    .child("(empty)")
            } else {
                code_lines(lines, None, look, |i| Some((seg, v, i))).pb_1()
            })
    }

    #[allow(clippy::too_many_arguments)]
    /// Block `i` of `n`, segment `seg`; `at`: the keys' block.
    fn card(
        &self,
        (i, n, seg, at): (usize, usize, usize, bool),
        b: &Block,
        names: (&str, &str),
        t: &AppTheme,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let choice = self.choices.get(&i);
        let editing = self.editing.get(&i).cloned();
        let label = choice.map(|c| match c.kind {
            Pick::Ours => format!("Accepted {}", names.0.to_lowercase()),
            Pick::Theirs => format!("Accepted {}", names.1.to_lowercase()),
            Pick::Both => "Accepted both".into(),
            Pick::Custom => "Edited".into(),
        });
        let button = |id: &str, text: &'static str| {
            Button::new(SharedString::from(format!("{id}-{i}")))
                .xsmall()
                .label(text)
        };
        let buttons: Vec<AnyElement> = if choice.is_some() {
            vec![
                button("undo", "Undo")
                    .ghost()
                    .icon(Lucide::Undo2)
                    .on_click(cx.listener(move |this, _, _, cx| this.undo(i, cx)))
                    .into_any_element(),
            ]
        } else if editing.is_some() {
            vec![
                button("cancel", "Cancel")
                    .ghost()
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.cancel_edit(i, window, cx)),
                    )
                    .into_any_element(),
                button("use", "Use this")
                    .primary()
                    .on_click(cx.listener(move |this, _, window, cx| this.use_edit(i, window, cx)))
                    .into_any_element(),
            ]
        } else {
            vec![
                button("ours", "Accept current")
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(i, Pick::Ours, cx)))
                    .into_any_element(),
                button("theirs", "Accept incoming")
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(i, Pick::Theirs, cx)))
                    .into_any_element(),
                button("both", "Accept both")
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(i, Pick::Both, cx)))
                    .into_any_element(),
                button("edit", "Edit")
                    .ghost()
                    .icon(Lucide::Pencil)
                    .on_click(cx.listener(move |this, _, window, cx| this.edit(i, window, cx)))
                    .into_any_element(),
            ]
        };
        let tone = if choice.is_some() {
            t.added
        } else {
            t.conflict
        };
        let body = if let Some(c) = choice {
            code_lines(&c.lines, None, look, |ix| {
                choice_source(c, b, ix).map(|(v, ix)| (seg, v, ix))
            })
            .bg(t.add_bg)
            .into_any_element()
        } else if let Some(state) = editing {
            div()
                .p_1()
                .font_family(look.style.font_family.clone())
                .font_features(look.font.features.clone())
                .text_size(look.style.font_size)
                .key_context("ConflictEdit")
                .on_action(cx.listener(move |this, _: &conflict::UseEdit, window, cx| {
                    this.done_editing(i, window, cx)
                }))
                .on_action(
                    cx.listener(move |this, _: &conflict::CancelEdit, window, cx| {
                        this.cancel_edit(i, window, cx)
                    }),
                )
                .child(Textarea::new(&state))
                .into_any_element()
        } else {
            v_flex()
                .child(Self::side(
                    names.0,
                    &b.ours_label,
                    t.primary,
                    (seg, Version::Ours, &b.ours),
                    t,
                    look,
                ))
                .when_some(self.bases.get(i).cloned().flatten(), |el, base| {
                    el.child(self.base_strip((i, seg), &base, t, look, cx))
                })
                .child(Self::side(
                    names.1,
                    &b.theirs_label,
                    t.renamed,
                    (seg, Version::Theirs, &b.theirs),
                    t,
                    look,
                ))
                .into_any_element()
        };
        v_flex()
            .mx_3()
            .my_2()
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(if at { t.primary } else { tone.opacity(0.55) })
            .child(
                h_flex()
                    .h(px(32.))
                    .gap_2()
                    .px_3()
                    .border_b_1()
                    .border_color(t.border)
                    .bg(t.panel)
                    .text_size(px(11.5))
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(tone)
                            .child(format!("Conflict {} of {n}", i + 1)),
                    )
                    .when_some(label, |el, l| {
                        el.child(div().text_color(t.muted_foreground).child(format!("· {l}")))
                    })
                    .child(div().flex_1())
                    .children(buttons),
            )
            .child(body)
            .into_any_element()
    }

    /// The merge base between the two sides, folded to a strip: open to see what each changed.
    fn base_strip(
        &self,
        (i, seg): (usize, usize),
        base: &[String],
        t: &AppTheme,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.open_bases.contains(&i);
        let what = match base.len() {
            0 => "empty: both sides added these lines".to_string(),
            1 => "1 line before either side changed it".to_string(),
            n => format!("{n} lines before either side changed them"),
        };
        v_flex()
            .border_l_2()
            .border_color(t.subtle)
            .bg(t.hover)
            .child(
                h_flex()
                    .id(("base", i))
                    .gap_1()
                    .px_4()
                    .py_1()
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .text_color(t.muted_foreground)
                    .child(
                        Icon::new(if open {
                            Lucide::ChevronDown
                        } else {
                            Lucide::ChevronRight
                        })
                        .xsmall(),
                    )
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("BASE"),
                    )
                    .child(div().text_color(t.subtle).child(what))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_base(i, cx))),
            )
            .when(open && !base.is_empty(), |el| {
                el.child(code_lines(base, None, look, |ix| Some((seg, Version::Base, ix))).pb_1())
            })
            .into_any_element()
    }

    /// The sides offered for a conflict without text blocks; Git LFS files by their sizes.
    fn whole_choice(&self, l: &Loaded) -> WholeFile {
        match l.lfs {
            Some(sizes) => lfs_file(sizes, self.rebase),
            None => whole_file(
                &self.code,
                l.lossy,
                !l.lossy && l.parsed.is_none(),
                self.rebase,
            ),
        }
    }

    /// Conflicts without text blocks (deletions, binaries, Git LFS files): a side of the whole
    /// file. A click keeps it; 1 or 2 outlines it while the view has the keys, for ⌘↵ to keep.
    fn whole(&self, l: &Loaded, keyed: bool, t: &AppTheme, cx: &mut Context<Self>) -> AnyElement {
        let w = self.whole_choice(l);
        let busy = self.busy;
        let picked = self.whole_pick.filter(|_| keyed);
        let keep_key = shortcut_label("conflict.markResolved", cx);
        let side = |ix: usize, git: GitSide, cx: &mut Context<Self>| {
            let (label, note) = w.sides[ix];
            v_flex()
                .id(("whole", ix))
                .flex_1()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(if picked == Some(git) {
                    t.primary
                } else {
                    t.border_strong
                })
                .bg(t.panel)
                .when(!busy, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.border_color(t.primary))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.resolve_whole(Some(git), window, cx)
                        }))
                })
                .when(busy, |el| el.opacity(0.5))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(
                    div()
                        .mt_0p5()
                        .text_size(px(11.5))
                        .text_color(t.muted_foreground)
                        .child(note),
                )
        };
        v_flex()
            .items_center()
            .w_full()
            .pt_16()
            .px_6()
            .child(
                v_flex()
                    .max_w(px(512.))
                    .w_full()
                    .items_center()
                    .gap_1()
                    .child(
                        Icon::new(Lucide::GitMerge)
                            .size(px(28.))
                            .text_color(t.conflict),
                    )
                    .child(
                        div()
                            .mt_2()
                            .text_size(px(13.))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .child(w.title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.muted_foreground)
                            .child(w.note.clone()),
                    )
                    .when(w.as_is, |el| {
                        el.child(
                            div().mt_3().child(
                                Button::new("as-is")
                                    .small()
                                    .primary()
                                    .icon(Lucide::Check)
                                    .label("Mark resolved as it is")
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.resolve_whole(None, window, cx)
                                    })),
                            ),
                        )
                    })
                    .child(
                        h_flex()
                            .mt_4()
                            .w_full()
                            .gap_2()
                            .child(side(0, GitSide::Ours, cx))
                            .child(side(1, GitSide::Theirs, cx)),
                    )
                    .when_some(picked.and(keep_key), |el, key| {
                        el.child(
                            div()
                                .mt_2()
                                .text_size(px(11.5))
                                .text_color(t.muted_foreground)
                                .child(format!("{key} keeps the outlined side.")),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Render for ConflictView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = DiffStyle::get(cx).clone();
        let keyed = self.focus.contains_focused(window, cx);
        if let State::Loaded(l) = &mut self.state {
            for h in l.colors.iter_mut().flatten() {
                if !Arc::ptr_eq(h.theme(), &style.syntax) {
                    h.set_theme(style.syntax.clone());
                }
            }
        }
        let loaded = match &self.state {
            State::Loaded(l) => Some(l),
            _ => None,
        };
        let look = Look {
            style: &style,
            font: style.code_font(cx),
            unit: loaded.map_or(0, |l| l.unit),
            colors: loaded.map(|l| (&l.lines, &*l.colors)),
        };
        let t = cx.app_theme().clone();
        let names = side_names(self.rebase);
        let n = self.blocks().len();
        let resolved = self.choices.len();
        let body = match &self.state {
            State::Loading => div().into_any_element(),
            State::Failed(e) => div()
                .p_6()
                .text_color(t.muted_foreground)
                .child(format!("Could not read the file: {e}"))
                .into_any_element(),
            State::Loaded(l) if n == 0 => self.whole(l, keyed, &t, cx),
            State::Loaded(l) => {
                let parsed = l.parsed.as_ref().expect("blocks come from a parse");
                let parts: Vec<AnyElement> = if self.preview {
                    let from = result_sources(parsed, &self.choices);
                    vec![
                        code_lines(
                            &result_lines(parsed, &self.choices, false),
                            None,
                            &look,
                            |i| from.get(i).copied().flatten(),
                        )
                        .into_any_element(),
                    ]
                } else {
                    let mut block = 0;
                    let mut parts = vec![];
                    for (seg, s) in parsed.segments.iter().enumerate() {
                        match s {
                            Segment::Text(lines) => {
                                parts.push(self.text_run(seg, lines, &t, &look, cx))
                            }
                            Segment::Conflict(b) => {
                                let at = keyed && block == self.cursor;
                                parts.push(self.card((block, n, seg, at), b, names, &t, &look, cx));
                                block += 1;
                            }
                        }
                    }
                    parts
                };
                div()
                    .id("conflict-scroll")
                    .track_scroll(&self.scroll)
                    .size_full()
                    .overflow_y_scroll()
                    .py_2()
                    .children(parts)
                    .into_any_element()
            }
        };
        let tool = self
            .merge_tool
            .clone()
            .filter(|_| (self.code == "UU" || self.code == "AA") && tool_can_open(&self.path));
        let small = |id: &'static str, label: String| Button::new(id).xsmall().label(label);
        v_flex()
            .id("conflict-view")
            .key_context("ConflictView")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &diff::NextChange, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &diff::PrevChange, _, cx| this.step(-1, cx)))
            .on_action(
                cx.listener(|this, _: &conflict::AcceptCurrent, window, cx| {
                    this.pick(Pick::Ours, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &conflict::AcceptIncoming, window, cx| {
                    this.pick(Pick::Theirs, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &conflict::AcceptBoth, window, cx| {
                this.pick(Pick::Both, window, cx)
            }))
            .on_action(cx.listener(|this, _: &conflict::MarkResolved, window, cx| {
                this.mark_resolved(window, cx)
            }))
            .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                cx.stop_propagation();
                let dir = this.pinch.step(e);
                if dir != 0 {
                    Settings::step_code_font(cx, dir);
                }
            }))
            .size_full()
            .bg(style.colors.background)
            .text_color(t.foreground)
            .child(
                h_flex()
                    .h(px(36.))
                    .flex_none()
                    .gap_2()
                    .pl_3()
                    .pr_2()
                    .border_b_1()
                    .border_color(t.border)
                    .text_size(px(12.))
                    .child(FileIcon::file(&self.path))
                    .child(div().min_w_0().child(PathLabel(self.path.clone().into())))
                    .child(
                        div()
                            .px_1p5()
                            .rounded_sm()
                            .bg(t.conflict_fill)
                            .text_size(px(10.5))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(t.on_status)
                            .child("Conflict"),
                    )
                    .when(n > 0, |el| {
                        el.child(
                            h_flex()
                                .text_size(px(11.5))
                                .text_color(t.muted_foreground)
                                .child(
                                    div()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(if resolved == n {
                                            t.added
                                        } else {
                                            t.foreground
                                        })
                                        .child(resolved.to_string()),
                                )
                                .child(format!("/{n} resolved")),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        small("ask-agent", "Ask agent to resolve".into())
                            .icon(Lucide::Bot)
                            .tooltip("Pastes a prompt into the terminal an agent runs in, here")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.ask_agent(window, cx)),
                            ),
                    )
                    .when_some(tool, |el, tool| {
                        let name = tool_name(&tool);
                        el.child(
                            small(
                                "merge-tool",
                                if self.in_tool {
                                    format!("Waiting for {name}…")
                                } else {
                                    format!("Open in {name}")
                                },
                            )
                            .icon(Lucide::GitMerge)
                            .disabled(self.in_tool || self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_tool(window, cx)),
                            ),
                        )
                    })
                    .when(n > 0, |el| {
                        el.child(
                            small("preview", "Preview result".into())
                                .icon(Lucide::Eye)
                                .toggle(self.preview, cx)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.preview = !this.preview;
                                    cx.notify();
                                })),
                        )
                        .child(
                            small("all-current", "All current".into()).on_click(cx.listener(
                                |this, _, window, cx| this.choose_all(Pick::Ours, window, cx),
                            )),
                        )
                        .child(
                            small("all-incoming", "All incoming".into()).on_click(cx.listener(
                                |this, _, window, cx| this.choose_all(Pick::Theirs, window, cx),
                            )),
                        )
                        .child(
                            small("mark-resolved", "Mark resolved".into())
                                .primary()
                                .icon(Lucide::Check)
                                .loading(self.busy)
                                .disabled(self.busy || resolved < n)
                                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                        )
                    }),
            )
            .children(self.leftover_strip(&t, cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}

impl ConflictView {
    /// Text written by hand that has no block left to go in.
    fn leftover_strip(&self, t: &AppTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.leftover.is_empty() {
            return None;
        }
        let strip = h_flex()
            .flex_none()
            .gap_2()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(t.border)
            .bg(t.panel)
            .text_size(px(12.))
            .child(div().flex_1().min_w_0().child(
                "The conflict changed on disk, so text you wrote by hand no longer fits in it.",
            ))
            .child(
                Button::new("leftover-copy")
                    .xsmall()
                    .icon(Lucide::Copy)
                    .label("Copy text")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let text = this.leftover.join("\n\n");
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    })),
            )
            .child(
                Button::new("leftover-drop")
                    .xsmall()
                    .label("Dismiss")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.leftover.clear();
                        cx.notify();
                        this.repo_changed(cx);
                    })),
            );
        Some(strip.into_any_element())
    }
}
