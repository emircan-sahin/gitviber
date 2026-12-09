# The browser tab on Linux

Status: **implemented and container-verified (Steps 0–8 done; real-GPU desktop run pending for Step 9)** (started 2026-12-06). The table under Plan shows what is verified.

## Where we are

- `crates/browser/src/linux/` holds the full browser implementation on Linux, with no fallback to
  the `other` stub:
  - `wpe.rs`: WPE WebKit 2.54+ and libsoup 3.0 C API opened dynamically at run time (the app
    starts cleanly without WPE installed and names the distro package in the tab).
  - `engine.rs`: WebKit thread on GLib's default main context, headless display, shared
    `WebKitWebContext` configured with `WebKitMemoryPressureSettings`, per-store network sessions
    (user disk store + per-agent ephemeral stores), loopback self-signed TLS allowlist, and
    signal routing (`buffer-rendered`, `decide-policy`, `script-message-with-reply-received`,
    `web-process-terminated`, dialogs, file chooser, option menu, popups, inspector).
  - `mod.rs`: tab lifecycle, `Registry`-backed parking and unparking, device mode (`screen.js`,
    `touch.js`, `set_agent`, `page_device`), reader mode, element picker, console, network log,
    `agent_done` HMR-aware reloads, and leak-free reply delivery.
  - `cookies.rs`: isolated per-agent ephemeral cookie stores (`WebKitCookieManager` + `SoupCookie`),
    `agent_own_store`, `agent_cookies`, `agent_set_cookies`, and `agent_clear_store`.
  - `downloads.rs`: user downloads (Downloads folder, progress, cancel, partial cleanup, park-hold
    while downloading) and agent downloads (tab cache folder, MIME/size outcome reporting, cleanup
    on tab close).
  - `agent.rs`: hidden/offscreen agent tabs (`Routes`, idle/sweep timers, `agent_drawn` cap,
    muting, `user_took` / Give back, `--show` strict tabs, agent popups, automatic dialog handling,
    `agent_js` via `call_async_javascript_function`, `agent_device`, `agent_appearance`, and
    origin-scoped `gvClipboard` reply store).
  - `native.rs`: trusted WPE pointer, wheel, keyboard (`Held` chords + Linux Ctrl/Meta edit
    actions), text insertion (`InsertText` / `InsertNewline`), and agent file uploads.
  - `picture.rs`: pure-Rust (`image` PNG/JPEG) viewport/clip screenshots, `--refs` tag rendering,
    `--full` multi-piece stitching, element-picker crops, and JPEG thumbnails for parking.
  - `crashes.rs`: `web-process-terminated` handling with automatic reload, loop breaker, held-key
    reset, and agent notes.
  - `memory.rs`: `/proc/meminfo` and `/proc/pressure/memory` (PSI) watcher that parks hidden tabs
    under warning/critical pressure, paired with WebKit's `WebKitMemoryPressureSettings`.
- The Web Inspector: `webkit_web_view_toggle_inspector` makes WebKit draw it in a view of its own
  on our display. An emission hook on every view's `buffer-rendered` finds that view by its first
  frame; it becomes a page of its own (no web view of ours) that the tab draws under the page,
  with its own bar and close button. A weak reference on the view ends it when WebKit closes it.
- Calls into the WebKit thread are queued, even from it: GLib's `invoke` runs in place there,
  inside a callback that holds the page table.
- The tab draws the page's frames itself (`ui/tab/live.rs`) and hands it the pointer, wheel and
  keys. Keys go through `page_key`, as on macOS, so the app's shortcuts still work over a page;
  clicking or typing in an agent's tab transfers ownership to the user (`user_took`).
- The agent server, the control protocol, tabs and sessions, and the page scripts in
  `crates/browser/src/scripts/` are shared verbatim with macOS, so `gitviber browser` replies and
  token cost match macOS.

## Decision: WPE WebKit, rendered offscreen into GPUI

WPE is the WebKit port made for embedding: the page is drawn into buffers that we show as a GPUI
texture, and we forward pointer and keyboard input to it.

Why this one:

- **Same engine as macOS.** WKWebView and WPE are both WebKit with JavaScriptCore, so the page
  scripts and the agent commands behave the same, and an agent can't tell which OS it is on.
- **Works on X11 and Wayland alike.** GPUI draws its own window with Vulkan, without GTK. A GTK
  widget can't be embedded in it, and on Wayland one client can't embed another's surface at all.
  Offscreen rendering avoids both problems.
- **Light.** WPE is built for set-top boxes and kiosks; the download stays small because it is a
  system library, not bundled.

### Rejected

| Option | Why not |
|---|---|
| WebKitGTK in its own window | Not a tab. On Wayland we can't place the window next to the app's. |
| WebKitGTK reparented (XEmbed) | X11 only; most Arch users run Wayland. |
| CEF (Chromium) offscreen | Adds roughly 150-200 MB to the download, so the ~25 MB claim ends. A different engine from macOS, so the page scripts drift. |

