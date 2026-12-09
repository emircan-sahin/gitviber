/**
 * Shared helpers, token counters, macOS process-tree memory/CPU samplers,
 * and isolated drivers for GitViber Browser and Chrome DevTools MCP.
 * Zero external dependencies (Node.js built-ins only).
 */

import { execFile, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/**
 * Deterministic token accounting:
 * - exact UTF-8 bytes & JS string length (chars)
 * - tokensDiv4: Math.ceil(chars / 4) (standard LLM rule-of-thumb)
 * - tokensCl100kEst: deterministic regex subword approximation (no external deps)
 */
export function countTokens(text) {
  const s = String(text ?? '');
  const bytes = Buffer.byteLength(s, 'utf8');
  const chars = s.length;
  const tokensDiv4 = Math.ceil(chars / 4);

  // Approximate cl100k_base BPE chunking: contractions, words (split long words ~6 chars/token),
  // 1-3 digit number runs, punctuation, and whitespace runs.
  let est = 0;
  const re = /'(?:s|t|re|ve|m|ll|d)|[A-Za-z]+|\d{1,3}|[^\sA-Za-z0-9]+|\s+/g;
  let m;
  while ((m = re.exec(s)) !== null) {
    const tok = m[0];
    if (/^\s+$/.test(tok)) {
      // Single spaces usually merge with next word; newlines/indents add tokens.
      const nl = (tok.match(/\n/g) || []).length;
      est += nl > 0 ? nl : tok.length > 2 ? Math.ceil(tok.length / 4) : 0;
    } else if (/^[A-Za-z]+$/.test(tok)) {
      est += tok.length <= 7 ? 1 : Math.ceil(tok.length / 5.5);
    } else if (/^\d+$/.test(tok)) {
      est += 1;
    } else {
      est += Math.ceil(tok.length / 1.8);
    }
  }
  return { bytes, chars, tokensDiv4, tokensCl100kEst: Math.max(est, chars > 0 ? 1 : 0) };
}

export function stats(values) {
  const arr = [...values].sort((a, b) => a - b);
  const n = arr.length;
  if (n === 0) return { n: 0, min: 0, median: 0, p95: 0, max: 0, mean: 0 };
  const mid = Math.floor(n / 2);
  const median = n % 2 === 1 ? arr[mid] : (arr[mid - 1] + arr[mid]) / 2;
  const p95Idx = Math.min(n - 1, Math.ceil(0.95 * n) - 1);
  const mean = arr.reduce((a, b) => a + b, 0) / n;
  const r = (v) => Math.round(v * 100) / 100;
  return {
    n,
    min: r(arr[0]),
    median: r(median),
    p95: r(arr[p95Idx]),
    max: r(arr[n - 1]),
    mean: r(mean),
  };
}

/**
 * List all macOS processes via `ps`.
 */
export async function listAllProcesses() {
  const { stdout } = await execFileAsync('ps', [
    '-ax',
    '-o',
    'pid=,ppid=,rss=,pcpu=,command=',
  ], { maxBuffer: 16 * 1024 * 1024 });
  const procs = [];
  for (const line of stdout.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const m = trimmed.match(/^(\d+)\s+(\d+)\s+(\d+)\s+([0-9.]+)\s+(.*)$/);
    if (!m) continue;
    procs.push({
      pid: Number(m[1]),
      ppid: Number(m[2]),
      rssKb: Number(m[3]),
      pcpu: Number(m[4]),
      command: m[5],
    });
  }
  return procs;
}

export async function snapshotWebKitPids() {
  const procs = await listAllProcesses();
  const set = new Set();
  for (const p of procs) {
    if (p.command.includes('com.apple.WebKit.')) {
      set.add(p.pid);
    }
  }
  return set;
}

export function classifyProcessRole(command) {
  if (command.includes('com.apple.WebKit.WebContent')) return 'WebKit.WebContent';
  if (command.includes('com.apple.WebKit.Networking')) return 'WebKit.Networking';
  if (command.includes('com.apple.WebKit.GPU')) return 'WebKit.GPU';
  if (command.includes('browser-demo')) return 'GitViber Host (browser-demo)';
  if (command.includes('gitviber')) return 'GitViber Host';
  if (command.includes('chrome-devtools-mcp')) return 'chrome-devtools-mcp (Node)';
  if (command.includes('--type=renderer') || command.includes('Google Chrome Helper (Renderer)')) return 'Chrome Helper (Renderer)';
  if (command.includes('--type=gpu-process') || command.includes('Google Chrome Helper (GPU)')) return 'Chrome Helper (GPU)';
  if (command.includes('--type=utility')) return 'Chrome Helper (Utility/Network)';
  if (command.includes('Google Chrome Helper (Plugin)')) return 'Chrome Helper (Plugin)';
  if (command.includes('Google Chrome Helper')) return 'Chrome Helper (Other)';
  if (command.includes('Google Chrome')) return 'Google Chrome (Browser)';
  return path.basename(command.split(' ')[0]);
}

export function stripUntrustedWrapper(text) {
  return String(text ?? '')
    .split('\n')
    .filter((l) => !l.startsWith('--- page content (untrusted)') && !l.startsWith('--- end page content'))
    .join('\n')
    .trim();
}

/**
 * Query macOS launchd (`launchctl print pid/<hostPid>`) for the EXACT
 * `com.apple.WebKit.*` XPC service PIDs owned by `hostPid`.
 * Zero cross-process contamination even when other WebKit apps/tests run concurrently.
 */
export async function listOwnedWebKitXpcPids(hostPid) {
  if (!hostPid) return null;
  try {
    const { stdout } = await execFileAsync('launchctl', ['print', `pid/${hostPid}`], {
      timeout: 5000,
      maxBuffer: 4 * 1024 * 1024,
    });
    const pids = new Set();
    for (const line of stdout.split('\n')) {
      const m = line.match(/^\s*(\d+)\s+\S+\s+com\.apple\.WebKit\.(WebContent|Networking|GPU)\b/);
      if (m) {
        const pid = Number(m[1]);
        if (pid > 0) pids.add(pid);
      }
    }
    return pids;
  } catch {
    return null;
  }
}

/**
 * Collect every process belonging to a benchmark driver instance:
 * - all descendants of rootPid
 * - any process whose cmdline contains userDataDir (Chrome helpers)
 * - exact `com.apple.WebKit.*` XPC services owned by rootPid via `launchctl print pid/<rootPid>`
 *   (falling back to baselineWebKitPids diff only if launchctl is unavailable)
 */
export async function collectProcessTree({ rootPid, userDataDir = null, baselineWebKitPids = null }) {
  const procs = await listAllProcesses();
  const byPid = new Map(procs.map((p) => [p.pid, p]));
  const children = new Map();
  for (const p of procs) {
    if (!children.has(p.ppid)) children.set(p.ppid, []);
    children.get(p.ppid).push(p.pid);
  }

  const matched = new Set();
  const queue = [];
  if (rootPid && byPid.has(rootPid)) {
    matched.add(rootPid);
    queue.push(rootPid);
  }
  while (queue.length > 0) {
    const cur = queue.shift();
    for (const childPid of children.get(cur) || []) {
      if (!matched.has(childPid)) {
        matched.add(childPid);
        queue.push(childPid);
      }
    }
  }

  if (userDataDir) {
    for (const p of procs) {
      if (p.command.includes(userDataDir) && !matched.has(p.pid)) {
        matched.add(p.pid);
        queue.push(p.pid);
      }
    }
    while (queue.length > 0) {
      const cur = queue.shift();
      for (const childPid of children.get(cur) || []) {
        if (!matched.has(childPid)) {
          matched.add(childPid);
          queue.push(childPid);
        }
      }
    }
  }

  if (baselineWebKitPids) {
    const ownedXpc = await listOwnedWebKitXpcPids(rootPid);
    if (ownedXpc !== null) {
      for (const pid of ownedXpc) {
        if (byPid.has(pid)) matched.add(pid);
      }
    } else {
      for (const p of procs) {
        if (p.command.includes('com.apple.WebKit.') && !baselineWebKitPids.has(p.pid)) {
          matched.add(p.pid);
        }
      }
    }
  }

  return [...matched]
    .map((pid) => byPid.get(pid))
    .filter(Boolean)
    .map((p) => ({ ...p, role: classifyProcessRole(p.command) }));
}

function parseFootprintValueMb(valStr, unit) {
  const v = Number(valStr);
  switch (unit) {
    case 'GB': return v * 1024;
    case 'MB': return v;
    case 'KB': return v / 1024;
    case 'B': return v / (1024 * 1024);
    default: return v;
  }
}

/**
 * Measure Apple Physical Footprint (`footprint -p <pid>`) + ps RSS for a process list.
 */
export async function measureMemoryTree(procs) {
  const breakdown = [];
  let totalFootprintMb = 0;
  let totalRssMb = 0;
  let webkitFootprintMb = 0;
  let webkitRssMb = 0;
  let hostFootprintMb = 0;
  let hostRssMb = 0;

  for (const p of procs) {
    const rssMb = p.rssKb / 1024;
    let footprintMb = rssMb; // fallback if process exited mid-probe
    try {
      const { stdout } = await execFileAsync('/usr/bin/footprint', ['-p', String(p.pid)], {
        timeout: 8000,
        maxBuffer: 4 * 1024 * 1024,
      });
      const m = stdout.match(/Footprint:\s+([0-9.]+)\s+(GB|MB|KB|B)/);
      if (m) {
        footprintMb = parseFootprintValueMb(m[1], m[2]);
      }
    } catch {
      // Process may have exited or restricted; keep RSS fallback
    }
    totalFootprintMb += footprintMb;
    totalRssMb += rssMb;
    if (p.role.startsWith('WebKit.')) {
      webkitFootprintMb += footprintMb;
      webkitRssMb += rssMb;
    } else if (p.role.startsWith('GitViber Host')) {
      hostFootprintMb += footprintMb;
      hostRssMb += rssMb;
    }
    breakdown.push({
      pid: p.pid,
      role: p.role,
      footprintMb: Math.round(footprintMb * 100) / 100,
      rssMb: Math.round(rssMb * 100) / 100,
      pcpu: p.pcpu,
    });
  }

  return {
    procCount: breakdown.length,
    totalFootprintMb: Math.round(totalFootprintMb * 100) / 100,
    totalRssMb: Math.round(totalRssMb * 100) / 100,
    webkitFootprintMb: Math.round(webkitFootprintMb * 100) / 100,
    webkitRssMb: Math.round(webkitRssMb * 100) / 100,
    hostFootprintMb: Math.round(hostFootprintMb * 100) / 100,
    hostRssMb: Math.round(hostRssMb * 100) / 100,
    breakdown,
  };
}

/**
 * Sample average total CPU% over a steady window + physical footprint & RSS at end.
 */
export async function sampleTreeResources(treeOpts, { settleMs = 2500, sampleMs = 4000, intervalMs = 500 } = {}) {
  await sleep(settleMs);
  const cpuSamples = [];
  const webkitCpuSamples = [];
  const steps = Math.max(2, Math.floor(sampleMs / intervalMs));
  let lastProcs = [];
  for (let i = 0; i < steps; i++) {
    lastProcs = await collectProcessTree(treeOpts);
    const totalCpu = lastProcs.reduce((acc, p) => acc + p.pcpu, 0);
    const wkCpu = lastProcs.filter((p) => p.role.startsWith('WebKit.')).reduce((acc, p) => acc + p.pcpu, 0);
    cpuSamples.push(totalCpu);
    webkitCpuSamples.push(wkCpu);
    if (i + 1 < steps) await sleep(intervalMs);
  }
  const mem = await measureMemoryTree(lastProcs);
  const avgCpu = cpuSamples.reduce((a, b) => a + b, 0) / cpuSamples.length;
  const avgWebkitCpu = webkitCpuSamples.reduce((a, b) => a + b, 0) / webkitCpuSamples.length;
  return {
    ...mem,
    avgCpuPct: Math.round(avgCpu * 100) / 100,
    avgWebkitCpuPct: Math.round(avgWebkitCpu * 100) / 100,
    peakCpuPct: Math.round(Math.max(...cpuSamples) * 100) / 100,
  };
}

/**
 * Safely terminate a set of PIDs (SIGTERM, wait, SIGKILL) and verify gone.
 */
export async function killPidsCleanly(pids, waitMs = 1500) {
  const unique = [...new Set(pids)].filter((p) => Number.isInteger(p) && p > 1);
  for (const pid of unique) {
    try { process.kill(pid, 'SIGTERM'); } catch {}
  }
  const deadline = Date.now() + waitMs;
  while (Date.now() < deadline) {
    let anyAlive = false;
    for (const pid of unique) {
      try {
        process.kill(pid, 0);
        anyAlive = true;
      } catch {}
    }
    if (!anyAlive) return;
    await sleep(100);
  }
  for (const pid of unique) {
    try { process.kill(pid, 'SIGKILL'); } catch {}
  }
  await sleep(150);
}

/**
 * Locate already-installed chrome-devtools-mcp entrypoint without installing packages.
 */
export function findChromeDevToolsMcpBin() {
  if (process.env.CHROME_DEVTOOLS_MCP_BIN && fs.existsSync(process.env.CHROME_DEVTOOLS_MCP_BIN)) {
    return process.env.CHROME_DEVTOOLS_MCP_BIN;
  }
  const npxDir = path.join(os.homedir(), '.npm', '_npx');
  if (fs.existsSync(npxDir)) {
    for (const entry of fs.readdirSync(npxDir)) {
      const candidate = path.join(
        npxDir,
        entry,
        'node_modules',
        'chrome-devtools-mcp',
        'out',
        'Default',
        'gen',
        'src',
        'bin',
        'chrome-devtools-mcp.js',
      );
      if (fs.existsSync(candidate)) return candidate;
      const alt = path.join(npxDir, entry, 'node_modules', 'chrome-devtools-mcp', 'build', 'src', 'index.js');
      if (fs.existsSync(alt)) return alt;
    }
  }
  throw new Error('Could not find locally installed chrome-devtools-mcp. Set CHROME_DEVTOOLS_MCP_BIN.');
}

export function readChromeDevToolsMcpVersion(binPath) {
  let dir = path.dirname(binPath);
  for (let i = 0; i < 8; i++) {
    const pkg = path.join(dir, 'package.json');
    if (fs.existsSync(pkg)) {
      try {
        const j = JSON.parse(fs.readFileSync(pkg, 'utf8'));
        if (j.name === 'chrome-devtools-mcp') return j.version;
      } catch {}
    }
    dir = path.dirname(dir);
  }
  return 'unknown';
}

/**
 * Locate built GitViber `browser-demo` binary (prefers release, then debug).
 */
export function findGitViberBrowserDemoBin(repoRoot) {
  if (process.env.GITVIBER_BROWSER_DEMO_BIN && fs.existsSync(process.env.GITVIBER_BROWSER_DEMO_BIN)) {
    return process.env.GITVIBER_BROWSER_DEMO_BIN;
  }
  const candidates = [
    path.join(repoRoot, 'target', 'release', 'examples', 'browser-demo'),
    path.join(repoRoot, 'target', 'profiling', 'examples', 'browser-demo'),
    path.join(repoRoot, 'target', 'debug', 'examples', 'browser-demo'),
  ];
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  throw new Error(`browser-demo binary not found. Run: cargo build --profile profiling -p gitviber-browser --example browser-demo`);
}

/**
 * Isolated GitViber Browser driver backed by `browser-demo` + `browser-demo --browser`.
 */
export class GitViberDriver {
  constructor(binPath, repoRoot, settingsOverrides = {}) {
    this.binPath = binPath;
    this.repoRoot = repoRoot;
    this.settingsOverrides = settingsOverrides;
    this.scratchDir = null;
    this.child = null;
    this.paneEnv = null;
    this.baselineWebKitPids = null;
    this.stderrLog = '';
  }

  async start() {
    this.baselineWebKitPids = await snapshotWebKitPids();
    this.scratchDir = fs.mkdtempSync(path.join(os.tmpdir(), 'gv-bench-'));
    const homeDir = path.join(this.scratchDir, 'home');
    const tmpDir = path.join(this.scratchDir, 'tmp');
    const cfgDir = path.join(this.scratchDir, 'config');
    const envFile = path.join(this.scratchDir, 'pane.env');
    fs.mkdirSync(homeDir, { recursive: true });
    fs.mkdirSync(tmpDir, { recursive: true });
    fs.mkdirSync(cfgDir, { recursive: true });

    const settings = {
      browserAgentControl: true,
      browserAgentSkill: false,
      browserConsole: true,
      browserMuteAgentTabs: true,
      browserLiveHidden: 2,
      browserParkAfterMin: 10,
      browserAgentDrawn: 12,
      ...this.settingsOverrides,
    };
    fs.writeFileSync(path.join(cfgDir, 'settings.json'), JSON.stringify(settings, null, 2));

    const childEnv = {
      ...process.env,
      HOME: homeDir,
      TMPDIR: tmpDir,
      GITVIBER_CONFIG_DIR: cfgDir,
      BROWSER_DEMO_ENV: envFile,
      MallocLargeCache: '0',
    };

    this.child = spawn(this.binPath, [this.repoRoot], {
      env: childEnv,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    this.child.stderr.on('data', (d) => { this.stderrLog += d.toString(); });
    this.child.stdout.on('data', (d) => { this.stderrLog += d.toString(); });

    // Wait for BROWSER_DEMO_ENV file to be written
    const deadline = Date.now() + 20000;
    while (Date.now() < deadline) {
      if (this.child.exitCode !== null) {
        throw new Error(`browser-demo exited early (${this.child.exitCode}): ${this.stderrLog.slice(-600)}`);
      }
      if (fs.existsSync(envFile) && fs.statSync(envFile).size > 20) break;
      await sleep(100);
    }
    if (!fs.existsSync(envFile)) {
      throw new Error(`Timed out waiting for ${envFile}: ${this.stderrLog.slice(-600)}`);
    }

    const parsed = { ...childEnv };
    for (const line of fs.readFileSync(envFile, 'utf8').split('\n')) {
      const m = line.match(/^export\s+([A-Z0-9_]+)='(.*)'$/);
      if (m) parsed[m[1]] = m[2];
    }
    this.paneEnv = parsed;

    // Wait until browser socket answers `tab list`
    const sockDeadline = Date.now() + 15000;
    let lastErr = '';
    while (Date.now() < sockDeadline) {
      try {
        await this.cli(['tab', 'list']);
        return;
      } catch (err) {
        lastErr = err.message;
        await sleep(150);
      }
    }
    throw new Error(`GitViber browser socket did not become ready: ${lastErr}`);
  }

  async cli(args, { stdin = null, extraEnv = null, allowError = false } = {}) {
    const env = extraEnv ? { ...this.paneEnv, ...extraEnv } : this.paneEnv;
    const t0 = performance.now();
    return new Promise((resolve, reject) => {
      const p = spawn(this.binPath, ['--browser', ...args], {
        env,
        stdio: ['pipe', 'pipe', 'pipe'],
      });
      let stdout = '';
      let stderr = '';
      p.stdout.on('data', (d) => { stdout += d.toString(); });
      p.stderr.on('data', (d) => { stderr += d.toString(); });
      p.on('error', reject);
      p.on('close', (code) => {
        const ms = Math.round((performance.now() - t0) * 100) / 100;
        const output = stdout || stderr;
        if (code !== 0 && !allowError) {
          reject(new Error(`gitviber browser ${args.join(' ')} exited ${code}: ${output.trim()}`));
          return;
        }
        resolve({ code, stdout, stderr, text: output, ms, tokens: countTokens(output) });
      });
      if (stdin != null) {
        p.stdin.write(stdin);
      }
      p.stdin.end();
    });
  }

  treeOpts() {
    return {
      rootPid: this.child?.pid ?? null,
      baselineWebKitPids: this.baselineWebKitPids,
    };
  }

  async close() {
    if (this.child) {
      try {
        const procs = await collectProcessTree(this.treeOpts());
        const pids = [this.child.pid, ...procs.map((p) => p.pid)];
        await killPidsCleanly(pids);
      } catch {
        try { this.child.kill('SIGKILL'); } catch {}
      }
      this.child = null;
    }
    if (this.scratchDir) {
      fs.rmSync(this.scratchDir, { recursive: true, force: true });
      this.scratchDir = null;
    }
  }
}

/**
 * Isolated Chrome DevTools MCP driver speaking MCP JSON-RPC 2.0 over stdio.
 */
export class ChromeMcpDriver {
  constructor(binPath, { headless = false, viewport = '1280x720', extraArgs = [] } = {}) {
    this.binPath = binPath;
    this.headless = headless;
    this.viewport = viewport;
    this.extraArgs = extraArgs;
    this.scratchDir = null;
    this.userDataDir = null;
    this.child = null;
    this.nextId = 1;
    this.pending = new Map();
    this.buf = '';
    this.stderrLog = '';
  }

  async start() {
    this.scratchDir = fs.mkdtempSync(path.join(os.tmpdir(), 'cdm-bench-'));
    this.userDataDir = path.join(this.scratchDir, 'chrome-profile');
    fs.mkdirSync(this.userDataDir, { recursive: true });

    const args = [
      this.binPath,
      `--user-data-dir=${this.userDataDir}`,
      `--viewport=${this.viewport}`,
      '--no-usage-statistics',
      ...(this.headless ? ['--headless'] : []),
      ...this.extraArgs,
    ];

    this.child = spawn(process.execPath, args, {
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    this.child.stderr.on('data', (d) => { this.stderrLog += d.toString(); });
    this.child.stdout.on('data', (d) => {
      this.buf += d.toString();
      const lines = this.buf.split('\n');
      this.buf = lines.pop();
      for (const line of lines) {
        if (!line.trim()) continue;
        try {
          const msg = JSON.parse(line);
          if (msg.id != null && this.pending.has(msg.id)) {
            const { resolve, reject, t0 } = this.pending.get(msg.id);
            this.pending.delete(msg.id);
            const ms = Math.round((performance.now() - t0) * 100) / 100;
            if (msg.error) {
              reject(new Error(`MCP error ${msg.error.code}: ${msg.error.message}`));
            } else {
              resolve({ result: msg.result, ms });
            }
          }
        } catch {
          // ignore non-JSON lines if any
        }
      }
    });
    this.child.on('exit', (code) => {
      for (const [, { reject }] of this.pending) {
        reject(new Error(`chrome-devtools-mcp exited (${code}): ${this.stderrLog.slice(-400)}`));
      }
      this.pending.clear();
    });

    await this.request('initialize', {
      protocolVersion: '2024-11-05',
      capabilities: {},
      clientInfo: { name: 'gitviber-browser-bench', version: '1.0.0' },
    });
    this.notify('notifications/initialized');
  }

  notify(method, params = {}) {
    this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method, params }) + '\n');
  }

  request(method, params = {}, timeoutMs = 45000) {
    const id = this.nextId++;
    const t0 = performance.now();
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pending.has(id)) {
          this.pending.delete(id);
          reject(new Error(`MCP request ${method} timed out after ${timeoutMs}ms`));
        }
      }, timeoutMs);
      this.pending.set(id, {
        t0,
        resolve: (v) => { clearTimeout(timer); resolve(v); },
        reject: (e) => { clearTimeout(timer); reject(e); },
      });
      this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });
  }

  async listTools() {
    const { result, ms } = await this.request('tools/list', {});
    const json = JSON.stringify(result.tools);
    return { tools: result.tools, ms, tokens: countTokens(json) };
  }

  async callTool(name, args = {}, { allowError = false } = {}) {
    const { result, ms } = await this.request('tools/call', { name, arguments: args });
    const text = (result.content || [])
      .map((c) => (c.type === 'text' ? c.text : JSON.stringify(c)))
      .join('\n');
    if (result.isError && !allowError) {
      throw new Error(`MCP tool ${name} failed: ${text}`);
    }
    return { isError: Boolean(result.isError), text, raw: result, ms, tokens: countTokens(text) };
  }

  treeOpts() {
    return {
      rootPid: this.child?.pid ?? null,
      userDataDir: this.userDataDir,
    };
  }

  async close() {
    if (this.child) {
      try {
        // Gracefully collect full tree (MCP node + Chrome + all helpers) before terminating
        const procs = await collectProcessTree(this.treeOpts());
        const pids = [this.child.pid, ...procs.map((p) => p.pid)];
        await killPidsCleanly(pids, 2000);
      } catch {
        try { this.child.kill('SIGKILL'); } catch {}
      }
      this.child = null;
    }
    if (this.scratchDir) {
      fs.rmSync(this.scratchDir, { recursive: true, force: true });
      this.scratchDir = null;
      this.userDataDir = null;
    }
  }
}

