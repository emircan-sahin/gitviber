// What changes on the page from just before an action until its reply.

const DIALOGS = "dialog[open], [role=dialog], [role=alertdialog], [aria-modal=true]";

const dialogs = () => {
  const docs = documents();
  return [...docs, ...docs.flatMap(shadowRoots)].reduce(
    (n, root) => n + [...(root.querySelectorAll?.(DIALOGS) ?? [])].filter(shows).length,
    0,
  );
};

/**
 * The page as an agent would find it again, the same after an action that did nothing: cheap
 * enough after any flood of changes, as it never reads the page's text.
 */
function pageState() {
  const focused = document.activeElement;
  const value = typeof focused?.value === "string" ? focused.value.slice(0, 200) : "";
  return [location.href, document.getElementsByTagName("*").length, Math.round(window.scrollY ?? 0), focused?.localName, value, dialogs()].join("|");
}

// A page's canvas changes through draw calls in the page's own world, out of this one's reach:
// a small picture of each shown canvas, before and after, tells whether it repainted. Each costs
// a draw and a readback of SAMPLE² px (well under a millisecond on a 2D canvas), three times an
// action at the most, plus AMBIENT ms of waiting when there is one.
const CANVASES = 4;
const SAMPLE = 48;
// How long a canvas gets to show it changes by itself, before the action: a few frames.
const AMBIENT = 50;

/** A hash of `canvas` drawn SAMPLE px square onto `scratch`; null when it can't be read (empty, or tainted by another origin's image). */
function sample(canvas, scratch) {
  try {
    scratch.width = scratch.height = SAMPLE;
    const ctx = scratch.getContext("2d", { willReadFrequently: true });
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(canvas, 0, 0, SAMPLE, SAMPLE);
    let hash = 2166136261;
    for (const byte of ctx.getImageData(0, 0, SAMPLE, SAMPLE).data) hash = Math.imul(hash ^ byte, 16777619);
    return hash >>> 0;
  } catch {
    return null;
  }
}

/**
 * The shown canvases of the page and its same-origin frames (CANVASES at most) as [canvas, hash,
 * animating]: animating when it painted otherwise within AMBIENT ms with nothing done to it.
 */
async function pictures() {
  const out = [];
  let scratch;
  for (const doc of documents()) {
    for (const canvas of doc.querySelectorAll?.("canvas") ?? []) {
      if (out.length === CANVASES) break;
      if (!shows(canvas)) continue;
      scratch ??= document.createElement("canvas");
      out.push([canvas, sample(canvas, scratch), false]);
    }
  }
  if (!out.length) return out;
  await new Promise((r) => setTimeout(r, AMBIENT));
  for (const picture of out) {
    const now = sample(picture[0], scratch);
    picture[2] = picture[1] !== null && now !== null && now !== picture[1];
    picture[1] = now;
  }
  return out;
}

/** Of `was` (pictures), the hash of the first still canvas that paints otherwise now; else "animating" if one was, else null. */
function repainted(was) {
  if (!was.length) return null;
  const scratch = document.createElement("canvas");
  let animating = false;
  for (const [canvas, hash, moving] of was) {
    if (hash === null || !canvas.isConnected) continue;
    if (moving) animating = true;
    else {
      const now = sample(canvas, scratch);
      if (now !== null && now !== hash) return now;
    }
  }
  return animating ? "animating" : null;
}

/** The open shadow roots in `root`, however deep: a click in one read as `no DOM change`. */
function shadowRoots(root) {
  return [...(root.querySelectorAll?.("*") ?? [])].flatMap((el) => (el.shadowRoot ? [el.shadowRoot, ...shadowRoots(el.shadowRoot)] : []));
}

/** The page's document and each same-origin frame's, however deep. */
function documents(doc = document) {
  const frames = [...(doc.querySelectorAll?.("iframe") ?? [])].map(frameDoc).filter(Boolean);
  return [doc, ...frames.flatMap((inner) => documents(inner))];
}

