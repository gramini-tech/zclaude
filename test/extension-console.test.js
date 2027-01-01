// The extension's lock and console pieces, without a daemon or an editor: the words of each
// kind of lock, the menu and hover that carry them, the lock and unlock commands (what they
// ask and what they send), and the console panel's page and policy.
//
//   node --test test/extension-console.test.js

import assert from "node:assert/strict";
import Module, { createRequire } from "node:module";
import { beforeEach, describe, it } from "node:test";

const require = createRequire(import.meta.url);

/** What the stub editor was asked, and what its prompts answer next. */
const editor = { quickPicks: [], inputs: [], warnings: [], messages: [], panels: [], opened: [], answers: {} };
const disposable = () => ({ dispose() {} });

const vscode = {
  ViewColumn: { Active: -1 },
  Uri: { parse: (value) => value },
  env: {
    openExternal: async (url) => {
      editor.opened.push(url);
    },
  },
  extensions: { getExtension: () => null },
  MarkdownString: class {
    constructor(value) {
      this.value = value;
    }
  },
  workspace: { getConfiguration: () => ({ get: (_key, fallback) => fallback }), workspaceFolders: [] },
  commands: { registerCommand: () => disposable(), executeCommand: async () => {} },
  window: {
    state: { focused: true },
    showQuickPick: async (choices, options) => {
      editor.quickPicks.push({ choices, options });
      return editor.answers.pick?.(choices, options) ?? null;
    },
    showInputBox: async (options) => {
      editor.inputs.push(options);
      return editor.answers.input;
    },
    showWarningMessage: async (text, options, ...actions) => {
      editor.warnings.push({ text, options, actions });
      return editor.answers.warning ?? null;
    },
    showInformationMessage: async (text) => {
      editor.messages.push(text);
      return null;
    },
    showErrorMessage: async (text) => {
      editor.messages.push(text);
      return null;
    },
    createOutputChannel: () => ({ appendLine() {}, show() {}, dispose() {} }),
    createWebviewPanel: (type, title, column, options) => {
      const panel = {
        type,
        title,
        column,
        options,
        webview: {
          html: "",
          onDidReceiveMessage(listener) {
            panel.says = listener;
            return disposable();
          },
        },
        revealed: 0,
        disposed: false,
        reveal() {
          panel.revealed += 1;
        },
        onDidDispose(listener) {
          panel.dispose = () => {
            panel.disposed = true;
            listener();
          };
          return disposable();
        },
      };
      editor.panels.push(panel);
      return panel;
    },
  },
};

const original = Module._load;
Module._load = (request, parent, isMain) => (request === "vscode" ? vscode : original(request, parent, isMain));

const {
  durations,
  isManual,
  lockBody,
  lockText,
  lockedLine,
  unlockQuestion,
  untilTomorrow,
} = require("../extension/src/lock.js");
const { ACTIONS, quickPickItems } = require("../extension/src/menu.js");
const { hoverPanel } = require("../extension/src/hover.js");
const { lockAccount, setRoles, setRolesMode, unlockAccount } = require("../extension/src/profiles.js");
const { assignable, modeChoices, rolesText, roleChoices } = require("../extension/src/roles.js");
const { frameHtml, originOf } = require("../extension/src/frame.js");
const { openConsole } = require("../extension/src/panel.js");
const { state } = require("../extension/src/host.js");
const { askSignIns } = require("../extension/src/notices.js");
const { clock } = require("../extension/src/usage.js");

const NOW = new Date(2026, 11, 20, 10, 0).getTime();
const HOUR = 3_600_000;
const at = `${clock(NOW + HOUR, NOW)} (in 1h)`;

