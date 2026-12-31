// How a page draws each kind of Block (session/block.rs) and opens each kind of
// Ref. A kind from a newer version is shown by its own words. What is long or
// kept in a pile is read only when somebody opens it.

import { API, enc, sessionHash } from "./api.js";
import { button, el, fill, text } from "./dom.js";
import { count, lengthText } from "./format.js";
import { fileNode, isHeld, tellHolder } from "./holder.js";
import { markdown, safeLink } from "./markdown.js";

/** Lines shown of a long code or output before `… n more`. */
const SHOWN_LINES = 12;
/** Read of an output at once, and of each side of a change. */
const PIECE = 64 * 1024;
const SIDE = 512 * 1024;
/** Lines on each side beyond which a change is not compared line by line. */
const DIFF_CELLS = 4_000_000;
const FOLLOW_MS = 1000;
const SVG = "http://www.w3.org/2000/svg";

export const pilePath = (session, pile) => `/sessions/${enc(session)}/piles/${enc(pile)}`;

const scaled = (value, by, names) => {
  let rest = value;
  let at = 0;
  while (Math.abs(rest) >= by && at < names.length - 1) {
    rest /= by;
    at++;
  }
  return `${plain(rest)}${names[at]}`;
};

const plain = (value) => (Math.abs(value % 1) < 0.05 ? value.toFixed(0) : value.toFixed(1));

/** A value with its unit, worded as `Unit::say` words it. */
export function unitText(unit, value) {
  if (value === null || value === undefined) return "unknown";
  switch (unit) {
    case "count":
      return plain(value);
    case "percent":
      return `${plain(value)}%`;
    case "bytes":
      return scaled(value, 1024, [" B", " KB", " MB", " GB", " TB"]);
    case "tokens":
      return `${scaled(value, 1000, ["", "k", "M", "G"])} tokens`;
    case "ms":
      return lengthText(value);
    case "usd":
      return `$${value.toFixed(2)}`;
    default:
      return unit ? `${plain(value)} ${unit}` : plain(value);
  }
}

/** The words of something this page does not know: its `say`, else its kind. */
export function unknownText(value) {
  if (typeof value?.say === "string") return value.say;
  return `(something this version cannot show: ${value?.kind ?? value?.to ?? value?.event ?? "unnamed"})`;
}

/** A Ref as something that opens what it names. `ctx` has `goAsk(id)` for a question of this session. */
export function refNode(ref, ctx) {
  switch (ref?.to) {
    case "file": {
      const name = ref.line ? `${ref.path}:${ref.line}` : ref.path;
      if (isHeld()) return fileNode(ref, name);
      const node = button(name, () => ctx.copy?.(name), "link path");
      node.setAttribute("title", "Copy the path");
      return node;
    }
    case "commit":
      return el("code", { title: ref.hash, text: ref.hash.slice(0, 9) });
    case "session":
      return el("a", { class: "link", href: sessionHash(ref.session, ctx.at), text: `session ${ref.session}` });
    case "event":
      return el("a", { class: "link", href: sessionHash(ref.session, ctx.at), text: `event ${ref.seq}` });
    case "pile":
      return outputBlock({ pile: ref.pile, from: 0, len: 0, exit: null }, ctx, true);
    case "ask":
      return button("the question", () => ctx.goAsk?.(ref.ask), "link");
    case "url":
      return safeLink(ref.url, ref.url);
    default:
      return el("span", { text: unknownText(ref) });
  }
}

/** A fold whose body is made when it is first opened. */
export function fold(summary, make, { open = false, cls = "fold" } = {}) {
  const body = el("div", { class: "fold-body" });
  const node = el("details", { class: cls }, el("summary", {}, ...[summary].flat()), body);
  let made = false;
  const fillBody = () => {
    if (made || !node.open) return;
    made = true;
    body.append(...[make()].flat());
  };
  node.addEventListener("toggle", fillBody);
  if (open) {
    node.open = true;
    fillBody();
  }
  return node;
}

/** `pre` of the first lines, and a button for the rest. */
function longText(source, cls = "code") {
  const lines = String(source).replace(/\n$/u, "").split("\n");
  const pre = el("pre", { class: cls, tabindex: "0", text: lines.slice(0, SHOWN_LINES).join("\n") });
  if (lines.length <= SHOWN_LINES) return pre;
  const more = button(
    `… ${count(lines.length - SHOWN_LINES)} more`,
    () => {
      pre.textContent = lines.join("\n");
      more.remove();
    },
    "link",
  );
  return el("div", {}, pre, more);
}

