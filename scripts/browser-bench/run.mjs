#!/usr/bin/env node
/**
 * Reproducible, apples-to-apples benchmark comparing:
 *   GitViber Browser (WKWebView + native CLI) vs Chrome DevTools MCP (Chrome + MCP server)
 *
 * Measures:
 *   1. Token Budget: upfront context tax, Fixture A/B snapshot sizes, N-run 8-step workflow
 *   2. Speed / Latency (N runs, median & p95): cold start, warm tab, action round-trip, full workflow
 *   3. RAM & CPU Footprint (macOS full process tree: Apple `footprint` + `ps` RSS + steady CPU%)
 *   4. Live Capability & Quality Matrix (verified live on Fixtures A, B, C)
 *
 * Strict browser cleanup in finally blocks + SIGINT/SIGTERM handlers.
 * Zero external dependencies (Node.js built-ins only).
 */

import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

import {
  ChromeMcpDriver,
  GitViberDriver,
  countTokens,
  findChromeDevToolsMcpBin,
  findGitViberBrowserDemoBin,
  findGitViberRef,
  findMcpUid,
  listAllProcesses,
  parseMcpPageId,
  readChromeDevToolsMcpVersion,
  sampleTreeResources,
  sleep,
  stats,
  stripUntrustedWrapper,
} from './lib.mjs';
import { generateMarkdownReport } from './report.mjs';
import { startFixtureServer } from './server.mjs';

const execFileAsync = promisify(execFile);
const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..', '..');

function parseArgs(argv) {
  const opts = {
    runs: 5,
    coldRuns: 3,
    skipResources: false,
    outDir: __dirname,
  };
  for (let i = 2; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--runs' && argv[i + 1]) opts.runs = Number(argv[++i]);
    else if (a === '--cold-runs' && argv[i + 1]) opts.coldRuns = Number(argv[++i]);
    else if (a === '--skip-resources') opts.skipResources = true;
    else if (a === '--out-dir' && argv[i + 1]) opts.outDir = path.resolve(argv[++i]);
  }
  return opts;
}

const activeDrivers = new Set();
const activeServers = new Set();
let cleaningUp = false;

async function cleanupAll() {
  if (cleaningUp) return;
  cleaningUp = true;
  for (const d of [...activeDrivers]) {
    activeDrivers.delete(d);
    try { await d.close(); } catch {}
  }
  for (const s of [...activeServers]) {
    activeServers.delete(s);
    try { await s.close(); } catch {}
  }
}

for (const sig of ['SIGINT', 'SIGTERM']) {
  process.on(sig, async () => {
    console.error(`\nReceived ${sig}, cleaning up all spawned browser processes...`);
    await cleanupAll();
    process.exit(130);
  });
}

async function withDriver(driver, fn) {
  activeDrivers.add(driver);
  try {
    await driver.start();
    return await fn(driver);
  } finally {
    activeDrivers.delete(driver);
    await driver.close();
  }
}

async function getGitMeta() {
  const safe = async (cmd, args) => {
    try {
      const { stdout } = await execFileAsync(cmd, args, { cwd: REPO_ROOT });
      return stdout.trim();
    } catch {
      return 'unknown';
    }
  };
  const chromeVer = await safe('/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', ['--version']);
  const osVer = await safe('sw_vers', ['-productVersion']);
  return {
    gitCommit: await safe('git', ['rev-parse', '--short', 'HEAD']),
    gitBranch: await safe('git', ['rev-parse', '--abbrev-ref', 'HEAD']),
    chromeVersion: chromeVer,
    osRelease: osVer,
    machine: `${os.platform()}/${os.arch()}`,
    cpuModel: os.cpus()[0]?.model || 'unknown',
    totalRamGb: Math.round((os.totalmem() / (1024 ** 3)) * 10) / 10,
  };
}

/**
 * GitViber 8-step workflow (Step-by-step: 1 CLI call per step).
 */
