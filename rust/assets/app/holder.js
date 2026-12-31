// The editor that holds this page in a frame (extension/src/frame.js): what the page asks of it, and what
// it says to the page. The frame's sandbox lets the page open no window, and only the editor can open a
// file or show a change in a diff of its own. Everywhere else none of this does anything.

import { el } from "./dom.js";

/** Whether an editor holds the page: nobody else may (`frame-ancestors`). */
export const isHeld = (page = globalThis) => Boolean(page.parent) && page.parent !== page;

/** Say something to the editor, where one holds the page; answers whether one does. */
export function tellHolder(what, page = globalThis) {
  if (isHeld(page)) page.parent.postMessage(what, "*");
  return isHeld(page);
}

/** A sign-in that is over is renewed by the editor, which opens the page again where it is; answers whether it was asked to. */
export const askToOpenAgain = (page = globalThis) => tellHolder({ cdeck: "over", hash: page.location.hash }, page);

/** What the hash of a page begins with that is to stand alone. */
const ALONE = "#alone/";

/** The sessions with no menu around them, where the hash asks for that: the editor's chat. */
export function standAlone(page = globalThis) {
  const { hash } = page.location;
  if (!hash.startsWith(ALONE)) return;
  page.history.replaceState(null, "", `#${hash.slice(ALONE.length)}`);
  page.document.body.classList.add("alone");
}

/** A path as people write one, with a line after it: `src/a.rs`, `src/a.rs:12`, `src/a.rs#L12`, `a.rs:12`. */
const PATH = /^(?:[a-z]:)?[\w@.~+-]*(?:[\\/][\w@.+-]+)*\.\w+$/iu;
const LINE = /(?::(\d+)(?:[:-]\d+)?|#L(\d+)(?:-L?\d+)?)$/u;

/** The file that `words` name, and the line; null where they may be anything else. */
export function placeIn(words) {
  const [ending = "", colon, hash] = LINE.exec(words) ?? [];
  const path = words.slice(0, words.length - ending.length);
  // `self.len` looks like a file too: one without a folder has to name a line.
  const isPath = PATH.test(path) && (/[\\/]/u.test(path) || ending !== "");
  return isPath ? { path, line: Number(colon ?? hash ?? 0) || null } : null;
}

/** `shown`, as a link that opens the file which `words` name in the editor; null where there is no editor, or no file. */
export function fileLink(words, shown) {
  const place = isHeld() ? placeIn(words) : null;
  return place && fileNode(place, shown);
}

/** A link that has the editor open a file at a line. */
export function fileNode(place, shown) {
  return el("a", { class: "file", href: "#", "data-file": place.path, "data-line": place.line }, shown);
}

/** The pages that the editor's chat has: the list and a session. */
const CHAT = /^#sessions?(?:\/|$)/u;

/** What a click on `link` asks of the editor; null where the page follows it by itself. */
function askedBy(link, page) {
  if (link.getAttribute("target") === "_blank") return { cdeck: "open", url: link.href };
  const path = link.getAttribute("data-file");
  if (path) {
    // A log says where its session works, if that is on this machine.
    const cwd = link.closest("[data-cwd]")?.getAttribute("data-cwd");
    return { cdeck: "file", path, line: Number(link.getAttribute("data-line")) || null, cwd };
  }
  const hash = link.getAttribute("href") ?? "";
  const isElsewhere = page.document.body.classList.contains("alone") && hash.startsWith("#") && !CHAT.test(hash);
  return isElsewhere ? { cdeck: "page", hash } : null;
}

/** Hand every link that the page cannot follow in a frame to the editor. */
export function handOverLinks(page = globalThis) {
  if (!isHeld(page)) return;
  page.document.addEventListener("click", (event) => {
    const link = event.target.closest?.("a");
    const asked = link ? askedBy(link, page) : null;
    if (!asked) return;
    event.preventDefault();
    if (asked.cdeck !== "file" || asked.cwd) tellHolder(asked, page);
  });
}

/** What the editor says to the page: `hear` gets `{cdeck: "go", hash}` and `{cdeck: "put", …}`. */
export function hearHolder(hear, page = globalThis) {
  if (!isHeld(page)) return;
  page.addEventListener("message", ({ source, data }) => {
    if (source === page.parent && typeof data?.cdeck === "string") hear(data);
  });
}

/** `path` as seen from the folder `cwd`, with `/` between its parts. */
function from(cwd, path) {
  const isInside = cwd && path.startsWith(cwd) && /^[\\/]/u.test(path.slice(cwd.length));
  return (isInside ? path.slice(cwd.length + 1) : path).replaceAll("\\", "/");
}

/**
 * What was marked in the editor, as it goes into a message: by the file's name and lines where the session can
 * read them (`path`, and a folder `cwd` on this machine), else word for word.
 */
export function markedWords({ path, name, lines: [first, last], text }, cwd) {
  if (path && cwd) return `@${from(cwd, path)}#L${first}${last > first ? `-L${last}` : ""} `;
  const longest = Math.max(2, ...[...text.matchAll(/`+/gu)].map(([ticks]) => ticks.length));
  const fence = "`".repeat(longest + 1);
  return `${name}, lines ${first} to ${last}:\n${fence}\n${text.replace(/\n$/u, "")}\n${fence}\n`;
}
