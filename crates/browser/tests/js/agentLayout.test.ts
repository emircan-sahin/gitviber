import assert from "node:assert/strict";
import { test } from "node:test";
import { source } from "./agentSource.ts";

// The agent script's ⚠ lines (scripts/agent/read.js `warnings`), against stand-in pages laid out
// at a phone's width: what makes a page wider than its viewport, and a phone's missing meta.
const AsyncFunction = Object.getPrototypeOf(async () => {}).constructor;
const agent = new AsyncFunction("input", "window", "document", "getComputedStyle", source);

interface Box {
  x?: number;
  width?: number;
  style?: Record<string, string>;
  attrs?: Record<string, string>;
  id?: string;
  classes?: string[];
}

interface Node {
  nodeType: 1;
  localName: string;
  children: Node[];
  childNodes: Node[];
  [key: string]: unknown;
}

function el(tag: string, box: Box = {}, children: Node[] = []): Node {
  const { x = 0, width = 393, style = {}, attrs = {}, id = "", classes = [] } = box;
  const node: Node = {
    nodeType: 1,
    localName: tag,
    children,
    childNodes: children,
    textContent: "",
    id,
    className: classes.join(" "),
    isConnected: true,
    style: { display: "block", visibility: "visible", cursor: "auto", overflowX: "visible", position: "static", getPropertyValue: () => "", ...style },
    getAttribute: (k: string) => attrs[k] ?? null,
    hasAttribute: (k: string) => k in attrs,
    getBoundingClientRect: () => ({ x, y: 0, width, height: 20 }),
    // As a browser has it: its own width, or what overflows it, past what a child clips or fixes.
    get scrollWidth() {
      const reach = (c: Node) => {
        const cs = c.style as Record<string, string>;
        if (cs.position === "fixed") return 0;
        const r = (c.getBoundingClientRect as () => { x: number; width: number })();
        return r.x - x + (cs.overflowX === "visible" ? (c.scrollWidth as number) : r.width);
      };
      return Math.max(width, ...children.map(reach));
    },
    getClientRects: () => [{}],
    getElementsByTagName: () => [],
  };
  return node;
}

function page(body: Node[], { innerWidth = 393, scrollWidth = 393, clientWidth = 0, metas = [] as Record<string, string>[] } = {}) {
  const b = el("body", { width: clientWidth || 393 }, body);
  const html = Object.defineProperty(el("html", { width: clientWidth || 393 }, [b]), "scrollWidth", { value: scrollWidth });
  if (clientWidth) html.clientWidth = clientWidth;
  const meta = metas.map((attrs) => el("meta", { attrs }));
  const document = {
    URL: "http://localhost:3000/",
    body: b,
    documentElement: html,
    getElementById: () => null,
    querySelector: () => null,
    querySelectorAll: (css: string) => (css === "meta" ? meta : []),
  };
  return { window: { innerWidth, innerHeight: 800, scrollX: 0 }, document, getComputedStyle: (e: Node) => e.style };
}

async function warned(p: ReturnType<typeof page>, input: Record<string, unknown>) {
  const out: string = JSON.parse(await agent(JSON.stringify(input), p.window, p.document, p.getComputedStyle)).out;
  return out.split("\n").filter((l) => l.includes("⚠"));
}

test("a page wider than its viewport names what passes its edge, not the ancestors it stretched", async () => {
  const hero = el("div", { width: 640, classes: ["hero", "big", "third"] }, [el("img", { width: 640, attrs: { alt: "x" } })]);
  const nav = el("nav", { x: 300, width: 368 });
  const p = page([el("main", {}, [hero]), nav, el("p")], { scrollWidth: 668 });
  const lines = await warned(p, { cmd: "snapshot" });
  assert.deepEqual(lines, ["- ⚠ the page is 668 px wide in a 393 px viewport: past its right edge <nav> 368 px wide at x=300 [ref=e1], <div.hero.big> 640 px wide"]);
});

