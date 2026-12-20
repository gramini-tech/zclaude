// The hover's HTML: the links, the two-line cell and the codicon, which a markdown
// table cannot express and the sanitiser lets through in one shape only.

"use strict";

/** Anything that reaches the hover's HTML is somebody else's text. */
function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

/**
 * A gutter, since a hover's table cells sit flush against each other and the
 * sanitiser allows no padding: `style` is only honoured on a span, and only for
 * colour, display and border-radius.
 */
const GUTTER = "&nbsp;&nbsp;";

/**
 * Two lines, and exactly two, in every cell of the table.
 *
 * A hover's cell cannot be told how to align vertically: there is no `valign`,
 * and `style` reaches a `span` but never a `td`. So cells of different heights
 * settle at different baselines and the rows look broken. One line each was the
 * first fix and it made the clock wrap instead, because bar, number and time on
 * one line is wider than the hover gives a column. Two lines everywhere is the
 * shape that both fits and lines up.
 */
function twoLines(first, second) {
  return `<td>${first}<br><small>${second || "&nbsp;"}</small>${GUTTER}</td>`;
}

/** A command link, which a trusted hover renders as a clickable word. */
function link(text, command, ...args) {
  const query = args.length > 0 ? `?${encodeURIComponent(JSON.stringify(args))}` : "";
  return `[${text}](command:${command}${query})`;
}

/**
 * The same, as HTML.
 *
 * Markdown is not processed inside a raw HTML block, so a `[text](command:…)`
 * in a table cell renders as those literal characters. Inside the table
 * everything has to be HTML, including the links and the bold.
 */
function anchor(text, command, ...args) {
  const query = args.length > 0 ? `?${encodeURIComponent(JSON.stringify(args))}` : "";
  return `<a href="command:${command}${query}">${escapeHtml(text)}</a>`;
}

/** A codicon inside the table's HTML, where `$(name)` is not expanded. */
function icon(name) {
  return `<span class="codicon codicon-${name}"></span>`;
}

module.exports = { anchor, escapeHtml, GUTTER, icon, link, twoLines };
