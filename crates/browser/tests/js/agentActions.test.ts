import assert from "node:assert/strict";
import { test } from "node:test";
import { source } from "./agentSource.ts";

// scripts/agent/ acting on a stand-in page: an action happens only on an element a person
// could act on, and fill, select and check read back what they did.
const AsyncFunction = Object.getPrototypeOf(async () => {}).constructor;
const globals = ["window", "document", "getComputedStyle", "Event", "InputEvent", "MouseEvent", "PointerEvent", "KeyboardEvent", "HTMLInputElement", "HTMLTextAreaElement", "MutationObserver", "location"];
const agent = new AsyncFunction("input", ...globals, source);

class FakeEvent {
  type: string;
  constructor(type: string, init: Record<string, unknown> = {}) {
    this.type = type;
    Object.assign(this, init);
  }
}

// The value setter fill goes through, as a page's framework sees it; `accept` stands for what the
// page or the browser keeps of it (a maxlength, a mask).
const valueSetter = {
  prototype: Object.defineProperty({}, "value", {
    set(this: Node, v: string) {
      this.value = this.accept ? this.accept(v) : v;
    },
  }),
};

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface Node {
  localName: string;
  childNodes: Node[];
  parentNode: Node | null;
  parentElement: Node | null;
  style: Record<string, string>;
  box: Box;
  events: string[];
  [key: string]: any;
}

function el(tag: string, attrs: Record<string, string> = {}, children: (Node | string)[] = [], own: Record<string, unknown> = {}): Node {
  const kids = children.map((c) => (typeof c === "string" ? ({ nodeType: 3, nodeValue: c, textContent: c, childNodes: [] } as unknown as Node) : c));
  const node: Node = {
    nodeType: 1,
    localName: tag,
    childNodes: kids,
    parentNode: null,
    parentElement: null,
    style: { display: "block", visibility: "visible", cursor: "auto" },
    box: { x: 10, y: 20, width: 100, height: 30 },
    events: [],
    isConnected: true,
    get textContent(): string {
      return kids.map((c) => c.textContent).join("");
    },
    getAttribute: (k: string) => attrs[k] ?? null,
    hasAttribute: (k: string) => k in attrs,
    setAttribute: (k: string, v: string) => void (attrs[k] = v),
    matches: (css: string) => css === ":disabled" && node.disabled === true,
    getElementsByTagName: () => all(node),
    getClientRects: () => (node.style.display === "none" ? [] : [node.box]),
    getBoundingClientRect: () => node.box,
    scrollIntoView: () => {},
    focus: () => node.events.push("focus"),
    select: () => {},
    click: () => {
      node.events.push("click");
      node.onClick?.();
    },
    dispatchEvent: (e: FakeEvent) => {
      node.events.push(e.type);
      node.on?.[e.type]?.();
      return true;
    },
    contains: (other: Node | null) => {
      for (let n = other; n; n = n.parentNode) if (n === node) return true;
      return false;
    },
    ...own,
  };
  if (own.style) node.style = { display: "block", visibility: "visible", cursor: "auto", ...(own.style as object) };
  for (const kid of kids) {
    kid.parentNode = node;
    kid.parentElement = node;
  }
  return node;
}

type Mutation = { type: string; addedNodes?: { nodeType: number }[]; removedNodes?: { nodeType: number }[] };

/** The page's one MutationObserver, which a test's page fires as it changes. */
class Observer {
  static live: Observer | null = null;
  pending: Mutation[] = [];
  fn: (records: Mutation[]) => void;
  constructor(fn: (records: Mutation[]) => void) {
    this.fn = fn;
  }
  // What it was told to watch: a document, a shadow root.
  targets: unknown[] = [];
  observe(target: unknown) {
    this.targets.push(target);
    Observer.live = this;
  }
  disconnect() {
    if (Observer.live === this) Observer.live = null;
  }
  takeRecords() {
    return this.pending.splice(0);
  }
  static fire(given: Mutation[], later = false) {
    const o = Observer.live;
    if (!o) return;
    // As a MutationRecord has them: both lists, empty or not.
    const records = given.map((r) => ({ addedNodes: [], removedNodes: [], ...r }));
    if (later) o.pending.push(...records);
    else o.fn(records);
  }
}

/** A page around `children`, whose top element anywhere is `hit` (the element acted on unless set). */
function page(children: Node[]) {
  const body = el("body", {}, children);
  const p = {
    hit: null as Node | null,
    location: { href: "http://localhost:3000/join" },
    window: { innerWidth: 1280, innerHeight: 800, requestAnimationFrame: (f: () => void) => queueMicrotask(f) },
    document: {
      body,
      documentElement: body,
      activeElement: null,
      // The capturing listeners on it, which a test's page calls as it fires an event.
      listeners: new Map<string, Set<(e: unknown) => void>>(),
      addEventListener(type: string, fn: (e: unknown) => void) {
        this.listeners.set(type, (this.listeners.get(type) ?? new Set()).add(fn));
      },
      removeEventListener(type: string, fn: (e: unknown) => void) {
        this.listeners.get(type)?.delete(fn);
      },
      getElementById: (id: string) => find(body, `#${id}`),
      querySelector: (css: string) => find(body, css),
      querySelectorAll: (css: string) => (css.startsWith("dialog") ? all(body).filter((n) => n.getAttribute("role") === "dialog") : []),
      getElementsByTagName: () => all(body),
      execCommand: () => false,
      elementFromPoint: () => p.hit,
    },
    getComputedStyle: (e: Node) => e.style,
  };
  return p;
}

/** Every element under `root`. */
function all(root: Node): Node[] {
  const kids = (root.childNodes ?? []).filter((k) => k.nodeType === 1);
  return kids.flatMap((k) => [k, ...all(k)]);
}

/** `#id` in the stand-in page. */
function find(root: Node, css: string): Node | null {
  if (root.id && css === `#${root.id}`) return root;
  for (const kid of root.childNodes ?? []) {
    const found = kid.nodeType === 1 ? find(kid, css) : null;
    if (found) return found;
  }
  return null;
}

