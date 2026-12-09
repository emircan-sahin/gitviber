// What `gitviber browser` does in a page (browser/agent.rs): the page as a tree an agent can act
// on, and acting on what it named. The body of an async function run in GitViber's own content
// world with `input` as JSON: the page can't see this code or its refs, and the refs (WeakRefs
// in this world's window) go with the page. agent.rs joins this script's parts in order:
// prelude.js (what all the rest use), read.js (the tree, find, get, the view), act.js (where an
// action acts, and each action), watch.js (what an action changed), run.js (the command run).

const { cmd, floor = 0, ...a } = JSON.parse(input);

// An element keeps its ref across snapshots. `floor` is the highest ref the tab ever handed out
// (agent.rs keeps it): a new document, or one back from the back-forward cache, numbers past it,
// so an old page's e5 can never name an element of this one.
const state = (window.__gvAgent ??= { refs: new Map(), ids: new WeakMap(), gone: [], next: floor + 1 });

state.next = Math.max(state.next, floor + 1);

const NAME = 80;

const flat = (s) => String(s ?? "").toWellFormed().replace(/\s+/g, " ").trim();

// Never through a pair: half of one is no JSON the app reads.
const cut = (s, n = NAME) => {
  if (s.length <= n) return s;
  const end = /[\uD800-\uDBFF]/.test(s[n - 2]) ? n - 2 : n - 1;
  return `${s.slice(0, end)}…`;
};

const quote = (s) => JSON.stringify(s);

// A same-origin frame's page is read and acted in as part of this one: each element in its own
// document, with that document's window, viewport and coordinates.
const docOf = (el) => el.ownerDocument ?? document;

const viewOf = (el) => docOf(el).defaultView ?? window;

/** Element `id` in `el`'s own tree (its shadow root, else its document). */
function byId(el, id) {
  if (!id) return null;
  return el.getRootNode?.()?.getElementById?.(id) ?? docOf(el).getElementById?.(id) ?? null;
}

function styleOf(el) {
  const view = viewOf(el);
  return view !== window && view.getComputedStyle ? view.getComputedStyle(el) : getComputedStyle(el);
}

/** A frame's document, or nothing when it's another origin's (or no frame). */
function frameDoc(el) {
  try {
    return el.contentDocument ?? null;
  } catch {
    return null;
  }
}

/** The <iframe>s an element is inside, innermost first. */
function framesOf(el) {
  const out = [];
  for (let view = viewOf(el); view !== window && view.frameElement; view = viewOf(view.frameElement)) out.push(view.frameElement);
  return out;
}

/** Point `at` of a frame's viewport in the viewport of the window above it. */
function above(frame, at) {
  const r = frame.getBoundingClientRect();
  const s = styleOf(frame);
  return { x: at.x + r.x + (frame.clientLeft ?? 0) + (parseFloat(s.paddingLeft) || 0), y: at.y + r.y + (frame.clientTop ?? 0) + (parseFloat(s.paddingTop) || 0) };
}

/** Point `at` of `el`'s viewport in the top one, where native input and screenshots are. */
const onTop = (el, at) => framesOf(el).reduce((p, frame) => above(frame, p), at);

/** On a page still shown: an element of a frame that navigated, or was taken out, is stale. */
const live = (el) => !!el?.isConnected && (docOf(el) === document || !!docOf(el).defaultView);

const REF = /^(?:@|ref=)?e(\d+)$/;

/** No frame matches yet: a wait goes on, where any other fault in a frame's name ends it. */
class NoFrame extends Error {}

/**
 * The document a target looks in, and the CSS in it: `frame=<ref|css> >> <css>` is <css> in that
 * same-origin frame's own document (frames nest: `frame=a >> frame=b >> <css>`).
 */
function scopeOf(target, doc = document) {
  const framed = splitFrame(target);
  return framed ? scopeOf(framed[1], inFrame(framed[0], doc)) : { doc, css: target };
}

