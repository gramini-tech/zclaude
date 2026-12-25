// Building nodes with DOM calls only (no innerHTML), so a profile name or a
// server reply can never become markup. `el` takes a tag, a few well-known
// props and children; anything else becomes an attribute.

function apply(node, key, value) {
  switch (key) {
    case "class":
      // Not `className`: an SVG node only lets it be read.
      node.setAttribute("class", value);
      break;
    case "text":
      node.textContent = value;
      break;
    case "hidden":
      node.hidden = Boolean(value);
      break;
    case "on":
      listen(node, value);
      break;
    default:
      node.setAttribute(key, value === true ? "" : value);
  }
}

/**
 * One element. Props: `class`, `text`, `hidden`, `on` (event listeners by
 * name); every other key becomes an attribute. A child that is null,
 * undefined or false is left out, so a view can pass what it chose not to show.
 */
export function el(tag, props = {}, ...children) {
  return fill(document.createElement(tag), props, children);
}

/** The same, on a node made elsewhere: one of the SVG namespace, or one a page keeps across redraws. */
export function fill(node, props = {}, children = []) {
  for (const [key, value] of Object.entries(props)) {
    if (![undefined, null, false].includes(value)) apply(node, key, value);
  }
  node.append(...children.filter((child) => child !== null && child !== undefined && child !== false));
  return node;
}

function listen(node, handlers) {
  for (const [type, handler] of Object.entries(handlers)) node.addEventListener(type, handler);
}

/** `nodes` first under `parent`, in this order. One already in its place is not moved, so it keeps the focus. */
export function inOrder(parent, nodes) {
  for (const [at, node] of nodes.entries()) {
    if (parent.children[at] !== node) parent.insertBefore(node, parent.children[at] ?? null);
  }
}

export function text(value) {
  return document.createTextNode(value);
}

/** A button that runs `run` when clicked (`tone`: "primary", "danger" or "link"). A form's own submit button passes none. */
export function button(label, run, tone = "") {
  const node = el("button", { class: `btn ${tone}`.trim(), type: "button", text: label });
  if (run) node.addEventListener("click", run);
  return node;
}

/** A control with its label beside it. */
export function labelled(label, control) {
  return el("label", { class: "field" }, text(label), control);
}

/** A text input that starts with `value`; read what it holds from `node.value`. */
export function input(value = "", props = {}) {
  return el("input", { ...props, value });
}

/** A dropdown of `[value, label]` pairs, with `value` selected. */
export function select(options, value) {
  const choices = options.map(([optionValue, label]) => el("option", { value: optionValue, text: label }));
  const node = el("select", {}, ...choices);
  node.value = value;
  return node;
}

/** A table with a header row; each row is an array of cells (nodes or strings). */
export function table(headers, rows) {
  const head = el("tr", {}, ...headers.map((header) => el("th", { text: header })));
  const body = rows.map((cells) => row(cells));
  return el("table", { class: "table" }, el("thead", {}, head), el("tbody", {}, ...body));
}

function row(cells) {
  const tds = cells.map((cell) => el("td", {}, cell));
  return el("tr", {}, ...tds);
}

/** A definition list of `[term, value]` pairs; null and empty values are left out. */
export function facts(pairs) {
  const kept = pairs.filter(([, value]) => value !== null && value !== undefined && value !== "");
  if (kept.length === 0) return el("p", { class: "empty", text: "Nothing to show." });
  const terms = kept.flatMap(([term, value]) => [el("dt", { text: term }), el("dd", {}, value)]);
  return el("dl", { class: "facts" }, ...terms);
}

/** Show `value` as a person reads it: a string as is, an array joined, the rest as JSON. */
export function shown(value) {
  if (value === null || value === undefined) return "";
  if (typeof value === "string") return value;
  if (Array.isArray(value)) return value.map(shown).join(", ");
  return JSON.stringify(value);
}

/** The short line under a form: `say(words)` tells how it stands, `say(words, true)` what went wrong. */
export function statusLine() {
  const node = el("p", { class: "muted small", role: "status" });
  const say = (words, isWrong = false) => {
    node.className = isWrong ? "refused" : "muted small";
    node.textContent = words;
  };
  return { node, say };
}