async function run(p: ReturnType<typeof page>, input: Record<string, unknown>) {
  const args = [p.window, p.document, p.getComputedStyle, FakeEvent, FakeEvent, FakeEvent, FakeEvent, FakeEvent, valueSetter, valueSetter, Observer, p.location];
  return JSON.parse(await agent(JSON.stringify(input), ...args));
}

test("a click lands only on what shows, is enabled, holds still and is on top", async () => {
  const pay = el("button", {}, ["Pay"], { id: "pay" });
  const p = page([pay]);
  p.hit = pay;
  assert.equal((await run(p, { cmd: "click", target: "#pay" })).out, 'Clicked button "Pay"');
  assert.deepEqual(pay.events, ["pointerover", "mouseover", "pointermove", "mousemove", "pointerdown", "mousedown", "focus", "pointerup", "mouseup", "click"]);
  // Native input clicks where this says: the middle of its box.
  const at = await run(p, { cmd: "aim", target: "#pay" });
  assert.deepEqual([at.x, at.y, at.label], [60, 35, 'button "Pay"']);
  // A point of its own is taken as it is, named by what's there.
  // With what a native press there would set off: neither a native picker nor a drag here.
  assert.deepEqual(await run(p, { cmd: "aim", x: 5, y: 6 }), { x: 5, y: 6, label: 'button "Pay"', picker: false, drag: false, scrolled: false, last: 0 });
  assert.match((await run(p, { cmd: "aim", x: 5000, y: 6 })).error, /outside the 1280×800 viewport/);

  pay.events.length = 0;
  pay.disabled = true;
  assert.equal((await run(p, { cmd: "click", target: "#pay" })).error, 'button "Pay" is disabled');
  pay.disabled = false;
  pay.style.display = "none";
  assert.equal((await run(p, { cmd: "click", target: "#pay" })).error, 'button "Pay" isn\'t visible (display: none, here or above)');
  pay.style.display = "block";
  pay.style.visibility = "hidden";
  assert.match((await run(p, { cmd: "click", target: "#pay" })).error, /isn't visible \(visibility: hidden\)/);
  pay.style.visibility = "visible";
  pay.box = { x: 10, y: 20, width: 0, height: 0 };
  assert.match((await run(p, { cmd: "click", target: "#pay" })).error, /isn't visible \(no size\)/);
  assert.deepEqual(pay.events, [], "nothing reached it");
});

test("a selector that matches several elements acts on none and names them with refs", async () => {
  const save = el("button", {}, ["Save"], { id: "save" });
  const quit = el("button", {}, ["Quit"], { id: "quit" });
  const p = page([save, quit]);
  p.hit = save;
  p.document.querySelector = () => save;
  p.document.querySelectorAll = () => [save, quit];
  const { error } = await run(p, { cmd: "click", target: "button" });
  assert.match(error, /^2 elements match button: use a ref or a selector one matches\n {2}button "Save" \[ref=e\d+\]\n {2}button "Quit" \[ref=e\d+\]$/);
  assert.deepEqual(save.events ?? [], [], "no click on the first");
  // The ref it gave acts on that one.
  const ref = /"Quit" \[ref=(e\d+)\]/.exec(error)![1];
  p.hit = quit;
  assert.equal((await run(p, { cmd: "click", target: ref })).out, 'Clicked button "Quit"');
});

test("text= and role= name a control by what shows: exact before partial, one or none", async () => {
  const signIn = el("button", {}, ["Sign  in"]);
  const withEmail = el("button", {}, ["Sign in with email"]);
  const hidden = el("button", {}, ["Delete"], { style: { display: "none" } });
  const del = el("a", { href: "/del" }, [el("span", {}, ["Delete"])]);
  const card = el("div", {}, [el("p", {}, ["Plan: Pro"])]);
  const p = page([signIn, withEmail, hidden, del, card]);
  p.hit = signIn;
  assert.equal((await run(p, { cmd: "click", target: "text=sign in" })).out, 'Clicked button "Sign in"');
  p.hit = withEmail;
  assert.equal((await run(p, { cmd: "click", target: 'role=button[name="with email"]' })).out, 'Clicked button "Sign in with email"');
  // The hidden Delete isn't a candidate; the link's own span is no second one.
  p.hit = del;
  assert.equal((await run(p, { cmd: "click", target: 'text="Delete"' })).out, 'Clicked link "Delete"');
  // No control by that text: the innermost element with it.
  assert.equal((await run(p, { cmd: "get", what: "text", target: "text=plan: pro" })).out, "Plan: Pro");
  const two = (await run(p, { cmd: "click", target: "role=button" })).error;
  assert.match(two, /^2 elements match role=button: use a ref or a selector one matches\n {2}button "Sign in" \[ref=e\d+\]\n {2}button "Sign in with email" \[ref=e\d+\]$/);
  assert.match((await run(p, { cmd: "click", target: "text=Checkout" })).error, /^Nothing that shows matches text=Checkout/);
  assert.match((await run(p, { cmd: "click", target: "role=button[name" })).error, /^Not a role target/);
  const { found, count } = await run(p, { cmd: "exists", css: "text=Sign in with email" });
  assert.deepEqual([found, count], [true, 1]);
});

test("text= takes an exact match of any kind before a partial one, and looks into shadow roots and frames", async () => {
  const price = el("h2", {}, ["Price"]);
  const sort = el("button", {}, ["Sort by price"]);
  // Text inside a web component, and in a frame wrapped in a div: textContent misses both.
  const total = el("span", {}, ["Total: $5"]);
  const tag = el("price-tag", {}, [], { shadowRoot: { childNodes: [total] } });
  const shipping = el("p", {}, ["Shipping: free"]);
  const frame = el("iframe", {}, [], { contentDocument: { body: el("body", {}, [shipping]) } });
  // A hidden child with the text doesn't stand for its shown parent.
  const refund = el("p", {}, ["Refund policy", el("span", {}, ["Refund policy"], { style: { display: "none" } })]);
  const p = page([price, sort, tag, el("div", {}, [frame]), refund]);
  const text = async (target: string) => (await run(p, { cmd: "get", what: "text", target })).out;
  assert.equal(await text("text=Price"), "Price");
  assert.equal(await text("text=sort by"), "Sort by price", "a partial control before a partial text");
  assert.equal(await text("text=total: $5"), "Total: $5");
  assert.equal(await text("text=shipping: free"), "Shipping: free");
  assert.equal(await text("text=refund policy"), "Refund policyRefund policy");
});

test("role= on thousands of links stays linear", async () => {
  let checks = 0;
  const links = Array.from({ length: 3000 }, (_, i) => el("a", { href: `/p/${i}` }, [`Item ${i}`], { contains: () => (checks++, false) }));
  const p = page([el("ul", {}, links)]);
  const { count } = await run(p, { cmd: "exists", css: "role=link" });
  assert.equal(count, 3000);
  // Each link against every other would be 9 million.
  assert.ok(checks < 3000, `${checks} contains checks`);
});

test("a target in a shadow root under a page overlay names the overlay, read once when it fails", async () => {
  const pay = el("button", {}, ["Pay"]);
  const root = { childNodes: [pay], host: null as Node | null };
  const host = el("pay-box", {}, [], { shadowRoot: root });
  root.host = host;
  pay.parentNode = root as unknown as Node;
  const line = el("p", {}, ["Sign up for deals"]);
  const later = el("button", {}, ["Later"]);
  const wall = el("div", {}, [line, later], { id: "wall" });
  let reads = 0;
  Object.defineProperty(wall, "innerText", { get: () => (reads++, "Sign up for deals\nLater") });
  const p = page([el("nav", {}, [el("a", { href: "/" }, ["Home"])]), host, wall]);
  p.document.querySelector = (css: string) => (css === "#pay" ? pay : find(p.document.body, css));
  p.hit = line;
  const { error } = await run(p, { cmd: "click", target: "#pay" });
  assert.match(error, /^button "Pay" is covered by <div#wall> "Sign up for deals Later", which holds button "Later" \[ref=e\d+\]$/);
  assert.equal(reads, 1, "described once, when it fails, not on every frame of the wait");
});

test("a cover's controls come with the error, with refs, so it closes without a look", async () => {
  const pay = el("button", {}, ["Pay"], { id: "pay" });
  const line = el("p", {}, ["We use cookies"]);
  const accept = el("button", {}, ["Accept"]);
  const consent = el("div", {}, [line, el("div", {}, [accept, el("a", { href: "/privacy" }, ["Privacy"])])], { id: "consent", innerText: "We use cookies\nAccept Privacy" });
  const p = page([pay, consent]);
  p.hit = line;
  const { error } = await run(p, { cmd: "click", target: "#pay" });
  assert.match(error, /^button "Pay" is covered by <div#consent> "We use cookies Accept Privacy", which holds button "Accept" \[ref=e\d+\], link "Privacy" \[ref=e\d+\]$/);
  p.hit = accept;
  assert.equal((await run(p, { cmd: "click", target: /"Accept" \[ref=(e\d+)\]/.exec(error)![1] })).out, 'Clicked button "Accept"');
});

test("a covered element names its cover, and a click inside it or on its label still counts", async () => {
  const pay = el("button", {}, [el("span", {}, ["Pay"])], { id: "pay" });
  const line = el("p", {}, ["We use cookies"]);
  const consent = el("div", {}, [line], { id: "consent", className: "banner fixed  shadow" });
  const p = page([pay, consent]);
  p.hit = line;
  assert.equal((await run(p, { cmd: "click", target: "#pay" })).error, 'button "Pay" is covered by <div#consent.banner.fixed> "We use cookies"');
  assert.deepEqual(pay.events, []);
  p.hit = pay.childNodes[0];
  assert.equal((await run(p, { cmd: "click", target: "#pay" })).out, 'Clicked button "Pay"');
  // pointer-events: none hands the point to what's under it, its parent here.
  p.hit = p.document.body;
  assert.match((await run(p, { cmd: "click", target: "#pay" })).error, /doesn't take the pointer/);
  p.hit = null;
  assert.match((await run(p, { cmd: "click", target: "#pay" })).error, /is outside the viewport/);

  const label = el("label", {}, ["Remember me"]);
  const box = el("input", { type: "checkbox" }, [], { id: "remember", type: "checkbox", checked: false, labels: [label] });
  box.onClick = () => (box.checked = !box.checked);
  const q = page([label, box]);
  q.hit = label;
  assert.equal((await run(q, { cmd: "check", target: "#remember", on: true })).out, 'Checked checkbox "Remember me"');
});

test("a display: contents element is acted on through its children's box, and says when none shows", async () => {
  const icon = el("span", {}, ["★"], { box: { x: 100, y: 40, width: 20, height: 20 } });
  const text = el("span", {}, ["Star"], { box: { x: 120, y: 40, width: 40, height: 20 } });
  const star = el("button", {}, [icon, text], { id: "star", style: { display: "contents" }, getClientRects: () => [] });
  star.children = [icon, text];
  const bare = el("button", {}, [], { id: "bare", style: { display: "contents" }, getClientRects: () => [], children: [] });
  const p = page([star, bare]);
  p.hit = text;
  const at = await run(p, { cmd: "aim", target: "#star" });
  assert.deepEqual([at.x, at.y], [130, 50]);
  assert.equal((await run(p, { cmd: "click", target: "#bare" })).error, "button isn't visible (display: contents, and nothing inside it shows)");
});

test("an element still moving is no target, and a hover needs no enabled element", async () => {
  const menu = el("button", {}, ["Menu"], { id: "menu", disabled: true });
  let x = 0;
  menu.getBoundingClientRect = () => ({ x: (x += 5), y: 20, width: 100, height: 30 });
  const p = page([menu]);
  p.hit = menu;
  assert.equal((await run(p, { cmd: "hover", target: "#menu" })).error, 'button "Menu" is still moving');
  menu.getBoundingClientRect = () => menu.box;
  assert.equal((await run(p, { cmd: "hover", target: "#menu" })).out, 'Hovered button "Menu"');
});

test("fill takes text fields only, and says so for the rest", async () => {
  const fields = [
    el("input", { type: "checkbox" }, [], { id: "agree", type: "checkbox" }),
    el("input", { type: "radio" }, [], { id: "plan", type: "radio" }),
    el("input", { type: "file" }, [], { id: "cv", type: "file" }),
    el("input", { type: "submit" }, [], { id: "go", type: "submit", value: "Go" }),
    el("input", {}, [], { id: "code", type: "text", value: "A1", readOnly: true }),
    el("select", {}, [], { id: "size" }),
    el("div", {}, ["Notes"], { id: "notes" }),
  ];
  const p = page(fields);
  const error = async (id: string) => (await run(p, { cmd: "fill", target: `#${id}`, text: "x" })).error;
  assert.equal(await error("agree"), "checkbox is a checkbox: use check or uncheck");
  assert.equal(await error("plan"), "radio is a radio: use check or uncheck");
  assert.equal(await error("cv"), "button is a file input: fill can't choose files");
  assert.equal(await error("go"), 'button "Go" is an <input type=submit>: it takes no text');
  assert.equal(await error("code"), "textbox is read-only");
  assert.equal(await error("size"), "combobox is a <select>: use select");
  assert.match(await error("notes"), /isn't a text field/);
});

test("fill checks a date's or a color's shape, and reads every value back", async () => {
  const when = el("input", { type: "date" }, [], { id: "when", type: "date", value: "" });
  const color = el("input", { type: "color" }, [], { id: "tint", type: "color", value: "#000000", accept: (v: string) => v.toLowerCase() });
  const zip = el("input", {}, [], { id: "zip", type: "text", value: "", maxLength: 4, accept: (v: string) => v.slice(0, 4) });
  const pin = el("input", {}, [], { id: "pin", type: "text", value: "", maxLength: 4, accept: (v: string) => v.slice(0, 4) });
  const pass = el("input", { type: "password" }, [], { id: "pass", type: "password", value: "", accept: (v: string) => v.slice(0, 3) });
  const name = el("textarea", {}, [], { id: "bio", value: "" });
  const p = page([when, color, zip, pin, pass, name]);
  assert.equal(
    (await run(p, { cmd: "fill", target: "#when", text: "12/31/2026" })).error,
    'Malformed value for textbox (a date input): "12/31/2026" isn\'t YYYY-MM-DD',
  );
  assert.equal(when.value, "", "a malformed value never goes in");
  assert.equal((await run(p, { cmd: "fill", target: "#when", text: "2026-12-31" })).out, "Filled textbox");
  assert.equal(when.value, "2026-12-31");
  assert.ok(when.events.includes("input") && when.events.includes("change"));
  assert.equal((await run(p, { cmd: "fill", target: "#tint", text: "#FFAA00" })).out, "Filled button");
  assert.equal((await run(p, { cmd: "fill", target: "#zip", text: "123456" })).error, 'textbox didn\'t take "123456": it holds "1234" (maxlength 4)');
  // A sensitive input (like PIN or password) never echoes its raw value back, even without --secret.
  assert.equal((await run(p, { cmd: "fill", target: "#pin", text: "123456" })).error, "textbox didn't take the secret: it holds something else (maxlength 4)");
  const passWithoutSecret = (await run(p, { cmd: "fill", target: "#pass", text: "otherpw99" })).out;
  assert.equal(passWithoutSecret, "Filled textbox; the page shows it in its own format");
  // A secret is never said back, nor what the page made of it.
  const secret = (await run(p, { cmd: "fill", target: "#pass", text: "hunter22", secret: true })).out;
  assert.equal(secret, "Filled textbox; the page shows it in its own format");
  assert.equal((await run(p, { cmd: "fill", target: "#bio", text: "Hello" })).out, "Filled textbox");
  assert.equal(name.value, "Hello");
});

test("a field the page formats as it fills (a phone mask) took the text; one left empty or as it was didn't", async () => {
  const digits = (v: string) => v.replace(/\D/g, "");
  const mask = (v: string) => digits(v).replace(/^(\d{3})(\d{3})(\d{4})$/, "($1) $2-$3");
  const phone = el("input", { type: "tel" }, [], { id: "phone", type: "tel", value: "", accept: mask });
  const stuck = el("input", {}, [], { id: "stuck", type: "text", value: "old", accept: () => "old" });
  const empty = el("input", {}, [], { id: "empty", type: "text", value: "", accept: () => "" });
  const p = page([phone, stuck, empty]);
  assert.equal((await run(p, { cmd: "fill", target: "#phone", text: "5551234567" })).out, 'Filled textbox; the page shows "(555) 123-4567"');
  assert.equal((await run(p, { cmd: "fill", target: "#stuck", text: "new" })).error, 'textbox didn\'t take "new": it holds "old"');
  assert.equal((await run(p, { cmd: "fill", target: "#empty", text: "x" })).error, 'textbox didn\'t take "x": it holds ""');
});

test("check and uncheck read the state back, and a radio can't be unchecked", async () => {
  const agree = el("input", { type: "checkbox" }, [], { id: "agree", type: "checkbox", checked: false });
  agree.onClick = () => (agree.checked = !agree.checked);
  const stuck = el("input", { type: "checkbox" }, [], { id: "stuck", type: "checkbox", checked: false });
  const plan = el("input", { type: "radio" }, [], { id: "plan", type: "radio", checked: true });
  const toggle = el("div", { role: "switch", "aria-checked": "false" }, ["Dark mode"], { id: "dark" });
  toggle.onClick = () => toggle.setAttribute("aria-checked", "true");
  const p = page([agree, stuck, plan, toggle]);
  p.hit = agree;
  assert.equal((await run(p, { cmd: "check", target: "#agree", on: true })).out, "Checked checkbox");
  assert.equal(agree.checked, true);
  assert.equal((await run(p, { cmd: "check", target: "#agree", on: true })).out, "checkbox was checked already");
  assert.equal((await run(p, { cmd: "check", target: "#agree", on: false })).out, "Unchecked checkbox");
  p.hit = stuck;
  assert.equal((await run(p, { cmd: "check", target: "#stuck", on: true })).error, "Clicked checkbox, but it's still unchecked");
  assert.match((await run(p, { cmd: "check", target: "#plan", on: false })).error, /radio button: check another of its group/);
  p.hit = toggle;
  assert.equal((await run(p, { cmd: "check", target: "#dark", on: true })).out, 'Checked switch "Dark mode"');
  p.hit = null;
  const text = el("input", {}, [], { id: "q", type: "text" });
  assert.match((await run(page([text]), { cmd: "check", target: "#q", on: true })).error, /isn't a checkbox, radio or switch/);
});

test("a styled checkbox whose input hides is checked through its label", async () => {
  const label = el("label", {}, ["Subscribe"]);
  const input = el("input", { type: "checkbox" }, [], { id: "sub", type: "checkbox", checked: false, labels: [label], style: { display: "none" } });
  label.onClick = () => (input.checked = !input.checked);
  const p = page([label, input]);
  p.hit = label;
  assert.equal((await run(p, { cmd: "check", target: "#sub", on: true })).out, 'Checked checkbox "Subscribe"');
  assert.ok(label.events.includes("click"));
});

test("select reads the choice back, and refuses a disabled option", async () => {
  const option = (value: string, text: string, own: Record<string, unknown> = {}) => el("option", { value }, [text], { value, selected: false, ...own });
  const options = [option("s", "Small"), option("m", "Medium"), option("l", "Large", { disabled: true })];
  const size = el("select", {}, options, { id: "size", options, multiple: false });
  const p = page([size]);
  assert.equal((await run(p, { cmd: "select", target: "#size", values: ["Medium"] })).out, 'Selected "Medium" in combobox');
  assert.equal((await run(p, { cmd: "select", target: "#size", values: ["l"] })).error, 'Option "Large" in combobox is disabled');
  // The page's change handler puts it back.
  size.on = { change: () => options.forEach((o, i) => (o.selected = i === 0)) };
  assert.equal((await run(p, { cmd: "select", target: "#size", values: ["m"] })).error, 'combobox didn\'t keep the choice: it shows "Small"');
});

/** An action as agent.rs runs one: its watch started first, by itself. */
async function act(p: ReturnType<typeof page>, input: Record<string, unknown>) {
  await run(p, { cmd: "watch" });
  return run(p, input);
}

test("a watch reaches into open shadow roots, nested ones too", async () => {
  const deep = { querySelectorAll: () => [] };
  const inner = el("my-item", {}, [], { shadowRoot: deep });
  const outer = { querySelectorAll: (css: string) => (css === "*" ? [inner] : []) };
  const host = el("my-card", {}, [], { shadowRoot: outer });
  const p = page([host]);
  p.document.querySelectorAll = (css: string) => (css === "*" ? [p.document.body, host] : []);
  await run(p, { cmd: "watch" });
  assert.deepEqual(Observer.live!.targets, [p.document, outer, deep]);
  await run(p, { cmd: "changes", quiet: 0, most: 0 });
});

test("an action's changes are counted from just before it until the page holds still", async () => {
  const dialog = el("div", { role: "dialog" }, ["Joined"], { style: { display: "none" } });
  const join = el("button", {}, ["Join"], { id: "join" });
  const p = page([join, dialog]);
  p.hit = join;
  join.onClick = () => {
    dialog.style.display = "block";
    Observer.fire([{ type: "childList", addedNodes: [{ nodeType: 1 }, { nodeType: 1 }, { nodeType: 3 }], removedNodes: [{ nodeType: 1 }] }, { type: "attributes" }]);
    // One more lands after the click returns, before the page goes still.
    Observer.fire([{ type: "childList", addedNodes: [{ nodeType: 1 }] }], true);
    p.location.href = "http://localhost:3000/lobby";
  };
  assert.equal((await act(p, { cmd: "click", target: "#join" })).out, 'Clicked button "Join"');
  const seen = await run(p, { cmd: "changes", quiet: 30, most: 200 });
  assert.deepEqual(
    { added: seen.added, removed: seen.removed, texts: seen.texts, attributes: seen.attributes, dialogs: seen.dialogs },
    { added: 3, removed: 1, texts: 1, attributes: 1, dialogs: 1 },
  );
  assert.match(seen.state, /^http:\/\/localhost:3000\/lobby\|/);
  assert.equal(Observer.live, null, "the watch ends as it's read");
  // Read again, or on a page that never watched (another document): none of this page's.
  assert.equal((await run(p, { cmd: "changes" })).gone, true);
});

/** A page with <canvas> elements, and the scratch canvas the watch draws their pixels on. */
function canvasPage(canvases: Node[]) {
  const btn = el("button", {}, ["Go"], { id: "go" });
  const p = page([btn, ...canvases]);
  p.hit = btn;
  const draw = { from: null as Node | null };
  const ctx = {
    imageSmoothingQuality: "",
    drawImage: (c: Node) => {
      draw.from = c;
    },
    // As a browser does: drawing a cross-origin canvas works, reading the result back doesn't.
    getImageData: () => {
      if (draw.from?.tainted) throw new Error("SecurityError");
      return { data: draw.from?.pixels ?? [] };
    },
  };
  const querySelectorAll = p.document.querySelectorAll;
  p.document.querySelectorAll = (css: string) => (css === "canvas" ? canvases : querySelectorAll(css));
  (p.document as any).createElement = () => ({ width: 0, height: 0, getContext: () => ctx });
  return { p, btn, ctx };
}

test("a canvas that paints otherwise during an action is said, with no element changed", async () => {
  const field = el("canvas", {}, [], { pixels: [0, 0, 0, 255] });
  const { p, btn } = canvasPage([field]);
  btn.onClick = () => (field.pixels = [0, 40, 0, 255]);
  await act(p, { cmd: "click", target: "#go" });
  const moved = await run(p, { cmd: "changes", quiet: 0, most: 0 });
  assert.equal(typeof moved.canvas, "number");
  assert.equal(moved.added + moved.removed + moved.texts + moved.attributes, 0, "the DOM says nothing");
  assert.match(moved.state, /\|canvas:\d+$/, "the loop nudge sees the page move");
  // Painted the same, it isn't said; the page's state is then what it was without canvases.
  await act(p, { cmd: "click", target: "#go" });
  const still = await run(p, { cmd: "changes", quiet: 0, most: 0 });
  assert.equal(still.canvas, null);
  assert.doesNotMatch(still.state, /canvas/);
});

test("a canvas already painting by itself is called animating, and doesn't change the page's state for the loop nudge", async () => {
  let frame = 0;
  const field = el("canvas", {}, [], {});
  Object.defineProperty(field, "pixels", { get: () => [frame++] });
  const { p } = canvasPage([field]);
  await act(p, { cmd: "click", target: "#go" });
  const seen = await run(p, { cmd: "changes", quiet: 0, most: 0 });
  assert.equal(seen.canvas, "animating");
  assert.doesNotMatch(seen.state, /canvas/, "so the same command thrice on it is still nudged");
});

test("a canvas that can't be read, is hidden, or is past the fourth shown is left out of the change line", async () => {
  const tainted = el("canvas", {}, [], { pixels: [1], tainted: true });
  const hidden = el("canvas", {}, [], { pixels: [1], style: { display: "none" } });
  const shown = Array.from({ length: 5 }, () => el("canvas", {}, [], { pixels: [1] }));
  const { p, btn } = canvasPage([tainted, hidden, ...shown]);
  btn.onClick = () => {
    for (const c of [tainted, hidden, shown[3], shown[4]]) c.pixels = [2];
  };
  await act(p, { cmd: "click", target: "#go" });
  assert.equal((await run(p, { cmd: "changes", quiet: 0, most: 0 })).canvas, null);
  // The fourth of those shown, the unreadable one among them, is looked at.
  btn.onClick = () => (shown[2].pixels = [2]);
  await act(p, { cmd: "click", target: "#go" });
  assert.equal(typeof (await run(p, { cmd: "changes", quiet: 0, most: 0 })).canvas, "number");
});

test("a page that never holds still is read at the most, and a failed action leaves no watch", async () => {
  const busy = el("button", {}, ["Spin"], { id: "spin" });
  const p = page([busy]);
  p.hit = busy;
  await act(p, { cmd: "click", target: "#spin" });
  const timer = setInterval(() => Observer.fire([{ type: "attributes" }]), 5);
  const started = Date.now();
  const seen = await run(p, { cmd: "changes", quiet: 50, most: 120 });
  clearInterval(timer);
  assert.ok(Date.now() - started < 400, "capped");
  assert.ok(seen.attributes > 0);
  busy.disabled = true;
  assert.match((await act(p, { cmd: "click", target: "#spin" })).error, /is disabled/);
  assert.equal(Observer.live, null);
  // A still page's state is the same each time: what the loop nudge compares.
  busy.disabled = false;
  await act(p, { cmd: "click", target: "#spin" });
  const a = (await run(p, { cmd: "changes", quiet: 0, most: 0 })).state;
  await act(p, { cmd: "click", target: "#spin" });
  assert.equal((await run(p, { cmd: "changes", quiet: 0, most: 0 })).state, a);
});

/** `nodes` put on the page under `parent`, as a page's script adds them. */
function attach(parent: Node, ...nodes: Node[]) {
  for (const n of nodes) {
    parent.childNodes.push(n);
    n.parentNode = n.parentElement = parent;
  }
}

test("an action names what it added that acts, top to bottom, after an alert's text", async () => {
  const save = el("button", {}, ["Save"], { id: "save" });
  const ghost = el("button", {}, ["Ghost"]);
  const behind = el("div", { "aria-hidden": "true" }, []);
  const said = { nodeType: 3, nodeValue: "", textContent: "", childNodes: [] } as unknown as Node;
  const status = el("div", { "aria-live": "polite" }, [said]);
  const p = page([save, behind, status]);
  p.hit = save;
  const cancel = el("button", {}, ["Cancel"]);
  const confirm = el("button", {}, ["Confirm"]);
  const shut = el("button", {}, ["Shut"], { style: { display: "none" } });
  const dialog = el("div", { role: "dialog" }, [el("p", {}, ["Sure?"]), cancel, confirm, shut], { box: { x: 10, y: 300, width: 200, height: 100 } });
  const agree = el("input", { type: "checkbox", "aria-label": "Agree" }, [], { box: { x: 10, y: 100, width: 20, height: 20 } });
  const alert = el("div", { role: "alert" }, ["Name is required"]);
  save.onClick = () => {
    attach(p.document.body, dialog, agree, alert);
    attach(behind, ghost);
    said.nodeValue = said.textContent = "Saved ".repeat(30);
    // The dialog's button again on its own, as a page that adds in steps reports it.
    Observer.fire([{ type: "childList", addedNodes: [dialog, confirm, agree, alert, alert.childNodes[0], ghost] }, { type: "characterData", target: said } as Mutation]);
  };
  await act(p, { cmd: "click", target: "#save" });
  const seen = await run(p, { cmd: "changes", quiet: 0, most: 0 });
  assert.deepEqual(seen.revealed, [
    '+ alert "Name is required"',
    `+ live "${"Saved ".repeat(20).slice(0, 119)}…"`,
    '+ checkbox "Agree" [ref=e1]',
    '+ button "Cancel" [ref=e2]',
    '+ button "Confirm" [ref=e3]',
  ]);
  assert.equal(seen.last, 3, "the refs count toward the tab's highest");
  // The same refs a snapshot gives after.
  const tree = (await run(p, { cmd: "snapshot", interactive: true })).out;
  assert.ok(tree.includes('checkbox "Agree" [ref=e1]') && tree.includes('button "Confirm" [ref=e3]'), tree);
  save.onClick = null;
  await act(p, { cmd: "click", target: "#save" });
  assert.deepEqual((await run(p, { cmd: "changes", quiet: 0, most: 0 })).revealed, [], "nothing added: nothing named");
});

test("past 15 new elements the reply points at the snapshot of all of them", async () => {
  const more = el("button", {}, ["More"], { id: "more" });
  const list = el("div", {}, []);
  const p = page([more, list]);
  p.hit = more;
  const rows = Array.from({ length: 20 }, (_, i) => el("button", {}, [`Row ${i + 1}`], { box: { x: 0, y: 40 * i, width: 100, height: 30 } }));
  more.onClick = () => {
    attach(list, ...rows);
    // Reported in another order than they show.
    Observer.fire([{ type: "childList", addedNodes: [...rows].reverse() }]);
  };
  await act(p, { cmd: "click", target: "#more" });
  const { revealed, last } = await run(p, { cmd: "changes", quiet: 0, most: 0 });
  assert.equal(revealed.length, 16);
  assert.equal(revealed[0], '+ button "Row 1" [ref=e1]');
  assert.equal(revealed[14], '+ button "Row 15" [ref=e15]');
  const ref = /^… more: snapshot -s (e\d+)$/.exec(revealed[15])?.[1];
  assert.ok(ref, revealed[15]);
  // Walked one past those shown, not all: the rows past it get no ref till a snapshot reads them.
  assert.equal(last, 17);
  const all = (await run(p, { cmd: "snapshot", interactive: true, scope: ref })).out.split("\n");
  assert.deepEqual([all.length, all[15], all[19]], [20, '- button "Row 16" [ref=e16]', '- button "Row 20" [ref=e21]']);
});

test("a node changed over and over is kept once, so what an action adds after still shows", async () => {
  const tick = el("button", {}, ["Tick"], { id: "tick" });
  const clock = { nodeType: 3, nodeValue: "0", textContent: "0", childNodes: [] } as unknown as Node;
  const p = page([tick, el("span", {}, [clock])]);
  p.hit = tick;
  const done = el("button", {}, ["Done"]);
  tick.onClick = () => {
    Observer.fire(Array.from({ length: 600 }, () => ({ type: "characterData", target: clock }) as Mutation));
    attach(p.document.body, done);
    Observer.fire([{ type: "childList", addedNodes: [done] }]);
  };
  await act(p, { cmd: "click", target: "#tick" });
  const seen = await run(p, { cmd: "changes", quiet: 0, most: 0 });
  assert.equal(seen.texts, 600);
  assert.deepEqual(seen.revealed, ['+ button "Done" [ref=e1]']);
});

test("what an attribute or a toggle shows is named as what was added is", async () => {
  // Each a box lower than the last, so they're named in this order.
  const at = (y: number) => ({ box: { x: 10, y, width: 100, height: 30 } });
  const part = (name: string, attrs: Record<string, string>, y: number, own: Record<string, unknown> = {}) => el("div", attrs, [el("button", {}, [name])], { ...at(y), ...own });
  const [hidden, muted] = [{ hidden: "" } as Record<string, string>, { "aria-hidden": "true" }];
  const unhid = part("Hidden", hidden, 100);
  const unmuted = part("Muted", muted, 200);
  const details = part("Details", {}, 300);
  const styled = part("Styled", {}, 400);
  const menu = part("Menu item", {}, 500, { id: "menu" });
  const popover = part("Popover", {}, 600);
  const opener = el("button", { "aria-expanded": "false", "aria-controls": "menu" }, ["Open"], { id: "opener" });
  // Changed but shown before, or hidden now: nothing to name.
  const restyled = part("Restyled", { class: "a" }, 700);
  const hid = part("Hid", {}, 800);
  const p = page([opener, unhid, unmuted, details, styled, menu, popover, restyled, hid]);
  p.hit = opener;
  const attr = (target: Node, attributeName: string, oldValue: string | null) => ({ type: "attributes", target, attributeName, oldValue }) as Mutation;
  opener.onClick = () => {
    delete hidden.hidden;
    muted["aria-hidden"] = "false";
    opener.setAttribute("aria-expanded", "true");
    details.setAttribute("open", "");
    hid.setAttribute("hidden", "");
    hid.style.display = "none";
    Observer.fire([
      attr(unhid, "hidden", ""),
      attr(unmuted, "aria-hidden", "true"),
      attr(details, "open", null),
      attr(styled, "style", "color: red; display: none"),
      attr(opener, "aria-expanded", "false"),
      attr(restyled, "class", ""),
      attr(hid, "hidden", null),
    ]);
    for (const fn of p.document.listeners.get("toggle") ?? []) fn({ type: "toggle", target: popover });
  };
  await act(p, { cmd: "click", target: "#opener" });
  const { revealed } = await run(p, { cmd: "changes", quiet: 0, most: 0 });
  assert.deepEqual(revealed, ["Hidden", "Muted", "Details", "Styled", "Menu item", "Popover"].map((n, i) => `+ button "${n}" [ref=e${i + 1}]`));
  assert.equal(p.document.listeners.get("toggle")?.size, 0, "the toggle listener goes with the watch");
});

test("a page that breaks reading what was added still has its changes counted, not taken for a load", async () => {
  const go = el("button", {}, ["Go"], { id: "go" });
  const p = page([go]);
  p.hit = go;
  const odd = el("div", {}, [], {
    getClientRects: () => {
      throw new Error("boom");
    },
  });
  go.onClick = () => {
    attach(p.document.body, odd);
    Observer.fire([{ type: "childList", addedNodes: [odd] }]);
  };
  await act(p, { cmd: "click", target: "#go" });
  const seen = await run(p, { cmd: "changes", quiet: 0, most: 0 });
  assert.deepEqual([seen.gone, seen.error, seen.added, seen.revealed], [undefined, undefined, 1, []]);
});

test("refs of what an action took away are dropped by the next action, and the next snapshot names them", async () => {
  const go = el("button", {}, ["Go"], { id: "go" });
  const p = page([go]);
  p.hit = go;
  const ok = el("button", {}, ["OK"]);
  go.onClick = () => {
    attach(p.document.body, ok);
    Observer.fire([{ type: "childList", addedNodes: [ok] }]);
  };
  await act(p, { cmd: "click", target: "#go" });
  assert.deepEqual((await run(p, { cmd: "changes", quiet: 0, most: 0 })).revealed, ['+ button "OK" [ref=e1]']);
  go.onClick = () => {
    p.document.body.childNodes.pop();
    ok.isConnected = false;
    Observer.fire([{ type: "childList", removedNodes: [ok] }]);
  };
  await act(p, { cmd: "click", target: "#go" });
  await run(p, { cmd: "changes", quiet: 0, most: 0 });
  const tree = await run(p, { cmd: "snapshot" });
  assert.deepEqual(tree.removed, ["e1"]);
  assert.deepEqual((await run(p, { cmd: "snapshot" })).removed, [], "said once");
});

test("an attribute written with the value it has is no change, and a style counts once per element in 200 ms", async () => {
  const spinner = el("div", { class: "spin", style: "transform: rotate(0deg)" });
  const go = el("button", {}, ["Go"], { id: "go" });
  const p = page([go, spinner]);
  p.hit = go;
  const settle = async (write: () => void) => {
    await act(p, { cmd: "click", target: "#go" });
    const timer = setInterval(write, 5);
    const started = Date.now();
    const seen = await run(p, { cmd: "changes", quiet: 50, most: 300 });
    clearInterval(timer);
    return { ...seen, took: Date.now() - started };
  };
  // A page that rewrites a class with the class it has, every few ms: still all the same.
  const same = await settle(() => Observer.fire([{ type: "attributes", target: spinner, attributeName: "class", oldValue: "spin" }]));
  assert.equal(same.attributes, 0);
  assert.ok(same.took < 200, `settled, not held to the most: ${same.took} ms`);
  // A spinner turning by its style: one change however long it turns, yet busy till the most.
  const spun = await settle(() => Observer.fire([{ type: "attributes", target: spinner, attributeName: "style", oldValue: "transform: rotate(9deg)" }]));
  assert.equal(spun.attributes, 1);
  assert.ok(spun.took >= 280, `held while it writes: ${spun.took} ms`);
  // Another attribute of the same element, or another element's style, still counts.
  await act(p, { cmd: "click", target: "#go" });
  Observer.fire([
    { type: "attributes", target: spinner, attributeName: "style", oldValue: "" },
    { type: "attributes", target: spinner, attributeName: "class", oldValue: "spin idle" },
    { type: "attributes", target: go, attributeName: "style", oldValue: "" },
  ]);
  assert.equal((await run(p, { cmd: "changes", quiet: 0, most: 0 })).attributes, 3);
});

test("a dialog a script-driven exit animation removes after its style writes is in the reply", async () => {
  const dialog = el("div", { role: "dialog", style: "opacity: 1" }, ["Saved"]);
  const close = el("button", {}, ["Close"], { id: "close" });
  const p = page([close, dialog]);
  p.hit = close;
  await act(p, { cmd: "click", target: "#close" });
  const started = Date.now();
  const fade = setInterval(() => Observer.fire([{ type: "attributes", target: dialog, attributeName: "style", oldValue: "opacity: 0.5" }]), 10);
  const gone = setTimeout(() => {
    clearInterval(fade);
    Observer.fire([{ type: "childList", removedNodes: [dialog] }]);
  }, 250);
  const seen = await run(p, { cmd: "changes", quiet: 100, most: 1000 });
  clearInterval(fade);
  clearTimeout(gone);
  assert.equal(seen.removed, 1, `the removal at 250 ms, seen after ${Date.now() - started} ms`);
  assert.equal(seen.attributes, 1, "its style writes, one change");
});

test("wait --text passes on text that shows, not on a toast drawn at opacity 0 ahead of time", async () => {
  const toast = el("div", { role: "status" }, [el("span", {}, ["Saved"])], { style: { opacity: "0" }, innerText: "Saved" });
  const wrap = el("div", {}, [toast]);
  const p = page([el("p", {}, ["Your order"]), wrap]);
  p.document.body.innerText = "Your order\nSaved";
  const has = async (text: string) => (await run(p, { cmd: "hasText", text })).found;
  assert.equal(await has("Saved"), false);
  assert.equal(await has("order"), true);
  toast.style.opacity = "1";
  assert.equal(await has("Saved"), true);
  // Faded by a box around it: the same.
  wrap.style.opacity = "0";
  wrap.innerText = "Saved";
  assert.equal(await has("Saved"), false);
  // The same words shown elsewhere on the page still count.
  p.document.body.innerText = "Saved\nYour order\nSaved";
  assert.equal(await has("Saved"), true);
});

test("a target in view under a fixed bar is scrolled to the middle once, then acted on or named as covered", async () => {
  const save = el("button", {}, ["Save"], { id: "save" });
  const bar = el("header", {}, [el("p", {}, ["Shop"])], { id: "bar" });
  const p = page([bar, save]);
  p.hit = bar.childNodes[0];
  const centred: unknown[] = [];
  save.scrollIntoView = (o: unknown) => {
    centred.push(o);
    p.hit = save;
  };
  assert.equal((await run(p, { cmd: "click", target: "#save" })).out, 'Clicked button "Save"');
  assert.deepEqual(centred, [{ block: "center", inline: "center", behavior: "instant" }]);
  // Still under it in the middle: one scroll, then its cover is named.
  save.scrollIntoView = (o: unknown) => centred.push(o);
  p.hit = bar.childNodes[0];
  centred.length = 0;
  assert.equal((await run(p, { cmd: "click", target: "#save" })).error, 'button "Save" is covered by <header#bar> "Shop"');
  assert.equal(centred.length, 1);
});
