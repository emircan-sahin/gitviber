// The page read: the tree with its refs, find, get, what a wait asks, and the screenshot's view.

/** Lines a snapshot gives at most: past them, -s, -d or -i narrow it. */
const LINES = 1500;

const INTERACTIVE = new Set(["link", "button", "textbox", "searchbox", "checkbox", "radio", "combobox", "slider", "spinbutton", "switch", "tab", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "treeitem", "clickable"]);

// Named by their text: what's inside says nothing more.
const LEAF = new Set(["link", "button", "textbox", "searchbox", "checkbox", "radio", "combobox", "slider", "spinbutton", "switch", "tab", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "treeitem", "img", "progressbar", "meter", "iframe"]);

// Named by their text too, but what acts inside them (a title's link) still gets a ref.
const TITLES = new Set(["heading"]);

// With no name or state, around one line at most, these only cost a line and its indent.
const BARE = new Set(["listitem", "row", "cell", "gridcell", "group"]);

// What a snapshot cut short names, with a ref, as the place to read on with -s.
const REGIONS = new Set(["main", "navigation", "banner", "contentinfo", "complementary", "region", "search", "form", "dialog", "alertdialog", "article", "list", "table", "grid", "tabpanel", "menu", "listbox", "tree"]);

/** Regions a line of what a snapshot left out names at most. */
const NAMED = 3;

/** Characters a text line holds: runs of text next to each other join up to it. */
const TEXT = 200;

const TAGS = { button: "button", select: "combobox", textarea: "textbox", nav: "navigation", main: "main", header: "banner", footer: "contentinfo", aside: "complementary", form: "form", dialog: "dialog", ul: "list", ol: "list", li: "listitem", table: "table", tr: "row", th: "columnheader", td: "cell", summary: "button", progress: "progressbar", meter: "meter", option: "option", fieldset: "group", details: "group", article: "article", iframe: "iframe" };

const INPUTS = { checkbox: "checkbox", radio: "radio", range: "slider", number: "spinbutton", search: "searchbox", button: "button", submit: "button", reset: "button", image: "button", file: "button", color: "button", hidden: null };

const SKIP = new Set(["script", "style", "noscript", "template", "head", "svg", "canvas"]);

// What a clickable div may hold that an agent acts on by itself: then it's no leaf.
const ACTIONABLE = "a[href], button, input, select, textarea, [role=button], [role=link], [role=checkbox], [role=tab]";

function roleOf(el) {
  const explicit = el.getAttribute("role")?.trim().split(/\s+/)[0];
  if (explicit) return explicit === "none" || explicit === "presentation" ? null : explicit;
  const tag = el.localName;
  if (tag === "a") return el.hasAttribute("href") ? "link" : null;
  if (tag === "input") {
    const type = (el.getAttribute("type") || "text").toLowerCase();
    return type in INPUTS ? INPUTS[type] : "textbox";
  }
  if (tag === "img") return el.getAttribute("alt") === "" ? null : "img";
  if (/^h[1-6]$/.test(tag)) return "heading";
  const editable = el.getAttribute("contenteditable");
  if (editable === "" || editable === "true" || editable === "plaintext-only") return "textbox";
  return TAGS[tag] ?? null;
}

/** Its accessible name, near enough; `byText` for the roles a text names (a button's). */
function nameOf(el, byText) {
  const label = flat(el.getAttribute("aria-label"));
  if (label) return label;
  const by = el.getAttribute("aria-labelledby");
  const labelled = by && flat(by.split(/\s+/).map((id) => byId(el, id)?.textContent ?? "").join(" "));
  if (labelled) return labelled;
  const tag = el.localName;
  if (tag === "input" || tag === "textarea" || tag === "select") {
    const labels = flat([...(el.labels ?? [])].map((l) => l.textContent).join(" "));
    if (labels) return labels;
    if (tag === "input" && ["button", "submit", "reset"].includes(el.getAttribute("type"))) return flat(el.value);
    return flat(el.getAttribute("placeholder") || el.getAttribute("title"));
  }
  if (tag === "img") return flat(el.getAttribute("alt") || el.getAttribute("title"));
  const title = flat(el.getAttribute("title"));
  if (!byText) return title;
  if (isSensitiveInput(el)) return title;
  return flat(el.textContent) || title || flat(el.querySelector?.("img[alt]")?.getAttribute("alt"));
}

const SENSITIVE_ATTRS = ["data-sensitive", "data-private", "data-mask", "data-secret"];

const SENSITIVE_AUTOCOMPLETE = new Set([
  "current-password",
  "new-password",
  "one-time-code",
  "cc-number",
  "cc-csc",
  "cc-exp",
  "cc-exp-month",
  "cc-exp-year",
]);

const NON_VALUE_INPUT_TYPES = new Set(["button", "submit", "reset", "image", "checkbox", "radio", "file", "color"]);

const NON_SECRET_SUFFIX = new Set([
  "hint",
  "label",
  "name",
  "title",
  "description",
  "desc",
  "note",
  "notes",
  "help",
  "error",
  "message",
  "msg",
  "count",
  "length",
  "policy",
  "rule",
  "rules",
  "strength",
  "status",
  "type",
  "mode",
  "method",
  "channel",
  "question",
  "prompt",
  "email",
  "user",
  "username",
  "url",
  "uri",
  "host",
  "location",
  "color",
  "icon",
  "search",
  "filter",
  "query",
]);

const SENSITIVE_SINGLE = new Set([
  "password",
  "passwd",
  "passcode",
  "passphrase",
  "pin",
  "otp",
  "totp",
  "2fa",
  "cvv",
  "cvc",
  "apikey",
  "passkey",
  "secretkey",
  "privatekey",
  "accesstoken",
  "refreshtoken",
  "clientsecret",
  "authtoken",
  "bearertoken",
  "cardnumber",
  "ccnumber",
  "mfacode",
]);

const SENSITIVE_PAIRS = new Set([
  "pass_code",
  "pass_phrase",
  "mfa_code",
  "mfa_token",
  "mfa_secret",
  "2fa_code",
  "two_factor",
  "verification_code",
  "security_code",
  "recovery_code",
  "backup_code",
  "card_number",
  "card_num",
  "card_csc",
  "cc_number",
  "cc_num",
  "cc_csc",
  "cc_exp",
  "cc_expiry",
  "card_exp",
  "card_expiry",
  "credit_card",
  "api_key",
  "api_secret",
  "api_token",
  "secret_key",
  "secret_token",
  "private_key",
  "signing_key",
  "encryption_key",
  "master_key",
  "access_key",
  "access_token",
  "refresh_token",
  "id_token",
  "client_secret",
  "app_secret",
  "webhook_secret",
  "shared_secret",
  "auth_token",
  "bearer_token",
  "session_token",
  "session_id",
  "csrf_token",
  "xsrf_token",
  "oauth_token",
]);

