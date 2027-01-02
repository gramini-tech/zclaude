// The sessions of this machine in the editor, without a daemon or an editor: what the third item
// says of the teams that wait or work, the order of the Sessions list and where each row goes, a
// question said once in one line and only in the window in front, what each of its buttons sends,
// and a daemon without the list.
//
//   node --test test/extension-sessions.test.js

import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import Module, { createRequire } from "node:module";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { beforeEach, describe, it } from "node:test";

const require = createRequire(import.meta.url);
const root = resolve(fileURLToPath(new URL("..", import.meta.url)));
const scratch = resolve(root, "tmp", "work", "editor", "no-daemon");

/** What the stub editor was asked, and what its prompts answer next. */
const editor = {
  items: [],
  picks: [],
  inputs: [],
  warnings: [],
  infos: [],
  errors: [],
  panels: [],
  folders: [],
  settings: {},
  answers: {},
  link: "http://127.0.0.1:34317/__cdeck/app?ticket=abc_DEF-123",
};
const disposable = () => ({ dispose() {} });

/** A status bar item as the extension uses it, counting each redraw. */
function statusItem(alignment, priority) {
  let text = "";
  let tooltip = null;
  const item = {
    alignment,
    priority,
    name: "",
    writes: 0,
    shown: false,
    backgroundColor: undefined,
    command: undefined,
    get text() {
      return text;
    },
    set text(value) {
      item.writes += 1;
      text = value;
    },
    get tooltip() {
      return tooltip;
    },
    set tooltip(value) {
      item.writes += 1;
      tooltip = value;
    },
    show() {
      item.writes += 1;
      item.shown = true;
    },
    hide() {
      item.writes += 1;
      item.shown = false;
    },
    dispose() {},
  };
  editor.items.push(item);
  return item;
}

/** The side bar's view as the editor hands it to the extension. */
function sideView() {
  const view = {
    webview: { html: "", options: {}, onDidReceiveMessage: () => disposable(), postMessage() {} },
    show() {},
    onDidDispose: () => disposable(),
  };
  editor.panels.push(view);
  return view;
}
const chatSide = () => sideChat({ get: (_key, fallback) => fallback, update: () => {} });

const vscode = {
  StatusBarAlignment: { Left: 1, Right: 2 },
  ViewColumn: { Active: -1 },
  extensions: { getExtension: () => null },
  MarkdownString: class {
    constructor(value) {
      this.value = value;
    }
  },
  ThemeColor: class {
    constructor(id) {
      this.id = id;
    }
  },
  ProgressLocation: { Notification: 15 },
  Uri: { parse: (value) => ({ toString: () => value }) },
  workspace: {
    get workspaceFolders() {
      return editor.folders.map((path) => ({ name: path, uri: { fsPath: path } }));
    },
    onDidChangeConfiguration: () => disposable(),
    registerTextDocumentContentProvider: () => disposable(),
    getConfiguration: () => ({ get: (key, fallback) => editor.settings[key] ?? fallback, inspect: () => ({}) }),
  },
  commands: {
    registerCommand: () => disposable(),
    // The editor makes the side bar's chat when it is shown first.
    executeCommand: async (name) => {
      if (name === "cdeck.chat.focus") await chatSide().resolveWebviewView(sideView());
    },
  },
  window: {
    state: { focused: true },
    onDidChangeWindowState: () => disposable(),
    registerWebviewViewProvider: () => disposable(),
    createStatusBarItem: statusItem,
    createOutputChannel: () => ({ appendLine() {}, show() {}, dispose() {} }),
    withProgress: (_options, task) => task(),
    showQuickPick: async (choices, options) => {
      editor.picks.push({ choices, options });
      return editor.answers.pick?.(choices, options) ?? null;
    },
    showInputBox: async (options) => {
      editor.inputs.push(options);
      return editor.answers.input ?? null;
    },
    showWarningMessage: async (text, options, ...items) => {
      editor.warnings.push({ text, options, items });
      return editor.answers.warning?.(...items) ?? null;
    },
    showInformationMessage: async (text, ...items) => {
      editor.infos.push({ text, items });
      return editor.answers.info?.(...items) ?? null;
    },
    showErrorMessage: async (text) => {
      editor.errors.push(text);
      return null;
    },
    createWebviewPanel: (type, title, column, options) => {
      const panel = {
        type,
        title,
        column,
        options,
        webview: { html: "", onDidReceiveMessage: () => disposable() },
        reveal() {},
        onDidDispose: () => disposable(),
        dispose() {},
      };
      editor.panels.push(panel);
      return panel;
    },
  },
};

