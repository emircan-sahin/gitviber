<p align="center">
  <img alt="GitViber: the native workspace for coding agents. Parallel agents in isolated worktrees, a built-in browser they can drive, and guided review in one window." src="assets/banner.png">
</p>

<p align="center">
  <a href="https://github.com/emircan-sahin/gitviber/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/emircan-sahin/gitviber?style=flat-square&label=release"></a>
  <a href="https://github.com/emircan-sahin/gitviber/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/emircan-sahin/gitviber/ci.yml?branch=main&style=flat-square&label=CI"></a>
  <img alt="macOS and Linux" src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux-lightgrey?style=flat-square">
  <a href="LICENSE"><img alt="GPL-3.0" src="https://img.shields.io/badge/license-GPL--3.0-blue?style=flat-square"></a>
</p>

<p align="center">
  <b>The native workspace for coding agents.</b><br>
  Run Claude Code, Codex, Antigravity CLI (<code>agy</code>), Gemini CLI, or opencode in parallel worktrees — with a built-in browser they can drive, guided reviews, and live diffs in one ~20 MB app.
</p>

<p align="center">
  <a href="https://github.com/emircan-sahin/gitviber/releases/latest"><b>Download</b></a>
  ·
  <a href="#install">Install</a>
  ·
  <a href="#measured-gitviber-browser-vs-chrome-devtools-mcp">Benchmarks</a>
  ·
  <a href="https://emircan-sahin.github.io/gitviber/">Website</a>
  ·
  <a href="docs/FEATURES.md">Every feature</a>
  ·
  <a href="CHANGELOG.md">What's new</a>
</p>

```sh
brew install --cask emircan-sahin/tap/gitviber
```

<p align="center">
  <img alt="GitViber running Claude Code and Antigravity CLI side by side in a split terminal under a built-in agent browser tab and live git changes" src="assets/screenshot-dark.png">
</p>

## Why GitViber

Working with coding agents turns your workflow into orchestrating parallel runs, verifying live UI, and reviewing changes fast. GitViber brings the entire agent loop into a single native Rust window built on the GPU — no web view wrapper, no extra browser processes, no account, and no API keys.