// Nodes an action added or showed (or texts it changed) kept for `revealed`: a flood past them is counted only.
const KEPT = 500;

/** Lines `revealed` names past its live regions' texts, then a pointer to the rest. */
const REVEALED = 15;

const LIVE_TEXT = 120;

const isLive = (el) => {
  const role = el.getAttribute?.("role");
  const live = el.getAttribute?.("aria-live");
  return role === "alert" || role === "status" || (!!live && live !== "off");
};

/** The alert, status or aria-live region a node is in, if any. */
function regionOf(node) {
  for (let el = node?.nodeType === 1 ? node : node?.parentElement; el; el = el.parentElement) if (isLive(el)) return el;
  return null;
}

/** The closest element holding all of `els`; the body across frames. */
function common(els) {
  let at = els[0];
  while (at && !els.every((el) => at.contains(el))) at = at.parentElement;
  return at ?? document.body;
}

/**
 * What an action's added nodes show: the text of each alert or live region they're in, then what
 * acts under them, refs and all, top to bottom, REVEALED at most and a pointer to the rest.
 */
function revealed(nodes) {
  // A bonus to the reply: a page that breaks reading it mustn't make the action read as a load.
  try {
    return named(nodes);
  } catch {
    return [];
  }
}

function named(nodes) {
  const out = [];
  for (const region of new Set(nodes.map(regionOf).filter((r) => live(r) && shows(r)))) {
    const text = flat(region.innerText ?? region.textContent);
    if (text) out.push(`+ ${roleOf(region) ?? "live"} ${quote(cut(text, LIVE_TEXT))}`);
  }
  const added = new Set(nodes.filter((n) => n?.nodeType === 1 && live(n)));
  // One under another added node is walked with it; one under aria-hidden isn't read at all.
  const under = (el) => {
    for (let p = el.parentElement; p; p = p.parentElement) if (added.has(p) || p.getAttribute("aria-hidden") === "true") return true;
    return false;
  };
  const roots = [...added]
    .filter((el) => (shows(el) || styleOf(el).display === "contents") && !under(el))
    .map((el) => [boxOf(el), el])
    .sort(([a], [b]) => a[1] - b[1] || a[0] - b[0])
    .map(([, el]) => el);
  if (!roots.length) return out;
  // One line past those shown says there are more: no ref goes to an element nobody reads.
  const { lines } = walk({ interactive: true, roots, most: REVEALED + 1 });
  out.push(...lines.slice(0, REVEALED).map((l) => `+ ${l.slice(2)}`));
  if (lines.length > REVEALED) out.push(`… more: snapshot -s ${refOf(common(roots))}`);
  // Refs of what an action took away go now, not at the next snapshot a long run may never take.
  prune();
  return out;
}

/**
 * The element an attribute change showed without adding it: hidden or aria-hidden="true"
 * dropped, open set, an inline style that hid it changed, or what an expanded control controls.
 */
function unhidden({ attributeName: name, target: el, oldValue: was }) {
  if (!el?.getAttribute) return null;
  const now = el.getAttribute(name);
  if (name === "hidden") return was !== null && now === null ? el : null;
  if (name === "aria-hidden") return was === "true" && now !== "true" ? el : null;
  if (name === "open") return was === null && now !== null ? el : null;
  if (name === "style") return /display:\s*none|visibility:\s*hidden/.test(was ?? "") ? el : null;
  const controls = el.getAttribute("aria-controls")?.trim().split(/\s+/)[0];
  return name === "aria-expanded" && now === "true" && controls ? byId(el, controls) : null;
}

// A style attribute counts once per element in this many ms: a menu shown by style.display is a
// change, a spinner or carousel that writes style every frame reads as one, not hundreds.
const STYLE_EVERY = 200;