/** The lines of a change, `[sign, text]`: the same at the start and end are cut off first. */
export function lineDiff(before, after) {
  const split = (source) => (source === "" ? [] : source.replace(/\n$/u, "").split("\n"));
  const [a, b] = [split(before), split(after)];
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head++;
  let tail = 0;
  while (tail < a.length - head && tail < b.length - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail++;
  const [left, right] = [a.slice(head, a.length - tail), b.slice(head, b.length - tail)];
  const context = (lines) => lines.map((line) => [" ", line]);
  return [
    ...context(a.slice(Math.max(0, head - 3), head)),
    ...changed(left, right),
    ...context(a.slice(a.length - tail, a.length - tail + 3)),
  ];
}

/** Longest common subsequence; two sides too large for it are shown one after the other. */
function changed(a, b) {
  const whole = () => [...a.map((line) => ["-", line]), ...b.map((line) => ["+", line])];
  if (a.length === 0 || b.length === 0 || a.length * b.length > DIFF_CELLS) return whole();
  const width = b.length + 1;
  const best = new Int32Array((a.length + 1) * width);
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      best[i * width + j] =
        a[i] === b[j]
          ? best[(i + 1) * width + j + 1] + 1
          : Math.max(best[(i + 1) * width + j], best[i * width + j + 1]);
    }
  }
  const out = [];
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      out.push([" ", a[i]]);
      i++;
      j++;
    } else if (i < a.length && (j === b.length || best[(i + 1) * width + j] >= best[i * width + j + 1])) {
      out.push(["-", a[i++]]);
    } else out.push(["+", b[j++]]);
  }
  return out;
}

function side(ctx, pile) {
  if (!pile) return Promise.resolve({ text: "", total: 0 });
  return ctx.api.part(pilePath(ctx.session, pile), { end: SIDE });
}

function diffBody(block, ctx) {
  const body = el("div", {}, el("p", { class: "muted", text: "reading…" }));
  const show = async () => {
    try {
      const [before, after] = await Promise.all([side(ctx, block.before), side(ctx, block.after)]);
      const rows = lineDiff(before.text, after.text).map(([sign, line]) =>
        el("div", { class: { "+": "add", "-": "del" }[sign] ?? "same", text: `${sign} ${line}` }),
      );
      const cut = [before, after].some((part) => (part.total ?? 0) > SIDE);
      body.replaceChildren(el("pre", { class: "code diff", tabindex: "0" }, ...rows));
      if (cut) body.append(el("p", { class: "muted", text: "Only the start of this large file is compared." }));
    } catch (error) {
      body.replaceChildren(el("p", { class: "refused", text: error.message }));
    }
  };
  show();
  return body;
}

function diffBlock(block, ctx) {
  const what = [!block.before && "new file", !block.after && "deleted"].find(Boolean);
  const name = block.file?.path ?? unknownText(block.file);
  const asked = { cdeck: "diff", at: ctx.at, session: ctx.session, cwd: ctx.cwd, path: name };
  const { before, after } = block;
  const inEditor = isHeld() ? button("open", () => tellHolder({ ...asked, before, after }), "link") : null;
  const summary = [
    el("span", { class: "path", text: name }),
    what ? el("span", { class: "muted", text: ` ${what}` }) : null,
    el("b", { class: "added", text: ` +${block.added}` }),
    el("b", { class: "removed", text: ` -${block.removed} ` }),
    inEditor,
  ].filter(Boolean);
  return fold(summary, () => diffBody(block, ctx), { cls: "fold change" });
}

function cellNode(cell, unit, ctx) {
  if (cell === null || cell === undefined) return text("");
  if (typeof cell === "number") return text(unit ? unitText(unit, cell) : plain(cell));
  if (typeof cell === "string") return text(cell);
  if (cell.link?.to === "url") return safeLink(cell.text, cell.link.url);
  const node = refNode(cell.link, ctx);
  if (node.tagName === "BUTTON" || node.tagName === "A") node.textContent = cell.text;
  return node;
}

function tableBlock({ columns, rows }, ctx) {
  const isNumbers = (at) => rows.some((row) => typeof row[at] === "number");
  const head = el(
    "tr",
    {},
    ...columns.map((column, at) => el("th", { class: isNumbers(at) ? "num" : "", text: column.label })),
  );
  const body = rows.map((row) =>
    el(
      "tr",
      {},
      ...row.map((cell, at) =>
        el("td", { class: typeof cell === "number" ? "num" : "" }, cellNode(cell, columns[at]?.unit, ctx)),
      ),
    ),
  );
  const table = el("table", { class: "table" }, el("thead", {}, head), el("tbody", {}, ...body));
  return el("div", { class: "wide", tabindex: "0" }, table);
}

