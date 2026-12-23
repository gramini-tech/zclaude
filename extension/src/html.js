// The hover's markup. VS Code renders a safe subset of HTML in a trusted hover: tables with
// `align` and `colspan`, `title` on anything, and on a `span` a codicon class or a style of
// colour, background and corner radius, in that order. The whole panel is HTML, since markdown
// is not processed inside an HTML block, so there is one way to write a link and an icon.

"use strict";

/** Anything that reaches the hover's HTML is somebody else's text. */
function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

/** ` title="..."`, the native tooltip that says what an icon means; nothing for no text. */
function tip(text) {
  return text ? ` title="${escapeHtml(text)}"` : "";
}

/** Text that has to be seen: the theme's own colour for an error. */
function alarm(html) {
  return `<span style="color:var(--vscode-errorForeground);">${html}</span>`;
}

/** Text that never wraps: a break inside "1h 12m" would put the "12m" on a line of its own. */
function unbroken(text) {
  return escapeHtml(text).replaceAll(" ", "&nbsp;");
}

/** Secondary text: a size down and in the theme's own colour for it. The sanitiser takes no font size, but it takes the tag. */
function quiet(html) {
  return `<small><span style="color:var(--vscode-descriptionForeground);">${html}</span></small>`;
}

function icon(name, title = "") {
  return `<span class="codicon codicon-${name}"${tip(title)}></span>`;
}

/** A command link around `html`, with what it does as its tooltip. */
function link(html, title, command, ...args) {
  const query = args.length > 0 ? `?${encodeURIComponent(JSON.stringify(args))}` : "";
  return `<a href="command:${command}${query}"${tip(title)}>${html}</a>`;
}

/** An icon that does something when clicked, as quiet as the text around it: its tooltip says what. */
function button(name, title, command, ...args) {
  return link(quiet(icon(name)), title, command, ...args);
}

module.exports = { alarm, button, escapeHtml, icon, link, quiet, tip, unbroken };
