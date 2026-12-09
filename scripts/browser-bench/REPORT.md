# GitViber Browser vs Chrome DevTools MCP — Head-to-Head Benchmark

- **Date:** 2026-12-09T16:43:21.886Z
- **Commit:** `79e0428e` (`bench/chrome-vs-gitviber`)
- **Machine:** darwin/arm64 (Apple M2 Pro, 16 GB RAM, macOS 26.7.3)
- **GitViber Binary:** `target/release/examples/browser-demo` (release)
- **Chrome DevTools MCP:** v1.16.0 + Google Chrome 159.0.8154.58
- **Runs:** `N = 5` (median and p95 reported)
- **Token Metric:** Exact UTF-8 chars, `chars / 4` (standard LLM estimate), and deterministic `cl100k`-style regex subword estimate.

## Headline Summary

| Metric | GitViber Browser | Chrome DevTools MCP | Comparison |
|---|---:|---:|---|
| **Upfront Context Tax** (when browser is used) | 2,343 tok (9,372 chars) | 9,151 tok (36,604 chars, 37 tools) | **3.9× fewer tokens** (-74.4%) |
| **Idle Session Tax** (browser not invoked) | 92 tok (pointer note) | 9,151 tok (MCP schema always loaded) | **99.5× smaller** (-99.0%) |
| **Fixture A Snapshot** (200-row dashboard, default) | 784 tok (`-i`) / 2,928 tok | 15,000 tok | **19.1× smaller** (-94.8%) (`-i`) |
| **8-Step Workflow Tokens** (step-by-step, median) | 1,487 tok (12 calls) | 17,238 tok (11 calls) | **11.6× fewer tokens** (-91.4%) |
| **8-Step Workflow Tokens** (GitViber `batch`, median) | 1,199 tok (3 calls) | 17,238 tok (11 calls) | **14.4× fewer tokens** (-93.0%) |
| **8-Step Workflow Wall Time** (median / p95) | 923.52 ms / 1,018.19 ms (step) · **842.44 ms** (`batch`) | 1,569.7 ms / 1,585.37 ms | **1.9× faster** (-46.3%) (`batch`) |
| **1 Tab Idle Physical Footprint** (total tree / WebKit delta) | 143.81 MB total (84.92 MB WebKit) | 321.89 MB headed (303.89 MB headless) | **2.2× lower RAM** (-55.3%) total vs headed Chrome |
| **5 Tabs Idle Physical Footprint / CPU** (5× Fixture A) | 333.41 MB · 0.84% CPU | 879.1 MB · 0.7% CPU (headed) | **2.6× lower RAM** (-62.1%) |
| **5 Tabs Active Physical Footprint / CPU** (5× 60fps Canvas) | 308.14 MB · 26.36% CPU | 775.99 MB · 72.82% CPU (headed) | **2.5× lower RAM** (-60.3%) · **2.8× lower CPU** (-63.8%) |

## 1. Token Budget

### 1.1 Upfront Context Tax

| Engine / Mode | Chars | ~Tokens (`chars/4`) | ~Tokens (`cl100k` est.) | Notes |
|---|---:|---:|---:|---|
| GitViber always-on note (`CLAUDE.md` / `AGENTS.md`) | 365 | 92 | 101 | Paid when browser is *not* used |
| GitViber Browser skill (`help agent` / `SKILL.md`) | 9,372 | 2,343 | 2,979 | Loaded on demand when skill activates |
| Chrome DevTools MCP default (`37` tools) | 36,604 | 9,151 | 11,259 | Injected into every turn via MCP `tools/list` |
| Chrome DevTools MCP `--slim` (`3` tools) | 1,201 | 301 | 412 | Navigation + eval + screenshot only (no a11y snapshot/click/fill) |

### 1.2 Single Snapshot Size

| Fixture | Mode | Chars | ~Tokens (`chars/4`) | ~Tokens (`cl100k` est.) |
|---|---|---:|---:|---:|
| Fixture A (200-row dashboard) | GitViber `snapshot -i` (viewport + buffer) | 3,136 | 784 | 1,249 |
| Fixture A (200-row dashboard) | GitViber `snapshot` (default content + viewport) | 11,711 | 2,928 | 3,892 |
| Fixture A (200-row dashboard) | GitViber `snapshot --all -i` (all 200 rows) | 16,156 | 4,039 | 6,373 |
| Fixture A (200-row dashboard) | Chrome DevTools MCP `take_snapshot` (full page) | 60,000 | 15,000 | 25,325 |
| Fixture B (Form + Shadow DOM + Iframe) | GitViber `snapshot -i` | 374 | 94 | 153 |
| Fixture B (Form + Shadow DOM + Iframe) | GitViber `snapshot` | 797 | 200 | 282 |
| Fixture B (Form + Shadow DOM + Iframe) | Chrome DevTools MCP `take_snapshot` | 1,166 | 292 | 402 |

