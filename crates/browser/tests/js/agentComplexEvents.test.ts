import assert from "node:assert/strict";
import { test } from "node:test";
import { source } from "./agentSource.ts";

const AsyncFunction = Object.getPrototypeOf(async () => {}).constructor;
const globals = [
  "window",
  "document",
  "getComputedStyle",
  "Event",
  "InputEvent",
  "MouseEvent",
  "PointerEvent",
  "KeyboardEvent",
  "HTMLInputElement",
  "HTMLTextAreaElement",
  "MutationObserver",
  "location",
];
const agent = new AsyncFunction("input", ...globals, source);

class FakeEvent {
  type: string;
  defaultPrevented = false;
  cancelable = true;
  [key: string]: unknown;
  constructor(type: string, init: Record<string, unknown> = {}) {
    this.type = type;
    Object.assign(this, init);
  }
  preventDefault() {
    if (this.cancelable !== false) this.defaultPrevented = true;
  }
}

const valueSetter = {
  prototype: Object.defineProperty({}, "value", {
    set(this: Node, v: string) {
      this.value = v;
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
  nodeType: number;
  localName: string;
  childNodes: Node[];
  parentNode: Node | null;
  parentElement: Node | null;
  style: Record<string, string>;
  box: Box;
  events: Array<{ type: string; event: FakeEvent }>;
  isConnected: boolean;
  [key: string]: any;
}

function all(root: Node): Node[] {
  const out: Node[] = [];
  for (const kid of root.childNodes ?? []) {
    if (kid.nodeType !== 1) continue;
    out.push(kid, ...all(kid));
  }
  return out;
}

function el(tag: string, attrs: Record<string, string> = {}, children: (Node | string)[] = [], own: Record<string, unknown> = {}): Node {
  const kids = children.map((c) => (typeof c === "string" ? ({ nodeType: 3, nodeValue: c, textContent: c, childNodes: [] } as unknown as Node) : c));
  const node: Node = {
    nodeType: 1,
    localName: tag,
    id: attrs.id ?? "",
    className: attrs.class ?? "",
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
    matches: (css: string) => {
      if (css === ":disabled") return node.disabled === true;
      if (css === ":popover-open") return node.popoverOpen === true;
      return false;
    },
    closest(css: string) {
      for (let n: Node | null = node; n; n = n.parentElement) {
        if (css.includes('draggable="true"') && n.getAttribute("draggable") === "true") return n;
        if (css.includes("select") && n.localName === "select") return n;
      }
      return null;
    },
    getElementsByTagName: () => all(node),
    getClientRects: () => (node.style.display === "none" ? [] : [node.box]),
    getBoundingClientRect: () => node.box,
    scrollIntoView: () => {
      node.scrolledIntoView = true;
    },
    focus: () => node.events.push({ type: "focus", event: new FakeEvent("focus") }),
    select: () => {},
    click: () => {
      node.events.push({ type: "click", event: new FakeEvent("click") });
      node.onClick?.();
    },
    dispatchEvent: (e: FakeEvent) => {
      node.events.push({ type: e.type, event: e });
      node.on?.[e.type]?.(e);
      return !e.defaultPrevented;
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

function matchSimple(node: Node, selector: string): boolean {
  const s = selector.trim();
  if (s === "*") return true;
  if (s.startsWith("#")) return node.id === s.slice(1);
  if (s.startsWith(".")) return String(node.className ?? "").split(/\s+/).includes(s.slice(1));
  if (s === ":popover-open") return node.popoverOpen === true;
  if (s === "dialog[open]") return node.localName === "dialog" && node.hasAttribute("open");
  const role = /^\[role="([^"]+)"\]$/.exec(s);
  if (role) return node.getAttribute("role") === role[1];
  return node.localName === s;
}

function queryAll(root: Node, css: string): Node[] {
  const parts = css.split(",").map((p) => p.trim());
  return all(root).filter((n) => parts.some((p) => matchSimple(n, p)));
}

function page(children: Node[]) {
  const body = el("body", {}, children);
  const p = {
    hit: null as Node | null,
    location: { href: "http://localhost:3000/app" },
    window: {
      innerWidth: 1280,
      innerHeight: 800,
      scrollX: 0,
      scrollY: 0,
      scrollBy({ left = 0, top = 0 }: { left?: number; top?: number }) {
        this.scrollX = Math.max(0, this.scrollX + left);
        this.scrollY = Math.max(0, this.scrollY + top);
      },
      requestAnimationFrame: (f: () => void) => queueMicrotask(f),
    },
    document: {
      URL: "http://localhost:3000/app",
      body,
      documentElement: Object.assign(body, { scrollWidth: 3000, scrollHeight: 4000 }),
      activeElement: null as Node | null,
      getElementById: (id: string) => queryAll(body, `#${id}`)[0] ?? null,
      querySelector: (css: string) => queryAll(body, css)[0] ?? null,
      querySelectorAll: (css: string) => queryAll(body, css),
      getElementsByTagName: () => all(body),
      execCommand: () => false,
      elementFromPoint: () => p.hit,
      elementsFromPoint: () => [body],
      addEventListener: () => {},
      removeEventListener: () => {},
    },
  };
  for (const n of [body, ...all(body)]) n.ownerDocument = p.document;
  (p.document as any).defaultView = p.window;
  return p;
}

async function run(p: ReturnType<typeof page>, input: Record<string, unknown>) {
  const out = await agent(
    JSON.stringify(input),
    p.window,
    p.document,
    (n: Node) => n.style,
    FakeEvent,
    FakeEvent,
    FakeEvent,
    FakeEvent,
    FakeEvent,
    valueSetter,
    valueSetter,
    class {
      observe() {}
      disconnect() {}
      takeRecords() {
        return [];
      }
    },
    p.location,
  );
  return JSON.parse(out);
}

test("scroll supports horizontal directions and scoped --in containers", async () => {
  const grid = el("div", { id: "grid", role: "grid", "aria-label": "Campaigns" }, [], {
    clientWidth: 600,
    clientHeight: 400,
    scrollWidth: 2400,
    scrollHeight: 3000,
    scrollLeft: 0,
    scrollTop: 0,
    scrollBy({ left = 0, top = 0 }: { left?: number; top?: number }) {
      grid.scrollLeft = Math.max(0, grid.scrollLeft + left);
      grid.scrollTop = Math.max(0, grid.scrollTop + top);
    },
  });
  const p = page([grid]);

  // Window horizontal scroll
  const r1 = await run(p, { cmd: "scroll", to: "right", px: 350 });
  assert.equal(p.window.scrollX, 350);
  assert.equal(r1.out, "Scrolled right to x=350 of 1720");

  const r2 = await run(p, { cmd: "scroll", to: "left", px: 100 });
  assert.equal(p.window.scrollX, 250);
  assert.equal(r2.out, "Scrolled left to x=250 of 1720");

  // Scoped container horizontal + vertical scroll
  const r3 = await run(p, { cmd: "scroll", to: "right", px: 420, container: "#grid" });
  assert.equal(grid.scrollLeft, 420);
  assert.equal(r3.out, 'Scrolled grid "Campaigns" right to 420 of 1800');

  const r4 = await run(p, { cmd: "scroll", to: "down", container: "#grid" });
  assert.equal(grid.scrollTop, 320); // 80% of 400
  assert.equal(r4.out, 'Scrolled grid "Campaigns" down to 320 of 2600');

  // Container without scrollBy falls back to scrollLeft/scrollTop properties.
  grid.scrollBy = undefined;
  const r5 = await run(p, { cmd: "scroll", to: "left", px: 120, container: "#grid" });
  assert.equal(grid.scrollLeft, 300);
  assert.equal(r5.out, 'Scrolled grid "Campaigns" left to 300 of 1800');
});

test("click --force bypasses cover interception and --middle dispatches middle auxclick", async () => {
  const toggle = el("input", { id: "toggle", type: "checkbox" }, [], {
    box: { x: 10, y: 1500, width: 100, height: 30 },
    scrollIntoView: () => {
      toggle.scrolledIntoView = true;
      toggle.box = { x: 10, y: 200, width: 100, height: 30 };
    },
  });
  const overlay = el("div", { id: "overlay" }, ["Styled switch"]);
  const link = el("a", { id: "item", href: "/campaign/1" }, ["Campaign 1"]);
  const p = page([toggle, overlay, link]);

  // Covered by overlay: force still scrolls into view and bypasses cover interception.
  p.hit = overlay;
  const forcedAim = await run(p, { cmd: "aim", target: "#toggle", force: true });
  assert.equal(forcedAim.error, undefined);
  assert.equal(toggle.scrolledIntoView, true);

  const forcedClick = await run(p, { cmd: "click", target: "#toggle", force: true });
  assert.equal(forcedClick.error, undefined);
  assert.ok(toggle.events.some((e) => e.type === "click"));

  // Middle click dispatches button=1, buttons=4 on down, and auxclick instead of click.
  p.hit = link;
  const mid = await run(p, { cmd: "click", target: "#item", button: "middle" });
  assert.equal(mid.out, 'Middle-clicked link "Campaign 1"');
  const types = link.events.map((e) => e.type);
  assert.ok(types.includes("mousedown") && types.includes("mouseup") && types.includes("auxclick"));
  assert.ok(!types.includes("click"), "middle click fires auxclick, not click");
  const down = link.events.find((e) => e.type === "mousedown")!.event;
  assert.equal(down.button, 1);
  assert.equal(down.buttons, 4);
});

test("HTML5 drag dispatches full DragEvent + DataTransfer sequence for draggable elements", async () => {
  const log: string[] = [];
  let dropped = "";
  const handle = el("span", { id: "handle" }, ["Drag me"]);
  const card = el("div", { id: "card", draggable: "true" }, [handle], {
    on: {
      dragstart(e: FakeEvent) {
        log.push("card:dragstart");
        (e.dataTransfer as any).setData("text/plain", "card-42");
      },
      dragend() {
        log.push("card:dragend");
      },
    },
  });
  handle.on = {
    pointerdown: () => log.push("handle:pointerdown"),
    mousedown: () => log.push("handle:mousedown"),
  };
  const zone = el("div", { id: "zone" }, ["Drop here"], {
    box: { x: 300, y: 20, width: 150, height: 80 },
    on: {
      dragenter: () => log.push("zone:dragenter"),
      dragover: (e: FakeEvent) => {
        e.preventDefault();
        log.push("zone:dragover");
      },
      drop: (e: FakeEvent) => {
        dropped = (e.dataTransfer as any).getData("text/plain");
        log.push("zone:drop");
      },
      mouseup: () => log.push("zone:mouseup"),
      pointerup: () => log.push("zone:pointerup"),
    },
  });
  const p = page([card, zone]);
  // elementFromPoint matches whichever element is being targeted.
  p.document.elementFromPoint = (x: number) => (x > 200 ? zone : handle);

  const res = await run(p, { cmd: "drag", from: { target: "#handle" }, to: { target: "#zone" } });
  assert.equal(res.error, undefined, res.error);
  assert.equal(dropped, "card-42");
  assert.deepEqual(log, [
    "handle:pointerdown",
    "handle:mousedown",
    "card:dragstart",
    "zone:dragenter",
    "zone:dragover",
    "zone:drop",
    "card:dragend",
    "zone:mouseup",
    "zone:pointerup",
  ]);
});

test("type --focused preserves mid-string caret, emits beforeinput, and follows split OTP focus", async () => {
  const editor = el("input", { id: "ed", type: "text" }, [], {
    value: "ac",
    selectionStart: 1,
    selectionEnd: 1,
    setSelectionRange(s: number, e: number) {
      editor.selectionStart = s;
      editor.selectionEnd = e;
    },
  });
  const p = page([editor]);
  p.document.activeElement = editor;

  // focused() reports active state for native focused typing too.
  const info = await run(p, { cmd: "focused" });
  assert.equal(info.hasFocus, true);
  assert.equal(info.line, true);
  assert.equal(info.readOnly, false);

  // Inserts "b" at caret index 1 -> "abc" without collapsing caret to end first.
  const res = await run(p, { cmd: "type", focused: true, text: "b" });
  assert.equal(res.error, undefined, res.error);
  assert.equal(editor.value, "abc");
  assert.equal(editor.selectionStart, 2);
  const evTypes = editor.events.map((e) => e.type);
  assert.deepEqual(evTypes, ["keydown", "keypress", "beforeinput", "input", "keyup", "change"]);

  // Split OTP inputs: typing digit 1 moves activeElement to otp2.
  const otp1 = el("input", { id: "otp1", type: "text" }, [], { value: "" });
  const otp2 = el("input", { id: "otp2", type: "text" }, [], { value: "" });
  const p2 = page([otp1, otp2]);
  otp1.on = {
    input: () => {
      p2.document.activeElement = otp2;
    },
  };
  p2.document.activeElement = otp1;
  const otpRes = await run(p2, { cmd: "type", focused: true, text: "49" });
  assert.equal(otpRes.error, undefined, otpRes.error);
  assert.equal(otp1.value, "4");
  assert.equal(otp2.value, "9");

  // Nothing focused errors cleanly.
  p2.document.activeElement = p2.document.body;
  const noFocus = await run(p2, { cmd: "type", focused: true, text: "x" });
  assert.match(noFocus.error, /Nothing has focus/);
});

test("exists supports refs for wait --gone when elements hide or disconnect", async () => {
  const spinner = el("button", { id: "spin" }, ["Loading..."]);
  const p = page([spinner]);
  const snap = await run(p, { cmd: "snapshot", interactive: true });
  assert.match(snap.out, /\[ref=e1\]/);

  assert.deepEqual(await run(p, { cmd: "exists", css: "e1" }), { found: true, count: 1, last: 1 });
  spinner.style.display = "none";
  assert.deepEqual(await run(p, { cmd: "exists", css: "e1" }), { found: false, count: 1, last: 1 });
  spinner.style.display = "block";
  spinner.isConnected = false;
  assert.deepEqual(await run(p, { cmd: "exists", css: "e1" }), { found: false, count: 0, last: 1 });
});

test("onScreen exempts visible open portals and popovers from small-element grid misses", async () => {
  // Small menu at (10, 10, 80, 40) inside an off-screen CDK-style overlay container at y=5000.
  // Its box falls completely outside the 4x4 grid sample points (first point is 160, 100),
  // so elementsFromPoint returns only [body].
  const menuItem = el("button", { role: "menuitem" }, ["Pause campaign"], {
    box: { x: 10, y: 10, width: 80, height: 30 },
  });
  const menu = el("div", { role: "menu" }, [menuItem], {
    box: { x: 10, y: 10, width: 80, height: 40 },
  });
  const popoverBtn = el("button", {}, ["Apply"], {
    box: { x: 20, y: 60, width: 60, height: 24 },
  });
  const popover = el("div", { id: "pop" }, [popoverBtn], {
    popoverOpen: true,
    box: { x: 20, y: 60, width: 60, height: 24 },
  });
  const offscreenMenu = el("div", { role: "menu" }, [el("button", { role: "menuitem" }, ["Far item"], { box: { x: 10, y: 4000, width: 80, height: 30 } })], {
    box: { x: 10, y: 4000, width: 80, height: 40 },
  });
  const portalHost = el("div", { class: "cdk-overlay-container" }, [menu, popover], {
    box: { x: 0, y: 5000, width: 1280, height: 100 },
  });
  const p = page([
    el("button", {}, ["Trigger"], { box: { x: 10, y: 200, width: 80, height: 30 } }),
    offscreenMenu,
    portalHost,
  ]);
  const snap = await run(p, { cmd: "snapshot" });
  assert.match(snap.out, /Pause campaign/, "open [role=menu] portal kept despite grid miss");
  assert.match(snap.out, /Apply/, "open :popover-open portal kept despite grid miss");
  assert.doesNotMatch(snap.out, /Far item/, "genuinely off-screen menu stays cut");
});
