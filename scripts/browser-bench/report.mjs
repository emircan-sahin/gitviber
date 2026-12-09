/**
 * Markdown report generator from raw benchmark JSON results.
 */

function fmtNum(n) {
  if (n == null || Number.isNaN(n)) return '—';
  return Number(n).toLocaleString('en-US', { maximumFractionDigits: 2 });
}

function fmtCompareLowerBetter(gv, chrome, label = 'lower') {
  if (!gv || !chrome) return '—';
  if (gv <= chrome) {
    return `**${(chrome / gv).toFixed(1)}× ${label}** (${fmtPctDelta(gv, chrome)})`;
  }
  return `${(gv / chrome).toFixed(1)}× higher (Chrome ${label})`;
}

function fmtPctDelta(gv, chrome) {
  if (!chrome) return '—';
  const diff = ((chrome - gv) / chrome) * 100;
  const sign = diff >= 0 ? '-' : '+';
  return `${sign}${Math.abs(diff).toFixed(1)}%`;
}

export function generateMarkdownReport(data) {
  const { meta, contextTax, snapshots, workflow, latency, resources, capabilities } = data;

  const gvStep = workflow.gitviberStepByStep;
  const gvBatch = workflow.gitviberBatch;
  const cdmWf = workflow.chromeMcp;

  const lines = [];
  lines.push('# GitViber Browser vs Chrome DevTools MCP — Head-to-Head Benchmark');
  lines.push('');
  lines.push(`- **Date:** ${meta.timestamp}`);
  lines.push(`- **Commit:** \`${meta.gitCommit}\` (\`${meta.gitBranch}\`)`);
  lines.push(`- **Machine:** ${meta.machine} (${meta.cpuModel}, ${meta.totalRamGb} GB RAM, macOS ${meta.osRelease})`);
  lines.push(`- **GitViber Binary:** \`${meta.gitviberBinary}\` (${meta.gitviberProfile})`);
  lines.push(`- **Chrome DevTools MCP:** v${meta.chromeMcpVersion} + ${meta.chromeVersion}`);
  lines.push(`- **Runs:** \`N = ${meta.runs}\` (median and p95 reported)`);
  lines.push(`- **Token Metric:** Exact UTF-8 chars, \`chars / 4\` (standard LLM estimate), and deterministic \`cl100k\`-style regex subword estimate.`);
  lines.push('');

  lines.push('## Headline Summary');
  lines.push('');
  lines.push('| Metric | GitViber Browser | Chrome DevTools MCP | Comparison |');
  lines.push('|---|---:|---:|---|');
  lines.push(
    `| **Upfront Context Tax** (when browser is used) | ${fmtNum(contextTax.gitviberSkill.tokensDiv4)} tok (${fmtNum(contextTax.gitviberSkill.chars)} chars) | ${fmtNum(contextTax.chromeMcpDefault.tokensDiv4)} tok (${fmtNum(contextTax.chromeMcpDefault.chars)} chars, ${contextTax.chromeMcpDefault.toolCount} tools) | ${fmtCompareLowerBetter(contextTax.gitviberSkill.tokensDiv4, contextTax.chromeMcpDefault.tokensDiv4, 'fewer tokens')} |`,
  );
  lines.push(
    `| **Idle Session Tax** (browser not invoked) | ${fmtNum(contextTax.gitviberAlwaysOnNote.tokensDiv4)} tok (pointer note) | ${fmtNum(contextTax.chromeMcpDefault.tokensDiv4)} tok (MCP schema always loaded) | ${fmtCompareLowerBetter(contextTax.gitviberAlwaysOnNote.tokensDiv4, contextTax.chromeMcpDefault.tokensDiv4, 'smaller')} |`,
  );
  lines.push(
    `| **Fixture A Snapshot** (200-row dashboard, default) | ${fmtNum(snapshots.fixtureA.gitviberInteractive.tokensDiv4)} tok (\`-i\`) / ${fmtNum(snapshots.fixtureA.gitviberDefault.tokensDiv4)} tok | ${fmtNum(snapshots.fixtureA.chromeMcpDefault.tokensDiv4)} tok | ${fmtCompareLowerBetter(snapshots.fixtureA.gitviberInteractive.tokensDiv4, snapshots.fixtureA.chromeMcpDefault.tokensDiv4, 'smaller')} (\`-i\`) |`,
  );
  lines.push(
    `| **8-Step Workflow Tokens** (step-by-step, median) | ${fmtNum(gvStep.totalTokensDiv4.median)} tok (${gvStep.callsPerRun} calls) | ${fmtNum(cdmWf.totalTokensDiv4.median)} tok (${cdmWf.callsPerRun} calls) | ${fmtCompareLowerBetter(gvStep.totalTokensDiv4.median, cdmWf.totalTokensDiv4.median, 'fewer tokens')} |`,
  );
  lines.push(
    `| **8-Step Workflow Tokens** (GitViber \`batch\`, median) | ${fmtNum(gvBatch.totalTokensDiv4.median)} tok (${gvBatch.callsPerRun} calls) | ${fmtNum(cdmWf.totalTokensDiv4.median)} tok (${cdmWf.callsPerRun} calls) | ${fmtCompareLowerBetter(gvBatch.totalTokensDiv4.median, cdmWf.totalTokensDiv4.median, 'fewer tokens')} |`,
  );
  lines.push(
    `| **8-Step Workflow Wall Time** (median / p95) | ${fmtNum(gvStep.totalMs.median)} ms / ${fmtNum(gvStep.totalMs.p95)} ms (step) · **${fmtNum(gvBatch.totalMs.median)} ms** (\`batch\`) | ${fmtNum(cdmWf.totalMs.median)} ms / ${fmtNum(cdmWf.totalMs.p95)} ms | ${fmtCompareLowerBetter(gvBatch.totalMs.median, cdmWf.totalMs.median, 'faster')} (\`batch\`) |`,
  );
  lines.push(
    `| **1 Tab Idle Physical Footprint** (total tree / WebKit delta) | ${fmtNum(resources.gitviber.oneTabIdle.totalFootprintMb)} MB total (${fmtNum(resources.gitviber.oneTabIdle.webkitFootprintMb)} MB WebKit) | ${fmtNum(resources.chromeHeaded.oneTabIdle.totalFootprintMb)} MB headed (${fmtNum(resources.chromeHeadless.oneTabIdle.totalFootprintMb)} MB headless) | ${fmtCompareLowerBetter(resources.gitviber.oneTabIdle.totalFootprintMb, resources.chromeHeaded.oneTabIdle.totalFootprintMb, 'lower RAM')} total vs headed Chrome |`,
  );
  lines.push(
    `| **5 Tabs Idle Physical Footprint / CPU** (5× Fixture A) | ${fmtNum(resources.gitviber.fiveTabsIdle.totalFootprintMb)} MB · ${fmtNum(resources.gitviber.fiveTabsIdle.avgCpuPct)}% CPU | ${fmtNum(resources.chromeHeaded.fiveTabsIdle.totalFootprintMb)} MB · ${fmtNum(resources.chromeHeaded.fiveTabsIdle.avgCpuPct)}% CPU (headed) | ${fmtCompareLowerBetter(resources.gitviber.fiveTabsIdle.totalFootprintMb, resources.chromeHeaded.fiveTabsIdle.totalFootprintMb, 'lower RAM')} |`,
  );
  lines.push(
    `| **5 Tabs Active Physical Footprint / CPU** (5× 60fps Canvas) | ${fmtNum(resources.gitviber.fiveTabsActive.totalFootprintMb)} MB · ${fmtNum(resources.gitviber.fiveTabsActive.avgCpuPct)}% CPU | ${fmtNum(resources.chromeHeaded.fiveTabsActive.totalFootprintMb)} MB · ${fmtNum(resources.chromeHeaded.fiveTabsActive.avgCpuPct)}% CPU (headed) | ${fmtCompareLowerBetter(resources.gitviber.fiveTabsActive.totalFootprintMb, resources.chromeHeaded.fiveTabsActive.totalFootprintMb, 'lower RAM')} · ${fmtCompareLowerBetter(resources.gitviber.fiveTabsActive.avgCpuPct, resources.chromeHeaded.fiveTabsActive.avgCpuPct, 'lower CPU')} |`,
  );
  lines.push('');

  lines.push('## 1. Token Budget');
  lines.push('');
  lines.push('### 1.1 Upfront Context Tax');
  lines.push('');
  lines.push('| Engine / Mode | Chars | ~Tokens (`chars/4`) | ~Tokens (`cl100k` est.) | Notes |');
  lines.push('|---|---:|---:|---:|---|');
  lines.push(`| GitViber always-on note (\`CLAUDE.md\` / \`AGENTS.md\`) | ${fmtNum(contextTax.gitviberAlwaysOnNote.chars)} | ${fmtNum(contextTax.gitviberAlwaysOnNote.tokensDiv4)} | ${fmtNum(contextTax.gitviberAlwaysOnNote.tokensCl100kEst)} | Paid when browser is *not* used |`);
  lines.push(`| GitViber Browser skill (\`help agent\` / \`SKILL.md\`) | ${fmtNum(contextTax.gitviberSkill.chars)} | ${fmtNum(contextTax.gitviberSkill.tokensDiv4)} | ${fmtNum(contextTax.gitviberSkill.tokensCl100kEst)} | Loaded on demand when skill activates |`);
  lines.push(`| Chrome DevTools MCP default (\`${contextTax.chromeMcpDefault.toolCount}\` tools) | ${fmtNum(contextTax.chromeMcpDefault.chars)} | ${fmtNum(contextTax.chromeMcpDefault.tokensDiv4)} | ${fmtNum(contextTax.chromeMcpDefault.tokensCl100kEst)} | Injected into every turn via MCP \`tools/list\` |`);
  if (contextTax.chromeMcpSlim) {
    lines.push(`| Chrome DevTools MCP \`--slim\` (\`${contextTax.chromeMcpSlim.toolCount}\` tools) | ${fmtNum(contextTax.chromeMcpSlim.chars)} | ${fmtNum(contextTax.chromeMcpSlim.tokensDiv4)} | ${fmtNum(contextTax.chromeMcpSlim.tokensCl100kEst)} | Navigation + eval + screenshot only (no a11y snapshot/click/fill) |`);
  }
  lines.push('');

  lines.push('### 1.2 Single Snapshot Size');
  lines.push('');
  lines.push('| Fixture | Mode | Chars | ~Tokens (`chars/4`) | ~Tokens (`cl100k` est.) |');
  lines.push('|---|---|---:|---:|---:|');
  lines.push(`| Fixture A (200-row dashboard) | GitViber \`snapshot -i\` (viewport + buffer) | ${fmtNum(snapshots.fixtureA.gitviberInteractive.chars)} | ${fmtNum(snapshots.fixtureA.gitviberInteractive.tokensDiv4)} | ${fmtNum(snapshots.fixtureA.gitviberInteractive.tokensCl100kEst)} |`);
  lines.push(`| Fixture A (200-row dashboard) | GitViber \`snapshot\` (default content + viewport) | ${fmtNum(snapshots.fixtureA.gitviberDefault.chars)} | ${fmtNum(snapshots.fixtureA.gitviberDefault.tokensDiv4)} | ${fmtNum(snapshots.fixtureA.gitviberDefault.tokensCl100kEst)} |`);
  lines.push(`| Fixture A (200-row dashboard) | GitViber \`snapshot --all -i\` (all 200 rows) | ${fmtNum(snapshots.fixtureA.gitviberAllInteractive.chars)} | ${fmtNum(snapshots.fixtureA.gitviberAllInteractive.tokensDiv4)} | ${fmtNum(snapshots.fixtureA.gitviberAllInteractive.tokensCl100kEst)} |`);
  lines.push(`| Fixture A (200-row dashboard) | Chrome DevTools MCP \`take_snapshot\` (full page) | ${fmtNum(snapshots.fixtureA.chromeMcpDefault.chars)} | ${fmtNum(snapshots.fixtureA.chromeMcpDefault.tokensDiv4)} | ${fmtNum(snapshots.fixtureA.chromeMcpDefault.tokensCl100kEst)} |`);
  lines.push(`| Fixture B (Form + Shadow DOM + Iframe) | GitViber \`snapshot -i\` | ${fmtNum(snapshots.fixtureB.gitviberInteractive.chars)} | ${fmtNum(snapshots.fixtureB.gitviberInteractive.tokensDiv4)} | ${fmtNum(snapshots.fixtureB.gitviberInteractive.tokensCl100kEst)} |`);
  lines.push(`| Fixture B (Form + Shadow DOM + Iframe) | GitViber \`snapshot\` | ${fmtNum(snapshots.fixtureB.gitviberDefault.chars)} | ${fmtNum(snapshots.fixtureB.gitviberDefault.tokensDiv4)} | ${fmtNum(snapshots.fixtureB.gitviberDefault.tokensCl100kEst)} |`);
  lines.push(`| Fixture B (Form + Shadow DOM + Iframe) | Chrome DevTools MCP \`take_snapshot\` | ${fmtNum(snapshots.fixtureB.chromeMcpDefault.chars)} | ${fmtNum(snapshots.fixtureB.chromeMcpDefault.tokensDiv4)} | ${fmtNum(snapshots.fixtureB.chromeMcpDefault.tokensCl100kEst)} |`);
  lines.push('');

  lines.push('### 1.3 Realistic 8-Step Workflow Tokens (Fixture A, N=' + meta.runs + ')');
  lines.push('');
  lines.push('Workflow: *open dashboard → snapshot → filter to `CMP-042` → open budget modal → fill budget + reason + check confirm → save & wait for toast → verify failed network (HTTP 400 guardrail) + console error → close tab.*');
  lines.push('');
  lines.push('Note: Chrome DevTools MCP is run in its **optimal** mode (`includeSnapshot: true` on filter & modal-open clicks to avoid extra snapshot round-trips, and `fill_form` to batch modal text fields).');
  lines.push('');
  lines.push('| Runner | Calls / Run | Median Chars | Median ~Tokens (`chars/4`) | p95 ~Tokens (`chars/4`) | Median ~Tokens (`cl100k` est.) |');
  lines.push('|---|---:|---:|---:|---:|---:|');
  lines.push(`| GitViber Browser (step-by-step) | ${gvStep.callsPerRun} | ${fmtNum(gvStep.totalChars.median)} | ${fmtNum(gvStep.totalTokensDiv4.median)} | ${fmtNum(gvStep.totalTokensDiv4.p95)} | ${fmtNum(gvStep.totalTokensCl100k.median)} |`);
  lines.push(`| GitViber Browser (\`batch\` fast path) | ${gvBatch.callsPerRun} | ${fmtNum(gvBatch.totalChars.median)} | ${fmtNum(gvBatch.totalTokensDiv4.median)} | ${fmtNum(gvBatch.totalTokensDiv4.p95)} | ${fmtNum(gvBatch.totalTokensCl100k.median)} |`);
  lines.push(`| Chrome DevTools MCP (optimal) | ${cdmWf.callsPerRun} | ${fmtNum(cdmWf.totalChars.median)} | ${fmtNum(cdmWf.totalTokensDiv4.median)} | ${fmtNum(cdmWf.totalTokensDiv4.p95)} | ${fmtNum(cdmWf.totalTokensCl100k.median)} |`);
  lines.push('');

  lines.push('## 2. Speed & Latency (N=' + meta.runs + ', ms)');
  lines.push('');
  lines.push('| Operation | GitViber Median (p95) | Chrome DevTools MCP Median (p95) | Notes |');
  lines.push('|---|---:|---:|---|');
  lines.push(`| Cold engine startup + first open + snapshot | ${fmtNum(latency.coldOpenAndSnapshot.gitviber.median)} ms (${fmtNum(latency.coldOpenAndSnapshot.gitviber.p95)} ms) | ${fmtNum(latency.coldOpenAndSnapshot.chromeMcp.median)} ms (${fmtNum(latency.coldOpenAndSnapshot.chromeMcp.p95)} ms) | Fresh process launch → ready → Fixture A snapshot |`);
  lines.push(`| Warm new tab + first snapshot | ${fmtNum(latency.warmOpenAndSnapshot.gitviber.median)} ms (${fmtNum(latency.warmOpenAndSnapshot.gitviber.p95)} ms) | ${fmtNum(latency.warmOpenAndSnapshot.chromeMcp.median)} ms (${fmtNum(latency.warmOpenAndSnapshot.chromeMcp.p95)} ms) | Engine already running (GitViber \`tab new -i\` vs MCP \`new_page\` + \`take_snapshot\`) |`);
  lines.push(`| Click / Fill / Verify round-trip | ${fmtNum(latency.actionRoundTrip.gitviber.median)} ms (${fmtNum(latency.actionRoundTrip.gitviber.p95)} ms) | ${fmtNum(latency.actionRoundTrip.chromeMcp.median)} ms (${fmtNum(latency.actionRoundTrip.chromeMcp.p95)} ms) | Filter input fill + click Edit Budget + modal ready |`);
  lines.push(`| Full 8-step workflow (step-by-step) | ${fmtNum(gvStep.totalMs.median)} ms (${fmtNum(gvStep.totalMs.p95)} ms) | ${fmtNum(cdmWf.totalMs.median)} ms (${fmtNum(cdmWf.totalMs.p95)} ms) | 1:1 sequential CLI/tool calls |`);
  lines.push(`| Full 8-step workflow (GitViber \`batch\`) | **${fmtNum(gvBatch.totalMs.median)} ms** (${fmtNum(gvBatch.totalMs.p95)} ms) | ${fmtNum(cdmWf.totalMs.median)} ms (${fmtNum(cdmWf.totalMs.p95)} ms) | 3 turns via \`open -i\` + \`batch -\` |`);
  lines.push('');

  lines.push('## 3. RAM & CPU Footprint (macOS Full Process Tree)');
  lines.push('');
  lines.push('Measured with Apple `/usr/bin/footprint` (**Physical Footprint**, MB — dirty + compressed RAM without double-counting shared OS frameworks) alongside `ps` **RSS** (MB) and steady-state **avg CPU%** across the entire process tree:');
  lines.push('- **GitViber Browser:** `browser-demo` (GPUI host) + all owned `com.apple.WebKit.WebContent`, `WebKit.Networking`, and `WebKit.GPU` XPC helper processes (attributed strictly per host PID via `launchctl print pid/<host>`, zero cross-process contamination). Because GitViber users already run GitViber as their git client, the **WebKit-only delta** is also shown.');
  lines.push('- **Chrome DevTools MCP:** `chrome-devtools-mcp` (Node.js) + `Google Chrome` (Browser) + all `Google Chrome Helper` (Renderer, GPU, Network, Utility) processes for the isolated `--user-data-dir`.');
  lines.push('');
  lines.push('| Scenario | GitViber Total Footprint (RSS) | GitViber WebKit Delta | GitViber CPU% | Chrome Headed Footprint (RSS) | Chrome Headed CPU% | Chrome Headless Footprint (RSS) | Chrome Headless CPU% |');
  lines.push('|---|---:|---:|---:|---:|---:|---:|---:|');

  const scenarios = [
    ['baseline', 'Baseline (0 tabs)'],
    ['oneTabIdle', '1 Tab Idle (Fixture A)'],
    ['oneTabActive', '1 Tab Active (60fps Canvas)'],
    ['fiveTabsActive', '5 Tabs Active (5× Canvas)'],
    ['fiveTabsIdle', '5 Tabs Idle (5× Fixture A)'],
  ];
  for (const [key, label] of scenarios) {
    const gv = resources.gitviber[key];
    const ch = resources.chromeHeaded[key];
    const hl = resources.chromeHeadless[key];
    lines.push(
      `| ${label} | ${fmtNum(gv.totalFootprintMb)} MB (${fmtNum(gv.totalRssMb)} MB) [${gv.procCount}p] | ${fmtNum(gv.webkitFootprintMb)} MB | ${fmtNum(gv.avgCpuPct)}% | ${fmtNum(ch.totalFootprintMb)} MB (${fmtNum(ch.totalRssMb)} MB) [${ch.procCount}p] | ${fmtNum(ch.avgCpuPct)}% | ${fmtNum(hl.totalFootprintMb)} MB (${fmtNum(hl.totalRssMb)} MB) [${hl.procCount}p] | ${fmtNum(hl.avgCpuPct)}% |`,
    );
  }
  if (resources.gitviberParked5Tabs) {
    const pk = resources.gitviberParked5Tabs;
    lines.push(
      `| 5 Tabs Active w/ Awake Cap (\`browserAgentDrawn=2\`) | ${fmtNum(pk.totalFootprintMb)} MB (${fmtNum(pk.totalRssMb)} MB) [${pk.procCount}p] | ${fmtNum(pk.webkitFootprintMb)} MB | ${fmtNum(pk.avgCpuPct)}% | N/A (Chrome throttles hidden tabs automatically) | — | N/A | — |`,
    );
  }
  lines.push('');

  lines.push('## 4. Capability & Quality Matrix (Verified Live on Fixtures)');
  lines.push('');
  lines.push('| Capability | GitViber Browser | Chrome DevTools MCP | Live Evidence |');
  lines.push('|---|---|---|---|');
  for (const row of capabilities) {
    lines.push(`| **${row.name}** | ${row.gitviber} | ${row.chromeMcp} | ${row.evidence} |`);
  }
  lines.push('');

  lines.push('## 5. Honest Assessment: Where Each Tool Wins');
  lines.push('');
  lines.push('### Where GitViber Browser Wins');
  lines.push('- **Dramatically lower token budget:** Zero always-on MCP tool schema tax (' + fmtNum(contextTax.gitviberAlwaysOnNote.tokensDiv4) + ' tok pointer vs ' + fmtNum(contextTax.chromeMcpDefault.tokensDiv4) + ' tok for ' + contextTax.chromeMcpDefault.toolCount + ' MCP tools), viewport-scoped interactive snapshots (`-i`), inline `+` revealed refs on click/fill (avoiding full-page re-snapshots), and `batch -` pipelining.');
  const oneIdleRatio = (resources.chromeHeaded.oneTabIdle.totalFootprintMb / resources.gitviber.oneTabIdle.totalFootprintMb).toFixed(1);
  const fiveIdleRatio = (resources.chromeHeaded.fiveTabsIdle.totalFootprintMb / resources.gitviber.fiveTabsIdle.totalFootprintMb).toFixed(1);
  const fiveActiveRamCmp = resources.gitviber.fiveTabsActive.totalFootprintMb <= resources.chromeHeaded.fiveTabsActive.totalFootprintMb
    ? `${(resources.chromeHeaded.fiveTabsActive.totalFootprintMb / resources.gitviber.fiveTabsActive.totalFootprintMb).toFixed(1)}× lower RAM`
    : `${(resources.gitviber.fiveTabsActive.totalFootprintMb / resources.chromeHeaded.fiveTabsActive.totalFootprintMb).toFixed(1)}× higher RAM`;
  const fiveActiveCpuCmp = resources.gitviber.fiveTabsActive.avgCpuPct <= resources.chromeHeaded.fiveTabsActive.avgCpuPct
    ? `${(resources.chromeHeaded.fiveTabsActive.avgCpuPct / Math.max(resources.gitviber.fiveTabsActive.avgCpuPct, 0.01)).toFixed(1)}× lower CPU`
    : `${(resources.gitviber.fiveTabsActive.avgCpuPct / Math.max(resources.chromeHeaded.fiveTabsActive.avgCpuPct, 0.01)).toFixed(1)}× higher CPU`;
  lines.push(`- **Lower memory & CPU overhead on macOS:** Native WKWebView shares macOS WebKit frameworks, quiesces idle offscreen sibling agent tabs, and skips spinning up a separate Chromium browser + Node.js MCP server (${oneIdleRatio}× lower RAM at 1 idle tab, ${fiveIdleRatio}× lower RAM at 5 idle tabs, ${fiveActiveRamCmp} and ${fiveActiveCpuCmp} at 5 active 60fps canvas tabs: ${fmtNum(resources.gitviber.fiveTabsActive.avgCpuPct)}% vs ${fmtNum(resources.chromeHeaded.fiveTabsActive.avgCpuPct)}% in headed Chrome).`);
  lines.push('- **Agent safety & ergonomics built in:** Native `--secret <ENV>` input redaction (never exposes secret values in argv/transcript/replies), human-in-the-loop private handoff (`tab show --reason --wait`), and automatic user-ownership detection.');
  lines.push('');
  lines.push('### Where Chrome DevTools MCP Wins (Genuine Strengths)');
  lines.push('- **Deep Chrome DevTools Protocol instrumentation:** Full performance traces (`performance_start_trace` / `performance_stop_trace` + Core Web Vitals insight analysis), V8 heap snapshots (`take_heapsnapshot`), CSS computed style inspection, and live DevTools logpoints.');
  lines.push('- **Built-in Lighthouse audits:** First-class `lighthouse_audit` tool for accessibility, SEO, best-practices, and performance scoring.');
  lines.push('- **Rich device/network/CPU emulation:** Built-in `emulate` supporting network throttling (`Slow 3G`/`Fast 4G`/offline), CPU throttling rates, geolocation spoofing, and custom headers.');
  lines.push('- **Reuse of the user’s signed-in Chrome profile:** `--autoConnect` attaches directly to a live Chrome instance with existing logins, extensions, and third-party sessions (whereas GitViber isolates agent tabs in private sessions and hands off logins via `tab show --wait`).');
  lines.push('- **Cross-platform Chromium engine parity:** Exact Blink/V8 rendering and JS engine behavior matching the majority desktop/mobile browser share.');
  lines.push('');

  lines.push('## 6. Reproducibility');
  lines.push('');
  lines.push('```sh');
  lines.push('# 1. Build GitViber browser-demo in release mode');
  lines.push('cargo build --release -p gitviber-browser --example browser-demo');
  lines.push('');
  lines.push('# 2. Run the full N=5 benchmark suite');
  lines.push('node scripts/browser-bench/run.mjs --runs 5');
  lines.push('```');
  lines.push('');

  return lines.join('\n');
}
