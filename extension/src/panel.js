// The console in an editor tab: a webview that frames the page the daemon serves.
//
// The daemon mints a one-time link for it (the same call `cdeck open --print` makes,
// marked for a frame), and the webview holds nothing but an iframe on that link. The
// webview's own policy lets the frame reach the daemon's origin and nothing else, and allows one
// nonce'd style rule and one nonce'd script, which passes on a link the page wants opened; the
// page inside is the daemon's and talks to the daemon only. The link may end in the page's own hash (`#session/<id>`), which
// the browser carries through the ticket's redirect: the page then opens on that team. One panel
// at a time: the command again mints a fresh link and reloads it, which is also how a daemon that
// restarted is picked up.

"use strict";

const vscode = require("vscode");
const { randomBytes } = require("node:crypto");
const { log, state, tell } = require("./host.js");
const { escapeHtml } = require("./html.js");

const VIEW_TYPE = "cdeck.console";

/** The origin of a link: where the frame may connect, which is all the policy lets it. */
function originOf(link) {
  return new URL(link).origin;
}

/**
 * The webview's page for a link. The policy forbids everything but the one frame source, the
 * one style rule and the one script; `nonce` ties those two to this page.
 * @param {string} link the daemon's one-time link
 * @param {string} nonce
 * @param {string} [hash] the page's hash: the team it opens on
 */
function consoleHtml(link, nonce, hash = "") {
  const origin = originOf(link);
  const policy = `default-src 'none'; frame-src ${origin}; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}'`;
  // The sandbox lets no frame open a window, so the page says which link it wants opened.
  const relay = `const editor = acquireVsCodeApi(); addEventListener("message", ({ origin, data }) => { if (origin === ${JSON.stringify(origin)} && data?.cdeck === "open") editor.postMessage({ open: String(data.url) }); });`;
  const fill = "html, body, iframe { margin: 0; padding: 0; width: 100%; height: 100%; border: 0; overflow: hidden; }";
  return [
    "<!doctype html>",
    '<html lang="en"><head><meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${policy}">`,
    `<style nonce="${nonce}">${fill}</style></head>`,
    `<body><iframe src="${escapeHtml(link)}${escapeHtml(hash)}" title="cdeck console" allow="clipboard-write"></iframe>`,
    `<script nonce="${nonce}">${relay}</script></body></html>`,
  ].join("\n");
}

/** Open a link of the console in the person's browser: a web address, and nothing else a page could name. */
function openLink(message) {
  const url = String(message?.open ?? "");
  if (/^https?:\/\//iu.test(url)) vscode.env.openExternal(vscode.Uri.parse(url));
}

/** The hash of a team's page in the console, as the page's shell reads it: `name` is the session's id, after its machine's when that is another one. */
function sessionHash(name) {
  return `#session/${name.split("/").map(encodeURIComponent).join("/")}`;
}

/**
 * Show the console, in the panel already open or a new one, on a fresh link; `hash` is the page
 * it opens on.
 * @param {{hash?: string}} [options]
 */
async function openConsole({ hash = "" } = {}) {
  let link;
  try {
    link = await state.daemon.mintLink();
  } catch (error) {
    log(`console link: ${error.message}`);
    tell(`Could not open the console: ${error.message}${error.hint ? ` ${error.hint}` : ""}`, "error");
    return;
  }
  if (!state.panel) {
    state.panel = vscode.window.createWebviewPanel(VIEW_TYPE, "cdeck", vscode.ViewColumn.Active, {
      // The frame inherits the webview's sandbox: without this the console's own scripts and
      // forms are refused.
      enableScripts: true,
      retainContextWhenHidden: true,
    });
    state.panel.webview.onDidReceiveMessage(openLink);
    state.panel.onDidDispose(() => {
      state.panel = undefined;
    });
  }
  state.panel.webview.html = consoleHtml(link, randomBytes(16).toString("base64"), hash);
  state.panel.reveal(vscode.ViewColumn.Active);
}

module.exports = { consoleHtml, openConsole, openLink, originOf, sessionHash };
