# Changelog

Notable changes to GitViber. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html). A release's notes
on GitHub are its section below.

## [Unreleased]

## [0.1.41] - 2026-12-27

### Added

- **Sessions by project.** The Sessions sidebar groups terminals and agents under their project. Start one in any saved project with **+**, and split, zoom or move a pane from its row.
- **Status bar.** Your recent projects are a click away on the left. On the right are your computer's CPU and memory and the free space on the project's disk: grey while fine, amber and then red as it gets serious. Hover to see which apps and terminal sessions use the most, and how much CPU goes to the system and other users. Thin lines set the groups apart.
- **Project rail.** Point at it to see names; the list slides open and shut, and waits while a menu, popover or dialog is up. An open folder is a card round its projects, the open list heads the pinned projects and the rest, and each project's icon is found by itself. A project keeps its place; only a drag, a pin or a folder moves it. Choose Always, On hover or Off in Settings → Appearance.
- **Switch the theme from the command palette:** System, Light or Dark, found by "theme" or "appearance".
- **Settings backups.** GitViber copies its settings before a new version first runs. Settings → Updates restores them, with Undo.
- **Restore Last Terminals**, in the terminal's **+** menu and the command palette.
- **Cancel a dictation** with a tap of right Option. A long one can be undone for a few seconds.
- **Filter the Explorer by file type.** A Filter button at the top of the Explorer (or `⌘F` there) opens the box with your project's most common types and their counts: one click shows only Markdown, or only images, or a `dmg`, also one built into an ignored folder such as `target/` or `dist/`. The choice stays for that project until **Show all**. Typing `*.md` now matches that ending exactly; `.md` does too, and `.env` or `.github` also find names that start so.
- **Undo for a closed terminal.** Closing an idle one shows a notice whose Undo brings the same shell back, in its place and with its history.

### Changed

- **The terminal follows a light app.** A picked palette holds in dark mode; in light mode, with Follow app theme too, the terminal takes the app's light colors and keeps faint text readable.
- **A pull request's commits** are listed newest first, as History is. The keys follow what you see, and `←` and `→` still mean older and newer.
- **Voice settings**: Save also tests the key, hints are in plain words, and every language can be picked by hand, not only five.
- **The agent list** takes up to 40% of the sidebar, so more agents show at once.
- **Words**: "Open Project…" everywhere, "Discard all…" for the button that discards every change, and clearer notes on conflicts.
- **An agent's effort** reads "App default · Medium" like its provider and model, and "CLI default" is no longer offered. Agents that have it keep it.
- **Saving a new agent** opens its task field, ready to type.
- **Agents** are created and edited in a dialog, with model and effort picked separately. An agent's last answer is kept across restarts, a missed schedule runs once after launch or wake, and a finished task notifies you when you are away.
- **Dictation** goes into the text field you're in, not always the terminal, and the preview keeps your newest words in view. The model picker is gone: speech is always live, with the recording as a fallback.
- **Going to a session** keeps the zoomed layout. A zoomed pane shows "2 of 4" and Show All, and state marks have shapes as well as colors.
- **The left sidebar** opens narrower and can be dragged down to 220 px. The top bar always names the open project.
- **Closing a terminal with a running command** asks "Close this terminal?" and says the command will stop. The buttons and menu items that did it say Close instead of Kill.

### Removed

- Change counts, ahead and behind, theme, font, Unified, Wrap and the version left the status bar. Find them in Changes, on the Pull and Push buttons, in the View menu, the command palette and About.

### Fixed

- **Scrolling a list inside a page** (a pull request's Files changed and commits, a check's log) no longer scrolls the page with it. The two lists also grow to most of the page's height and have a scrollbar. Wide diagrams and code popups no longer slide sideways on a wheel up or down, a text box in a diff keeps its own scroll, and the list of places over a file no longer scrolls the code under it.
- **The three panel buttons** at the top right no longer all turn disabled after a click, and commands and menus keep working when the part that had focus leaves the screen.
- **Screen readers** get a name for project, session and agent rows.
- **State marks and arrows** grow with the interface size.
- **Sidebars grow with the interface size**, so text stays readable when zoomed in, and a narrow Sessions list drops the age before the state.
- **Project tiles** show the same two letters in the rail, menus and status bar, and numbered projects differ (P1, P2).
- **Small text in the Sessions and Agents lists** is easier to read in the light themes, and "Needs you" is said once, in one colour.
- **Keyboard focus** shows as a ring on session, agent and project rows and other custom buttons.
- **A notice with an Undo or another action for one project**, such as "Committed · Undo", goes when you open another project or worktree.
- **Notices** always show their close button. The one about the new keyboard shortcuts goes by itself after 20 seconds and doesn't come back.
- **Naming a project folder** replaces "New Folder" as you type, and Escape unmakes a folder just created.
- **Right-click menus in the worktree, branch and project lists** work all over: an item past the list's edge no longer closes the list without running.
- **Settings** survive updates: a terminal font, size or theme you chose is no longer reset, and changing one setting no longer rewrites others. A data file that can't be read is set aside instead of being overwritten.
- **Terminals** from your last run stay on offer until you restore or forget them. A restored agent keeps its resume command until it runs again.
- **Unsaved text** in files is kept across project switches, quits and crashes, and stays with a note that is moved or deleted. Unsaved text in `.env` files and private keys is never written to disk, so GitViber asks instead.
- **Quitting** by pressing ⌘Q (Ctrl+Q on Linux) twice, or on macOS from the Dock or by logging out, no longer skips the question about unsaved text.
- **On Linux**, hints name Ctrl, Shift and the file manager instead of Mac keys and Finder, 32-bit microphones work, the GPU reading lets a sleeping card sleep, and dictation's quick key is off by default (Ctrl+Alt+V still works).
- **Tabs in their own window** save into their own project, even after the main window opens another one. Links and navigation shortcuts work there too.
- **Worktrees** can't be deleted while another one is inside them. Commits on no branch are kept on a new branch.
- **Conflicts** you are resolving count as unsaved, and Take Current or Incoming Version can be undone.
- **Stashing** a renamed file takes both names, so it pops back. **Amend** never rewrites a commit made after you started.
- **Cleaning up branches** also deletes merged ones that are ahead of their upstream, and one that must stay no longer stops the rest.
- **Files** deleted meanwhile no longer stop Commit all, Stage or Discard. One that can't be read shows an error, not a wholly added or deleted diff.
- **GitHub** answers that arrive broken show an error, not an empty list.
- **Antigravity CLI** works for commit messages, pull request drafts, guided review and agents. Its one-shot runs can't change files.
- **Dictated requests** such as "delete the label" are written down, never carried out on the text. Audio glitches no longer end a dictation, and a failed microphone reopens by itself.
- **Closing a session** that runs a command asks first, and a sideways swipe switches panes over full-screen programs too.
- **Arranged projects** no longer fall off the list after twenty others.
- **Commands that need a Git panel** work while the sidebar shows Sessions.
- **The top bar** fits a small window and a large interface scale: names shorten, then words give way to icons, so no button is pushed out.
- **Enter in a dialog** now does what its button does (New branch, New worktree, Clone and the other forms), instead of closing the dialog with nothing done.
- **Splitting, zooming or resizing a terminal** no longer eats the lines above the prompt or leaves pieces of the prompt behind. It works with zsh, fish and bash 4.4 or later, while the shell waits at its prompt.
- **The open tab** stays whole in the terminal's and the editor's tab strips: after you pick, open, split or rename a tab, restore your terminals or narrow the panel or window. In a very narrow strip a terminal tab is just its icon, name and state.
- **A browser tab's address box** no longer shrinks to a few letters in a narrow pane. The buttons that don't fit go into a **…** menu.
- **Pictures a terminal program places in its text**, such as the avatars in Antigravity CLI, show instead of rows of boxed question marks.
- **A new worktree's terminal** no longer shows its prompt twice when there is nothing to run in it.
- **The terminal toolbar** stays put when you split: the Zoom button appears at its left, so a second click on Split down no longer closes the new pane.
- **Deleting an issue** from its tab, swapping sides in Compare and following a markdown link to a line of the same file no longer quit GitViber.
- **Deleting a worktree** now names the files with typing you haven't saved, which would be out of reach without its folder. Clean up leaves such a worktree alone, and renaming its folder takes the typing along.
- **A preview tab you typed in** now stays when you click another file, instead of being replaced.
- **A dictation waiting to be copied** can be brought back with Undo after Escape or ✕ dismissed it.
- **A setting that couldn't be written**, on a full disk say, is written by the next save instead of being forgotten.
- **Notices** end above the status bar instead of covering it.
- **The Changes heading** is no longer cut off by its buttons: when their words don't fit beside it, they become icons with their words on hover.
- **One order for files.** Changes, a commit's and a comparison's files, a pull request's, a stash's, the all-files diff and Find in Files list them as the Explorer does: folders first, and `file-2` before `file-10`.
- **A split terminal's unfocused panes** keep the background's color, in light themes no longer a heavy grey: only their text fades.
- **"Committed · Undo" no longer stays until you close it.** Every notice with an Undo goes after 8 seconds, waiting while you point at it or the window is in the background; `⌘Z` and the top bar still undo.
- **Deleting the `>` of a command search** lists your files, instead of staying on "Listing files…".
- **One `Esc` closes the command palette and quick open,** whatever is typed, instead of first emptying the box.
- **Collapse all** in the Explorer is a button in its header, shown while a folder is open, instead of floating over the tree. In a narrow Explorer it gives way first, and the tabs shorten before any button is lost.
- **The Explorer no longer runs off a small window's edge** with the project rail on: what doesn't fit in the middle stays there.
- **The restore offer** asks "Restore 9 terminals?" and lists their folders a few to a line, without breaking a name.
- **Dictating while a notice is up** no longer lays the words over it: the pill keeps to its left.
- **A switch that is off and unavailable** looks like any off switch, only fainter, instead of a dark dot with no track.
- **Settings → Notifications** says once that desktop notifications are off, not under five rows.
- **Voice settings** no longer say Ready after Gemini refused the key: the banner says so until a key works.
- **A restored tab not opened yet** shows the unsaved dot when typing is kept for it.
- **Renaming a worktree** with its folder keeps the commit message you were writing in it.
- **VoiceOver and the top bar.** The branch and worktrees buttons have names, and buttons that open a popover or menu can be pressed, not only focused.

## [0.1.40] - 2026-12-26

### Added

- **Agent Inbox** groups agents and tasks across windows by status. Recognize agents by their Sessions portraits, jump to a pane that needs input, stop a task or copy its latest answer or error. In #146.
- **Sessions** lists your terminals and coding agents in the left sidebar. Expand a group of split panes, filter by name and press Enter to open a match. Folders without a Git repository open directly in Sessions.
- **Custom agents** let you test a role, choose a model and effort level, and run a task once or on a schedule. Drag a personal or shared skill into a terminal to use it there.
- **Voice dictation** turns speech into terminal text with your own Gemini key. Enable Voice in Settings, then tap left Command on macOS or press Ctrl+Alt+V on Linux. Preview live text or transcribe after recording. You decide when to press Enter. In #178.
- **Project shortcuts** let you switch projects from an optional side rail with custom pictures, website icons or colored initials.

### Changed

- **Task drafts** stay in memory when you leave the editor. Each sidebar remembers up to eight recent drafts.
- **History, diffs and file search** are more responsive in large repositories.

### Fixed

- **Folders without Git** now list files reliably on first launch, even when several views open together.
- **Live dictation** applies spoken corrections without repeating earlier sentences. If you switch terminals while waiting, you can copy the result without sending it to the wrong pane.
- **Scheduled tasks** stay separate from shared skills and run at most once per time slot across restarts. If you used a preview build, set your schedules again.
- **Agent tasks** keep the previous answer when stopped and preserve your draft when you edit a role.
- **Session search** resets the selection when you change the filter. Escape clears the filter and keyboard navigation keeps the selected split in view.
- **Terminal names** stay in sync between tabs and Sessions and survive restarts. Use Command+R on macOS or F2 on Linux to rename a tab or zoomed pane.
- **Terminal links** recognize Unicode filenames and local servers such as `localhost:3000`, and preserve queries across wrapped lines. In #166.
- **Terminal apps** receive mode and color replies again after a terminal reset. In #166.
- **Pop-out terminals** keep updating when docked back into a window. Vertical scrolling on macOS is less likely to switch tabs, and horizontal scrolling on Linux no longer scrolls up.
- **Session status and project icons** stay current when updates arrive out of order.

## [0.1.39] - 2026-12-18

### Fixed

- **Crash when dragging terminal tabs or panes outside the window.** `LivePanels` now caches each panel's window handle and pop-out state so cross-window drag hit-testing (`find_other_panel_at`), `in_front`, and `run_in_new_tab` never re-entrantly read a `TerminalPanel` while it is already being updated.
- **Pop-out and window open failure recovery.** If opening a pop-out tab window, pop-out terminal window, or Settings window fails (or a cross-window dock target closes mid-drop), the live tab or terminal PTY is docked back into its source window and an in-app error toast is shown instead of silently dropping state.
- **Actionable crash reporting on next launch.** Main-thread panics now record their one-line summary to `last-crash` so the next launch's toast shows the actual error alongside **Show Logs** and **Report a Bug**.
- **Terminal hover bounds, review anchor underflow, and UTF-8 label stripping.** Guarded terminal link hover against stale post-resize grid coordinates and hint index lookups, guarded review note anchors against inverted `end < start` ranges, and replaced `to_lowercase()` byte slicing with char-safe ASCII case-insensitive matching in commit and PR suggestion parsers (preventing panics on multi-byte characters like Turkish `İ`).

## [0.1.38] - 2026-12-16

### Added

- **Trackpad horizontal swipe across terminal tabs and split panes.** Two-finger horizontal swipe over a terminal body steps across horizontal split panes first (with an in-place target pane outline and tab-dot highlight) and crosses into the adjacent terminal tab at the split edge (with a sliding viewport preview, incoming-edge peek pill, and edge-pane landing), keeping PTY grid dimensions unchanged. Configure direction (`Natural`, `Reversed`, `Off`) in `Settings → Terminal → Panes → Trackpad swipe`.
- **Syntax-highlighted code and styled Markdown in `⌘+Hover` previews.** Hovering code files (or `.md:line` targets) shows syntax-highlighted snippets using the active syntax theme, while hovering `.md` files renders a compact styled Markdown preview (with YAML frontmatter stripped, unclosed fences closed, and remote/disk images blocked).

