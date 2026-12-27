# gpui-base 0.8.0, patched

The crates.io release of gpui-base 0.8.0, byte for byte, except ten changes and this file:
1. `src/text/inline.rs`: closed markdown documents' shaped text is swept (below). Drop it once
   an upstream release sweeps the table itself.
2. Line blocks in the code editor (the second half of this file). Drop it once upstream has
   blocks between lines.
3. Two read-only accessors the code view's editing commands need (the end of this file). Drop
   them once upstream exposes the selections and the syntax context.
4. Raw HTML and footnotes in markdown as GitHub shows them (the end of this file). Drop the
   parts upstream takes.
5. Trackpad scrolling that froze after a fast flick (the end of this file). Drop it on the
   bump to gpui-kit/gpui-base 0.8.1, which has the same fixes.
6. A long paragraph with many inline code or bold spans combined its highlights in quadratic
   time on every frame (the end of this file). Drop it once upstream combines them once.
7. Task statuses past done and to do (`- [/]`, `- [-]`), as notes write them (the end of this
   file). Drop it once upstream reads them.
8. A reading column and inline code's size for the text view (the end of this file). Drop it
   once upstream can cap a scrolling document's blocks narrower than the view and size its code.
9. A popover stays open on a press in a menu or popup opened from inside it (the end of this
   file). Drop it once upstream does so for menus too (its PR 3909 covers popups only).
10. A popup counts for the window it is in (the end of this file). Drop it once upstream's
    registry knows windows.

Wired in through `[patch.crates-io]` in the workspace Cargo.toml (and excluded from the
workspace). The whole patch: `diff -ru ~/.cargo/registry/src/index.crates.io-*/gpui-base-0.8.0
vendor/gpui-base`.

## 1. Retained layouts: why

`RETAINED_LAYOUTS` (upstream `src/text/inline.rs`, lines 277-283 and `retain_layout` at 309-318)
hands each painted paragraph's shaped `StyledText` from one frame to the next, keyed by its
inline state's address. Entries of states dropped without a final paint (a closed or replaced
document) were swept only once the table held 4096 of them, so every closed document's shaped
paragraphs stayed until thousands more had come and gone. Now the table is swept once it has
doubled since the last sweep, and never below 64 entries: dead entries never outnumber live ones
by much, at an amortized constant cost per insert.

## 1. Measured

- crates/markdown/examples/cycles.rs (`MD=prose MallocLargeCache=0`, a different document
  opened, drawn off screen and closed 300 times): unpatched 40 → 57 MB, patched 40 → 42 MB flat.
- crates/markdown `leak_tests::closed_documents_leave_no_shaped_text_behind` (120 documents,
  bytes still allocated): unpatched 12.2 MB (fails), patched 53 KB.

## 1. The change

```diff
--- a/src/text/inline.rs
+++ b/src/text/inline.rs
@@ -279,9 +279,17 @@
 }
 
 /// Dead entries (states that were dropped without a final paint, e.g. a
-/// replaced document) are swept once the table grows past this many.
-const RETAINED_SWEEP_AT: usize = 4096;
+/// replaced or closed document) are swept once the table has doubled since the
+/// last sweep, and no sooner than this many: dead ones never outnumber the live
+/// ones by much, at an amortized constant cost per insert. A fixed 4096 let a
+/// closed document's shaped paragraphs stay until thousands more had come and
+/// gone (GitViber: +65 KB a document opened and closed).
+const RETAINED_SWEEP_MIN: usize = 64;
 
+thread_local! {
+    static NEXT_SWEEP: std::cell::Cell<usize> = const { std::cell::Cell::new(RETAINED_SWEEP_MIN) };
+}
+
 fn state_key(state: &Arc<Mutex<InlineState>>) -> usize {
     Arc::as_ptr(state) as usize
 }
@@ -309,8 +317,9 @@
 fn retain_layout(state: &Arc<Mutex<InlineState>>, retained: RetainedLayout) {
     RETAINED_LAYOUTS.with(|layouts| {
         let mut layouts = layouts.borrow_mut();
-        if layouts.len() >= RETAINED_SWEEP_AT {
+        if layouts.len() >= NEXT_SWEEP.get() {
             layouts.retain(|_, retained| retained.state.strong_count() > 0);
+            NEXT_SWEEP.set((layouts.len() * 2).max(RETAINED_SWEEP_MIN));
         }
         layouts.insert(state_key(state), retained);
     });
```

## 2. Line blocks: why

Review notes on a file's own view sit between its lines (the old app used Monaco's view zones).
The editor had no way to leave room between lines, and everything in it (visible rows, scroll
height, scrollbar, caret moves, hit tests, line numbers, folds) assumes rows of one height.

## 2. The change

A block takes whole rows: `gap` empty wrap rows under a buffer line, so every row computation
keeps working and only the places that walk a line's rows learn about the gap.

