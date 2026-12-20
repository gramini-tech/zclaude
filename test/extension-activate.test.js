// The extension's activation path, against a hand-written `vscode`.
//
// This is a smoke test with teeth: it drives the real extension.js through
// activation, opens the picker, chooses a profile and checks that the command
// it ran is the one zclaude implements. What it cannot check is how VS Code
// itself renders any of it.

import assert from "node:assert/strict";
import Module, { createRequire } from "node:module";
import { describe, it } from "node:test";

const require = createRequire(import.meta.url);

/** Let the extension's pending promises run. */
const settle = () =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

/** The folder the fake window has open. */
const FOLDER = "/work/project";

/** Just enough VS Code, recording what the extension did with it. */
function stubVscode() {
  const recorded = {
    messages: [],
    warnings: [],
    consent: false,
    terminals: [],
    commands: new Map(),
    executed: [],
    accept: false,
    picks: [],
    settings: { workspace: {}, global: {}, writes: [] },
    // What the person types into input boxes, in order; each box records its options.
    inputs: [],
    inputBoxes: [],
    opened: [],
    progress: [],
  };
  const disposable = () => ({ dispose() {} });
  const item = () => {
    const made = { text: "", tooltip: null, command: null, shown: false, show() {}, hide() {}, dispose() {} };
    made.show = () => {
      made.shown = true;
    };
    made.hide = () => {
      made.shown = false;
    };
    return made;
  };
  // The account item is the first one made; the permission-mode item comes after it.
  const statusBar = item();
  const statusBars = [];

  const vscode = {
    StatusBarAlignment: { Left: 1, Right: 2 },
    // Claude Code's own extension is present, as it is wherever zclaude is used in an editor.
    extensions: { getExtension: (id) => (id === "anthropic.claude-code" ? { id } : undefined) },
    MarkdownString: class {
      constructor(value) {
        this.value = value;
      }
    },
    ConfigurationTarget: { Global: 1, Workspace: 2 },
    ProgressLocation: { Notification: 15 },
    Uri: { parse: (value) => ({ toString: () => value }) },
    env: {
      openExternal: async (uri) => {
        recorded.opened.push(uri.toString());
        return true;
      },
    },
    workspace: {
      workspaceFolders: [{ name: "project", uri: { fsPath: FOLDER } }],
      onDidChangeConfiguration: () => disposable(),
      getConfiguration: (section) => ({
        get: (key, fallback) => (section === "zclaude" && key === "path" ? "/fake/zclaude" : fallback),
        // Only the scope that was asked for comes back, as in VS Code.
        inspect: (key) => ({
          workspaceValue: recorded.settings.workspace[`${section}.${key}`],
          globalValue: recorded.settings.global[`${section}.${key}`],
        }),
        update: async (key, value, target) => {
          if (recorded.settingsError) throw new Error(recorded.settingsError);
          const where = target === vscode.ConfigurationTarget.Workspace ? "workspace" : "global";
          recorded.settings.writes.push({ where, key: `${section}.${key}`, value });
          if (value === undefined) delete recorded.settings[where][`${section}.${key}`];
          else recorded.settings[where][`${section}.${key}`] = value;
        },
      }),
    },
    window: {
      statusBar,
      createStatusBarItem: () => {
        const made = statusBars.length === 0 ? statusBar : item();
        statusBars.push(made);
        return made;
      },
      createOutputChannel: () => ({ appendLine() {}, show() {}, dispose() {} }),
      // A terminal runs zclaude as its own process; what it runs is recorded as
      // the one command line it "sent", so a test reads it the same either way.
      createTerminal: (options) => {
        const terminal = {
          name: options.name,
          options,
          sent: [[options.shellPath, ...(options.shellArgs ?? [])].join(" ")],
          show() {},
          sendText(text) {
            terminal.sent.push(text);
          },
        };
        recorded.terminals.push(terminal);
        return terminal;
      },
      // `accept` answers the first action offered, which is how a test says
      // "Restart sessions now" was clicked.
      showInformationMessage: async (text, ...actions) => {
        recorded.messages.push(text);
        return recorded.accept ? actions[0] : undefined;
      },
      // A modal asks with detail text and one action. `consent` answers it:
      // true clicks the action, anything else dismisses the dialog.
      showWarningMessage: async (text, options, ...actions) => {
        recorded.messages.push(text);
        recorded.warnings.push({ text, options, actions });
        return recorded.consent === true ? actions[0] : undefined;
      },
      showErrorMessage: async (text) => {
        recorded.messages.push(text);
      },
      showInputBox: async (options) => {
        recorded.inputBoxes.push(options);
        return recorded.inputs.shift();
      },
      withProgress: async (options, task) =>
        task(
          {
            report: (value) => {
              recorded.progress.push(value.message);
            },
          },
          { isCancellationRequested: false, onCancellationRequested: () => disposable() },
        ),
      showQuickPick: async (choices, options) => {
        recorded.picks.push({ choices, options });
        const { answer } = recorded;
        recorded.answer = null;
        return answer ? answer(choices) : choices[0];
      },
      onDidChangeWindowState: () => disposable(),
    },
    commands: {
      registerCommand: (name, handler) => {
        recorded.commands.set(name, handler);
        return disposable();
      },
      executeCommand: async (name, ...args) => {
        recorded.executed.push([name, ...args]);
      },
    },
  };
  return { vscode, recorded };
}

/**
 * Load extension.js with `vscode` and `zclaude` both faked. Everything is
 * loaded fresh each time: the module keeps per-window state.
 */
function loadExtension(answers) {
  const { vscode, recorded } = stubVscode();
  const cliPath = require.resolve("../extension/src/cli.js");
  const extensionPath = require.resolve("../extension/src/extension.js");
  // eslint-disable-next-line security/detect-non-literal-require -- a path this file resolved
  const cli = require(cliPath);
  const ran = [];
  // Recorded separately: `run` is for things that change something, `runJson`
  // for things that only ask, and a test usually cares which it was.
  const asked = [];
  const fake = {
    ...cli,
    findBinary: () => (answers.binary === null ? null : "/fake/zclaude"),
    version: async () => answers.version ?? "9.9.9",
    run: async (binary, args) => {
      ran.push(args);
      return answers.run?.(args) ?? { ok: true, code: 0, stdout: "", stderr: "" };
    },
    // `answers.converse(onEvent, sent)` plays zclaude's side of a conversation (`api sync-on`).
    converse: (binary, args, { onEvent }) => {
      ran.push(args);
      const sent = [];
      const ended = (async () => answers.converse?.(onEvent, sent) ?? { code: 0, stderr: "" })();
      return {
        send: (line) => {
          sent.push(line);
        },
        stop: () => {
          sent.push("<stopped>");
        },
        ended,
      };
    },
    runJson: async (binary, args) => {
      asked.push(args);
      // Mirrors the real one: a command that failed with nothing on stdout is
      // an error rather than a null answer, which is the difference between
      // "no account has room" and "your zclaude is too old".
      const failed = answers.run?.(args);
      if (failed && !failed.ok && !failed.stdout) return { data: null, error: failed.stderr };
      return { data: answers.json?.(args) ?? null, error: null };
    },
  };

  const original = Module._load;
  Module._load = (request, parent, isMain) => {
    if (request === "vscode") return vscode;
    if (request === "./cli.js" && parent?.filename === extensionPath) return fake;
    return original(request, parent, isMain);
  };
  try {
    delete require.cache[extensionPath];
    // eslint-disable-next-line security/detect-non-literal-require -- see above
    return { extension: require(extensionPath), vscode, recorded, ran, asked };
  } finally {
    Module._load = original;
    delete require.cache[extensionPath];
  }
}

