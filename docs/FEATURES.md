# Features

Back to the [README](../README.md).

This is the full reference: every feature, with the details the
README leaves out. Keys are for macOS; [the shortcut list](SHORTCUTS.md) has the Linux ones.

- [Worktrees and agents](#worktrees-and-agents)
- [Guided review](#guided-review)
- [Diffs and review](#diffs-and-review)
- [The terminal](#the-terminal)
- [The browser](#the-browser)
- [Code and notes](#code-and-notes)
- [Commit messages from your agent](#commit-messages-from-your-agent)
- [Git](#git)
- [Looks and settings](#looks-and-settings)
- [Size, memory and speed](#size-memory-and-speed)

---

## Worktrees and agents

Give every agent its own worktree and switch between them from the top bar.

### Starting and managing worktrees

- **Switcher.** Each worktree shows its change count, its pull request and how its checks are doing.
  The top bar names a worktree by its branch and its folder, so a folder that no longer says what it
  holds shows.
- **Start from anywhere.** From any branch or commit, in the folder you choose, or from an issue. Or
  check a pull request out into its own worktree without touching yours. Settings can put new
  worktrees under a folder of your own.
- **Setup.** A new worktree can run a command such as `claude` in its terminal right away, and gets
  copies of the ignored files `.worktreeinclude` lists, like your `.env`. The submodules you have set
  up come along, copied from your clone rather than downloaded again.
- **Organize.** Rename one along with its folder (typing you never saved and the commit message you were writing move too), give it a color its chip and picker row wear,
  lock it, and remove or prune it when the work is merged. Deleting one names what goes with it,
  typing you never saved included, and
  keeps commits that are on no branch.
- **Clean up.** One action removes every merged worktree with nothing uncommitted, branches too,
  after showing the ignored files that go with them, like `node_modules`. A locked one, one with a
  terminal running, or one with typing you never saved stays, and the toast after it offers Undo.
  Merging a pull request in the app offers to remove its worktree.
- **One branch, one worktree.** Git keeps a branch in one worktree, so picking one that another holds
  says where it is: Enter opens that worktree (with a way back), and the row's menu checks the commit
  out here detached, or starts a new branch from it. When a linked worktree holds the default branch
  and the main folder is on another, the worktree picker offers to move it back.
- **Detached commits.** Leaving a detached HEAD whose commits no branch holds asks first, and offers
  to create a branch for them.
- **Git LFS.** Switching branches, checking out a commit or creating a worktree downloads its LFS
  files first, with progress in the top bar, a Cancel button and the login prompt git-lfs may need.
  A repository set to skip LFS downloads (`GIT_LFS_SKIP_SMUDGE`, `git lfs install --skip-smudge`)
  keeps its pointers, and a checkout git would refuse anyway downloads nothing first.

### Project shortcuts

**Settings → Appearance → Project rail** (Always, On hover, Off) keeps your projects at the left
edge, with your folders and each project's own icon. Point at it to see the names; the list slides
open over what is beside it, and slides shut again when you leave. While a menu, popover or dialog is
open it stays shut, and one that opens sends the list away. Click a tile to open the project,
drag it to reorder or into a folder, or right-click it for more. A project keeps
its place: opening one moves nothing and a new one goes to the end. GitViber looks
for a picture in the project, then shows its language. **Icon** in the menu picks an image or a
website's icon instead, and **Automatic** goes back. An open
folder is a card round its projects, and the open list heads the pinned projects **Pinned** and the
ones in no folder **Projects**; drop a project on either to move it there. Closed, a small pin stands
over the pinned ones.

### Terminals

Your terminals belong to the window: switching project or worktree leaves every one running and in
its place, and a new one starts in the project that's open. A terminal can open in another project
or any folder too; a tab from another project shows its name beside the branch. Drag a terminal's
tab to reorder them, or use Move Left / Move Right / Merge into Tab in its menu; the order is kept
with the rest. Drag any split pane header onto another pane's edge to rearrange splits, onto another
terminal tab to move the live pane across tabs, or onto the trailing tab-strip space to detach it
into a new tab without restarting its shell or agent. Move the terminal dock between **Bottom**,
**Right**, and **Left** from its toolbar or Command Palette, or **Pop Out to Window** and **Dock Back**
any terminal tab/pane or any center tab (including **Browser** tabs, which can also split **Right**
or **Bottom** beside your code without reloading). Closing a pop-out window automatically docks its
live terminal or tab back into the main window.
Panes support inline terminal images via the Kitty Graphics Protocol and iTerm2 `OSC 1337` (with
real cell/window pixel dimensions), so image previews render directly inside Codex CLI, Claude
Code, `kitten icat`, `viu`, `yazi`, and `chafa`. During synchronized updates, images appear with
the surrounding text at the cursor position requested by the program. Images that a program places
with Kitty's Unicode placeholders (the avatars in Antigravity CLI) are part of the text: they
scroll, reflow and are overwritten with it, and copying or searching leaves them out.
The terminal defaults to **Gruber Darker** and **JetBrains Mono Light at 14 pt**, with Bold
for emphasis, native line spacing (1.0), 12 pt padding and a thin blinking bar. Settings →
Terminal → **Restore defaults** restores the typography, palette, cursor and scrolling without
changing the editor, shell or scrollback limit. Profiles with the complete previous defaults
adopt the new look. The retired Ghostty palette falls back to Gruber Darker.

Terminal programs control list indentation and wrapping using the available columns. Narrowing a
pane gives programs fewer columns. Line height (1.0–1.4) controls the distance between rows.
**Smooth scrolling** is on by default and moves through history by pixels. With it off, trackpad movement accumulates
until it covers a row. On macOS a slow mouse wheel notch moves three rows. Full-screen programs
can handle mouse events themselves.

Choose Follow app theme, Gruber Darker, Tokyo Night, Catppuccin Mocha, Nord, Rosé Pine or
Solarized Dark. These palettes are dark, so a picked one holds while the app is dark; while the app
is light the terminal takes the app's light colours, in open terminals too, and programs that ask
are told. In a light app, with **Follow app theme** too, text is kept at a contrast of at least 3:1
against its background, since programs set up for a dark terminal print near-white text; a higher
**Minimum contrast** of your own wins. Greys that would all but vanish on a light background (under
1.7:1) swap lightness first, so white text comes out near black and light grey dark grey. On a dark
background a program draws itself, only the terminal's own default text swaps (under 3:1); the
program's greys there get the 3:1 minimum and stay faint.
**Brighten bold text** and **Minimum contrast** are off by default.

### Knowing when an agent needs you

- A terminal tab shows a **ring while Claude Code works** there, and a **dot once it finishes or
  asks for you**; the worktree's row in the picker gets the dot too. A notification or the Agents
  menu brings you to that terminal.
- Other agents get the dot when they ring the terminal bell or send a notification.
- Desktop notifications are off until you turn them on (Settings → Notifications, one switch per kind).
  Notification sounds stay off by default even when notifications are enabled; turning on **Play sound**
  lets you pick and preview a chime (`Glass`, `Pop`, `Hero`, `Ping`, `Purr`, `Submarine`, or `System` on
  macOS). On Linux they go to the desktop's notification service; clicking one there doesn't bring
  GitViber forward.
- **Agent Inbox** appears in the top bar when a terminal agent or a custom task has activity.
  Open the bot icon or run **Show Agent Inbox** from the command palette. The list groups
  agents across windows under **Needs you**, **Failed**, **In progress** and **Finished**.
  Terminal entries show their project and pane. Select one to focus its terminal, even in
  another window. The Dock count still covers terminal agents.
- Manual and scheduled tasks show one entry per custom agent. Select a running task to stop
  it, or open its latest answer or error to read and copy it. Opening a result marks just that
  result as viewed. If it finishes while you are watching, use **Mark read**. Going back
  leaves your Sessions draft untouched. Each agent's last answer is kept until it runs again.

### Resuming

Your terminals come back at launch with their splits, names and last 1,000 lines. Quit with Claude
Code, Codex, Gemini CLI or opencode still running, and the restored terminal has the command that
resumes the conversation typed at the prompt (Settings → Terminal can run it instead, or leave it
out). Quit asks first while a command runs or an agent is mid-turn. **Resume a conversation** picks
up any older Claude Code conversation in a worktree.

---

## Guided review

Your own agent CLI (Claude Code, Codex, opencode, pi, llm or a command of your own, already signed
in) reads a change first and writes a guide to it. Pick the agent, model, effort and language in
Settings → Guided Review.

- **What it covers.** A pull request (from its menu, whatever is checked out), a commit (Explain
  Commit in its right-click menu in History), or what isn't committed yet (the ✦ in the Changes
  summary or the palette, without touching the index). A pull request's review says when it was
  pushed to since.
- **The guide.** An overview, a diagram of the data and flow the change touches when there is one,
  then sections in reading order, each with its category (UI, API, security, tests…), its importance
  and a one-line check, beside its diffs. Filter them by category or importance, and mark sections
  and files reviewed as you go. Big changes work too: every changed file reaches the agent. While
  the agent runs, the guide shows the last lines it printed, for a CLI that prints its progress.
- **Find Risks.** Lists a change's concrete problems beside the guide, most severe first: wrong
  logic, edge cases, races, security and data loss. A risk that names a line shows on that line of
  the diff too.
- **Ask Agent.** Each section and the whole change start a new Claude Code session in the
  worktree's terminal with that part in its prompt box. Write your question and it's sent with it,
  or Skip to ask it there; a risk goes at once, asking the agent to look into it. The session opens
  in the worktree where the change is checked out, so the agent can fix the files; the button's
  menu pastes into the agent already running instead, or copies it. With another agent CLI picked,
  the part is copied for you to paste, and one that keeps sessions starts in a terminal. Notes from
  the agent sit on the lines they're about.

---

## Diffs and review

### Live diffs

- Diffs refresh the moment an agent saves, without losing your scroll position.
- Unified or split, with word-level highlights. Unchanged lines are folded away until you want the
  whole file (`⌥C`).
- A changed image shows side by side, as a swipe or as an onion skin, and both sides zoom and pan
  together.
- Diffs are computed in Rust and highlighted off the main thread, so big ones stay fast.

### Walking through changes

- `J` / `K` walk the changed files, `V` marks one viewed. When the agent touches it again, the mark
  clears so you know to look again.
- Changes lists files flat or as a folder tree, by name or newest first, which helps when an agent
  touches many at once.
- A folder stages or discards everything under it.

### Editing in the diff

- In an unstaged diff, edit the new side right there and save with `⌘S`. If the file changed on
  disk since, it asks before overwriting what the agent wrote.
- Stage, unstage or discard single lines, or stash just the lines you pick.

### Review notes

`C`, or a line's +, writes a note under the selected lines in Changes' and History's diffs. Notes
follow their lines through edits on disk, or say they're outdated, and the Changes panel lists them
with Copy as Prompt and Send to Terminal.

### Reviewing pull requests

Pull requests open in the same diff viewer. Read one commit by commit: pick a commit, or a run of
them, to see only what they changed. Commits are listed newest first, as in History; `←` `→` step to
the older or newer one. See why a check failed and copy it for the agent (GitHub).
`C` on selected lines writes a line comment.

Long lists on the page (the commits, Files changed, a check's log) scroll on their own, and grow to
most of the page's height first. A swipe that starts on one stays on it, at its end too; the next
swipe from there moves the page. What a flick still has to go after your fingers lift goes to what
is under the pointer, so it follows the pointer to another list or to the page.

---

## The terminal

A real terminal sits under the diff (`⌘J` shows it, `⌃` `` ` `` goes into it), with tabs and
splits. Run the tests, start the dev server or talk to the agent without leaving the change you're
reading.

### Splits and panes

- Each pane of a split has a numbered title bar with a drag grip, its name, or the title its
  program sets. Zoomed, it shows which pane of how many, with **Show All**. `⇧⌘←` / `⇧⌘→` page
  through them, and `⌘R` (`F2` on Linux) renames the focused pane or single-pane tab
  (double-clicking a tab renames it too; `Esc` cancels and names
  persist across restarts).
- A split's tab shows a dot per pane in its agent's state, so an agent at work in another pane
  stays in sight; the active tab marks its focused pane dot with a steady accent halo and upward
  caret pointer (click any dot to focus that pane, middle-click a dot or pane header to close it,
  drag any individual dot or pane header onto another tab's edge to detach at that exact slot or
  onto its center / viewport edges—including outer root edges—to split, or right-click a dot for
  Move / Pop Out / Close). Dragging any terminal tab over another tab reorders on quick passes and
  dwells (~220 ms) over the center to highlight for merge and spring-load the tab open so you can
  merge straight back in without clicking it first; press `Esc` to cancel a drag and restore the
  previous tab/zoom, double-click the empty tab strip tail for a new terminal, or drag any tab or
  pane outside the window to tear it off into a pop-out window (and drag back over another window
  to dock it). Hover the dots for a count ("2 agents working, 1 waiting for you"), and past six
  panes they turn into a count per state. Zoomed to one pane (`⇧⌘↵`), going to another session keeps
  it zoomed.
- Closing an idle terminal asks nothing, and its notice offers **Undo** for a few seconds: the
  same shell comes back in its place, with its name and history. Only the last one is kept.
- Toggling the left or right sidebar (`⌘B` / `⌥⌘B`) while the terminal is maximized opens the
  sidebar beside the full-height terminal; focusing the code view or opening a file or diff tab
  exits maximize.
- The open tab stays whole in the strip when you pick, open, split or rename a tab or the panel
  changes width; a strip you scrolled by hand stays until then. In a very narrow one a terminal tab
  is just its icon, name and state.
- In the terminal, `⌃⌘T` puts focus on the tab strip: `←` / `→` switch tabs, `⌥←` / `⌥→` move
  one, `⌘W` closes it, `↵` or `⌘R` renames it, and `Space`, `Esc` or `⌃⌘T` again goes back to the
  pane. Two-finger horizontal trackpad swipe over the terminal body steps across horizontal split
  panes first (highlighting the target pane in place) and crosses into the adjacent terminal tab at
  the split edge with a peek card (over mouse-mode and fullscreen programs too, when the swipe is clearly sideways); configure
  direction (`Natural`, `Reversed`, or `Off`) in `Settings → Terminal → Panes`.
- **Custom agents.** **+** beside Agents in Sessions, a row's pencil or the composer's **…** open the
  editor. Choose a portrait, provider, model and effort, name the agent (for example, `translator`)
  and write instructions. **Rewrite with model** sends your brief
  to the selected local CLI and puts its response back in the editor. Review it before saving.
  Saving a new agent opens its task field.
  GitViber stores each skill under `agents/<name>/SKILL.md` in its configuration directory.
  Click a portrait to write a task. **Run** sends the role and task to the CLI without a repository
  attachment. Copy the latest answer or open a separate interactive terminal with the role.
  **Back** keeps up to eight recent nonempty task drafts in that sidebar's memory. Reopening
  the same agent restores its draft. Clear the text before going back to discard it.
  New agents follow Guided Review’s provider, model and effort, falling back to Commit Messages.
  Choose a provider to override those settings. A blank model follows its global model.
  **Test** sends a live request using the current draft. With a scheduled task it runs that task once.
  It checks the CLI response, not permission for every possible tool or repository operation.
  Schedules repeat every 15 minutes, hour, 6 hours or 24 hours from save while a workspace is open.
  A running task blocks another run of the same agent in the app. Each time slot is reserved
  before launch so restarting or opening another window won't repeat it. A missed slot runs once
  after launch or wake.
  **Stop** cancels a pending request and keeps the previous answer.
  Schedule details live in GitViber's configuration folder, outside the shared role. Editing the
  role file externally suspends its schedule. Review and reconfigure schedules saved by earlier
  previews in the role file before saving again.
  Drag an agent into a pane to paste the skill path without submitting.
  **Use in other CLIs**, under More options, links the folder into `~/.agents/skills` and `~/.claude/skills` on save.
  Temporary profiles cannot install global links. Existing skills are never replaced. Turn it off and save to unlink it. In recognized sessions,
  global skills drop as `/translator` (Claude Code or Antigravity) or `$translator` (Codex).
  Start a fresh session if the CLI has not picked up the change.
- **Sessions sidebar (`Git | Sessions`).** Switch the left sidebar to **Sessions** (`⌃5` in
  classic, or click **Sessions** at the top of the left sidebar; plain non-git folders default to
  it) to see every live terminal and running agent across windows with search, live status dots,
  timestamps, and bidirectional inline rename synced with terminal tabs.
  File listing and search respect `.gitignore` even on the first launch in a plain folder.
  In search, Enter opens the first match. Escape clears the filter and returns keyboard focus
  to the session list. Changing the filter resets the selection and scroll position.
  Sessions are listed under their project. **+** on a project's header starts one there, **+** at
  the top starts one in the open project, and the arrow beside it in any saved project. Hover a row to
  split or close it, and right-click it for zoom, own tab, rename and portrait. Terminal 2.1 is the first pane of
  the second tab. Split panes share a frame with a collapse control, and the blue dot flags sessions that
  need attention or have unread activity.
- **Voice dictation (`Settings → Voice`).** Opt-in macOS & Linux voice dictation powered by your
  own Gemini API key. It detects the language by itself, and if the live stream fails the recording
  is transcribed instead. Smart style removes filler words and follows a correction made in the same
  breath; Verbatim keeps the words as spoken.
  Tap Left `⌘` inside GitViber on macOS (or press `⌥⌘V` / `Ctrl+Alt+V` on Linux) to open a
  non-focus-stealing bottom pill with a timer, a waveform and a preview of your latest words. The text
  goes into the field you were in, or the terminal; if that is gone when it arrives, use Copy to keep
  it. `Esc` or a tap of right `⌥` cancels, with Undo for a long one and for a text waiting to be
  copied. Automatic submission is off by default.
- The terminal has its own font, size, line height, cursor and scrollback in Settings. `⌘=` / `⌘−`
  in the terminal, a pinch or Ctrl+scroll over it size its text.
- `⌘F` finds in the terminal and its scrollback, with match case, whole word and regex.

### Links

- `⌘`-click a path it prints to open the file at that line, or a folder to show it in the explorer.
  Hold `⌘` (or `Ctrl` on Linux) and hover a file link—or a file in the Explorer—for a floating
  preview card of images, animated GIFs, SVGs, videos (fitted to aspect ratio and file size), PDFs,
  syntax-highlighted code snippets around `:line`, or compact styled Markdown previews for `.md`
  files. A path that a program like Claude Code wrapped over two rows is
  still one link. A file outside the repo (an agent's screenshot in `/tmp`, `~/notes.md`, a
  relative path when the shell is in another folder, `../` or sibling-project paths, or an external
  OSC 8 `file://` hyperlink) opens read-only in a tab—even when no project is open—with Reveal in
  Finder, Open in Default App, and Copy Path right in its header (and right-click menu on images),
  and a folder outside it shows in the file manager. A bare name under a line that names its folder
  (`- p4.png` after `…/onb-c/ içinde:`) opens from that folder, and a path with spaces (a macOS
  screenshot, `~/Desktop/Ekran Resmi 2026-10-15 18.34.46.png`) is one link.
- Terminal links recognize Unicode file names and HTTP links with query parameters split across
  two lines. Local addresses such as `localhost:3000` and `127.0.0.1:5173/app` work without a scheme.
- A link to a page on this machine (`localhost:3000`) opens in a browser tab, any other in your
  system browser—or change the default for all terminal links in `Settings → Browser → Open terminal links in` (`Local in app`, `Built-in`, or `External`).
- A commit's SHA opens it in a tab and selects it in History. `#123` or a link to one of the repo's
  pull requests or issues opens it in its own tab.
- `⌃⇧Space` puts a label on every one of those links on screen, in vim or Claude Code too: type it
  to open the link, or with Shift to copy it.

### Commands

In zsh and bash 4.4+ each command gets a mark, red when it failed; hover it to see how long it
took. fish 4 marks its own. `⌘↑` / `⌘↓` jump between them, and the last one's output copies from
the right-click menu. Your dotfiles stay as they are.

Turn on "A long command finishes" in Settings → Notifications and a command that runs past 10
seconds (or the time you pick) and ends while you're looking elsewhere puts a dot on its tab, with
a desktop notification naming the program and its subcommand (`cargo build`), never the rest of its
arguments, if you turned those on.

### Made for agents

- Paste a screenshot or drop files and Claude Code or Codex gets their paths.
- Split, zoom or drag a divider and what's above the prompt stays as it was: the prompt and what
  you've typed are drawn again at the new width (zsh, fish and bash 4.4+).
- Shift+Enter reaches a program that asks for it as its own key, as Claude Code and Codex do.
- Claude Code tells the terminal its state as it changes, so its tab's ring and dot follow it the
  moment it starts, stops or asks.
- Switch the app between light and dark and a running Claude Code on its "auto" theme switches too.
- On a Mac a trackpad swipe scrolls Claude Code's fullscreen view row by row, as it does vim and htop.
- `⌘C` copies what you selected in Claude Code's fullscreen view, and a Japanese or Chinese input
  method's candidate window stays at Claude Code's input as it redraws.
- Pasting several lines into a program that would run each one as it arrives asks first.
- A program that crashed or was killed in full screen leaves no mess: the next prompt is back in
  the scrollback with the cursor shown and the shell's "killed" or "segmentation fault" line above
  it, moving the mouse or switching light and dark doesn't type into it, and the next full-screen
  program gets plain keys.

---

## The browser

Open a browser tab beside the code with View → Open Browser (`⇧⌘B` in the classic shortcuts), and check the agent's work
where you read it. On macOS it uses the system's WKWebView; on Linux it uses WPE WebKit 2.54 or
later (if WPE WebKit isn't installed, the tab names the package to install and offers Open in your
browser).

### Tabs

- The ports button beside the address lists every port your worktree's terminals serve.
- In a narrow pane the address box keeps its room: the buttons that don't fit go into a **…** menu
  under their names, and one that is on, such as device mode, stays in sight.
- Each tab is a page of its own, with `⌘F` to find in it, `⌘=` / `⌘−` to zoom it, a switch to show
  it light or dark whatever the app is, and the Web Inspector on `⌥⌘I`.
- A page out of sight closes after a while to give its memory back, and loads again when you look,
  its picture standing in until it does. Settings → Browser sets how many stay open and for how
  long, and can reload a worktree's pages when its agent finishes.

### Reader mode

On a page with an article, the book button in the toolbar or `⇧⌘R` (also in the command palette)
shows just the article as a page of its own: its site, title, author and reading time, then the text
with its images and links, in a serif (or sans-serif) face sized for long reading, a comfortable line
length and the app's theme colors. It goes light or dark with the app, or with the tab's own switch.
The Aa button beside it sets the text size and face, kept for every page. Nothing of the page's
scripts runs in it; links still open. `⇧⌘R` again, or following a link, brings the page back as it
was, scroll position and all, without loading it again. `⇧⌘R` tries any page, even one whose button
hasn't shown, and says so when there's no article. The article is found by the open-source
Readability library, which goes into the page only when you ask for the reader.

### Device mode

`⇧⌘M` draws a phone or tablet around the page, notch and corners included, and gives the page that
device's width, pixel ratio and user agent, upright or turned. The page finds the device's screen
too: `screen.width` and `height` as turned, `screen.orientation`, and on a phone or tablet
`window.orientation`; turning or resizing it reaches the page without a reload (a frame in it on
its next load). A phone or tablet
also has touch: the page finds touch events, `maxTouchPoints`, `(pointer: coarse)` and `(hover:
none)` (in `matchMedia` and in its own stylesheets, not another origin's), and your mouse reaches it
as a finger, a click as a tap. Responsive keeps the mouse, at a size an agent can set with
`device`. It's still your Mac's browser engine: `:hover` follows the real pointer, and `<meta
name=viewport>` is ignored.

### Ask the agent about the page

- **Pick elements.** `⇧⌘C` picks an element (⇧-click to gather a few, then click the last). Ask what
  you want, and a new agent session starts in your worktree's terminal with the page's address,
  each element's selector, React components, styles and a picture of it, and your question, as Ask
  Agent does with a review.
- **Send errors.** The console counts the page's errors and warnings, failed requests too. Send
  Errors to Agent asks about them the same way, and a question about an element can take the page's
  errors along.

### Agents drive the browser

Off until you turn it on in Settings → Browser (macOS, and Linux with WPE WebKit 2.54+). Then the agents in a terminal pane get
tabs of their own, opened in the background without taking yours. `gitviber browser help` lists
every command, and `gitviber browser help <command>` prints one alone (`help click`, `help tab`).

**Out of your way**

- **Never yours.** An agent's clicks, keys, hover, drag and scroll reach the page as real input,
  without moving your pointer or reaching your keyboard. A page's Copy button writes to the tab's
  own clipboard, not yours: a guard against ordinary pages (see Privacy), not a wall.
- **Your tab stays yours.** Click or type in an agent's tab and it's yours: commands that would act
  on it stop and say so, and those that only read it still run, until you press Give back to agent
  or run `gitviber browser tab release`. `tab list` shows each tab's owner.
- **Several tabs per agent.** `tab new <name> [url]` opens another, and `--tab <name>` sends a
  command to one, so agents sharing a pane never switch tabs under each other. A terminal pane may
  open 12.
- **Open a page for you.** When you ask an agent to open a page so you can try it, it runs `tab new
  <url> --show`: the page opens as your active tab, in a private session apart from your logins
  (sign in there if you need to), and is yours from the start; only Give back to agent hands it
  over. It is yours alone: no agent command reaches it, reading included, but `tab list`; its
  downloads are refused and the popups it opens are yours too. Three at a time a pane, three
  seconds apart. It works with Let agents use the browser off, and nothing else does then.
- **Private human handoff.** When an agent hits a sign-in, 2FA or CAPTCHA on an existing tab, it
  runs `tab show [name] [--reason <text>] [--wait] [--timeout <sec>]`: the tab comes to the front
  even when Show agents' tabs is off, shows a privacy banner, notifies you if the window is
  unfocused, and pauses agent reads, actions and network recording until you click Done — give back
  to agent (after which the agent can save the session with `session save`).
- **Confirmation prompts or autonomous mode.** By default, the agent skill instructs agents to ask
  before irreversible actions on external sites; Settings → Browser → Skip confirmation prompts
  (off by default) opts into autonomous multi-step workflows while keeping private `tab show --wait`
  login handoff intact.
- **Hide their tabs.** Settings → Browser → Show agents' tabs, off, leaves agent tabs out of the
  tab strip. They keep running and agents' commands still work on them; a tab you took stays in
  the strip, and turning it on brings the rest back.
- **Muted for you.** Settings → Browser → Mute agents' tabs (on by default): agent tabs make no
  sound for you; the page still plays and `audio: playing` (in `tab list` and `url`) shows it.
  Tabs you open or take over are never muted.

**Keeps working, stays light**

- **While GitViber is hidden or minimized,** an agent's active tab keeps drawing while idle
  offscreen sibling agent tabs in the same pane quiesce automatically, cutting background CPU and
  RAM. Sleeping agent tabs suspend media playback and animations, and background agent tabs block
  unsolicited autoplay. Settings → Browser → Agent tabs drawing at once (4 to 24, 12 by default)
  sets how many stay awake; past it the one used longest ago sleeps.
- **A tab nobody touched slows down** after ten minutes (`--idle` sets it), and one unused for an
  hour closes, unless it's on show. When the machine runs low on memory, hidden tabs give theirs back
  at once, all but the one you left last (that one too once memory is critical).
- **No second browser.** The tabs are the system's WebKit, so there is nothing extra to launch.
- **Fewer turns.** `batch` runs several commands in one call. Past a new page it goes on when
  the agent says where it lands (the step was `open`, or a wait for an address or an element
  comes next) and no later step names a ref (`e5`) or a point of the page before; so a flow
  through the agent's own app, by CSS, takes one call. A last `tab close` closes the tab once
  every step ran.
- **No silent wrong target.** A CSS selector, `text=` or `role=` target that matches several
  elements, or frames, acts on and reads none: the reply names them with refs to pick from. `wait --url */home` is any host's
  `/home`, never a `?next=/home` on the login page before it.

**Logins**

- Each tab has its own cookies and storage, so two tabs can be two accounts of the app you're
  testing. `tab new --shared` uses your logins instead.
- `session save` keeps a tab's login (cookies, localStorage and sessionStorage) encrypted at rest
  (AES-256-GCM) for the repository and its worktrees—or globally across every project and worktree
  with `--global` (or by promoting an existing session via `session scope <name> global` or the
  browser toolbar's lock menu, which can also open any saved session directly into an isolated tab
  loaded with its cookies and storage). `tab new --session` and `session load` check the current repository
  first and fall back to global sessions automatically. `--indexeddb` adds the page's IndexedDB,
  for apps that keep their login there; a database that holds a Blob or is too big is named and
  left out. Saved sessions are readable by you alone, and `Settings → Browser → Share auto-saved
  logins across all projects` lets handoff auto-saves default to global.

**Acting on a page**

- **Like a person.** Clicks, typing and selects wait for their element to show, be enabled and hold
  still, and name what covers it when something does, with its text and the buttons in it to
  close it; one in view under a fixed bar is scrolled to the middle once first. `fill`, `select`, `check` and `uncheck` read the value back, and each action ends with
  a line of what changed: elements added or removed, a dialog, the address, console errors and
  requests. A write the action sent (POST, PUT, PATCH, DELETE) gets up to 3 s, so a save's
  answer is in the same reply. An attribute written with the value it has is no change, and a
  style counts once per element in 200 ms, so a spinner reads as one change; its writes still keep
  the page busy (up to the 500 ms settle), so a dialog an exit animation removes is in the reply.
- **By name.** `text=Save` or `role=button[name="Save"]` targets what shows by its name (an exact
  name before one that holds it; for `text=` an exact control, then the element with exactly that
  text, before either holding it), so a page the agent hasn't read needs no look first.
- **Reading.** The page as a tree whose refs stay across snapshots, `find` (its headings, tables
  and lists with refs; `snapshot -s` on a heading reads its section), `get` for one element's
  text, HTML, value, attribute, styles or box, and frames of the page's origin (a CSS selector
  reaches into one as `frame=<ref|css> >> <css>`, and `wait --frame` looks there). A control
  with no name, or one sharing its name, carries a short hint (icon, test id, the row it's in); a
  `<select>` lists its first options; a snapshot past its size keeps the page's end after the cut
  line, where a dialog's Submit usually is. `wait --text` counts only text that shows, not a
  toast drawn at opacity 0 ahead of time.
- **Screenshots** at the page's own size, of the viewport, one element, a clip or (`--full`) the
  whole page in up to five pictures of 2000 px, with `--refs` to draw each control's ref on the
  picture.
- **Popups and downloads.** `window.open` and `target=_blank` open as tabs of the same pane, keeping
  `window.opener`, so sign-in and payment windows that talk back work. A download lands in a folder
  of the tab's own, its path in the agent's reply. `upload` answers a file chooser.
- **Responsive checks.** `device <name>` shows the page as a phone or tablet (`--landscape` turns
  it) or `device WxH` at a size, the same as Device mode. When the page is wider than its
  viewport, the `device` reply and every `snapshot` end with a ⚠ line naming the elements that
  pass its right edge (the cause, not the containers they stretched), and on a phone or tablet a
  page with no `<meta name=viewport content="width=device-width">` gets one too: a real phone lays
  it out 980 px wide.
- **Complex web apps.** `scroll` supports horizontal directions (`left`/`right`) and nested scroll
  containers (`--in <ref|css>`), `click` adds `--force` and `--middle`/`--button`, `drag` supports
  HTML5 `DragEvent`/`DataTransfer` on `draggable="true"` elements, `type --focused` types at the
  active caret/selection without resetting it (rich editors and split OTP inputs), `wait --gone`
  waits for an element to disappear, `dialogs accept [text]` answers `window.prompt()` with custom
  text, and open portals/popovers (`dialog[open]`, `:popover-open`, menus, listboxes) stay visible
  in viewport snapshots.
- **DevTools for the agent.** `console` shows the page's lines (`--filter`, `--json`), and
  `network` lists fetches, XHRs and WebSockets, each in full with headers, bodies and WebSocket
  frames. The log stays in memory.
- **Safe by default.** Page text comes back between marks naming its origin so an agent can tell it
  from your instructions. Sensitive fields (passwords, OTP/2FA, payment cards, API keys,
  `data-sensitive`) are masked in snapshots and read-backs, `--secret <ENV>` fills values from the
  environment without exposing them, and standalone JWTs, provider API keys, `Bearer`/`Basic`
  credentials, WebSocket auth frames, and cookies are redacted unless `--reveal`.

### Teaching agents the command

So agents know the command is there, and when to use it instead of your own browser, GitViber
writes a skill for them while agent control is on:

- `~/.claude/skills/gitviber-browser/SKILL.md` for Claude Code, and
  `~/.agents/skills/gitviber-browser/SKILL.md` for Codex, each only if that agent is installed
  (`~/.claude` or `~/.codex` is there).
- It holds every command's form as this version has them, with `gitviber browser help <command>`
  for one in full (the whole help would be read again on each of the agent's turns). It is
  rewritten by each new version (never by an older one), and is deleted when you turn agent control or Settings → Browser →
  Teach Claude Code and Codex off, or uninstall that agent.
- A `gitviber-browser` skill of your own there is never touched.
- For other agents, Settings has a few lines to paste into your `CLAUDE.md` or `AGENTS.md`: they
  point to `gitviber browser help agent`, which prints the same rules once a browser is used, so
  sessions that never use it don't read them.

---

## Code and notes

### The file explorer

- **Filter** (the button at the panel's top right, or `⌘F` there) matches paths as you type; `*.md` is that
  ending exactly, and `.md` also finds names that start so (`.env` finds `.env.local`, `.github` what is
  in it). Under the box are the project's six most common file types that fit, with
  counts, and the rest under More: click one or several to see only those files, in their folders.
  Endings of one kind are one button (`md`/`markdown`/`mdx`, `jpg`/`jpeg`, `yml`/`yaml`, `ts`/`tsx`,
  `js`/`jsx`/`mjs`/`cjs`). The types stay on for that project, through restarts, until **Show all**.
  By keys: `Tab` from the box, `←` `→` between types, `Space` to toggle; `Esc` clears the text, then the
  types, then closes. Ignored files count. Inside ignored folders (`target/`, `dist/`) only files people
  run or hand out are looked for (`dmg`, `pkg`, `exe`, `msi`, `msix`, `deb`, `rpm`, `AppImage`, `apk`,
  `aab`, `ipa`, `jar`, `whl`, `zip`, `vsix`, `tar.gz` as `gz`); their type comes after the three most
  frequent. That look runs while the box is open or such a type is on, at most once in 10 s and for at
  most 1.5 s or 200,000 entries, nearest levels first. It follows no links and skips `node_modules`,
  folders starting with a dot, the insides of `*.app` and Cargo's `deps`, `build` and `incremental`.
- Change bars in the gutter, quick open (`⌘P`), and rename, create and delete from the right-click menu.
  Changing only a name's letter case reaches git too, as a rename to commit.
- Open in (`⇧⌘O`) opens the project, or a file at its line, in an editor or terminal you have. On macOS it
  finds the installed apps; on Linux it finds their commands on `PATH` (`code`, `zed`, `konsole`...).
- Pick two files with `⌘`-click and Compare Selected from the right-click menu to see them as a diff.
- Fix a line right in the file view and save it with `⌘S`. Go to Definition, references and `⌃G`
  for a line work there too.
- Unsaved typing in files, diffs and notes is kept for you until you save or discard it. `.env` files
  and private keys are the exception: closing them or quitting asks.
- Images fit the view: a pinch, `⌘`-scroll or a double-click zooms around the pointer, a drag pans,
  and `=` `−` `0` zoom in, out and back to fit. On macOS PDFs, audio and video play in the tab; on
  Linux they open in their default app.

### Folders without git

A folder that isn't a git repository opens as a project of its own (`gitviber .`, File → Open
Repository…) and stays in the projects list. The terminal, the explorer and file editing, the
Obsidian vault and agents work there as usual; quick open and search follow its `.gitignore`. The git
panel and the top bar offer Initialize Repository instead, and once `git init` has run (there, or in
a terminal) the project turns into a repository in place.

### Markdown

Markdown renders the way GitHub shows it, in files, pull requests and issues alike: Mermaid
diagrams and math, drawn by the app itself, `> [!NOTE]` alerts, and a file's frontmatter as a table.
A Markdown file opens as Code or Preview, whichever the last one was switched to.

A file's or a diff's preview and a vault note read like an article: the interface font at 18px by
default, the body a step under the theme's text color so long prose doesn't glare, with headings
at the full color and code drawn as the code editor draws it (its font, size, weight, line height
and ligatures). Settings → Markdown picks the reading font (a book serif such as Charter, or one
by name) and the width: a readable column about 70 characters wide that code blocks, tables and
diagrams share, or half, three quarters or all of the pane. `⌘=` / `⌘−` / `⌘0` or a trackpad pinch
there change that text's size alone, kept between launches; `Reading & Markdown size` is
independent of `Code & diff size` (`⌥⌘=` / `⌥⌘−` / `⌥⌘0`), and pull request & issue descriptions
and comments use a compact embedded prose preset (14 px default, regular weight, proportional code
blocks, and horizontally scrollable tables) that scales cleanly with both App zoom and Reading &
Markdown size.

A document's properties (its frontmatter) show above it, each with an icon for its kind (text,
date, link, number, checkbox, list, tags): links open, a list of `url` and `title` maps reads as
titled links with their site beside them, and a value too long for the column ends in an ellipsis
rather than running past it.

### Obsidian vault

If you use Obsidian, your vault shows in a panel of its own beside the explorer, found on its own.
Settings → Obsidian picks which vaults show.

- Notes open in a tab the way Obsidian's reading view shows them: wikilinks that open the note they
  name, embedded notes and images, callouts, highlights, tags and properties. An embedded PDF,
  audio or video file plays in the note on macOS, and on Linux is a card that opens it in its app.
- Canvases open as their board, to pan and zoom. Images open in the media viewer, and audio, video
  and PDFs in their default app.
- Switch a note to Code to edit it and save it with `⌘S`.

---

## Commit messages from your agent

Hit the sparkle next to the commit box and your own `claude -p` or `codex exec` writes the message
from the diff; Settings → Commit Messages picks another agent CLI, or turns it off. New pull
request has the same button for the title and description. No API key, no extra account: it uses
the CLI you're already signed in to.

---

## Git

### History

- Branches and merges as a colored lane graph. Undo, revert, reset, check out or tag from the
  right-click menu.
- **Search** by message, or narrow it with `author:`, `path:` and `code:` (text a commit added or
  removed).
- **Rewrite.** Reword, squash, drop or reorder commits: pick several with ⌘- or ⇧-click, drag them
  between commits to move them or onto one to squash them. Split a commit into pieces to commit with
  line staging, or fix staged changes up into an older one. Cherry-pick several commits at once.
- Branches that point into rewritten commits can move along. Anything that rewrites pushed commits
  asks first.
- **Compare** any two commits, or one with the working tree. Open All shows every file of a commit as
  one scroll of diffs.
- **Take back.** Put a file back as a commit had it, or take back just that commit's change to it,
  or a few of its lines. `⌘Z` undoes it.
- **Find the commit that broke it.** Bisect from a commit you know was good: mark each one it
  checks out good, bad or skip until git names the first bad one.
- **Reflog.** Find a commit you lost, then look at it, branch from it or reset to it.

### Branches

- Merge (fast-forward, no fast-forward or squash), rebase, and pull with fast-forward, merge or
  rebase.
- Pin branches to the top of the picker, with the ones you checked out last under them.
- Clean up the merged ones in one go, squash- and rebase-merged included.
- **Compare** any two branches, remote branches, tags or commits on a screen of their own: the
  commits each has that the other lacks, the files changed since they parted (as a pull request shows
  them) or every difference as they stand, all in one scroll with Open All. Its merge section says
  what would conflict before you merge.

### Stashes

Apply, pop, drop or rename a stash, or take one file from it.

### Patches

Copy a commit, one of its files or a stash as a patch. Apply one from the clipboard: it shows what
it changes first, merges with your edits where it must, and `⌘Z` takes it back.

### Conflicts

Resolve block by block (current, incoming or both), or take a whole side or mark a file resolved
from the Changes list, then continue, skip or abort. A Git LFS file is never merged line by line:
you keep one side whole, and the real file comes back. Choices not saved yet count as unsaved, and
taking a side can be undone.

### Big repositories

Your `status.showUntrackedFiles` holds in the Changes list: `normal` shows a new folder as one row
that stages whole, `no` leaves untracked files out and says so. A big history gets a commit-graph
in the background when it has none, so its pages come up at once.

### Pull requests (GitHub)

List them, narrow it to the ones you created, are assigned, are asked to review or are mentioned in,
or to drafts and labels (the scope and drafts are remembered per repository). Read, review in the
same diff viewer, create, merge and check out. A merge or a review goes to the head you were
shown, so commits pushed since aren't merged or approved unseen. See
[Reviewing pull requests](#reviewing-pull-requests).

### Issues (GitHub)

List them, narrow it to the ones you created, are assigned or are mentioned in, or by label. Read,
open, edit, comment, close (as completed or not planned) and reopen, or start one in its own
worktree.

---

## Looks and settings

- **Themes.** Eleven color themes for the whole app, from Nord and Catppuccin to Solarized, a dark
  and a light one to follow the system, and 24 syntax themes. The command palette switches between
  System, Light and Dark: type "theme".
- **Type, zoom and scale.** Trackpad pinch-to-zoom works smoothly across GitHub pull request and
  issue views, code/diff views, the terminal, Markdown previews and the workspace. Settings →
  Appearance → Zoom & Text Size puts App zoom, Code & diff size, Terminal size, Reading & Markdown
  size and a one-click Reset all sizes button in one place, alongside your interface, code and
  terminal font choices.
- **Transparency.** On macOS a see-through window, with its opacity yours to set and the desktop
  blurred behind it if you like; Terminal too lets it show through the terminal.
- **Projects.** The top bar's project list has a filter, pins, folders you name, and last opened or
  your own drag order on top of them. Each project wears a color of its own on its tile, picked
  for it unless you choose one; drag a row onto a folder or header to move it, or right-click it.
- **Status bar.** Recent projects on the left, a click away. Thin lines set its groups apart. On the
  right: a merge or rebase in
  progress, the whole computer's CPU and memory in percent, and the free space on the project's
  disk. The numbers are grey while fine. CPU turns amber at 80% and red at 90% (after a few readings,
  so a spike doesn't blink); memory at 90% and 95%, or when the system says it is short of it; disk
  at 85% full, and red at 90% full or under 10 GB free. Hover over CPU and memory for what is using
  the most: the four heaviest apps and terminal sessions, and GitViber. What can't be read (the
  system's own processes, other users') gets one more line, its CPU only, from 3%. The numbers are
  read every 2 seconds while the window is in front, every 5 while it is only on screen (beside
  another app, or behind Settings), and not while it is minimized or fully covered. A session goes by
  the name you gave it, else its number, never by a title its shell or program set.
- **Settings** (`⌘,`) has one search over every setting. Before a new version first runs, GitViber
  copies its settings; Settings → Updates restores one of the last five copies.
- **Shortcuts.** Most actions have one, every one can be rebound in Settings (`⌘,`), and holding `⌘`
  shows the ones that work where you are. Settings → Keyboard Shortcuts picks the preset they start
  from: VS Code's keys (`⌘B` `⌘E` `⌘J` show or hide the git panel, the explorer and the terminal,
  `⌘0` `⇧⌘E` `⌃` `` ` `` focus them, `⌃⇧G` Changes, `⌃1`–`⌃8` tabs, while `⌘1`–`⌘9` pick the tabs of the terminal or code area in focus in both presets), the default, or GitViber's
  classic ones; your own rebindings stay on top of either. A shortcut looks the same wherever it
  shows: keycaps in menus, tooltips, the palette and pickers. See [Shortcuts](SHORTCUTS.md).
- **Command palette** (`⇧⌘P`). Each command has an icon of what it does, recently used ones are
  listed under their own heading, and the foot says the keys it takes.
- **Keyboard all the way.** A panel's focus key pressed again gives focus back where it came from,
  even when a click took it there, and every picker opened by a key or the palette takes the keys:
  arrows, Home/End, `↵` to pick, `Esc` to close.
- **Updates.** GitViber checks at launch, every few hours and when Settings → Updates opens. A newer
  version shows as a badge in the top bar: click it for the release notes and the download, then
  again to restart into it. Nothing downloads until you choose to.

---

## Size, memory and speed

Measured on an M2 Pro. Memory is the footprint Activity Monitor shows, summed over GitViber and
every process it starts, with a repository open in a window of about 1480×920 points. 0.1.17, the
last release built on a web view, was measured the same way on the same Mac.

| | 0.1.18 | 0.1.17 |
| --- | --- | --- |
| Download, Apple Silicon / Intel | 20.6 MB / 23.7 MB | 29 MB, one for both |
| Memory at launch, the repository open | 95–100 MB | 317 MB |
| With History and a file open | 104 MB | |
| Minimized or covered by another window | 52–62 MB | |
| Peak while paging through a 100,000-line file | 186 MB | 2.6 GB |
| Cold start, until the repository shows | 0.76 s | 5.4 s |
| `seq 1 2000000` in the terminal | 2.1 s | 9.9 s |
| Command palette or file finder, until it shows | about 45 ms | |
| One git call | 4 ms | 13 ms |
| History reading its log | 25 ms | 118 ms |

- **Closed is closed.** A tab, a terminal or a document gives its memory back when it closes.
  0.1.17 went from 278 MB idle to 502 MB after a session with everything closed again.
- **Hidden is light.** Minimized or covered, the window lets go of its GPU memory and takes it back
  before the next frame you see.