- `EditorState::set_line_blocks(Vec<LineBlock>)` (`src/input/editor/mod.rs`): `LineBlock { id,
  line, rows, render }`, exported as `gpui_base::input::LineBlock`. A block keeps the rows it
  measured while its id stays. `DisplayMap::gaps()` / `gap_rows(line)` read them back.
- `text_wrapper.rs`: `LineItem.gap`, counted in the summary's wrap rows and a line's row range;
  `TextWrapper::set_gaps`; `_update` moves gaps with their lines (past an edit by its line delta,
  inside it to its end; a whole-text replacement or re-wrap keeps them). `LineLayout.gap_rows`
  is in its `size()`.
- `display_map.rs` / `wrap_map.rs`: `set_gaps`, `gaps`, `gap_rows`, `is_gap_display_row`.
- `element.rs`: lines get their gap rows; line numbers, the active line, fold icons and range
  frames skip the gap; `prepaint_blocks` lays each visible block out at the text's width (its
  height measured, rounded up to rows), centred in its rows, fixed sideways, clipped to the
  input, `block_mouse_except_scroll` so clicks stay in it and the wheel still scrolls. A block
  measuring other rows is resized after paint (the next frame has it).
- `movement.rs`: ↑/↓, page and add-cursor moves step over gap rows. `indent.rs`: guides skip it.
- `kind.rs`: `EditorExtras.blocks`, `InputExtras::line_blocks`. `input/mod.rs`: the export.

Tested from crates/files (`tests::blocks_between_lines_take_rows_the_caret_steps_over`: rows,
placement, caret, clicks, edits, reload, leaks) and seen in a snapshot of the files demo.

## 3. Selections and syntax context: why and the change

The file view's ⌘/, ⇧⌘K, ⌥↑/⌥↓, ⌘D and ⌘L act on every selection, and its bracket matching
skips brackets in strings and comments; the editor kept both to itself.

- `src/input/base/state.rs`: `InputBaseState::selected_ranges()`, every selection as a byte
  range, the active one first (after `selected_range`).
- `src/input/editor/mod.rs`: `EditorState::syntax_context_at` is `pub` (was `pub(crate)`).

Tested from crates/files (`edit::tests`, `tests::oldbugs::the_old_editors_keys_edit_the_code`).

## 4. Raw HTML and footnotes: why and the change

Pull request and issue text is GitHub-flavored markdown with raw HTML in it: Dependabot's
`<details>` lists, `<a href>` written inline, footnotes. Upstream dropped an inline link's
target, showed an inline `<script>`'s body as text, gave footnotes no way to their note and back,
and handed a `<details>` with markdown inside it over as separate blocks, so it could only ever
show open.

- `src/text/format/markdown.rs`:
  - Inline `<a href>` pairs with its `</a>` like `<strong>` does and marks its text as a link
    (the href's character references decoded); inline `<code>` marks code. An inline
    `<script>` or `<style>` and what's up to its closing tag (the paragraph's end when none)
    are dropped.
  - Footnotes are numbered in the order the text first refers to them (`number_footnotes`,
    into `NodeContext::footnotes`), as GitHub numbers them. A reference reads `[n]`, the whole
    `[^id]` behind it for selection, and links to `#user-content-fn-<id>`; a note referred to
    ends in `↩`, linked to `#user-content-fnref-<id>`. GitViber's markdown view scrolls to them.
  - `top_blocks`: a `<details>` opened in one top-level HTML block and closed in a later one is
    offered to the block parsers as one `Html` node over the run's source; one that takes it
    becomes a custom block over the run. Unclaimed, the blocks stay as they were.
- `src/text/format/html.rs`: a `<script>` or `<style>` inside text (a heading, a table cell) is
  dropped, as one standing alone already was.
- `src/text/node.rs` (`NodeContext::footnotes`), `src/text/state.rs` (its empty value in the
  per-frame context).

Tested here (`markdown::tests::inline_html_links_and_code_keep_their_meaning`,
`script_and_style_bodies_never_show`, `footnotes_number_in_reading_order_and_link_both_ways`,
`details_over_several_blocks_are_offered_as_one`, and the footnote selection mapping), run with
`cargo nextest run --manifest-path vendor/gpui-base/Cargo.toml --features test-support --lib`
and its own target directory; and from crates/markdown (details, footnote anchors).

## 5. Trackpad scroll freeze: why and the change

A flick through a long list, with the fingers put back down while it still moved, left the list
sliding "like a picture": its edge clipped and no new rows came in. Every later packet went into a
stretched edge instead of the text. Three ways the edge got stretched with no edge near:

- `src/overscroll.rs`, the release (`Ended`/`Cancelled` while dragging): the finger's speed threw
  the edge even when nothing was stretched, since `Physics::let_go` reads a zero position as
  outward. The next gesture grabbed that thrown edge. Now only a stretched edge carries the
  speed; mid-list, the momentum that follows scrolls the text and throws the edge only if it
  reaches it.
- `src/overscroll.rs`, both `unused` checks: an `f32` rounding remainder counted as "ran into the
  edge". A remainder up to `ROUNDING` (0.01 px) is now ignored.