### Changed

- **PR & Issue Markdown typography and independent Reading & Markdown size.** Pull request and issue descriptions, comments, and Markdown previews now render with a dedicated embedded prose preset (14 px default, regular 400 weight for crisp bold contrast, proportional code blocks, compact headings, and horizontally scrollable tables). `Reading & Markdown size` is now an independent pixel setting (default 18 px, 1 px steps, migrating legacy `readingFontOffset`) so zooming code/diffs no longer resizes PR comments or vault notes.

### Fixed

- **Flex/scroll row-crush and UI zoom regressions.** Fixed fixed-height rows collapsing inside scrollable flex columns in the Switch Project dropdown, sidebar/welcome project lists, Co-Author picker (now with keyboard-tracked scrolling), Diff Go-to-Definition popup header (now pinned above the scrolling list), Licenses dialog, Obsidian vault headers, Branch picker `uniform_list` height and `Shift+F10` menu placement at non-100% zoom.
- **Unbounded `PopupMenu`s and scrollable menu row compression.** Fixed `MenuItemElement` row crushing and unscaled `item_height` at UI zoom, fixed `select_down` skipping non-clickable section headers, added a systemic viewport-height clamp + vertical scroll safeguard to `PopupMenu`, and bounded the terminal `+` chevron menu (with two-column truncated name + muted branch/parent rows), branch/undo dropdowns, and the Open In popover.
- **Horizontal text overflow on long PR/Issue titles and workspace rows.** Long PR and Issue titles now wrap inline with `#number` while preserving `⌘F` highlights across both parts, and horizontal overflow/wrapping is fixed across CI failure annotations, branch chips, Review/Create PR dialogs, Review Guide cards, Compare/Commit views, Co-Author chips, and Settings rows.

## [0.1.37] - 2026-12-15

### Changed

- **Terminal** now defaults to Gruber Darker, JetBrains Mono Light at 14 pt, native line spacing, a blinking bar cursor and smooth trackpad scrolling. Settings → Terminal can restore these defaults or switch to whole rows.
- **Terminal themes** no longer include the Ghostty preset. Saved selections of that preset use Gruber Darker.
- **Terminal text on macOS** keeps the font’s original stroke width, and a slow mouse wheel notch moves three rows.

### Fixed

- **Inline terminal images** follow cursor moves during synchronized redraws, keeping previews off the input line.
- **Gruber Darker** shows selected text in dark gray on white, including colored output.
- **Terminal transparency** now applies the configured opacity once across docked and detached panes.

## [0.1.36] - 2026-12-15

### Changed

