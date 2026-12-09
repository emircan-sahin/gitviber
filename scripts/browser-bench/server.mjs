#!/usr/bin/env node
/**
 * Local deterministic benchmark fixture server (zero external dependencies).
 * Serves three realistic web app fixtures on 127.0.0.1 for apples-to-apples
 * browser automation benchmarks (GitViber Browser vs Chrome DevTools MCP).
 *
 * Usage:
 *   node scripts/browser-bench/server.mjs [--port 0]
 * Or import { startFixtureServer } from './server.mjs'
 */

import http from 'node:http';
import { URL } from 'node:url';

function generateCampaigns() {
  const channels = ['Search', 'Display', 'Shopping', 'Video'];
  const regions = ['US', 'EMEA', 'APAC', 'LATAM'];
  const themes = ['Brand Core', 'Retargeting', 'Non-Brand', 'Launch Promo', 'Competitor'];
  const rows = [];
  for (let i = 1; i <= 200; i++) {
    const id = `CMP-${String(i).padStart(3, '0')}`;
    const channel = channels[(i - 1) % channels.length];
    const region = regions[(i - 1) % regions.length];
    const theme = themes[(i - 1) % themes.length];
    const status = i % 3 === 0 ? 'Paused' : 'Active';
    const budget = 150 + ((i * 37) % 1850);
    const clicks = 420 + ((i * 193) % 9400);
    const ctr = (1.2 + ((i * 17) % 58) / 10).toFixed(2);
    const roas = (1.8 + ((i * 23) % 45) / 10).toFixed(2);
    rows.push({
      id,
      name: `${channel} - ${region} ${theme} #${String(i).padStart(3, '0')}`,
      channel,
      status,
      budget,
      clicks,
      ctr: `${ctr}%`,
      roas: `${roas}x`,
    });
  }
  return rows;
}

