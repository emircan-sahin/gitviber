import assert from "node:assert/strict";
import { test } from "node:test";
import { source } from "./agentSource.ts";

// Sensitive-field masking tests for scripts/agent/read.js and scripts/agent/act.js:
// snapshot value previews, get value/text/attr, and fill read-back without --secret.
const AsyncFunction = Object.getPrototypeOf(async () => {}).constructor;
const agent = new AsyncFunction("input", "window", "document", "getComputedStyle", source);

interface Fake {
  nodeType: number;
  nodeValue?: string;
  localName?: string;
  childNodes: Fake[];
  textContent: string;
  value?: string;
  [key: string]: unknown;
}

const text = (value: string): Fake => ({ nodeType: 3, nodeValue: value, childNodes: [], textContent: value });

function el(
  tag: string,
  attrs: Record<string, string> = {},
  children: (Fake | string)[] = [],
  own: Record<string, unknown> = {},
): Fake {
  const childNodes = children.map((c) => (typeof c === "string" ? text(c) : c));
  const node: Fake = {
    nodeType: 1,
    localName: tag,
    childNodes,
    get textContent() {
      return childNodes.map((c) => c.textContent).join("");
    },
    style: { display: "block", visibility: "visible", cursor: "auto", getPropertyValue: () => "" },
    isConnected: true,
    getAttribute: (k: string) => attrs[k] ?? attrs[k.toLowerCase()] ?? null,
    hasAttribute: (k: string) => k in attrs || k.toLowerCase() in attrs,
    querySelector: () => null,
    querySelectorAll: () => [],
    scrollIntoView: () => {},
    focus: () => {},
    select: () => {},
    dispatchEvent: () => true,
    getBoundingClientRect: () => ({ x: 10, y: 20, width: 120, height: 30 }),
    getClientRects: () => [{}],
    getElementsByTagName: () => {
      const all: Fake[] = [];
      const visit = (n: Fake) => n.childNodes.filter((c) => c.nodeType === 1).forEach((c) => (all.push(c), visit(c)));
      visit(node);
      return all;
    },
    ...own,
  };
  return node;
}

function makePage(nodes: Fake[]) {
  const byId = new Map<string, Fake>();
  const walk = (n: Fake) => {
    const id = (typeof n.id === "string" && n.id) || n.getAttribute?.("id");
    if (id) byId.set(id, n);
    for (const c of n.childNodes) if (c.nodeType === 1) walk(c);
  };
  const body = el("body", {}, nodes);
  walk(body);
  const document = {
    body,
    documentElement: body,
    getElementById: (id: string) => byId.get(id) ?? null,
    querySelector: (css: string) => {
      if (css.startsWith("#")) return byId.get(css.slice(1)) ?? null;
      return null;
    },
    querySelectorAll: (css: string) => {
      const hit = document.querySelector(css);
      return hit ? [hit] : [];
    },
    elementFromPoint: () => body,
    execCommand: () => false,
  };
  const window: Record<string, unknown> = {
    innerWidth: 1280,
    innerHeight: 800,
    requestAnimationFrame: (cb: () => void) => cb(),
    getSelection: () => ({ selectAllChildren: () => {} }),
  };
  return { window, document, getComputedStyle: (e: Fake) => e.style };
}

async function run(p: ReturnType<typeof makePage>, input: Record<string, unknown>) {
  return JSON.parse(await agent(JSON.stringify(input), p.window, p.document, p.getComputedStyle));
}

function makeFillable(
  tag: string,
  attrs: Record<string, string>,
  own: Record<string, unknown> = {},
): Fake {
  let current = String(own.value ?? attrs.value ?? "");
  const accept = (own.accept as ((v: string) => string) | undefined) ?? ((v: string) => v);
  const { value: _v, accept: _a, ...rest } = own;
  const node = el(tag, attrs, [], rest);
  Object.defineProperty(node, "value", {
    get() {
      return current;
    },
    set(v: string) {
      current = accept(v);
    },
    enumerable: true,
    configurable: true,
  });
  return node;
}