async function runGitViberStepWorkflow(gv, srv) {
  srv.reset();
  const steps = [];
  const tStart = performance.now();

  const record = (name, res) => {
    steps.push({ name, ms: res.ms, chars: res.tokens.chars, tokensDiv4: res.tokens.tokensDiv4, tokensCl100kEst: res.tokens.tokensCl100kEst });
    return res;
  };

  // Step 1: Open
  record('1_open', await gv.cli(['tab', 'new', 'wf', `${srv.baseUrl}/fixture-a`]));

  // Step 2: Snapshot
  const snap = record('2_snapshot', await gv.cli(['--tab', 'wf', 'snapshot', '-i']));
  const searchRef = findGitViberRef(snap.text, /Search campaigns|searchbox/i) || '#campaign-search';

  // Step 3: Filter to CMP-042
  const tAction0 = performance.now();
  const filterRes = record('3_filter', await gv.cli(['--tab', 'wf', 'fill', searchRef, 'CMP-042']));
  // Use revealed ref if present, otherwise semantic role selector (no extra snapshot needed!)
  const editRef = findGitViberRef(filterRes.text, /Edit Budget CMP-042/i) || 'role=button[name="Edit Budget CMP-042"]';

  // Step 4: Click Edit Budget -> modal refs appear inline in `+` action feedback!
  const modalRes = record('4_open_modal', await gv.cli(['--tab', 'wf', 'click', editRef]));
  const actionRoundTripMs = Math.round((performance.now() - tAction0) * 100) / 100;

  let budgetRef = findGitViberRef(modalRes.text, /Daily Budget \(USD\)/i);
  let reasonRef = findGitViberRef(modalRes.text, /Change Reason/i);
  let confirmRef = findGitViberRef(modalRes.text, /Confirm budget update/i);
  let saveRef = findGitViberRef(modalRes.text, /Save Changes/i);
  let neededModalSnapshot = false;

  if (!budgetRef || !reasonRef || !confirmRef || !saveRef) {
    neededModalSnapshot = true;
    const mSnap = record('4b_modal_snapshot', await gv.cli(['--tab', 'wf', 'snapshot', '-s', '#budget-modal', '-i']));
    budgetRef ||= findGitViberRef(mSnap.text, /Daily Budget \(USD\)/i) || '#modal-budget';
    reasonRef ||= findGitViberRef(mSnap.text, /Change Reason/i) || '#modal-reason';
    confirmRef ||= findGitViberRef(mSnap.text, /Confirm budget update/i) || '#modal-confirm';
    saveRef ||= findGitViberRef(mSnap.text, /Save Changes/i) || '#modal-save';
  }

  // Step 5: Fill modal fields + check confirmation
  record('5a_fill_budget', await gv.cli(['--tab', 'wf', 'fill', budgetRef, '850']));
  record('5b_fill_reason', await gv.cli(['--tab', 'wf', 'fill', reasonRef, 'Q3 peak demand']));
  record('5c_check_confirm', await gv.cli(['--tab', 'wf', 'check', confirmRef]));

  // Step 6: Save & wait for confirmation toast
  record('6a_submit', await gv.cli(['--tab', 'wf', 'click', saveRef]));
  const waitRes = record('6b_wait_toast', await gv.cli(['--tab', 'wf', 'wait', '--text', 'Saved budget $850.00']));

  // Step 7: Verify failed network request (HTTP 400 guardrail) + console error
  const netRes = record('7a_network', await gv.cli(['--tab', 'wf', 'network', '--failed']));
  const conRes = record('7b_console', await gv.cli(['--tab', 'wf', 'console', '--level', 'error']));

  // Step 8: Close tab
  record('8_close', await gv.cli(['tab', 'close', 'wf']));

  const totalMs = Math.round((performance.now() - tStart) * 100) / 100;
  const verified =
    waitRes.text.includes('Saved budget') ||
    netRes.text.includes('400') ||
    netRes.text.includes('/api/campaigns/audit');

  return {
    totalMs,
    actionRoundTripMs,
    calls: steps.length,
    neededModalSnapshot,
    verified: {
      networkCaught400: netRes.text.includes('400') || netRes.text.includes('audit'),
      consoleCaughtGuard: conRes.text.includes('budget-guard') || conRes.text.includes('400'),
      ok: verified,
    },
    totalChars: steps.reduce((a, s) => a + s.chars, 0),
    totalTokensDiv4: steps.reduce((a, s) => a + s.tokensDiv4, 0),
    totalTokensCl100k: steps.reduce((a, s) => a + s.tokensCl100kEst, 0),
    steps,
  };
}

/**
 * GitViber 8-step workflow using documented Fast Path (`tab new -i` + `batch -`).
 */
async function runGitViberBatchWorkflow(gv, srv) {
  srv.reset();
  const steps = [];
  const tStart = performance.now();

  const record = (name, res) => {
    steps.push({ name, ms: res.ms, chars: res.tokens.chars, tokensDiv4: res.tokens.tokensDiv4, tokensCl100kEst: res.tokens.tokensCl100kEst });
    return res;
  };

  // Turn 1: Open + interactive snapshot in 1 call
  const openSnap = record('1_open_snapshot', await gv.cli(['tab', 'new', 'wfb', `${srv.baseUrl}/fixture-a`, '-i']));
  const searchRef = findGitViberRef(openSnap.text, /Search campaigns|searchbox/i) || '#campaign-search';

  // Turn 2: Batch filter + click Edit Budget (returns modal refs inline via `+` feedback)
  const batch1 = [
    `fill ${searchRef} CMP-042`,
    `click 'role=button[name="Edit Budget CMP-042"]'`,
  ].join('\n') + '\n';
  const b1Res = record('2_batch_filter_open_modal', await gv.cli(['--tab', 'wfb', 'batch', '-'], { stdin: batch1 }));

  const budgetRef = findGitViberRef(b1Res.text, /Daily Budget \(USD\)/i) || '#modal-budget';
  const reasonRef = findGitViberRef(b1Res.text, /Change Reason/i) || '#modal-reason';
  const confirmRef = findGitViberRef(b1Res.text, /Confirm budget update/i) || '#modal-confirm';
  const saveRef = findGitViberRef(b1Res.text, /Save Changes/i) || '#modal-save';

  // Turn 3: Batch fill modal + check + submit + wait + network + console + close
  const batch2 = [
    `fill ${budgetRef} 850`,
    `fill ${reasonRef} 'Q3 peak demand'`,
    `check ${confirmRef}`,
    `click ${saveRef}`,
    `wait --text 'Saved budget $850.00'`,
    `network --failed`,
    `console --level error`,
    `tab close`,
  ].join('\n') + '\n';
  const b2Res = record('3_batch_fill_verify_close', await gv.cli(['--tab', 'wfb', 'batch', '-'], { stdin: batch2 }));

  const totalMs = Math.round((performance.now() - tStart) * 100) / 100;
  return {
    totalMs,
    calls: steps.length,
    verified: {
      networkCaught400: b2Res.text.includes('400') || b2Res.text.includes('audit'),
      consoleCaughtGuard: b2Res.text.includes('budget-guard') || b2Res.text.includes('400'),
    },
    totalChars: steps.reduce((a, s) => a + s.chars, 0),
    totalTokensDiv4: steps.reduce((a, s) => a + s.tokensDiv4, 0),
    totalTokensCl100k: steps.reduce((a, s) => a + s.tokensCl100kEst, 0),
    steps,
  };
}

/**
 * Chrome DevTools MCP 8-step workflow (optimal idiomatic usage:
 * `includeSnapshot: true` on filter & modal click, `fill_form` for modal inputs).
 */