const ENV_KEY = "claudeCode.environmentVariables";
const WRAPPER_KEY = "claudeCode.claudeProcessWrapper";
const WRAPPER = "/home/me/.zclaude/shims/claude-vscode-wrapper";

const DEFAULT = {
  name: "claude",
  builtin: true,
  provider: "anthropic",
  dir: "/home/me/.claude",
  signedIn: true,
  identity: { email: "me@example.com" },
  account: "me@example.com",
};
const PROFILES = [
  { name: "work", provider: "anthropic", dir: "/home/me/.zclaude/profiles/work", account: "a@work.com" },
  { name: "home", provider: "anthropic", dir: "/home/me/.zclaude/profiles/home", account: "a@home.com" },
  { name: "chinese", provider: "zai", dir: "/home/me/.zclaude/profiles/chinese", account: null },
];
const LIST = [DEFAULT, ...PROFILES];

const RISK = {
  sticky: ["Sticky risk: requests carry your own login.", "Sticky second line."],
  balanced: ["Balanced risk: zclaude reads your logins.", "Balanced second line."],
};
const ROUTER_OFF = { enabled: false, anthropic: "sticky", risk: RISK, alternates: [] };
const ROUTER_ON = {
  enabled: true,
  anthropic: "balanced",
  risk: RISK,
  alternates: [
    { name: "ml", kind: "endpoint", up: true },
    { name: "glm.chinese", kind: "zai", up: false },
  ],
};

const SHIMS_ON = { installed: true, dir: "/home/me/.zclaude/shims", wrapper: WRAPPER, onPath: true };
const SHIMS_OFF = { installed: false, dir: "/home/me/.zclaude/shims", wrapper: null, onPath: false };

/**
 * A zclaude with state: `use` and `pin` change what `use --json` answers next,
 * as the real one does, so a test can follow a change through to the status bar.
 * `extra.accounts` is where it starts; `extra.run` can refuse a command.
 */
const answers = (extra = {}) => {
  const state = { active: "claude", since: null, pins: {}, shims: SHIMS_ON, ...extra.accounts };
  // The extension speaks only `zclaude api <verb>`; the fake answers each verb
  // as the human command it stands for, and refuses anything that is not one.
  const human = (argv) => {
    assert.equal(argv[0], "api", `the extension sent a non-api argv: ${argv.join(" ")}`);
    const [, verb, ...rest] = argv;
    switch (verb) {
      case "accounts":
        return ["account", "list", ...rest];
      case "best":
        return ["account", "best"];
      case "sessions":
        return ["sessions"];
      case "state":
        return ["use"];
      case "router":
        return ["router", "status"];
      case "use":
        return ["use", ...rest];
      case "pin":
        return ["pin", ...rest];
      case "unpin":
        return ["pin", "--clear", ...rest];
      case "shims":
        return ["setup", "shims"];
      case "router-on":
        return ["router", "on", ...rest];
      case "router-off":
        return ["router", "off"];
      case "remove":
        return ["account", "remove", ...rest];
      case "sync":
        return ["sync", "status"];
      case "sync-now":
        return ["sync", "now"];
      case "sync-off":
        return ["sync", "off"];
      case "sync-approve":
        return ["sync", "approve", ...rest];
      case "sync-deny":
        return ["sync", "deny", ...rest];
      default:
        throw new Error(`the extension sent an unknown api verb: ${verb}`);
    }
  };
  const apply = (argv) => {
    const args = human(argv);
    if (args[0] === "setup" && args[1] === "shims") state.shims = SHIMS_ON;
    else if (args[0] === "use" && args[1]) state.active = args[1];
    else if (args[0] === "pin" && args[1] === "--clear") delete state.pins[args[3]];
    else if (args[0] === "pin") state.pins[args[3]] = args[1];
  };
  return {
    json: (argv) => {
      const args = human(argv);
      if (args[0] === "account" && args[1] === "list" && args.includes("--usage")) {
        return LIST.map((one) => ({ ...one, usage: { state: "ok", fiveHour: { pct: 5 }, weekly: null } }));
      }
      if (args[0] === "account" && args[1] === "list") return LIST;
      if (args[0] === "account" && args[1] === "best")
        return { profile: "home", reason: "the most room", klass: "opus", accounts: [] };
      if (args[0] === "sessions") return { sessions: [], byProfile: [["work", { total: 1, working: 1 }]] };
      if (args[0] === "use") return structuredClone(state);
      if (args[0] === "router") return structuredClone(extra.router ?? ROUTER_OFF);
      if (args[0] === "sync") return structuredClone(extra.sync ?? { enabled: false });
      return null;
    },
    ...extra,
    run: (args) => {
      const said = extra.run?.(args);
      if (!said || said.ok) apply(args);
      return said;
    },
  };
};

/**
 * A loaded extension, activated. `variables` seeds the workspace's
 * environmentVariables; the user's wrapper setting starts as zclaude's own, so
 * a test that is not about the wrapper sees no write for it.
 */
function activated(extra = {}, variables, { wrapper = WRAPPER, globalVariables } = {}) {
  const loaded = loadExtension(answers(extra));
  if (variables) loaded.recorded.settings.workspace[ENV_KEY] = variables;
  if (globalVariables) loaded.recorded.settings.global[ENV_KEY] = globalVariables;
  if (wrapper) loaded.recorded.settings.global[WRAPPER_KEY] = wrapper;
  loaded.extension.activate({ subscriptions: [] });
  return loaded;
}

/** Let the refresh that activation starts, and what it triggers, run to the end. */
async function settled() {
  for (let turn = 0; turn < 8; turn += 1) await settle();
}

/** Click the status bar item, choosing the entry `choose` matches. */
async function click(loaded, choose = (items) => items[0]) {
  loaded.recorded.answer = choose;
  await loaded.recorded.commands.get("zclaude.pick")();
  return loaded.recorded.picks.at(-1);
}