test("snapshot masks sensitive inputs across type, autocomplete, data-* and name/id tokens", async () => {
  const cases: Array<[string, Record<string, string>, string]> = [
    ["pw-type", { type: "password", placeholder: "PW" }, "s3cr3tPass"],
    ["ac-cur-pw", { type: "text", autocomplete: "section-login current-password" }, "cur-pass-1"],
    ["ac-new-pw", { type: "text", autocomplete: "NEW-PASSWORD" }, "new-pass-2"],
    ["ac-otp", { type: "text", autocomplete: "section-a one-time-code" }, "482910"],
    ["ac-cc-num", { type: "text", autocomplete: "billing cc-number" }, "4111111111111111"],
    ["ac-cc-csc", { type: "text", autocomplete: "cc-csc" }, "742"],
    ["ac-cc-exp", { type: "text", autocomplete: "cc-exp" }, "12/29"],
    ["ac-cc-mo", { type: "text", autocomplete: "cc-exp-month" }, "12"],
    ["ac-cc-yr", { type: "text", autocomplete: "cc-exp-year" }, "2029"],
    ["attr-sens", { type: "text", "data-sensitive": "" }, "explicit-secret-1"],
    ["attr-priv", { type: "text", "data-private": "true" }, "explicit-secret-2"],
    ["attr-mask", { type: "text", "data-mask": "1" }, "explicit-secret-3"],
    ["attr-sec", { type: "text", "data-secret": "yes" }, "explicit-secret-4"],
    ["tok-password", { type: "text", name: "user_password" }, "val-password"],
    ["tok-passwd", { type: "text", name: "passwd" }, "val-passwd"],
    ["tok-passcode", { type: "text", name: "passcode" }, "val-passcode"],
    ["tok-pin", { type: "text", name: "pin" }, "9876"],
    ["tok-otp", { type: "text", id: "otp_code" }, "654321"],
    ["tok-otp-digit", { type: "text", name: "otp1" }, "7"],
    ["tok-totp", { type: "text", name: "totp" }, "112233"],
    ["tok-mfa", { type: "text", name: "mfa_code" }, "334455"],
    ["tok-mfa-camel", { type: "text", id: "mfaCode" }, "556677"],
    ["tok-2fa", { type: "text", name: "2fa" }, "778899"],
    ["tok-cvv", { type: "text", name: "cvv" }, "888"],
    ["tok-cvc", { type: "text", id: "card-cvc" }, "999"],
    ["tok-card-num", { type: "text", name: "card_number" }, "4242424242424242"],
    ["tok-api-key", { type: "text", id: "apiKey" }, "sk-proj-secret12345"],
    ["tok-apikey", { type: "text", name: "apikey" }, "ak-secret999"],
    ["tok-secret-key", { type: "text", name: "secret_key" }, "sec-key-999"],
    ["tok-priv-key", { type: "text", id: "privateKey" }, "priv-key-999"],
    ["tok-access", { type: "text", name: "access_token" }, "acc-tok-999"],
    ["tok-refresh", { type: "text", id: "refreshToken" }, "ref-tok-999"],
    ["tok-client-sec", { type: "text", name: "client_secret" }, "cli-sec-999"],
    ["tok-auth-tok", { type: "text", id: "authToken" }, "auth-tok-999"],
    ["tok-bearer-tok", { type: "text", name: "bearer_token" }, "bear-tok-999"],
  ];

  const nodes = cases.map(([id, attrs, value]) =>
    el("input", { id, ...attrs, value }, [], { id, value }),
  );
  // Also cover textarea with private_key, contenteditable with data-sensitive, and span with data-sensitive.
  nodes.push(
    el("textarea", { id: "ssh-priv", name: "private_key" }, [], { id: "ssh-priv", value: "BEGIN PRIVATE KEY SECRET" }),
    el("div", { id: "ce-sec", contenteditable: "true", "data-sensitive": "true" }, ["ce-secret-value"], { id: "ce-sec", isContentEditable: true }),
    el("span", { id: "span-sec", "data-sensitive": "true" }, ["inline-api-secret"], { id: "span-sec" }),
  );

  const p = makePage(nodes);
  const snap = await run(p, { cmd: "snapshot", all: true });
  assert.ok(!snap.error, snap.error);

  for (const [id, , raw] of cases) {
    assert.ok(!snap.out.includes(`value=${JSON.stringify(raw)}`), `snapshot leaked ${id}: ${raw}`);
    if (raw.length >= 4) assert.ok(!snap.out.includes(raw), `snapshot leaked ${id}: ${raw}`);
  }
  assert.ok(!snap.out.includes("BEGIN PRIVATE KEY SECRET"), "snapshot leaked textarea private_key");
  assert.ok(!snap.out.includes("ce-secret-value"), "snapshot leaked contenteditable data-sensitive");
  assert.ok(!snap.out.includes("inline-api-secret"), "snapshot leaked span data-sensitive");

  // Verify get value, get text, and get attr value all mask consistently.
  for (const [id, , raw] of cases) {
    const expected = "•".repeat(Math.min(raw.length, 8));
    assert.equal((await run(p, { cmd: "get", what: "value", target: `#${id}` })).out, expected, `get value #${id}`);
    assert.equal((await run(p, { cmd: "get", what: "attr", target: `#${id}`, names: ["value"] })).out, expected, `get attr value #${id}`);
    assert.equal((await run(p, { cmd: "get", what: "attr", target: `#${id}`, names: ["VALUE"] })).out, expected, `get attr VALUE #${id}`);
  }
  assert.equal((await run(p, { cmd: "get", what: "value", target: "#ssh-priv" })).out, "••••••••");
  assert.equal((await run(p, { cmd: "get", what: "value", target: "#ce-sec" })).out, "••••••••");
  assert.equal((await run(p, { cmd: "get", what: "text", target: "#ce-sec" })).out, "••••••••");
  assert.equal((await run(p, { cmd: "get", what: "text", target: "#span-sec" })).out, "••••••••");
});