/** `ok`, `warn` or `hot` by which way is good; "" when neither is. */
export function toneOf(value, of, good) {
  if (!of || good === "neither" || !good) return "";
  const share = good === "low" ? value / of : 1 - value / of;
  if (share >= 0.9) return "hot";
  return share >= 0.7 ? "warn" : "ok";
}

function measureBlock({ label, value, unit, of, marks = [], good }) {
  const full = of ?? (unit === "percent" ? 100 : null);
  const words = `${unitText(unit, value)}${of && unit !== "percent" ? ` of ${unitText(unit, of)}` : ""}`;
  const figure = el("div", { class: "window-label" }, el("span", { text: label }), el("span", { text: words }));
  const node = el("div", { class: "measure window" }, figure);
  if (full) {
    const share = (at) => `${Math.max(0, Math.min(100, (at / full) * 100))}%`;
    const fillBar = el("div", { class: toneOf(value, full, good) || "plain" });
    fillBar.style.width = share(value);
    const points = marks.map((mark) => {
      const point = el("i", { class: "mark", title: `${mark.label} at ${unitText(unit, mark.at)}` });
      point.style.left = share(mark.at);
      return point;
    });
    const bar = el("div", { class: "bar", role: "meter", "aria-label": `${label}: ${words}` }, fillBar, ...points);
    bar.setAttribute("aria-valuenow", value);
    bar.setAttribute("aria-valuemin", 0);
    bar.setAttribute("aria-valuemax", full);
    node.append(bar);
  }
  if (marks.length > 0) {
    const listed = marks.map((mark) => `${mark.label} at ${unitText(unit, mark.at)}`).join(", ");
    node.append(el("div", { class: "muted small", text: listed }));
  }
  return node;
}

const svg = (tag, props) => fill(document.createElementNS(SVG, tag), props);

function seriesBlock({ label, unit, points }) {
  if (points.length === 0) return el("p", { class: "muted", text: `${label}: no values` });
  const times = points.map(([at]) => at);
  const values = points.map(([, value]) => value);
  const low = values.reduce((a, b) => Math.min(a, b));
  const high = values.reduce((a, b) => Math.max(a, b));
  const first = times[0];
  const wide = times.at(-1) - first || 1;
  const tall = high - low || 1;
  const at = ([time, value]) => `${((time - first) / wide) * 198 + 1},${39 - ((value - low) / tall) * 38}`;
  const words = `${label}: now ${unitText(unit, values.at(-1))}, lowest ${unitText(unit, low)}, highest ${unitText(unit, high)}`;
  const chart = svg("svg", { class: "series", viewBox: "0 0 200 40", role: "img", "aria-label": words });
  const line = points.length === 1 ? `1,20 199,20` : points.map(at).join(" ");
  chart.append(svg("polyline", { points: line }));
  return el("figure", { class: "chart" }, chart, el("figcaption", { class: "muted small", text: words }));
}

const STEP_MARKS = { waiting: "○", running: "◐", done: "✔", failed: "✘", dropped: "–" };

function stepsBlock({ steps }) {
  const rows = steps.map((step) =>
    el(
      "li",
      { class: `step ${step.state}` },
      el("span", { class: "sym", "aria-hidden": "true", text: STEP_MARKS[step.state] ?? "·" }),
      el("span", { text: step.label }),
      el("span", { class: "sr", text: ` (${step.state})` }),
    ),
  );
  return el("ul", { class: "steplist" }, ...rows);
}

/**
 * A command's output: the start of its range on opening, `… more` for the rest,
 * and, while it has no exit code, what it goes on writing for as long as it is open.
 */
function outputBody(block, ctx, node) {
  const pre = el("pre", { class: "code", tabindex: "0" });
  const note = el("p", { class: "muted small", text: "reading…" });
  const more = button("… more", () => read(), "link");
  more.hidden = true;
  let next = block.from ?? 0;
  let busy = false;

  async function read() {
    if (busy) return;
    busy = true;
    try {
      const part = await ctx.api.part(pilePath(ctx.session, block.pile), { start: next, end: next + PIECE });
      const bytes = part.total === undefined ? 0 : Math.min(PIECE, Math.max(0, part.total - next));
      pre.append(text(part.text));
      next += bytes;
      const left = (part.total ?? next) - next;
      more.hidden = left <= 0;
      more.textContent = `… ${unitText("bytes", left)} more`;
      note.textContent = pre.textContent ? "" : "Nothing printed yet.";
    } catch (error) {
      note.textContent = error.message;
    }
    busy = false;
  }

  const follow = async () => {
    await read();
    const going = block.exit === null || block.exit === undefined;
    // Only while somebody looks: a closed fold or a page that was left ends it.
    if (going && node().open && node().isConnected !== false) setTimeout(follow, FOLLOW_MS);
  };
  follow();
  return el("div", {}, pre, more, note);
}