const row = (action, name) => (items) =>
  items.find((item) => item.action === `zclaude.action.${action}` && (name === undefined || item.name === name));

/** The hover the status bar item is carrying right now. */
function hover(loaded) {
  return loaded.vscode.window.statusBar.tooltip?.value ?? "";
}

const lastWrite = (loaded) => loaded.recorded.settings.writes.at(-1);
const barText = (loaded) => loaded.vscode.window.statusBar.text;
const restarts = (loaded) =>
  loaded.recorded.executed.filter(([name]) => name === "workbench.action.restartExtensionHost");

describe("the extension in a window", () => {
  it("puts the default login's account in the status bar when it is the machine's account", async () => {
    const loaded = activated();
    await settled();
    assert.equal(barText(loaded), "zc me");
    assert.equal(loaded.vscode.window.statusBar.command, "zclaude.pick");
    assert.ok(loaded.vscode.window.statusBar.shown);
    loaded.extension.deactivate();
  });

  it("shows the machine's active account, which is every window's and terminal's", async () => {
    const loaded = activated({ accounts: { active: "home" } });
    await settled();
    assert.equal(barText(loaded), "zc home");
    assert.match(hover(loaded), /^#### \$\(account\) home\n\nnew sessions start here, in every window and terminal/u);
  });

  it("shows this folder's pin, marked, over the machine's account", async () => {
    const loaded = activated({ accounts: { active: "home", pins: { [FOLDER]: "work" } } });
    await settled();
    assert.equal(barText(loaded), "zc $(pinned) work");
    assert.match(hover(loaded), /^#### \$\(account\) work\n/u);
    assert.match(hover(loaded), /this folder is pinned here · \[Unpin\]\(command:zclaude\.unpin\)/u);
  });

  it("follows a pin on a folder above the open one, and not one on a sibling that shares a prefix", async () => {
    const above = activated({ accounts: { pins: { "/work": "work" } } });
    await settled();
    assert.equal(barText(above), "zc $(pinned) work");
    const sibling = activated({ accounts: { pins: { "/work/proj": "work" } } });
    await settled();
    assert.equal(barText(sibling), "zc me", "/work/proj is not /work/project");
  });

  it("warns in the bar and the hover when the claude shims are not installed", async () => {
    const loaded = activated({ accounts: { active: "work", shims: SHIMS_OFF } });
    await settled();
    assert.equal(barText(loaded), "zc work $(warning)");
    assert.match(
      hover(loaded),
      /Only `zclaude` launches follow this\. \[Install the shims\]\(command:zclaude\.install\)/u,
    );
  });

  it("registers every command the manifest declares, and only those", async () => {
    const loaded = activated();
    const manifest = require("../extension/package.json");
    const declared = manifest.contributes.commands
      .map((command) => command.command)
      .toSorted((a, b) => a.localeCompare(b));
    assert.deepEqual(
      [...loaded.recorded.commands.keys()].toSorted((a, b) => a.localeCompare(b)),
      declared,
    );
    for (const command of ["use", "pinHere", "unpin", "install"]) assert.ok(declared.includes(`zclaude.${command}`));
    assert.ok(!declared.includes("zclaude.useHere") && !declared.includes("zclaude.useDefault"));
  });

  it("asks zclaude only through `zclaude api <verb>`, and reads without changing anything", async () => {
    const loaded = activated();
    await settled();
    await click(loaded);
    const all = [...loaded.asked, ...loaded.ran];
    assert.ok(all.length > 0);
    assert.ok(
      all.every((args) => args[0] === "api"),
      "every call is `zclaude api ...`",
    );
    const verbs = new Set(loaded.asked.map((args) => args[1]));
    assert.deepEqual(
      [...verbs].toSorted((a, b) => a.localeCompare(b)),
      ["accounts", "best", "mode", "router", "sessions", "state", "sync"],
    );
    assert.ok(
      loaded.asked.some((args) => args.join(" ") === "api router"),
      "`api router` is how it reads the router, and it only asks",
    );
    assert.ok(
      loaded.ran.every((args) => args[1] !== "router-on" && args[1] !== "router-off"),
      "reading the router changes nothing",
    );
    assert.ok(
      loaded.asked.some((args) => args.join(" ") === "api state"),
      "`api state` is how it reads the account",
    );
  });

  it("carries the whole picture in the hover: every entry, default login first", async () => {
    const loaded = activated();
    await settled();
    const text = hover(loaded);
    assert.match(text, /<table>/u);
    assert.match(text, /background-color:/u);
    assert.ok(text.indexOf("<b>default</b>") < text.indexOf("<b>work</b>"));
    for (const name of ["work", "home", "chinese"]) assert.match(text, new RegExp(`<b>${name}</b>`, "u"));
    assert.match(text, /codicon-circle-filled"><\/span>&nbsp;1<br>/u, "sessions are counted");
    assert.match(text, /zclaude\.use\?%5B%22work%22%5D/u);
    assert.doesNotMatch(text, /zclaude\.pinHere/u, "pinning is in the menu, not on every row");
  });

  it("opens the list with Auto, the default login and every profile, each choosing the machine's account", async () => {
    const loaded = activated();
    await settled();
    const picked = await click(loaded, () => null);
    const rows = picked.choices;
    assert.deepEqual([rows[0].kind, rows[0].label], [-1, "New sessions start on"]);
    assert.match(rows[1].label, /Auto/u);
    assert.match(rows[1].description, /now: home/u);
    assert.match(rows[2].label, /Default login/u);
    assert.deepEqual(
      rows.filter((one) => one.action === "zclaude.action.use").map((one) => one.name),
      ["auto", "claude", "work", "home", "chinese"],
    );
  });

  it("ticks the account in force for this folder in the list", async () => {
    const loaded = activated({ accounts: { active: "home", pins: { [FOLDER]: "work" } } });
    await settled();
    const rows = (await click(loaded, () => null)).choices;
    assert.match(rows.find((one) => one.name === "work").label, /^\$\(check\) /u);
    assert.match(rows.find((one) => one.name === "home").label, /^\$\(blank\) /u);
  });
});

describe("the multi-provider router", () => {
  const onRuns = (loaded) => loaded.ran.filter((args) => args[1] === "router-on" || args[1] === "router-off");

  it("says in the hover that the router is off and links to turning it on", async () => {
    const loaded = activated();
    await settled();
    assert.match(hover(loaded), /\*\*Router\*\* off&nbsp;&nbsp;\[Turn on\]\(command:zclaude\.routerOn\)/u);
  });

  it("says in the hover that it is on, in which mode, what answers sonnet and haiku, and links to turning it off", async () => {
    const loaded = activated({ router: ROUTER_ON });
    await settled();
    assert.match(hover(loaded), /\*\*Router\*\* on · balanced · helpers ml, \$\(warning\) glm\.chinese unreachable/u);
    assert.match(hover(loaded), /\[Turn off\]\(command:zclaude\.routerOff\)/u);
  });

  it("announces each move to an account in another organization once, with how it went, never one from before", async () => {
    const extra = {
      router: {
        ...ROUTER_ON,
        moves: { worked: 1, failed: 0, last: { at: 1, session: "old", account: "max", status: 200 } },
      },
    };
    const loaded = activated(extra);
    await settled();
    assert.ok(
      loaded.recorded.messages.every((text) => !/another organization/u.test(text)),
      "not replayed",
    );
    extra.router.moves.last = { at: 2, session: "gramini", account: "max", status: 200, dropped: 1 };
    await loaded.recorded.commands.get("zclaude.refresh")();
    await settled();
    assert.ok(
      loaded.recorded.messages.some((text) =>
        /gramini moved to max, an account in another organization\. It worked; 1 thinking block dropped\./u.test(text),
      ),
    );
    await loaded.recorded.commands.get("zclaude.refresh")();
    await settled();
    assert.equal(loaded.recorded.messages.filter((text) => /another organization/u.test(text)).length, 1, "said once");
    extra.router.moves.last = {
      at: 3,
      session: "hoomanely",
      account: "max",
      status: 400,
      error: "invalid_request_error: x",
    };
    await loaded.recorded.commands.get("zclaude.refresh")();
    await settled();
    assert.ok(loaded.recorded.messages.some((text) => /It failed: HTTP 400, invalid_request_error: x/u.test(text)));
  });

  it("shows no router line when zclaude cannot say (an older one)", async () => {
    const loaded = activated({ json: () => null });
    await settled();
    assert.doesNotMatch(hover(loaded), /\*\*Router\*\*/u);
  });

  it("lists the router's three states in the click list and ticks the current one", async () => {
    const loaded = activated({ router: ROUTER_ON });
    await settled();
    const { choices } = await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.refresh"));
    const rows = choices.filter((item) => /^zclaude\.action\.router/u.test(item.action ?? ""));
    assert.deepEqual(
      rows.map((item) => item.action),
      ["zclaude.action.routerSticky", "zclaude.action.routerBalanced", "zclaude.action.routerOff"],
    );
    assert.deepEqual(
      rows.map((item) => item.here),
      [false, true, false],
    );
  });

  it("a declined consent modal runs nothing: the modal carries the CLI's own risk text as its detail", async () => {
    const loaded = activated();
    await settled();
    loaded.recorded.consent = false;
    await click(loaded, row("routerBalanced"));
    await settled();
    const [modal] = loaded.recorded.warnings;
    assert.equal(modal.text, "Turn the zclaude router on, balanced?");
    assert.equal(modal.options.modal, true);
    assert.equal(modal.options.detail, RISK.balanced.join("\n\n"));
    assert.deepEqual(modal.actions, ["Turn it on"]);
    assert.deepEqual(onRuns(loaded), [], "no `api router-on` ran");
  });

  it("an accepted modal runs `api router-on --balanced`, and the sticky one runs `api router-on`", async () => {
    const loaded = activated();
    await settled();
    loaded.recorded.consent = true;
    await click(loaded, row("routerBalanced"));
    await settled();
    assert.deepEqual(onRuns(loaded), [["api", "router-on", "--balanced"]]);
    await click(loaded, row("routerSticky"));
    await settled();
    assert.deepEqual(onRuns(loaded).at(-1), ["api", "router-on"]);
    assert.equal(loaded.recorded.warnings.at(-1).options.detail, RISK.sticky.join("\n\n"));
    assert.ok(loaded.recorded.messages.some((text) => /The router is on, sticky/u.test(text)));
  });

  it("the zclaude.routerOn command asks which mode first, and a dismissed question runs nothing", async () => {
    const loaded = activated();
    await settled();
    loaded.recorded.consent = true;
    loaded.recorded.answer = (choices) => choices.find((one) => one.label === "balanced");
    await loaded.recorded.commands.get("zclaude.routerOn")();
    await settled();
    assert.deepEqual(onRuns(loaded), [["api", "router-on", "--balanced"]]);
    const before = onRuns(loaded).length;
    loaded.recorded.answer = () => {};
    await loaded.recorded.commands.get("zclaude.routerOn")();
    await settled();
    assert.equal(onRuns(loaded).length, before);
  });

  it("turns off with `router off` and no modal, from the list and from the command", async () => {
    const loaded = activated({ router: ROUTER_ON });
    await settled();
    await click(loaded, row("routerOff"));
    await settled();
    await loaded.recorded.commands.get("zclaude.routerOff")();
    await settled();
    assert.deepEqual(onRuns(loaded), [
      ["api", "router-off"],
      ["api", "router-off"],
    ]);
    assert.deepEqual(loaded.recorded.warnings, [], "turning it off asks for no consent");
    assert.ok(loaded.recorded.messages.some((text) => /The router is off/u.test(text)));
  });

  it("reports a `router on` zclaude refused, and does not say it is on", async () => {
    const loaded = activated({
      run: (args) => (args[1] === "router-on" ? { ok: false, code: 2, stdout: "", stderr: "no" } : undefined),
    });
    await settled();
    loaded.recorded.consent = true;
    await click(loaded, row("routerSticky"));
    await settled();
    assert.ok(loaded.recorded.messages.some((text) => /Could not turn the router on/u.test(text)));
    assert.ok(loaded.recorded.messages.every((text) => !/The router is on/u.test(text)));
  });
});

describe("choosing the machine's account", () => {
  it("runs `use <name>` for a profile picked in the list, and follows it in the bar", async () => {
    const loaded = activated();
    await settled();
    await click(loaded, row("use", "home"));
    assert.deepEqual(loaded.ran, [["api", "use", "home"]]);
    assert.equal(barText(loaded), "zc home");
    assert.equal(loaded.recorded.settings.writes.length, 0, "no setting names a profile any more");
    assert.match(loaded.recorded.messages.at(-1), /^New Claude Code sessions start on home\./u);
  });

  it("runs `use auto` for the Auto row and `use claude` for the default login", async () => {
    const loaded = activated({ accounts: { active: "work" } });
    await settled();
    await click(loaded, row("use", "auto"));
    await click(loaded, row("use", "claude"));
    assert.deepEqual(loaded.ran, [
      ["api", "use", "auto"],
      ["api", "use", "claude"],
    ]);
  });

  it("runs `use <name>` from the hover's link, and opens the list when it has no name", async () => {
    const loaded = activated();
    await settled();
    await loaded.recorded.commands.get("zclaude.use")("work");
    assert.deepEqual(loaded.ran, [["api", "use", "work"]]);
    loaded.recorded.answer = () => null;
    await loaded.recorded.commands.get("zclaude.use")();
    assert.equal(loaded.recorded.picks.length, 1, "a bare zclaude.use is the click");
  });

  it("does nothing when the account picked is the one already in force", async () => {
    const loaded = activated({ accounts: { active: "work" } });
    await settled();
    await click(loaded, row("use", "work"));
    assert.deepEqual(loaded.ran, []);
  });

  it("does not refuse a Z.ai profile", async () => {
    const loaded = activated();
    await settled();
    await click(loaded, row("use", "chinese"));
    assert.deepEqual(loaded.ran, [["api", "use", "chinese"]]);
  });

  it("reports what zclaude refused, and does not offer a restart for a change that did not happen", async () => {
    const loaded = activated({
      run: (args) => (args[1] === "use" ? { ok: false, code: 1, stdout: "", stderr: "unknown profile" } : undefined),
    });
    loaded.recorded.accept = true;
    await settled();
    await loaded.recorded.commands.get("zclaude.use")("work");
    assert.match(loaded.recorded.messages.at(-1), /Could not switch to work/u);
    assert.doesNotMatch(loaded.recorded.messages.join("\n"), /Open sessions keep/u);
    assert.deepEqual(restarts(loaded), []);
  });

  it("opens the sign-in terminal when a profile whose login is out is picked", async () => {
    const loaded = activated({
      json: (args) =>
        args[1] === "accounts" && args.includes("--usage")
          ? LIST.map((one) => ({ ...one, usage: { state: one.name === "work" ? "dead" : "ok" } }))
          : answers().json(args),
    });
    await settled();
    await click(loaded, row("use", "work"));
    assert.deepEqual(loaded.recorded.terminals[0].sent, ["/fake/zclaude account login work"]);
    assert.deepEqual(loaded.ran, []);
  });
});

describe("pinning a folder", () => {
  it("runs `pin <name> --dir <folder>` and follows the pin in the bar", async () => {
    const loaded = activated();
    await settled();
    await loaded.recorded.commands.get("zclaude.pinHere")("work");
    assert.deepEqual(loaded.ran, [["api", "pin", "work", "--dir", FOLDER]]);
    assert.equal(barText(loaded), "zc $(pinned) work");
    assert.match(loaded.recorded.messages.at(-1), /^Claude Code sessions in this folder start on work\./u);
  });

  it("asks which account when the pin row is chosen, and pins the one named", async () => {
    const loaded = activated();
    await settled();
    await click(loaded, row("pin"));
    loaded.recorded.answer = () => "home";
    await loaded.recorded.commands.get("zclaude.pinHere")();
    const asked = loaded.recorded.picks.at(-1);
    assert.deepEqual(asked.choices, ["claude", "work", "home", "chinese"]);
    assert.match(asked.options.placeHolder, new RegExp(`Pin ${FOLDER}`, "u"));
    assert.ok(loaded.ran.some((args) => args.join(" ") === `api pin home --dir ${FOLDER}`));
  });

  it("pins nothing when the question is dismissed", async () => {
    const loaded = activated();
    await settled();
    loaded.recorded.answer = () => null;
    await loaded.recorded.commands.get("zclaude.pinHere")();
    assert.deepEqual(loaded.ran, []);
  });

  it("says a pin needs a folder, and runs nothing, when none is open", async () => {
    const loaded = loadExtension(answers());
    loaded.vscode.workspace.workspaceFolders = undefined;
    loaded.extension.activate({ subscriptions: [] });
    await settled();
    await loaded.recorded.commands.get("zclaude.pinHere")("work");
    await loaded.recorded.commands.get("zclaude.unpin")();
    assert.deepEqual(loaded.ran, []);
    assert.match(loaded.recorded.messages.at(-1), /Open a folder first/u);
    const rows = (await click(loaded, () => null)).choices;
    assert.ok(rows.every((one) => one.action !== "zclaude.action.pin" && one.action !== "zclaude.action.unpin"));
  });

  it("offers Unpin, not Pin, for a pinned folder, and `pin --clear` removes the pin", async () => {
    const loaded = activated({ accounts: { active: "home", pins: { [FOLDER]: "work" } } });
    await settled();
    const rows = (await click(loaded, row("unpin"))).choices;
    assert.ok(rows.every((one) => one.action !== "zclaude.action.pin"));
    assert.deepEqual(loaded.ran, [["api", "unpin", "--dir", FOLDER]]);
    assert.equal(barText(loaded), "zc home", "the folder follows the machine's account again");
    assert.match(loaded.recorded.messages.at(-1), /^This folder follows the machine's account again\./u);
  });

  it("unpins from the hover's command too", async () => {
    const loaded = activated({ accounts: { pins: { [FOLDER]: "work" } } });
    await settled();
    await loaded.recorded.commands.get("zclaude.unpin")();
    assert.deepEqual(loaded.ran, [["api", "unpin", "--dir", FOLDER]]);
  });

  it("reports a pin zclaude refused, and offers no restart", async () => {
    const loaded = activated({
      run: (args) => (args[1] === "pin" ? { ok: false, code: 1, stdout: "", stderr: "no such profile" } : undefined),
    });
    loaded.recorded.accept = true;
    await settled();
    await loaded.recorded.commands.get("zclaude.pinHere")("work");
    assert.match(loaded.recorded.messages.at(-1), /Could not pin this folder to work/u);
    assert.deepEqual(restarts(loaded), []);
    assert.equal(barText(loaded), "zc me");
  });
});

describe("restarting the sessions already open", () => {
  const changes = {
    use: (loaded) => loaded.recorded.commands.get("zclaude.use")("work"),
    "pin here": (loaded) => loaded.recorded.commands.get("zclaude.pinHere")("work"),
    unpin: (loaded) => loaded.recorded.commands.get("zclaude.unpin")(),
    install: (loaded) => loaded.recorded.commands.get("zclaude.install")(),
  };

  for (const [name, change] of Object.entries(changes)) {
    it(`restarts the extension host after ${name} when "Restart sessions now" is chosen`, async () => {
      const loaded = activated({ accounts: { pins: { [FOLDER]: "home" } } });
      loaded.recorded.accept = true;
      await settled();
      await change(loaded);
      assert.deepEqual(restarts(loaded), [["workbench.action.restartExtensionHost"]]);
      assert.match(loaded.recorded.messages.at(-1), /Open sessions keep their account until they restart/u);
    });

    it(`leaves the sessions alone after ${name} when the offer is not taken`, async () => {
      const loaded = activated({ accounts: { pins: { [FOLDER]: "home" } } });
      await settled();
      await change(loaded);
      assert.deepEqual(restarts(loaded), []);
      assert.ok(
        loaded.recorded.messages.some((text) => /Open sessions keep/u.test(text)),
        "the offer was made",
      );
    });
  }

  it("installs the shims with `setup shims`", async () => {
    const loaded = activated({ accounts: { shims: SHIMS_OFF } });
    await settled();
    assert.equal(barText(loaded), "zc me $(warning)");
    await loaded.recorded.commands.get("zclaude.install")();
    assert.deepEqual(loaded.ran, [["api", "shims"]]);
    await settled();
    assert.equal(barText(loaded), "zc me", "the warning goes once they are installed");
  });
});

describe("Claude Code's process wrapper", () => {
  // The CLI is the only writer of claudeProcessWrapper (`use --install`,
  // `vscode install`); the extension reads zclaude's state and never writes it.
  const wrapperWrites = (loaded) => loaded.recorded.settings.writes.filter((write) => write.key === WRAPPER_KEY);
  const situations = {
    "no wrapper set, shims installed": [{}, null],
    "an older zclaude wrapper set": [{}, "/old/place/claude-vscode-wrapper"],
    "zclaude's wrapper already set": [{}, WRAPPER],
    "somebody else's wrapper set": [{}, "/usr/local/bin/my-wrapper"],
    "zclaude's wrapper set, shims not installed": [{ accounts: { shims: SHIMS_OFF } }, WRAPPER],
    "a foreign wrapper set, shims not installed": [{ accounts: { shims: SHIMS_OFF } }, "/usr/local/bin/my-wrapper"],
    "nothing set, shims not installed": [{ accounts: { shims: SHIMS_OFF } }, null],
  };

  for (const [name, [extra, wrapper]] of Object.entries(situations)) {
    it(`writes no wrapper setting on activation with ${name}`, async () => {
      const loaded = activated(extra, undefined, { wrapper });
      await settled();
      assert.deepEqual(wrapperWrites(loaded), []);
      assert.equal(loaded.recorded.settings.global[WRAPPER_KEY], wrapper ?? undefined, "the setting is as it was");
    });
  }

  it("writes none after `setup shims` either: the CLI did that", async () => {
    const loaded = activated({ accounts: { shims: SHIMS_OFF } }, undefined, { wrapper: null });
    await settled();
    loaded.recorded.accept = true;
    await loaded.recorded.commands.get("zclaude.install")();
    await settled();
    assert.deepEqual(loaded.ran, [["api", "shims"]]);
    assert.deepEqual(wrapperWrites(loaded), []);
    assert.deepEqual(restarts(loaded), [["workbench.action.restartExtensionHost"]], "the restart is still offered");
  });

  it("keeps the status bar when VS Code refuses the settings write", async () => {
    const loaded = loadExtension(answers());
    loaded.recorded.settingsError = "the settings file is read-only";
    loaded.extension.activate({ subscriptions: [] });
    await settled();
    assert.equal(loaded.vscode.window.statusBar.shown, true);
    assert.equal(barText(loaded), "zc me");
  });
});

describe("what the extension shows of running sessions", () => {
  const withSessions = (sessions) => {
    const base = answers();
    return {
      ...base,
      json: (args) => {
        if (args[1] === "sessions") return sessions;
        const answer = base.json(args);
        return args[1] === "accounts" ? answer.map((one) => ({ ...one, accountKey: `key-${one.name}` })) : answer;
      },
    };
  };
  const shown = async (sessions) => {
    const loaded = loadExtension(withSessions(sessions));
    loaded.extension.activate({ subscriptions: [] });
    await settled();
    return hover(loaded);
  };

  it("counts a row by its account when zclaude sends byAccount, whatever byProfile says", async () => {
    const text = await shown({
      sessions: [],
      byAccount: [["key-work", { total: 3, working: 2 }]],
      byProfile: [["work", { total: 1, working: 0 }]],
    });
    assert.match(text, /codicon-circle-filled"><\/span>&nbsp;3</u);
    assert.doesNotMatch(text, /circle-outline"><\/span>&nbsp;1</u);
  });

  it("falls back to byProfile when an older zclaude sends no byAccount", async () => {
    const text = await shown({ sessions: [], byProfile: [["work", { total: 2, working: 1 }]] });
    assert.match(text, /codicon-circle-filled"><\/span>&nbsp;2</u);
  });

  it("shows nothing for a failed read of the sessions", async () => {
    const text = await shown(null);
    assert.doesNotMatch(text, /codicon-circle-(filled|outline)/u);
  });
});

describe("moving a 0.3 workspace pin", () => {
  const WORK_DIR = "/home/me/.zclaude/profiles/work";

  it("turns a workspace CLAUDE_CONFIG_DIR into `pin <profile> --dir <folder>`, and removes the entry", async () => {
    const loaded = activated({}, [
      { name: "KEEP_ME", value: "1" },
      { name: "CLAUDE_CONFIG_DIR", value: WORK_DIR },
      { name: "AND_ME", value: "2" },
    ]);
    await settled();
    assert.deepEqual(loaded.ran, [["api", "pin", "work", "--dir", FOLDER]]);
    assert.deepEqual(lastWrite(loaded), {
      where: "workspace",
      key: ENV_KEY,
      value: [
        { name: "KEEP_ME", value: "1" },
        { name: "AND_ME", value: "2" },
      ],
    });
    // The refresh that migrates drew the bar from what zclaude said before the
    // pin; the next refresh (VS Code fires one when the setting changes) shows it.
    await loaded.recorded.commands.get("zclaude.refresh")();
    assert.equal(barText(loaded), "zc $(pinned) work", "the pin is what the bar shows");
  });

  it("removes the setting entirely when nothing else is left in it", async () => {
    const loaded = activated({}, [{ name: "CLAUDE_CONFIG_DIR", value: `${WORK_DIR}/` }]);
    await settled();
    assert.deepEqual(lastWrite(loaded), { where: "workspace", key: ENV_KEY, value: undefined });
    assert.equal(loaded.recorded.settings.workspace[ENV_KEY], undefined);
  });

  it("makes a user-level entry the machine's account only while the active account is the default login", async () => {
    const loaded = activated({}, undefined, { globalVariables: [{ name: "CLAUDE_CONFIG_DIR", value: WORK_DIR }] });
    await settled();
    assert.deepEqual(loaded.ran, [["api", "use", "work"]]);
    assert.deepEqual(lastWrite(loaded), { where: "global", key: ENV_KEY, value: undefined });
    await loaded.recorded.commands.get("zclaude.refresh")();
    assert.equal(barText(loaded), "zc work");
  });

  it("drops a user-level entry without touching an account somebody already chose", async () => {
    const loaded = activated({ accounts: { active: "home" } }, undefined, {
      globalVariables: [{ name: "CLAUDE_CONFIG_DIR", value: WORK_DIR }],
    });
    await settled();
    assert.deepEqual(loaded.ran, [], "home stays the account");
    assert.deepEqual(lastWrite(loaded), { where: "global", key: ENV_KEY, value: undefined });
    assert.equal(barText(loaded), "zc home");
  });

  it("leaves a directory zclaude does not know, or the default login's own, where it is", async () => {
    for (const dir of ["/somewhere/else", "/home/me/.claude"]) {
      const variables = [{ name: "CLAUDE_CONFIG_DIR", value: dir }];
      const loaded = activated({}, variables, { globalVariables: variables });
      await settled();
      assert.deepEqual(loaded.ran, [], dir);
      assert.deepEqual(loaded.recorded.settings.writes, [], dir);
    }
  });

  it("keeps the entry when the pin could not be made, so the next refresh tries again", async () => {
    const loaded = activated(
      { run: (args) => (args[1] === "pin" ? { ok: false, code: 1, stdout: "", stderr: "refused" } : undefined) },
      [{ name: "CLAUDE_CONFIG_DIR", value: WORK_DIR }],
    );
    await settled();
    assert.deepEqual(loaded.recorded.settings.writes, []);
    assert.equal(loaded.recorded.settings.workspace[ENV_KEY].length, 1);
  });

  it("keeps the entry when no folder is open to pin", async () => {
    const loaded = loadExtension(answers());
    loaded.vscode.workspace.workspaceFolders = undefined;
    loaded.recorded.settings.workspace[ENV_KEY] = [{ name: "CLAUDE_CONFIG_DIR", value: WORK_DIR }];
    loaded.extension.activate({ subscriptions: [] });
    await settled();
    assert.deepEqual(loaded.ran, []);
    assert.equal(loaded.recorded.settings.workspace[ENV_KEY].length, 1);
  });
});

describe("the other actions", () => {
  it("opens a terminal to add a profile, because signing in needs one", async () => {
    const loaded = activated();
    await click(loaded, row("add"));
    assert.deepEqual(loaded.recorded.terminals[0].sent, ["/fake/zclaude account add"]);
    assert.deepEqual(loaded.ran, [], "nothing was run behind the terminal");
  });

  it("opens the sign-in terminal from the hover's link", async () => {
    const loaded = activated();
    await loaded.recorded.commands.get("zclaude.signIn")("work");
    assert.deepEqual(loaded.recorded.terminals[0].sent, ["/fake/zclaude account login work"]);
  });

  it("removes a profile only after the confirmation is accepted", async () => {
    const loaded = activated();
    await settled();
    // showWarningMessage returns undefined in the stub, which is the modal being dismissed.
    await click(loaded, row("remove"));
    assert.deepEqual(loaded.ran, [], "a dismissed confirmation must not delete anything");
  });

  it("runs `remove <name> --yes` once the confirmation is accepted, and never offers the default login", async () => {
    const loaded = activated();
    await settled();
    loaded.vscode.window.showWarningMessage = async (text, options, action) => action;
    await click(loaded, row("remove"));
    const names = loaded.recorded.picks.at(-1).choices;
    assert.deepEqual(names, ["work", "home", "chinese"]);
    assert.deepEqual(loaded.ran, [["api", "remove", "work"]]);
  });

  it("reads the accounts again after a removal", async () => {
    const loaded = activated();
    await settled();
    loaded.vscode.window.showWarningMessage = async (text, options, action) => action;
    const before = loaded.asked.filter((args) => args[1] === "accounts").length;
    await click(loaded, row("remove"));
    assert.ok(loaded.asked.filter((args) => args[1] === "accounts").length > before);
  });

  it("reports a failed removal", async () => {
    const loaded = activated({
      run: (args) => (args[1] === "remove" ? { ok: false, code: 1, stdout: "", stderr: "busy" } : undefined),
    });
    await settled();
    loaded.vscode.window.showWarningMessage = async (text, options, action) => action;
    await click(loaded, row("remove"));
    assert.match(loaded.recorded.messages.at(-1), /Could not remove "work"/u);
  });

  it("offers the settings when it cannot find zclaude at all", async () => {
    const loaded = loadExtension({ ...answers(), binary: null });
    loaded.extension.activate({ subscriptions: [] });
    await loaded.recorded.commands.get("zclaude.pick")();
    assert.equal(loaded.recorded.picks.length, 0, "an empty list helps nobody");
    assert.match(loaded.recorded.messages.at(-1), /zclaude was not found/u);
  });

  it("marks the status bar and offers the update when zclaude is too old", async () => {
    const loaded = loadExtension({ ...answers(), version: "0.3.9" });
    loaded.extension.activate({ subscriptions: [] });
    await settle();
    assert.equal(barText(loaded), "zc $(warning)");
    await loaded.recorded.commands.get("zclaude.pick")();
    assert.equal(loaded.recorded.picks.length, 0, "an old zclaude cannot answer `use --json`");
    assert.match(loaded.recorded.messages.at(-1), /zclaude 0\.3\.9 is older than 0\.4\.0/u);
    assert.deepEqual(loaded.ran, [], "and nothing is run against it");
  });

  it("runs self update in a terminal when that offer is accepted", async () => {
    const loaded = loadExtension({ ...answers(), version: "0.3.9" });
    loaded.vscode.window.showWarningMessage = async (text, action) => action;
    loaded.extension.activate({ subscriptions: [] });
    await settle();
    await loaded.recorded.commands.get("zclaude.pick")();
    assert.deepEqual(loaded.recorded.terminals[0].sent, ["/fake/zclaude self update"]);
  });
});

describe("the status bar item is never missing", () => {
  // The item was once shown only after two subprocess calls and never on an
  // error path, so a machine where either failed got no item and nothing to
  // click to find out why.
  it("is on screen before it has asked zclaude anything", () => {
    const loaded = activated();
    assert.equal(loaded.vscode.window.statusBar.shown, true, "shown synchronously, not after the first await");
    assert.equal(barText(loaded), "zc");
  });

  it("stays on screen, saying so, when zclaude cannot be found", async () => {
    const loaded = loadExtension({ ...answers(), binary: null });
    loaded.extension.activate({ subscriptions: [] });
    await settle();
    assert.equal(loaded.vscode.window.statusBar.shown, true);
    assert.match(barText(loaded), /warning/u);
    assert.match(loaded.vscode.window.statusBar.tooltip.value, /was not found/u);
  });

  it("stays on screen, with the reason, when `list` fails", async () => {
    const loaded = activated({
      run: (args) => (args[1] === "accounts" ? { ok: false, code: 2, stdout: "", stderr: "list exploded" } : undefined),
    });
    await settled();
    assert.match(barText(loaded), /warning/u);
    assert.match(hover(loaded), /could not read your accounts\n\nlist exploded/u);
  });

  it("stays on screen, showing the default login, when `use --json` fails", async () => {
    const loaded = activated({
      run: (args) => (args[1] === "use" ? { ok: false, code: 2, stdout: "", stderr: "use exploded" } : undefined),
    });
    await settled();
    assert.equal(loaded.vscode.window.statusBar.shown, true);
    assert.equal(barText(loaded), "zc me");
    assert.deepEqual(loaded.recorded.settings.writes, [], "no settings are rewritten on a guess");
  });

  it("stays on screen when asking zclaude fails outright", async () => {
    const loaded = activated({
      json: () => {
        throw new Error("the Keychain said no");
      },
    });
    await settled();
    assert.equal(loaded.vscode.window.statusBar.shown, true);
    assert.match(barText(loaded), /warning/u);
  });
});

describe("setting up sync from the editor", () => {
  /** zclaude's side of `api sync-on` on a first machine: sign in, ask the passphrase, finish. */
  const firstMachine = async (onEvent, sent) => {
    onEvent({ event: "open", url: "https://accounts.example/consent" });
    onEvent({ event: "signed-in", email: "me@example.com" });
    onEvent({ event: "passphrase", kind: "new", min: 12 });
    for (let tries = 0; tries < 100 && sent.length === 0; tries += 1) await settle();
    if (sent[0] !== "<stopped>") onEvent({ event: "done", how: "created", email: "me@example.com", service: true });
    return { code: sent[0] === "<stopped>" ? 130 : 0, stderr: "" };
  };

  it("runs `api sync-on`, opens Google in the browser, asks the passphrase twice in masked boxes, and says done", async () => {
    const loaded = activated({ converse: firstMachine });
    await settled();
    loaded.recorded.inputs.push("a long recovery passphrase", "a long recovery passphrase");
    await loaded.recorded.commands.get("zclaude.syncOn")();
    assert.ok(loaded.ran.some((args) => args.join(" ") === "api sync-on"));
    assert.deepEqual(loaded.recorded.opened, ["https://accounts.example/consent"]);
    assert.equal(loaded.recorded.inputBoxes.length, 2);
    assert.ok(loaded.recorded.inputBoxes.every((box) => box.password === true && box.ignoreFocusOut === true));
    assert.equal(loaded.recorded.terminals.length, 0, "no terminal");
    assert.ok(
      loaded.recorded.messages.some((text) => /^Sync is on as me@example\.com: your vault is created/u.test(text)),
    );
  });

  it("refuses a short passphrase in the box itself, and a second entry that does not match asks again", async () => {
    const loaded = activated({ converse: firstMachine });
    await settled();
    loaded.recorded.inputs.push(
      "a long recovery passphrase",
      "something else entirely",
      "a long recovery passphrase",
      "a long recovery passphrase",
    );
    await loaded.recorded.commands.get("zclaude.syncOn")();
    const [first] = loaded.recorded.inputBoxes;
    assert.match(first.validateInput("short"), /At least 12 characters \(5 so far\)/u);
    assert.equal(first.validateInput("a long recovery passphrase"), null);
    assert.equal(loaded.recorded.inputBoxes.length, 4, "the mismatch asked for both again");
  });

  it("backing out of the passphrase stops zclaude and claims nothing", async () => {
    const loaded = activated({ converse: firstMachine });
    await settled();
    await loaded.recorded.commands.get("zclaude.syncOn")();
    assert.ok(loaded.recorded.messages.every((text) => !/Sync is on/u.test(text)));
  });
});

describe("signing another machine in from the editor", () => {
  it("runs `api sync-login <machine>`, opens its one page here, follows each account, and says what the machine took", async () => {
    const converse = async (onEvent) => {
      onEvent({ event: "open", url: "http://localhost:5/k/" });
      onEvent({ event: "sent", name: "work" });
      onEvent({ event: "account", name: "work", who: "", index: 0, total: 2 });
      onEvent({ event: "wrong", name: "home", why: "that was me@x.y · Acme" });
      onEvent({ event: "waiting", machine: "mini" });
      onEvent({
        event: "done",
        machine: "mini",
        installed: ["work"],
        waiting: [],
        failed: [{ name: "home", why: "wrong account" }],
      });
      return { code: 0, stderr: "" };
    };
    const loaded = activated({
      converse,
      sync: { enabled: true, machines: [{ machine: "m-mini", label: "mini", at: 1 }] },
    });
    await settled();
    await loaded.recorded.commands.get("zclaude.syncLogin")();
    assert.ok(loaded.ran.some((args) => args.join(" ") === "api sync-login mini"));
    assert.deepEqual(loaded.recorded.opened, ["http://localhost:5/k/"], "one page for every account");
    assert.ok(loaded.recorded.progress.some((text) => /copy each account's link into the browser profile/u.test(text)));
    assert.ok(loaded.recorded.progress.some((text) => /^1\/2 signed in \(work\)$/u.test(text)));
    assert.ok(loaded.recorded.progress.some((text) => /home: that was me@x\.y · Acme; open its link/u.test(text)));
    assert.ok(
      loaded.recorded.messages.some((text) =>
        /^mini: signed in: work · not signed in: home \(wrong account\)\.$/u.test(text),
      ),
    );
    assert.equal(loaded.recorded.terminals.length, 0);
  });

  it("says so when no other machine syncs yet", async () => {
    const loaded = activated({ sync: { enabled: true, machines: [] } });
    await settled();
    await loaded.recorded.commands.get("zclaude.syncLogin")();
    assert.ok(loaded.recorded.messages.some((text) => /No other machine syncs yet/u.test(text)));
  });
});

describe("what the extension no longer does", () => {
  it("has no switch, restore or auto-lease code or setting left", async () => {
    const { readFile } = await import("node:fs/promises");
    for (const file of ["extension.js", "items.js", "cli.js"]) {
      const source = await readFile(new URL(`../extension/src/${file}`, import.meta.url), "utf8");
      assert.doesNotMatch(source, /\[\s*"(?:switch|auto)"|lease|attach|zclaude\.(?:switchTo|restore|auto)\b/u, file);
    }
    const manifest = require("../extension/package.json");
    assert.deepEqual(
      Object.keys(manifest.contributes.configuration.properties).toSorted((a, b) => a.localeCompare(b)),
      ["zclaude.path", "zclaude.showUsage"],
    );
  });

  it("no longer pins a workspace through claudeCode.environmentVariables", async () => {
    const loaded = activated();
    await settled();
    await loaded.recorded.commands.get("zclaude.pinHere")("work");
    await loaded.recorded.commands.get("zclaude.use")("home");
    assert.ok(
      loaded.recorded.settings.writes.every((write) => write.key !== ENV_KEY),
      "pinning is `zclaude pin`, which Claude Code's machine-scoped setting cannot ignore",
    );
  });
});
