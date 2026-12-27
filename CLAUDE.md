# GitViber

A native git client for reviewing what coding agents wrote. All Rust, drawn with GPUI (Metal on
macOS, Vulkan on Linux). macOS is the daily platform; Linux builds ship but get less use.
Long form: `CONTRIBUTING.md` (setup, crate map, ground rules), `RELEASING.md`, `docs/`.

## Commands

```sh
prx wt pool <type>/<slug>                                      # a worktree with a warm target/, cloned from main's
cargo quicken check -p <crate> --all-targets --message-format=short   # after each edit
cargo nextest run -p <crate> --tests <part of a name>          # always nextest: each test needs its own process
cargo build -p gitviber --features snapshot                    # the app, for pictures and for running it
cargo fmt --all                                                # CI's first step; it fails in 30 s without it
cargo clippy -p <crate> --all-targets -- -D warnings           # once, at the end of a task
scripts/version.sh check                                       # CI also runs this
scripts/warm.sh                                                # main checkout only, after each merge
prx wt gc <worktree>                                           # last step of a task: drops replaced builds
```

- **Use exactly these shapes:** they share one build of gpui and of our crates. Leaving out `--all-targets`, `--tests` or
  `--features snapshot`, or setting `CARGO_INCREMENTAL=0` or a debug level, builds another copy.
- **Always give `prx wt gc` a path:** without one it also removes idle worktree slots.
- **What to run when** (times in `CONTRIBUTING.md`): after an edit, the check; before a commit, that crate's tests by
  name; at the end of a task, tests and clippy of the crates you changed. The full suite, release builds and size
  checks run once per merge batch, by whoever merges.
- **Concurrent worktrees:** Always work in warm pooled worktrees (`prx wt pool <branch>`, `prx wt park` when done); never build in a raw cold worktree or share `CARGO_TARGET_DIR` across parallel agents. Tests, examples and snapshots get private config, cache and log folders on their own; an app you run (debug builds too) uses the user's real ones unless `GITVIBER_CONFIG_DIR` is set, and only `browser-*.sock` is separate per build.
- `--profile fast` and `--release` are for measuring speed, memory and size.
- Toolchain is pinned to 1.100 (`rust-toolchain.toml`).
- `.config/nextest.toml` sets `retries = 0`: a flaky test is a bug, not something to rerun.
- Linux clippy runs only in CI. When you gate code with `cfg(target_os = "macos")`, gate the `use`
  and `pub use` lines of the same items the same way.

## Map (look here before searching)

Top level:

| Path | What's there |
|---|---|
| `crates/` | the Cargo workspace, one crate per area (below) |
| `vendor/` | crates.io crates patched through `[patch.crates-io]`: `gpui-base`, `gpui-component`, `gpui-pre-apple`, `gpui-pre-macos`. Each has a `PATCH.md` that says what changed and why |
| `scripts/` | `macos.sh` and `linux.sh` (build, bundle, sign), `version.sh`, `release-notes.sh`, `updater-json.sh`, `warm.sh` (the build that new worktrees clone) |
| `packaging/` | per-OS bundle files (`macos/Info.plist`, `linux/GitViber.desktop`), `homebrew/`, `icons/`, `update-proxy/` (a Cloudflare worker, tested by `pnpm test`) |
| `site/` | the Vite website (`pnpm site:dev`) |
| `docs/` | `FEATURES.md`, `SHORTCUTS.md`, `PRIVACY.md`, `LINUX_BROWSER.md` |
| `.github/workflows/` | `ci.yml`, `release.yml`, `homebrew.yml`, `site.yml` |
| `.claude/skills/drive-gitviber/` | live window driving |

Crates (each `lib.rs` opens with what it holds):