| | |
| --- | --- |
| **Parallel agents & worktrees** | Run Claude Code, Codex, Antigravity CLI (`agy`), Gemini CLI, or opencode side by side in isolated git worktrees with live working/waiting status indicators and automatic session resume. |
| **Native browser for agents** | Agents drive real system WebKit tabs in the background via `gitviber browser` — **14.4× fewer tokens** and **99.5× lower idle context tax** than Chrome DevTools MCP, with encrypted sessions and private login handoff. |
| **Guided review & Find Risks** | Your own agent CLI explains the PR or diff first with architecture flow diagrams and severity-ranked risks pinned directly to lines, with one-click handoff back to an agent. |
| **~20 MB native Rust, plain git** | ~100 MB RAM with a repo open, 0.76 s cold start, OS file events (no polling), your own `git` config/hooks/signing, and zero telemetry. [Measured →](docs/FEATURES.md#size-memory-and-speed) |

---

## Parallel agents in isolated worktrees

**Give every agent its own worktree, terminal, and status — and see all of them at once.**

<p align="center">
  <img alt="GitViber worktree picker, Agents menu, and 3-pane split terminal running Claude Code, Codex, and Antigravity CLI" src="assets/feature-agents.png">
</p>

- **Instant worktree switching.** Every worktree in the top bar shows its change count, pull request, and CI check status. Spin one up from any branch, commit, issue, or PR — with `.env` copied via `.worktreeinclude` and your agent started automatically.
- **Build your own agents.** Click an agent in Sessions to write a task, read the answer or start a separate terminal. Go back and reopen the agent to resume a recent draft. Follow your global model and effort settings or override them per agent. Test a task before scheduling it, stop a running request and keep scheduled task text separate from the shared skill.
- **Switch projects from the left.** Turn on Projects in the sidebar under Appearance. Right-click a project to choose a picture or fetch its website icon. Missing images fall back to the project initial.
- **Know who needs you.** Open **Agent Inbox** in the top bar to see terminal agents and custom tasks across windows. Jump to a waiting pane or read a scheduled task's latest result. Use **Sessions** to search, rename and navigate grouped terminal panes. Folders without Git open in Sessions with file browsing and search available from the first launch.
- **Voice dictation (opt-in, macOS & Linux).** Add your own Gemini API key (masked and encrypted locally) in `Settings → Voice`, then tap Left `⌘` (or `Ctrl+Alt+V` on Linux) to dictate. Gemini Live detects your language by default. Smart mode lets you correct earlier words by voice. If you switch terminals, the transcript stays available to copy.
- **Seamless session resume.** Quit with agents running and restored terminals bring back splits, scrollback, and the resume command for Claude Code, Codex, Antigravity CLI (`agy`), Gemini CLI, or opencode ready to go.
- **Read long agent replies.** The terminal opens with JetBrains Mono Light at 14 pt, bold headings, Gruber Darker colors and smooth trackpad scrolling. Customize these in Settings → Terminal.
- **A terminal built for coding agents (`⌘J`).** Paste screenshots or drop files so agents receive paths, send `Shift+Enter` cleanly, scroll fullscreen TUIs with the trackpad, jump between failed/succeeded command marks (`⌘↑` / `⌘↓`), and jump to any printed file path, commit SHA, or `#PR` via `⌃⇧Space`.

[More: worktrees, agents & terminal →](docs/FEATURES.md#worktrees-and-agents)

---

## A native browser your agents can drive

**Agents in your terminal control real browser tabs right inside GitViber** (macOS WKWebView, and Linux WPE WebKit 2.54+). Enable it in **Settings → Browser**: Claude Code, Codex, and Antigravity CLI learn `gitviber browser` automatically, and any other agent gets a short snippet to paste.

<p align="center">
  <img alt="GitViber built-in agent browser showing private human login handoff, AES-256-GCM saved sessions and cookie import, and gitviber browser CLI commands" src="assets/feature-browser.png">
</p>

- **Background, isolated, and out of your way.** Agents work in their own tabs with isolated cookies and storage without hijacking your pointer, keyboard, clipboard, or active window. Tabs keep running while GitViber is hidden or minimized and release memory automatically when idle.
- **Private human handoff & encrypted sessions.** When an agent hits login, 2FA, or a CAPTCHA, `tab show --reason "..." --wait` brings the tab forward with agent reads, actions, and network recording paused. Click **Done — give back to agent** and the login auto-saves encrypted at rest (AES-256-GCM) — keep it scoped to the repository or promote it to **global** across all projects and worktrees from the **Sessions** lock menu (or `--global` / `session scope`), or import existing cookies JSON from Chrome, Safari, Firefox, Edge, Brave, Arc, or Playwright.
- **Graceful takeover & visual debugging for you.** Click into any agent tab and the agent pauses cleanly until you hand it back. Use the ports menu to jump straight to any dev server your worktree runs, toggle responsive **Device mode** (`⇧⌘M`), or press **`⇧⌘C`** to pick any UI element and send its selector, React components, styles, screenshot, and console/network errors straight to an agent.
- **Token-efficient primitives.** Compact viewport snapshots (`-i`), multi-step `batch` pipelines, semantic targeting (`text=`, `role=`), console/network/WebSocket inspection, file uploads, and automatic redaction of passwords, OTPs, tokens, cookies, and `--secret <ENV>` values.

### Measured: GitViber Browser vs Chrome DevTools MCP

> **14.4× fewer workflow tokens**, **19.1× smaller dense-page snapshots**, **99.5× smaller idle context tax**, **1.9×–2.4× faster execution**, and **2.5× lower RAM / 2.8× lower CPU** across 5 active 60fps tabs.

Head-to-head on an Apple M2 Pro (macOS 26.7.3, `N = 5` runs, release build vs `chrome-devtools-mcp` v1.16.0 + Chrome 159 in optimal `includeSnapshot` + `fill_form` mode):

| Metric | GitViber Browser | Chrome DevTools MCP | Comparison |
| --- | ---: | ---: | --- |
| **Idle context tax** (browser unused) | 92 tok | 9,151 tok (37 tools) | **99.5× smaller** (-99.0%) |
| **Upfront context tax** (browser used) | 2,343 tok | 9,151 tok | **3.9× fewer** (-74.4%) |
| **200-row dashboard snapshot** | 784 tok (`-i`) | 15,000 tok | **19.1× smaller** (-94.8%) |
| **8-step workflow tokens** (`batch`, median) | 1,199 tok (3 calls) | 17,238 tok (11 calls) | **14.4× fewer** (-93.0%) |
| **Cold open + first snapshot** (median) | 537 ms | 996 ms | **1.9× faster** |
| **Action round-trip** (`fill` + modal, median) | 251 ms | 612 ms | **2.4× faster** |
| **8-step workflow wall time** (`batch`, median) | 842 ms | 1,570 ms | **1.9× faster** |
| **1 / 5 tabs idle RAM** (full process tree) | 143.8 / 333.4 MB | 321.9 / 879.1 MB | **2.2×–2.6× lower RAM** |
| **5 active 60fps canvas tabs** (RAM / CPU) | 308.1 MB · 26.4% CPU | 776.0 MB · 72.8% CPU | **2.5× lower RAM · 2.8× lower CPU** |

**Why:** an on-demand CLI skill replaces 37 always-loaded MCP tool schemas, viewport-capped `-i` snapshots and inline `+ revealed` refs avoid full-page re-dumps, `batch` pipelines multi-step runs into one call, and native WebKit quiesces background tabs without spawning a second browser or Node.js server.

Chrome DevTools MCP remains the right tool when you need CDP performance traces, V8 heap snapshots, Lighthouse audits, CPU/network throttling, or `--autoConnect` into an existing signed-in Chrome profile. [Full report →](scripts/browser-bench/REPORT.md) · reproduce locally with `node scripts/browser-bench/run.mjs`.

[More: browser & agent automation →](docs/FEATURES.md#agents-drive-the-browser)

---

## Guided review & Find Risks

**Have your own agent read the diff first, map the flow, and surface concrete risks before you review line by line.**

<p align="center">
  <img alt="GitViber Guided Review showing a Mermaid flow diagram, severity-ranked Risks, and a live diff with an inline risk callout and Fix in Agent button" src="assets/feature-review.png">
</p>

- **Guided Review.** Run on any pull request, commit, branch, or uncommitted changes: generates a clear overview, a native Mermaid data/flow diagram, and reading-order sections tagged by category and importance with one-line verification checks.
- **Find Risks.** Surfaces concrete bugs, race conditions, edge cases, security issues, and data-loss hazards sorted by severity — pinned directly onto the offending lines inside the diff.
- **Ask Agent & Send to Agent.** Click any section or risk to launch a session in that worktree's terminal with full diff context preloaded so the agent can fix the code immediately.
- **Agent-written commits & PRs.** Click the sparkle beside the commit box or new PR form to draft messages and descriptions from the diff using your already-signed-in `claude`, `codex`, `agy`, or custom CLI — zero API keys or extra subscriptions.

[More: guided review & diffs →](docs/FEATURES.md#guided-review)

---

## Live diffs, full git & everything around it

Everything needed to inspect, ship, and maintain repositories without juggling extra apps:

| Area | What's included |
| --- | --- |
| **Live diffs** | Instant refresh as agents save without losing scroll position. Unified or split view, word-level highlights, `J`/`K` navigation, `V` viewed tracking (auto-clears when an agent edits again), inline edits, single-line staging/stashing, review notes, and side-by-side/swipe image diffs. [Details](docs/FEATURES.md#diffs-and-review) |
| **Git history & branches** | Colored lane graph, search (`author:`, `path:`, `code:`), interactive rewrite (reword, squash, drop, reorder, split), multi-commit cherry-pick, bisect, reflog, branch comparison with pre-merge conflict detection, block-by-block conflict resolution, and clipboard patches with `⌘Z` undo. [Details](docs/FEATURES.md#git) |
| **GitHub PRs & issues** | Filter, read, review commit-by-commit with CI check logs, create, merge, or check out any PR/issue straight into its own worktree. [Details](docs/FEATURES.md#pull-requests-github) |
| **Code, Markdown & Obsidian** | Fast file browsing (`⌘P` quick open, gutter change bars, quick `⌘S` fixes), native GitHub-flavored Markdown (Mermaid, math, alerts, frontmatter), and auto-detected Obsidian vaults with wikilinks, embeds, and canvases. [Details](docs/FEATURES.md#code-and-notes) |
| **Themes & keyboard** | 11 app themes, 24 syntax themes, macOS translucency, trackpad pinch-to-zoom, customizable shortcuts, and a hold-`⌘` key overlay. [Shortcuts](docs/SHORTCUTS.md) |

### Measured footprint

| Metric (Apple M2 Pro, repo open) | Native Rust (GPUI) |
| --- | ---: |
| **Download size** (Apple Silicon / Intel) | **20.6 MB** / **23.7 MB** |
| **Memory with a repo open** (all processes) | **95–100 MB** |
| **Memory minimized / background** | **52–62 MB** |
| **Cold start to repo** | **0.76 s** |
| **Single git command** | **4 ms** |

Closed tabs, terminals, and documents return their memory immediately. [Full measurements →](docs/FEATURES.md#size-memory-and-speed)

---

## Install

### macOS (13+, Apple Silicon & Intel — signed and notarized)

```sh
brew install --cask emircan-sahin/tap/gitviber
```

Or download directly from [Releases](https://github.com/emircan-sahin/gitviber/releases/latest): `GitViber_<version>_aarch64.dmg` (20.6 MB, Apple Silicon) or `GitViber_<version>_x64.dmg` (23.7 MB, Intel).

### Linux (`x86_64`)

Download `.deb`, `.rpm`, or `.AppImage` from [Releases](https://github.com/emircan-sahin/gitviber/releases/latest):

```sh
sudo apt install ./GitViber_*_amd64.deb          # Debian, Ubuntu
sudo dnf install ./GitViber-*.x86_64.rpm         # Fedora
chmod +x GitViber_*_amd64.AppImage && ./GitViber_*_amd64.AppImage
```

Open any repository or file from a terminal with `gitviber .` or `gitviber src/app.ts:42`. On macOS, Homebrew links `gitviber` automatically (or use **GitViber → Install 'gitviber' Command**); on Linux, `.deb` and `.rpm` add it to `PATH` and the AppImage installs a launcher via **File → Install 'gitviber' Command**. Releases include `SHA256SUMS` and in-place self-updates on macOS and AppImage.

> GitViber is used daily on macOS. Linux builds are verified in CI and containers, with browser tabs and agent browser control powered by WPE WebKit 2.54+ ([#35](https://github.com/emircan-sahin/gitviber/issues/35); real-GPU Linux desktop verification is ongoing). Windows has no build yet.

<details>
<summary><b>Requirements</b></summary>

- **OS:** macOS 13+, or Linux compatible with Ubuntu 22.04 glibc or newer.
- **Git:** `git 2.36+` (GitViber runs your own `git` CLI; on macOS, `xcode-select --install` or Homebrew's `git`).
- **Linux runtime libraries:** GTK 3, `xkbcommon`, X11 or Wayland, `fontconfig`, FreeType, and a Vulkan driver. `.deb` and `.rpm` pull these in; the AppImage uses your system libraries. Browser tabs also load **WPE WebKit 2.54+** at runtime (`wpewebkit` on Arch/Fedora, `libwpewebkit-2.0-1` on Debian/Ubuntu) and the app starts cleanly without it.
- **Optional:** [GitHub CLI](https://cli.github.com) (`gh auth login`) or git's stored GitHub credential for PRs/issues; `claude`, `codex`, `agy`, or another CLI agent for Guided Review, Find Risks, and commit messages.

</details>

<details>
<summary><b>Build from source</b></summary>

Requires [rustup](https://rustup.rs) (automatically installs the toolchain pinned in `rust-toolchain.toml`) and `git` (plus the Linux dev packages listed in [CONTRIBUTING.md](CONTRIBUTING.md)).

```sh
git clone https://github.com/emircan-sahin/gitviber && cd gitviber
cargo build -p gitviber --release     # target/release/gitviber
scripts/macos.sh build --host && scripts/macos.sh app && scripts/macos.sh sign
                                      # macOS: target/dist/macos/<arch>/GitViber.app
```

</details>

---

## Privacy

No telemetry, analytics or GitViber account. Git operations use your existing credentials. Optional voice dictation sends audio to Google using your own Gemini key. Agent tasks use your selected provider. Browser tabs keep isolated cookies, saved sessions are encrypted at rest with AES-256-GCM, and agent browser control is off until you turn it on. [Privacy details →](docs/PRIVACY.md)

## FAQ

<details>
<summary><b>Will macOS say it "can't be opened" or "is damaged"?</b></summary>

Not for an official release: GitViber is signed with a Developer ID and notarized by Apple. If macOS warns, verify the download against `SHA256SUMS` from [Releases](https://github.com/emircan-sahin/gitviber/releases). Local builds from source aren't notarized, but are trusted on the Mac that built them.

</details>

<details>
<summary><b>How do I sign in to GitHub?</b></summary>

There is no separate sign-in. Run `gh auth login` once, or let git store your `github.com` credential and click **Use it** on the PR/Issues tab — GitViber borrows the token in memory. SSH keys authenticate git pushes but not the GitHub API, so SSH clones also need `gh auth login`. With multiple `gh` accounts, pick the repository's account in **Settings → Git**.

</details>

<details>
<summary><b>Where are logs and settings stored?</b></summary>

- **Logs:** **Help → Show Logs** (`~/Library/Logs/app.gitviber.desktop/` on macOS, `~/.local/share/app.gitviber.desktop/logs/` on Linux). **Help → Copy Diagnostics** copies version info for bug reports.
- **Settings:** kept in the app folder, never inside your repositories (`~/Library/Application Support/app.gitviber.desktop` on macOS, `~/.config/app.gitviber.desktop` on Linux).

</details>

<details>
<summary><b>How do I uninstall it?</b></summary>

On macOS, drag GitViber to the Trash or run `brew uninstall --cask --zap gitviber` (removes settings, caches, logs, and browser data). On Linux, run `sudo apt remove git-viber` / `sudo dnf remove git-viber`, or delete the AppImage. Manual data cleanup removes the settings/logs folders above plus `~/Library/Caches/app.gitviber.desktop` and `~/Library/WebKit/app.gitviber.desktop` (macOS) or `~/.cache/app.gitviber.desktop` (Linux).

</details>

## Hacking on it

All Rust: the UI is drawn with GPUI on the GPU (Metal on macOS, Vulkan on Linux), diffs run on `similar`, syntax highlighting uses `tree-sitter`, terminals embed `alacritty_terminal`, and browser tabs host native WebKit views.

```sh
cargo run -p gitviber -- .     # run GitViber on this repository
```

Bug reports and focused PRs are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md) for setup, ground rules, and CI checks. Report security issues privately via [SECURITY.md](SECURITY.md).

## License

[GPL-3.0](LICENSE). Use it, change it, share it; any distributed fork stays open under the same license.
