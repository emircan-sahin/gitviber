---
paths:
  - "crates/browser/**"
  - "scripts/linux.sh"
  - "scripts/linux-test.sh"
  - "packaging/**"
---

# Linux

- The Linux browser tab is being built in steps: read `docs/LINUX_BROWSER.md` (plan table, what's
  done) before touching `crates/browser/src/linux/` or `ui/tab/live.rs`.
- In the container WebKit needs `WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1` (bubblewrap can't
  make namespaces there). Tests only: the app never sets it.
- Test Linux from the Mac in the `gv-arch` OrbStack Docker container (x86_64 Arch): Xvfb +
  xdotool for X11, headless sway + wayvnc/vncdo for Wayland. Real GPU paths need a real machine.
- `scripts/linux-test.sh` builds and drives that container (image, up, build, x11, wayland,
  shot, click, type, key, log); its image is `packaging/linux-test/Dockerfile`.
- Chain a GUI check into one call (`x11 && click X Y && key Return && shot out.png`) and look at
  one final shot: each separate step is a turn that re-reads ~200K of context (2026-12-06 session:
  ~150 one-step GUI turns, ~30 screenshots).