test("what a box scrolls or clips inside it, or a fixed bar, doesn't widen the page", async () => {
  const carousel = el("div", { style: { overflowX: "auto" } }, [el("div", { width: 2000 })]);
  const fixed = el("div", { width: 900, style: { position: "fixed" } });
  const p = page([carousel, fixed, el("pre", { width: 500, id: "log" })], { scrollWidth: 500 });
  assert.deepEqual(await warned(p, { cmd: "snapshot" }), ["- ⚠ the page is 500 px wide in a 393 px viewport: past its right edge <pre#log> 500 px wide"]);
  // A root that clips sideways can't be scrolled sideways.
  const clipped = page([el("pre", { width: 500 })], { scrollWidth: 500 });
  (clipped.document.body.style as Record<string, string>).overflowX = "hidden";
  assert.deepEqual(await warned(clipped, { cmd: "snapshot" }), []);
});

test("past three it counts the rest; a page that fits says nothing", async () => {
  const many = [0, 1, 2, 3, 4].map((i) => el("div", { width: 400 + i }));
  const lines = await warned(page(many, { scrollWidth: 404 }), { cmd: "snapshot" });
  assert.match(lines[0], /<div> 404 px wide, <div> 403 px wide, <div> 402 px wide, 2 more$/);
  assert.deepEqual(await warned(page([el("div")], { scrollWidth: 394 }), { cmd: "snapshot" }), []);
});

test("on a phone, a page without width=device-width is laid out wider than the phone shows", async () => {
  const say = (n: number) => `- ⚠ no <meta name=viewport content="width=device-width">: a real phone lays this page out ${n} px wide and zooms out`;
  const meta = (content: string) => ({ metas: [{ name: "Viewport", content }] });
  assert.deepEqual(await warned(page([]), { cmd: "snapshot", phone: true }), [say(980)]);
  assert.deepEqual(await warned(page([], meta("width=500")), { cmd: "snapshot", phone: true }), [say(500)]);
  assert.deepEqual(await warned(page([], meta("width=device-width, initial-scale=1")), { cmd: "snapshot", phone: true }), []);
  assert.deepEqual(await warned(page([], meta("initial-scale=1")), { cmd: "snapshot", phone: true }), []);
  // Not on a desktop's page, where no meta is as it should be.
  assert.deepEqual(await warned(page([]), { cmd: "snapshot" }), []);
});

test("a device's reply waits for the page's new width, then warns as a snapshot does", async () => {
  const p = page([el("div", { width: 640 })], { innerWidth: 1280, scrollWidth: 668 });
  setTimeout(() => (p.window.innerWidth = 393), 60);
  const out: string = JSON.parse(await agent(JSON.stringify({ cmd: "layout", width: 393, phone: true }), p.window, p.document, p.getComputedStyle)).out;
  assert.equal(out.split("\n").length, 2);
  assert.match(out, /^- ⚠ the page is 668 px wide in a 393 px viewport: past its right edge <div> 640 px wide\n- ⚠ no <meta/);
});

test("the overflow walk reads no style inside what fits, nor inside an SVG", async () => {
  const fits = el("section", {}, [el("p"), el("p", {}, [el("span")])]);
  const svg = el("svg", { width: 640 }, [el("g", { width: 640 }, [el("path", { width: 640 })])]);
  const p = page([fits, svg], { scrollWidth: 640 });
  const read: string[] = [];
  const styled = p.getComputedStyle;
  p.getComputedStyle = (e: Node) => (read.push(e.localName), styled(e));
  // `layout`: the ⚠ lines alone, no snapshot walk reading styles of its own.
  assert.deepEqual(await warned(p, { cmd: "layout" }), ["- ⚠ the page is 640 px wide in a 393 px viewport: past its right edge <svg> 640 px wide"]);
  const walked = read.filter((t) => ["section", "p", "span", "g", "path"].includes(t));
  assert.ok(!walked.includes("p") && !walked.includes("span") && !walked.includes("g") && !walked.includes("path"), walked.join(","));
});

test("under a classic scrollbar the page's width is the viewport's less the bar", async () => {
  const p = page([el("pre", { width: 395, id: "log" })], { innerWidth: 400, clientWidth: 385, scrollWidth: 395 });
  assert.deepEqual(await warned(p, { cmd: "snapshot" }), ["- ⚠ the page is 395 px wide in a 385 px viewport: past its right edge <pre#log> 395 px wide"]);
});

test("an empty tab warns of nothing, phone or not", async () => {
  const p = page([el("div", { width: 640 })], { scrollWidth: 640 });
  for (const URL of ["about:blank", ""]) {
    Object.assign(p.document, { URL });
    assert.deepEqual(await warned(p, { cmd: "layout", phone: true }), []);
  }
});