### 1.3 Realistic 8-Step Workflow Tokens (Fixture A, N=5)

Workflow: *open dashboard → snapshot → filter to `CMP-042` → open budget modal → fill budget + reason + check confirm → save & wait for toast → verify failed network (HTTP 400 guardrail) + console error → close tab.*

Note: Chrome DevTools MCP is run in its **optimal** mode (`includeSnapshot: true` on filter & modal-open clicks to avoid extra snapshot round-trips, and `fill_form` to batch modal text fields).

| Runner | Calls / Run | Median Chars | Median ~Tokens (`chars/4`) | p95 ~Tokens (`chars/4`) | Median ~Tokens (`cl100k` est.) |
|---|---:|---:|---:|---:|---:|
| GitViber Browser (step-by-step) | 12 | 5,929 | 1,487 | 1,487 | 2,304 |
| GitViber Browser (`batch` fast path) | 3 | 4,791 | 1,199 | 1,199 | 1,839 |
| Chrome DevTools MCP (optimal) | 11 | 68,934 | 17,238 | 17,238 | 27,754 |

## 2. Speed & Latency (N=5, ms)

| Operation | GitViber Median (p95) | Chrome DevTools MCP Median (p95) | Notes |
|---|---:|---:|---|
| Cold engine startup + first open + snapshot | 536.77 ms (593.45 ms) | 996.02 ms (1,028.07 ms) | Fresh process launch → ready → Fixture A snapshot |
| Warm new tab + first snapshot | 152.62 ms (154.66 ms) | 256.08 ms (261.49 ms) | Engine already running (GitViber `tab new -i` vs MCP `new_page` + `take_snapshot`) |
| Click / Fill / Verify round-trip | 250.7 ms (270.07 ms) | 612.32 ms (618.15 ms) | Filter input fill + click Edit Budget + modal ready |
| Full 8-step workflow (step-by-step) | 923.52 ms (1,018.19 ms) | 1,569.7 ms (1,585.37 ms) | 1:1 sequential CLI/tool calls |
| Full 8-step workflow (GitViber `batch`) | **842.44 ms** (872.13 ms) | 1,569.7 ms (1,585.37 ms) | 3 turns via `open -i` + `batch -` |

## 3. RAM & CPU Footprint (macOS Full Process Tree)

Measured with Apple `/usr/bin/footprint` (**Physical Footprint**, MB — dirty + compressed RAM without double-counting shared OS frameworks) alongside `ps` **RSS** (MB) and steady-state **avg CPU%** across the entire process tree:
- **GitViber Browser:** `browser-demo` (GPUI host) + all owned `com.apple.WebKit.WebContent`, `WebKit.Networking`, and `WebKit.GPU` XPC helper processes (attributed strictly per host PID via `launchctl print pid/<host>`, zero cross-process contamination). Because GitViber users already run GitViber as their git client, the **WebKit-only delta** is also shown.
- **Chrome DevTools MCP:** `chrome-devtools-mcp` (Node.js) + `Google Chrome` (Browser) + all `Google Chrome Helper` (Renderer, GPU, Network, Utility) processes for the isolated `--user-data-dir`.

| Scenario | GitViber Total Footprint (RSS) | GitViber WebKit Delta | GitViber CPU% | Chrome Headed Footprint (RSS) | Chrome Headed CPU% | Chrome Headless Footprint (RSS) | Chrome Headless CPU% |
|---|---:|---:|---:|---:|---:|---:|---:|
| Baseline (0 tabs) | 51.89 MB (73.86 MB) [2p] | 0 MB | 0.02% | 47 MB (89.94 MB) [1p] | 0.02% | 47 MB (90.23 MB) [1p] | 0.02% |
| 1 Tab Idle (Fixture A) | 143.81 MB (194.52 MB) [5p] | 84.92 MB | 0% | 321.89 MB (840.33 MB) [8p] | 0.31% | 303.89 MB (836.89 MB) [8p] | 0.46% |
| 1 Tab Active (60fps Canvas) | 151.84 MB (193.95 MB) [5p] | 92.95 MB | 18.41% | 384.89 MB (862.42 MB) [8p] | 15.39% | 343.91 MB (857.97 MB) [8p] | 9.79% |
| 5 Tabs Active (5× Canvas) | 308.14 MB (348.61 MB) [9p] | 248.25 MB | 26.36% | 775.99 MB (1,462.17 MB) [14p] | 72.82% | 583.97 MB (1,406.17 MB) [14p] | 46.7% |
| 5 Tabs Idle (5× Fixture A) | 333.41 MB (396.64 MB) [9p] | 247.52 MB | 0.84% | 879.1 MB (1,645.47 MB) [14p] | 0.7% | 700.99 MB (1,286.91 MB) [14p] | 1.74% |
| 5 Tabs Active w/ Awake Cap (`browserAgentDrawn=2`) | 299.19 MB (336.23 MB) [9p] | 238.33 MB | 19% | N/A (Chrome throttles hidden tabs automatically) | — | N/A | — |

