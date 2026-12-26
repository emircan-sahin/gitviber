# gpui-pre-macos 0.3.9, patched

The crates.io release of gpui-pre-macos 0.3.9 (Zed's `gpui_macos`), byte for byte, except the
changes below and this file. Wired in through `[patch.crates-io]` in the workspace Cargo.toml
(`vendor/` is excluded from the workspace). The whole patch: `diff -ru
~/.cargo/registry/src/index.crates.io-*/gpui-pre-macos-0.3.9 vendor/gpui-pre-macos`.
It goes with the patched gpui-pre-apple (its PATCH.md has the measurements); on a gpui-pre
bump, re-apply both or drop them together.

## 1. A hidden window gives its GPU memory back (`src/window.rs`)

Why: when AppKit reports a window not visible (minimized, fully covered, on another Space,
display asleep), gpui only stopped the display link and kept every drawable and path texture.

The change, in `window_did_change_occlusion_state`: on hidden, after the display link stops,
`renderer.trim()` (1x1 drawable size, path textures dropped); on visible, `renderer.restore()`
before the display link starts, in the same handler, so no frame is drawn at 1x1, and
`redraw_on_show` makes the first frame after it (`metal_frame`, or `step` before macOS 14) a
`force_render` one. Without it the window showed the front drawable kept through the trim until
something in it changed: after display sleep that was garbage (a Claude Code pane stayed
scrambled until a selection redrew it). 1480x920 pt window: 130 -> 62 MB minimized or covered,
back to the full size on the first frame after it shows.

## 2. Deprecation warnings allowed (`Cargo.toml`)

Why: cargo caps a registry crate's lints but shows a path crate's, and its cocoa calls printed
about 1200 deprecation warnings into every build. The change: `[lints.rust] deprecated =
"allow"`.

## 3. Punctuation keys also count as their US names (`src/events.rs`)

Why: GPUI names a key by what the layout types, so a ⌘ or ⌃ chord bound on a US punctuation key
matched nothing where the layout types something else there: on Turkish Q the key left of 1
types `"`, and ⌃` (Toggle Terminal) arrived as ctrl-" (the old app matched both names).

The change, in `parse_keystroke`: for a ⌘ or ⌃ chord without ⌥ on a punctuation key whose US
name (`us_name`, by key code, shifted as the keymap names it) differs from the key, `key_char` is
that name. GPUI's keymap already matches `key_char` under ⌘ and ⌃ alone (`should_match`), so the
chord as typed and the US one both match; gitviber-ui's keymap picks the typed one when both are
bound (Turkish ⌘- on the US = key zooms out). Not with ⌥, which that match drops: Turkish ⌥⌘ on the
US = key would have run ⌘=. On an ISO keyboard (`KBGetLayoutType`) macOS reports the key left of
1 as kVK_ISO_Section, so that one is the US ` key there. Letters and digits stay as typed (German
⌘Y, the US Z key, isn't ⌘Z). These chords had no `key_char` before. Test:
`events::gitviber_tests` (`cargo nextest run -p gpui-pre-macos gitviber`).

## 4. Frames paced by `CAMetalDisplayLink` on macOS 14+ (`src/window.rs`, `src/metal_frames.rs`)

Why: on macOS 26 the main thread waited about 33 ms per frame in `nextDrawable` after each
`CVDisplayLink` tick (gpui-pre-apple PATCH.md, change 5). Upstream fixed it after 0.3.9 (zed
#65472, 0373366); this is our own version of that design, without its `Arc` to `Rc` rework.

The change:
- `FrameSource`, chosen once per window: `Metal(Rc<MetalFrames>)` when
  `MetalFrameSource::is_available()` (macOS 14+), else `DisplayLink`, the `CVDisplayLink`
  registry as before. Older macOS keeps the old path unchanged.
- `start_display_link` (Metal): `renderer.restore()`, then a new link on the layer whose callback
  holds the window state weakly and runs `metal_frame`: hand the drawable to the renderer, run
  GPUI's frame callback outside the lock, take back an unused drawable.
- `stop_display_link` (Metal) invalidates the link instead of pausing it, so the synchronous
  draws (activation, live resize's `displayLayer:`) and a trimmed window's draw can use
  `nextDrawable`. Live resize makes a new link per resize step.
- Idle pause (`MetalFrames`): after an update in which GPUI neither drew, presented, nor asked for
  another frame, the link pauses, so an idle window takes no drawables and does no work.
  `frame_waker` and `schedule_frame` (no-ops on this platform before) resume it; the waker lives
  in `MacWindow` outside the state lock. A link replaced during an update counts as a wake, so
  that update doesn't pause the new one.
- Window drop invalidates the link.

With change 1: hidden → `stop_display_link` (link invalidated), then `trim`; visible →
`restore`, then a new link. `start_display_link` also restores, so a link never starts on a
trimmed layer.

Checked: `metal_frames::gitviber_tests` (pause only when GPUI neither drew nor asked again; a
wake or a link replaced during the update keeps it running). Frame time, idle CPU, resize, displays and
fullscreen need the running app.

## 5. The view takes first responder on a click (`src/window.rs`)

Why: GPUIView kept NSView's `acceptsFirstResponder` (NO), so a click never took the keys back
from a native view beside it (a browser tab's WKWebView, or the window itself once a focused page
went away without giving them back). Keys then reached GPUI only as key equivalents: bound keys
(↵, ⌘V) worked, typed letters went nowhere, in every field and terminal, until a restart.

The change: `acceptsFirstResponder` returns YES, so AppKit makes the clicked view first responder.

## 6. Cursor rects exclude visible sibling views above `GPUIView` (`src/window.rs`)

Why: `GPUIView`'s `resetCursorRects` registered a single cursor rect covering its entire `bounds`,
including areas covered by sibling native views layered above it (browser `WKWebView` hosts and
native media views). While the pointer is inside any cursor rect, AppKit keeps
`[NSApp _cursorRectCursor]` non-nil; WebKit's `PageClientImpl::setCursor` returns early whenever
`[NSApp _cursorRectCursor]` is non-nil, and `-[NSWindow disableCursorRects]` does not clear an
already-entered cursor rect, so CSS cursors (`cursor: pointer`, `text`, `grab`, resize cursors,
etc.) inside `WKWebView` never appeared.

The change, in `reset_cursor_rects`: collect the frames of non-hidden, non-transparent sibling
subviews positioned above `GPUIView` in its superview (`sibling_occluders`), subtract them from
`GPUIView`'s `bounds` (`subtract_rects`), and call `addCursorRect:cursor:` only for the uncovered
regions. When the pointer enters a sibling native view, it exits `GPUIView`'s cursor rect natively
and AppKit clears `_cursorRectCursor`; when it leaves back to GPUI chrome, it re-enters
`GPUIView`'s cursor rect and restores GPUI's cursor immediately. Tests: `window::gitviber_tests`
(`cargo nextest run -p gpui-pre-macos gitviber`).

## 7. Direct `accesskit_macos::Adapter` on `GPUIView` instead of `SubclassingAdapter` (`src/window.rs`)

Why: closing a secondary window (Settings, Pop-Out windows) aborted with `NSRangeException` inside
`-[_NSTouchBarFinderObservation invalidate]` → `removeObserver:forKeyPath:context:` (Zed #64819).
`accesskit_macos::SubclassingAdapter` dynamically subclassed the window's content view and restored
its ObjC `isa` class on drop, corrupting AppKit's KVO subclass (`NSKVONotifying_*`) used by
`_NSTouchBarFinder`.

The change (backport of Zed #65186): use `accesskit_macos::Adapter::new` directly on `GPUIView`
behind `Rc<RefCell<AccessKitState>>` and register `accessibilityChildren`,
`accessibilityFocusedUIElement`, and `accessibilityHitTest:` on `GPUIView` itself. Dropping the
window clears `accesskit` without ever mutating any `NSView`'s `isa` class.

## 8. Preserve `NSEventPhaseCancelled` as `TouchPhase::Cancelled` (`src/events.rs`)

Why: both `NSScrollWheel` and `NSEventTypeMagnify` collapsed `NSEventPhaseCancelled` into `_ =>
TouchPhase::Moved`, so interrupted trackpad swipes and pinches (window focus loss, palm rejection,
system gestures) never notified views to cancel and could leave gesture overlays stuck.

The change: map `NSEventPhase::NSEventPhaseCancelled => TouchPhase::Cancelled` in a shared
`touch_phase` helper used by `NSScrollWheel` and `NSEventTypeMagnify`, while keeping
`NSEventPhaseNone` (momentum packets) mapped to `TouchPhase::Moved` so vertical smooth scrolling
and scroll bounce continue uninterrupted. Test: `events::gitviber_tests`
(`cargo nextest run -p gpui-pre-macos gitviber`).

## 9. The app answers a termination AppKit asks for (`src/termination.rs`, `src/platform.rs`)

Why: the delegate had no `applicationShouldTerminate:`, so Dock → Quit, a log out, a restart, a
shutdown and another app's quit event ended the app at once. Its own quit (⌘Q) asks about unsaved
text and running commands first; these never did, and the text was gone.

The change: `applicationShouldTerminate:` answers `NSTerminateLater` and runs the callback set with
`termination::on_should_terminate`. The app then either quits (`Platform::quit`, which replies yes
to the waiting termination instead of calling `terminate:` again) or calls `termination::stay`,
which replies no. The app's own quit, and an app that sets no callback, terminate at once as
before. AppKit waits in a nested run loop, so the app must answer soon: GitViber says no as soon as
it has something to ask, asks outside of that loop, and gives up after a few seconds
(`crates/app/src/quit.rs`). That loop still drains the main queue, GPUI's executor included, as long
as `terminate:` itself wasn't sent from a main-queue block; only `Platform::quit` does that, and it
is answered at once. Tests: `termination::gitviber_tests`; checked with a bare AppKit program that
was sent quit events (`NSRunningApplication.terminate`) and answered no, then yes.
