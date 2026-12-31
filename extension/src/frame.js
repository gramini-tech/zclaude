// A page of the daemon in a webview: an iframe on a one-time link, and a script that passes messages on.
//
// The daemon mints the link (the same call `cdeck open --print` makes, marked for a frame), and the
// webview holds nothing but the frame. The webview's own policy lets the frame reach the daemon's origin
// and nothing else, and allows one nonce'd style rule and one nonce'd script. The page inside is the
// daemon's and talks to the daemon only; it is light or dark as the editor is, since a frame takes that
// from its holder. The link may end in the page's own hash (`#session/<id>`), which the browser carries
// through the ticket's redirect. The page's side of the messages is `rust/assets/app/holder.js`.

"use strict";

const { randomBytes } = require("node:crypto");
const vscode = require("vscode");
const { log, state } = require("./host.js");
const { escapeHtml } = require("./html.js");

/** The least time between two openings that the page itself asks for: one that ends at once is not opened over and over. */
const AGAIN_MS = 60_000;
/** What the hash begins with where the page is to show the sessions with no menu around them. */
const ALONE = "#alone/";

/** The origin of a link: where the frame may connect, which is all the policy lets it. */
function originOf(link) {
  return new URL(link).origin;
}

const FILL = [
  "html, body, iframe { margin: 0; padding: 0; width: 100%; height: 100%; border: 0; overflow: hidden; display: block; }",
  "iframe { color-scheme: dark; }",
  ".vscode-light iframe, .vscode-high-contrast-light iframe { color-scheme: light; }",
].join(" ");

/**
 * The script of the webview: what the page says goes to the extension, and what the extension says to the page.
 * The sandbox lets no frame open a window or a file, so the page says what it wants opened.
 */
const relayFor = (origin) =>
  `const editor = acquireVsCodeApi(); const page = document.querySelector("iframe").contentWindow; addEventListener("message", ({ origin, source, data }) => { if (typeof data?.cdeck !== "string") return; if (source !== page) page.postMessage(data, ${JSON.stringify(origin)}); else if (origin === ${JSON.stringify(origin)}) editor.postMessage(data); });`;

/**
 * The webview's page for a link. The policy forbids everything but the one frame source, the
 * one style rule and the one script; `nonce` ties those two to this page.
 * @param {string} link the daemon's one-time link
 * @param {string} nonce
 * @param {string} [hash] the page's hash: what it opens on
 */
function frameHtml(link, nonce, hash = "") {
  const origin = originOf(link);
  const policy = `default-src 'none'; frame-src ${origin}; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}'`;
  return [
    "<!doctype html>",
    '<html lang="en"><head><meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${policy}">`,
    `<style nonce="${nonce}">${FILL}</style></head>`,
    `<body><iframe src="${escapeHtml(link)}${escapeHtml(hash)}" title="cdeck" allow="clipboard-write"></iframe>`,
    `<script nonce="${nonce}">${relayFor(origin)}</script></body></html>`,
  ].join("\n");
}

/** What stands in the webview while there is no page: why. It loads and runs nothing. */
function sorryHtml(words) {
  const policy = "default-src 'none'";
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${policy}"></head><body><p>${escapeHtml(words)}</p></body></html>`;
}

/** Open a web address in the person's browser, and nothing else that a page could name. */
function openAddress(url) {
  if (/^https?:\/\//iu.test(String(url ?? ""))) vscode.env.openExternal(vscode.Uri.parse(String(url)));
}

/** The page in one webview. */
class Frame {
  /**
   * @param {import("vscode").Webview} webview
   * @param {{alone?: boolean, hear?: (message: {cdeck: string}) => void}} [options] `alone`: the sessions with
   *   no menu around them; `hear` gets what the page says beyond an address to open and a sign-in that is over
   */
  constructor(webview, { alone = false, hear = () => {} } = {}) {
    this.webview = webview;
    this.isAlone = alone;
    this.hear = hear;
    this.openedAt = 0;
    /** The hash of what the page shows, once it said so; null while none is up. */
    this.place = null;
    webview.onDidReceiveMessage((message) => this.said(message));
  }

  /**
   * Open the page on a fresh link; `hash` is what it shows. Rejects with the daemon's reason.
   * @param {string} [hash]
   */
  async open(hash = "") {
    this.show(await state.daemon.mintLink(), hash);
  }

  /** Open the page on `link`, which works once. */
  show(link, hash = "") {
    this.place = null;
    const shown = this.isAlone ? `${ALONE}${hash.slice(1)}` : hash;
    this.webview.html = frameHtml(link, randomBytes(16).toString("base64"), shown);
    this.openedAt = Date.now();
  }

  /** Show `words` in place of the page. */
  sorry(words) {
    this.place = null;
    this.webview.html = sorryHtml(words);
  }

  tell(message) {
    this.webview.postMessage(message);
  }

  said(message) {
    if (message?.cdeck === "open") openAddress(message.url);
    else if (message?.cdeck === "over") this.openAgain(String(message.hash));
    else if (typeof message?.cdeck === "string") {
      if (message.cdeck === "at") this.place = String(message.hash);
      this.hear(message);
    }
  }

  /** The page's sign-in is over: open it again where it was, in front or behind as it is. */
  async openAgain(hash) {
    if (Date.now() - this.openedAt <= AGAIN_MS) return;
    try {
      await this.open(hash);
    } catch (error) {
      log(`page again: ${error.message}`);
    }
  }
}

module.exports = { Frame, frameHtml, originOf };