test("non-sensitive fields are NOT over-masked in snapshot or get", async () => {
  const safeCases: Array<[string, Record<string, string>, string]> = [
    ["username", { type: "text", name: "username", autocomplete: "username" }, "alice"],
    ["email", { type: "email", name: "email", autocomplete: "email" }, "alice@example.test"],
    ["search", { type: "search", name: "search" }, "dark mode"],
    ["token_count", { type: "text", name: "token_count" }, "1024"],
    ["card_title", { type: "text", name: "card_title" }, "Sprint 42"],
    ["pass_through", { type: "text", name: "pass_through" }, "enabled"],
    ["secret_garden", { type: "text", name: "secret_garden" }, "Chapter 1"],
    ["password_hint", { type: "text", name: "password_hint" }, "First pet"],
    ["api_key_name", { type: "text", name: "api_key_name" }, "CI Deploy"],
    ["opt_out_false", { type: "text", name: "notes", "data-sensitive": "false", "data-private": "false", "data-mask": "false", "data-secret": "false" }, "visible note"],
    ["pinned", { type: "text", name: "pinned" }, "yes"],
    ["spinner", { type: "text", id: "spinner" }, "fast"],
  ];

  const nodes = safeCases.map(([id, attrs, value]) =>
    el("input", { id, ...attrs, value }, [], { id, value }),
  );
  // Non-input display elements whose id happens to be "password" or "api_key" must NOT be masked on get text.
  nodes.push(
    el("div", { id: "password" }, ["Password settings"], { id: "password" }),
    el("button", { id: "api_key" }, ["Generate API key"], { id: "api_key" }),
  );

  const p = makePage(nodes);
  const snap = await run(p, { cmd: "snapshot", all: true });
  assert.ok(!snap.error, snap.error);

  for (const [id, , raw] of safeCases) {
    assert.ok(snap.out.includes(`value=${JSON.stringify(raw)}`), `snapshot wrongly masked ${id}: ${snap.out}`);
    assert.equal((await run(p, { cmd: "get", what: "value", target: `#${id}` })).out, raw, `get value wrongly masked #${id}`);
    assert.equal((await run(p, { cmd: "get", what: "attr", target: `#${id}`, names: ["value"] })).out, raw, `get attr value wrongly masked #${id}`);
  }
  assert.equal((await run(p, { cmd: "get", what: "text", target: "#password" })).out, "Password settings");
  assert.equal((await run(p, { cmd: "get", what: "text", target: "#api_key" })).out, "Generate API key");
});