/**
 * Helper to extract a pageId from Chrome DevTools MCP `new_page` / `list_pages` output.
 */
export function parseMcpPageId(text) {
  // Matches patterns like: "1: http://..." or "2: http://... [selected]"
  const lines = text.split('\n');
  let selected = null;
  let last = null;
  for (const line of lines) {
    const m = line.match(/^\s*(\d+):\s+\S+/);
    if (m) {
      const id = Number(m[1]);
      last = id;
      if (line.includes('[selected]')) selected = id;
    }
  }
  return selected ?? last;
}

/**
 * Helper to extract an element uid from a Chrome DevTools MCP accessibility snapshot
 * matching a predicate on the line.
 */
export function findMcpUid(snapshotText, matcher) {
  for (const line of snapshotText.split('\n')) {
    if (typeof matcher === 'string' ? line.includes(matcher) : matcher.test(line)) {
      const m = line.match(/\buid=([^\s]+)/);
      if (m) return m[1];
    }
  }
  return null;
}

/**
 * Helper to extract a GitViber ref (e.g. `e12` or `f1e2`) from a GitViber snapshot / `+` feedback line.
 */
export function findGitViberRef(text, matcher) {
  for (const line of text.split('\n')) {
    if (typeof matcher === 'string' ? line.includes(matcher) : matcher.test(line)) {
      const bracketed = line.match(/\[ref=((?:f\d+)?e\d+)\]/);
      if (bracketed) return bracketed[1];
      const m = line.match(/\b((?:f\d+)?e\d+)\b/);
      if (m) return m[1];
    }
  }
  return null;
}