- `src/scroll_bounce.rs` (the scroll closure in the wheel handler) and `src/input/base/state.rs`
  (`on_scroll_wheel`): deep in a long list an offset moves in steps bigger than 0.01 px (1/16 px
  at a million), so `after - before` came back short. When the offset was not clamped, the whole
  packet is now reported used.

Tested here (`scroll_bounce::tests::a_drag_right_after_a_fling_scrolls_the_list` and
`fractional_packets_deep_in_a_long_list_never_stretch_it`: both fail without the change, the edge
thrown 26 px and 15.5 px out). Run as in part 4.

## 6. Highlights of a paragraph: why and the change

`src/text/node.rs`: each inline node's highlights were combined into the run built so far
(`combine_highlights(highlights, node_highlights)`, a sort of every endpoint), which is quadratic in
a paragraph's spans. A paragraph with inline code is laid out through `inline_flow_items`, which
does this on every render. A node's marks lie within its own text, after every earlier node's, so
they are now combined among themselves and appended: the same ranges, in linear time.

## 7. Task statuses: why and the change

Obsidian notes mark tasks with more than `[ ]` and `[x]`: `[/]` in progress, `[-]` dropped, and
`[>]`, `[!]`, `[?]` and the like. GFM reads those as text, so a numbered one showed its number,
then its status as text.

- `src/text/markdown_ext.rs`: `MarkdownExtensions::task_statuses()` asks for them (off by
  default: GitHub reads only its two).
- `src/text/format/markdown.rs`: with it, a list item whose first paragraph opens with `[c]` and
  a blank, written so (not `\[`), is a task of status `c`, the `[c] ` taken off its text
  (`take_task_status`).
- `src/text/node.rs`: `BlockNode::ListItem::checked` is the status character (`Option<char>`,
  was `Option<bool>`); copying a selection as markdown writes it back. A task's box: done filled
  with a check, `/` half filled, `-` a dash with its text dimmed and struck through, any other
  its character in the link color.

Tested here (`markdown::tests::task_statuses_past_done_are_read_only_when_asked_for`), run as in
part 4; and from crates/markdown and crates/obsidian (a note's tasks).

## 8. Reading column and inline code size: why and the change

A document a whole pane shows reads best in a column about 70 characters wide. Capping the text
view itself put its `gpui::list`, and so its scrollbar, at the column's edge, over the right side
of code blocks and callouts. The view keeps the pane's width and each block is capped instead.
`src/text/style.rs`: `TextViewStyle::with_measure(measure, gutter)` / `measure()` (part of the
style's equality); `measure` is a length, so a fraction of the view's width works too.
`src/text/document.rs` (`render_root`, `in_measure`): with a measure set, each
top-level block is wrapped in a box at most `measure` wide, centered, with `gutter` on both sides.
Without one nothing changes.

Inline code was drawn at a fixed 0.875 of the text around it; a reading view, its body larger
than the code font, draws it at the code font's own size.
`TextViewStyle::with_inline_code_scale` / `inline_code_scale()` (default 0.875, part of the
style's equality) set it; `src/text/node.rs` (`mark_highlight`) reads it.

## 9. Menus and popups opened from a popover: why and the change

A popover dismisses on `on_mouse_down_out`, which tests bounds only. A row's context menu, a
submenu or a select's list opened from inside reaches past the popover, so a press there closed
the popover, and the menu with it, before the release: the item never ran. Taken from gpui-kit's
PR 3909, and extended to menus, which upstream doesn't register.

- `src/global_state.rs`: an entry of the deferred popup registry knows whether it is a popup
  menu's. `register_popup_menu` (public; gpui-component's `PopupMenu` holds it while drawn) and
  `is_popup_menu_open`; `is_in_deferred_context` still counts popovers, selects and comboboxes
  only, so a text input's own right-click menu behaves as before. `deferred_popovers_after`
  lists those opened after one that are still open.
- `src/popover.rs`: an outside press with such a popup open decides after the event: the popover
  dismisses only if every popup open at the press has closed, so it was outside them all. It
  waits two `defer` turns, as a menu's owner closes through a `DismissEvent`. Only the popups
  open at the press count, so one the same press opens elsewhere doesn't hold this one open.

Tested from crates/refs (`popover_tests`, real mouse events on the worktree and project lists).

## 10. Popups by window: why and the change

The registry of open popups is app-wide, so a popover left open in one window counted as open in
every other one: GitViber's project list, which stays closed under a popup, stayed closed in all
of them.

- `src/global_state.rs`: each registration also notes its window, the one in front as it opens.
  `place_popup` sets it where the owner knows it; `is_popup_up_in` asks for one window's popovers,
  selects and menus. The app-wide questions are as they were.
- `src/popover.rs` places a popover in the window it opens in; gpui-component's `PopupMenu` does
  the same for a menu.

Tested from crates/app (`a_popup_in_another_window_leaves_the_list_alone`).