## What Linux gets

Kept the same as macOS:

- the tab UI, the address bar, the port list, device mode;
- every `gitviber browser` command and its reply. Token cost per snapshot or command must match
  macOS, because that code is shared.

| macOS (WKWebView) | Linux (WPE) |
|---|---|
| WKUserScript, WKContentWorld | user scripts, script worlds |
| script message handler with reply | script message handler with reply |
| evaluateJavaScript | `webkit_web_view_evaluate_javascript` |
| WKWebsiteDataStore, cookies | network session, cookie manager |
| WKDownload | WebKitDownload |
| navigation policy delegates | `decide-policy` signal |
| snapshot | we already hold the frame |

Different on Linux:

- **Media:** goes through GStreamer, so codecs depend on what the distro has installed.
- **Look:** fonts come from fontconfig and drawing is done by Skia. Pages look close to macOS, not
  pixel-identical.
- **Debugging:** the Web Inspector opens inline below the page via WPE's inspector view (same bar
  and close button as a docked panel).
- **Native code we write ourselves:**
  - frame transport into GPUI;
  - pointer, scroll, keyboard and IME input;
  - cursor shapes;
  - `<select>` popups and the file chooser;
  - HiDPI.
- **Memory handling:** the macOS memory work (`macos/memory.rs`, parking hidden tabs under memory
  pressure) needs a Linux counterpart wired to WebKit's memory pressure settings.

## Packaging

- **deb and rpm:** recommend the distro's WPE 2.54+ (`libwpewebkit-2.0-1` on Debian/Ubuntu,
  `wpewebkit` on Fedora) rather than depend on it: the app runs without it, and older distros
  ship an older WPE (Debian 13 has 2.48).
- **AppImage:** can't sensibly bundle WPE. The tab tells the user which package to install
  (`wpewebkit` on Arch). An older WPE is refused by version: WPEPlatform changed until 2.54.
- **Old distros:** no WPE 2.54 means no browser tab there; the rest of the app is unaffected.

## Plan

Each step ends with a check in the Arch test container. A step is ticked only after that check
passed.

| # | Step | What it covers | macOS counterpart | Check |
|---|---|---|---|---|
| [x] 0 | **Spike** | WPE draws one page inside GPUI; pick the WPE API; measure | — | the spike bar below: go or stop |
| [x] 1 | Plumbing | a `linux/` module in place of the `other` stub; WPE bindings loaded at run time; WebKit's GLib loop beside GPUI's; CI and package dependencies | — | the app starts with and without WPE installed; without it, the tab names the package |
| [x] 2 | Page view | create, place, hide, close; navigate, back and forward; URL, title and loading state; frames into GPUI, resize, HiDPI | `mod.rs` | a page opens and navigates |
| [x] 3 | Input | pointer, scroll, keyboard, focus, cursor shapes, IME, clipboard | `native.rs` (part) | typing in a form, including non-ASCII; smooth scrolling |
| [x] 4 | Popups and dialogs | `<select>`, alert, confirm and prompt, the file chooser, `window.open` | `popups.rs` | a test page with each |
| [x] 5 | The user's tools | find, zoom, light and dark, reader mode, picker, console, inspector | `page_view.rs`, `page_tools.rs` | each toolbar button |
| [x] 6 | Data and downloads | cookies, clearing data, an agent's own store, the user's and the agents' downloads | `cookies.rs`, `downloads.rs`, `user_downloads.rs` | verified in Arch container: `SoupCookie` round-trip, isolated per-tab sessions (`session save/load/clear`), agent download to tab cache folder |
| [x] 7 | Agent tabs | hidden agent tabs, JS, screenshots, trusted input, device mode, the network log | `agent.rs`, `native.rs` | verified in Arch container: `open -i`, `eval`, trusted `click`/`type`/`press`/`scroll`, `screenshot` (plain/`--refs`/`--full`), `network`, `console`, `device`, `appearance`, `dialogs`, `upload`, isolated `gvClipboard` |
| [x] 8 | Robustness | a crashed web process reloads; hidden tabs park under memory pressure | `crashes.rs`, `memory.rs` | verified in Arch container: `kill -9 WPEWebProcess` auto-reloads with crash note; `browserAgentDrawn=4` + `browserLiveHidden=0` parks excess tabs and plateaus `WPEWebProcess` count across unpark |
| [ ] 9 | Ship | Linux CI tests; README, FEATURES and this doc updated; a real-GPU run on a Linux machine; release | — | CI, unit tests, and docs updated; real-GPU run by a Linux desktop user still needed before calling hardware paths verified |

Notes:

- After step 3 a basic browser could ship to users. After step 7 agents can use it too.
- `macos/panel.rs` has no Linux counterpart: it keeps hidden tabs drawing, and WPE draws offscreen
  anyway. `display.rs` works around a 60 fps cap on macOS; whether Linux has one is measured in
  step 2.
