// The chat in the side bar and in tabs, without a daemon or an editor: which page each shows and how it goes
// elsewhere, what it opens in the editor, what is marked and which chat gets it, and a daemon that is
// away for a while.
//
//   node --test test/extension-chat.test.js

import assert from "node:assert/strict";
import Module, { createRequire } from "node:module";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import { beforeEach, describe, it } from "node:test";

const require = createRequire(import.meta.url);

const LINK = "http://127.0.0.1:34317/__cdeck/app?ticket=abc";
const disposable = () => ({ dispose() {} });
const editor = {};

/** A webview that keeps what the extension says to it; `says` is the page's side. */
function fakeWebview() {
  const webview = {
    html: "",
    options: {},
    told: [],
    onDidReceiveMessage: (listener) => ((webview.says = listener), disposable()),
    postMessage: (message) => webview.told.push(message),
  };
  return webview;
}

class Position {
  constructor(line, character) {
    Object.assign(this, { line, character });
  }
}

const vscode = {
  ViewColumn: { Active: -1, Beside: -2 },
  Position,
  Range: class {
    constructor(start, end) {
      Object.assign(this, { start, end });
    }
  },
  Uri: {
    parse: (value) => value,
    file: (fsPath) => ({ scheme: "file", fsPath }),
    from: (parts) => parts,
  },
  env: { openExternal: async () => {} },
  workspace: {
    fs: {
      stat: async ({ fsPath }) => {
        if (!(fsPath in editor.files)) throw new Error("no such file");
        return {};
      },
      readFile: async ({ fsPath }) => {
        if (!(fsPath in editor.files)) throw new Error("no such file");
        return Buffer.from(editor.files[fsPath]);
      },
    },
  },
  commands: {
    executeCommand: async (name, ...given) => {
      if (name === "cdeck.chat.focus") await openSide();
      else editor.ran.push([name, ...given]);
    },
  },
  window: {
    get activeTextEditor() {
      return editor.active;
    },
    showInformationMessage: async (words) => editor.said.push(words),
    showErrorMessage: async (words) => editor.said.push(words),
    createOutputChannel: () => ({ appendLine() {} }),
    createWebviewPanel: (type, title, column, options) => {
      const tab = {
        type,
        title,
        options,
        visible: true,
        revealed: 0,
        webview: fakeWebview(),
        reveal: () => (tab.revealed += 1),
        onDidDispose: (listener) => ((tab.dispose = listener), disposable()),
      };
      editor.tabs.push(tab);
      return tab;
    },
  },
};

const original = Module._load;
Module._load = (request, parent, isMain) => (request === "vscode" ? vscode : original(request, parent, isMain));

const { closeChats, openInTab, openSession, putMarked, sideChat, wakeChats } = require("../extension/src/chat.js");
const { keptFiles } = require("../extension/src/files.js");
const { state } = require("../extension/src/host.js");

const settled = () =>
  new Promise((done) => {
    setImmediate(done);
  });
const memory = {
  kept: new Map(),
  get: (key, fallback) => memory.kept.get(key) ?? fallback,
  update: (key, value) => memory.kept.set(key, value),
};
/** The editor makes the side bar's chat when it is shown first. */
async function openSide() {
  const view = { webview: fakeWebview(), shown: 0, show: () => (view.shown += 1), onDidDispose: disposable };
  editor.view = view;
  await sideChat(memory).resolveWebviewView(view);
}
const hashOf = ({ webview }) => /<iframe src="[^"#]+(#[^"]*)"/u.exec(webview.html)?.[1];
/** An editor with lines `from` to `to` marked, counted from 0. */
const marking = (from, to, { isDirty = false, scheme = "file" } = {}) => ({
  document: { uri: { scheme, fsPath: "/w/shop/a.rs" }, fileName: "/w/shop/a.rs", isDirty, getText: () => "marked" },
  selection: { isEmpty: false, start: from, end: to },
});

beforeEach(() => {
  Object.assign(editor, { files: {}, ran: [], said: [], tabs: [], view: null, active: null });
  memory.kept.clear();
  Object.assign(state, { panel: undefined, side: undefined, tabs: new Set(), wanted: undefined, marked: null });
  state.daemon = { mintLink: async () => LINK, text: async (path) => editor.piles[path] };
});