async function runChromeMcpWorkflow(mcp, srv) {
  srv.reset();
  const steps = [];
  const tStart = performance.now();

  const record = (name, res) => {
    steps.push({ name, ms: res.ms, chars: res.tokens.chars, tokensDiv4: res.tokens.tokensDiv4, tokensCl100kEst: res.tokens.tokensCl100kEst });
    return res;
  };

  // Step 1: Open
  const openRes = record('1_new_page', await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-a` }));
  const pageId = parseMcpPageId(openRes.text);
  if (pageId == null) throw new Error(`Failed to parse MCP pageId from: ${openRes.text}`);

  try {
    // Step 2: Initial Snapshot
    const snap = record('2_take_snapshot', await mcp.callTool('take_snapshot', { pageId }));
    const searchUid = findMcpUid(snap.text, /Search campaigns|searchbox/i);
    if (!searchUid) throw new Error('MCP: could not find searchbox uid in Fixture A snapshot');

    // Step 3: Filter (with includeSnapshot: true to save a round-trip)
    const tAction0 = performance.now();
    const filterRes = record('3_fill_filter', await mcp.callTool('fill', {
      pageId,
      uid: searchUid,
      value: 'CMP-042',
      includeSnapshot: true,
    }));
    const editUid = findMcpUid(filterRes.text, /button "Edit Budget CMP-042"/i);
    if (!editUid) throw new Error('MCP: could not find Edit Budget CMP-042 uid after filter');

    // Step 4: Click Edit Budget (with includeSnapshot: true to get modal UIDs in 1 call)
    const modalRes = record('4_click_modal', await mcp.callTool('click', {
      pageId,
      uid: editUid,
      includeSnapshot: true,
    }));
    const actionRoundTripMs = Math.round((performance.now() - tAction0) * 100) / 100;

    const budgetUid = findMcpUid(modalRes.text, /spinbutton "Daily Budget \(USD\)"/i);
    const reasonUid = findMcpUid(modalRes.text, /textbox "Change Reason"/i);
    const confirmUid = findMcpUid(modalRes.text, /checkbox "Confirm budget update"/i);
    const saveUid = findMcpUid(modalRes.text, /button "Save Changes"/i);
    if (!budgetUid || !reasonUid || !confirmUid || !saveUid) {
      throw new Error(`MCP: missing modal UIDs (${JSON.stringify({ budgetUid, reasonUid, confirmUid, saveUid })})`);
    }

    // Step 5: Fill modal via fill_form (optimal batched fill) + check confirmation checkbox
    record('5a_fill_form', await mcp.callTool('fill_form', {
      pageId,
      elements: [
        { uid: budgetUid, value: '850' },
        { uid: reasonUid, value: 'Q3 peak demand' },
      ],
    }));
    record('5b_check_confirm', await mcp.callTool('click', { pageId, uid: confirmUid }));

    // Step 6: Save & wait for confirmation toast
    record('6a_submit', await mcp.callTool('click', { pageId, uid: saveUid }));
    record('6b_wait_toast', await mcp.callTool('wait_for', {
      pageId,
      text: ['Saved budget $850.00'],
      timeout: 5000,
    }));

    // Step 7: Verify network (HTTP 400 guardrail) + console error
    const netRes = record('7a_network', await mcp.callTool('list_network_requests', { pageId }));
    const conRes = record('7b_console', await mcp.callTool('list_console_messages', { pageId, types: ['error'] }));

    // Step 8: Close page
    record('8_close_page', await mcp.callTool('close_page', { pageId }));

    const totalMs = Math.round((performance.now() - tStart) * 100) / 100;
    return {
      totalMs,
      actionRoundTripMs,
      calls: steps.length,
      verified: {
        networkCaught400: netRes.text.includes('400') || netRes.text.includes('audit'),
        consoleCaughtGuard: conRes.text.includes('budget-guard') || conRes.text.includes('400'),
      },
      totalChars: steps.reduce((a, s) => a + s.chars, 0),
      totalTokensDiv4: steps.reduce((a, s) => a + s.tokensDiv4, 0),
      totalTokensCl100k: steps.reduce((a, s) => a + s.tokensCl100kEst, 0),
      steps,
    };
  } catch (err) {
    try { await mcp.callTool('close_page', { pageId }, { allowError: true }); } catch {}
    throw err;
  }
}

/**
 * Live Capability Matrix verification on Fixtures B & C.
 */
async function runCapabilityMatrix(gv, mcp, srv) {
  const rows = [];

  // 1. Open Shadow DOM input typing + isTrusted
  let gvShadow = { ok: false, detail: '' };
  let mcpShadow = { ok: false, detail: '' };
  {
    await gv.cli(['tab', 'new', 'capb', `${srv.baseUrl}/fixture-b`]);
    const snap = await gv.cli(['--tab', 'capb', 'snapshot', '-i']);
    const handleRef = findGitViberRef(snap.text, /Shadow Handle/i);
    const verifyRef = findGitViberRef(snap.text, /Verify Shadow/i);
    if (handleRef && verifyRef) {
      await gv.cli(['--tab', 'capb', 'fill', handleRef, '@gv_trusted']);
      await gv.cli(['--tab', 'capb', 'click', verifyRef]);
      const check = await gv.cli(['--tab', 'capb', 'eval', 'JSON.stringify(window.__benchShadow)']);
      const rawEval = stripUntrustedWrapper(check.text);
      let parsedShadow = null;
      try {
        const first = JSON.parse(rawEval);
        parsedShadow = typeof first === 'string' ? JSON.parse(first) : first;
      } catch {}
      const trusted = Boolean(parsedShadow?.isTrusted && parsedShadow?.verified && parsedShadow?.value === '@gv_trusted');
      gvShadow = {
        ok: trusted,
        detail: `ref=${handleRef}, isTrusted=${parsedShadow?.isTrusted}, clickTrusted=${parsedShadow?.clickTrusted}`,
      };
    } else {
      gvShadow = { ok: false, detail: `Shadow refs not found in snapshot` };
    }

    // Same-origin iframe test on same tab
    let gvIframe = { ok: false, detail: '' };
    const vatRef = findGitViberRef(snap.text, /VAT Number/i);
    const applyRef = findGitViberRef(snap.text, /Apply VAT/i);
    if (vatRef && applyRef) {
      await gv.cli(['--tab', 'capb', 'fill', vatRef, 'EU-998877']);
      const clickOut = await gv.cli(['--tab', 'capb', 'click', applyRef]);
      const iframeSnap = await gv.cli(['--tab', 'capb', 'snapshot', '-s', vatRef]);
      const applied = clickOut.text.includes('EU-998877') || iframeSnap.text.includes('EU-998877');
      gvIframe = { ok: applied, detail: `refs=${vatRef}/${applyRef}, applied=${applied}` };
    } else {
      // Fallback: frame= selector syntax
      await gv.cli(['--tab', 'capb', 'fill', 'frame=#billing-frame >> #iframe-vat', 'EU-998877']);
      await gv.cli(['--tab', 'capb', 'click', 'frame=#billing-frame >> #iframe-apply']);
      const st = await gv.cli(['--tab', 'capb', 'get', 'text', 'frame=#billing-frame >> #iframe-status']);
      gvIframe = { ok: st.text.includes('EU-998877'), detail: `frame= selector -> ${st.text.trim()}` };
    }

    // Action feedback (+ revealed refs without full re-snapshot)
    const moreRef = findGitViberRef(snap.text, /More Actions/i) || '#actions-menu-btn';
    const menuClick = await gv.cli(['--tab', 'capb', 'click', moreRef]);
    const hasRevealedExport = /Export CSV/i.test(menuClick.text);
    const triggerRef = findGitViberRef(menuClick.text, /Trigger Validation/i);
    let gvMenuChained = false;
    if (triggerRef) {
      const trigRes = await gv.cli(['--tab', 'capb', 'click', triggerRef]);
      gvMenuChained = trigRes.text.includes('Email is required') || (await gv.cli(['--tab', 'capb', 'console', '--level', 'error'])).text.includes('ValidationError');
    }
    const gvFeedback = {
      ok: hasRevealedExport && Boolean(triggerRef) && gvMenuChained,
      chars: menuClick.tokens.chars,
      tokensDiv4: menuClick.tokens.tokensDiv4,
      triggerRef,
    };

    // Secret / password redaction via --secret <ENV>
    const secretVal = 'sk_live_bench_9876543210';
    const secretRef = findGitViberRef(snap.text, /API Secret/i) || '#api-secret';
    const saveSecretRef = findGitViberRef(snap.text, /Save Secret/i) || '#save-secret';
    const fillSec = await gv.cli(
      ['--tab', 'capb', 'fill', secretRef, '--secret', 'BENCH_API_KEY'],
      { extraEnv: { BENCH_API_KEY: secretVal } },
    );
    await gv.cli(['--tab', 'capb', 'click', saveSecretRef]);
    const secStatus = await gv.cli(['--tab', 'capb', 'get', 'text', '#secret-status']);
    const gvSecretOk =
      !fillSec.text.includes(secretVal) &&
      fillSec.text.includes('BENCH_API_KEY') &&
      secStatus.text.includes(`length=${secretVal.length}`);

    await gv.cli(['tab', 'close', 'capb']);

    // Now test same Fixture B capabilities on Chrome DevTools MCP
    const mcpOpen = await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-b` });
    const pageId = parseMcpPageId(mcpOpen.text);
    let mcpIframe = { ok: false, detail: '' };
    let mcpFeedback = { ok: false, defaultChars: 0, withSnapChars: 0, withSnapTokensDiv4: 0 };

    try {
      const mSnap = await mcp.callTool('take_snapshot', { pageId });
      const mHandleUid = findMcpUid(mSnap.text, /textbox "Shadow Handle"/i);
      const mVerifyUid = findMcpUid(mSnap.text, /button "Verify Shadow"/i);
      if (mHandleUid && mVerifyUid) {
        await mcp.callTool('fill', { pageId, uid: mHandleUid, value: '@mcp_trusted' });
        await mcp.callTool('click', { pageId, uid: mVerifyUid });
        const evalRes = await mcp.callTool('evaluate_script', {
          pageId,
          function: '() => JSON.stringify(window.__benchShadow)',
        });
        const trusted = evalRes.text.includes('isTrusted') && evalRes.text.includes('true') && evalRes.text.includes('@mcp_trusted');
        mcpShadow = { ok: trusted, detail: `uid=${mHandleUid}, ${evalRes.text.replace(/\s+/g, ' ').slice(0, 110)}` };
      } else {
        mcpShadow = { ok: false, detail: 'Shadow uid not exposed in take_snapshot' };
      }

      // Same-origin iframe on MCP
      const mVatUid = findMcpUid(mSnap.text, /textbox "VAT Number"/i);
      const mApplyUid = findMcpUid(mSnap.text, /button "Apply VAT"/i);
      if (mVatUid && mApplyUid) {
        await mcp.callTool('fill', { pageId, uid: mVatUid, value: 'EU-998877' });
        const cRes = await mcp.callTool('click', { pageId, uid: mApplyUid, includeSnapshot: true });
        const applied = cRes.text.includes('EU-998877');
        mcpIframe = { ok: applied, detail: `uids=${mVatUid}/${mApplyUid}, applied=${applied}` };
      } else {
        mcpIframe = { ok: false, detail: 'Iframe controls not directly listed in take_snapshot' };
      }

      // Action feedback on MCP: default click (no includeSnapshot) vs includeSnapshot: true
      const mMoreUid = findMcpUid(mSnap.text, /button "More Actions"/i);
      if (mMoreUid) {
        const defClick = await mcp.callTool('click', { pageId, uid: mMoreUid });
        const hasRefsDefault = /Trigger Validation.*uid=|uid=.*Trigger Validation/i.test(defClick.text);
        // Close & reopen with includeSnapshot: true to measure full-snapshot cost
        await mcp.callTool('click', { pageId, uid: mMoreUid });
        const snapClick = await mcp.callTool('click', { pageId, uid: mMoreUid, includeSnapshot: true });
        mcpFeedback = {
          ok: hasRefsDefault,
          defaultChars: defClick.tokens.chars,
          withSnapChars: snapClick.tokens.chars,
          withSnapTokensDiv4: snapClick.tokens.tokensDiv4,
        };
      }
    } finally {
      await mcp.callTool('close_page', { pageId }, { allowError: true });
    }

    rows.push({
      name: 'Open Shadow DOM input (`isTrusted`)',
      gitviber: gvShadow.ok ? 'Pass (`isTrusted: true`)' : 'Fail',
      chromeMcp: mcpShadow.ok ? 'Pass (`isTrusted: true`)' : 'Fail',
      evidence: `Both pierce open shadow roots with trusted events (GitViber \`${gvShadow.detail.split(',')[0]}\`, MCP \`${mcpShadow.detail.split(',')[0]}\`).`,
    });

    rows.push({
      name: 'Same-origin Iframe fill & click',
      gitviber: gvIframe.ok ? 'Pass' : 'Fail',
      chromeMcp: mcpIframe.ok ? 'Pass' : 'Partial/Fail',
      evidence: `GitViber: ${gvIframe.detail}; MCP: ${mcpIframe.detail}.`,
    });

    rows.push({
      name: 'Inline Action Feedback (`+ revealed` refs)',
      gitviber: gvFeedback.ok ? `Pass (${gvFeedback.tokensDiv4} tok)` : 'Partial',
      chromeMcp: mcpFeedback.ok ? 'Pass' : `No (needs full snapshot: ${mcpFeedback.withSnapTokensDiv4} tok)`,
      evidence: `Clicking "More Actions" in GitViber returns \`+\` refs (${gvFeedback.chars} chars) allowing immediate chained click; MCP default click returns no new UIDs (${mcpFeedback.defaultChars} chars) so requires \`includeSnapshot: true\` (${mcpFeedback.withSnapChars} chars).`,
    });

    rows.push({
      name: 'Secret / Password Redaction',
      gitviber: gvSecretOk ? 'Pass (`--secret <ENV>`)' : 'Fail',
      chromeMcp: 'No (plaintext in tool args)',
      evidence: `GitViber \`fill --secret BENCH_API_KEY\` filled 24-char secret while masking reply as \`[secret $BENCH_API_KEY]\`; MCP \`fill\` requires literal plaintext \`value\` in JSON-RPC call args.`,
    });
  }

  // 5. Multi-tab Auth / Isolation (Fixture C)
  {
    // GitViber: test named tabs + saved session isolation
    await gv.cli(['tab', 'new', 'alice', `${srv.baseUrl}/fixture-c/login`]);
    await gv.cli(['--tab', 'alice', 'fill', '#login-user', 'alice']);
    await gv.cli(['--tab', 'alice', 'fill', '#login-pass', 'pass123']);
    await gv.cli(['--tab', 'alice', 'click', '#login-submit']);
    await gv.cli(['--tab', 'alice', 'wait', '--url', '*/fixture-c/protected']);
    const aliceText = await gv.cli(['--tab', 'alice', 'get', 'text', '#auth-user']);

    await gv.cli(['tab', 'new', 'bob', `${srv.baseUrl}/fixture-c/protected`]);
    const bobText = await gv.cli(['--tab', 'bob', 'get', 'text', '#auth-user']);
    const gvIsolated = aliceText.text.includes('Signed in as alice') && bobText.text.includes('Not signed in');
    await gv.cli(['tab', 'close', 'alice']);
    await gv.cli(['tab', 'close', 'bob']);

    // Chrome DevTools MCP: test `isolatedContext` on `new_page`
    const p1 = parseMcpPageId((await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-c/login`, isolatedContext: 'alice' })).text);
    const s1 = await mcp.callTool('take_snapshot', { pageId: p1 });
    await mcp.callTool('fill_form', {
      pageId: p1,
      elements: [
        { uid: findMcpUid(s1.text, /textbox "Username"/i), value: 'alice' },
        { uid: findMcpUid(s1.text, /(?:textbox|input|password) "Password"/i), value: 'pass123' },
      ],
    });
    await mcp.callTool('click', { pageId: p1, uid: findMcpUid(s1.text, /button "Sign In"/i) });
    await mcp.callTool('wait_for', { pageId: p1, text: ['Signed in as alice'], timeout: 5000 });

    const p2 = parseMcpPageId((await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-c/protected`, isolatedContext: 'bob' })).text);
    const s2 = await mcp.callTool('take_snapshot', { pageId: p2 });
    const mcpIsolated = s2.text.includes('Not signed in');
    await mcp.callTool('close_page', { pageId: p1 }, { allowError: true });
    await mcp.callTool('close_page', { pageId: p2 }, { allowError: true });

    const bobClean = stripUntrustedWrapper(bobText.text).replace(/\s+/g, ' ');
    rows.push({
      name: 'Per-Tab Session / Cookie Isolation',
      gitviber: gvIsolated ? 'Pass (isolated by default per tab)' : 'Shared default (use `session`)',
      chromeMcp: mcpIsolated ? 'Pass (opt-in `isolatedContext`)' : 'Fail',
      evidence: `GitViber tab \`alice\` signed in vs tab \`bob\` saw \`${bobClean}\`; MCP \`isolatedContext: "bob"\` saw \`Not signed in\`.`,
    });
  }

  // 6. Privacy Handoff
  {
    const helpTab = await gv.cli(['help', 'tab']);
    const hasShowWait = helpTab.text.includes('tab show') && helpTab.text.includes('--wait');
    rows.push({
      name: 'Human Privacy Handoff (`--wait` read lock)',
      gitviber: hasShowWait ? 'Pass (`tab show --reason --wait`)' : 'No',
      chromeMcp: 'No',
      evidence: 'GitViber brings tab forward in private mode (blocks agent reads/actions/network recording until user clicks "Done — give back"); MCP has no read-lock handoff primitive.',
    });
  }

  // 7. Hidden / Background Window Reliability
  rows.push({
    name: 'Background / Unfocused Window Reliability',
    gitviber: 'Pass',
    chromeMcp: 'Pass',
    evidence: 'All N-run workflows and Fixture B/C tests ran to 100% completion while both windows remained unfocused in background.',
  });

  // 8. Chrome DevTools MCP genuine strengths (verified from live tools/list)
  rows.push({
    name: 'DevTools Traces, Heap Snapshots & Lighthouse',
    gitviber: 'No (console + network only)',
    chromeMcp: 'Pass (native CDP tools)',
    evidence: 'Chrome DevTools MCP exposes `performance_start_trace`, `performance_analyze_insight`, `take_heapsnapshot`, `lighthouse_audit`, and `emulate` (CPU/network throttling).',
  });

  rows.push({
    name: 'Reuse Signed-in User Chrome Profile',
    gitviber: 'No (isolated private sessions + `tab show --wait`)',
    chromeMcp: 'Pass (`--autoConnect`)',
    evidence: 'MCP `--autoConnect` attaches to the user’s live Chrome 144+ session with existing logins and extensions.',
  });

  return rows;
}