/** Whether attribute record `r` wrote a value other than the one it had. */
function rewrote(r) {
  const el = r.target;
  if (!el?.getAttribute) return true;
  // Writing an attribute's own value again changes nothing: some pages rewrite a class every frame.
  const value = el.getAttributeNS && r.attributeNamespace ? el.getAttributeNS(r.attributeNamespace, r.attributeName) : el.getAttribute(r.attributeName);
  return r.oldValue !== value;
}

/** Whether a style write on `el` counts; `styled` keeps each element's last style write. */
function styleCounts(el, styled, now) {
  const last = styled.get(el);
  styled.set(el, now);
  return last === undefined || now - last > STYLE_EVERY;
}

/** What changes on the page from now, an action's, until `changes` reads it. */
async function watch() {
  state.watch?.stop();
  const canvases = await pictures();
  // A Set: a ticking counter or typing changes one node over and over.
  const seen = { added: 0, removed: 0, texts: 0, attributes: 0, at: Date.now(), nodes: new Set() };
  const keep = (node) => node && seen.nodes.size < KEPT && seen.nodes.add(node);
  const styled = new WeakMap();
  const count = (records) => {
    const now = Date.now();
    for (const r of records) {
      if (r.type === "attributes") {
        if (!rewrote(r)) continue;
        // Uncounted, a style write still keeps the page busy: the dialog a JS exit animation
        // removes 300 ms on is in the reply.
        seen.at = now;
        if (r.attributeName === "style" && r.target?.getAttribute && !styleCounts(r.target, styled, now)) continue;
        seen.attributes++;
        keep(unhidden(r));
      } else if (r.type === "characterData") {
        seen.texts++;
        keep(r.target);
      } else {
        for (const n of r.addedNodes) {
          if (n.nodeType === 1) seen.added++;
          else if (n.nodeType === 3) seen.texts++;
          keep(n);
        }
        for (const n of r.removedNodes) if (n.nodeType === 1) seen.removed++;
      }
      seen.at = now;
    }
  };
  const observer = new MutationObserver(count);
  // A popover shows with no attribute changing: its toggle event, which doesn't bubble, says so.
  const toggled = (e) => keep(e.target);
  const docs = documents();
  // A document's observer sees nothing inside its shadow trees: each gets observed too.
  for (const root of [...docs, ...docs.flatMap(shadowRoots)]) {
    observer.observe(root, { subtree: true, childList: true, characterData: true, attributes: true, attributeOldValue: true });
  }
  for (const doc of docs) doc.addEventListener("toggle", toggled, true);
  const stop = () => {
    observer.disconnect();
    for (const doc of docs) doc.removeEventListener("toggle", toggled, true);
  };
  state.watch = { observer, stop, seen, count, dialogs: dialogs(), canvases };
  return {};
}

/**
 * What changed since `watch`, once the page has been still for `quiet` ms (since this call, if
 * `fresh`) or `most` have gone (a spinner never stops); the watch ends. None on another
 * document: the watch went with the old.
 */
async function changes({ quiet = 100, most = 500, fresh = false }) {
  const w = state.watch;
  if (!w) return { gone: true, state: pageState() };
  const until = Date.now() + most;
  // `fresh`: a request's answer just came, and what it draws comes after this call.
  const from = fresh ? Date.now() : 0;
  while (Date.now() < until && Date.now() - Math.max(w.seen.at, from) < quiet) await new Promise((r) => setTimeout(r, 25));
  w.count(w.observer.takeRecords());
  w.stop();
  state.watch = null;
  const { added, removed, texts, attributes } = w.seen;
  // A repaint is in the state too, so the loop nudge sees a canvas game move; an animation that
  // runs by itself is not, or no repeated action would ever be nudged.
  const canvas = repainted(w.canvases);
  return { added, removed, texts, attributes, canvas, dialogs: dialogs() - w.dialogs, revealed: revealed([...w.seen.nodes]), state: pageState() + (typeof canvas === "number" ? `|canvas:${canvas}` : "") };
}