/** Explicit opt-out attributes (`data-sensitive`, `data-private`, `data-mask`, `data-secret`) unless "false". */
function hasSensitiveAttr(el) {
  if (!el?.getAttribute) return false;
  for (const attr of SENSITIVE_ATTRS) {
    const v = el.getAttribute(attr);
    if (v !== null && v.trim().toLowerCase() !== "false") return true;
  }
  return false;
}

/** Split an identifier into lowercase word tokens across camelCase, PascalCase, snake_case, kebab-case and punctuation. */
function fieldTokens(raw) {
  if (!raw) return [];
  return String(raw)
    .replace(/([a-z])([A-Z])/g, "$1 $2")
    .replace(/([A-Z]+)([A-Z][a-z])/g, "$1 $2")
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
}

const normToken = (t) => (/^2fa\d*$/.test(t) ? "2fa" : /^[a-z]{2,}\d+$/.test(t) ? t.replace(/\d+$/, "") : t);

/** Whether a field's `name` or `id` strongly identifies a credential, OTP/2FA, payment or secret value. */
function isSensitiveFieldName(raw) {
  const rawTokens = fieldTokens(raw);
  if (!rawTokens.length) return false;
  const tokens = rawTokens.map(normToken);
  const lastWord = [...tokens].reverse().find((t) => !/^\d+$/.test(t));
  if (lastWord && NON_SECRET_SUFFIX.has(lastWord)) return false;
  if (tokens.some((t) => SENSITIVE_SINGLE.has(t))) return true;
  for (let i = 0; i + 1 < tokens.length; i++) {
    if (SENSITIVE_PAIRS.has(`${tokens[i]}_${tokens[i + 1]}`)) return true;
  }
  return false;
}

/** Whether `el` holds a sensitive value (password, OTP/2FA, payment card, API key/token, or explicitly marked). */
function isSensitiveInput(el) {
  if (!el?.getAttribute) return false;
  if (hasSensitiveAttr(el)) return true;
  const tag = el.localName;
  if (tag === "input") {
    const attrType = (el.getAttribute("type") ?? "").toLowerCase();
    const type = typeOf(el);
    if (type === "password" || attrType === "password") return true;
    if (NON_VALUE_INPUT_TYPES.has(type)) return false;
  } else {
    const ce = el.getAttribute("contenteditable");
    const isEditable = el.isContentEditable === true || ce === "" || ce === "true" || ce === "plaintext-only";
    if (tag !== "textarea" && !isEditable && roleOf(el) !== "textbox") return false;
  }
  const ac = (el.getAttribute("autocomplete") ?? "").trim().toLowerCase();
  if (ac && ac.split(/\s+/).some((t) => SENSITIVE_AUTOCOMPLETE.has(t))) return true;
  return isSensitiveFieldName(el.getAttribute("name")) || isSensitiveFieldName(el.getAttribute("id") || el.id);
}

const masked = (el, value) => (isSensitiveInput(el) && value ? "•".repeat(Math.min(value.length, 8)) : value);

/** Whether a label's text is the name of a control that shows: its line says it already. */
function names(label) {
  const control = label.control;
  return !!control && shows(control) && !control.closest?.("[hidden], [aria-hidden=true]") && nameOf(control, false).includes(flat(label.textContent));
}

function valueOf(el) {
  if (el.localName === "select") return flat(el.options?.[el.selectedIndex]?.textContent);
  const raw = "value" in el && typeof el.value === "string" ? el.value : flat(el.textContent);
  return masked(el, raw);
}

/** One line of the tree: role, name, ref, and what an agent needs to know of its state; with `urls` a link's href. */
function line(el, role, name, ref, urls) {
  let out = `- ${role}${name ? ` ${quote(cut(name))}` : ""}`;
  if (role === "heading") {
    const level = el.getAttribute("aria-level");
    out += ` [level=${/^\d{1,2}$/.test(level ?? "") ? level : /^h[1-6]$/.test(el.localName) ? el.localName[1] : "?"}]`;
  }
  if (ref) out += ` [ref=${ref}]`;
  if (el.checked === true || el.getAttribute("aria-checked") === "true") out += " [checked]";
  if (el.disabled === true || el.getAttribute("aria-disabled") === "true") out += " [disabled]";
  const expanded = el.getAttribute("aria-expanded");
  if (expanded) out += expanded === "true" ? " [expanded]" : " [collapsed]";
  if (el.getAttribute("aria-selected") === "true") out += " [selected]";
  if (role === "textbox" || role === "searchbox" || role === "combobox" || role === "spinbutton" || role === "slider") {
    const value = valueOf(el);
    if (value) out += ` value=${quote(cut(value))}`;
  }
  if (el.localName === "select") out += options(el);
  if (urls && role === "link") out += ` -> ${cut(flat(el.getAttribute("href")), 120)}`;
  return out;
}

/** Options a native select's line names, and characters of each. */
const OPTIONS = 5;
const OPTION = 40;

/** A native select's options, the first OPTIONS, the chosen marked: what `select` takes, without a click to open it. */
function options(el) {
  const all = [...(el.options ?? [])];
  if (!all.length) return "";
  const named = all.slice(0, OPTIONS).map((o) => `${quote(cut(flat(o.label || o.textContent), OPTION))}${o.selected ? " [selected]" : ""}`);
  return ` options: ${named.join(", ")}${all.length > OPTIONS ? `, … ${all.length - OPTIONS} more` : ""}`;
}

/** Parts a hint has at most, and characters of each. */
const HINTS = 4;
const HINT = 48;

// An id the page made up (`:r5:`, `btn-83412`) is no better than none.
const MADE_UP = /\d{3,}|^:/;

// Icon class words that say how it's drawn, not what it is.
const ICON_STYLE = /^(?:solid|regular|light|thin|duotone|brands?|sharp|outlined?|filled|round(?:ed)?|fw|lg|sm|xs|xl|\d*x|\d+|spin|pulse|icons?)$/;