const original = Module._load;
Module._load = (request, parent, isMain) => (request === "vscode" ? vscode : original(request, parent, isMain));

const { ApiError } = require("../extension/src/api.js");
const { paintTeams, refresh, showProblem } = require("../extension/src/bar.js");
const { sideChat } = require("../extension/src/chat.js");
const { outageOver, sayOutage, state } = require("../extension/src/host.js");
const { PROBLEMS } = require("../extension/src/hover.js");
const { askQuestions, sessions } = require("../extension/src/sessions.js");
const { hoverOf, itemText, pickRows, questionOf, questionsOf, tallyOf } = require("../extension/src/teams.js");

const NOW = Date.parse("2026-12-25T10:00:00Z");
const MINUTE = 60_000;
const HEX_ID = /^[0-9a-f]{32}$/u;

/** A session as `GET machines` lists it. */
function row(
  id,
  { state = "idle", title = id, asks = [], at = NOW, cwd = `/work/${id}`, place = "terminal", parent = null } = {},
) {
  return {
    opened: { id, root: parent ?? id, parent, cwd, harness: "a-harness", profile: null, tier: null },
    now: { state, title, asks, last: "", at_ms: at, children: 0, open: 0, closed: 0 },
    live: state !== "closed",
    place,
  };
}

/** A permission, waiting since \`at\`. */
function permit(id, at, labels = ["Allow once", "Allow for this session"]) {
  return {
    id,
    from: "s",
    title: "Run the tests?",
    why: [{ kind: "code", text: "cargo test", lang: "sh" }],
    words: "```sh\ncargo test\n```",
    want: { kind: "permit", grants: labels.map((label) => ({ label, what: "cargo test", scope: "once" })) },
    recommended: { allow: 0 },
    undoable: true,
    stops: "all",
    at_ms: at,
  };
}

/** A form of one choice field. */
function form(id, options, { many = false, free = false, recommended } = {}) {
  return {
    id,
    from: "s",
    title: "Which way?",
    why: [],
    words: "",
    want: {
      kind: "form",
      fields: [{ key: "way", label: "Way", is: { kind: "choice", options, many, free }, required: true }],
    },
    recommended: recommended === undefined ? {} : { way: recommended },
    undoable: true,
    stops: "all",
    at_ms: NOW - MINUTE,
  };
}

const OPTIONS = [
  { value: "a", label: "Option A" },
  { value: "b", label: "Option B" },
];

/** A daemon that answers from a table and records each call. */
function fakeDaemon(answers = {}) {
  const calls = [];
  const answer = (key) => {
    const reply = answers[key];
    if (reply instanceof Error) throw reply;
    return reply;
  };
  const call = async (method, path, body) => {
    calls.push({ method, path, body });
    return answer(`${method} ${path}`) ?? { taken: true };
  };
  return {
    calls,
    lacksApi: async () => false,
    get: async (path) => answer(path) ?? (path === "profiles" ? [] : {}),
    call,
    post: (path, body) => call("POST", path, body),
    mintLink: async () => editor.link,
  };
}