- **Ghostty-style terminal readability, typography & color system.**
  - **Calm, low-glare colors by default:** Replaced the saturated dark ANSI palette with a muted Tomorrow Night palette matching Ghostty's defaults, turned `bold-is-bright` off by default (bold now uses the bold font weight without shifting ANSI colors to bright variants), and set `minimum-contrast` to off (`1.0`) by default with a tight binary-search contrast solver (exact WCAG crossover) when enabled so muted gray table borders and dim output stay subtle instead of getting blasted toward white.
  - **Crisper typography, bold contrast & line rhythm:** Gave the terminal its own font weight setting defaulting to `400 (Regular)` (paired with `700 (Bold)` instead of sharing the editor's `500 (Medium)`), raised default `terminal_line_height` from `1.0` to `1.2` (with `1.0–1.4` choices), snapped grid origins and all box-drawing cell edges (`Lines`, `Dashes`, `Arc`, `Shade`) and heavy strokes to whole device pixels, aligned every shaped text segment (regular, bold, italic, fallback, cursor, IME) to one shared primary baseline, anchored underlines, double underlines and strikethroughs to font metrics, suppressed decorations on hidden cells, honored dynamic OSC 10/11/12 foreground, background and cursor colors, and kept panel chrome text readable when pairing a light app theme with a dark terminal preset.
  - **Standalone terminal themes & live Settings preview:** Added `Settings → Terminal → Colors` with **Theme** (`Follow app theme`, `Ghostty`, `Gruber Darker`, `Tokyo Night`, `Catppuccin Mocha`, `Nord`, `Rosé Pine`, `Solarized Dark`), **Brighten bold text**, **Minimum contrast**, independent **Font weight**, and a live styled list/table preview reflecting weight, bold brightening and minimum contrast.

## [0.1.35] - 2026-12-14

### Added

- **Browser-grade tab, split-pane & pop-out drag-and-drop across Terminal and Center tabs.**
  - **Drop any terminal tab directly back into another tab without selecting it first:** Drag a terminal tab across the outer edges of another tab to reorder, or dwell briefly (~220 ms) over its center to switch to merge highlight and spring-load the tab open — release on the tab to split side-by-side immediately, or glide straight down into its viewport for exact Left/Right/Top/Bottom placement (plus outer-edge root-level splits and accurate full-panel previews for multi-pane merges).
  - **Detach split panes at any tab position & spring-load polish:** Drag a split pane header or dot onto the left/right edge of *any* tab (including its own) to detach into a new tab at that exact slot, spring-load zoomed split tabs open temporarily to target any pane, return smoothly to the source tab mid-drag, or press `Esc` (or release over nothing) to cancel and restore the previous tab and zoom state.
  - **Browser-style tear-off & cross-window docking:** Drag any terminal tab, terminal split pane, or center tab cleanly outside the window to tear it off into a new pop-out window at the drop location (`New Window` drag chip cue), and drag tabs or panes from pop-out windows back over the main window (or another terminal window) to dock them right back in without restarting PTYs or reloading tabs.
  - **Center & Secondary tab strip parity and everyday shortcuts:** Pointer-midpoint drop edges, dimmed source tabs during drag, edge auto-scrolling on overflowing strips, 4-edge (Left/Right/Top/Bottom) and full-body split drop overlays in Center, indexed Primary↔Secondary tab drops and reachable strip tails, double-click empty terminal tab bar for a new tab, middle-click pane headers/dots to kill panes, and `Pop Out Terminal Pane` / `Move Terminal Pane to New Tab` in the Command Palette.
- **Built-in browser compatibility for SSO/gov/HTTP sites, desktop Safari User-Agent, media & downloads.**
  - Added `NSAppTransportSecurity` (`NSAllowsArbitraryLoadsInWebContent`, `NSAllowsLocalNetworking`) and camera/microphone usage descriptions (`NSCameraUsageDescription`, `NSMicrophoneUsageDescription`) to macOS `Info.plist` so HTTP/legacy-TLS pages (e.g. university/e-Devlet SSO portals) load in `WKWebView` without ATS failures and WebRTC `getUserMedia` never aborts under TCC.
  - Set desktop Safari User-Agent (`Version/<system Safari> Safari/605.1.15` on macOS and `Safari/605.1.15` fallback on Linux WPE), desktop preferred content mode, HTML5 element fullscreen and two-finger back/forward swipe gestures on user tabs, safe `blob:`/`data:` `<a download>` and `blob:http(s):` popup PDF handling (e.g. e-Devlet/bank generated documents), camera/mic permission prompts on visible tabs (auto-denied for autonomous background agent tabs), and a one-click **Open in System Browser** button beside **Try Again** on failed page loads.

## [0.1.34] - 2026-12-14

### Added

- **⌘+Hover (Ctrl+Hover on Linux) rich file & media previews in Terminal and Explorer.** Hold `⌘` (or `Ctrl` on Linux) and hover any file link in the terminal or any file row in the Explorer to preview it in a floating, window-snapped card without clicking: raster images, live animated GIF/WebP/APNG, SVGs, aspect- and file-size-aware video previews (AVFoundation poster + looping storyboard for videos up to 100 MB, instant poster keyframe for larger recordings on macOS), PDF first-page thumbnails, and short code/text snippets centered on `:line` targets — while suppressing the hold-⌘ shortcut overlay during preview.
- **Reveal in Finder, Open in Default App, and Copy Path right on open file & image tabs.** Added header action buttons to every open file/media tab (including read-only external files in `/tmp` or other folders) and a right-click context menu on `ImagePreview`.
- **Single-pane (agent) dragging from split tab dots & spring-loaded cross-tab drops.** Drag any individual split pane dot directly off a terminal tab (or right-click a dot for Move to New Tab / Move to Tab / Pop Out / Kill Pane), hover a dragged pane over another tab (~350 ms) to spring-load it open for exact Left/Right/Top/Bottom split placement, drag zoomed split panes via their header grip, or drop a pane onto the `+` button / trailing tab strip space to detach it into a new tab at the end.

### Fixed

- **Opening files outside the selected repository or with no project open.** Terminal link resolution now resolves relative paths when the shell's `cwd` is outside the open repository, `../` paths climbing above the repo root, sibling-project paths, symlinked `cwd`s (`/tmp` vs `/private/tmp`), and external OSC 8 `file://` hyperlinks into read-only tabs; opening standalone files outside a git repo (CLI / Finder / drop) opens them as read-only tabs and renders them even when no project is open instead of hiding them behind the welcome screen.
- **Moved or detached terminal panes no longer stay dimmed.** Moving a split pane within a tab, across tabs, into a new tab, or merging tabs now refreshes pane focus dimming immediately, and the trailing tab-strip drop zone stays reachable even when tabs overflow.

## [0.1.33] - 2026-12-14

### Added

- **Flexible Terminal & Browser docking, cross-tab pane moves, center splits, and live Pop-Out windows.**
  - **Terminal cross-tab & split drag-and-drop:** Drag any split terminal pane header (or drag an entire terminal tab down into the viewport) onto another pane's Left/Right/Top/Bottom edge (with live drop-zone preview) to rearrange or merge splits, onto another terminal tab to move the live terminal into that tab, or onto the trailing tab strip space to detach it into a new tab — plus right-click **Move to Tab…**, **Move to New Tab**, and **Merge into Tab…**, all without restarting the running PTY or agent.
  - **Flexible Terminal dock positions:** Move the terminal panel between **Bottom**, **Right**, and **Left** from the terminal toolbar's dock menu or Command Palette (`Dock Terminal at Bottom / Right / Left`), with independent saved sizes and resizable dividers.
  - **Center split view for Browser and any tab:** Split any tab (Browser, File, Diff, Review, Markdown, Obsidian) to the **Right** or **Bottom** beside the main area via the tab context menu, the Browser toolbar's **Dock & Split** menu, dragging a tab to the Right/Bottom edge of Center, or Command Palette (`Move Tab to Right Split / Bottom Split / Main Area`, `Swap Primary & Split Panes`), with a draggable split divider, one-click swap sides and axis flip, `F6` / `⇧F6` panel cycling, `⌘⇧T` reopen support, memory-bounded live tab eviction, and per-worktree persistence.
  - **Live Pop-Out windows & safe Dock Back (macOS & Linux):** Pop any Terminal tab/pane or Browser/editor tab out into its own native window (**Pop Out to Window** / `terminal.popOut` / `tab.popOut`) on the current display with cascading bounds, native titlebar controls, global shortcuts (`⌘`/`Ctrl+W/Q`, zoom), and zero reload or PTY restart — including clean macOS `WKWebView` detach/reparenting, Linux WPE frame & Web Inspector rebinding, live window subscription rebinding, popup/agent/notification/Dev Ports/Ask Agent routing, link opening back in the main window, Agents menu focus, and unsaved-edit prompts on close/quit. Closing a pop-out window safely docks live terminals and tabs back into the main window automatically so running agents are never killed accidentally.

### Fixed

- **macOS crash when closing secondary windows (Settings, Pop-Out windows).** Backported Zed `#65186` to `gpui-pre-macos`, replacing `accesskit_macos::SubclassingAdapter` with a direct `Adapter` on `GPUIView` so window teardown no longer mutates the content view's ObjC `isa` class and corrupts AppKit's `_NSTouchBarFinderObservation` KVO state (`NSRangeException` / `SIGABRT`).
- **UI zoom and long/multiline filenames no longer overflow row hover boxes.** Scaled fixed-height list rows, headers, badges, scroll/keyboard step math, and chrome bars with `ui_scale` across the entire app (Issues, PRs, Changes, History & commit graph, Explorer, Search, Diff, Refs, Review, Obsidian, Markdown, Browser, Terminal, Tab Strip, Status Bar, Command Palette, Project Picker, Settings, and Dialogs), added row clipping, and sanitized embedded newlines/tabs in `PathLabel` and list titles so filenames truncate cleanly without pushing badges off-screen.
- **Unsaved edits in Secondary split or Pop-Out windows are always prompted before closing, switching projects, or quitting.** Fixed `unsaved.rs` and `PopoutTabWindow` so dirty tabs outside Primary never drop edits silently, and explicitly close popped-out browser pages when closed after a project switch to avoid leaking background WebKit views.

## [0.1.32] - 2026-12-13

### Added

- **Inline terminal images (Kitty Graphics Protocol & iTerm2 OSC 1337).** Built-in terminal panes now decode and paint inline raster graphics (PNG, RGB, RGBA, chunked transfer, zlib compression, local/temp file transmission, z-index layering, scrollback and alternate-screen lifecycle, with bounded memory and GPU atlas cleanup), report real cell/window pixel dimensions (`TIOCGWINSZ`, `CSI 14 t`, `CSI 16 t`), and advertise Kitty graphics support (`KITTY_WINDOW_ID`) so image previews work out of the box across Codex CLI, Claude Code, `kitten icat`, `viu`, `yazi`, and `chafa`.
- **Global browser sessions shared across all projects and worktrees.** Promote any saved login to global (or move it back to project-only) in one click from the browser toolbar's lock (**Sessions**) menu, via `gitviber browser session scope <name> global|project`, or save/import directly with `--global` (`session save`, `session import`, and **Import Global Cookies JSON…**). `tab new --session` and `session load` resolve project sessions first and fall back to global sessions automatically, keeping refreshed cookies in the same shelf on `tab close`. Added `Settings → Browser → Share auto-saved logins across all projects` (off by default) to store handoff auto-saves globally automatically.
- **Configurable default browser for terminal links.** Added `Settings → Browser → Open terminal links in` (`Local in app`, `Built-in`, or `External`) to choose whether links clicked in the terminal open inside GitViber's built-in browser or your system browser.
- **Opt-in notification sounds.** Added `Settings → Notifications → Play sound` (off by default, keeping desktop notifications silent unless opted in) with a macOS system chime picker (`Glass`, `Pop`, `Hero`, `Ping`, `Purr`, `Submarine`, `System`) featuring instant click-to-preview and a 1.5 s cooldown when multiple agents finish together, plus freedesktop `sound-name` / `suppress-sound` hints on Linux.

### Fixed

- **Streaming TUI agents no longer scramble terminal rows after a resize.** Fixed a resize debounce starvation bug where frequent repaints (such as Claude Code's spinner shimmer, streaming output, or dragging a selection) cancelled and restarted the 50 ms `SIGWINCH` timer on every frame, leaving the PTY stuck at the old dimensions while the terminal grid had already resized.
- **Clicking terminal `localhost:<port>` links opens the URL instead of a blank browser tab.** Bare origin URLs without a trailing slash (like `http://localhost:5173`) are now canonicalized before validating and opening a browser tab instead of falling back to `about:blank`.
- **Saved browser sessions preserve `SameSite=None` cookies and open with their session loaded.** Cookie import, save, and restore now retain `SameSite=None` across macOS and Linux (preventing cross-site OAuth/SSO/ad-platform logins from breaking), and clicking **Open … (with session)** in the browser toolbar's Sessions menu opens an isolated tab loaded with that saved session instead of navigating the shared tab.
- **Tab strip actions no longer touch hidden agent browser tabs or non-closable tabs.** `Close Others`, `Close to the Left`, `Close to the Right`, `Close All`, middle-click, and `Move Left` / `Move Right` now operate strictly on visible tabs and honor `closable()`, leaving background agent tabs intact and disabling no-op context menu entries.
- **Non-Claude Ask Agent preserves binary paths and flags, and Codex / Antigravity CLI Guided Reviews can read large diffs.** Ask Agent now launches configured non-Claude presets (`codex`, `agy`, `opencode`, `pi`) with their full executable path, model, and effort flags instead of stripping to the bare binary name, and large-diff Guided Review / Find Risks runs pass `--add-dir` for `codex exec` and `agy -p` so sandboxed runs can read `changes.patch`.

## [0.1.31] - 2026-12-10

### Added

- **Automatic encrypted browser session saving.** Private agent tabs handed off with `tab show` now automatically save their login cookies and storage encrypted at rest (AES-256-GCM with per-file nonces and repository-bound authentication) as soon as you click "Done — give back to agent", and session-backed tabs refresh their saved session before `tab close` so logins are never lost when an agent forgets to run `session save`.
- **Import browser cookies JSON from Chrome, Safari, Firefox, Edge, Brave, Arc, and Playwright.** Use the new lock-icon **Sessions** menu in the browser toolbar (`Import Cookies JSON…`) or `gitviber browser session import <name> <file|-> [--origin <url>] [--force] [--delete-source]` to store exported cookies encrypted at rest, with step-by-step export/import instructions in `Settings → Browser → Data`.
- **First-class Antigravity CLI (`agy`) support.** Terminal tabs now detect `agy`, show live working/waiting/done status dots and notifications over OSC 7501, resume sessions on restore (`agy --continue`), automatically install the `gitviber-browser` skill for `~/.gemini/antigravity-cli`, and offer Antigravity CLI as a preset for Commit Messages, Guided Review, Find Risks, and Ask Agent.

### Changed

- **Graceful pause when you interact with an active agent tab.** Accidentally pressing a key or clicking in an agent browser tab now shows a clear **Agent paused — you have control of this tab** banner and pauses the agent's next action for up to 60 seconds instead of immediately failing its workflow, resuming seamlessly when you click **Give back to agent**.
- **Faster browser actions and sticky-header click recovery.** Offscreen agent tabs no longer stall 50 ms per frame check and tighten post-action quiet waits, and clicking an element whose center is covered by a sticky top header or bottom bar now probes uncovered points inside its visible box before failing.

### Fixed

- **Early OSC 7501 agent status updates are no longer dropped.** Agents reporting status over OSC 7501 before the initial process lookup completes now buffer their state and apply it immediately once detected, and `waiting`/`failed` status aliases are recognized alongside `blocked`/`error`.
- **Restarting after cancelling the quit dialog during an update works.** Clicking **Restart to Update** again after dismissing the "Quit GitViber?" prompt now re-arms relaunch cleanly instead of reporting an error.

## [0.1.30] - 2026-12-09

### Added

- **Built-in browser tabs and agent browser control on Linux.** Powered by WPE WebKit 2.54+ loaded at run time (recommended by `.deb`/`.rpm`; the app starts cleanly without it), with offscreen frames drawn in GPUI, persistent cookies, user and agent downloads, inline Web Inspector, element picker, reader mode, device mode, full `gitviber browser` CLI support (isolated sessions, JS eval, screenshots, trusted input, network/console logs, uploads, clipboard isolation), automatic crash recovery, and memory-pressure tab parking.
- **Open In finds your editors and terminals on Linux.** VS Code, Cursor, Zed, Sublime Text, the JetBrains IDEs and the common terminals (GNOME Terminal, Konsole, kitty, Alacritty, WezTerm, Ghostty, foot) are found on your PATH and open the project or a file at its line.
- **Faster named tabs and filtered console output for agents.** `gitviber browser tab new` now accepts `-i`/`--snapshot` and `-u` (matching `open`, saving a turn on named tabs), and `gitviber browser console` supports `--filter <text>` and structured `--json` output.
- **Private human handoff for agent browser tabs.** `gitviber browser tab show [name] [--reason <text>] [--wait] [--timeout <sec>]` brings an agent tab to the front with a privacy banner even when "Show agents' tabs" is off, pauses agent reads, actions and network recording while you sign in or solve a challenge, notifies when unfocused, and resumes automatically when you click "Done — give back to agent".
- **Autonomous browser setting and expanded complex-app agent controls.** Added `Settings → Browser → Skip confirmation prompts` (off by default) to opt into autonomous multi-step workflows on real-world web apps in private agent tabs while keeping private login/2FA handoff (`tab show --wait`). Added horizontal (`left`/`right`) and container-scoped (`--in`) scrolling, `click --force` and `--middle`/`--button`, HTML5 `DragEvent`/`DataTransfer` drag-and-drop for `draggable="true"` elements, `type --focused` without resetting the caret, `wait --gone <ref|css>`, `dialogs accept [text]` on macOS and Linux, and open portal/popover visibility preservation in viewport snapshots.
- **Trackpad pinch-to-zoom across views and unified zoom settings.** Pinch-to-zoom now works smoothly across GitHub pull request and issue views, code/diff views, and the workspace (without double-zooming child views), and `Settings → Appearance → Zoom & Text Size` brings App zoom, Code & diff size, Terminal size, Reading & Markdown size, and a one-click Reset all sizes button into one place.
- **Active pane indicator on terminal split tab dots.** The active terminal tab marks its focused split pane dot with a steady accent halo and upward caret pointer (with clickable per-pane dots) so the current pane stays clear even while several panes are pulsing.
- **Reproducible browser benchmark suite.** Added `scripts/browser-bench/` comparing GitViber Browser against Chrome DevTools MCP across token budget, latency, macOS full-tree RAM/CPU footprint, and live capability checks.

### Changed

- **Faster repository refreshes, diffs, and file trees.** Parallelized repository refresh and diff reads, combined redundant git status/diff-tree/cat-file calls, and removed hot-path allocations in diff emphasis and file tree sorting.
- **Lighter `gitviber-browser` agent skill.** Trimmed the skill frontmatter and deduplicated rules so every agent session loads fewer tokens while keeping all browser guidance intact.
- **Lower browser RAM and background CPU on macOS and Linux.** Quiesced idle offscreen sibling agent tabs per pane, suspended media playback and animations on sleeping agent tabs, blocked unsolicited background autoplay, enforced explicit WPE memory-pressure ceilings (512 MB agent/network, 768 MB user) with a `DocumentViewer` agent context (eliminating zombie `WPEWebProcess` retention), avoided duplicate offscreen BGRA frame buffers, and stopped Linux memory-pressure polling when no tabs are hidden.
- **Maximized terminal stays full-height beside sidebars.** Toggling the left or right sidebar (`Cmd+B` / `Alt+Cmd+B`) now opens sidebars beside a full-height maximized terminal instead of collapsing it, while focusing the code view or opening a file/diff tab exits maximize cleanly.
- **Hardened browser privacy, sessions, IPC, and hot paths.** Expanded sensitive-field masking (OTP/2FA, credit cards, API keys, `data-sensitive`, and `fill` read-back) and redacted standalone JWTs, provider tokens, `Bearer`/`Basic` credentials, WebSocket auth frames, and multi-header cookies across snapshots, console, and network output. Hardened session name and symlink validation, bounded IPC server concurrency with accept-loop backoffs, and sped up Linux screenshot pixel conversion and port scanning.

### Fixed

- **CSS cursors work in browser tabs on macOS and Linux.** Fixed `cursor: pointer`, `text`, `grab`, resize cursors, and other web cursors not showing inside browser tabs (including Linux Web Inspector) while restoring app chrome cursors immediately on leave.
- **Split terminal panes stay balanced when splitting, exiting, or minimizing.** Adding panes in a split now scales existing panes proportionally instead of halving only the newest pane, closing or unzooming a pane restores balanced widths cleanly, zoom stays per-tab, and a divider drag cancels if focus leaves the window or a pane closes.
- **Desktop notifications work on Linux.** They go to the desktop's notification service; before, nothing was posted and Send Test failed.
- **An address you're typing in a browser tab stays when you switch to another window.** Leaving GitViber to copy a link put the page's address back over what you had typed.
- **Browser agent tabs on macOS and Linux behave cleanly.** `--show` and user-taken tabs keep clipboard access across navigations and open popups visibly, closed WebViews release snapshot timers, clipboard entries, frame references, and Linux user-download state promptly, busy Linux IPC replies drain cleanly without `EPIPE`/`ECONNRESET`, `type`/`focus`/`aria-labelledby`/`aria-controls`/`dialogs`/synthetic `press` handle shadow DOM and same-origin iframes, and `batch` no longer aborts on non-target text resembling refs or coordinates.

## [0.1.29] - 2026-12-01

### Fixed

- **Typing no longer stops for good after using a browser tab.** After a page had the keyboard, letters could stop reaching the terminal, the address bar and every other field while ↵ and paste still worked, until GitViber restarted. A click now takes the keys back, and closing, hiding or leaving a page gives them back too.

## [0.1.28] - 2026-11-29

### Added

- **Agents name what they click by what it says.** `text=Save` or `role=button[name="Save"]` works wherever a command takes a ref or CSS, inside same-origin frames and web components too, so a page an agent hasn't read needs no look first. An exact name wins over one that only contains it, and when several elements match, nothing is clicked: the reply lists them to pick from.
- **Responsive checks for agents.** In a device mode a page sees the device's screen size and orientation instead of your monitor's, and `device <name> --landscape` turns a phone or tablet. `snapshot` warns when a page is wider than its viewport, naming what sticks out, and on a phone when the page has no viewport meta.

### Changed

- **Agents' replies say more of what happened, so they need fewer turns.** A save's answer that takes up to 3 s is in the click's own reply; a button under a cookie banner names the banner's text and the button that closes it; icon-only and same-named buttons get a hint such as the row they're in; a select lists its options; `find` gives headings and tables refs, and `snapshot -s` on a heading reads its section. On small test tasks agents finished in 1 to 3 fewer turns at about half the cost, with the same answers.
- **When the Mac runs low on memory, hidden browser tabs give theirs back,** yours too, all but the one you left last.

### Fixed

- **An agent sees a click land in a web component.** Changes inside shadow DOM no longer read as "no DOM change", which could lead an agent to click again.
- **`wait --text` waits for text you can see,** not a hidden toast already in the page.

## [0.1.27] - 2026-11-28

### Fixed

- **An agent's browser tabs show up in your tab strip again.** A tab an agent opened from a terminal of another project, or from a terminal kept through a project switch, ran out of sight and never reached the strip, even with Show agents' tabs on. It now joins the window that terminal is in, and closing it there closes its page.

## [0.1.26] - 2026-11-28

### Added

- **Agents get through a web flow in fewer turns.** An agent's `batch` now goes on past a new page when it said where it lands (an `open`, or a wait for the address or an element next), so a sign-in through your own app can run as one call, and a last `tab close` step closes the tab once every step ran. On a test site this took a flow from 5 agent turns to 2, and cut its time by a third and its cost by almost half.
- **`gitviber browser help <command>`** prints just that command, and `help agent` prints how agents use the browser.

### Changed

- **A lighter skill for Claude Code and Codex.** The skill GitViber writes lists each command's form instead of the whole help, about a third of its size, and the text Settings offers for CLAUDE.md or AGENTS.md is a few lines, so sessions that never use the browser don't read its rules.

### Fixed

- **An agent never acts on the wrong element.** A CSS selector that matches several elements, or frames, no longer takes the first: the reply names each one with a ref to pick from.
- **`wait --url */home` waits for the page you meant.** It no longer times out because of the address's host, and a login page's `?next=/home` doesn't count as arriving.

## [0.1.25] - 2026-11-05

### Added

- **Pull requests from the palette.** "Create Pull Request…" and "Open Pull Request for This Branch" work from anywhere; the second finds your branch's pull request even in a repository with hundreds open. On a fork, Create goes to the original repository unless you last picked your fork.
- **A comment box at the end of a conversation.** Pull request and issue pages take a new comment at the bottom; ⌘↵ posts it even when it's scrolled out of view, and what you typed stays while it posts.
- **Ready for review.** A draft pull request can be marked ready from its page, and Files changed counts each file's line comments, with outdated threads folded.
- **Conflicts from the keyboard.** F7 and ⇧F7 move between conflict blocks, 1, 2 and 3 pick a side, and ⌘↵ resolves the file and opens the next conflict. Blocks you edited by hand are never overwritten by a key.
- **Git steps in the palette and the Git menu.** Continue, abort and skip a merge or rebase, stash, pop, commit and push, or toggle amend; a step that can't run right now says why.
- **Undo for discards.** Discarded diff lines and a dropped stash offer Undo, and Stash and Switch tells you where your changes went and offers them back when you return.
- **Continue without hooks.** A merge a hook stopped can be finished without running it, and the commit box warns on a detached HEAD with a Create branch button.
- **Errors you can copy.** Git's own words under an error's Details can be selected and copied, and error and crash toasts offer Show Logs and Report a Bug.

### Changed

- **Terminals belong to the window.** Terminal tabs stay put when you switch projects or worktrees, and each tab names its project and current branch.
- **A repository switch shows a skeleton.** Panels never show the previous repository's data while the next one opens, and keys pressed meanwhile (⌘P, ⇧⌘F, ⌃⌘C) act once it's open. A worktree switch keeps your search, filters and panels.
- **Git actions say why they didn't run.** Fetch, Pull, Push, Sync and Commit explain a refusal in place, disabled buttons say why in their tooltip, and an unreachable remote, a protected branch or unrelated histories are explained with a Retry.
- **GitHub problems read in plain words.** An expired login, being offline and a failed secure connection are told apart everywhere, with Sign in or Retry; the sign-in screen runs `gh` in a terminal for you.
- **Stash includes untracked files by default.** The stash dialog counts untracked files and folders separately.
- **Keys act on the cursor row.** In Changes, S and ⌘⌫ stage or discard the row under the keyboard cursor, and toasts wait while the window is in the background.

### Fixed

- **A hard reset keeps your work.** Uncommitted changes go to Stashes first, and a reset that would overwrite untracked files the target commit has is refused, naming them.
- **A failed Commit all leaves the index as it was,** and it stops if something was staged in the meantime.
- **Unsaved edits survive the file changing on disk.** A file deleted, renamed or trashed under you keeps what you typed and asks before closing; a rename takes the new name's highlighting.
- **A moved project says so.** It offers Locate…, a folder macOS won't let GitViber read says that instead, and removing projects from the list or with Clear Menu can be undone.
- **The pull request page agrees with CI and GitHub** after every change, Esc keeps a line comment as a draft, and Review opens without a crash and submits with ⌘↵.
- **SSH alias remotes** like `git@gh-work:owner/repo` count as GitHub, so their pull requests and issues list.
- **Create Pull Request says when it pushes the branch,** and refuses a branch with no commits; after merging your own pull request, Switch to the base branch pulls from the right repository.
- **⌘W keeps the keyboard in the center,** on the next tab.

## [0.1.24] - 2026-11-02

### Added

- **Settings → Markdown.** The reading font now lives in its own section, next to a width for the text: a readable column about 70 characters wide, or half, three quarters or all of the pane. It applies to previews and vault notes alike.
- **Pinch to zoom a preview.** A trackpad pinch sizes a Markdown preview's or a vault note's text, as ⌘= and ⌘− do.

### Changed

- **Markdown reads in the interface font by default.** Charter and the other book fonts are still one pick away in Settings → Markdown. The body text is a little softer than the headings, so long prose no longer glares on a dark theme.
- **Properties are easier to read.** Each one has an icon for what it holds (text, date, link, number, checkbox, list or tags), links open on a click, and a list of sources with a `url` and a `title` shows as titled links with their site beside them. Long values end in an ellipsis instead of running past the column.
- **A Markdown file opens the way you last switched one.** Switch to Code or Preview and the next file opens the same way; the "Open Markdown as preview" setting is gone.

### Fixed

- **Code in a preview looks like code in the editor.** Code blocks and inline code use the editor's font weight, line height and ligature setting, and inline code is the code font's own size. Changing them in Settings updates an open preview at once.

## [0.1.23] - 2026-11-01

### Changed

- **Markdown reads like a book.** A file's or a diff's preview and a vault note set their text in Charter at 18px with roomier lines and paragraphs, headings and tables in the interface font, and lighter inline code. Settings → Editor → Reading font picks Iowan Old Style, Georgia, the interface font or any installed font.
- **One column for the whole page.** Code blocks, tables and diagrams line up with the text instead of reaching past it on both sides, and the scrollbar sits at the pane's edge instead of over the right side of code blocks.

### Fixed

- **The diff header fits a narrow pane.** When its buttons don't fit, Unified, Split, Edit, Open file, Viewed and Diff/Preview show as icons with their names as tooltips, instead of Preview being cut off at the edge.
- **Every shortcut category is in reach.** In Settings → Keyboard Shortcuts the category buttons wrap onto a second line, so GitHub and Help no longer hide past the edge.

## [0.1.22] - 2026-11-01

### Added

- **Reader mode in the browser.** On an article, the book button in the toolbar or ⇧⌘R shows it as a clean page: serif or sans text in a centered column, with the site, title, author and reading time. It follows the app's light or dark theme, keeps your text size and font across pages, and goes back to the page where you left it. Scripts on the page don't run in it.
- **Agents fill a form in one call.** `gitviber browser batch` runs several steps in one turn on the tab and stops at a failure or a new page. `open`, `back`, `forward`, `reload` and a click that loads a page take `-i` to bring the new page's snapshot in the same reply.
- **An agent's action names what it opened.** After a click opens a menu, a dialog or an error, its reply lists the new buttons and fields with their refs, so the agent acts on them without reading the page again.

### Changed

- **The terminal's history scrolls smoothly.** A trackpad swipe moves it by pixels instead of jumping a row at a time, momentum included; it settles on the prompt when you type. Programs that take the mouse, like vim or a full-screen Claude Code, still scroll by rows. Plain text also draws faster.
- **Shortcuts follow VS Code by default, and you can pick a preset.** Settings → Keyboard Shortcuts offers VS Code and Classic, with your own bindings on top. With VS Code keys, ⌘1 focuses the code from a panel, ⌥⌘← and ⌥⌘→ step through tabs, ⌘\\ splits the terminal and ⇧⌘B no longer opens the browser. If you changed shortcuts before, you stay on Classic; either way a notice says what moved, once.
- **Each panel has a key to show or hide it and a key to focus it.** ⌘E shows or hides the Explorer and ⇧⌘E focuses it; ⌘B and ⌘0 do the same for the git panel, ⌘J and ⌃` for the terminal. Pressing a focus key again gives focus back to where you were, and hiding a panel you're in does the same. The keys work from the code, the commit box, the terminal, a browser page and a preview alike.
- **Markdown previews read like an article.** A file's preview, a diff's preview and a vault note set their text a little larger than the code, in a centered column with room between the lines; code blocks, tables and diagrams get a wider column. ⌘= and ⌘− size the preview's text alone, diagrams and math included, and the size is kept.
- **Agents' page snapshots are much smaller.** A snapshot reads what's on screen and a screen around it, and counts the rest by region with a ref to read on in. Link addresses come only with `-u`, and lines are leaner. On long articles a snapshot takes about a third to a sixth of the tokens it did, and it no longer cuts off before the main content.

### Fixed

- **Obsidian notes show every task state.** `[/]`, `[-]` and the other states draw their own box (half filled, crossed out, or their sign), also in numbered lists, and tasks indented with a tab under a numbered item nest under it instead of running into its line. Open tasks are no longer drawn heavier than done ones.
- **The vault section's rows highlight across the whole width,** and opening the section shows its rows at once instead of growing as each folder is read; a slow folder, like one still in iCloud, no longer holds the rest back.
- **⌘1–⌘9 pick the tabs of where you are.** In a terminal they switch its tabs, in the code area and the browser its tabs, and nothing reaches the shell or the page. With VS Code keys, ⌃1–⌃9 pick a code tab from anywhere.
- **⌥⌘I opens the Web Inspector again** in a browser tab; another binding had taken the key.
- **⇧⌘E always opens the Explorer,** even after Find in Files left its Search tab in front.
- **The files list reaches the vault section's header,** with no blank band between them, and a short vault takes only the height of its rows, leaving the rest to the files.
- **The History list's right edge has room.** Commit hashes, line counts and status letters keep clear of the panel's edge and of the scrollbar, which no longer covers them. Pull request and issue rows have the same space on both sides.

## [0.1.21] - 2026-10-31

### Fixed

- **Hovering a terminal line with a non-ASCII letter before a colon no longer closes the app.** A line like `açıklama: #333` made the color-link check cut a two-byte letter in half.
- **Hovering a terminal while its pane narrows no longer closes the app.** The pointer is mapped onto the terminal's grid, which can lag behind the pane's size for a moment, instead of past its last column.
- **A window shows correctly after the display wakes from sleep.** Its first frame after showing draws everything, where a Claude Code pane used to stay scrambled until something in it changed.

## [0.1.20] - 2026-10-30

### Added

- **Arrange your projects.** The top bar's project picker has pins, folders, a color per project and a filter, sorts by last opened or by hand, and its rows drag into folders and order. The projects list in the sidebar follows the same arrangement and colors, the project chip wears its project's color, and Pin replaces Move to Top.
- **Folders without git open as projects.** Files, terminals, the vault and agents work in them; the git panel, the branch chip and git commands offer Initialize Repository. Running `git init`, from the app or a terminal, turns the project into a repository without leaving it. A home folder, `/` or a volume's root doesn't open as a plain folder; a toast suggests a folder inside it.
- **Drag terminal tabs to reorder them,** with a line where the tab will land, or use Move Left and Move Right in the tab's menu. Editor tabs show the same line when dragged.
- **An update shows as a badge in the top bar.** It walks you through Update Available, the download's progress and Restart to Update, and offers Retry Update after a failed download. It replaces the easy-to-miss button in the status bar, where the version stays.
- **The command palette shows an icon for each command,** puts recent commands and files under their own headings, and lists its keys at the bottom.
- **Git LFS files download before a checkout.** Switching branches, checking out a commit or creating a worktree fetches its LFS files first, with progress in the top bar, a Cancel button and the login prompt git-lfs may need. A repository set to skip LFS downloads (`GIT_LFS_SKIP_SMUDGE`, `git lfs install --skip-smudge`) keeps its pointers, and a switch that downloaded nothing sends no "finished" notification.
- **Leaving a detached HEAD asks first** when its commits are on no branch, and offers to create a branch for them. Every checkout that moves HEAD asks: the branch picker, History, the reflog and a pull request's checkout.
- **New worktrees get the submodules their source has,** copied from your clone rather than downloaded again.
- **Claude Code tells the terminal its state as it changes,** so its tab's ring and dot follow it the moment it starts, stops or asks for permission. Switch the app between light and dark and a running Claude Code on its "auto" theme switches too.
- **Right ⌥ as Meta.** Settings → Terminal → Option as Meta offers Right next to Left and Both, so the other side keeps typing @, { and [.

### Changed

- **A focus shortcut pressed again gives focus back where it was.** ⇧⌘E, ⇧⌘G, ⌃1–⌃4, ⌃⌘C and ⌃⌘T toggle, and hiding a panel with ⌘J, ⌘B or ⌥⌘B returns focus to where it came from instead of always to the code view.
- **Every picker and list takes the same keys:** arrows, Home/End and Page Up/Page Down, in the branch, ref, worktree, co-author, label and compare pickers, the agents menu and the projects list. In the pickers with a filter field, the field no longer swallows Home, End and the page keys.
- **Every shortcut has the same keycap look,** in menus, tooltips, Settings, the ⌘ overlay, the welcome screen and the pickers' hints. Tooltips show the keys as you bound them.
- **Opening the Updates page checks for updates** right away, unless it checked within the last minute or automatic checks are off.
- **The open tab joins the content below it,** in the editor and in the terminal, and an editor tab's title is set in medium weight.
- **A terminal's split dots summarize the panes in a tooltip** and turn into a count past six.
- **The Agents button's badge sits on the icon's corner,** shows only when there's news, and pulses while an agent works.
- **Smoother frames on macOS 14 and later.** Each window draws when the display hands it a frame instead of waiting on the main thread for one, which on macOS 26 held animations to about 30 frames a second and delayed input.
- **The command palette and the file finder are faster.** They size the list from one row instead of laying out every row, match a big project's files off the main thread, and Enter opens the best match for what you typed even while matching runs.
- **History opens with its first page ready,** read in the background when the repository opens, and a reload redraws only the rows that changed. A big repository without a commit-graph gets one written in the background, so its history pages come up at once.
- **Less work while idle.** Panels and the open tab redraw only when what they show changes, instead of on every caret blink; a terminal you aren't in draws at most about 30 frames a second, so several agents streaming in splits use less CPU; and paragraphs with a lot of inline code render faster.
- **The Changes list honors `status.showUntrackedFiles`.** With `normal`, a new folder is one row that stages whole (an agent's worktree inside it stays out); with `no`, untracked files are left out and the list says so.
- **Status in a new worktree is fast from the first refresh,** since git now keeps what it learned about the worktree's files.

### Fixed

- **A trackpad swipe right after typing scrolls the terminal.** It was ignored until the pointer moved.
- **The project picker and the Open in list take the keys.** Opened from Switch Project in the palette, ⇧⌘O or a click, they start on a useful row and answer arrows, Home/End, ↵ and Esc.
- **Restart to Update no longer sticks at Restarting…** when the install fails or you cancel the quit.
- **Open Recent on a folder that's gone keeps it,** with its pin, folder and color: the projects list shows it missing and offers Locate…, so an unplugged drive doesn't lose its place.
- **Locate… no longer makes a duplicate entry** when you pick a subfolder, a symlinked path or a linked worktree of a project already listed.
- **A folder with an empty or broken `.git` stops reopening** every time its file watcher starts, and reads its files correctly.
- **The history ref picker scrolls the highlighted row into view.**
- **Screen readers hear an icon button's shortcut** along with its name.
- **The Edit tooltip in a diff shows the Save key as you bound it.**
- **Esc shows as the word "Esc"** in shortcut hints, instead of a glyph that read as a refresh icon.
- **Lists no longer freeze after a fast trackpad fling.** Putting your fingers back down while a long list still moved left it sliding with its edge stretched, and the next swipe pulled the edge instead of scrolling.
- **`log.showSignature` stays out of your commits.** With it set, gpg's verdict no longer ends up in squash-merge and split-commit messages, and History no longer checks every signed commit's signature on each page.
- **A worktree with `core.fsmonitor` on no longer refreshes in a loop.**
- **A commit whose message holds control characters,** such as pasted terminal output, no longer splits in two and drops out of History.
- **A bisect or a multi-commit pick started in a terminal shows in the banner at once.**
- **Git LFS files in a conflict are chosen whole:** you keep one side and the real file comes back, instead of merging the pointer text.
- **Commits signed with an SSH key ask for the key's passphrase** when it needs one.
- **Renaming a file or folder by letter case only reaches git,** as a rename to commit.
- **A full-screen program that crashed or was killed leaves no mess.** The next prompt is back in the scrollback with the cursor shown and the shell's "killed" or "segmentation fault" line above it, moving the mouse or switching light and dark doesn't type into it, and the next full-screen program gets plain keys.
- **A program reading the clipboard through the terminal gets an answer at once,** an empty one so nothing you copied leaves the app, instead of waiting out its timeout.
- **⌘C copies a full-screen program's own selection,** such as one made in Claude Code's fullscreen view, and an input method's candidate window follows the cursor as the program redraws.

## [0.1.19] - 2026-10-30

### Added

- **Download with Git LFS from a diff.** A diff of a file whose LFS object isn't on disk offers the download, in a single diff and in stacked diffs, and reads the diff again once it's there.
- **Comment on a line from the diff's right-click menu:** "Add Comment on Line…" in a pull request's diff, "Add Review Note…" in the others, as the C key does.
- **The agents menu works from the keyboard.** ↑ and ↓ move through the agents, Enter opens one and Escape closes the menu; Show Agents opens it with the first one picked. A long list scrolls.
- **Undo history entries say what they do** on hover ("Undo back to before …", "Redo up to …", and the branch a step switches to), and the issue Close menu says what each reason is for.

### Changed

- **The Obsidian vault is a section under the explorer's files again,** as before 0.1.18: it opens and closes from its header, resizes against the files, and remembers both. It no longer takes a tab of its own.
- **Menus, popovers and dialogs look as they did before 0.1.18.** The highlighted menu row is solid blue again, popups have a clear edge and a real shadow and no extra padding, dialogs sit on the raised surface a little lower on the screen, and the side panels are a shade lighter, set apart from the top bar.

### Fixed

- **Scrolling a diff in Edit is smooth.** Every frame copied and compared the whole file to see whether it had unsaved changes; syntax colors are now kept per block of lines instead of worked out again each frame, and Edit follows Word Wrap and the file viewer's size limits.
- **⌘B, ⌥⌘B and ⌘E leave a maximized terminal** and show what they ask for, instead of hiding a panel the terminal covered.
- **The shortcut overlay no longer gets stuck.** Holding ⌘ and pressing ⌘P left it open behind the palette after ⌘ came up, and sometimes it stopped showing at all.
- **Agents in two windows stay apart.** The agents menu merged both windows' first tabs under one heading and could open the wrong pane, and a notification click opened a pane in every window.
- **A long pull request title ends in "…"** instead of running past the list, and every row takes the list's full width.
- **The active terminal tab's line sits at the top of the strip,** and a tab's hover fills its height.
- **Clicking Open, Closed or All no longer rings the whole group;** the ring shows only when you reach it with the keyboard.
- **The ignore-whitespace toggle keeps the mode chosen in Settings** instead of switching "All" to "Amount".

## [0.1.18] - 2026-10-25

### Changed

- **GitViber is a native app.** The window is drawn by Rust and GPUI on the GPU (Metal on macOS, Vulkan on Linux), with no web view under it. Worktrees, diffs, the terminal, History, pull requests and issues, guided review, the explorer, markdown, the Obsidian vault and the browser are all rebuilt on it, with the same themes, settings and shortcuts.
- **A ~20 MB download.** macOS gets one disk image per chip: 20.6 MB for Apple Silicon and 23.7 MB for Intel, where 0.1.17's universal one was 29 MB. Homebrew and the updater pick the right one, and the website offers yours with a link to the other.
- **About 100 MB of memory with a repo open,** every process counted, where 0.1.17 took 317 MB at launch. Minimized or behind another window, GitViber hands its GPU memory back and drops to 52–62 MB. Paging through a 100,000-line file peaks at 186 MB instead of 2.6 GB. Closing a tab, a terminal or a document gives its memory back, where 0.1.17 went from 278 MB idle to 502 MB with everything closed again. Measured on an M2 Pro.
- **Faster from the first frame.** On the same Mac a cold start shows your repo in 0.76 s instead of 5.4 s, and `seq 1 2000000` in the terminal finishes in 2.1 s instead of 9.9 s. The command palette and the file finder open in about 45 ms, a git call returns in 4 ms instead of 13, and History reads its log in 25 ms instead of 118. A repository shows as soon as it's read, without waiting for its file watcher to start.
- **Your setup comes along.** On its first launch GitViber reads the earlier app's settings, recent projects, commands and files, each worktree's tabs, panel sizes and terminals, commit drafts, guides, risks and review notes, once and without changing them. 0.1.17 updates to this release like to any other, and the new `.deb` and `.rpm` upgrade the old package.
- **The terminal is drawn by the app,** on alacritty's emulation: it paints only the rows on screen, reuses the ones that didn't change, and draws a synchronized frame the moment it ends. Nothing a program prints can freeze a pane.
- **Mermaid diagrams and math are drawn by the app,** through mermaid-rs-renderer and RaTeX with the KaTeX fonts, off the main thread and in the theme's colors. A diagram or a formula that doesn't parse shows its source under a label.
- **Syntax colors come from tree-sitter** in the code view and in diffs, with the same 24 syntax themes.
- **Browser tabs are WebKit views laid over the window,** and agents drive tabs of their own as before. On Linux a tab no longer shows localhost pages; it offers to open the page in your browser.
- **On Linux, GitViber needs a Vulkan driver instead of WebKitGTK.** The `.deb` and `.rpm` pull in what it links; the AppImage holds only the app. With no web view there, PDFs, audio and video open in their default app; on macOS they still play in GitViber.
- **Updates are GitViber's own,** read from the same releases and checked against the same signing key. A `.deb` or `.rpm` install, or an app in a folder that needs a password to change, gets the Releases page instead of an update in place.
- **Holding ⌘ shows only the shortcuts that work where focus is,** instead of dimming the rest.
- **Quit asks only about what it would stop:** commands still running and agents mid-turn, not finished ones.
- **Reload Window is gone** with the web view. Switch Project opens the top bar's project list.
- **The top bar's project button shows just the project,** not the diff totals the status bar already shows.
- **Dim text stays readable on hovered and selected rows,** at a contrast of at least 4.5:1 in every theme.

### Added

- **Zoom into any image.** Pinch, ⌘-scroll or double-click zooms a PNG, a JPEG or any other picture around the pointer, and a drag pans it; `=`, `−` and `0`, with or without ⌘, zoom in, out and back to fit. Above 100% it stays sharp. In an image diff, both sides zoom and pan together.
- **Search in Settings.** One field looks through every setting on every page.
- **The terminal's tabs from the keyboard.** In the terminal, `⌃⌘T` puts focus on the tab strip, where ←/→ switch tabs, ⌥←/⌥→ move one, ⌘W closes it, and ↵ or Esc goes back to the pane.
- **A running guided review shows the agent's last lines** as its CLI prints them, for a CLI that prints its progress.
- **A commit that fails for want of a name and email opens the dialog to set them.**

### Fixed

- **Merging or reviewing a pull request goes to the head GitViber showed you,** so commits pushed since aren't merged or approved unseen.
- **A repository whose file watcher can't start opens anyway.** It opens without live updates and says so once, with Retry, where 0.1.17 refused to open it.
- **Images in a pull request's line comments load on private repositories.**
- **Stray text in an agent's prompt.** After minutes of switching tabs, panes and windows, 0.1.17's terminal could leave stray words in Claude Code's input, and a selection could bring back text that had gone. The native terminal passes a five-minute stress test of six agents in tabs and splits that checks every byte each one gets and what every pane draws. A pane also reports focus only when its own focus changes.

## [0.1.17] - 2026-10-18

### Added

- **Terminal too.** Settings → Appearance → Terminal too lets the desktop show through the terminal at the Window opacity and Background blur you set. It is off until you turn it on, and works on macOS with Window opacity below 100%. Colored cells, such as a diff or Claude Code's prompt box, stay solid, and so does a maximized terminal.

### Fixed

- **A pane stayed stale while Claude Code animated.** Under a spinner the terminal could draw nothing for seconds, then show only the rows you selected or that changed again, so the screen looked garbled until you resized. Each frame is now drawn as it finishes.
- **Dragging to select in Claude Code could do nothing.** Claude Code sends its mouse modes again on resizes and focus changes; one arriving during a drag ended its reports, so the selection never formed. A drag now carries on through it.
- **Rows that kept an old picture after a resize.** A pane redraws itself a moment after it changes size or comes back on screen.

## [0.1.16] - 2026-10-17

### Added

- **Projects in the sidebar.** Settings → Appearance → Projects in the sidebar lists your projects at the top of the left panel, so a project is one click away instead of two. It is off until you turn it on. In #120.
- **Files under each guided review section.** In a wide guided review, every section lists its files as a tree in the navigator; a click jumps to that file's diff. In #119.
- **Downloads in your own browser tabs.** A file a tab can't show, an attachment or a `download` link is saved in your Downloads folder under a name that never replaces a file, marked as from the web, with progress, Cancel and Show in Finder under the address bar. A page may start three downloads per ten seconds and four run at once. In #127.
- **Popups open as tabs.** `window.open` and `target=_blank` in your own tab open next to it with the opener kept, so sign-in and payment windows can report back and close themselves. In #127.
- **Full-page screenshots for agents.** `gitviber browser screenshot --full` takes the whole page in pictures of at most 2000 px; fixed headers and footers show once. In #125.
- **Touch for phone and tablet sizes.** A phone or tablet device gives the page touch events, a coarse pointer and taps, for an agent's clicks and your own mouse. In #126.
- **CSS and `wait` inside frames.** `frame=<ref|css> >> <css>` reaches an element in a same-origin frame from any command, and `wait --frame` waits in one. In #122.
- **One clipboard per agent tab.** Frames of an agent tab share one copy kept apart per origin, and the page's own Copy button works once you take the tab; your real clipboard is never read or written by an agent's page. In #124.
- **IndexedDB in saved sessions.** `session save --indexeddb` keeps a page's IndexedDB with the login, up to a size cap, naming what it leaves out. Without the flag it is never read, since a page that keeps an encryption key there could make macOS ask for the keychain password. In #129.

### Changed

- **The change line says what it saw.** After an action the agent reads `→ no DOM change` instead of "no visible change", `→ canvas repainted` when a canvas drew something because of the action, and `→ canvas animating` when it was moving on its own. `wait --text` is documented to match the rendered text. In #131.
- **A tab you take lets go of the keys its agent held,** and a tab holding a key is no longer put to sleep under it.

### Fixed

- **The mouse cursor changes over a browser tab.** The page under the tab no longer sets its own arrow over the link's hand or the text's I-beam.
- **Browser tabs render at the display's refresh rate** instead of WebKit's 60 fps cap, which held games to 60 on a 120 Hz screen.
- **Reload works on a page that never loaded,** such as a dev server that wasn't up yet; hard reload bypasses the cache there too.
- **A tab handed back to you drops the network log.** The script that records every request stops and its log is deleted when an agent's pane closes. In #130.

## [0.1.15] - 2026-10-15

### Added

- **Open a page for yourself from an agent.** `gitviber browser tab new <url> --show` opens the page as a tab of yours: in the strip, active, in a private session apart from your logins. It works even with agent control off, and the agent can do nothing to such a tab but list it until you press Give back to agent. A pane may show three at a time, three seconds apart.
- **Hide agents' tabs.** Settings → Browser → Agents → Show agents' tabs takes them out of the tab strip; they keep running and answering their agents, and a tab you took stays where it is.
- **Mute agents' tabs.** Settings → Browser → Agents → Mute agents' tabs keeps their pages quiet while they keep playing, so an agent's page that needs sound still works; `tab list` and `url` say `audio: playing` while a page makes sound. Tabs you open or take are never muted.
- **⌘-click opens more of what a terminal prints.** A file outside the repo (an absolute or `~` path) opens read-only in a tab and a folder outside it in the file manager, a bare name under a line naming its folder opens from there, a localhost link opens in a browser tab, and a folder in the repo opens in the explorer.

### Fixed

- **A path a program wrapped itself is one link.** Claude Code cuts a long path at the last column and goes on a row down; such rows are read as one line, and an absolute path that stops at a space in a folder or file name (a macOS screenshot) is offered in its longer readings.

## [0.1.14] - 2026-10-15

### Added

- **Several browser tabs per agent.** `gitviber browser tab new <name> [url]` opens another tab for a terminal pane's agents, `tab list` shows each one with its state and page, and `tab close` closes it; `--tab <name>` sends a command to one, so agents sharing a pane never switch tabs under each other. A tab an agent uses keeps drawing at full speed out of sight; one left alone for ten minutes (or its `--idle` minutes) sleeps, and one unused for an hour closes, unless it's on show.
- **Agent tabs keep drawing while GitViber is hidden or minimized.** Settings → Browser → Agent tabs drawing at once (4 to 24, 12 unless you choose) sets how many; past it the one used longest ago sleeps, and when the Mac runs low on memory, agents' sleeping tabs give theirs back at once.
- **Each agent tab signs in on its own.** Every tab has its own cookies and storage, so two tabs can be two accounts of the app you're testing; `tab new --shared` uses your logins instead. `session save` keeps a tab's login (cookies, localStorage and sessionStorage) for the repository and its worktrees, and `tab new --session` or `session load` puts it into another tab. Saved sessions are readable by you alone, never printed, and Clear Browsing Data deletes them.
- **The page's requests, for the agent.** `gitviber browser network` lists an agent tab's fetches, XHRs, WebSockets and other loads, filtered by failure, type, text, method or status, and `network <id>` shows one in full: headers, bodies and WebSocket frames. The log stays in memory, and only agents' tabs keep one.
- **Agents act on a page as a person could.** Clicks, typing and selects wait for their element to show, be enabled and hold still, and name what covers it when something does; `fill`, `select` and the new `check` / `uncheck` read the value back. Each action ends with one line of what changed: elements added or removed, a dialog, the address, console errors and requests. `wait` takes `--url` and `--fn`, and says what still wasn't so when it times out.
- **Agents use real mouse and keyboard input.** Clicks, hovers, drags, scrolls and keys reach the page as a person's would, trusted and with CSS `:hover`, without moving your pointer or touching your keyboard: `dblclick`, `rightclick`, `drag`, `key down` / `key up`, `press --hold`, and `type` that your keyboard layout doesn't change. An agent's keys and clipboard never reach your terminal or your clipboard.
- **Take a tab from the agent.** Press or type in an agent's tab and it's yours: commands that would act on it stop and say so, those that only read it still run, and Give back to agent in its address bar, or `gitviber browser tab release`, hands it back. `tab list` shows each tab's owner.
- **Agents upload files.** `upload` clicks the page's file input or its own upload button and answers the chooser that opens with the files named, which must be there.
- **Popups open as tabs of their own.** `window.open` and `target=_blank` in an agent's tab open a tab of the same pane, named for its opener (`t1-popup1`), in the opener's cookies and keeping `window.opener`, so sign-in and payment windows that talk back to the page work. Only a popup closes itself with `window.close()`; one past the 12 tabs a pane may open is blocked, its opener staying where it was, and the agent is told why. Each reply ends with what happened to the pane's tabs meanwhile, one `→` line each.
- **Agents get the files a page downloads.** An agent's tab saves its downloads in a folder of its own, two of one name keeping both: `wait --download` waits for one and prints its path, size and type, `downloads` lists the tab's files, and each download is told once, to that wait or in the pane's next reply.
- **Agents read a page in parts.** An element keeps its ref across snapshots, and a ref whose element left fails as stale instead of reaching another one. `find` searches the page for a text or a pattern, `get` reads one element's text, HTML, value, attribute, styles or box, and `snapshot` takes one element's part, each ref's box, or writes it all to a file.
- **Agents work inside a page's frames.** `snapshot`, `find`, `get` and every action go on into a frame of the page's origin, whose elements take refs as any others; a frame of another origin is named with its origin, as one the agent can't read. `console` and `network` include the frames' lines and requests, each naming the frame it came from.
- **Screenshots at the page's own size.** One pixel per CSS pixel unless `--scale` says otherwise, 2000 px on the longest side at most, of the viewport, one element or a `--clip` of it, as PNG or JPEG; `--refs` draws each control's ref on the picture.
- **Page text is marked as the page's.** What a page wrote comes back between marks naming its origin, so an agent can tell it from your instructions. Tokens, keys and passwords in addresses and headers are hidden unless `--reveal`, and `fill --secret NAME` types a value from the environment that no later reply shows.
- **GitViber teaches Claude Code and Codex to use its browser.** With agent control on, Settings → Browser → Teach Claude Code and Codex writes a `gitviber-browser` skill for each agent that's installed: when to use GitViber's browser and when your own, how to work with it, and every command. It follows each update, goes when you turn it off, and a skill of your own by that name is never touched. Other agents get the same text to paste into `CLAUDE.md` or `AGENTS.md`.

### Changed

- **A dialog left open on an agent's page is named on every reply** until it's answered, and commands that need the page's scripts fail at once instead of waiting.
- **`console` shows the current page's lines,** with `--all` for every page it kept and `--level` for errors or warnings; `eval` gives `undefined`, `NaN`, `Infinity` and big integers as themselves.
- **`gitviber browser help` groups its commands,** and a terminal pane opens 12 browser tabs at most.

### Fixed

- **An agent reaches only its own pane's browser tabs.** Each terminal pane gets a key of its own, so an agent that claims another pane's number can't drive its tabs or sessions.
- **A browser tab its agent closed doesn't come back with `⇧⌘T`,** and one you reopen is yours, not the agent's.
- **A command on a tab that closed to save memory waits for its page to load again,** instead of finding it empty.
- **Agents' clicks and typing work on more pages:** fields with a maximum length or a date format of their own, web components' fields, SVG, links inside headings and elements drawn with `display: contents`.
- **A page that keeps crashing stops,** on its third crash in five minutes, with why, instead of reloading again and again; an agent's commands there say so, and `reload` or `open` tries again.

## [0.1.13] - 2026-10-09

### Added

- **Ask Agent from a guided review.** Each section, each risk and the whole change start a new Claude Code session in the worktree's terminal with that part of the review in its prompt box: write your question and it's sent with it, or Skip to ask it there. The session opens in the worktree where the change is checked out, so the agent can fix the files; the button's menu pastes into the agent already running instead, or copies it.
- **Find Risks** lists a change's concrete problems beside its guided review, most severe first: wrong logic, edge cases, races, security and data loss.
- **A guided review of what isn't committed yet,** from the ✦ in the Changes summary or the palette: staged, unstaged and new files, without touching the index.
- **Guided Review from a pull request's menu,** whatever is checked out; a push to the pull request marks the review outdated.
- **A browser in a tab.** `⇧⌘B` or the globe in the top bar opens a web page beside the code: an address bar that takes `localhost:3000` as typed, back, forward and reload, the Web Inspector on `⌥⌘I`, and its own cookies and storage, apart from the app's. On Linux a tab shows localhost pages only.
- **Open a dev server's port from the terminal.** A terminal pane's right-click menu lists the ports its programs listen on, and the address bar lists every port the worktree's terminals serve.
- **Device mode (`⇧⌘M`).** Eleven phones and tablets drawn around the page, notch, corners and bezel included, upright or turned, or Responsive at any size you drag it to; the page gets the device's width, pixel ratio and user agent.
- **Pick an element for the agent (`⇧⌘C`).** Click an element on the page, or ⇧-click a few first, and ask your question beside it: a new agent session starts in the worktree's terminal with the page's address and device, each element's selector, React components, styles and picture, and the question sent, or waiting in its prompt box with Skip. The page's errors can go along.
- **The page's console.** A badge counts the page's errors and warnings, failed requests included; the panel lists them, and Send Errors to Agent asks about them the same way.
- **A model to ask with.** Ask Agent's question box, in a review or a browser tab, picks the model Claude Code starts with; each remembers its last, and starts from Guided Review's.
- **Find in the page, zoom it, and show it light or dark.** `⌘F` with `⌘G` / `⇧⌘G`, `⌘=` / `⌘−` / `⌘0` from 50% to 300%, and a switch for the page's `prefers-color-scheme`; each tab keeps its zoom and scheme.
- **Agents can use the browser.** Turn it on in Settings → Browser, and each terminal pane's agent gets a tab of its own, opened in the background: `gitviber browser` opens pages, reads them as a tree it can act on, clicks, types, waits, takes screenshots, reads the console and shows the page as a device. `gitviber browser help` lists every command; Settings has a note to paste into `CLAUDE.md` or `AGENTS.md`.
- **Pages give their memory back.** A page out of sight closes after a while and comes back where it was, its picture standing in until it loads; Settings → Browser sets how many stay open and for how long, can reload a worktree's pages when its agent finishes, and clears the browsing data.
- **Numbered terminal panes.** Each pane of a split shows its number in its title bar, counted row by row from the top as they're drawn, the focused one's in the accent color. The number shows over the pane for a moment as the keys move to it.
- **A pager while one pane is zoomed.** With a split's pane filling the panel (`⇧⌘↵`), the terminal's toolbar shows which pane it is (‹ 2 / 3 ›) and a dot for each, so an agent working in another pane stays in sight. Click an arrow or a dot to show another pane, still zoomed.
- **A dot per pane on a split terminal's tab,** colored by the state of the agent in it, the focused pane's larger. The tab's tooltip lists each pane by number with what runs there.

### Changed

- **`⇧⌘←` / `⇧⌘→` page through a split's panes by number,** wrapping around from the last to the first. `⌥⌘` arrows, and `⇧⌘↑` / `⇧⌘↓`, still move to the pane on that side.
- **The Agents menu groups agents by terminal tab,** the tab with an agent that needs you first, and shows which pane of a split each one runs in (2 / 3) with the pane's name.
- **Explain Commit and Guided Review show for everyone,** not only with commit message suggestions turned on.
- **The Updates page checks for an update when it opens,** while automatic checks are on.
- **Esc in an empty explorer search goes back to the files,** after the first Esc clears it.

### Fixed

- **A merge tool that fails leaves no copies behind** in the temp folder.
- **Inline code on a see-through window** is a tint of the text instead of a white chip on light themes.

## [0.1.12] - 2026-10-08

### Fixed

- **Dragging a sidebar's edge follows the pointer.** After a sidebar was closed and reopened, a drag could pull it back to its old width mid-move, so it jumped left and right. In #118.

## [0.1.11] - 2026-10-08

### Added

- **Explain Commit and Guided Review.** Right-click a commit in History, or press ✦ in a branch review, and your own agent CLI writes a guide to the change: an overview, a diagram of the data and flow it touches when there is one, then sections in reading order, each with its category (UI, API, security, tests…), its importance and a one-line check, beside its diffs. Mark sections and files reviewed as you go; notes from the agent sit on the files and lines they're about. Big changes work too: every changed file reaches the agent. In #117.
- **A Guided Review page in Settings,** to run reviews with their own agent, model and effort, and in your language. Commit messages and pull requests stay in English.
- **Reasoning effort for suggestions.** Commit messages, pull request descriptions and guided reviews take an effort level (medium by default) next to the model.
- **Settings in a window of its own.** Open it from the Settings dialog, park it beside the app and every change applies live.
- **Window opacity and Background blur,** in Settings → Appearance: the whole window turns see-through over the desktop, sharp or blurred, while text, dialogs and the terminal stay solid. Each theme stops where its text stays readable.
- **CI in the commit header.** A badge sums up a commit's checks, and a click lists each one: what a running check waits on and since when, and why a failed one failed.
- **Click an author or label in a row to filter by it,** in History, pull requests and issues. The row's menu does the same from the keyboard.
- **Agent dots in color.** A working agent pulses orange, one that finished while you were away is blue, one asking a question is red, on terminal tabs, panes, the agents list and the worktree picker.
- **`gitviber .` in the built-in terminal** works with nothing installed (macOS).
- **Ahead and behind in the branch picker,** plus "local only" and "upstream gone" for each local branch.
- **Keys for Git:** Focus Commit Message (⌃⌘C), Fetch (⌃⇧⌘T), Pull (⌃⇧⌘P) and Push (⌃⌘P).
- **Equalize terminal panes** by double-clicking a divider, or from the command palette.
- **Drop a folder on the window** to open it as a project, or a file from a repository to open it there.
- **The window keeps its size and place,** and its title names the repository and branch.

### Changed

- **Quitting asks first while an agent is working or a command is running,** naming what would stop. A second ⌘Q quits; a switch in Settings → Terminal turns the question off.
- **Suggestions from Claude Code start faster:** they skip MCP servers, skills and the saved session, run Sonnet by default, and get only read-only tools.
- **The sidebar's tabs keep their place.** Switching between Changes, History, pull requests and issues keeps each one's filters, loaded pages, open commit and scroll.
- **Relative times stay current,** and show the full date on hover; long titles show in full on hover.
- **Find the Bad Commit asks before it checks out commits,** and the bisect buttons say what each one means.
- **Projects whose folder is gone sink to the bottom** of the project list.

### Fixed

- **The sidebars no longer shrink by themselves.** They and the terminal keep their width in pixels through window resizes, display changes and restarts; double-clicking a sidebar's edge fits it to its header, and a narrow sidebar scrolls only its tab row. In #118.
- **The ⌘ shortcuts overlay** no longer stays up after the Mission Control gesture, and opens again afterwards.
- **A drag cut short by Mission Control or ⌘Tab** ends at the next mouse move instead of dropping on the next click.
- **Squash and Reword keep your message** when a warning is cancelled or the rewrite fails.
- **Renaming a stash while another is being stashed** can no longer drop the other one.
- **Move main back run twice at once** can no longer undo itself.
- **An agent that left a background shell running** shows as finished, not working, and its finish is notified.
- **Inline code in documents and descriptions** is visible on light themes.

## [0.1.10] - 2026-10-03

### Changed

- **Updates download through a faster route first.** GitViber asks a small mirror for the update and falls back to GitHub if the mirror doesn't answer. GitHub's download server can be very slow for some connections (an update that took minutes, or far longer, to download); the mirror fetches the file from GitHub itself and hands it to you at your connection's speed. Every download is still checked against GitViber's signing key, so the mirror can't serve anything unsigned.

## [0.1.9] - 2026-10-03

### Added

- **A Compare screen.** Pick a base and a compare point (branches, remote branches, tags or a commit id) and see what's ahead and behind, the files that differ (three-dot, or direct) and a **Merge into** button that says first whether the merge would conflict. Open it from the branch picker, History or the command palette. In #115.
- **Open All for a commit.** An expanded commit in History has an **Open All** button that shows every file of the commit in one scroll, like Changes does. In #112.
- **Filters on the Pull requests and Issues tabs.** Chips for created by me, assigned to me, mentions me, review requested and draft or ready, plus labels, kept per repository. In #114.
- **Compare a commit with the working tree or another commit,** from its right-click menu, or with two commits picked. Two files in the Explorer can be compared too.
- **Restore a file from a past commit, or revert its change,** including only the lines you select, with Undo.
- **Copy as Patch and Apply Patch from Clipboard.** Copy a file, selected lines, a commit or a stash as a patch, and apply one from the clipboard after a preview of what it changes.
- **Split a commit, fix staged changes up into an older commit, and cherry-pick several commits** from History. A rewrite can also move the branches stacked on it along.
- **Changes as a folder tree.** Switch Changes between a list and a tree, stage, unstage, discard or stash a whole folder, and sort by what changed most recently.
- **Stash chosen lines, take one file out of a stash, and rename a stash.** Stashing lines never touches what you've staged.
- **Edit the new side of an unstaged diff** and save it with ⌘S.
- **How long each command took.** Hover a command's dot in the terminal for its duration and exit code. A switch in Settings → Notifications (off by default) notifies you when a long command finishes while you're elsewhere, naming only the program.
- **Commit and pull request links in the terminal,** and a keyboard hint mode (⌃⇧Space) that labels every link on screen so you can open or copy one without the mouse.
- **A worktree is named by its branch and its folder,** so a folder whose name no longer matches its branch is obvious.
- **Move main back.** When a linked worktree holds the default branch while the main folder is on another, one confirmed step puts `main` back in the main folder, with Undo.

### Changed

- **Picking a branch another worktree holds** says what Enter will do, and offers to open that worktree or check the branch out detached. After the jump a notice names the folder and offers a way back.
- **Creating a worktree for the default branch** warns once, and offers a new branch instead.
- **Inside a linked worktree,** the project's row in the project list opens the project's main folder.
- **The top bar's Back to the main worktree arrow is gone.** It landed on whatever branch the main folder held.
- **Interface text uses macOS's own font smoothing,** so light text on dark themes is no thinner than in native apps.
- **Clean up's notice says Undo brings back the branches,** not the worktree folders.

### Fixed

- **A Keychain dialog kept appearing on the Pull requests and Issues tabs** when `gh` wasn't signed in, even for repositories cloned over SSH. Those tabs now show a sign-in screen with how to sign in, and only the button you press looks in git's stored logins. In #113.
- **Notification permission:** turning the switch off never asks macOS for anything, a missing permission is explained under the setting without a click, and Send Test always says what happened.
- **Merge messages and Undo labels** name the branch, not `refs/heads/…`, and a branch and a tag of one name no longer swap.
- **A conflict's merge base** shows again when git's default style joins two nearby conflicts.
- **Staging one line of several adjacent changes** no longer shuffles the lines around it.
- **Renaming the top stash** works, and a stash pushed meanwhile is never lost.
- **A merge that brings nothing in** says "Nothing to merge" instead of announcing a squash that made no commit.

## [0.1.8] - 2026-10-02

### Added

- **Mermaid diagrams, math and alerts in markdown.** A ```` ```mermaid ```` block draws its diagram
  (with the app's light or dark theme, and the error plus its source if it can't), `$x^2$` and
  `$$…$$` render as math, and GitHub's `> [!NOTE]` alerts and a file's YAML properties show as they
  do on GitHub. In #111.
- **Your Obsidian vault in the Explorer.** A collapsible Obsidian section at the bottom lists the
  vaults Obsidian knows about. Notes open rendered with wikilinks, embeds, callouts, highlights, tags
  and properties, and can be edited and saved; `.canvas` boards, `.base` files, images, audio, video
  and PDFs open too. Settings → Obsidian turns it off. In #111.
- **Squash, fix up, drop and reorder several commits.** Pick commits in History with ⌘- or
  ⇧-click (or ⇧↑/⇧↓), then squash them into one, fix them up into the oldest or drop them, or drag
  them between commits to move them and onto one to squash them. Anything that rewrites pushed commits
  asks first, and ⌘Z undoes it. In #70.
- **Open in opens the project.** The button at the right of the status bar (⇧⌘O) opens the worktree
  in your editor or terminal, at the file and line you're looking at where the editor can, and each
  app shows its own icon. In #51.
- **Notifications have their own page.** Settings → Notifications has a switch per kind (an agent
  finishes, an agent asks for you, a terminal rings, a push or pull ends), shows whether macOS allows
  them, opens System Settings when it doesn't, and sends a test. Clicking a notification brings you to
  the terminal it was about.
- **A translucent window on macOS.** Settings → Appearance → Translucency lets the desktop show
  through the title bar, the side panels and the status bar; code, diffs and the terminal stay solid.
  In #27.
- **Clean up merged worktrees together.** The worktree picker lists the ones whose branch or pull
  request is merged and that hold nothing of yours, shows the ignored files removing them would
  delete, and removes them and their branches in one step, with Undo.
- **All your agents in one menu.** The Agents menu in the top bar lists every agent in your
  terminals, the ones waiting for you first, and the Dock icon counts them.
- **A color per worktree.** Each worktree gets one, which you can change from its row's menu; it
  shows on the top bar, the picker and the terminal tabs.
- **Resume an older conversation.** Resume a conversation in a worktree's menu lists its past Claude
  Code conversations and continues the one you pick.
- **A GitHub account per repository.** With more than one account in `gh`, Settings → Git picks the
  one a repository's pull requests and issues use.
- **Pinned and recent branches.** The branch picker keeps pinned branches at the top, with the ones
  you checked out last under them.
- **Each conflict's merge base, and a way to hand it on.** A conflict block shows what both sides
  started from, and Ask agent to resolve pastes the files into the agent's terminal. A conflict
  or a diff also opens in the merge or diff tool your git config names.

### Changed

- **The worktree picker shows when a worktree was last worked in,** not when its branch last
  committed.
- **Text sent to a worktree's terminal** goes to the pane an agent is running in, when there is one.

### Fixed

- **Hiding and showing the terminal (⌘J) garbled a running program's screen.** Claude Code was left
  with stray digits and missing letters because the terminal was measured while the panel was still
  laying out; it is now sized once the layout settles.
- **Resolving a conflict in a file without a final newline** no longer adds one.

## [0.1.7] - 2026-10-02

### Added

- **Open every change in one scroll:** Open All on Changes, Staged or a branch review shows each
  file's diff one under the other, live as the agent writes. J/K step through the files, V marks
  the top one viewed, and a click on a fold opens 20 more lines. In #112.
- **Review notes on diff lines.** Select lines in any diff and press C (or right-click → Add
  Review Note) to leave a note. Review Notes in Changes lists them, copies them as a prompt with
  `path:line` and the code, or pastes them into the worktree's terminal without pressing Enter.
  A note turns outdated when the agent rewrites its lines. In #69.
- **Agents resume after a restart.** Quit with Claude Code, Gemini CLI or opencode running, and
  the restored terminal says so and types the command that resumes the conversation at the
  prompt. Settings → Terminal can run it instead, or turn it off.
- **A ring while an agent works, and a note when it's done.** A tab, a split pane and a worktree
  show a ring while Claude Code works there, and a dot with a desktop notification (if turned
  on) once it finishes or asks for you, with no setup in Claude Code.
- **Commit hooks show their output in the top bar and can be cancelled.** A failed hook offers
  committing without hooks.
- **A file over GitHub's 100 MB limit** is caught before the commit, with .gitignore or LFS
  suggested.
- **Fixes one click away:** Remove lock for an index.lock a killed git left behind, Trust this
  folder for a repository git refuses over its owner, and a plain explanation when GitHub refuses
  a push over a secret, with its page and Undo last commit.
- **Interface font weight** in Settings → Appearance.
- **A screen reader mode for the terminal** in Settings → Terminal.

### Changed

- **S stages the open file and moves to the next one,** so S, S, S works down Changes and the
  arrow keys keep working. Unstaging and discarding move on the same way.
- **Interface text is medium weight,** and text on the blue accent (Commit, Push, highlighted
  rows) is dark in the Dark and Dim themes, so both read more easily.
- **The explorer's filter finds ignored files** such as .env, and shows an ignored folder like
  node_modules as one row.
- **A new worktree starts from the current branch,** can check out a branch that already exists,
  and tracks a branch that's only on a remote.
- **The branch picker marks branches checked out in another worktree,** and switching says which
  folder switched. Undo and redo name the branch they switch to, and ask first when that would
  carry uncommitted changes along.
- **Two open files of one name show their folders** in their tabs, and every tab shows its path
  on hover.
- **Toasts stay 5 s, or 10 s with a button,** and Reduce Motion is followed by menus, dialogs,
  tooltips and toasts.

### Fixed

- **The window follows git again after a burst of changes.** A build or a `cargo clean` could
  stop it from showing branch switches, commits and file changes until a restart. Coming back
  to the window now rereads the repository, a hung git read gives up after a minute, and a
  worktree deleted from outside opens its project instead.
- **Copying from the terminal keeps working while Claude Code is running.** ⌥-drag selects past
  a program that reads the mouse, the selection stays when the pointer moves, and ⌘C copies it.
  A program that crashed no longer leaves the mouse captured at the prompt.
- **A program that floods its terminal no longer stalls every pane,** and an agent keeps running
  while the window is hidden.
- **A PR created or merged with gh in the terminal** shows up in the list and on the worktree
  badges.
- **A history search over all branches** picks up commits made in other worktrees and fetched
  ones.
- **Git calls no longer wait forever** when two programs start at the same moment.
- **VoiceOver reads the app:** icon buttons have names, the file tree, Changes and the pickers
  read as lists and trees, settings fields read their labels, and progress reads as progress.
  Keyboard focus stays in the list after staging, and faded text and control edges have enough
  contrast.

## [0.1.6] - 2026-09-28

### Added

- **A pull request's commits, by day,** in a Commits section on its page, with CI, a copyable SHA
  and the full message. Pick one, or ⇧-click for a run, to narrow Files changed to what they
  changed; ↑/↓ and ←/→ step through them. Commits pushed since you last looked are marked New.
  In #33.
- **The terminal has its own font, size, line height, cursor and scrollback** in Settings →
  Terminal, with a live sample. With the terminal focused, ⌘= ⌘− ⌘0 size its font, and so do a
  pinch or Ctrl+scroll over it.
- **Split terminal panes have a title bar** with the program's title (else its folder), the
  needs-you dot and their own split and close buttons, and the divider between panes is easier
  to see.
- **⌘R names the focused pane of a split,** and so does a double-click on its title bar. The name
  is kept with the session.

### Changed

- **Reload Window moves to ⇧⌘R,** so ⌘R pressed by habit in a terminal no longer ends the
  programs running there.
- **A branch checked out in another worktree stays in the branch list,** marked with that
  worktree's name, and picking it opens that worktree. From a linked worktree, main no longer
  disappears from the list.
- **Settings are grouped under General, Workspace and Git,** with their fields in titled cards,
  and keyboard shortcuts sit under category tabs.
- **New installs start with a 13.5 editor font and unchanged lines collapsed** in diffs. The
  terminal's font starts at 13, or at your editor's size if you had made that larger.

### Fixed

- **A trackpad swipe in a program that reads the wheel,** such as Claude Code's fullscreen view,
  vim or htop, scrolls a row for every row swiped on macOS, where a long swipe used to get
  nowhere. In #97.
- **The Linux AppImage starts when another user runs it,** as under firejail, instead of failing
  with "Permission denied".

## [0.1.5] - 2026-09-28

### Changed

- **Closed sections in Changes stay closed** across tab switches and restarts, and move below the
  open ones, just above the commit box, as the panes in Pull Requests and Issues do.

### Fixed

- **Splitting a terminal or closing one of two panes no longer breaks the window,** which 0.1.4
  did as the new zoom button appeared or went away.

## [0.1.4] - 2026-09-27

### Changed

- **⇧⌘↵ zooms the focused pane inside the terminal panel,** keeping the code view and side panels
  in sight, with a button beside Maximize while a tab has more than one pane. ⌘↵ still covers the
  workspace, and the two combine.

## [0.1.3] - 2026-09-27

### Added

- **Split the terminal down as well as right** with ⇧⌘D or the new button beside Split right, to
  build a grid of panes. Drag the dividers to size them; the layout comes back with the session.
- **Move between terminal panes by side** with ⌥⌘ or ⇧⌘ and an arrow. The panes
  other than the focused one dim; Settings → Terminal sets how much, or turns it off.
- **Maximize the terminal** over the whole workspace with ⌘↵ or the toolbar button, or zoom the
  focused pane alone with ⇧⌘↵. The same key or the button brings the workspace back,
  and so do hiding the terminal and opening a file.

### Changed

- **Terminal rows take the font's own height:** a short pane fits a sixth more rows, so Claude
  Code keeps its usage lines and its header.
- **⌥⌘← and ⌥⌘→** focus the pane on that side rather than the previous or next one, which in a
  single row is the same pane. Previous and Next Terminal Pane stay in the palette.

### Fixed

- **⌘1–⌘9 reach every terminal tab** while Claude Code or another program sits idle in the
  terminal; a tab opened since the workspace last redrew was out of reach.
- **A terminal pane you left no longer shows a typing cursor** after switching tabs, splitting
  or zooming, and programs like Claude Code hear that focus left.
- **Closing a dialog puts focus back where it was:** after ⌘, from the terminal you can type
  straight away, and Esc in the palette returns to the file or list you were in.

## [0.1.2] - 2026-09-27

### Added

- **Each worktree's pull request and checks** in the worktree picker and the top bar; the PR's
  number opens it in the app. In #101.
- **Start work on an issue in its own worktree** from the issue view's Start in a worktree…: the
  branch is named after the issue, `{issue}` in the Run command is its number, and a pull
  request from that branch gets `Closes #N` in its body. In #100.
- **Run a command in a new worktree's terminal**, such as `claude`, from New worktree. It's typed
  at the shell's first prompt and remembered for the repository. In #99.
- **`.worktreeinclude`:** a new worktree gets copies of the ignored files it lists, and New
  worktree says how many. In #95.
- **A terminal that needs you** gets a dot on its tab when it rings or a program like Claude Code
  or Codex sends a notification, as do its worktree in the picker and the hidden terminal's top
  bar button. With Notify in the background on (Settings → Git), the OS shows it too. In #90.
- **Shell integration** for zsh and bash 4.4+, with your dotfiles untouched (fish 4 marks its
  own): a dot beside each command, red when it failed, ⌘↑ / ⌘↓ to jump between them, and the
  last one's output to copy or select from a pane's new right-click menu. Settings → Terminal
  turns it off. In #105.
- **A terminal in another project** or any folder, from the menu beside the terminal's +, a
  project's row in the project switcher, or New Terminal in Project… in the palette. Its tab
  shows that project's branch. In #110.
- **Terminal path links** say what ⌘-click does on hover, select the opened file in the explorer,
  open the explorer on a folder, and reach ignored files and shortened `…/a/b.ts` paths. In #109.
- **See why a check failed:** Show failure reads its output, its annotations (each `path:line`
  opens in the code view) and a GitHub Actions job's log tail, and Copy for agent puts it all in
  one block for the terminal. In #102.
- **Pull request titles and descriptions from your agent CLI:** New pull request gets the commit
  box's ✦ button, which reads the branch's commits, its diff and the repository's pull request
  template. In #98.
- **Squash- and rebase-merged branches** whose upstream was deleted count as merged when their
  changes are in the default branch, so Clean up takes them too, checking each again before it
  deletes. In #96.
- **Links to GitHub:** Copy GitHub Link and Open on GitHub, for a file or its selected lines, in
  the code view's and the explorer's right-click menus and the palette. A link points at the
  newest commit origin has, so it keeps showing the same code. In #103.
- **`gitviber src/app.ts:42`** (or `:42:7`) opens the file's repository with the file at that
  line and column, and a file without a line opens in the code view. In #107.
- **Swipe and Onion skin** for a changed image or SVG, beside 2-up. In #108.
- **Hyperlinks that programs print** (OSC 8) open with ⌘-click like detected links and show
  their target on hover; a file link opens only inside the repository. In #93.
- **Programs copy to the clipboard** with OSC 52, as tmux and neovim do, from the terminal pane
  in use only; they can't read it. In #106.
- **Shift+Enter** reaches Claude Code, Codex, neovim and fish 4 as its own key, through the kitty
  keyboard protocol they turn on. In #89.
- **macOS: Option as Meta** in Settings → Terminal, Left ⌥ or Both ⌥, so the shell and agents get
  ⌥ keys like readline's ⌥B and ⌥F. It's off by default. In #91.
- **Rename terminal tabs** with a double-click or the tab's new right-click menu, which also
  splits, clears, and kills the terminal or the others. In #104.
- **⌘Home, ⌘End, ⌘PgUp and ⌘PgDn** scroll the terminal's history.
- **Reveal in Explorer View** from a file tab's right-click menu or the palette.
- **`#123` and `@mentions` in a commit message** link to GitHub.

### Changed

- **Scrolling a terminal while agents print** no longer stalls every 2 s: the session save stores
  a busy pane when it goes quiet or every 30 s, one pane at a time. Part of #97.
- **A split or restored terminal** starts in the folder its shell moved to, not where it opened,
  and relative paths link from there, following a `cd`. In #94.
- **The terminal asks first** before closing a tab or pane, or killing the others, while a
  command runs there, and before pasting several lines into a program that would run each one.
- **While the terminal has focus,** ⌘1–⌘9 and next / previous tab switch its tabs, ⌥← / ⌥→ move
  them, and ⌘A selects its text.
- **Resizing a terminal with a long history** rewraps it once the drag settles.
- **Removing a worktree** says how many terminals run in it.
- **The explorer sorts numbers by value,** `file2` before `file10`, and New File and New Folder
  take a path like `src/a.ts`, making its folders.
- **Updates are checked for** as the app opens, rather than 10 s later.

### Fixed

- **Editing a file** now behaves as in VS Code: brackets and quotes close and Enter indents, ⌘/
  comments lines out instead of opening the shortcut overlay, the matching bracket lights up
  (⇧⌘\ jumps to it), the cursor's line is highlighted, and ⌥Z wraps instead of typing Ω.
- **Quitting** with ⌘Q, the close button or an update's relaunch now saves the terminals' output
  and unsaved edits first; the app could end before they were saved.
- **Emoji and other wide characters** take two cells in the terminal, so programs draw in line and
  the cursor no longer lands a cell off. In #92.
- **A paste into a busy program** froze the window and the other terminal panes.
- **⌘K** cut half the screen out from under a running program such as Claude Code or vim; it now
  leaves it alone.
- **Esc on a confirmation** reached the terminal behind it instead of cancelling.
- **A terminal whose folder is gone** starts in the nearest folder left and says so, and a shell
  that exits at once leaves its pane up with its exit code or signal.
- **A terminal pane closing** pulled focus from wherever you were typing; closed from the panel's
  button, focus now moves on to the next terminal.
- **Diffs that change no text** say what changed: the final newline, the file mode, an empty new
  or deleted file, or a pure rename or copy. A symlink diffs as the path it points to.
- **Next change** got stuck when the last changes shared one screen.
- **UTF-16 files** with a byte order mark show as text, read-only, instead of binary, and saving
  over a file that turned UTF-16 or non-UTF-8 on disk asks first.
- **Unstaging renames and copies:** a rename's old path is unstaged too, a copy's source keeps
  its staged edits, and lines of a renamed file unstage against its old path.
- **Stage, unstage and discard** failed on a very large number of files at once.
- **Mark resolved** asks first when a file still has conflict markers or can't be checked.
- **The commit box** starts from the message a squash merge or `cherry-pick -n` prepared, and a
  multi-line paste into Summary fills the description too.
- **Submodules:** one with changes inside says so and Discard leaves it out, Discard brings back a
  deleted one, and removing a worktree with submodules asks to force instead of failing.
- **A branch deleted on the remote** says so and offers Publish instead of a failing Pull.
- **A checked-out fork pull request** pulls from the fork and no longer offers Publish or New pull
  request.
- **During a rebase** the top bar names the branch being rebased, not detached HEAD.
- **Branch names:** the dialogs show what git will make of a typed name and block one that's taken
  (on macOS, one differing only in case too); they, Set upstream and Lock stay open when git
  refuses.
- **Merge and rebase from the branch picker** offer Retry with autostash when changes are in the
  way.
- **Merging a pull request** uses a method the repository allows, and the menu lists only those.
- **A refused force push** explains why and offers a pull.
- **A 403 from SAML single sign-on** says where to authorize the token.
- **A new origin URL** updates the GitHub account and lists without a reload, and a failed remote
  read no longer empties the GitHub views.

## [0.1.1] - 2026-09-26

### Added

- **Edit and save files** in the file view: type into a file opened from the explorer and save
  it with ⌘S. An unsaved file shows a dot on its tab and asks before closing, edits come back
  after a quit or reload, and a save asks before overwriting a file that changed on disk.
- **Paste images and files into the terminal.** ⌘V pastes a copied image (saved as a PNG) or
  copied Finder files as their paths, and files dropped on a terminal pane paste their paths
  too, so Claude Code, Codex and Gemini attach them.
- **Copy File and Copy Image** in the explorer's and Changes' right-click menus, and on either
  side of an image diff. A copy pastes as a path into a terminal, as a file into Finder or
  Slack, and as a picture into an image app.
- **Select several entries in the explorer** with ⌘-click, ⇧-click or ⇧-arrows, then copy,
  discard or delete them together.
- **Color themes for the whole app:** Nord, Catppuccin Mocha and Latte, Tokyo Night, Rosé Pine
  and Rosé Pine Dawn, and Solarized Dark and Light color the sidebar, panels, diffs and
  terminal. In Settings → Appearance, Theme is System, Light or Dark, with a dark and a light
  theme to pick; each brings its own code colors. In #9.
- **A code font weight:** Light, Regular, Medium (the new default) or Semibold, for the code
  view, diffs and the terminal.
- **Interface fonts:** Helvetica Neue and Avenir Next join the choices on macOS. In #9.
- **Open a repository from outside the app:** run `gitviber .` in a terminal, drop a folder on
  the Dock icon or use Finder's Open With. Install the command from GitViber → Install
  'gitviber' Command; Homebrew installs it for you. In #49.
- **Pull request counts** on the PRs tab's Open and All filters, as Issues has.
- **A Liquid Glass app icon** on macOS 26, with its dark and tinted versions.
- **VS Code's editing keys** in the code view: word, line and multi-cursor commands such as
  ⌥⌫, ⌥↑, ⌘D and ⌘L.

### Changed

- **New installs start on VS Code Dark+** for code colors.
- **Issue and pull request counts** show as badges, like the Changes tab's, and beside a fork's
  pane titles instead of after a long repository name.
- **The terminal lifts very dim colors** until they read, as VS Code's terminal does.
- **The shortcut overlay** leaves out commands that can't run from where the focus is.

### Fixed

- **Files dropped on the terminal** reached no pane on a Retina screen, or the wrong one when
  the interface was zoomed.
- **The code view's cursor** drifted up to two characters by a line's end when the code font
  loaded late.
- **The terminal button's tooltip** showed ⌃` instead of the shortcut set in Settings.
- **Issue counts** were hidden at the panel's default width.
- **Linux: the menu bar took keys** from the terminal and text fields: Ctrl+R reloaded the
  window, a letter binding fired while typing, and F10 opened the menu. In #23.
- **Linux: terminal copy and paste** now use Ctrl+Shift+C and Ctrl+Shift+V, pasting files and
  images too, and a middle-click pastes the selection. In #23.
- **Linux: the terminal** keeps the desktop session's environment, so `xdg-open`, browser
  logins and clipboard tools work in it, and finds the login shell without `$SHELL`. In #23.
- **Linux: Ctrl-click** selects several rows, Trash follows the freedesktop specification on
  other drives, and Show in Folder and links work from the AppImage. In #23.

## [0.1.0] - 2026-09-26

The first public release. Signed and notarized for macOS (universal: Apple Silicon and Intel),
with `.deb`, `.rpm` and AppImage builds for Linux.

### Worktrees

- Switch worktrees from the top bar, each with its change count, and keep its own terminals.
- Start one from any branch or commit, in the folder you choose, or check a pull request out
  into its own worktree.
- Rename (folder included), move, lock, reveal, remove and prune from the picker, which also
  shows changes, commits ahead and whether the branch is merged.

### Changes and diffs

- Whole-file diffs that refresh as files are saved, unified or split, with word-level
  highlights, collapsed unchanged lines, word wrap and an option to ignore whitespace.
- `J` / `K` walk the changed files and `V` marks one viewed until it changes again.
- Stage, unstage and discard files, a single change or the selected lines, from the list, the
  diff or the keyboard. Discarded versions go to the Trash and can be brought back.
- Review a branch against its base, uncommitted work included.
- Commit with co-authors, sign-off, a template, skipped hooks or amend; the draft survives
  switching tabs. Commit & Push and Sync in one step.
- Commit messages written by your own `claude -p` or `codex exec`, with a model per CLI.
- Resolve conflicts block by block, then continue, skip or abort.
- SVG files and their diffs preview as images.

### History and branches

- A colored lane graph of branches and merges, for one branch, all of them, or a comparison.
- Search commits by message, author, path, content or SHA; file history and blame.
- Undo, revert, reset, cherry-pick (onto another worktree's branch too), tag and check out from a
  commit's menu; anything that rewrites pushed commits asks first. Reword, squash, fix up, move
  or drop a commit, open the reflog, or bisect from there.
- Undo and redo the app's own git actions with `⌘Z`.
- Merge, rebase and pull (fast-forward, merge or rebase, with autostash); create, rename,
  delete and clean up merged branches; set the upstream; stashes; annotated tags.
- Fetch in the background; fetch, pull and push show progress and can be cancelled.
- Common git failures are explained, with the fix one click away.

### Code

- A file explorer with change bars, rename, create, delete and reveal.
- Quick open (`⌘P`), find in files, and Go to Definition / References across the repository.
- `⌘`-click imports, paths, `path:line` and URLs in the code view and the terminal.
- Open the worktree or a file in an installed editor or terminal.

### Terminal

- A real terminal under the diff (`⌘J`) with tabs and splits, running your login shell.

### GitHub

- Pull requests: list, read, review with line comments and replies, create, merge, close,
  reopen and check out, with CI check status. Forks push to origin and open PRs upstream.
- Issues: list, filter by label, read, open, edit, comment, close and reopen.
- Signs in with the login you already have (`gh`, or git's stored credential); nothing is saved.

### App

- Light, dark and dimmed themes, eight syntax themes, your own interface and code fonts, and
  interface scale.
- A command palette (`⇧⌘P`), a native menu bar, and every shortcut rebindable; hold `⌘` to see
  them all.
- First-run checks for a missing or old git and a missing identity; clone or initialize a
  repository from the welcome screen.
- Help → Show Logs and Copy Diagnostics for bug reports. No telemetry.

[Unreleased]: https://github.com/emircan-sahin/gitviber/compare/v0.1.41...HEAD
[0.1.41]: https://github.com/emircan-sahin/gitviber/compare/v0.1.40...v0.1.41
[0.1.40]: https://github.com/emircan-sahin/gitviber/compare/v0.1.39...v0.1.40
[0.1.39]: https://github.com/emircan-sahin/gitviber/compare/v0.1.38...v0.1.39
[0.1.38]: https://github.com/emircan-sahin/gitviber/compare/v0.1.37...v0.1.38
[0.1.37]: https://github.com/emircan-sahin/gitviber/compare/v0.1.36...v0.1.37
[0.1.36]: https://github.com/emircan-sahin/gitviber/compare/v0.1.35...v0.1.36
[0.1.35]: https://github.com/emircan-sahin/gitviber/compare/v0.1.34...v0.1.35
[0.1.34]: https://github.com/emircan-sahin/gitviber/compare/v0.1.33...v0.1.34
[0.1.33]: https://github.com/emircan-sahin/gitviber/compare/v0.1.32...v0.1.33
[0.1.32]: https://github.com/emircan-sahin/gitviber/compare/v0.1.31...v0.1.32
[0.1.31]: https://github.com/emircan-sahin/gitviber/compare/v0.1.30...v0.1.31
[0.1.30]: https://github.com/emircan-sahin/gitviber/compare/v0.1.29...v0.1.30
[0.1.29]: https://github.com/emircan-sahin/gitviber/compare/v0.1.28...v0.1.29
[0.1.28]: https://github.com/emircan-sahin/gitviber/compare/v0.1.27...v0.1.28
[0.1.27]: https://github.com/emircan-sahin/gitviber/compare/v0.1.26...v0.1.27
[0.1.26]: https://github.com/emircan-sahin/gitviber/compare/v0.1.25...v0.1.26
[0.1.25]: https://github.com/emircan-sahin/gitviber/compare/v0.1.24...v0.1.25
[0.1.24]: https://github.com/emircan-sahin/gitviber/compare/v0.1.23...v0.1.24
[0.1.23]: https://github.com/emircan-sahin/gitviber/compare/v0.1.22...v0.1.23
[0.1.22]: https://github.com/emircan-sahin/gitviber/compare/v0.1.21...v0.1.22
[0.1.21]: https://github.com/emircan-sahin/gitviber/compare/v0.1.20...v0.1.21
[0.1.20]: https://github.com/emircan-sahin/gitviber/compare/v0.1.19...v0.1.20
[0.1.19]: https://github.com/emircan-sahin/gitviber/compare/v0.1.18...v0.1.19
[0.1.18]: https://github.com/emircan-sahin/gitviber/compare/v0.1.17...v0.1.18
[0.1.17]: https://github.com/emircan-sahin/gitviber/compare/v0.1.16...v0.1.17
[0.1.16]: https://github.com/emircan-sahin/gitviber/compare/v0.1.15...v0.1.16
[0.1.15]: https://github.com/emircan-sahin/gitviber/compare/v0.1.14...v0.1.15
[0.1.14]: https://github.com/emircan-sahin/gitviber/compare/v0.1.13...v0.1.14
[0.1.13]: https://github.com/emircan-sahin/gitviber/compare/v0.1.12...v0.1.13
[0.1.12]: https://github.com/emircan-sahin/gitviber/compare/v0.1.11...v0.1.12
[0.1.11]: https://github.com/emircan-sahin/gitviber/compare/v0.1.10...v0.1.11
[0.1.10]: https://github.com/emircan-sahin/gitviber/compare/v0.1.9...v0.1.10
[0.1.9]: https://github.com/emircan-sahin/gitviber/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/emircan-sahin/gitviber/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/emircan-sahin/gitviber/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/emircan-sahin/gitviber/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/emircan-sahin/gitviber/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/emircan-sahin/gitviber/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/emircan-sahin/gitviber/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/emircan-sahin/gitviber/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/emircan-sahin/gitviber/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/emircan-sahin/gitviber/releases/tag/v0.1.0