describe("the side bar's chat", () => {
  it("opens on the list, then goes where it is sent without a new sign-in, and opens where it was the next time", async () => {
    await openSide();
    assert.equal(hashOf(editor.view), "#alone/sessions");
    editor.view.webview.says({ cdeck: "at", hash: "#sessions" });
    await openSession("lab/s 1");
    assert.deepEqual(editor.view.webview.told, [{ cdeck: "go", hash: "#session/lab/s%201" }]);
    assert.equal(editor.view.shown, 1);
    editor.view.webview.says({ cdeck: "at", hash: "#session/lab/s%201" });
    editor.view.webview.says({ cdeck: "called", title: "Fix the shop" });
    assert.equal(editor.view.description, "Fix the shop");
    editor.view.webview.says({ cdeck: "at", hash: "#sessions" });
    assert.equal(editor.view.description, "", "the list has no session's name");
    editor.view.webview.says({ cdeck: "at", hash: "#session/s2" });
    await openSide();
    assert.equal(hashOf(editor.view), "#alone/session/s2");
  });

  it("is made by the first session that is opened, on that session", async () => {
    await openSession("s1");
    assert.equal(hashOf(editor.view), "#alone/session/s1");
  });

  it("says why there is no page while the daemon is away, and opens it when it answers again", async () => {
    const { mintLink } = state.daemon;
    state.daemon.mintLink = async () => {
      throw Object.assign(new Error("the <daemon> is not running"), { hint: "Start it." });
    };
    await openSession("s1");
    assert.match(editor.view.webview.html, /the &lt;daemon&gt; is not running Start it\./u);
    assert.doesNotMatch(editor.view.webview.html, /<script|<iframe/u);
    state.daemon.mintLink = mintLink;
    wakeChats();
    await settled();
    assert.equal(hashOf(editor.view), "#alone/session/s1");
    const { html } = editor.view.webview;
    wakeChats();
    await settled();
    assert.equal(editor.view.webview.html, html, "a chat that has its page keeps it");
  });

  it("opens every other page in the console", async () => {
    await openSide();
    editor.view.webview.says({ cdeck: "page", hash: "#fleet" });
    await settled();
    assert.equal(editor.tabs[0].type, "cdeck.console");
    assert.equal(hashOf(editor.tabs[0]), "#fleet");
  });
});

describe("a chat in a tab", () => {
  it("shows what the side bar showed, once for each session, under its name, and all go with the window", async () => {
    await openSession("s1");
    await openInTab();
    const [tab] = editor.tabs;
    assert.equal(hashOf(tab), "#alone/session/s1");
    tab.webview.says({ cdeck: "at", hash: "#session/s1" });
    tab.webview.says({ cdeck: "called", title: "Fix the shop" });
    assert.equal(tab.title, "Fix the shop");
    await openInTab();
    assert.deepEqual([editor.tabs.length, tab.revealed], [1, 1]);
    editor.view.webview.says({ cdeck: "at", hash: "#session/s2" });
    await openInTab();
    assert.equal(editor.tabs.length, 2);
    closeChats();
    assert.equal(state.tabs.size, 0);
  });
});