const frameOf = (panel) => /<iframe src="([^"]+)"/u.exec(panel.webview.html)[1];
const policyOf = (panel) => /Content-Security-Policy" content="([^"]+)"/u.exec(panel.webview.html)[1];
const noRoute = () => new ApiError("refused", "no such route", { status: 404 });
/** A daemon that lists these teams. */
const withTeams = (rows) =>
  (state.daemon = fakeDaemon({ machines: { api: 1, machines: [{ me: true, is: { teams: rows } }, { is: null }] } }));

beforeEach(() => {
  Object.assign(editor, {
    items: [],
    picks: [],
    inputs: [],
    warnings: [],
    infos: [],
    errors: [],
    panels: [],
    folders: ["/work/w2"],
    settings: {},
    answers: {},
  });
  vscode.window.state.focused = true;
  // The account item too: a refresh that has none does nothing, so a test run alone would pass for nothing.
  Object.assign(state, {
    item: statusItem(1, 100),
    view: null,
    asked: new Map(),
    teams: null,
    panel: undefined,
    side: undefined,
    wanted: undefined,
    outageSaid: false,
    teamsItem: statusItem(1, 98),
  });
  state.daemon = fakeDaemon();
});

describe("a daemon that goes away", () => {
  it("shows in the bar at once, and in a notice only when it stays away or a command needed it", (context) => {
    context.mock.timers.enable({ apis: ["setTimeout"] });
    const gone = new ApiError("notRunning", "the cdeck daemon is not running", { hint: "Start it." });
    const said = () => editor.infos.filter(({ text }) => /daemon is not running/u.test(text)).length;
    showProblem(PROBLEMS.down, gone);
    assert.match(state.item.text, /warning/u);
    context.mock.timers.tick(10_000);
    outageOver();
    context.mock.timers.tick(60_000);
    assert.equal(said(), 0, "an update's restart is no outage");

    showProblem(PROBLEMS.down, gone);
    showProblem(PROBLEMS.down, gone);
    context.mock.timers.tick(15_000);
    assert.equal(said(), 1, "it stayed away: said once");
    outageOver();

    showProblem(PROBLEMS.down, gone);
    sayOutage(gone);
    assert.equal(said(), 2, "a command that could not run says so now");
    context.mock.timers.tick(60_000);
    assert.equal(said(), 2);
    outageOver();
  });
});

describe("the third item", () => {
  const asks = [
    row("a", { asks: [permit("a1", NOW - 9 * MINUTE)] }),
    row("b", { parent: "c", asks: [permit("b1", NOW - 2 * MINUTE)] }),
    row("c", { title: "the lead" }),
    row("e"),
    row("f", { state: "closed" }),
  ];
  const works = [row("d", { state: "working", at: NOW - MINUTE }), row("g", { state: "working" })];

  it("counts the teams that wait, a member for its root, and says so in the error colour; else those that work; nothing while neither does", () => {
    const item = state.teamsItem;
    paintTeams(asks);
    assert.equal(item.text, "$(question) 2", "a, and the lead of b");
    assert.equal(item.backgroundColor?.id, "statusBarItem.errorBackground");
    assert.equal(item.shown, true);
    const hover = item.tooltip.value;
    assert.match(
      hover,
      /<b>2 teams wait for an answer<\/b><br>a <small><span style="color:var\(--vscode-descriptionForeground\);">a<\/span><\/small><br>the lead <small>/u,
    );
    assert.match(hover, /Click to open the team that has waited longest\./u);
    const { command, arguments: opens } = item.command;
    assert.deepEqual([command, opens], ["cdeck.sessions", ["a"]], "one click opens the longest wait");
    const { writes } = item;
    paintTeams(asks);
    assert.equal(item.writes, writes, "an unchanged refresh redraws nothing");

    paintTeams(works);
    assert.equal(item.text, "$(sync~spin) 2");
    assert.equal(item.backgroundColor, undefined);
    assert.equal(item.command, "cdeck.sessions", "no wait: the list");
    assert.match(item.tooltip.value, /<b>2 teams work<\/b><br>g <small>[^]*<br>d <small>/u, "the last active first");
    assert.doesNotMatch(item.tooltip.value, /Click to open the team that has waited longest/u);
    paintTeams([...works, ...asks]);
    assert.equal(item.text, "$(question) 2", "a wait comes before work");

    paintTeams([row("e")]);
    assert.equal(item.shown, false);
    paintTeams([]);
    assert.equal(item.shown, false);
    paintTeams(null);
    assert.equal(item.shown, false, "a daemon without the list");
    assert.equal(itemText(tallyOf(null)), null);
  });

  it("is made at activation off screen, behind the account and mode items, and the Sessions command is registered", () => {
    const saved = process.env.CDECK_HOME;
    // No daemon record is there, so the follower says the daemon is down and waits; nothing else is asked.
    mkdirSync(scratch, { recursive: true });
    process.env.CDECK_HOME = scratch;
    let extension;
    try {
      extension = require("../extension/src/extension.js");
      extension.activate({ subscriptions: [] });
    } finally {
      process.env.CDECK_HOME = saved;
    }
    try {
      // The last three: the refresh tests' own item may be there already.
      const last = editor.items.slice(-3);
      const [account, mode, teams] = last;
      assert.deepEqual([account.priority, mode.priority, teams.priority], [100, 99, 98]);
      assert.equal(teams.name, "cdeck sessions");
      assert.equal(teams.shown, false, "nothing waits or works");
      assert.equal(account.shown, true, "the account item is on screen whatever happens");
    } finally {
      extension.deactivate();
    }
  });
});

describe("the Sessions list", () => {
  const rows = [
    row("w1", { cwd: "/elsewhere/w1", asks: [permit("w1a", NOW - 5 * MINUTE)] }),
    row("w2", { asks: [permit("w2a", NOW - MINUTE)] }),
    row("k1", { state: "working", cwd: "/elsewhere/k1", at: NOW - MINUTE }),
    row("k2", { state: "working", cwd: "/work/w2", at: NOW - 10 * MINUTE }),
    row("i1", { cwd: "/work/w2", at: NOW - 120 * MINUTE }),
    row("i2", { cwd: "/elsewhere/i2", at: NOW - 60 * MINUTE }),
    row("f", { state: "failed", cwd: "/elsewhere/f", at: NOW - 30 * MINUTE }),
    row("c", { state: "closed", cwd: "/elsewhere/c", at: NOW - 180 * MINUTE }),
  ];
  const ids = (items) => items.filter((one) => one.kind !== -1).map((one) => one.id ?? one.action);

  it("lists the teams that wait first, then those that work, then the rest and the ended by last activity, this folder first in each, then a new session", () => {
    const items = pickRows({ rows, folder: "/work/w2", now: NOW });
    assert.deepEqual(ids(items), ["w2", "w1", "k2", "k1", "i1", "f", "i2", "c", "new"]);
    assert.deepEqual(
      items.filter((one) => one.kind === -1).map((one) => one.label),
      ["Waiting for an answer (2)", "Working (2)", "Other sessions (3)", "Ended (1)"],
    );
    const [w2, w1, k2, , i1] = items.filter((one) => one.id);
    assert.equal(w2.label, "$(question) w2");
    assert.equal(w2.description, "w2   waiting for 1 min");
    assert.equal(w1.description, "w1   waiting for 5 min");
    assert.equal(k2.description, "w2   working, 10 min ago");
    assert.equal(i1.label, "$(blank) i1");
    assert.equal(i1.description, "w2   idle, 2 h ago", "the project, not the session");
    assert.equal(w1.detail, "/elsewhere/w1");
    assert.equal(items.at(-1).label, "$(add) New session in this folder");
    assert.equal(items.at(-1).description, "this folder");
    assert.deepEqual(
      ids(pickRows({ rows, folder: "/elsewhere/k1", now: NOW })),
      ["w1", "w2", "k1", "k2", "f", "i2", "i1", "c", "new"],
      "another folder's teams come first in each section",
    );
  });

  it("opens the chosen team's page in the chat, on a link that carries the hash under the same policy", async () => {
    withTeams(rows);
    editor.answers.pick = (items) => items.find((one) => one.id === "w1");
    await sessions();
    const [panel] = editor.panels;
    assert.match(editor.picks[0].options.placeHolder, /Open a team/u);
    assert.equal(frameOf(panel), `${editor.link}#alone/session/w1`);
    const policy = policyOf(panel);
    const nonce = /nonce-([^']+)/u.exec(policy)[1];
    assert.equal(
      policy,
      `default-src 'none'; frame-src http://127.0.0.1:34317; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}'`,
    );
    editor.answers.pick = () => null;
    await sessions("c");
    assert.equal(editor.picks.length, 1, "the item's click opens the team with no list");
    assert.equal(frameOf(editor.panels[0]), `${editor.link}#alone/session/c`, "the same chat, on a fresh link");
  });

  it("starts a session with a fresh id in the folder chosen, then opens its page", async () => {
    withTeams([]);
    editor.folders = ["/work/one", "/work/two"];
    editor.answers.pick = (items) =>
      items.some((one) => one.action) ? items.find((one) => one.action === "new") : items[1];
    await sessions();
    assert.equal(editor.picks[1].options.placeHolder, "Which folder does the new session work in?");
    assert.equal(editor.picks[1].choices[1].label, "two");
    const [{ method, path, body }] = state.daemon.calls;
    assert.deepEqual([method, path], ["POST", "start"]);
    assert.deepEqual([HEX_ID.test(body.id), body.ground.project, body.at], [true, "/work/two", ""]);
    assert.equal(frameOf(editor.panels[0]), `${editor.link}#alone/session/${body.id}`);
    editor.answers.pick = () => null;
    await sessions();
    assert.equal(state.daemon.calls.length, 1, "a cancel at the list sends nothing");
  });

  it("asks which machine when several are reached, this one first and then the one with the most room, and opens the page there", async () => {
    const machine = (id, more) => ({ id, label: id, me: false, up: true, is: { teams: [], room: 2 }, ...more });
    const machines = [machine("slow"), machine("away", { up: false }), machine("mac", { me: true }), machine("lab")];
    machines[3].is.gpus = [{ name: "A6000", memory: { free: 9 * 2 ** 30, total: 48 * 2 ** 30 } }];
    state.daemon = fakeDaemon({
      machines: { api: 1, most_room: "lab", machines },
      "POST start": { at: { id: "lab", label: "lab" }, note: "lab works without 1 commit" },
    });
    editor.answers.pick = (items) => items.find((one) => one.action === "new") ?? items.find((one) => one.at === "lab");
    await sessions();
    const { choices } = editor.picks.at(-1);
    assert.deepEqual(
      choices.map((one) => [one.label, one.description, one.at]),
      [
        ["mac (this machine)", "room for 2 more teams", ""],
        ["lab", "the most room: room for 2 more teams, A6000 with 9 of 48 GB free", "lab"],
        ["slow", "room for 2 more teams", "slow"],
      ],
    );
    const [{ path, body }] = state.daemon.calls;
    assert.deepEqual([path, body.at], ["start", "lab"]);
    assert.equal(frameOf(editor.panels[0]), `${editor.link}#alone/session/lab/${body.id}`);
    assert.match(editor.infos.at(-1).text, /lab works without 1 commit/u);
    editor.answers.pick = (items) => items.find((one) => one.action === "new");
    await sessions();
    assert.equal(state.daemon.calls.length, 1, "a cancel at the machines sends nothing");
  });

  it("asks for a path when no folder is open", async () => {
    withTeams([]);
    editor.folders = [];
    editor.answers.pick = (items) => items.find((one) => one.action === "new");
    editor.answers.input = "/somewhere/else";
    await sessions();
    assert.deepEqual(state.daemon.calls[0].body.ground, { is: "known", project: "/somewhere/else" });
  });

  it("a daemon without the list: a refresh hides the item, the command opens nothing and says nothing", async () => {
    state.daemon = fakeDaemon({ machines: noRoute() });
    await refresh();
    assert.equal(state.teamsItem.shown, false);
    await sessions();
    assert.deepEqual(
      [editor.picks, editor.infos, editor.warnings, editor.errors, editor.panels, state.daemon.calls],
      [[], [], [], [], [], []],
    );
  });
});

describe("a question in the editor", () => {
  const asked = (rows) => questionsOf(rows).map((one) => one.ask.id);

  it("is said once for each ask, in one line that holds nothing up, the longest wait first, and only in the window in front", async () => {
    const rows = [
      row("a", { asks: [permit("a1", NOW - 2 * MINUTE)] }),
      row("b", { asks: [permit("b1", NOW - 5 * MINUTE), form("b2", OPTIONS)] }),
    ];
    assert.deepEqual(asked(rows), ["b1", "a1", "b2"]);
    vscode.window.state.focused = false;
    await askQuestions(rows);
    assert.deepEqual(editor.infos, [], "a window behind says nothing");
    vscode.window.state.focused = true;
    // No message is answered: none of them waits for another.
    editor.answers.info = () => new Promise(() => {});
    askQuestions(rows);
    askQuestions(rows);
    assert.deepEqual(
      editor.infos.map((one) => one.text),
      ["b asks: Run the tests? · cargo test", "a asks: Run the tests? · cargo test", "b asks: Which way?"],
      "each once",
    );
    assert.deepEqual(editor.warnings, [], "and never a dialog over the code");
    editor.answers = {};
    // A listing that leaves a question out for a moment (a long log still being read) does not get it said again.
    editor.infos.length = 0;
    await askQuestions([rows[0], row("b")]);
    await askQuestions(rows);
    assert.deepEqual(editor.infos, []);
    await askQuestions([row("a", { asks: [permit("a2", NOW)] }), rows[1]]);
    assert.equal(editor.infos.length, 1, "a new ask on a team still listed; nothing more for b's, which came back");
    await askQuestions([]);
    editor.infos.length = 0;
    await askQuestions(rows);
    assert.equal(editor.infos.length, 3, "a team gone from the list is forgotten with its asks");
  });

  it("is not said here for a session opened in an editor, which asks in its own window there", () => {
    const inEditor = row("a", { place: "editor", asks: [permit("a1", NOW)] });
    const inTerminal = row("b", { asks: [permit("b1", NOW)] });
    assert.deepEqual(asked([inEditor, inTerminal]), ["b1"]);
    assert.match(hoverOf(tallyOf([])), /Click to choose a team\./u);
  });

  it("sends nothing when it is dismissed, and is not said again", async () => {
    await askQuestions([row("a", { asks: [permit("a1", NOW)] })]);
    assert.equal(editor.infos.length, 1);
    assert.deepEqual(state.daemon.calls, []);
  });

  it("sends the first grant of a permission or a refusal, as an order from the editor; Open sends nothing", async () => {
    // Both buttons read alike: a button comes back as the object that was given.
    editor.answers.info = (...items) => items[0];
    await askQuestions([row("a", { asks: [permit("a1", NOW, ["Deny", "Allow for this session"])] })]);
    assert.deepEqual(
      editor.infos[0].items.map((one) => one.title),
      ["Deny", "Deny", "Open"],
      "what holds longer is given on the page, which says how far it goes",
    );
    const [{ method, path, body }] = state.daemon.calls;
    assert.deepEqual([method, path], ["POST", "sessions/a/orders"]);
    assert.deepEqual(
      [body, HEX_ID.test(body.id)],
      [{ id: body.id, at: "editor", ask: "a1", do: "answer", value: { allow: 0 } }, true],
    );
    editor.answers.info = (...items) => items[1];
    await askQuestions([row("b", { asks: [permit("b1", NOW)] })]);
    assert.deepEqual(state.daemon.calls[1].body.value, { deny: "" });
    editor.answers.info = (...items) => items[2];
    await askQuestions([row("c", { asks: [permit("c1", NOW)] })]);
    assert.equal(state.daemon.calls.length, 2, "Open sends nothing");
    assert.equal(frameOf(editor.panels[0]), `${editor.link}#alone/session/c`);
  });

  it("says the sentence that asks, out of a long question, without its Markdown", async () => {
    const title =
      "The tea shop's page is **ready** (`shop.html`):\n- **Tins:** six kinds\n- **Bags:** ten kinds\n\nShall I put `shop.html` **online**? It takes a minute.";
    await askQuestions([row("a", { asks: [{ ...form("a1", OPTIONS), title }] })]);
    assert.equal(editor.infos[0].text, "a asks: Shall I put shop.html online?");
    await askQuestions([row("c", { asks: [{ ...form("c1", OPTIONS), title: "- **Name** the `branch`" }] })]);
    assert.equal(editor.infos[1].text, "c asks: Name the branch");
  });

  it("lets nobody allow what the line does not show in full: the page does", async () => {
    const long = { ...permit("a1", NOW), words: `\`\`\`sh\n${"rm -r build && ".repeat(20)}\n\`\`\`` };
    editor.answers.info = (...items) => items[0];
    await askQuestions([row("a", { asks: [long] })]);
    const [{ text, items }] = editor.infos;
    assert.equal(text, "a asks: Run the tests?");
    assert.deepEqual(
      items.map((one) => one.title),
      ["Answer"],
    );
    assert.deepEqual(state.daemon.calls, []);
    assert.equal(frameOf(editor.panels[0]), `${editor.link}#alone/session/a`);
  });

  it("answers a member's question on the member, and opens its root's page", async () => {
    editor.answers.info = (...items) => items[2];
    await askQuestions([row("lead"), row("kid", { parent: "lead", asks: [permit("k1", NOW)] })]);
    assert.equal(editor.infos[0].text, "lead (a member) asks: Run the tests? · cargo test");
    assert.equal(frameOf(editor.panels[0]), `${editor.link}#alone/session/lead`);
    editor.answers.info = (...items) => items[0];
    await askQuestions([row("lead"), row("kid", { parent: "lead", asks: [permit("k2", NOW)] })]);
    assert.equal(state.daemon.calls[0].path, "sessions/kid/orders");
  });

  it("offers the options of a form that is one choice among a few, the recommended one marked; any other question only its page", async () => {
    const four = [...OPTIONS, { value: "c", label: "Option C" }, { value: "d", label: "Option D" }];
    const rows = [
      row("one", { asks: [form("f1", OPTIONS, { recommended: "b" })] }),
      row("many", { asks: [form("f2", OPTIONS, { many: true })] }),
      row("free", { asks: [form("f3", OPTIONS, { free: true })] }),
      row("four", { asks: [form("f4", four)] }),
      row("text", { asks: [{ ...permit("f5", NOW), want: { kind: "text" }, recommended: "because" }] }),
    ];
    editor.answers.info = (...items) => (items.length > 1 ? items[1] : null);
    await askQuestions(rows);
    const offered = Object.fromEntries(editor.infos.map((one) => [one.text.split(" ", 1)[0], one.items]));
    assert.deepEqual(
      ["one", "many", "free", "four", "text"].map((name) => offered[name].map((item) => item.title)),
      [["Answer", "Option A", "Option B (recommended)"], ["Answer"], ["Answer"], ["Answer"], ["Answer"]],
    );
    assert.deepEqual(
      state.daemon.calls.map((one) => [one.path, one.body.value]),
      [["sessions/one/orders", { way: "a" }]],
    );
  });

  it("is turned off by cdeck.askInEditor; the item still counts the teams", async () => {
    editor.settings.askInEditor = false;
    await askQuestions([row("a", { asks: [permit("a1", NOW)] })]);
    assert.deepEqual(editor.infos, []);
    paintTeams([row("a", { asks: [permit("a1", NOW)] })]);
    assert.equal(state.teamsItem.text, "$(question) 1");
    editor.settings = {};
    await askQuestions([row("a", { asks: [permit("a1", NOW)] })]);
    assert.equal(editor.infos.length, 1, "back on, it is said");
  });

  it("says quietly when the daemon says the answer was already given, or the question is gone", async () => {
    const answered = Object.assign(new ApiError("refused", "a1 was already answered", { status: 409 }), {});
    state.daemon = fakeDaemon({ "POST sessions/a/orders": answered });
    editor.answers.info = (...items) => items[0];
    await askQuestions([row("a", { asks: [permit("a1", NOW)] })]);
    assert.equal(editor.infos.at(-1).text, 'cdeck: "Run the tests?": a1 was already answered.');
    assert.deepEqual(editor.errors, []);
    state.daemon = fakeDaemon({
      "POST sessions/c/orders": new ApiError("refused", "this harness cannot be answered there", { status: 400 }),
    });
    await askQuestions([row("c", { asks: [permit("c1", NOW)] })]);
    assert.match(editor.errors.at(-1), /Could not answer "Run the tests\?": this harness cannot be answered there/u);
  });
});

describe("another machine's teams", () => {
  const lab = (up = true) => ({ id: "m2", label: "lab", up, seen_ms: NOW - 120 * MINUTE });

  it("are counted, named with their machine, opened and answered there", async () => {
    const there = { ...row("a", { asks: [permit("p", NOW - MINUTE)], cwd: "/w/shop" }), at: lab() };
    editor.answers.info = (...items) => items[0];
    withTeams([row("b", { state: "working" }), there]);
    await refresh();
    assert.equal(state.teamsItem.text, "$(question) 1");
    assert.deepEqual(state.teamsItem.command.arguments, ["m2/a"]);
    assert.equal(state.daemon.calls[0].path, "at/m2/sessions/a/orders");
    const first = pickRows({ rows: [there], folder: "/w/shop", now: NOW }).find((one) => one.id);
    assert.match(first.description, /^lab · shop/u);
    const [question] = questionsOf([there]);
    assert.match(questionOf(question).text, /^lab · shop asks: Run the tests\?/u);
    await sessions("m2/a");
    assert.match(frameOf(editor.panels[0]), /#alone\/session\/m2\/a$/u);
  });

  it("wait for nobody while their machine is not reached, and say since when", () => {
    const rows = [{ ...row("a", { state: "waiting", asks: [permit("p", NOW)] }), at: lab(false) }];
    assert.equal(itemText(tallyOf(rows)), null);
    assert.equal(questionsOf(rows).length, 0);
    const first = pickRows({ rows, folder: null, now: NOW }).find((one) => one.id);
    assert.match(first.description, /its machine is not reached, last seen 2 h ago/u);
  });
});