describe("what each lock says", () => {
  it("names who set it, why, and when it ends", () => {
    assert.equal(lockText(null, NOW), "");
    assert.equal(
      lockText({ source: "manual", until: NOW + HOUR, why: "Claude Desktop work" }, NOW),
      `Locked by you (Claude Desktop work), until ${at}.`,
    );
    assert.equal(lockText({ source: "manual", until: null, why: null }, NOW), "Locked by you, until you unlock it.");
    assert.equal(
      lockText({ source: "auth", until: null, why: null }, NOW),
      "Locked: login expired. It comes back when it is signed in again.",
    );
    assert.equal(
      lockText({ source: "penalty", until: NOW + HOUR, why: "rate limited by Anthropic" }, NOW),
      `Sitting out after errors until ${at}: rate limited by Anthropic.`,
    );
  });

  it("lets the person lift only the lock the person set", () => {
    assert.equal(isManual({ source: "manual" }), true);
    assert.equal(isManual({}), true);
    assert.equal(isManual({ source: "penalty" }), false);
    assert.equal(isManual(null), false);
  });

  it("offers four durations, the last ending tomorrow at six, and sends no note that is blank", () => {
    const offered = durations(NOW);
    assert.deepEqual(
      offered.map((one) => one.forMs),
      [null, HOUR, 4 * HOUR, untilTomorrow(NOW)],
    );
    const morning = new Date(NOW + untilTomorrow(NOW));
    assert.deepEqual([morning.getDate(), morning.getHours()], [21, 6]);
    assert.match(offered[3].label, /^Until tomorrow \(/u);
    assert.deepEqual(lockBody(null, "  "), {});
    assert.deepEqual(lockBody(4 * HOUR, " desktop "), { forMs: 4 * HOUR, why: "desktop" });
    assert.equal(lockedLine("work", { until: null }, NOW), "work is locked until you unlock it.");
    assert.equal(lockedLine("work", { until: NOW + HOUR }, NOW), `work is locked until ${clock(NOW + HOUR, NOW)}.`);
    assert.equal(
      unlockQuestion("work"),
      'Unlock "work"? It goes back into contention, and new work can be placed on it.',
    );
  });
});

const ENTRIES = [
  { name: "claude", signedIn: true, locked: null },
  { name: "work", signedIn: true, locked: { source: "manual", until: null, why: "web" } },
  { name: "side", signedIn: true, locked: { source: "penalty", until: NOW + HOUR, why: "rate limited" } },
  { name: "ml", primary: false },
];

describe("the menu and the hover carry the padlock", () => {
  it("marks a locked account in the menu and offers lock and unlock rows only when one applies", () => {
    const items = quickPickItems({ entries: ENTRIES });
    const work = items.find((one) => one.name === "work");
    assert.match(work.description, /^\$\(lock\) locked/u);
    assert.doesNotMatch(items.find((one) => one.name === "claude").description, /lock/u);
    const actions = new Set(items.map((one) => one.action));
    assert.ok(actions.has(ACTIONS.lock));
    assert.ok(actions.has(ACTIONS.unlock));
    assert.ok(actions.has(ACTIONS.console));
    const locked = [{ name: "work", locked: { source: "auth" } }];
    const nothing = new Set(quickPickItems({ entries: locked }).map((one) => one.action));
    assert.ok(!nothing.has(ACTIONS.lock), "every account is locked already");
    assert.ok(!nothing.has(ACTIONS.unlock), "and none by the person");
  });

  it("puts one padlock on each account: open to lock it, closed with why, lifted by a click only when the person set it", () => {
    const hover = hoverPanel({ entries: ENTRIES, now: NOW });
    const padlock = (command, name) =>
      new RegExp(
        `command:cdeck\\.${command}\\?%5B%22${name}%22%5D" title="([^"]*)">(?:<small><span[^>]*>)?<span class="codicon codicon-(lock|unlock)"`,
        "u",
      ).exec(hover);
    assert.equal(padlock("lock", "claude")[2], "unlock");
    const [, why, closed] = padlock("unlock", "work");
    assert.equal(closed, "lock");
    assert.equal(why, "Locked by you (web), until you unlock it. Click to unlock.");
    assert.equal(padlock("unlock", "side"), null, "cdeck's own lock is not the person's to lift");
    assert.match(hover, /codicon-lock" title="Sitting out after errors until .+ \(in 1h\): rate limited\."/u);
    assert.equal(padlock("lock", "ml"), null, "a server of your own has no account to lock");
  });
});

/** A daemon that records each call and answers from a table. */
function fakeDaemon(answers = {}) {
  const calls = [];
  const daemon = {
    calls,
    lacksApi: async () => false,
    get: async (path) => answers[path] ?? (path === "profiles" ? ENTRIES : {}),
    call: async (method, path, body) => {
      calls.push({ method, path, body });
      const reply = answers[`${method} ${path}`];
      if (reply instanceof Error) throw reply;
      return reply ?? {};
    },
    mintLink: async () => answers.link,
  };
  return daemon;
}

beforeEach(() => {
  Object.assign(editor, { quickPicks: [], inputs: [], warnings: [], messages: [], panels: [], answers: {} });
  state.panel = undefined;
  state.daemon = fakeDaemon();
});

describe("locking from the editor", () => {
  it("asks which account (when no link named one), for how long and why, then sends one write and says when it ends", async () => {
    state.daemon = fakeDaemon({ "POST profiles/claude/lock": { name: "claude", locked: true, until: NOW + 4 * HOUR } });
    const picks = [];
    editor.answers.pick = (choices) => {
      picks.push(choices);
      return picks.length === 1 ? "claude" : choices.find((one) => one.forMs === 4 * HOUR);
    };
    editor.answers.input = "Claude Desktop";
    await lockAccount(undefined, ENTRIES);
    assert.deepEqual(picks[0], ["claude"], "only accounts that are not locked are offered; no server of your own");
    assert.deepEqual(state.daemon.calls, [
      { method: "POST", path: "profiles/claude/lock", body: { forMs: 4 * HOUR, why: "Claude Desktop" } },
    ]);
    assert.equal(editor.messages.at(-1), `claude is locked until ${clock(NOW + 4 * HOUR, NOW)}.`);
  });

  it("takes the name a hover link gave, and a cancel at any prompt sends nothing", async () => {
    editor.answers.pick = () => null;
    await lockAccount("work");
    assert.equal(editor.quickPicks.length, 1, "the duration is asked, not the account");
    assert.deepEqual(state.daemon.calls, []);
    editor.answers.pick = (choices) => choices[0];
    editor.answers.input = undefined;
    await lockAccount("work");
    assert.deepEqual(state.daemon.calls, [], "escape on the note is a cancel");
    editor.answers.input = "";
    await lockAccount("work");
    assert.deepEqual(state.daemon.calls, [{ method: "POST", path: "profiles/work/lock", body: {} }]);
  });

  it("unlocks only after a modal question naming the account, and says nothing was sent when it is declined", async () => {
    await unlockAccount("work");
    assert.equal(editor.warnings[0].text, unlockQuestion("work"));
    assert.equal(editor.warnings[0].options.modal, true);
    assert.deepEqual(state.daemon.calls, []);
    editor.answers.warning = "Unlock";
    await unlockAccount("work");
    assert.deepEqual(state.daemon.calls, [{ method: "DELETE", path: "profiles/work/lock", body: undefined }]);
    assert.equal(editor.messages.at(-1), "work is unlocked.");
  });

  it("offers only the locks the person set when it has to ask which account to unlock", async () => {
    editor.answers.pick = () => null;
    await unlockAccount(undefined, ENTRIES);
    assert.deepEqual(editor.quickPicks[0].choices, ["work"]);
  });
});

describe("the console panel", () => {
  const link = "http://127.0.0.1:34317/__cdeck/app?ticket=abc_DEF-123";

  it("frames the daemon's link under a policy that allows that origin's frame, one set of styles and the script that passes on what the page wants", () => {
    assert.equal(originOf(link), "http://127.0.0.1:34317");
    const html = frameHtml(link, "N0nce");
    const policy = /Content-Security-Policy" content="([^"]+)"/u.exec(html)[1];
    assert.equal(
      policy,
      "default-src 'none'; frame-src http://127.0.0.1:34317; style-src 'nonce-N0nce'; script-src 'nonce-N0nce'",
    );
    assert.match(html, /<style nonce="N0nce">/u);
    assert.match(html, /<iframe src="http:\/\/127\.0\.0\.1:34317\/__cdeck\/app\?ticket=abc_DEF-123"/u);
    assert.doesNotMatch(html, /<script>|style="/u, "no script without the nonce and no inline style attribute");
    assert.match(
      html,
      /<script nonce="N0nce">[^]*else if \(origin === "http:\/\/127\.0\.0\.1:34317"\) editor\.postMessage/u,
      "it hears the console only",
    );
    assert.match(html, /iframe \{ color-scheme: dark; \} \.vscode-light iframe, [^{]*\{ color-scheme: light; \}/u);
    assert.doesNotMatch(
      frameHtml('http://127.0.0.1:1/x?"><script>', "n"),
      /<script>/u,
      "a link cannot break out of the attribute",
    );
  });

  it("opens one panel on a freshly minted link, and the command again reloads the same panel", async () => {
    state.daemon = fakeDaemon({ link });
    await openConsole();
    const [panel] = editor.panels;
    assert.equal(panel.type, "cdeck.console");
    assert.equal(panel.options.enableScripts, true, "the frame inherits the sandbox: the console needs its scripts");
    assert.equal(panel.options.retainContextWhenHidden, true);
    assert.match(panel.webview.html, /ticket=abc_DEF-123/u);
    state.daemon = fakeDaemon({ link: link.replace("abc", "xyz") });
    await openConsole();
    assert.equal(editor.panels.length, 1, "one panel");
    assert.match(panel.webview.html, /ticket=xyz_DEF-123/u, "on a new link");
    assert.equal(panel.revealed, 2);
    panel.says({ cdeck: "open", url: "https://claude.ai/oauth/authorize?x=1" });
    for (const other of ["file:///etc/passwd", "command:workbench.action.quit", "javascript:alert(1)", undefined])
      panel.says({ cdeck: "open", url: other });
    panel.says(null);
    assert.deepEqual(editor.opened, ["https://claude.ai/oauth/authorize?x=1"], "a web address and nothing else");
    panel.dispose();
    await openConsole();
    assert.equal(editor.panels.length, 2, "a closed panel is opened again");
  });

  it("opens the page again where it was when its sign-in is over, behind if it was behind, and not over and over", async () => {
    const settled = () =>
      new Promise((resolve) => {
        setImmediate(resolve);
      });
    state.daemon = fakeDaemon({ link });
    await openConsole({ hash: "#session/a" });
    const [panel] = editor.panels;
    const { revealed } = panel;
    state.daemon = fakeDaemon({ link: link.replace("abc", "xyz") });
    panel.says({ cdeck: "over", hash: "#session/b" });
    await settled();
    assert.match(panel.webview.html, /ticket=abc_DEF-123#session\/a/u, "it was opened a moment ago");
    state.panel.frame.openedAt = Date.now() - 61_000;
    panel.says({ cdeck: "over", hash: "#session/b" });
    await settled();
    assert.match(panel.webview.html, /ticket=xyz_DEF-123#session\/b/u);
    assert.equal(panel.revealed, revealed, "it does not come to the front by itself");
  });

  it("says why when the daemon gives no link, and opens nothing", async () => {
    state.daemon = fakeDaemon();
    state.daemon.mintLink = async () => {
      throw Object.assign(new Error("the cdeck daemon is not running"), {
        hint: "Start it with `cdeck setup services`.",
      });
    };
    await openConsole();
    assert.equal(editor.panels.length, 0);
    assert.match(editor.messages.at(-1), /Could not open the console: the cdeck daemon is not running Start it/u);
  });
});

const WITH_ROLES = [
  { name: "claude", builtin: true, signedIn: true },
  { name: "work", signedIn: true, roles: ["master", "coding"] },
  { name: "side", signedIn: true, roles: [] },
  { name: "ml", primary: false, roles: ["researcher"] },
];

describe("roles in the menu and the hover", () => {
  it("lists each profile's roles after its account line, and offers the two role rows only when a profile can have one", () => {
    const items = quickPickItems({ entries: WITH_ROLES, roles: { mode: "balance", inUse: true } });
    const work = items.find((one) => one.name === "work");
    assert.match(work.description, /master, coding$/u);
    assert.doesNotMatch(items.find((one) => one.name === "side").description, /master/u);
    const set = items.find((one) => one.action === ACTIONS.setRoles);
    assert.match(set.label, /Set a profile's roles/u);
    assert.equal(items.find((one) => one.action === ACTIONS.rolesMode).description, "now balance");
    const none = quickPickItems({ entries: [WITH_ROLES[0]] }).map((one) => one.action);
    assert.ok(!none.includes(ACTIONS.setRoles), "the default login has no roles to set");
    assert.equal(
      quickPickItems({ entries: WITH_ROLES }).find((one) => one.action === ACTIONS.rolesMode).description,
      "failover or balance",
    );
  });

  it("shows a profile's roles in its name's tooltip and, once any is assigned, the mode, which a click changes", () => {
    const hover = hoverPanel({ entries: WITH_ROLES, roles: { mode: "failover", inUse: true }, now: NOW });
    assert.match(hover, /title="[^"]*master, coding">work</u);
    assert.match(hover, /command:cdeck\.rolesMode" title="Roles are in use, failover\./u);
    for (const roles of [{ mode: "failover", inUse: false }, null])
      assert.doesNotMatch(hoverPanel({ entries: WITH_ROLES, roles, now: NOW }), /rolesMode/u);
  });

  it("words the roles and offers the choices of one profile", () => {
    assert.equal(rolesText({ roles: ["master", "coding"] }), "master, coding");
    assert.equal(rolesText({}), "");
    assert.deepEqual(
      assignable(WITH_ROLES).map((one) => one.name),
      ["work", "side", "ml"],
    );
    assert.deepEqual(
      roleChoices(WITH_ROLES[1]).map((one) => [one.label, one.picked]),
      [
        ["master", true],
        ["researcher", false],
        ["coding", true],
        ["documentation", false],
      ],
    );
    assert.deepEqual(
      roleChoices(WITH_ROLES[3]).map((one) => one.label),
      ["researcher", "coding", "documentation"],
      "a server of your own cannot be a master",
    );
    assert.deepEqual(
      modeChoices("balance").map((one) => [one.mode, one.label.startsWith("$(check)")]),
      [
        ["failover", false],
        ["balance", true],
      ],
    );
  });
});

describe("setting roles and the mode from the editor", () => {
  it("asks for the profile, then its roles with the held ones ticked, and sends one PATCH of the list", async () => {
    state.daemon = fakeDaemon({ "PATCH profiles/side": { name: "side", roles: ["coding"] } });
    const asked = [];
    editor.answers.pick = (choices, options) => {
      asked.push({ choices, options });
      return asked.length === 1 ? "side" : choices.filter((one) => one.label === "coding");
    };
    await setRoles(undefined, WITH_ROLES);
    assert.deepEqual(asked[0].choices, ["work", "side", "ml"]);
    assert.equal(asked[1].options.canPickMany, true);
    assert.deepEqual(state.daemon.calls, [{ method: "PATCH", path: "profiles/side", body: { roles: ["coding"] } }]);
    assert.equal(editor.messages.at(-1), "side is coding.");
  });

  it("takes a name from a link, says none when nothing is ticked, and sends nothing when cancelled", async () => {
    editor.answers.pick = () => [];
    await setRoles("work", WITH_ROLES);
    assert.deepEqual(state.daemon.calls, [{ method: "PATCH", path: "profiles/work", body: { roles: [] } }]);
    assert.equal(editor.messages.at(-1), "work has no role.");
    state.daemon.calls.length = 0;
    editor.answers.pick = () => null;
    await setRoles("work", WITH_ROLES);
    assert.deepEqual(state.daemon.calls, []);
  });

  it("repeats the daemon's refusal when it will not take the roles", async () => {
    state.daemon = fakeDaemon({
      "PATCH profiles/ml": Object.assign(new Error('"ml" is a local model server, so it cannot be a master.'), {
        kind: "refused",
      }),
    });
    editor.answers.pick = (choices) => choices.slice(0, 1);
    await setRoles("ml", WITH_ROLES);
    assert.match(
      editor.messages.at(-1),
      /Could not set the roles of ml: "ml" is a local model server, so it cannot be a master\./u,
    );
  });

  it("chooses the mode from two rows and sends it only when it changes", async () => {
    state.daemon = fakeDaemon({ roles: { mode: "failover" }, "PUT roles": { mode: "balance" } });
    editor.answers.pick = (choices) => choices.find((one) => one.mode === "balance");
    await setRolesMode();
    assert.deepEqual(state.daemon.calls, [{ method: "PUT", path: "roles", body: { mode: "balance" } }]);
    assert.equal(editor.messages.at(-1), "Routing is balance.");
    state.daemon.calls.length = 0;
    editor.answers.pick = (choices) => choices.find((one) => one.mode === "failover");
    await setRolesMode();
    assert.deepEqual(state.daemon.calls, [], "the mode it already has is not sent again");
  });
});

describe("asking for a sign-in", () => {
  const dead = { name: "work", signIn: { why: "expired", as: "me@example.test" } };
  const signedIn = [];
  const ask = (entries, account = "work") =>
    askSignIns({ entries, chosen: { account } }, (name) => {
      signedIn.push(name);
    });

  it("names the account and who to sign in as, once each time it happens, from the window in front", async () => {
    vscode.window.state.focused = false;
    await ask([dead]);
    assert.deepEqual(editor.warnings, [], "a window behind says nothing");
    vscode.window.state.focused = true;
    editor.answers.warning = "Sign in";
    await ask([dead]);
    await ask([dead]);
    assert.equal(editor.warnings.length, 1);
    assert.equal(editor.warnings[0].text, '"work" needs you: login expired. Sign in as me@example.test.');
    assert.deepEqual(signedIn, ["work"]);
    await ask([{ name: "work", signIn: null }]);
    await ask([dead]);
    assert.equal(editor.warnings.length, 2, "repaired, then dead again: said again");
  });

  it("says before a sign-in ends that it has to be made again", async () => {
    vscode.window.state.focused = true;
    const ends = Date.now() + 2 * 24 * HOUR;
    const soon = { name: "den", signIn: null, boundTo: "me@example.test", loginEndsAt: ends, loginEndsSoon: true };
    await ask([{ ...soon, loginEndsSoon: false }]);
    assert.deepEqual(editor.warnings, []);
    await ask([soon]);
    await ask([soon]);
    assert.equal(editor.warnings.length, 1);
    const text = `"den" needs you: its sign-in ends ${clock(ends)}. Sign in as me@example.test.`;
    assert.equal(editor.warnings[0].text, text);
  });

  it("asks for a login that never had an account only where new sessions start on it", async () => {
    vscode.window.state.focused = true;
    const never = { name: "later", signIn: { why: "signedOut", as: null } };
    await ask([never]);
    assert.deepEqual(editor.warnings, []);
    await ask([never], "later");
    assert.equal(editor.warnings.at(-1).text, '"later" needs you: signed out. Sign in again.');
  });
});
