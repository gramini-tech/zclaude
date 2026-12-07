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

/** Just enough VS Code, recording what the extension did with it. */
function stubVscode() {
  const recorded = {
    messages: [],
    terminals: [],
    commands: new Map(),
    picks: [],
    settings: { workspace: {}, global: {}, writes: [] },
  };
  const disposable = () => ({ dispose() {} });
  const statusBar = { text: "", tooltip: null, command: null, shown: false, show() {}, hide() {}, dispose() {} };
  statusBar.show = () => {
    statusBar.shown = true;
  };
  statusBar.hide = () => {
    statusBar.shown = false;
  };

  const vscode = {
    StatusBarAlignment: { Left: 1, Right: 2 },
    MarkdownString: class {
      constructor(value) {
        this.value = value;
      }
    },
    ConfigurationTarget: { Global: 1, Workspace: 2 },
    workspace: {
      workspaceFolders: [{ name: "project" }],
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
      createStatusBarItem: () => statusBar,
      createOutputChannel: () => ({ appendLine() {}, show() {}, dispose() {} }),
      createTerminal: (name) => {
        const terminal = {
          name,
          sent: [],
          show() {},
          sendText(text) {
            terminal.sent.push(text);
          },
        };
        recorded.terminals.push(terminal);
        return terminal;
      },
      showInformationMessage: async (text) => {
        recorded.messages.push(text);
      },
      showWarningMessage: async (text) => {
        recorded.messages.push(text);
      },
      showErrorMessage: async (text) => {
        recorded.messages.push(text);
      },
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
      executeCommand: async () => {},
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

const answers = (extra = {}) => ({
  json: (args) => {
    if (args[0] === "list" && args.includes("--usage")) {
      return LIST.map((one) => ({ ...one, usage: { state: "ok", fiveHour: { pct: 5 }, weekly: null } }));
    }
    if (args[0] === "list") return LIST;
    if (args[0] === "pick") return { profile: "home", reason: "the most room", klass: "opus", accounts: [] };
    if (args[0] === "sessions") return { sessions: [], byProfile: [["work", { total: 1, working: 1 }]] };
    return null;
  },
  ...extra,
});

/** A loaded extension, activated, with the workspace setting already holding `variables`. */
function activated(extra = {}, variables) {
  const loaded = loadExtension(answers(extra));
  if (variables) loaded.recorded.settings.workspace[ENV_KEY] = variables;
  loaded.extension.activate({ subscriptions: [] });
  return loaded;
}

/** Click the status bar item, choosing the entry `choose` matches. */
async function click(loaded, choose = (items) => items[0]) {
  loaded.recorded.answer = choose;
  await loaded.recorded.commands.get("zclaude.pick")();
  return loaded.recorded.picks.at(-1);
}

/** The hover the status bar item is carrying right now. */
function hover(loaded) {
  return loaded.vscode.window.statusBar.tooltip?.value ?? "";
}

const lastWrite = (loaded) => loaded.recorded.settings.writes.at(-1);

describe("the extension in a window", () => {
  it("puts the default login's account in the status bar when nothing is pinned", async () => {
    const loaded = activated();
    await settle();
    await settle();
    assert.equal(loaded.vscode.window.statusBar.text, "zc me");
    assert.equal(loaded.vscode.window.statusBar.command, "zclaude.pick");
    assert.ok(loaded.vscode.window.statusBar.shown);
    loaded.extension.deactivate();
  });

  it("shows the profile the workspace's CLAUDE_CONFIG_DIR points at", async () => {
    const loaded = activated({}, [
      { name: "OTHER", value: "x" },
      { name: "CLAUDE_CONFIG_DIR", value: "/home/me/.zclaude/profiles/home" },
    ]);
    await settle();
    await settle();
    assert.equal(loaded.vscode.window.statusBar.text, "zc home");
    assert.match(hover(loaded), /This workspace uses \*\*home\*\*/u);
    assert.match(hover(loaded), /command:zclaude\.useDefault/u);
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
    assert.ok(declared.includes("zclaude.useHere") && declared.includes("zclaude.useDefault"));
  });

  it("asks zclaude only for commands that exist now: list, sessions and pick", async () => {
    const loaded = activated();
    await settle();
    await settle();
    await click(loaded);
    const used = new Set([...loaded.asked, ...loaded.ran].map((args) => args[0]));
    assert.deepEqual(
      [...used].toSorted((a, b) => a.localeCompare(b)),
      ["list", "pick", "sessions"],
    );
  });

  it("carries the whole picture in the hover: every entry, default login first", async () => {
    const loaded = activated();
    await settle();
    await settle();
    const text = hover(loaded);
    assert.match(text, /<table>/u);
    assert.match(text, /background-color:/u);
    assert.ok(text.indexOf("default login") < text.indexOf("<b>work</b>"));
    for (const name of ["work", "home", "chinese"]) assert.match(text, new RegExp(`<b>${name}</b>`, "u"));
    assert.match(text, /<td>1 active<br>/u, "sessions are counted");
    assert.match(text, /useHere\?%5B%22work%22%5D/u);
  });

  it("opens the list with Auto, the default login and every profile", async () => {
    const loaded = activated();
    const picked = await click(loaded, () => null);
    const rows = picked.choices;
    assert.match(rows[0].label, /Auto/u);
    assert.match(rows[0].description, /would use home/u);
    assert.match(rows[1].label, /Default login/u);
    assert.deepEqual(
      rows.filter((row) => row.action === "zclaude.action.use").map((row) => row.name),
      ["work", "home", "chinese"],
    );
  });
});

describe("pinning a workspace", () => {
  it("writes the profile's absolute dir at workspace scope and keeps every other entry", async () => {
    const loaded = activated({}, [
      { name: "KEEP_ME", value: "1" },
      { name: "CLAUDE_CONFIG_DIR", value: "/old" },
      { name: "AND_ME", value: "2" },
    ]);
    await click(loaded, (items) => items.find((item) => item.name === "home"));
    assert.deepEqual(lastWrite(loaded), {
      where: "workspace",
      key: ENV_KEY,
      value: [
        { name: "KEEP_ME", value: "1" },
        { name: "CLAUDE_CONFIG_DIR", value: "/home/me/.zclaude/profiles/home" },
        { name: "AND_ME", value: "2" },
      ],
    });
    assert.equal(
      loaded.recorded.messages.at(-1),
      "This workspace's Claude Code now uses home. Open a new Claude Code tab for it to take effect.",
    );
    assert.deepEqual(loaded.ran, [], "nothing was run: the setting is the whole change");
  });

  it("adds the entry when the setting did not exist, through the hover's command link", async () => {
    const loaded = activated();
    await loaded.recorded.commands.get("zclaude.useHere")("work");
    assert.deepEqual(lastWrite(loaded).value, [
      { name: "CLAUDE_CONFIG_DIR", value: "/home/me/.zclaude/profiles/work" },
    ]);
    await settle();
    assert.equal(loaded.vscode.window.statusBar.text, "zc work", "the item follows the setting");
  });

  it("does nothing when the profile picked is the one already pinned", async () => {
    const loaded = activated({}, [{ name: "CLAUDE_CONFIG_DIR", value: "/home/me/.zclaude/profiles/work" }]);
    await click(loaded, (items) => items.find((item) => item.name === "work"));
    assert.deepEqual(loaded.recorded.settings.writes, []);
  });

  it("refuses a Z.ai profile and writes nothing, because its key would land in settings", async () => {
    const loaded = activated();
    await click(loaded, (items) => items.find((item) => item.name === "chinese"));
    assert.deepEqual(loaded.recorded.settings.writes, []);
    assert.match(loaded.recorded.messages.at(-1), /Z\.ai plan.*plain text.*`zclaude chinese` in a terminal/u);
    await loaded.recorded.commands.get("zclaude.useHere")("chinese");
    assert.deepEqual(loaded.recorded.settings.writes, []);
  });

  it("refuses a name zclaude has never heard of", async () => {
    const loaded = activated();
    await loaded.recorded.commands.get("zclaude.useHere")("nobody");
    assert.deepEqual(loaded.recorded.settings.writes, []);
    assert.match(loaded.recorded.messages.at(-1), /no profile named "nobody"/u);
  });

  it("falls back to the user's settings without a folder, and says so", async () => {
    const loaded = loadExtension(answers());
    loaded.vscode.workspace.workspaceFolders = undefined;
    loaded.extension.activate({ subscriptions: [] });
    await loaded.recorded.commands.get("zclaude.useHere")("work");
    assert.equal(lastWrite(loaded).where, "global");
    assert.match(loaded.recorded.messages.at(-1), /No folder is open, so this is set for every window/u);
  });

  it("reports a settings write that VS Code refused, rather than claiming success", async () => {
    const loaded = activated();
    loaded.recorded.settingsError = "the settings file is read-only";
    await loaded.recorded.commands.get("zclaude.useHere")("work");
    assert.match(loaded.recorded.messages.at(-1), /Could not change .*read-only/u);
    assert.doesNotMatch(loaded.recorded.messages.join("\n"), /now uses/u);
  });

  it("makes Auto pin the profile `pick --json` named", async () => {
    const loaded = activated();
    await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.auto"));
    assert.deepEqual(lastWrite(loaded).value, [
      { name: "CLAUDE_CONFIG_DIR", value: "/home/me/.zclaude/profiles/home" },
    ]);
  });

  it("makes Auto choose the default login by clearing the pin", async () => {
    const loaded = activated(
      {
        json: (args) => (args[0] === "pick" ? { profile: "claude", reason: "the most room" } : answers().json(args)),
      },
      [{ name: "CLAUDE_CONFIG_DIR", value: "/home/me/.zclaude/profiles/work" }],
    );
    await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.auto"));
    assert.equal(lastWrite(loaded).value, undefined);
  });

  it("says what zclaude said when Auto cannot choose, and writes nothing", async () => {
    const loaded = activated({
      run: (args) =>
        args[0] === "pick"
          ? { ok: false, code: 2, stdout: "", stderr: "`zclaude pick` is not a command." }
          : { ok: true, code: 0, stdout: "", stderr: "" },
    });
    await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.auto"));
    assert.match(loaded.recorded.messages.at(-1), /is not a command/u);
    assert.deepEqual(loaded.recorded.settings.writes, []);
  });

  it("opens the sign-in terminal when a profile whose login is out is picked", async () => {
    const loaded = activated({
      json: (args) =>
        args[0] === "list" && args.includes("--usage")
          ? LIST.map((one) => ({ ...one, usage: { state: one.name === "work" ? "dead" : "ok" } }))
          : answers().json(args),
    });
    await click(loaded, (items) => items.find((item) => item.name === "work"));
    assert.deepEqual(loaded.recorded.terminals[0].sent, ["/fake/zclaude profile login work"]);
    assert.deepEqual(loaded.recorded.settings.writes, []);
  });
});

describe("going back to the default login", () => {
  it("removes only the CLAUDE_CONFIG_DIR entry", async () => {
    const loaded = activated({}, [
      { name: "KEEP_ME", value: "1" },
      { name: "CLAUDE_CONFIG_DIR", value: "/home/me/.zclaude/profiles/work" },
    ]);
    await loaded.recorded.commands.get("zclaude.useDefault")();
    assert.deepEqual(lastWrite(loaded), { where: "workspace", key: ENV_KEY, value: [{ name: "KEEP_ME", value: "1" }] });
    assert.match(loaded.recorded.messages.at(-1), /now uses your default login\. Open a new Claude Code tab/u);
  });

  it("removes the setting entirely when nothing else is left in it", async () => {
    const loaded = activated({}, [{ name: "CLAUDE_CONFIG_DIR", value: "/home/me/.zclaude/profiles/work" }]);
    await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.useDefault"));
    assert.deepEqual(lastWrite(loaded), { where: "workspace", key: ENV_KEY, value: undefined });
    assert.equal(loaded.recorded.settings.workspace[ENV_KEY], undefined);
  });
});

describe("the other actions", () => {
  it("opens a terminal to add a profile, because signing in needs one", async () => {
    const loaded = activated();
    await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.add"));
    assert.deepEqual(loaded.recorded.terminals[0].sent, ["/fake/zclaude add"]);
    assert.deepEqual(loaded.ran, [], "nothing was run behind the terminal");
  });

  it("opens the sign-in terminal from the hover's link", async () => {
    const loaded = activated();
    await loaded.recorded.commands.get("zclaude.signIn")("work");
    assert.deepEqual(loaded.recorded.terminals[0].sent, ["/fake/zclaude profile login work"]);
  });

  it("removes a profile only after the confirmation is accepted", async () => {
    const loaded = activated();
    // showWarningMessage returns undefined in the stub, which is the modal being dismissed.
    await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.remove"));
    assert.deepEqual(loaded.ran, [], "a dismissed confirmation must not delete anything");
  });

  it("runs `remove <name> --yes` once the confirmation is accepted, and never offers the default login", async () => {
    const loaded = activated();
    loaded.vscode.window.showWarningMessage = async (text, options, action) => action;
    await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.remove"));
    const names = loaded.recorded.picks.at(-1).choices;
    assert.deepEqual(names, ["work", "home", "chinese"]);
    assert.deepEqual(loaded.ran, [["remove", "work", "--yes"]]);
  });

  it("unpins a workspace whose profile was just removed", async () => {
    const loaded = activated({}, [
      { name: "KEEP_ME", value: "1" },
      { name: "CLAUDE_CONFIG_DIR", value: "/home/me/.zclaude/profiles/work" },
    ]);
    loaded.vscode.window.showWarningMessage = async (text, options, action) => action;
    await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.remove"));
    assert.deepEqual(lastWrite(loaded).value, [{ name: "KEEP_ME", value: "1" }]);
  });

  it("reports a failed removal", async () => {
    const loaded = activated({
      run: (args) =>
        args[0] === "remove"
          ? { ok: false, code: 1, stdout: "", stderr: "busy" }
          : { ok: true, code: 0, stdout: "", stderr: "" },
    });
    loaded.vscode.window.showWarningMessage = async (text, options, action) => action;
    await click(loaded, (items) => items.find((item) => item.action === "zclaude.action.remove"));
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
    const loaded = loadExtension({ ...answers(), version: "0.2.59" });
    loaded.extension.activate({ subscriptions: [] });
    await settle();
    assert.equal(loaded.vscode.window.statusBar.text, "zc $(warning)");
    await loaded.recorded.commands.get("zclaude.pick")();
    assert.equal(loaded.recorded.picks.length, 0, "an old zclaude answers every call with nothing");
    assert.match(loaded.recorded.messages.at(-1), /zclaude 0\.2\.59 is older than 0\.3\.0/u);
  });

  it("runs self-update in a terminal when that offer is accepted", async () => {
    const loaded = loadExtension({ ...answers(), version: "0.2.59" });
    loaded.vscode.window.showWarningMessage = async (text, action) => action;
    loaded.extension.activate({ subscriptions: [] });
    await settle();
    await loaded.recorded.commands.get("zclaude.pick")();
    assert.deepEqual(loaded.recorded.terminals[0].sent, ["/fake/zclaude self-update"]);
  });
});

describe("the status bar item is never missing", () => {
  // The item was once shown only after two subprocess calls and never on an
  // error path, so a machine where either failed got no item and nothing to
  // click to find out why.
  it("is on screen before it has asked zclaude anything", () => {
    const loaded = activated();
    assert.equal(loaded.vscode.window.statusBar.shown, true, "shown synchronously, not after the first await");
    assert.equal(loaded.vscode.window.statusBar.text, "zc");
  });

  it("stays on screen, saying so, when zclaude cannot be found", async () => {
    const loaded = loadExtension({ ...answers(), binary: null });
    loaded.extension.activate({ subscriptions: [] });
    await settle();
    assert.equal(loaded.vscode.window.statusBar.shown, true);
    assert.match(loaded.vscode.window.statusBar.text, /warning/u);
    assert.match(loaded.vscode.window.statusBar.tooltip.value, /was not found/u);
  });

  it("stays on screen, with the reason, when `list` fails", async () => {
    const loaded = activated({
      run: (args) => (args[0] === "list" ? { ok: false, code: 2, stdout: "", stderr: "list exploded" } : undefined),
    });
    await settle();
    await settle();
    assert.match(loaded.vscode.window.statusBar.text, /warning/u);
    assert.match(hover(loaded), /could not be read: list exploded/u);
  });

  it("stays on screen when asking zclaude fails outright", async () => {
    const loaded = activated({
      json: () => {
        throw new Error("the Keychain said no");
      },
    });
    await settle();
    await settle();
    assert.equal(loaded.vscode.window.statusBar.shown, true);
    assert.match(loaded.vscode.window.statusBar.text, /warning/u);
  });
});

describe("what the extension no longer does", () => {
  it("has no switch, restore or auto-lease code or setting left", async () => {
    const { readFile } = await import("node:fs/promises");
    for (const file of ["extension.js", "items.js", "cli.js"]) {
      const source = await readFile(new URL(`../extension/src/${file}`, import.meta.url), "utf8");
      assert.doesNotMatch(
        source,
        /\[\s*"(?:switch|auto)"|"auto",|lease|attach|zclaude\.(?:switchTo|restore|auto)\b/u,
        file,
      );
    }
    const manifest = require("../extension/package.json");
    assert.deepEqual(
      Object.keys(manifest.contributes.configuration.properties).toSorted((a, b) => a.localeCompare(b)),
      ["zclaude.path", "zclaude.showUsage"],
    );
  });
});