## 4. Capability & Quality Matrix (Verified Live on Fixtures)

| Capability | GitViber Browser | Chrome DevTools MCP | Live Evidence |
|---|---|---|---|
| **Open Shadow DOM input (`isTrusted`)** | Pass (`isTrusted: true`) | Pass (`isTrusted: true`) | Both pierce open shadow roots with trusted events (GitViber `ref=e1`, MCP `uid=27_4`). |
| **Same-origin Iframe fill & click** | Pass | Pass | GitViber: refs=e3/e4, applied=true; MCP: uids=27_11/27_12, applied=true. |
| **Inline Action Feedback (`+ revealed` refs)** | Pass (81 tok) | No (needs full snapshot: 371 tok) | Clicking "More Actions" in GitViber returns `+` refs (321 chars) allowing immediate chained click; MCP default click returns no new UIDs (35 chars) so requires `includeSnapshot: true` (1483 chars). |
| **Secret / Password Redaction** | Pass (`--secret <ENV>`) | No (plaintext in tool args) | GitViber `fill --secret BENCH_API_KEY` filled 24-char secret while masking reply as `[secret $BENCH_API_KEY]`; MCP `fill` requires literal plaintext `value` in JSON-RPC call args. |
| **Per-Tab Session / Cookie Isolation** | Pass (isolated by default per tab) | Pass (opt-in `isolatedContext`) | GitViber tab `alice` signed in vs tab `bob` saw `Not signed in`; MCP `isolatedContext: "bob"` saw `Not signed in`. |
| **Human Privacy Handoff (`--wait` read lock)** | Pass (`tab show --reason --wait`) | No | GitViber brings tab forward in private mode (blocks agent reads/actions/network recording until user clicks "Done — give back"); MCP has no read-lock handoff primitive. |
| **Background / Unfocused Window Reliability** | Pass | Pass | All N-run workflows and Fixture B/C tests ran to 100% completion while both windows remained unfocused in background. |
| **DevTools Traces, Heap Snapshots & Lighthouse** | No (console + network only) | Pass (native CDP tools) | Chrome DevTools MCP exposes `performance_start_trace`, `performance_analyze_insight`, `take_heapsnapshot`, `lighthouse_audit`, and `emulate` (CPU/network throttling). |
| **Reuse Signed-in User Chrome Profile** | No (isolated private sessions + `tab show --wait`) | Pass (`--autoConnect`) | MCP `--autoConnect` attaches to the user’s live Chrome 144+ session with existing logins and extensions. |

## 5. Honest Assessment: Where Each Tool Wins

### Where GitViber Browser Wins
- **Dramatically lower token budget:** Zero always-on MCP tool schema tax (92 tok pointer vs 9,151 tok for 37 MCP tools), viewport-scoped interactive snapshots (`-i`), inline `+` revealed refs on click/fill (avoiding full-page re-snapshots), and `batch -` pipelining.
- **Lower memory & CPU overhead on macOS:** Native WKWebView shares macOS WebKit frameworks, quiesces idle offscreen sibling agent tabs, and skips spinning up a separate Chromium browser + Node.js MCP server (2.2× lower RAM at 1 idle tab, 2.6× lower RAM at 5 idle tabs, 2.5× lower RAM and 2.8× lower CPU at 5 active 60fps canvas tabs: 26.36% vs 72.82% in headed Chrome).
- **Agent safety & ergonomics built in:** Native `--secret <ENV>` input redaction (never exposes secret values in argv/transcript/replies), human-in-the-loop private handoff (`tab show --reason --wait`), and automatic user-ownership detection.

### Where Chrome DevTools MCP Wins (Genuine Strengths)
- **Deep Chrome DevTools Protocol instrumentation:** Full performance traces (`performance_start_trace` / `performance_stop_trace` + Core Web Vitals insight analysis), V8 heap snapshots (`take_heapsnapshot`), CSS computed style inspection, and live DevTools logpoints.
- **Built-in Lighthouse audits:** First-class `lighthouse_audit` tool for accessibility, SEO, best-practices, and performance scoring.
- **Rich device/network/CPU emulation:** Built-in `emulate` supporting network throttling (`Slow 3G`/`Fast 4G`/offline), CPU throttling rates, geolocation spoofing, and custom headers.
- **Reuse of the user’s signed-in Chrome profile:** `--autoConnect` attaches directly to a live Chrome instance with existing logins, extensions, and third-party sessions (whereas GitViber isolates agent tabs in private sessions and hands off logins via `tab show --wait`).
- **Cross-platform Chromium engine parity:** Exact Blink/V8 rendering and JS engine behavior matching the majority desktop/mobile browser share.

## 6. Reproducibility

```sh
# 1. Build GitViber browser-demo in release mode
cargo build --release -p gitviber-browser --example browser-demo

# 2. Run the full N=5 benchmark suite
node scripts/browser-bench/run.mjs --runs 5
```