function escapeHtml(s) {
  return String(s)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function renderFixtureA(campaigns) {
  const campaignsJson = JSON.stringify(campaigns);
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>AdPulse Campaign Manager (Fixture A)</title>
  <style>
    * { box-sizing: border-box; }
    body { margin: 0; font-family: -apple-system, BlinkMacSystemFont, sans-serif; background: #0f172a; color: #e2e8f0; font-size: 13px; }
    header { padding: 14px 20px; background: #1e293b; border-bottom: 1px solid #334155; display: flex; align-items: center; justify-content: space-between; }
    header h1 { margin: 0; font-size: 16px; }
    .kpis { display: grid; grid-template-columns: repeat(4, 1fr); gap: 12px; padding: 14px 20px; }
    .kpi { background: #1e293b; border: 1px solid #334155; border-radius: 8px; padding: 10px 14px; }
    .kpi .label { color: #94a3b8; font-size: 11px; text-transform: uppercase; }
    .kpi .val { font-size: 20px; font-weight: 600; margin-top: 4px; }
    .toolbar { display: flex; gap: 10px; padding: 0 20px 12px; align-items: center; flex-wrap: wrap; }
    input, select, button { font: inherit; border-radius: 6px; border: 1px solid #475569; background: #0f172a; color: #f8fafc; padding: 6px 10px; }
    button { cursor: pointer; background: #2563eb; border-color: #2563eb; font-weight: 500; }
    button.secondary { background: #334155; border-color: #475569; }
    button.small { padding: 4px 8px; font-size: 12px; }
    .table-wrap { padding: 0 20px 24px; }
    table { width: 100%; border-collapse: collapse; background: #1e293b; border: 1px solid #334155; }
    th, td { text-align: left; padding: 7px 10px; border-bottom: 1px solid #334155; }
    th { background: #0f172a; color: #94a3b8; font-weight: 600; position: sticky; top: 0; }
    .badge { display: inline-block; padding: 2px 7px; border-radius: 99px; font-size: 11px; font-weight: 600; }
    .badge.Active { background: #064e3b; color: #6ee7b7; }
    .badge.Paused { background: #451a03; color: #fdba74; }
    .actions { display: flex; gap: 6px; }
    #toast { position: fixed; top: 14px; right: 20px; background: #065f46; color: #ecfdf5; border: 1px solid #10b981; padding: 10px 14px; border-radius: 8px; display: none; z-index: 30; }
    #toast.visible { display: block; }
    .modal-backdrop { position: fixed; inset: 0; background: rgba(2, 6, 23, 0.72); display: none; align-items: center; justify-content: center; z-index: 40; }
    .modal-backdrop.open { display: flex; }
    .modal { background: #1e293b; border: 1px solid #475569; border-radius: 10px; width: 420px; padding: 18px; }
    .modal h2 { margin: 0 0 12px; font-size: 16px; }
    .field { margin-bottom: 12px; display: flex; flex-direction: column; gap: 4px; }
    .field.inline { flex-direction: row; align-items: center; gap: 8px; }
    .modal-footer { display: flex; justify-content: flex-end; gap: 8px; margin-top: 14px; }
  </style>
</head>
<body>
  <header>
    <h1>AdPulse Campaign Manager</h1>
    <div id="row-count" aria-live="polite">Showing 200 of 200 campaigns</div>
  </header>

  <section class="kpis" aria-label="Account summary">
    <div class="kpi"><div class="label">Total Campaigns</div><div class="val" id="kpi-total">200</div></div>
    <div class="kpi"><div class="label">Active Campaigns</div><div class="val" id="kpi-active">134</div></div>
    <div class="kpi"><div class="label">Daily Budget Pool</div><div class="val" id="kpi-budget">$0</div></div>
    <div class="kpi"><div class="label">Avg ROAS</div><div class="val" id="kpi-roas">3.92x</div></div>
  </section>

  <section class="toolbar" aria-label="Campaign filters">
    <input id="campaign-search" type="search" aria-label="Search campaigns" placeholder="Search campaigns (e.g. CMP-042)..." style="width: 280px" />
    <select id="status-filter" aria-label="Status filter">
      <option value="All">All Statuses</option>
      <option value="Active">Active</option>
      <option value="Paused">Paused</option>
    </select>
    <select id="channel-filter" aria-label="Channel filter">
      <option value="All">All Channels</option>
      <option value="Search">Search</option>
      <option value="Display">Display</option>
      <option value="Shopping">Shopping</option>
      <option value="Video">Video</option>
    </select>
    <button id="reset-filters" type="button" class="secondary">Reset Filters</button>
  </section>

  <div id="toast" role="status" aria-live="polite"></div>

  <main class="table-wrap">
    <table aria-label="Campaign performance table">
      <thead>
        <tr>
          <th>ID</th>
          <th>Campaign</th>
          <th>Channel</th>
          <th>Status</th>
          <th>Daily Budget</th>
          <th>Clicks</th>
          <th>CTR</th>
          <th>ROAS</th>
          <th>Actions</th>
        </tr>
      </thead>
      <tbody id="campaign-tbody"></tbody>
    </table>
  </main>

  <div id="modal-backdrop" class="modal-backdrop" hidden>
    <div id="budget-modal" class="modal" role="dialog" aria-modal="true" aria-labelledby="modal-title">
      <h2 id="modal-title">Edit Daily Budget</h2>
      <p id="modal-subtitle" style="margin: 0 0 12px; color: #94a3b8;"></p>
      <div class="field">
        <label for="modal-budget">Daily Budget (USD)</label>
        <input id="modal-budget" type="number" aria-label="Daily Budget (USD)" min="10" max="50000" step="1" />
      </div>
      <div class="field">
        <label for="modal-reason">Change Reason</label>
        <input id="modal-reason" type="text" aria-label="Change Reason" placeholder="e.g. Q3 peak demand" />
      </div>
      <div class="field inline">
        <input id="modal-confirm" type="checkbox" aria-label="Confirm budget update" />
        <label for="modal-confirm">Confirm budget update</label>
      </div>
      <div class="modal-footer">
        <button id="modal-cancel" type="button" class="secondary">Cancel</button>
        <button id="modal-save" type="button">Save Changes</button>
      </div>
    </div>
  </div>

  <script>
    const campaigns = ${campaignsJson};
    let editingId = null;

    const tbody = document.getElementById('campaign-tbody');
    const searchEl = document.getElementById('campaign-search');
    const statusEl = document.getElementById('status-filter');
    const channelEl = document.getElementById('channel-filter');
    const rowCountEl = document.getElementById('row-count');
    const toastEl = document.getElementById('toast');
    const backdropEl = document.getElementById('modal-backdrop');
    const modalSubtitle = document.getElementById('modal-subtitle');
    const modalBudget = document.getElementById('modal-budget');
    const modalReason = document.getElementById('modal-reason');
    const modalConfirm = document.getElementById('modal-confirm');

    function updateKpis() {
      const active = campaigns.filter(c => c.status === 'Active');
      const totalBudget = active.reduce((acc, c) => acc + Number(c.budget), 0);
      document.getElementById('kpi-total').textContent = String(campaigns.length);
      document.getElementById('kpi-active').textContent = String(active.length);
      document.getElementById('kpi-budget').textContent = '$' + totalBudget.toLocaleString('en-US');
    }

    function renderTable() {
      const q = searchEl.value.trim().toLowerCase();
      const st = statusEl.value;
      const ch = channelEl.value;
      const filtered = campaigns.filter(c => {
        if (st !== 'All' && c.status !== st) return false;
        if (ch !== 'All' && c.channel !== ch) return false;
        if (q && !c.id.toLowerCase().includes(q) && !c.name.toLowerCase().includes(q)) return false;
        return true;
      });
      rowCountEl.textContent = 'Showing ' + filtered.length + ' of ' + campaigns.length + ' campaigns';
      const frag = document.createDocumentFragment();
      for (const c of filtered) {
        const tr = document.createElement('tr');
        tr.dataset.id = c.id;
        tr.innerHTML =
          '<td>' + c.id + '</td>' +
          '<td>' + c.name + '</td>' +
          '<td>' + c.channel + '</td>' +
          '<td><span class="badge ' + c.status + '">' + c.status + '</span></td>' +
          '<td class="budget-cell">$' + Number(c.budget).toFixed(2) + '</td>' +
          '<td>' + c.clicks.toLocaleString('en-US') + '</td>' +
          '<td>' + c.ctr + '</td>' +
          '<td>' + c.roas + '</td>' +
          '<td class="actions">' +
            '<button type="button" class="small secondary toggle-btn" data-id="' + c.id + '" aria-label="Toggle ' + c.id + '">' + (c.status === 'Active' ? 'Pause' : 'Resume') + '</button>' +
            '<button type="button" class="small edit-btn" data-id="' + c.id + '" aria-label="Edit Budget ' + c.id + '">Edit Budget</button>' +
          '</td>';
        frag.appendChild(tr);
      }
      tbody.innerHTML = '';
      tbody.appendChild(frag);
    }

    function openModal(id) {
      const c = campaigns.find(x => x.id === id);
      if (!c) return;
      editingId = id;
      modalSubtitle.textContent = c.id + ' — ' + c.name;
      modalBudget.value = String(c.budget);
      modalReason.value = '';
      modalConfirm.checked = false;
      backdropEl.hidden = false;
      backdropEl.classList.add('open');
    }

    function closeModal() {
      editingId = null;
      backdropEl.classList.remove('open');
      backdropEl.hidden = true;
    }

    tbody.addEventListener('click', (e) => {
      const editBtn = e.target.closest('.edit-btn');
      if (editBtn) {
        openModal(editBtn.dataset.id);
        return;
      }
      const toggleBtn = e.target.closest('.toggle-btn');
      if (toggleBtn) {
        const c = campaigns.find(x => x.id === toggleBtn.dataset.id);
        if (c) {
          c.status = c.status === 'Active' ? 'Paused' : 'Active';
          updateKpis();
          renderTable();
        }
      }
    });

    searchEl.addEventListener('input', renderTable);
    statusEl.addEventListener('change', renderTable);
    channelEl.addEventListener('change', renderTable);
    document.getElementById('reset-filters').addEventListener('click', () => {
      searchEl.value = '';
      statusEl.value = 'All';
      channelEl.value = 'All';
      renderTable();
    });
    document.getElementById('modal-cancel').addEventListener('click', closeModal);

    document.getElementById('modal-save').addEventListener('click', async () => {
      if (!editingId) return;
      const newBudget = Number(modalBudget.value);
      const reason = modalReason.value.trim();
      if (!modalConfirm.checked) {
        toastEl.textContent = 'Please confirm budget update before saving';
        toastEl.classList.add('visible');
        return;
      }
      const id = editingId;
      const res = await fetch('/api/campaigns/update', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ id, budget: newBudget, reason }),
      });
      const data = await res.json();
      if (data.ok) {
        const c = campaigns.find(x => x.id === id);
        if (c) c.budget = newBudget;
        updateKpis();
        renderTable();
        closeModal();
        toastEl.textContent = 'Saved budget $' + newBudget.toFixed(2) + ' for ' + id;
        toastEl.classList.add('visible');
        // Trigger deterministic guardrail audit check (HTTP 400 + console.error)
        const audit = await fetch('/api/campaigns/audit?id=' + encodeURIComponent(id) + '&budget=' + encodeURIComponent(newBudget));
        if (!audit.ok) {
          const err = await audit.json();
          console.error('[budget-guard] ' + id + ': ' + err.error + ' (HTTP ' + audit.status + ')');
        }
      }
    });

    updateKpis();
    renderTable();
  </script>
</body>
</html>`;
}

function renderFixtureB() {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Workspace Settings — Shadow DOM & Iframe (Fixture B)</title>
  <style>
    * { box-sizing: border-box; }
    body { margin: 0; padding: 20px; font-family: -apple-system, BlinkMacSystemFont, sans-serif; background: #0f172a; color: #e2e8f0; font-size: 14px; }
    h1 { margin: 0 0 16px; font-size: 18px; }
    .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; max-width: 1120px; }
    .card { background: #1e293b; border: 1px solid #334155; border-radius: 10px; padding: 16px; }
    .card h2 { margin: 0 0 10px; font-size: 15px; }
    input, button { font: inherit; border-radius: 6px; border: 1px solid #475569; background: #0f172a; color: #f8fafc; padding: 7px 10px; }
    button { cursor: pointer; background: #2563eb; border-color: #2563eb; }
    button.secondary { background: #334155; border-color: #475569; }
    .row { display: flex; gap: 8px; align-items: center; margin-top: 8px; }
    .menu { margin-top: 8px; background: #0f172a; border: 1px solid #475569; border-radius: 8px; padding: 6px; display: flex; flex-direction: column; gap: 4px; width: 220px; }
    .menu button { text-align: left; background: transparent; border-color: transparent; }
    .menu button:hover { background: #1e293b; }
    .alert { margin-top: 10px; padding: 8px 10px; border-radius: 6px; background: #7f1d1d; color: #fecaca; border: 1px solid #ef4444; }
    .status { margin-top: 8px; color: #93c5fd; font-size: 13px; }
    iframe { width: 100%; height: 150px; border: 1px solid #475569; border-radius: 8px; background: #0f172a; }
  </style>
</head>
<body>
  <h1>Workspace Settings & Diagnostics (Fixture B)</h1>
  <div class="grid">
    <section class="card">
      <h2>1. Open Shadow DOM Web Component</h2>
      <shadow-profile-card id="shadow-host"></shadow-profile-card>
    </section>

    <section class="card">
      <h2>2. Same-Origin Iframe Panel</h2>
      <iframe id="billing-frame" src="/fixture-b-frame" title="Billing Details Frame"></iframe>
    </section>

    <section class="card">
      <h2>3. Dynamic Revealed Menu & Validation</h2>
      <button id="actions-menu-btn" type="button" aria-haspopup="menu" aria-expanded="false">More Actions</button>
      <div id="menu-mount"></div>
      <div id="validation-mount"></div>
    </section>

    <section class="card">
      <h2>4. Secret / Credential Field</h2>
      <label for="api-secret">API Secret</label>
      <div class="row">
        <input id="api-secret" type="password" aria-label="API Secret" placeholder="Enter API secret" />
        <button id="save-secret" type="button">Save Secret</button>
      </div>
      <div id="secret-status" class="status" role="status">No secret saved</div>
    </section>
  </div>

  <script>
    window.__benchShadow = { value: '', isTrusted: false, keydownTrusted: false, verified: false };

    class ShadowProfileCard extends HTMLElement {
      constructor() {
        super();
        const root = this.attachShadow({ mode: 'open' });
        root.innerHTML =
          '<style>' +
          'label { display: block; margin-bottom: 6px; font-size: 13px; color: #cbd5e1; }' +
          '.row { display: flex; gap: 8px; align-items: center; }' +
          'input { font: inherit; border-radius: 6px; border: 1px solid #475569; background: #0f172a; color: #f8fafc; padding: 7px 10px; flex: 1; }' +
          'button { font: inherit; border-radius: 6px; border: 1px solid #2563eb; background: #2563eb; color: #fff; padding: 7px 12px; cursor: pointer; }' +
          '.meta { margin-top: 8px; font-size: 13px; color: #86efac; }' +
          '</style>' +
          '<label for="shadow-handle">Shadow Handle</label>' +
          '<div class="row">' +
            '<input id="shadow-handle" type="text" aria-label="Shadow Handle" placeholder="@handle" />' +
            '<button id="shadow-verify" type="button">Verify Shadow</button>' +
          '</div>' +
          '<div id="shadow-status" class="meta" data-testid="shadow-trusted">handle= trusted=false</div>';

        const input = root.getElementById('shadow-handle');
        const btn = root.getElementById('shadow-verify');
        const status = root.getElementById('shadow-status');

        const sync = () => {
          status.textContent =
            'handle=' + window.__benchShadow.value +
            ' trusted=' + String(window.__benchShadow.isTrusted) +
            ' verified=' + String(window.__benchShadow.verified);
        };

        input.addEventListener('keydown', (e) => {
          if (e.isTrusted) window.__benchShadow.keydownTrusted = true;
        });
        input.addEventListener('input', (e) => {
          window.__benchShadow.value = input.value;
          window.__benchShadow.isTrusted = Boolean(e.isTrusted || window.__benchShadow.keydownTrusted);
          sync();
        });
        btn.addEventListener('click', (e) => {
          window.__benchShadow.verified = true;
          if (e.isTrusted) window.__benchShadow.clickTrusted = true;
          sync();
        });
      }
    }
    customElements.define('shadow-profile-card', ShadowProfileCard);

    const menuBtn = document.getElementById('actions-menu-btn');
    const menuMount = document.getElementById('menu-mount');
    const validationMount = document.getElementById('validation-mount');

    menuBtn.addEventListener('click', () => {
      if (menuMount.firstChild) {
        menuMount.innerHTML = '';
        menuBtn.setAttribute('aria-expanded', 'false');
        return;
      }
      menuBtn.setAttribute('aria-expanded', 'true');
      const menu = document.createElement('div');
      menu.id = 'actions-menu';
      menu.className = 'menu';
      menu.setAttribute('role', 'menu');
      menu.innerHTML =
        '<button type="button" role="menuitem" id="menu-export">Export CSV</button>' +
        '<button type="button" role="menuitem" id="menu-duplicate">Duplicate Draft</button>' +
        '<button type="button" role="menuitem" id="menu-validate">Trigger Validation</button>';
      menuMount.appendChild(menu);

      menu.querySelector('#menu-validate').addEventListener('click', async () => {
        validationMount.innerHTML = '<div class="alert" role="alert">Validation Error: Email is required</div>';
        console.error('ValidationError: Email is required');
        await fetch('/api/validate', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ email: '' }),
        });
      });
    });

    const secretInput = document.getElementById('api-secret');
    const secretStatus = document.getElementById('secret-status');
    document.getElementById('save-secret').addEventListener('click', () => {
      secretStatus.textContent = 'Secret saved (length=' + secretInput.value.length + ')';
    });
  </script>
</body>
</html>`;
}

function renderFixtureBFrame() {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Billing Details Frame</title>
  <style>
    body { margin: 0; padding: 12px; font-family: -apple-system, BlinkMacSystemFont, sans-serif; background: #0f172a; color: #e2e8f0; font-size: 13px; }
    .row { display: flex; gap: 8px; margin-top: 6px; }
    input, button { font: inherit; border-radius: 6px; border: 1px solid #475569; background: #1e293b; color: #f8fafc; padding: 6px 10px; }
    button { background: #2563eb; border-color: #2563eb; cursor: pointer; }
    #iframe-status { margin-top: 10px; color: #86efac; }
  </style>
</head>
<body>
  <label for="iframe-vat">VAT Number</label>
  <div class="row">
    <input id="iframe-vat" type="text" aria-label="VAT Number" placeholder="EU-123456" />
    <button id="iframe-apply" type="button">Apply VAT</button>
  </div>
  <div id="iframe-status" role="status">VAT Pending</div>
  <script>
    const vat = document.getElementById('iframe-vat');
    const status = document.getElementById('iframe-status');
    document.getElementById('iframe-apply').addEventListener('click', () => {
      status.textContent = 'VAT Applied: ' + vat.value.trim();
    });
  </script>
</body>
</html>`;
}

function renderFixtureCLogin() {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Sign In (Fixture C)</title>
  <style>
    body { margin: 0; min-height: 100vh; display: grid; place-items: center; font-family: -apple-system, BlinkMacSystemFont, sans-serif; background: #0f172a; color: #e2e8f0; }
    form { background: #1e293b; border: 1px solid #334155; border-radius: 10px; padding: 20px; width: 320px; display: flex; flex-direction: column; gap: 10px; }
    input, button { font: inherit; border-radius: 6px; border: 1px solid #475569; background: #0f172a; color: #f8fafc; padding: 8px 10px; }
    button { background: #2563eb; border-color: #2563eb; cursor: pointer; font-weight: 600; }
  </style>
</head>
<body>
  <form id="login-form">
    <h1 style="margin:0; font-size:18px;">Bench Auth Sign In</h1>
    <label for="login-user">Username</label>
    <input id="login-user" type="text" aria-label="Username" placeholder="alice" required />
    <label for="login-pass">Password</label>
    <input id="login-pass" type="password" aria-label="Password" placeholder="secret" required />
    <button id="login-submit" type="submit">Sign In</button>
  </form>
  <script>
    document.getElementById('login-form').addEventListener('submit', async (e) => {
      e.preventDefault();
      const user = document.getElementById('login-user').value.trim();
      const pass = document.getElementById('login-pass').value;
      const res = await fetch('/api/login', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ user, pass }),
      });
      if (res.ok) {
        window.location.href = '/fixture-c/protected';
      }
    });
  </script>
</body>
</html>`;
}

function renderFixtureCProtected(user) {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Protected Workspace (Fixture C)</title>
  <style>
    body { margin: 0; padding: 28px; font-family: -apple-system, BlinkMacSystemFont, sans-serif; background: #0f172a; color: #e2e8f0; }
    .card { max-width: 480px; background: #1e293b; border: 1px solid #334155; border-radius: 10px; padding: 20px; }
  </style>
</head>
<body>
  <div class="card">
    <h1>${user ? 'Protected Workspace' : 'Unauthorized'}</h1>
    <p id="auth-user">${user ? `Signed in as ${escapeHtml(user)}` : 'Not signed in'}</p>
    <a href="/fixture-c/login" style="color:#93c5fd;">Back to Sign In</a>
  </div>
</body>
</html>`;
}

function renderFixtureCAnimated() {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Live Telemetry Canvas (Fixture C)</title>
  <style>
    body { margin: 0; padding: 20px; font-family: -apple-system, BlinkMacSystemFont, sans-serif; background: #0f172a; color: #e2e8f0; }
    .cards { display: flex; gap: 12px; margin-bottom: 16px; }
    .pulse-card { flex: 1; background: #1e293b; border: 1px solid #334155; border-radius: 10px; padding: 14px; animation: pulseBorder 1.8s ease-in-out infinite; }
    @keyframes pulseBorder {
      0%, 100% { border-color: #334155; transform: translateY(0px); }
      50% { border-color: #38bdf8; transform: translateY(-2px); }
    }
    canvas { width: 100%; max-width: 960px; height: 420px; background: #020617; border: 1px solid #334155; border-radius: 10px; display: block; }
  </style>
</head>
<body>
  <h1>Live Telemetry Stream (Animated Media Stress)</h1>
  <div class="cards">
    <div class="pulse-card"><div>Frames Drawn</div><strong id="frame-count">0</strong></div>
    <div class="pulse-card"><div>Live Throughput</div><strong id="ticker-val">1200 req/s</strong></div>
    <div class="pulse-card"><div>Active Nodes</div><strong>250</strong></div>
  </div>
  <canvas id="perf-canvas" width="960" height="420"></canvas>
  <script>
    const canvas = document.getElementById('perf-canvas');
    const ctx = canvas.getContext('2d');
    const particles = Array.from({ length: 250 }, (_, i) => ({
      x: (i * 37) % canvas.width,
      y: (i * 53) % canvas.height,
      vx: ((i % 7) - 3) * 0.8 + 0.5,
      vy: ((i % 5) - 2) * 0.8 + 0.4,
      r: 2 + (i % 4),
      hue: (i * 11) % 360,
    }));
    let frames = 0;
    const frameEl = document.getElementById('frame-count');
    const tickerEl = document.getElementById('ticker-val');

    function tick() {
      frames++;
      ctx.fillStyle = 'rgba(2, 6, 23, 0.25)';
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      for (const p of particles) {
        p.x += p.vx;
        p.y += p.vy;
        if (p.x < 0 || p.x > canvas.width) p.vx *= -1;
        if (p.y < 0 || p.y > canvas.height) p.vy *= -1;
        ctx.beginPath();
        ctx.fillStyle = 'hsl(' + p.hue + ', 80%, 60%)';
        ctx.arc(p.x, p.y, p.r, 0, Math.PI * 2);
        ctx.fill();
      }
      if (frames % 15 === 0) frameEl.textContent = String(frames);
      requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);

    setInterval(() => {
      tickerEl.textContent = (1100 + ((frames * 13) % 400)) + ' req/s';
    }, 250);
  </script>
</body>
</html>`;
}

function parseCookies(cookieHeader) {
  const out = {};
  if (!cookieHeader) return out;
  for (const part of cookieHeader.split(';')) {
    const idx = part.indexOf('=');
    if (idx === -1) continue;
    out[part.slice(0, idx).trim()] = decodeURIComponent(part.slice(idx + 1).trim());
  }
  return out;
}

function readJsonBody(req) {
  return new Promise((resolve, reject) => {
    let raw = '';
    req.on('data', (chunk) => {
      raw += chunk;
      if (raw.length > 1024 * 1024) reject(new Error('Body too large'));
    });
    req.on('end', () => {
      try {
        resolve(raw ? JSON.parse(raw) : {});
      } catch (err) {
        reject(err);
      }
    });
    req.on('error', reject);
  });
}

export async function startFixtureServer({ port = 0, host = '127.0.0.1' } = {}) {
  let campaigns = generateCampaigns();

  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url, `http://${host}`);
    const pathname = url.pathname;

    try {
      if (req.method === 'GET' && pathname === '/health') {
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ ok: true, fixtures: ['/fixture-a', '/fixture-b', '/fixture-c/login', '/fixture-c/animated'] }));
        return;
      }

      if (req.method === 'POST' && pathname === '/api/reset') {
        campaigns = generateCampaigns();
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ ok: true }));
        return;
      }

      if (req.method === 'GET' && pathname === '/') {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end(`<!doctype html><html><body><h1>Browser Benchmark Fixtures</h1><ul>
          <li><a href="/fixture-a">Fixture A — 200-Row Campaign Dashboard</a></li>
          <li><a href="/fixture-b">Fixture B — Shadow DOM, Iframe, Menu, Secret</a></li>
          <li><a href="/fixture-c/login">Fixture C — Multi-tab Auth Login</a></li>
          <li><a href="/fixture-c/animated">Fixture C — Animated Canvas / CSS Stress</a></li>
        </ul></body></html>`);
        return;
      }

      if (req.method === 'GET' && pathname === '/fixture-a') {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(renderFixtureA(campaigns));
        return;
      }

      if (req.method === 'POST' && pathname === '/api/campaigns/update') {
        const body = await readJsonBody(req);
        const target = campaigns.find((c) => c.id === body.id);
        if (!target) {
          res.writeHead(404, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({ ok: false, error: 'Campaign not found' }));
          return;
        }
        target.budget = Number(body.budget);
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ ok: true, id: target.id, budget: target.budget, reason: body.reason || '' }));
        return;
      }

      if (req.method === 'GET' && pathname === '/api/campaigns/audit') {
        const id = url.searchParams.get('id') || 'unknown';
        res.writeHead(400, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({
          ok: false,
          code: 'BUDGET_GUARDRAIL',
          id,
          error: 'Budget jump exceeds 20% guardrail',
        }));
        return;
      }

      if (req.method === 'GET' && pathname === '/fixture-b') {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(renderFixtureB());
        return;
      }

      if (req.method === 'GET' && pathname === '/fixture-b-frame') {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(renderFixtureBFrame());
        return;
      }

      if (req.method === 'POST' && pathname === '/api/validate') {
        res.writeHead(422, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ ok: false, error: 'Email is required' }));
        return;
      }

      if (req.method === 'GET' && pathname === '/fixture-c/login') {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(renderFixtureCLogin());
        return;
      }

      if (req.method === 'POST' && pathname === '/api/login') {
        const body = await readJsonBody(req);
        const user = String(body.user || 'guest').replace(/[^a-zA-Z0-9_.-]/g, '');
        res.writeHead(200, {
          'Content-Type': 'application/json',
          'Set-Cookie': `bench_sid=${encodeURIComponent(user)}; Path=/; HttpOnly`,
        });
        res.end(JSON.stringify({ ok: true, user }));
        return;
      }

      if (req.method === 'GET' && pathname === '/fixture-c/protected') {
        const cookies = parseCookies(req.headers.cookie);
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(renderFixtureCProtected(cookies.bench_sid || null));
        return;
      }

      if (req.method === 'GET' && pathname === '/fixture-c/animated') {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(renderFixtureCAnimated());
        return;
      }

      res.writeHead(404, { 'Content-Type': 'text/plain' });
      res.end('Not found');
    } catch (err) {
      res.writeHead(500, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ ok: false, error: err.message }));
    }
  });

  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, host, resolve);
  });

  const addr = server.address();
  const baseUrl = `http://${host}:${addr.port}`;

  return {
    server,
    port: addr.port,
    baseUrl,
    reset() {
      campaigns = generateCampaigns();
    },
    async close() {
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const portIdx = process.argv.indexOf('--port');
  const port = portIdx !== -1 ? Number(process.argv[portIdx + 1]) : 4173;
  const srv = await startFixtureServer({ port });
  console.log(`Fixture server listening on ${srv.baseUrl}`);
  const stop = async () => {
    await srv.close();
    process.exit(0);
  };
  process.on('SIGINT', stop);
  process.on('SIGTERM', stop);
}