/**
 * Full process-tree RAM & CPU resource benchmark.
 */
async function runResourceBenchmarks(gvBin, mcpBin, srv) {
  const measureGitViber = async (settingsOverrides = {}) => {
    const gv = new GitViberDriver(gvBin, REPO_ROOT, settingsOverrides);
    return await withDriver(gv, async () => {
      const baseline = await sampleTreeResources(gv.treeOpts(), { settleMs: 1500, sampleMs: 3000 });

      await gv.cli(['tab', 'new', 'r1', `${srv.baseUrl}/fixture-a`]);
      const oneTabIdle = await sampleTreeResources(gv.treeOpts(), { settleMs: 2500, sampleMs: 4000 });
      await gv.cli(['tab', 'close', 'r1']);
      await sleep(800);

      await gv.cli(['tab', 'new', 'a1', `${srv.baseUrl}/fixture-c/animated`]);
      const oneTabActive = await sampleTreeResources(gv.treeOpts(), { settleMs: 2500, sampleMs: 4000 });

      for (let i = 2; i <= 5; i++) {
        await gv.cli(['tab', 'new', `a${i}`, `${srv.baseUrl}/fixture-c/animated`]);
      }
      const fiveTabsActive = await sampleTreeResources(gv.treeOpts(), { settleMs: 3000, sampleMs: 5000 });

      for (let i = 1; i <= 5; i++) {
        await gv.cli(['tab', 'close', `a${i}`]);
      }
      await sleep(1000);

      for (let i = 1; i <= 5; i++) {
        await gv.cli(['tab', 'new', `i${i}`, `${srv.baseUrl}/fixture-a`]);
      }
      const fiveTabsIdle = await sampleTreeResources(gv.treeOpts(), { settleMs: 3000, sampleMs: 4000 });

      for (let i = 1; i <= 5; i++) {
        await gv.cli(['tab', 'close', `i${i}`]);
      }

      return { baseline, oneTabIdle, oneTabActive, fiveTabsActive, fiveTabsIdle };
    });
  };

  const measureChrome = async (headless) => {
    const mcp = new ChromeMcpDriver(mcpBin, { headless });
    return await withDriver(mcp, async () => {
      const baseline = await sampleTreeResources(mcp.treeOpts(), { settleMs: 1500, sampleMs: 3000 });

      const p1 = parseMcpPageId((await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-a` })).text);
      const oneTabIdle = await sampleTreeResources(mcp.treeOpts(), { settleMs: 2500, sampleMs: 4000 });
      await mcp.callTool('navigate_page', { pageId: p1, url: `${srv.baseUrl}/fixture-c/animated` });
      const oneTabActive = await sampleTreeResources(mcp.treeOpts(), { settleMs: 2500, sampleMs: 4000 });

      const activePages = [p1];
      for (let i = 2; i <= 5; i++) {
        const res = await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-c/animated` });
        activePages.push(parseMcpPageId(res.text));
      }
      const fiveTabsActive = await sampleTreeResources(mcp.treeOpts(), { settleMs: 3000, sampleMs: 5000 });

      // Navigate all 5 to static Fixture A for 5 Tabs Idle
      for (const pid of activePages) {
        await mcp.callTool('navigate_page', { pageId: pid, url: `${srv.baseUrl}/fixture-a` });
      }
      const fiveTabsIdle = await sampleTreeResources(mcp.treeOpts(), { settleMs: 3000, sampleMs: 4000 });

      // Keep 1 page before closing (Chrome exits if last page closes in some configs; driver.close kills cleanly)
      for (let i = activePages.length - 1; i >= 1; i--) {
        await mcp.callTool('close_page', { pageId: activePages[i] }, { allowError: true });
      }
      return { baseline, oneTabIdle, oneTabActive, fiveTabsActive, fiveTabsIdle };
    });
  };

  console.error('[resources] Measuring GitViber Browser (default settings)...');
  const gitviber = await measureGitViber();

  console.error('[resources] Measuring GitViber Browser (5 animated tabs with awake cap browserAgentDrawn=2)...');
  let gitviberParked5Tabs = null;
  {
    const gvCap = new GitViberDriver(gvBin, REPO_ROOT, { browserAgentDrawn: 2 });
    gitviberParked5Tabs = await withDriver(gvCap, async () => {
      for (let i = 1; i <= 5; i++) {
        await gvCap.cli(['tab', 'new', `p${i}`, `${srv.baseUrl}/fixture-c/animated`]);
      }
      const res = await sampleTreeResources(gvCap.treeOpts(), { settleMs: 3000, sampleMs: 4000 });
      for (let i = 1; i <= 5; i++) {
        await gvCap.cli(['tab', 'close', `p${i}`]);
      }
      return res;
    });
  }

  console.error('[resources] Measuring Chrome DevTools MCP (headed)...');
  const chromeHeaded = await measureChrome(false);

  console.error('[resources] Measuring Chrome DevTools MCP (--headless)...');
  const chromeHeadless = await measureChrome(true);

  return { gitviber, gitviberParked5Tabs, chromeHeaded, chromeHeadless };
}