/** What an icon in or on `el` is called, from its class, data-icon or <use> reference. */
function iconOf(el) {
  const marks = [el, ...(el.querySelectorAll?.("svg, i, span[class*=icon], [data-icon], use") ?? [])].slice(0, 8);
  for (const m of marks) {
    const named = m.getAttribute?.("data-icon");
    if (named) return named;
    const use = m.localName === "use" && (m.getAttribute("href") || m.getAttribute("xlink:href"));
    if (use) return use.split("#").pop().replace(/^icon[-_]/, "");
    const classes = typeof m.className === "string" ? m.className : (m.getAttribute?.("class") ?? "");
    for (const word of classes.split(/\s+/)) {
      const kind = /^(?:fa[srlbdt]?|bi|mdi|ti|ri|lucide|icon|ico|glyphicon|gg|la|ion|feather)[-_](.+)$/i.exec(word)?.[1] ?? /^(.+)[-_]icon$/i.exec(word)?.[1];
      if (kind && !ICON_STYLE.test(kind)) return kind;
    }
  }
  return "";
}

/** The file name of the picture in or on `el`, without its extension. */
function pictureOf(el) {
  const img = el.localName === "img" || el.localName === "input" ? el : el.querySelector?.("img");
  const src = img?.getAttribute("src") ?? "";
  if (!src || src.startsWith("data:")) return "";
  return src.split(/[?#]/)[0].split("/").pop().split(".")[0];
}

/** The text of the row or card `el` is in, past its own name, its lines joined by " · ". */
function placeOf(el, name) {
  for (let [p, i] = [el.parentElement, 0]; p && i < 6 && p !== docOf(el).body; [p, i] = [p.parentElement, i + 1]) {
    // A big box's text says nothing of this one, and costs a layout of it all.
    if (p.getElementsByTagName("*").length > 200) break;
    const parts = String(p.innerText ?? p.textContent ?? "").split(/\n+/).map(flat).filter((t) => t && t !== name);
    if (parts.length) return parts.join(" · ");
  }
  return "";
}

/**
 * Hints on the lines of controls with no name, or a name another line's control of their role
 * has: an icon button reads `- button [ref=e7] (icon: trash, in: "Order #42 · Paid")`. Keyed
 * parts in parentheses, only where needed: a unique name costs nothing. While `chars` hold.
 */
function hint(lines, acting, chars) {
  const key = ([, role, name]) => `${role}\u0000${name}`;
  const seen = new Map();
  for (const a of acting) seen.set(key(a), (seen.get(key(a)) ?? 0) + 1);
  const at = new Map();
  // A line's own ref comes right after its role and quoted name: a `[ref=e3]` in page text, a
  // value or an option never is there, as quote() escapes the quote that would end it.
  lines.forEach((l, i) => {
    const ref = /^\s*- [\w-]+(?: "(?:[^"\\]|\\.)*")? \[ref=(e\d+)\]/.exec(l)?.[1];
    if (ref) at.set(ref, i);
  });
  let size = lines.reduce((n, l) => n + l.length + 1, 0);
  for (const a of acting) {
    const [el, , name, ref] = a;
    if (name && seen.get(key(a)) === 1) continue;
    const i = at.get(ref);
    if (i === undefined) continue;
    const parts = [];
    const icon = iconOf(el);
    if (icon) parts.push(`icon: ${cut(icon, HINT)}`);
    const picture = pictureOf(el);
    if (picture && !MADE_UP.test(picture)) parts.push(`img: ${cut(picture, HINT)}`);
    const id = [["testid", el.getAttribute("data-testid") ?? el.getAttribute("data-test") ?? el.getAttribute("data-qa") ?? el.getAttribute("data-cy")], ["name", el.getAttribute("name")], ["id", el.id || el.getAttribute("id")]].find(([, v]) => v && !MADE_UP.test(v));
    if (id) parts.push(`${id[0]}: ${cut(flat(id[1]), HINT)}`);
    const place = placeOf(el, name);
    if (place) parts.push(`in: ${quote(cut(place, HINT))}`);
    if (!parts.length) continue;
    const more = ` (${parts.slice(0, HINTS).join(", ")})`;
    if (size + more.length > chars) break;
    lines[i] += more;
    size += more.length;
  }
}

/**
 * The page under `scope` (a ref or CSS; the body if none), or under each of `roots` in turn, as
 * lines of the tree: each element with a role, refs on what acts (and regions too, with `anchors`),
 * `depth` levels at most. Past `most` lines or `chars` characters
 * nothing more is looked at but counted, by the region it's in (`lost`): a huge page costs little
 * more than a big one. With `viewport`, an element over a screen above or below the viewport is
 * counted too (`off`, by region), not walked, unless something in it shows on screen.
 */
function walk({ interactive = false, scope = null, roots = null, depth = null, boxes = false, urls = false, viewport = false, anchors = false, most = LINES, chars = CHARS - TAIL, end = false, hints = true }) {
  roots ??= scope ? section(resolve(scope)) : [document.body ?? document.documentElement];
  let root;
  let lines = [];
  let [full, size] = [false, 0];
  // With `end`, the part past END of the budget is walked last, from the end back: a dialog's
  // Done or Submit is usually its last control. What's past the head waits in `skipped`.
  const budget = { most, chars };
  if (end) [most, chars] = [Math.floor(most * (1 - END)), Math.floor(chars * (1 - END))];
  const skipped = [];
  let tailing = false;
  // Each interactive line with a ref, [el, role, name, ref]: those a hint tells apart.
  const acting = [];
  const lost = new Map();
  // The regions the walk is in, innermost last: what a cut names to read on in.
  const open = [];
  const screen = viewport ? window.innerHeight || 0 : 0;
  const off = { above: 0, below: 0, top: 0, bottom: 0, in: { above: new Map(), below: new Map() } };
  // A box with something on screen in it is never cut, wherever it is: a fixed banner in a
  // footer, floats in a box of no height, an inner scroll pane.
  const kept = screen ? onScreen() : new Set();
  // Where the document being walked is in the top one's viewport: a frame's is lower down.
  let dy = 0;
  // The last line, while it's text: the next text at its level, in the same block, joins it.
  let run = null;
  const emit = (level, text) => {
    const at = `${"  ".repeat(interactive ? 0 : level)}${text}`;
    run = null;
    if (lines.length < most && size + at.length < chars) {
      lines.push(at);
      size += at.length + 1;
    } else full = true;
  };
  const say = (level, text, block) => {
    const joined = run?.level === level && run.block === block ? `${run.text} ${text}` : "";
    const at = joined && joined.length <= TEXT ? `${"  ".repeat(level)}- text ${quote(joined)}` : "";
    const grown = at.length - lines.at(-1)?.length;
    if (at && size + grown < chars) {
      size += grown;
      lines[lines.length - 1] = at;
      run.text = joined;
      return;
    }
    emit(level, `- text ${quote(cut(text, TEXT))}`);
    if (!full) run = { level, text, block };
  };
  // An element and all its own, counted by the engine rather than walked a node at a time.
  const count = (node) => (node.nodeType === 1 ? node.getElementsByTagName("*").length + 1 : 0);
  const add = (map, region, n) => map.set(region, (map.get(region) ?? 0) + n);
  const regionOf = (el) => (REGIONS.has(roleOf(el)) && el.getClientRects().length ? el : (open.at(-1) ?? null));
  // Over a screen above or below the viewport: counted, not walked.
  const away = (el) => {
    if (!screen || el === root || kept.has(el)) return false;
    const r = el.getBoundingClientRect();
    const y = r.y + dy;
    // A box with no size (a wrapper of fixed or floated content) doesn't say where its content is.
    if (!(r.width > 0 && r.height > 0) || (y <= 2 * screen && y + r.height >= -screen)) return false;
    const side = y > 0 ? "below" : "above";
    const n = count(el);
    off[side] += n;
    add(off.in[side], regionOf(el), n);
    if (y > 0) off.bottom = Math.max(off.bottom, y + r.height);
    else off.top = Math.min(off.top, y);
    return true;
  };
  // A same-origin frame's page goes on in the tree; another origin's can't be read from here.
  const frame = (el, level, muted) => {
    const name = nameOf(el, false);
    const inner = frameDoc(el);
    if (!inner) {
      let origin = "of unknown origin";
      try {
        origin = new URL(el.getAttribute("src") || "about:blank", docOf(el).baseURI).origin;
      } catch {}
      return emit(level, `- iframe${name ? ` ${quote(cut(name))}` : ""} (cross-origin frame ${origin}: not readable from the page)`);
    }
    if (!interactive) emit(level, line(el, "iframe", name, null, urls));
    const body = inner.body ?? inner.documentElement;
    const was = dy;
    dy = above(el, { x: 0, y: dy }).y;
    if (body) visit(body, interactive ? level : level + 1, false, muted, body);
    dy = was;
  };
  // `muted`: under a title, whose text its name says already. `block`: the box its text is in.
  const later = (node, level, pointer, muted, block) => skipped.push({ node, level, pointer, muted, block, dy, region: node.nodeType === 1 ? regionOf(node) : (open.at(-1) ?? null), n: count(node) });
  // A skipped element too big for what's left, as its children: the end of it may still fit.
  const opened = (c) => {
    const el = c.node;
    if (el.nodeType !== 1 || el.localName === "iframe") return null;
    const style = styleOf(el);
    const role = roleOf(el) ?? ((style.cursor === "pointer" && !c.pointer) || el.hasAttribute("onclick") ? "clickable" : null);
    if (LEAF.has(role) || (role === "clickable" && !el.querySelector(ACTIONABLE))) return null;
    const level = c.level + (role && (!interactive || INTERACTIVE.has(role)) ? 1 : 0);
    const muted = c.muted || TITLES.has(role) || (!interactive && el.localName === "label" && names(el));
    const region = REGIONS.has(role) && el.getClientRects().length ? el : c.region;
    const pointer = c.pointer || style.cursor === "pointer";
    const block = style.display === "inline" || style.display === "contents" ? c.block : el;
    const children = el.shadowRoot ? [...el.shadowRoot.childNodes, ...el.childNodes] : [...el.childNodes];
    return children.map((node) => ({ node, level, pointer, muted, block, dy: c.dy, region: node.nodeType === 1 && REGIONS.has(roleOf(node)) && node.getClientRects().length ? node : region, n: count(node) }));
  };
  const visit = (node, level, pointer, muted, block) => {
    if (full) {
      if (tailing) return;
      if (end) {
        if (node.nodeType === 3 || (node.nodeType === 1 && !away(node))) later(node, level, pointer, muted, block);
        return;
      }
      const n = count(node);
      if (n && !away(node)) add(lost, regionOf(node), n);
      return;
    }
    if (depth !== null && level > depth) return;
    if (node.nodeType === 3) {
      const text = interactive || muted ? "" : flat(node.nodeValue);
      if (text) say(level, text, block);
      if (full && end && !tailing) later(node, level, pointer, muted, block);
      return;
    }
    if (node.nodeType !== 1 || SKIP.has(node.localName)) return;
    const el = node;
    if (el.hidden || el.getAttribute("aria-hidden") === "true") return;
    // Before its style: a long list's rows off screen cost a box each, not a style too.
    if (away(el)) return;
    const style = styleOf(el);
    if (style.display === "none" || style.visibility === "hidden" || style.visibility === "collapse") return;
    if (el.localName === "iframe") return frame(el, level, muted);
    // A div that takes clicks (React's onClick) shows only as a pointer where its parent has none.
    const role = roleOf(el) ?? ((style.cursor === "pointer" && !pointer) || el.hasAttribute("onclick") ? "clickable" : null);
    let next = level;
    let [plain, shown] = [false, false];
    const start = lines.length;
    const leaf = LEAF.has(role) || (role === "clickable" && !el.querySelector(ACTIONABLE));
    if (role) {
      const acts = INTERACTIVE.has(role);
      const name = nameOf(el, leaf || TITLES.has(role));
      if (!interactive || acts) {
        // None for a line past the most, which no one reads.
        const ref = (acts || (anchors && (REGIONS.has(role) || TITLES.has(role)))) && lines.length < most ? refOf(el) : null;
        let text = line(el, role, name, ref, urls);
        if (boxes && ref) text += ` [box=${boxOf(el).join(",")}]`;
        emit(level, text);
        // The line that didn't fit goes with what's past it, the element whole.
        if (full && end && !tailing) return later(el, level, pointer, muted, block);
        if (acts && ref && !full) acting.push([el, role, name, ref]);
        next = level + 1;
        plain = text === `- ${role}`;
        shown = !full;
      }
      if (leaf) return;
    } else if (hasSensitiveAttr(el) && !el.querySelector?.(ACTIONABLE)) {
      if (!interactive && !muted) {
        const text = flat(el.textContent);
        if (text) say(level, masked(el, text), block);
      }
      return;
    }
    const said = muted || TITLES.has(role) || (!interactive && el.localName === "label" && names(el));
    const region = REGIONS.has(role) && el !== root;
    if (region) open.push(el);
    const inline = style.display === "inline" || style.display === "contents";
    const was = [off.above, off.below];
    const children = el.shadowRoot ? [...el.shadowRoot.childNodes, ...el.childNodes] : [...el.childNodes];
    for (const child of children) visit(child, next, pointer || style.cursor === "pointer", said, inline ? block : el);
    if (region) open.pop();
    if (!shown || full) return;
    const under = lines.length - start - 1;
    const gone = off.above + off.below - was[0] - was[1];
    if (!under && gone) {
      // All it holds is off screen: a bare `- list` would read as an empty one.
      const mark = ` (${gone} ${off.below > was[1] ? "below" : "above"})`;
      if (size + mark.length < chars) [lines[start], size] = [lines[start] + mark, size + mark.length];
    } else if (plain && ((!under && depth === null) || (under === 1 && BARE.has(role)))) {
      // Nothing under it says nothing (with -d there may be more past the depth); a bare one's
      // one line takes its place.
      size -= lines[start].length + 1 + 2 * under;
      lines.splice(start, 1);
      if (under) lines[start] = lines[start].slice(2);
      run = null;
    }
  };
  for (root of roots) visit(root, 0, false, false, root);
  const head = lines;
  const tail = [];
  if (skipped.length) {
    // From the last skipped node back, each whole while the rest of the budget holds it; one
    // that doesn't fit is opened up, its own line left out.
    tailing = true;
    let [leftMost, leftChars] = [budget.most - head.length, budget.chars - size];
    let stop = false;
    while (skipped.length) {
      const c = skipped.pop();
      if (stop) {
        if (c.n) add(lost, c.region, c.n);
        continue;
      }
      [lines, size, full, run, most, chars, dy] = [[], 0, false, null, leftMost, leftChars, c.dy];
      const mark = acting.length;
      const was = { ...off, in: { above: new Map(off.in.above), below: new Map(off.in.below) } };
      open.splice(0, open.length, ...(c.region ? [c.region] : []));
      visit(c.node, c.level, c.pointer, c.muted, c.block);
      if (!full) {
        tail.unshift(...lines);
        [leftMost, leftChars] = [leftMost - lines.length, leftChars - size];
        continue;
      }
      acting.length = mark;
      Object.assign(off, was);
      const kids = opened(c);
      if (kids) {
        add(lost, c.region, 1);
        skipped.push(...kids);
      } else {
        if (c.n) add(lost, c.region, c.n);
        stop = true;
      }
    }
    tailing = false;
    full = lost.size > 0;
  }
  if (full && !lost.size) lost.set(null, 1);
  lines = [...head, ...tail];
  if (hints) hint(lines, acting, budget.chars);
  // `cutAt`: where what was left out goes, between the head and the end.
  return { lines, cutAt: head.length, lost: [...lost], off };
}

/** Of the walk's END, the part of its budget kept for the end of what it walked. */
const END = 0.2;

const PORTALS = '[role="menu"], [role="listbox"], [role="dialog"], [role="alertdialog"], dialog[open]';

/** What shows at a grid of points over the viewport, in same-origin frames too, and all that holds it,
 *  plus any visible open portal/popover overlay whose small box might fall between grid sample points. */
function onScreen() {
  const kept = new Set();
  const [w, h] = [window.innerWidth || 0, window.innerHeight || 0];
  const keepAncestors = (el) => {
    for (let n = el; n && !kept.has(n); n = n.parentElement ?? n.parentNode?.host ?? null) kept.add(n);
  };
  const inViewport = (el) => {
    const r = rectOf(el);
    if (!(r.width > 0 && r.height > 0)) return false;
    const at = onTop(el, r);
    return at.y + r.height > 0 && at.y < h && (!w || (at.x + r.width > 0 && at.x < w));
  };
  const keepPortals = (root) => {
    for (const selector of [PORTALS, ":popover-open"]) {
      let found;
      try {
        found = root.querySelectorAll?.(selector) ?? [];
      } catch {
        continue;
      }
      for (const el of found) {
        if (!el.hidden && el.getAttribute?.("aria-hidden") !== "true" && shows(el) && inViewport(el)) keepAncestors(el);
      }
    }
  };
  const sample = (doc, x, y) => {
    for (const hit of doc.elementsFromPoint?.(x, y) ?? []) {
      keepAncestors(hit);
      const inner = hit.localName === "iframe" && frameDoc(hit);
      if (!inner) continue;
      const at = above(hit, { x: 0, y: 0 });
      sample(inner, x - at.x, y - at.y);
    }
  };
  for (let i = 0.5; i < 4; i++) for (let j = 0.5; j < 4; j++) sample(document, (i * w) / 4, (j * h) / 4);
  for (const doc of documents()) {
    keepPortals(doc);
    for (const root of shadowRoots(doc)) keepPortals(root);
  }
  return kept;
}

/** Lines and characters a snapshot gives at most (an agent's tool cuts its output near 30 000), and one written to a file. */
const CHARS = 25000;

/**
 * Of those, what the lines after the tree may take: what's above, cut and below, each naming
 * three regions of ~100 characters at most.
 */
const TAIL = 1500;

const FILE_LINES = 20000;

const FILE_CHARS = 2000000;

/**
 * The tree an agent reads: the viewport and a screen around it, unless `all`, a scope or a file
 * asks for the whole. A file keeps the hrefs: it's searched, not read whole into a context.
 */
function snapshot({ file = false, all = false, ...ask }) {
  const whole = file || all || !!ask.scope;
  const { lines, cutAt, lost, off } = walk(file ? { ...ask, urls: true, most: FILE_LINES, chars: FILE_CHARS, end: true } : { ...ask, viewport: !whole, end: true });
  const many = (n, what) => `${n} ${what}${n === 1 ? "" : "s"}`;
  const screens = (px) => `≈${many(Math.max(1, Math.round(px / window.innerHeight)), "screen")}`;
  // Each side's regions with a ref, to read on in with -s or scroll <ref>.
  const where = (side) => regions([...off.in[side]]).map((part, i) => `${i ? ", " : ": "}${part}`).join("");
  if (lost.length) lines.splice(cutAt, 0, cutShort(lost));
  if (off.above) lines.unshift(`- … ${many(off.above, "element")} above (${screens(-off.top)})${where("above")}; scroll up, -s <ref>, find, or --all`);
  else if (off.below) lines.unshift("[top of page]");
  if (off.below) lines.push(`- … ${many(off.below, "element")} below (${screens(off.bottom - window.innerHeight)})${where("below")}; scroll down, -s <ref>, find, or --all`);
  else if (off.above) lines.push("[end of page]");
  lines.push(...warnings(ask));
  prune();
  return { out: lines.length ? lines.join("\n") : "(nothing on the page)", removed: state.gone.splice(0) };
}

/** Elements a page wider than its viewport names at most. */
const WIDE = 3;

/** Where a phone lays out a page with no viewport meta, then zooms out to show it whole. */
const PHONE_LAYOUT = 980;

/**
 * The ⚠ lines of a page laid out wrong for its screen: wider than its viewport (a sideways
 * scroll), naming what passes the viewport's right edge where its parent doesn't (the cause,
 * not the ancestors it stretched); and on a `phone` (or tablet), a viewport meta a real one
 * lays the page out wider by.
 */
function warnings({ phone = false }) {
  const out = [];
  // An empty tab (about:blank, or no address yet) has no layout of its own to warn about.
  if (!document.URL || document.URL.startsWith("about:")) return out;
  const root = document.documentElement;
  // Not innerWidth: a classic scrollbar takes its width out of what the page has.
  const vw = root?.clientWidth || window.innerWidth;
  const wide = Math.max(root?.scrollWidth ?? 0, document.body?.scrollWidth ?? 0);
  const clips = (el) => !!el && /hidden|clip/.test(styleOf(el).overflowX ?? "");
  if (vw > 0 && wide > vw + 1 && !clips(root) && !clips(document.body)) {
    const found = pastEdge(vw + 1);
    const named = found.slice(0, WIDE).map(({ el, x, w }) => {
      const ref = INTERACTIVE.has(roleOf(el)) || REGIONS.has(roleOf(el)) ? ` [ref=${refOf(el)}]` : "";
      return `${tagOf(el)} ${Math.round(w)} px wide${Math.round(x) ? ` at x=${Math.round(x)}` : ""}${ref}`;
    });
    if (found.length > WIDE) named.push(`${found.length - WIDE} more`);
    out.push(`- ⚠ the page is ${wide} px wide in a ${vw} px viewport${named.length ? `: past its right edge ${named.join(", ")}` : ""}`);
  }
  if (phone) {
    const laid = phoneLayout();
    if (laid) out.push(`- ⚠ no <meta name=viewport content="width=device-width">: a real phone lays this page out ${laid} px wide and zooms out`);
  }
  return out;
}

/**
 * Elements whose right edge passes `edge` while their parent's doesn't, furthest first. Not
 * what a box clips or scrolls inside it, nor what's fixed: neither widens the page.
 */
function pastEdge(edge) {
  const found = [];
  const scrolled = window.scrollX || 0;
  const visit = (el, parentRight) => {
    for (const kid of el.children ?? []) {
      const r = kid.getBoundingClientRect();
      const right = r.x + r.width + scrolled;
      // Its scrollWidth holds what overflows it: all of it inside, no computed style read below.
      if (r.width > 0 && r.x + scrolled + Math.max(r.width, kid.scrollWidth ?? 0) <= edge) continue;
      const s = styleOf(kid);
      if (s.display === "none" || s.position === "fixed") continue;
      const boxed = s.display !== "contents";
      if (boxed && r.width > 0 && right > edge && parentRight <= edge) found.push({ el: kid, x: r.x + scrolled, w: r.width, right });
      if (SKIP.has(kid.localName) || /hidden|clip|auto|scroll/.test(s.overflowX ?? "")) continue;
      visit(kid, boxed ? right : parentRight);
    }
  };
  if (document.documentElement) visit({ children: [document.documentElement] }, 0);
  return found.sort((a, b) => b.right - a.right);
}

/**
 * How wide a real phone lays the page out when that's not its own width: 980 px with no
 * viewport meta, or the width its meta sets. Nothing for width=device-width, or a scale of 1
 * with no width, which a phone takes as its own.
 */
function phoneLayout() {
  const metas = [...(document.querySelectorAll?.("meta") ?? [])].filter((m) => (m.getAttribute("name") ?? "").toLowerCase() === "viewport");
  const parts = Object.fromEntries(
    (metas.at(-1)?.getAttribute("content") ?? "")
      .toLowerCase()
      .split(/[,;]/)
      .map((p) => p.split("=").map((s) => s.trim())),
  );
  if (parts.width === "device-width") return null;
  if (!parts.width && Number(parts["initial-scale"]) === 1) return null;
  const set = Math.round(Number(parts.width));
  return set > 0 ? set : PHONE_LAYOUT;
}

/**
 * The ⚠ lines once the page is laid out at `width` (a device just chosen): waited for, a
 * couple of seconds at most, then a frame for its scripts to settle.
 */
async function layout({ width = null, ...ask }) {
  const until = Date.now() + 2000;
  while (width && Math.abs(window.innerWidth - width) > 1 && Date.now() < until) await new Promise((r) => setTimeout(r, 50));
  await new Promise((r) => setTimeout(r, 100));
  return { out: warnings(ask).join("\n") };
}

/** The regions of `counts` ([element, count]) with the most, biggest first, each with a ref; then the rest. */
function regions(counts) {
  const named = counts.filter(([el]) => el).sort((a, b) => b[1] - a[1]).slice(0, NAMED);
  const rest = counts.reduce((n, [, k]) => n + k, 0) - named.reduce((n, [, k]) => n + k, 0);
  const parts = named.map(([el, n]) => {
    const name = nameOf(el, false);
    return `${n} in ${roleOf(el)}${name ? ` ${quote(cut(name, 30))}` : ""} [ref=${refOf(el)}]`;
  });
  if (parts.length && rest) parts.push(`${rest} elsewhere`);
  return parts;
}

/** The line that says what a snapshot past its size left out, by the regions it's in. */
function cutShort(lost) {
  const parts = regions(lost);
  if (!parts.length) return `- … past the size limit, ${lost.reduce((n, [, k]) => n + k, 0)} elements not shown: narrow it with -s, -d, -i or find`;
  return `- … past the size limit, elements not shown: ${parts.join(", ")}: read one with -s <ref>, or narrow it with -d, -i or find`;
}

/** An element's box in the viewport, CSS px: x, y, width, height. */
function boxOf(el) {
  const r = rectOf(el);
  const at = onTop(el, { x: r.x, y: r.y });
  return [at.x, at.y, r.width, r.height].map(Math.round);
}

/** Matches a find shows at most, each with the line before and after it. */
const MATCHES = 30;

/**
 * What `-s` reads of `el`: all under it, or for a heading its section, from it to the next
 * heading of its level or higher (from its wrapper, when a header or a div holds it alone).
 */
function section(el) {
  const level = levelOf(el);
  if (!level) return [el];
  let start = el;
  while (!start.nextElementSibling && start.parentElement?.childElementCount === 1 && start.parentElement !== docOf(el).body) start = start.parentElement;
  const out = [start];
  for (let next = start.nextElementSibling; next; next = next.nextElementSibling) {
    const inner = [next, ...(next.querySelectorAll?.("h1, h2, h3, h4, h5, h6, [role=heading]") ?? [])];
    if (inner.some((h) => (levelOf(h) ?? 7) <= level)) break;
    out.push(next);
  }
  return out;
}

/** A heading's level, 1-6; nothing for what's no heading. */
function levelOf(el) {
  if (roleOf(el) !== "heading") return null;
  const aria = Number(el.getAttribute("aria-level"));
  return aria >= 1 ? aria : /^h[1-6]$/.test(el.localName) ? Number(el.localName[1]) : 2;
}

/** The tree's lines that have `pattern` (any case), or match it as /regex/flags. */
function find({ pattern }) {
  const re = /^\/(.+)\/([a-z]*)$/.exec(pattern);
  let test;
  if (re) {
    let r;
    try {
      r = new RegExp(re[1], re[2].replace("g", ""));
    } catch {
      throw new Error(`Not a regular expression: ${pattern}`);
    }
    test = (s) => r.test(s);
  } else {
    const low = pattern.toLowerCase();
    test = (s) => s.toLowerCase().includes(low);
  }
  // A heading, table or list it shows comes with a ref, for `snapshot -s` to read it whole.
  const { lines } = walk({ urls: true, anchors: true, most: FILE_LINES, chars: FILE_CHARS });
  const hits = lines.flatMap((l, i) => (test(l.trimStart()) ? [i] : []));
  if (!hits.length) throw new Error(`Nothing on the page matches ${pattern}`);
  const kept = [...new Set(hits.slice(0, MATCHES).flatMap((i) => [i - 1, i, i + 1]))].filter((i) => i >= 0 && i < lines.length);
  const out = [];
  kept.forEach((i, k) => {
    if (k && i > kept[k - 1] + 1) out.push("--");
    out.push(lines[i]);
  });
  if (hits.length > MATCHES) out.push(`… ${hits.length - MATCHES} more matches: narrow the pattern`);
  return { out: out.join("\n"), count: hits.length };
}

/** Characters `get` gives at most. */
const GET_TEXT = 4000;

const GET_HTML = 8000;

/** What `get styles` shows unless told. */
const STYLES = ["display", "visibility", "opacity", "position", "z-index", "pointer-events", "color", "background-color", "font-size"];

const capped = (s, n) => (s.length > n ? `${cut(s, n + 1)}\n… ${s.length - n} more characters: get a smaller element` : s);

/** One thing about an element: its text, HTML, value, an attribute, computed styles or box. */
function get({ what, target, names = [] }) {
  const el = resolve(target);
  switch (what) {
    case "text":
      return { out: capped(masked(el, el.innerText ?? el.textContent ?? ""), GET_TEXT) };
    case "html":
      return { out: capped(el.outerHTML ?? "", GET_HTML) };
    case "value": {
      if (el.localName === "select") return { out: [...el.options].filter((o) => o.selected).map((o) => flat(o.textContent)).join("\n") };
      if (typeOf(el) === "checkbox" || typeOf(el) === "radio") return { out: el.checked ? "checked" : "unchecked" };
      if (!fieldOf(el)) return { out: capped(masked(el, el.innerText ?? el.textContent ?? ""), GET_TEXT) };
      return { out: capped(masked(el, el.value), GET_TEXT) };
    }
    case "attr": {
      const value = el.getAttribute(names[0]);
      if (value === null) throw new Error(`${label(el)} has no ${names[0]} attribute`);
      return { out: capped(names[0]?.toLowerCase() === "value" ? masked(el, value) : value, GET_TEXT) };
    }
    case "styles": {
      const style = styleOf(el);
      return { out: (names.length ? names : STYLES).map((p) => `${p}: ${style.getPropertyValue(p)}`).join("\n") };
    }
    case "box": {
      const [x, y, w, h] = boxOf(el);
      const inside = x + w > 0 && y + h > 0 && x < window.innerWidth && y < window.innerHeight;
      return { out: `${x},${y},${w},${h}${inside ? "" : " (outside the viewport: scroll to it first)"}`, box: { x, y, w, h } };
    }
    default:
      throw new Error(`No get ${what}`);
  }
}

/** The element's ref: the one it had, else the next. */
function refOf(el) {
  let ref = state.ids.get(el);
  if (!ref) {
    ref = `e${state.next++}`;
    state.ids.set(el, ref);
  }
  state.refs.set(ref, new WeakRef(el));
  return ref;
}

/** Refs whose element left the page, dropped: what the next `snapshot --json` reports removed. */
function prune() {
  for (const [ref, weak] of state.refs) {
    if (live(weak.deref())) continue;
    state.refs.delete(ref);
    state.gone.push(ref);
  }
}

const shows = (el) => el.getClientRects().length > 0 && styleOf(el).visibility !== "hidden";

/** For wait / wait --gone: whether an element matching `css` (a ref, text=, role=, or CSS, in a frame if named) shows, and how many match. */
function exists({ css }) {
  const ref = REF.exec(css);
  if (ref) {
    const name = `e${ref[1]}`;
    const el = state.refs.get(name)?.deref();
    const present = live(el);
    return { found: present && shows(el), count: present ? 1 : 0 };
  }
  let where;
  try {
    where = scopeOf(css);
  } catch (e) {
    return e instanceof NoFrame ? { found: false, count: 0, note: e.message } : { found: false, invalid: true, note: e.message };
  }
  let by;
  try {
    by = byName(where.css, where.doc);
  } catch (e) {
    return { found: false, invalid: true, note: e.message };
  }
  if (by) return { found: by.length > 0, count: by.length };
  let all;
  try {
    all = [...where.doc.querySelectorAll(where.css)];
  } catch {
    return { found: false, invalid: true };
  }
  return { found: all.some(shows), count: all.length };
}

/** For wait --text: whether the page's text, or that of the frame `frame` names, has it. */
function hasText({ text, frame = null }) {
  let doc = document;
  try {
    if (frame) doc = scopeOf(`frame=${frame} >> *`).doc;
  } catch (e) {
    return e instanceof NoFrame ? { found: false, note: e.message } : { found: false, invalid: true, note: e.message };
  }
  const body = doc.body;
  const times = (s) => String(s ?? "").split(text).length - 1;
  const all = times(body?.innerText);
  // innerText leaves out what display or visibility hides, not what opacity 0 does: a pre-rendered
  // "Saved" toast faded out must not pass. Found when it's somewhere outside those.
  return { found: all > 0 && all > faded(body).reduce((n, el) => n + times(el.innerText ?? el.textContent), 0) };
}

/** The outermost elements under `root` drawn at opacity 0: their text is in innerText, yet doesn't show. */
function faded(root) {
  const out = [];
  const visit = (el) => {
    for (const child of el.childNodes ?? []) {
      if (child.nodeType !== 1 || SKIP.has(child.localName)) continue;
      const style = styleOf(child);
      if (style.display === "none") continue;
      if (parseFloat(style.opacity) === 0) out.push(child);
      else visit(child);
    }
  };
  if (root) visit(root);
  return out;
}

/** Labels a screenshot draws at most. */
const LABELS = 300;

/**
 * For a screenshot: the part of the viewport it takes, in CSS px (an element's box, brought into
 * view; `clip`; else all of it), kept to what shows; with `refs`, where each interactive element
 * shows in it, every one given its ref first.
 */
function view({ target = null, clip = null, refs = false }) {
  let r = clip ?? { x: 0, y: 0, w: window.innerWidth, h: window.innerHeight };
  const el = target && resolve(target);
  if (el) {
    into(el);
    const b = rectOf(el);
    const at = onTop(el, b);
    r = { x: at.x, y: at.y, w: b.width, h: b.height };
  }
  const x0 = Math.max(r.x, 0), y0 = Math.max(r.y, 0);
  const x1 = Math.min(r.x + r.w, window.innerWidth), y1 = Math.min(r.y + r.h, window.innerHeight);
  if (x1 <= x0 || y1 <= y0) throw new Error(el ? `${label(el)} doesn't show in the viewport` : `The clip is outside the ${window.innerWidth}×${window.innerHeight} viewport`);
  const rect = { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
  const labels = [];
  if (refs) {
    walk({ interactive: true, most: FILE_LINES, chars: FILE_CHARS, hints: false });
    for (const [ref, weak] of state.refs) {
      const it = weak.deref();
      // A region's or heading's ref (from a cut snapshot or find) is for -s, not a place to click.
      if (!live(it) || !it.getClientRects().length || labels.length === LABELS || REGIONS.has(roleOf(it)) || TITLES.has(roleOf(it))) continue;
      const b = rectOf(it);
      const at = onTop(it, b);
      if (at.x + b.width <= x0 || at.y + b.height <= y0 || at.x >= x1 || at.y >= y1) continue;
      labels.push({ ref, x: at.x, y: at.y, w: b.width, h: b.height });
    }
  }
  return { rect, labels };
}

/** How long a tile of a full-page screenshot waits for its images, ms. */
const IMAGES = 1500;

/**
 * A full-page screenshot's steps. `begin`: the page at its top, its height and the viewport,
 * with the fixed and sticky elements noted. `to`: the page scrolled to `y`, those elements
 * shown only where a person would see them (one near the top in the first tile, one near the
 * bottom in the last, a sticky one in the first), so a header isn't drawn on every tile.
 * `end`: all put back, the page scrolled to where it was.
 */
async function tile({ step, y = 0, first = false, last = false }) {
  const t = state.tile;
  if (step === "begin") {
    state.tile = { was: [window.scrollX, window.scrollY], pinned: [] };
    window.scrollTo({ left: window.scrollX, top: 0, behavior: "instant" });
    await frame();
    for (const el of document.querySelectorAll("body, body *")) {
      const style = styleOf(el);
      if (style.position !== "fixed" && style.position !== "sticky") continue;
      const r = el.getBoundingClientRect();
      if (!r.width || !r.height) continue;
      let low = r.y + r.height / 2 > window.innerHeight / 2;
      if (style.position === "sticky") {
        // Only a sticky element held at an edge of the viewport is a bar; one in the flow of the
        // page (a table's header, a section's, a card) is part of it, and stays.
        const top = parseFloat(style.top), bottom = parseFloat(style.bottom);
        if (Math.abs(r.y - top) <= 1) low = false;
        else if (Math.abs(window.innerHeight - (r.y + r.height) - bottom) <= 1) low = true;
        else continue;
      }
      state.tile.pinned.push({ el, low, set: [el.style.getPropertyValue("visibility"), el.style.getPropertyPriority("visibility")] });
    }
    return { height: document.documentElement.scrollHeight, w: window.innerWidth, h: window.innerHeight };
  }
  if (!t) throw new Error("No full-page screenshot is under way");
  const show = (p, on) => p.el.style.setProperty("visibility", on ? p.set[0] : "hidden", on ? p.set[1] : "important");
  if (step === "to") {
    window.scrollTo({ left: window.scrollX, top: y, behavior: "instant" });
    for (const p of t.pinned) show(p, (first && last) || (p.low ? last : first));
    await frame();
    await new Promise((done) => setTimeout(done, 100));
    // Images in view that are still coming (a lazy one starts once it is), for a while.
    const coming = () =>
      [...(document.images ?? [])].some((img) => {
        const r = img.getBoundingClientRect();
        return !img.complete && r.width && r.y + r.height > 0 && r.y < window.innerHeight;
      });
    for (const end = Date.now() + IMAGES; coming() && Date.now() < end; ) await new Promise((done) => setTimeout(done, 50));
    return { y: window.scrollY };
  }
  for (const p of t.pinned) show(p, true);
  window.scrollTo({ left: t.was[0], top: t.was[1], behavior: "instant" });
  state.tile = null;
  return {};
}