/** `frame=<name> >> <rest>` as [name, rest], cut at the first ` >> ` outside quotes and brackets. */
function splitFrame(target) {
  const start = /^\s*frame=/.exec(target)?.[0].length;
  if (start === undefined) return null;
  let quote = "";
  let depth = 0;
  for (let i = start; i < target.length; i++) {
    const c = target[i];
    if (quote) {
      if (c === "\\") i++;
      else if (c === quote) quote = "";
    } else if (c === '"' || c === "'") quote = c;
    else if (c === "[" || c === "(") depth++;
    else if (c === "]" || c === ")") depth--;
    else if (depth <= 0 && /\s/.test(c) && target.startsWith(">> ", i + 1)) {
      const name = target.slice(start, i).trim();
      const rest = target.slice(i + 4).trim();
      if (name && rest) return [name, rest];
    }
  }
  return null;
}

/** The page of the same-origin frame `name` (a ref, or CSS in `doc`) is. */
function inFrame(name, doc) {
  let frame;
  if (REF.test(name)) frame = resolve(name);
  else {
    let all;
    try {
      frame = doc.querySelector(name);
      all = frame ? doc.querySelectorAll(name) : [];
    } catch {
      throw new Error(`Not a ref or a CSS selector: ${name}`);
    }
    if (all.length > 1) throw new Error(several(all, name));
  }
  if (!frame) throw new NoFrame(`No frame matches ${name}`);
  if (!/^i?frame$/.test(frame.localName)) throw new Error(`${name} isn't a frame`);
  const inner = frameDoc(frame);
  if (!inner) throw new Error(`${name} is another origin's frame: its page can't be read`);
  return inner;
}

/** The element a ref (e3, @e3, ref=e3) names, or a CSS selector does (see scopeOf for frames). */
function resolve(target) {
  const ref = REF.exec(target);
  if (ref) {
    const name = `e${ref[1]}`;
    const el = state.refs.get(name)?.deref();
    if (live(el)) return el;
    // Past the highest ever given: a ref made up, not one gone stale.
    if (Number(ref[1]) >= state.next) throw new Error(`No ref ${name} on this page: take a new snapshot`);
    throw new Error(`${name} is stale: take a new snapshot`);
  }
  const { doc, css } = scopeOf(target);
  const by = byName(css, doc);
  if (by) {
    if (!by.length) throw new Error(`Nothing that shows matches ${target}: find <text> looks through all the page's text`);
    if (by.length > 1) throw new Error(several(by, target));
    return by[0];
  }
  let el, all;
  try {
    el = doc.querySelector(css);
    all = el ? doc.querySelectorAll(css) : [];
  } catch {
    throw new Error(`Not a ref or a CSS selector: ${target}`);
  }
  if (!el) throw new Error(`No element matches ${target}`);
  // The first of several was taken silently: a batch past a new page acted on another element
  // than meant. The candidates come with refs, so the next call needs no snapshot.
  if (all.length > 1) throw new Error(several(all, target));
  return el;
}

/**
 * What `text=<name>` or `role=<role>[name="<name>"]` names in `doc`, only what shows; null for
 * CSS. A name matches as a snapshot line has it, in any case: an exact one first, else one that
 * holds it, so "Sign in" passes over "Sign in with email" when both show. text= is an exact
 * control, else the innermost element with exactly that text, then the same two holding it.
 * Each found once: a button in a link that also matches counts as the button.
 */