function outputBlock(block, ctx, open = false) {
  const size = block.len ? `, ${unitText("bytes", block.len)}` : "";
  const ended = block.exit === null || block.exit === undefined ? "" : `, exit ${block.exit}`;
  const node = fold(`output #${block.pile}${size}${ended}`, () => outputBody(block, ctx, () => node), {
    open,
    cls: "fold output",
  });
  return node;
}

/** An image; what a browser cannot draw, such as a PDF, is there to be saved. */
function imageBlock({ pile, alt }, ctx) {
  const at = `${ctx.api?.base ?? API}${pilePath(ctx.session, pile)}`;
  const image = el("img", { class: "shot", src: at, alt, loading: "lazy" });
  image.addEventListener("error", () => {
    const save = el("a", { class: "link", href: `${at}?save=${enc(alt)}`, download: alt, text: "save" });
    image.replaceWith(el("p", { class: "file" }, el("span", { class: "path", text: alt }), " ", save));
  });
  return image;
}

/** Text of a file that is given, at most, that is shown here. */
const GIVEN = 512 * 1024;

const nameOf = (path) => String(path ?? "file").split(/[/\\]/u).at(-1);

/** What opens beneath a file, by its name; null for one that can only be saved. */
function insideOf(name, at, pile, ctx) {
  if (/\.html?$/iu.test(name)) {
    // Its answer locks it in (router/sessions/shows.rs); the frame does so again.
    return () => el("iframe", { class: "given", src: `${at}?page`, title: name, sandbox: "allow-scripts allow-popups" });
  }
  if (/\.(?:png|jpe?g|gif|webp)$/iu.test(name)) return () => imageBlock({ pile, alt: name }, ctx);
  const isMarkdown = /\.(?:md|markdown)$/iu.test(name);
  if (!isMarkdown && !/\.(?:txt|log|csv|tsv|json|ya?ml|toml|xml|patch|diff)$/iu.test(name)) return null;
  return () => {
    const body = el("div", {}, el("p", { class: "muted", text: "reading…" }));
    ctx.api
      .part(pilePath(ctx.session, pile), { end: GIVEN })
      .then(({ text: words }) =>
        body.replaceChildren(...(isMarkdown ? [el("div", { class: "md" }, ...markdown(words))] : [longText(words)])),
      )
      .catch((error) => body.replaceChildren(el("p", { class: "refused", text: error.message })));
    return body;
  };
}

/** A file that the agent gives to the person: opened here, in a tab of its own, or saved. */
function fileBlock({ file, pile, len }, ctx) {
  const name = nameOf(file?.path);
  const at = `${ctx.api?.base ?? API}${pilePath(ctx.session, pile)}`;
  const inside = insideOf(name, at, pile, ctx);
  const isPage = /\.html?$/iu.test(name);
  const links = el(
    "span",
    { class: "given-links" },
    isPage ? el("a", { class: "link", href: `${at}?page`, target: "_blank", rel: "noopener", text: "open" }) : null,
    el("a", { class: "link", href: `${at}?save=${enc(name)}`, download: name, text: "save" }),
    refNode(file, ctx),
  );
  const title = el("span", { class: "path", text: name });
  const size = el("span", { class: "muted", text: ` ${unitText("bytes", len)}` });
  const shown = inside ? fold([title, size], inside, { cls: "fold file" }) : el("p", { class: "file" }, title, size);
  return el("div", { class: "given-file" }, shown, links);
}

const DRAW = {
  text: (block) => el("div", { class: "md" }, ...markdown(block.text)),
  code: (block, ctx) =>
    el("div", {}, block.at ? refNode(block.at, ctx) : null, longText(block.text, `code ${block.lang ?? ""}`.trim())),
  diff: diffBlock,
  table: tableBlock,
  measure: measureBlock,
  series: seriesBlock,
  steps: stepsBlock,
  output: (block, ctx) => outputBlock(block, ctx),
  image: imageBlock,
  file: fileBlock,
  group: (block, ctx) =>
    fold(block.title, () => blocksNodes(block.blocks, ctx), { open: !block.folded, cls: "fold group" }),
};

/** One block. `ctx`: `{session, api, goAsk, copy}`. A block that cannot be drawn says so and costs nothing else. */
export function blockNode(block, ctx) {
  const draw = Object.hasOwn(DRAW, block?.kind) ? DRAW[block.kind] : null;
  if (!draw) return el("p", { class: "muted", text: unknownText(block) });
  try {
    return draw(block, ctx);
  } catch {
    return el("p", { class: "muted", text: `(a ${block.kind} block that cannot be read)` });
  }
}

export function blocksNodes(blocks, ctx) {
  return (blocks ?? []).map((block) => blockNode(block, ctx));
}