describe("what a session's page opens in the editor", () => {
  const said = async (message) => {
    editor.view.webview.says(message);
    await settled();
    await settled();
    return editor.ran.splice(0);
  };

  it("a file at its line, seen from the session's folder; one that is not here is said", async () => {
    await openSide();
    const here = resolve("/w/shop", "src/a.rs");
    const home = join(homedir(), "notes.md");
    Object.assign(editor.files, { [here]: "", [home]: "" });
    const [[command, uri, options]] = await said({ cdeck: "file", path: "src/a.rs", line: 12, cwd: "/w/shop" });
    assert.deepEqual([command, uri.fsPath, options.selection.start.line], ["vscode.open", here, 11]);
    const [[, whole, plain]] = await said({ cdeck: "file", path: "~/notes.md", line: null, cwd: "/w/shop" });
    assert.deepEqual([whole.fsPath, plain.selection], [home, undefined]);
    assert.deepEqual(await said({ cdeck: "file", path: "gone.rs", line: 1, cwd: "/w/shop" }), []);
    assert.deepEqual(editor.said, ["There is no gone.rs here."]);
  });

  it("a change as a diff of the versions the session kept, against the file itself where it is still the same", async () => {
    await openSide();
    editor.piles = { "sessions/s1/piles/p1": "old", "sessions/s1/piles/p2": "new", "at/lab/sessions/s1/piles/p2": "new" };
    const change = { cdeck: "diff", session: "s1", cwd: "/w/shop", path: "src/a.rs", before: "p1", after: "p2" };
    const here = resolve("/w/shop", "src/a.rs");
    editor.files[here] = "new";
    const [[command, left, right, title]] = await said(change);
    assert.deepEqual([command, right.fsPath, title], ["vscode.diff", here, "a.rs: what the session changed"]);
    assert.equal(left.path, "/src/a.rs", "its name gives the language");
    assert.equal(await keptFiles.provideTextDocumentContent(left), "old");
    editor.files[here] = "newer";
    const [[, , kept]] = await said(change);
    assert.equal(await keptFiles.provideTextDocumentContent(kept), "new", "changed since: the kept version");
    editor.files[here] = "new";
    const [[, made, there]] = await said({ ...change, at: "lab", before: null });
    assert.equal(await keptFiles.provideTextDocumentContent(made), "", "a new file had nothing before");
    assert.equal(there.scheme, left.scheme, "a file of another machine is never one of this disk");
    state.daemon.text = async () => {
      throw new Error("the pile is gone");
    };
    assert.deepEqual(await said(change), []);
    assert.match(editor.said.at(-1), /the pile is gone/u);
  });
});

describe("the marked text", () => {
  it("goes to the session that the chat shows, by path and lines, or word for word where the disk has another text", async () => {
    await openSession("s1");
    editor.view.webview.says({ cdeck: "at", hash: "#session/s1" });
    const put = async (active) => {
      editor.active = active;
      await putMarked();
      return editor.view.webview.told.pop();
    };
    const marked = { cdeck: "put", path: "/w/shop/a.rs", name: "a.rs", lines: [3, 20], text: "marked" };
    assert.deepEqual(await put(marking(new Position(2, 4), new Position(19, 1))), marked);
    assert.deepEqual((await put(marking(new Position(2, 0), new Position(3, 0)))).lines, [3, 3]);
    assert.equal((await put(marking(new Position(2, 0), new Position(3, 1), { isDirty: true }))).path, null);
    assert.equal((await put(marking(new Position(2, 0), new Position(3, 1), { scheme: "untitled" }))).path, null);
    editor.active = null;
    await putMarked();
    assert.match(editor.said.at(-1), /^Mark the text first/u);
  });

  it("waits for the page, and for a session to be chosen when the list is shown, and goes in once", async () => {
    editor.active = marking(new Position(0, 0), new Position(0, 5));
    await putMarked();
    const { webview } = editor.view;
    assert.deepEqual(webview.told, []);
    webview.says({ cdeck: "at", hash: "#sessions" });
    assert.match(editor.said.at(-1), /^Choose the session/u);
    webview.says({ cdeck: "at", hash: "#session/s1" });
    webview.says({ cdeck: "at", hash: "#session/s2" });
    assert.equal(webview.told.length, 1);
  });

  it("goes to a chat's tab that is in sight before the side bar's", async () => {
    await openSession("s1");
    await openInTab();
    const [tab] = editor.tabs;
    tab.webview.says({ cdeck: "at", hash: "#session/s1" });
    editor.view.webview.says({ cdeck: "at", hash: "#session/s1" });
    editor.active = marking(new Position(0, 0), new Position(0, 5));
    await putMarked();
    assert.deepEqual([tab.webview.told.length, editor.view.webview.told.length], [1, 0]);
    tab.visible = false;
    await putMarked();
    assert.deepEqual([tab.webview.told.length, editor.view.webview.told.length], [1, 1]);
  });
});