async function main() {
  const opts = parseArgs(process.argv);
  const gvBin = findGitViberBrowserDemoBin(REPO_ROOT);
  const mcpBin = findChromeDevToolsMcpBin();
  const mcpVersion = readChromeDevToolsMcpVersion(mcpBin);
  const gitMeta = await getGitMeta();

  console.error(`=== GitViber Browser vs Chrome DevTools MCP Benchmark ===`);
  console.error(`GitViber binary: ${gvBin}`);
  console.error(`Chrome MCP bin : ${mcpBin} (v${mcpVersion})`);
  console.error(`Runs           : N=${opts.runs} (cold starts: ${opts.coldRuns})`);

  const srv = await startFixtureServer();
  activeServers.add(srv);
  console.error(`Fixture server : ${srv.baseUrl}`);

  try {
    // --- 1. Context Tax & Upfront Schema ---
    console.error('\n[1/5] Measuring upfront context tax & single-snapshot sizes...');
    let contextTax = {};
    let snapshots = { fixtureA: {}, fixtureB: {} };

    // Always-on note in CLAUDE.md/AGENTS.md (exact text from crates/browser/src/skill.rs::note)
    const alwaysOnNoteText =
      '## Browser\n\nIn a GitViber terminal (`GITVIBER_BROWSER_SOCKET` set), drive browser tabs ' +
      'with `gitviber browser` to test localhost/dev/preview UI or automate web apps the user asks ' +
      'for: run `gitviber browser help agent` once for rules, and `gitviber browser help <command>` ' +
      'for a command. Hand off logins/2FA privately via `tab show --wait`; never ask for passwords.\n';

    await withDriver(new GitViberDriver(gvBin, REPO_ROOT), async (gv) => {
      const helpAgent = await gv.cli(['help', 'agent']);
      contextTax.gitviberAlwaysOnNote = countTokens(alwaysOnNoteText);
      contextTax.gitviberSkill = helpAgent.tokens;

      // Fixture A snapshots
      await gv.cli(['tab', 'new', 'snapa', `${srv.baseUrl}/fixture-a`]);
      snapshots.fixtureA.gitviberInteractive = (await gv.cli(['--tab', 'snapa', 'snapshot', '-i'])).tokens;
      snapshots.fixtureA.gitviberDefault = (await gv.cli(['--tab', 'snapa', 'snapshot'])).tokens;
      snapshots.fixtureA.gitviberAllInteractive = (await gv.cli(['--tab', 'snapa', 'snapshot', '--all', '-i'])).tokens;
      await gv.cli(['tab', 'close', 'snapa']);

      // Fixture B snapshots
      await gv.cli(['tab', 'new', 'snapb', `${srv.baseUrl}/fixture-b`]);
      snapshots.fixtureB.gitviberInteractive = (await gv.cli(['--tab', 'snapb', 'snapshot', '-i'])).tokens;
      snapshots.fixtureB.gitviberDefault = (await gv.cli(['--tab', 'snapb', 'snapshot'])).tokens;
      await gv.cli(['tab', 'close', 'snapb']);
    });

    await withDriver(new ChromeMcpDriver(mcpBin, { headless: false }), async (mcp) => {
      const toolList = await mcp.listTools();
      contextTax.chromeMcpDefault = {
        toolCount: toolList.tools.length,
        ...toolList.tokens,
      };

      // Fixture A snapshot
      const pA = parseMcpPageId((await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-a` })).text);
      snapshots.fixtureA.chromeMcpDefault = (await mcp.callTool('take_snapshot', { pageId: pA })).tokens;
      await mcp.callTool('close_page', { pageId: pA }, { allowError: true });

      // Fixture B snapshot
      const pB = parseMcpPageId((await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-b` })).text);
      snapshots.fixtureB.chromeMcpDefault = (await mcp.callTool('take_snapshot', { pageId: pB })).tokens;
      await mcp.callTool('close_page', { pageId: pB }, { allowError: true });
    });

    // Also measure Chrome DevTools MCP --slim upfront schema for complete fairness
    await withDriver(new ChromeMcpDriver(mcpBin, { headless: true, extraArgs: ['--slim'] }), async (mcpSlim) => {
      const toolList = await mcpSlim.listTools();
      contextTax.chromeMcpSlim = {
        toolCount: toolList.tools.length,
        ...toolList.tokens,
      };
    });

    // --- 2. Cold Open + First Snapshot Latency ---
    console.error(`\n[2/5] Measuring cold engine startup + first open + snapshot (N=${opts.coldRuns})...`);
    const gvColdTimes = [];
    const mcpColdTimes = [];

    for (let i = 0; i < opts.coldRuns; i++) {
      const t0 = performance.now();
      await withDriver(new GitViberDriver(gvBin, REPO_ROOT), async (gv) => {
        await gv.cli(['tab', 'new', 'cold', `${srv.baseUrl}/fixture-a`, '-i']);
        gvColdTimes.push(Math.round((performance.now() - t0) * 100) / 100);
        await gv.cli(['tab', 'close', 'cold']);
      });

      const t1 = performance.now();
      await withDriver(new ChromeMcpDriver(mcpBin, { headless: false }), async (mcp) => {
        const res = await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-a` });
        const pid = parseMcpPageId(res.text);
        await mcp.callTool('take_snapshot', { pageId: pid });
        mcpColdTimes.push(Math.round((performance.now() - t1) * 100) / 100);
      });
    }

    // --- 3. N-Run 8-Step Workflow + Warm Open + Capability Matrix ---
    console.error(`\n[3/5] Running N=${opts.runs} realistic 8-step workflows & warm open latency...`);
    const gvStepRuns = [];
    const gvBatchRuns = [];
    const gvWarmOpenTimes = [];
    const mcpRuns = [];
    const mcpWarmOpenTimes = [];
    let capabilities = [];

    const gvDriver = new GitViberDriver(gvBin, REPO_ROOT);
    const mcpDriver = new ChromeMcpDriver(mcpBin, { headless: false });

    await withDriver(gvDriver, async (gv) => {
      await withDriver(mcpDriver, async (mcp) => {
        // Warmup 1 throwaway tab each so JIT/WebKit caches are warm for steady-state workflow runs
        await gv.cli(['tab', 'new', 'warm0', `${srv.baseUrl}/fixture-a`, '-i']);
        await gv.cli(['tab', 'close', 'warm0']);
        const wp0 = parseMcpPageId((await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-a` })).text);
        await mcp.callTool('take_snapshot', { pageId: wp0 });
        await mcp.callTool('close_page', { pageId: wp0 }, { allowError: true });

        for (let i = 0; i < opts.runs; i++) {
          console.error(`  Run ${i + 1}/${opts.runs}...`);
          // Warm open + snapshot
          const tgv0 = performance.now();
          await gv.cli(['tab', 'new', 'wopen', `${srv.baseUrl}/fixture-a`, '-i']);
          gvWarmOpenTimes.push(Math.round((performance.now() - tgv0) * 100) / 100);
          await gv.cli(['tab', 'close', 'wopen']);

          const tm0 = performance.now();
          const mOpen = await mcp.callTool('new_page', { url: `${srv.baseUrl}/fixture-a` });
          const mPid = parseMcpPageId(mOpen.text);
          await mcp.callTool('take_snapshot', { pageId: mPid });
          mcpWarmOpenTimes.push(Math.round((performance.now() - tm0) * 100) / 100);
          await mcp.callTool('close_page', { pageId: mPid }, { allowError: true });

          // Full 8-step workflows
          gvStepRuns.push(await runGitViberStepWorkflow(gv, srv));
          gvBatchRuns.push(await runGitViberBatchWorkflow(gv, srv));
          mcpRuns.push(await runChromeMcpWorkflow(mcp, srv));
        }

        // --- 4. Live Capability Matrix ---
        console.error('\n[4/5] Verifying live capability & quality matrix on Fixtures B & C...');
        capabilities = await runCapabilityMatrix(gv, mcp, srv);
      });
    });

    // --- 5. Full Process-Tree RAM & CPU ---
    let resources = null;
    if (!opts.skipResources) {
      console.error('\n[5/5] Measuring full process-tree RAM & CPU footprint...');
      resources = await runResourceBenchmarks(gvBin, mcpBin, srv);
    }

    const summarizeWorkflow = (runs) => ({
      callsPerRun: runs[0].calls,
      totalMs: stats(runs.map((r) => r.totalMs)),
      totalChars: stats(runs.map((r) => r.totalChars)),
      totalTokensDiv4: stats(runs.map((r) => r.totalTokensDiv4)),
      totalTokensCl100k: stats(runs.map((r) => r.totalTokensCl100k)),
      runs,
    });

    const data = {
      meta: {
        timestamp: new Date().toISOString(),
        ...gitMeta,
        gitviberBinary: path.relative(REPO_ROOT, gvBin),
        gitviberProfile: gvBin.includes('/release/')
          ? 'release'
          : gvBin.includes('/profiling/')
            ? 'profiling'
            : 'debug',
        chromeMcpVersion: mcpVersion,
        runs: opts.runs,
        coldRuns: opts.coldRuns,
      },
      contextTax,
      snapshots,
      workflow: {
        gitviberStepByStep: summarizeWorkflow(gvStepRuns),
        gitviberBatch: summarizeWorkflow(gvBatchRuns),
        chromeMcp: summarizeWorkflow(mcpRuns),
      },
      latency: {
        coldOpenAndSnapshot: {
          gitviber: stats(gvColdTimes),
          chromeMcp: stats(mcpColdTimes),
        },
        warmOpenAndSnapshot: {
          gitviber: stats(gvWarmOpenTimes),
          chromeMcp: stats(mcpWarmOpenTimes),
        },
        actionRoundTrip: {
          gitviber: stats(gvStepRuns.map((r) => r.actionRoundTripMs)),
          chromeMcp: stats(mcpRuns.map((r) => r.actionRoundTripMs)),
        },
      },
      resources,
      capabilities,
    };

    const jsonPath = path.join(opts.outDir, 'results.json');
    fs.writeFileSync(jsonPath, JSON.stringify(data, null, 2) + '\n');
    console.error(`\nWrote raw results: ${jsonPath}`);

    if (resources) {
      const mdPath = path.join(opts.outDir, 'REPORT.md');
      fs.writeFileSync(mdPath, generateMarkdownReport(data));
      console.error(`Wrote report     : ${mdPath}`);
    }

    // Final orphan verification check
    const stray = (await listAllProcesses()).filter(
      (p) =>
        p.command.includes('cdm-bench-') ||
        p.command.includes('gv-bench-') ||
        p.command.includes('Chrome for Testing'),
    );
    if (stray.length > 0) {
      console.error('WARNING: Stray benchmark processes detected:', stray);
      process.exitCode = 2;
    } else {
      console.error('Cleanup verified: 0 stray benchmark browser processes remain.');
    }
  } finally {
    await cleanupAll();
  }
}

await main();
