// Pieces every page uses: a status pill, a section with its title, a notice.

import { el } from "./dom.js";

/** `label value` in a small rounded pill; `tone` is "ok", "warn" or "hot". */
export function pill(label, value, tone = "") {
  return el(
    "span",
    { class: `pill ${tone}`.trim() },
    document.createTextNode(`${label} `),
    el("b", { text: value ?? "" }),
  );
}

/** A titled part of a page. */
export function section(title, ...body) {
  return el("section", { class: "block" }, title ? el("h2", { text: title }) : null, ...body);
}

/** A message from the page or the daemon: `tone` is "error", "ok" or "" (plain). */
export function notice(text, tone = "") {
  if (!text) return null;
  return el("p", { class: `notice ${tone}`.trim(), role: "status", text });
}

/** A page's header: its title and what sits at the right. */
export function head(title, ...beside) {
  return el("header", { class: "head" }, el("h1", { text: title }), ...beside);
}

/** The row of buttons under a form or a detail view. */
export function buttonRow(...buttons) {
  return el("div", { class: "actions" }, ...buttons);
}

/** A link to another page of the app by hash. */
export function link(label, hash) {
  return el("a", { class: "link", href: `#${hash}`, text: label });
}