test("fill on sensitive inputs without --secret never echoes raw values in read-back or errors", async () => {
  // Attach prototype setters expected by act.js's setValue fallback.
  const prevInput = (globalThis as Record<string, unknown>).HTMLInputElement;
  const prevEvent = (globalThis as Record<string, unknown>).Event;
  const prevInputEvent = (globalThis as Record<string, unknown>).InputEvent;
  const prevPerf = (globalThis as Record<string, unknown>).performance;
  try {
    (globalThis as Record<string, unknown>).HTMLInputElement = {
      prototype: Object.defineProperty({}, "value", {
        set(this: Fake, v: string) {
          this.value = v;
        },
        configurable: true,
      }),
    };
    (globalThis as Record<string, unknown>).Event = class Event {
      type: string;
      constructor(type: string) {
        this.type = type;
      }
    };
    (globalThis as Record<string, unknown>).InputEvent = class InputEvent {
      type: string;
      constructor(type: string) {
        this.type = type;
      }
    };
    if (!globalThis.performance) {
      (globalThis as Record<string, unknown>).performance = { now: () => Date.now() };
    }

    const cc = makeFillable(
      "input",
      { id: "cc", type: "text", autocomplete: "cc-number" },
      {
        id: "cc",
        value: "",
        accept: (v: string) => v.replace(/\D/g, "").replace(/(\d{4})(?=\d)/g, "$1 "),
      },
    );
    const otp = makeFillable(
      "input",
      { id: "otp", type: "text", autocomplete: "section-a one-time-code" },
      { id: "otp", value: "", maxLength: 6, accept: (v: string) => v.slice(0, 6) },
    );
    const apiKey = makeFillable(
      "input",
      { id: "apiKey", type: "text", name: "apiKey" },
      { id: "apiKey", value: "old-secret", accept: () => "old-secret" },
    );
    const sensitive = makeFillable(
      "input",
      { id: "custom", type: "text", "data-sensitive": "true" },
      { id: "custom", value: "", accept: (v: string) => v.toUpperCase() },
    );
    const normal = makeFillable(
      "input",
      { id: "username", type: "text", name: "username" },
      { id: "username", value: "", accept: (v: string) => v.toLowerCase() },
    );

    const p = makePage([cc, otp, apiKey, sensitive, normal]);

    // Formatted credit card read-back hides the card number even without --secret.
    const ccRes = await run(p, { cmd: "fill", target: "#cc", text: "4111222233334444" });
    assert.equal(ccRes.out, "Filled textbox; the page shows it in its own format");
    assert.ok(!JSON.stringify(ccRes).includes("4111"));

    // Maxlength failure on OTP hides both input and truncated value.
    const otpRes = await run(p, { cmd: "fill", target: "#otp", text: "12345678" });
    assert.equal(otpRes.error, "textbox didn't take the secret: it holds something else (maxlength 6)");
    assert.ok(!JSON.stringify(otpRes).includes("123456"));

    // Stuck value on camelCase apiKey hides both old and new values.
    const keyRes = await run(p, { cmd: "fill", target: "#apiKey", text: "new-secret-999" });
    assert.equal(keyRes.error, "textbox didn't take the secret: it holds something else");
    assert.ok(!JSON.stringify(keyRes).includes("old-secret") && !JSON.stringify(keyRes).includes("new-secret"));

    // Explicit data-sensitive field hides reformatted output.
    const customRes = await run(p, { cmd: "fill", target: "#custom", text: "mysecret" });
    assert.equal(customRes.out, "Filled textbox; the page shows it in its own format");
    assert.ok(!JSON.stringify(customRes).includes("MYSECRET"));

    // Non-sensitive username still echoes formatted read-back as before.
    const userRes = await run(p, { cmd: "fill", target: "#username", text: "Alice" });
    assert.equal(userRes.out, 'Filled textbox; the page shows "alice"');
  } finally {
    if (prevInput === undefined) delete (globalThis as Record<string, unknown>).HTMLInputElement;
    else (globalThis as Record<string, unknown>).HTMLInputElement = prevInput;
    if (prevEvent === undefined) delete (globalThis as Record<string, unknown>).Event;
    else (globalThis as Record<string, unknown>).Event = prevEvent;
    if (prevInputEvent === undefined) delete (globalThis as Record<string, unknown>).InputEvent;
    else (globalThis as Record<string, unknown>).InputEvent = prevInputEvent;
    if (prevPerf === undefined) delete (globalThis as Record<string, unknown>).performance;
    else (globalThis as Record<string, unknown>).performance = prevPerf;
  }
});