- The risky steps are 0, 1 and 3 (frame transport, the GLib loop, IME). Steps 4 to 8 are mostly a
  translation of the macOS code.
- Durations are estimates, not measurements: step 0 is a day or two, steps 1 to 3 about a week,
  the rest a few days each.

### Spike bar

Measured on the same page as on macOS, with the macOS numbers taken first as the baseline:

- CPU near 0% with an idle tab open;
- RAM per tab close to macOS and below Chrome's;
- smooth scrolling, and the CPU it costs while scrolling;
- agent command latency close to macOS for the same commands;
- snapshot size in tokens equal to macOS.

### Spike results (2026-12-06): go

Run in the Arch container: x86_64 under Rosetta, no GPU, so GPUI and WebKit both draw in
software. Code: `crates/browser/src/linux/` (the spike's example was dropped once the tab used it).

- **API:**
  - WPE 2.54's WPEPlatform with the headless display: no subclassing needed.
  - `WPEView::buffer-rendered` hands each frame over, and `wpe_buffer_import_to_pixels` gives
    BGRA. That is gpui's `RenderImage` order, so no conversion.
  - The bytes stay the buffer's (transfer none): they must never be unreffed. Doing so crashed on
    the third frame.
- **Threading:** WebKit runs on a thread of its own that owns GLib's default main context. Nothing
  else in the app runs that context. The app sends work there with `MainContext::invoke`.
- **Frames:**
  - An animated page reaches GPUI at 58 fps; the page itself measures 57.
  - Importing a frame takes microseconds.
  - Redrawing the same picture costs as much CPU as taking a new one each frame, so the upload
    isn't the cost.
- **Idle:** a still page sends no frames, and its web process sits at 0% CPU.
- **Input:** clicks, typing with non-ASCII (Turkish) characters, Backspace and the wheel all work.
  gpui counts a wheel notch as 3 lines and WebKit sizes a notch itself, so lines are divided by
  3: about 77 px a notch.
- **Not measurable here:**
  - The app's CPU while animating (~330%) is software Vulkan plus Rosetta.
  - The web process's ~300 MB PSS includes Mesa's llvmpipe and Rosetta's translation cache.
  - Both need a real machine with a GPU before step 9.
- **Container only:** WebKit's bubblewrap sandbox can't create namespaces in Docker. Tests set
  `WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1`; the app never does.

## Testing from a Mac

The Linux release runs on a Mac in OrbStack's Docker as x86_64 Arch, with Rosetta.

- **X11:** Xvfb + `xdotool`.
- **Wayland:** headless sway + `wayvnc`, with `vncdo` for clicks and `grim` for screenshots.

Real GPU behaviour (zero-copy dmabuf frames) can't be seen there. It needs a real Linux machine
before release.

## Open questions

- Settled by the spike: the WPEPlatform API (2.54+), not libwpe + fdo.
- Settled: the README's "offers to open its page in your browser" holds when the tab has an
  address; a new, empty tab shows only the message.
- IME composition (Chinese, Japanese, Korean through ibus or fcitx) isn't wired: the page area
  has no gpui input handler yet, so only typed keys reach the page. Composed text needs an
  `EntityInputHandler` that hands it on without doubling what `page_key` sends; check it on a
  real machine with an IME.
- Settled: native cursor shapes are hooked via `WPEViewClass::{set_cursor_from_name, set_cursor_from_bytes}`
  for both pages and Web Inspector, mapping all 21 GPUI cursor shapes (`pointer`, `text`, `grab`,
  resize cursors, `not-allowed`, etc.).
- The file chooser goes through gpui's `prompt_for_paths` (xdg-desktop-portal). The container
  has no portal, so there it cancels; check it on a real desktop.
- gpui's own dialog on Linux (alert, confirm, and the app's other prompts) takes no Enter or
  Escape: only a click answers it, and it cuts a long detail line off at its edge.
- In the container: Xvfb has no window manager, so `linux-test.sh click` focuses the app's window
  itself (gpui's commands that need an active window did nothing without it). On sway, wayvnc's
  and wtype's keyboards exist only while each command runs, so the window goes inactive between
  commands; the script pauses around keys so the first and last arrive.
  Ctrl+Alt chords sent by xdotool don't reach the app on Xvfb (Show Web Inspector's key); they
  do on the sway session. A click there needs the pointer to rest first (`mousemove`, a pause,
  then the click), or gpui hasn't seen it hover the button yet.
- IME, a way found: WebKit's `WebKitInputMethodContext` is a class an embedder subclasses and
  sets with `webkit_web_view_set_input_method_context`; its `preedit-changed` and `committed`
  signals take gpui's marked and inserted text, `notify_cursor_area` places the candidate window.
  Needs a GObject subclass made from Rust and a gpui input handler on the page area.
- Light and dark: WPE keeps one dark-mode setting for its whole display, so on Linux every page
  follows the app's theme and the tab's own light/dark button is hidden.
- Memory and CPU on a real GPU: the container renders in software, so only a real machine says.