function byName(target, doc) {
  const m = /^(text|role)=([^]*)$/.exec(target.trim());
  if (!m) return null;
  let [role, name] = [null, m[2]];
  if (m[1] === "role") {
    const r = /^([a-z]+)\s*(?:\[\s*name\s*=([^]*)\])?$/i.exec(m[2].trim());
    if (!r) throw new Error(`Not a role target: ${target}: role=<role> or role=<role>[name="<name>"]`);
    [role, name] = [r[1].toLowerCase(), r[2] ?? null];
  }
  const want = name === null ? null : flat(name.trim().replace(/^(["'])([^]*)\1$/, "$2")).toLowerCase();
  if (want === "") throw new Error(`No name in ${target}`);
  const top = doc.body ?? doc.documentElement;
  if (!top) return [];
  const controls = controlsUnder(top, role).filter(shows);
  if (want === null) return innermost(controls);
  const named = controls.map((el) => [el, flat(nameOf(el, LEAF.has(roleOf(el)) || TITLES.has(roleOf(el)))).toLowerCase()]);
  const exact = named.filter(([, n]) => n === want).map(([el]) => el);
  if (exact.length) return innermost(exact);
  const partial = named.filter(([, n]) => n.includes(want)).map(([el]) => el);
  if (role) return innermost(partial);
  // "Price" is the heading Price before the button "Sort by price".
  const texts = textsWith(top, want).map((el) => [el, flat(el.textContent).toLowerCase()]);
  const exactText = texts.filter(([, n]) => n === want).map(([el]) => el);
  if (exactText.length) return exactText;
  if (partial.length) return innermost(partial);
  return texts.map(([el]) => el);
}

/** Of `els`, those with none of the others inside them: one ancestor walk each, O(n). */
function innermost(els) {
  const set = new Set(els);
  const outer = new Set();
  const seen = new Set();
  for (const el of els) {
    for (let n = el.parentNode ?? el.host; n && !seen.has(n); n = n.parentNode ?? n.host) {
      seen.add(n);
      if (set.has(n)) outer.add(n);
    }
  }
  return els.filter((el) => !outer.has(el));
}

/** The innermost elements under `top` that show and whose text holds `want` (lower case). */
function textsWith(top, want) {
  // textContent stops at a shadow root and a frame: whatever holds one is looked into anyway.
  const around = new Set();
  const mark = (el) => {
    for (const child of kidsOf(el)) {
      if (child.shadowRoot || child.localName === "iframe") {
        for (let n = child; n && !around.has(n); n = n.parentNode ?? n.host) around.add(n);
      }
      mark(child);
    }
  };
  mark(top);
  const texts = [];
  const look = (el) => {
    let any = false;
    for (const child of kidsOf(el)) {
      const has = flat(child.textContent).toLowerCase().includes(want);
      // A hidden child with the text is passed over before it can stand for its shown parent.
      if (!(has || around.has(child)) || !shows(child)) continue;
      if (look(child)) any = true;
      else if (has) {
        texts.push(child);
        any = true;
      }
    }
    return any;
  };
  look(top);
  return texts;
}

/**
 * An element's child elements, its shadow root's first, past those a tree never shows; a
 * same-origin frame's are its page's body, as a snapshot reads it.
 */
function kidsOf(el) {
  if (el.localName === "iframe") {
    const body = frameDoc(el)?.body;
    return body ? [body] : [];
  }
  return [...(el.shadowRoot?.childNodes ?? []), ...el.childNodes].filter((c) => c.nodeType === 1 && !SKIP.has(c.localName));
}

/** The controls under `root` in page order (those of `role`, if given). */
function controlsUnder(root, role = null) {
  const found = [];
  const visit = (el) => {
    for (const child of kidsOf(el)) {
      const own = roleOf(child);
      if (role ? own === role : INTERACTIVE.has(own)) found.push(child);
      visit(child);
    }
  };
  visit(root);
  return found;
}

/** The error for a selector several elements match: each named, with a ref to pick it by. */
function several(all, target) {
  const some = [...all].slice(0, AMBIGUOUS).map((el) => `  ${label(el)} [ref=${refOf(el)}]`);
  const more = all.length > AMBIGUOUS ? [`  … ${all.length - AMBIGUOUS} more`] : [];
  return [`${all.length} elements match ${target}: use a ref or a selector one matches`, ...some, ...more].join("\n");
}

/** How many of a selector's matches an error names. */
const AMBIGUOUS = 5;

const label = (el) => {
  const name = nameOf(el, true);
  return `${roleOf(el) ?? el.localName}${name ? ` ${quote(cut(name, 40))}` : ""}`;
};

const typeOf = (el) => (el.type || el.getAttribute("type") || "text").toLowerCase();
