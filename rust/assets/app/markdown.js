// Markdown to DOM nodes, for what a model or a person wrote. Text only ever
// becomes text nodes, so nothing in it can become markup; a link is followed
// only when it is http, https or mailto; an image is a link, never a fetch.

import { el, text } from "./dom.js";
import { fileLink } from "./holder.js";

const SAFE_LINK = /^(?:https?:|mailto:)/iu;
const FENCE = /^\s*(?<mark>`{3,}|~{3,})\s*(?<lang>[\w+-]*)/u;
const ITEM = /^(?<indent>\s*)(?<mark>[-*+•]|\d{1,9}[.)])\s(?<body>.*)$/u;
const HEADING = /^(?<depth>#{1,6})\s(?<title>.*)$/u;
const RULE = /^\s*(?:-{3,}|\*{3,}|_{3,})\s*$/u;
/** The line under a table's header: only bars, colons, dashes and space. */
const isDivider = (line) => line.includes("-") && /^[\s:|-]+$/u.test(line);

/** A link that leaves the page, or its words alone when it goes somewhere a page must not. A file is opened by the editor, where one holds the page. */
export function safeLink(label, href) {
  if (!SAFE_LINK.test(href)) return fileLink(href, label) ?? text(`${label} (${href})`);
  return el("a", { class: "link", href, target: "_blank", rel: "noopener noreferrer", text: label });
}

/** Words set as code; those that name a file open it, where an editor holds the page. */
function codeSpan(words) {
  const code = el("code", { text: words });
  return fileLink(words, code) ?? code;
}

/** Where each kind of span starts, and the node it makes. The one that starts first wins. */
const SPANS = [
  [/`([^`]+)`/gu, ([, words]) => codeSpan(words)],
  [/\*\*([^*]+)\*\*/gu, ([, bold]) => el("strong", {}, ...inline(bold))],
  [/(?<![\w*])\*([^\s*][^*]*)\*(?!\w)/gu, ([, italic]) => el("em", {}, ...inline(italic))],
  [/!?\[([^[\]]*)\]\(([^\s()]+)\)/gu, ([, label, href]) => safeLink(label || href, href)],
  [/https?:\/\/[^\s<>()]+/gu, ([, url]) => safeLink(url, url)],
];
/** What ends a sentence, not an address. */
const TRAILING = new Set([".", ",", ";", ":", "!", "?", "'", '"']);

function firstSpan(line, from) {
  let best = null;
  for (const [pattern, make] of SPANS) {
    pattern.lastIndex = from;
    const match = pattern.exec(line);
    if (match?.[0].startsWith("http")) {
      while (TRAILING.has(match[0].at(-1))) match[0] = match[0].slice(0, -1);
      match[1] = match[0];
    }
    if (match && (!best || match.index < best.match.index)) best = { match, make };
  }
  return best;
}

/** The nodes of one line's words. */
export function inline(line) {
  const nodes = [];
  let from = 0;
  for (let found = firstSpan(line, from); found; found = firstSpan(line, from)) {
    const { match, make } = found;
    if (match.index > from) nodes.push(text(line.slice(from, match.index)));
    from = match.index + match[0].length;
    nodes.push(make(match));
  }
  if (from < line.length) nodes.push(text(line.slice(from)));
  return nodes;
}

const cells = (line) =>
  line
    .trim()
    .replace(/^\|/u, "")
    .replace(/\|$/u, "")
    .split("|")
    .map((cell) => cell.trim());

function fenced(lines, at, open) {
  const body = [];
  let next = at + 1;
  while (next < lines.length && !lines[next].trim().startsWith(open.mark)) body.push(lines[next++]);
  const code = el("code", { text: body.join("\n") });
  return [el("pre", { class: "code", "data-lang": open.lang }, code), next + 1];
}

function tableAt(lines, at) {
  const head = el("tr", {}, ...cells(lines[at]).map((cell) => el("th", {}, ...inline(cell))));
  const rows = [];
  let next = at + 2;
  while (next < lines.length && lines[next].includes("|") && lines[next].trim()) {
    rows.push(el("tr", {}, ...cells(lines[next++]).map((cell) => el("td", {}, ...inline(cell)))));
  }
  const table = el("table", { class: "table" }, el("thead", {}, head), el("tbody", {}, ...rows));
  return [el("div", { class: "wide" }, table), next];
}

/** A list and what is indented under it. Lines that only go on belong to the item before. */
function listAt(lines, at) {
  const first = ITEM.exec(lines[at]).groups;
  const numbered = /\d/u.test(first.mark);
  const list = el(numbered ? "ol" : "ul", {});
  let next = at;
  let item = null;
  while (next < lines.length) {
    const found = ITEM.exec(lines[next])?.groups;
    // A list ends where a line at its own indent starts another kind, numbered after bulleted.
    if (found && found.indent.length === first.indent.length && /\d/u.test(found.mark) === numbered) {
      item = el("li", {}, ...inline(found.body));
      list.append(item);
      next++;
    } else if (found && found.indent.length > first.indent.length) {
      const [inner, after] = listAt(lines, next);
      item.append(inner);
      next = after;
    } else if (!found && lines[next].startsWith(`${first.indent}  `) && lines[next].trim()) {
      item.append(text(" "), ...inline(lines[next++].trim()));
    } else break;
  }
  return [list, next];
}

function quoteAt(lines, at) {
  const body = [];
  let next = at;
  while (next < lines.length && lines[next].startsWith(">")) body.push(lines[next++].replace(/^>\s?/u, ""));
  return [el("blockquote", {}, ...markdown(body.join("\n"))), next];
}

const startsBlock = (line) =>
  FENCE.test(line) || ITEM.test(line) || HEADING.test(line) || RULE.test(line) || line.startsWith(">");

/** The shortest width at which somebody wraps text; shorter lines were ended on purpose. */
const WRAPS = 60;
/** How full a wrapped line is at least, against the longest one: nobody wraps evenly by hand. */
const FULL = 0.8;

/**
 * The lines of one paragraph, where a line that was only wrapped goes on: the next line's first word
 * would have come close to the end of the longest one. Any other line break was meant.
 */
function unwrapped(lines) {
  const width = FULL * Math.max(WRAPS, ...lines.map((line) => line.trimEnd().length));
  const whole = [];
  let before = null;
  for (const line of lines) {
    const [word] = line.trim().split(/\s/u);
    const goesOn = before && !/(?: {2}|\\)$/u.test(before) && before.trimEnd().length + 1 + word.length > width;
    if (goesOn) whole.push(`${whole.pop()} ${line.trim()}`);
    else whole.push(line.trim());
    before = line;
  }
  return whole.map((line) => line.replace(/\\$/u, ""));
}

function paragraphAt(lines, at) {
  let next = at + 1;
  while (next < lines.length && lines[next].trim() && !startsBlock(lines[next])) next++;
  const words = unwrapped(lines.slice(at, next));
  return [el("p", {}, ...words.flatMap((line, n) => (n > 0 ? [el("br", {}), ...inline(line)] : inline(line)))), next];
}

/** The block that starts at line `at`, and the line after it. */
function blockAt(lines, at) {
  const line = lines[at];
  const fence = FENCE.exec(line);
  if (fence) return fenced(lines, at, fence.groups);
  const heading = HEADING.exec(line);
  if (heading) {
    const level = Math.min(6, heading.groups.depth.length + 2);
    return [el(`h${level}`, {}, ...inline(heading.groups.title)), at + 1];
  }
  if (RULE.test(line)) return [el("hr", {}), at + 1];
  if (ITEM.test(line)) return listAt(lines, at);
  if (line.startsWith(">")) return quoteAt(lines, at);
  if (line.includes("|") && isDivider(lines[at + 1] ?? "")) return tableAt(lines, at);
  return paragraphAt(lines, at);
}

/** The nodes of a Markdown text. */
export function markdown(source) {
  const lines = String(source ?? "")
    .replaceAll("\r\n", "\n")
    .split("\n");
  const nodes = [];
  let at = 0;
  while (at < lines.length) {
    if (!lines[at].trim()) {
      at++;
      continue;
    }
    const [node, next] = blockAt(lines, at);
    nodes.push(node);
    at = next;
  }
  return nodes;
}