| Crate | What it holds | Where to look |
|---|---|---|
| `app` | the `gitviber` binary: window and chrome | `top_bar.rs`, `projects.rs` (project picker), `menus.rs`, `palette.rs`, `status_bar.rs`, `settings_window/`, `dialogs/`, `welcome.rs`, `native_updater.rs` |
| `assets` | static SVG icons, Material file icon tables (~18k LOC), and bundled fonts (leaf crate so `ui` edits skip SVG codegen) | `assets.rs`, `fonts.rs`, `file_icon/` |
| `ui` | theme, settings, keymap, shared widgets, the workspace contract; `dev::run` opens one feature alone | `workspace/`, `widgets/`, `keymap/commands.rs` (every command), `settings/`, `theme/`, `memory.rs` (`Live`) |
| `core` | backend with no UI: git, GitHub, terminals, agents | `api/` (what the app calls, one file per area), `git/` (one file per git operation), `github/`, `process.rs`, `fs.rs`, `pty.rs`, `agents.rs`, `events.rs`, `scenario_tests/` |
| `diff` | the diff viewer for Changes, History, PRs, Compare and review | |
| `changes` | staging, the commit box, stashes, conflicts | |
| `history` | the commit graph, a commit's tab, Compare | |
| `refs` | branches, worktrees, tags; pull, push, undo | |
| `files` | the explorer, search, quick open, the file view | |
| `markdown` | native GitHub markdown, Mermaid, math | |
| `obsidian` | the vault panel and canvases | |
| `github` | PR and issue panels, checks | |
| `review` | guided review, Find Risks, Ask Agent | |
| `terminal` | alacritty's emulation in GPUI, with tabs and splits | |
| `browser` | WKWebView tabs (WPE on Linux) and `gitviber browser` for agents | `macos/` (native), `linux/` (WPE), `scripts/` (page JS), `skill.md` (agent docs). Linux plan: `docs/LINUX_BROWSER.md` |
| `voice` | cross-platform mic capture (`cpal`), Gemini Live/Batch dictation, encrypted key store, macOS local modifier monitor | `audio.rs`, `gemini.rs`, `hotkey.rs`, `secret.rs`, `session.rs` |
| `updater` | the app's own self-update | `examples/sign.rs` |

Tests:

- unit tests sit next to the code;
- integration tests are in `crates/{app,diff}/tests/it/`;
- most feature crates have an `examples/demo.rs`, run as `<crate>-demo`;
- `examples/cycles.rs` and `mem_probe.rs` are leak and memory probes.

## Ground rules (a change that breaks one is wrong)

- **Plain git:** every repo action runs the `git` CLI through core's `process.rs`. No libgit2 or
  gitoxide, and no GitViber state written into the user's repo.
- **Paths:** UI paths go through core's `fs.rs` `resolve` and `confine`. Never route around them.
- **Secrets:** tokens live in memory only; nothing writes them to disk or the log.
- **UI thread:** core calls block, so they run in `cx.background_spawn`. Disk reads too.
- **Dependencies:** a new crate needs a reason. Pin it with `=` to a release at least two weeks
  old, then regenerate the license list:
  `GITVIBER_WRITE_LICENSES=1 cargo nextest run -p gitviber --tests licenses_are_current`.
- **Git scenarios:** changing how a git operation behaves means adding or updating a scenario in
  `crates/core/src/scenario_tests/`.

## Memory must plateau

- Kept closures hold `WeakEntity`, never `Entity`.
- A view's `Task` and `Subscription` are its fields (`_subs`, `_poll`), so they stop when it does.
- Caches are bounded and owned by their view.
- Every UI crate has a leak test (open and close ten times, then `assert_no_new_leaks`). A new view
  kind joins it and carries `_live: Live::new("Name")`.
- On macOS, measure with `MallocLargeCache=0`.

## Checking UI changes

1. Scripted first:
   - the off-screen snapshot: build with `--features snapshot`, run with `GITVIBER_SNAPSHOT=out.png`
     (options in CONTRIBUTING);
   - `<crate>-demo` examples.
2. Driving the real window is the `drive-gitviber` skill, and only after the owner says yes.
3. Linux checks run in a Docker container; see `.claude/rules/linux.md`.

## Git and writing

- Commits: Conventional Commits, in English, no AI attribution.
- The owner's work goes straight to `main`, only when asked.
- A contributor's multi-commit PR lands with a merge commit (`--no-ff`). Never rebase pushed `main`.
- RTK compresses git output. For exact history or a patch file, use `command git log` and
  `command git diff`.
- When behaviour changes, update `docs/FEATURES.md`, `README.md` and `CHANGELOG.md`'s
  `[Unreleased]` in the same change.
