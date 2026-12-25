// Writes the goldens the terminal interface (rust/src/ui) is tested against,
// through the Node version's own code (legacy/node/src/ui/*.js and the
// @inquirer prompts under them), never assembled by hand: the banner in each
// colour mode and width, and every prompt and the profile menu driven by
// scripted keys, with the exact bytes each key makes the terminal receive.
// Run from the repository root: node rust/goldens/ui-writers.mjs
//
// @inquirer fixes its colours when it is first imported, so the colour and
// plain recordings are made by two child runs of this file (--mode=colour,
// --mode=plain) and the parent only starts them.
import { execFileSync } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import { PassThrough } from "node:stream";
import { fileURLToPath } from "node:url";

const out = new URL("ui/", import.meta.url).pathname;
const here = fileURLToPath(import.meta.url);
const mode = process.argv.find((argument) => argument.startsWith("--mode="))?.slice("--mode=".length);

// ------------------------------------------------------------------ banner

async function writeBanner() {
  const { renderBanner } = await import("../../legacy/node/src/ui/banner.js");
  const { VERSION } = await import("../../legacy/node/src/config.js");
  const cases = [];
  for (const colourMode of ["none", "256", "truecolor"]) {
    for (const columns of [40, 68, 69, 80, 120]) {
      cases.push({ mode: colourMode, columns, version: VERSION, text: renderBanner({ columns, mode: colourMode }) });
    }
  }
  await writeFile(`${out}banner.json`, `${JSON.stringify(cases, undefined, 2)}\n`);
}

// ----------------------------------------------------------------- prompts

const wait = (ms) =>
  new Promise((resolve) => {
    setTimeout(resolve, ms);
  });

// The profile-name rule of the add wizard: three characters at least.
const check = (raw) => {
  const name = raw.trim();
  if (name.length < 3) throw new Error("Names need at least three characters.");
  return name.toLowerCase();
};

const DOWN = "\u{1B}[B";
const UP = "\u{1B}[A";
const LEFT = "\u{1B}[D";
const DELETE_BACK = "\u{7F}";
const CTRL_C = "\u{3}";
const CTRL_T = "\u{14}";
const CTRL_U = "\u{15}";

const noop = () => {};

// A prompt ends the output it was given when it settles; a wizard asks several in a row.
class Screen extends PassThrough {
  end() {
    return this;
  }
}

// A usage store that has only what it is told: the readings of the `known` ids.
const usageStore = ({ loading, known }, readings) => ({
  loading,
  get: (id) => (known.includes(id) ? readings[id] : undefined),
  subscribe: () => noop,
  load: async () => {},
});

// How long each step waits for the terminal to answer, in ms.
const timing = { menu: { tick: 40 }, loading: { tick: 12 } };

// Run `start` and say how it ended, as a value.
async function settle(start) {
  try {
    return { answer: await start() };
  } catch (error) {
    return { failed: `${error?.name}: ${error?.message}` };
  }
}

async function recordPrompts(colourMode) {
  // A fixed clock, so a countdown in a row reads the same in every recording.
  const FIXED_NOW = Date.parse("2026-12-20T09:00:00.000Z");
  const RealDate = Date;
  // eslint-disable-next-line unicorn/no-global-object-property-assignment -- the goldens need Node's menu on a fixed clock
  globalThis.Date = class extends RealDate {
    static now() {
      return FIXED_NOW;
    }
    constructor(...parts) {
      super(...(parts.length > 0 ? parts : [FIXED_NOW]));
    }
  };

  const wizard = await import("../../legacy/node/src/ui/wizard.js");
  const profileWizard = await import("../../legacy/node/src/ui/profile-wizard.js");
  const menu = await import("../../legacy/node/src/ui/menu.js");
  const profileMenu = await import("../../legacy/node/src/ui/profile-menu.js");

  const originals = {
    stdin: Object.getOwnPropertyDescriptor(process, "stdin"),
    stdout: Object.getOwnPropertyDescriptor(process, "stdout"),
    stderr: Object.getOwnPropertyDescriptor(process, "stderr"),
  };

  /**
   * Run `start` on a pseudo-terminal of `columns` columns, feed it each of
   * `keys` in turn and record what the terminal received after each.
   * @param {() => Promise<unknown>} start
   * @param {string[]} keys
   * @param {{columns?: number, tick?: number}} [options]
   */
  async function capture(start, keys, { columns = 80, tick = 30 } = {}) {
    const input = new PassThrough();
    const screen = new Screen();
    const errors = new PassThrough();
    screen.columns = columns;
    errors.columns = columns;
    const chunks = [];
    screen.on("data", (chunk) => {
      chunks.push(chunk);
    });
    const take = () => {
      const text = Buffer.concat(chunks).toString("utf8");
      chunks.length = 0;
      return text;
    };
    Object.defineProperties(process, {
      stdin: { value: input, configurable: true },
      stdout: { value: screen, configurable: true },
      stderr: { value: errors, configurable: true },
    });
    try {
      let settled;
      const run = (async () => {
        settled = await settle(start);
      })();
      await wait(tick);
      const steps = [{ keys: undefined, out: take() }];
      for (const typed of keys) {
        input.write(typed);
        await wait(tick);
        steps.push({ keys: typed, out: take() });
      }
      await wait(tick);
      const rest = take();
      if (rest) steps.push({ keys: undefined, out: rest });
      if (!settled) {
        input.end();
        await Promise.race([run, wait(200)]);
      }
      return { steps, ...(settled ?? { pending: true }) };
    } finally {
      input.end();
      for (const [name, descriptor] of Object.entries(originals)) Object.defineProperty(process, name, descriptor);
    }
  }

  const cases = [];
  const record = async (name, start, keys, options = {}) => {
    const result = await capture(start, keys, options);
    cases.push({ name, columns: options.columns ?? 80, keys, ...result });
  };

  // The select family: every question the wizards ask.
  await record("provider", () => profileWizard.askProvider(), [DOWN, DOWN, DOWN, UP, "\r"]);
  await record("provider-number", () => profileWizard.askProvider(), ["2", "\r"]);
  await record("provider-prefix", () => profileWizard.askProvider(), ["a z", "\r"]);
  await record("provider-narrow", () => profileWizard.askProvider(), [DOWN, "\r"], { columns: 36 });
  await record("sharing", () => profileWizard.askSharing(), [DOWN, DOWN, "\r"]);
  await record("copy-mcp", () => profileWizard.askCopyMcp(["github", "slack"], ["slack"]), ["\r"]);
  await record(
    "which-to-remove",
    () =>
      profileWizard.askWhichToRemove([
        { name: "work", description: "work@example.com" },
        { name: "side", description: "side@example.com" },
      ]),
    [DOWN, "\r"],
  );
  await record(
    "served-model",
    () =>
      profileWizard.askServedModel([
        { id: "qwen3-coder", contextWindow: 131_072 },
        // eslint-disable-next-line unicorn/no-null -- askServedModel's contract is `contextWindow: number | null` (src/ui/profile-wizard.js)
        { id: "llama-3.3", contextWindow: null },
      ]),
    [DOWN, "\r"],
  );
  await record("equivalent", () => profileWizard.askEquivalent("qwen3-coder"), [DOWN, "\r"]);
  await record(
    "confirm",
    () =>
      wizard.confirmChoice(
        "Claude Code will apply those settings values. What do you want to do?",
        [
          { name: "Quit so I can edit the settings file", value: "quit" },
          { name: "Launch anyway with the settings values in effect", value: "continue" },
        ],
        "quit",
      ),
    [DOWN, "\r"],
  );
  await record(
    "save-location",
    () =>
      wizard.chooseSaveLocation({
        projectPath: "/work/app/.zclaude/env",
        userPath: "/h/.zclaude/settings",
        userExists: true,
      }),
    ["\r"],
  );
  await record(
    "launch-menu",
    () =>
      menu.chooseProfile(
        [
          { id: "auto", label: "Auto", description: "the Anthropic profile the router ranks first" },
          { id: "claude", label: "Claude Code", description: "me@example.com (your default login)" },
          { id: "work", label: "work", description: "work@example.com" },
        ],
        { defaultId: "work" },
      ),
    [UP, "\r"],
  );

  // The model wizard: three pickers over a long list with a custom entry.
  const models = wizard.knownModels();
  await record(
    "model-wizard",
    () => wizard.runModelWizard({ models, current: { primary: "glm-5.3", subagent: "glm-5.2", fast: "" } }),
    [DOWN, DOWN, "\r", "\r", DOWN, DOWN, DOWN, DOWN, DOWN, DOWN, DOWN, DOWN, DOWN, DOWN, "\r", "my-model", "\r", "\r"],
    { tick: 40 },
  );

  // Text and secrets.
  await record("name", () => profileWizard.askProfileName(check, "work"), ["\r"]);
  await record("name-typed", () => profileWizard.askProfileName(check, ""), ["ab", "\r", "c", "\r"]);
  await record("name-tab", () => profileWizard.askProfileName(check, "side"), ["\t", "x", "\r"]);
  await record("name-edit", () => profileWizard.askProfileName(check, ""), [
    "abcd",
    LEFT,
    LEFT,
    DELETE_BACK,
    "X",
    "\r",
  ]);
  // eslint-disable-next-line sonarjs/no-clear-text-protocols, unicorn/prefer-https -- a model server on the LAN answers plain http, which is what the question accepts
  const lan = "http://ml.lan:8003";
  await record("server-url", () => profileWizard.askServerUrl(), ["ml.lan", "\r", CTRL_U, lan, "\r"]);
  await record("api-key", () => wizard.promptApiKey(), [
    "short",
    "\r",
    DELETE_BACK.repeat(5),
    "0123456789abcdef0123.ABCD",
    "\r",
  ]);
  await record("api-key-reveal", () => wizard.promptApiKey(), ["abc", CTRL_T, CTRL_T]);
  await record("cancel", () => profileWizard.askProvider(), [DOWN, CTRL_C]);

  // The profile menu: the rows carry usage and sessions.
  const profiles = [
    { id: "auto", label: "Auto", description: "the Anthropic profile the router ranks first", meta: true },
    { id: "claude", label: "Claude Code", description: "me@example.com (your default login)", builtin: true },
    { id: "work", label: "work", description: "work@example.com · Acme", sharing: "shares config and history" },
    { id: "gramini", label: "gramini", description: "pat.k@example.com" },
    { id: "zai", label: "Claude Code + Z.ai GLM Coding Plan", description: "GLM models through api.z.ai" },
  ];
  const hour = 3_600_000;
  const readings = {
    claude: {
      state: "ok",
      fiveHour: { pct: 12, resetsAt: FIXED_NOW + 2 * hour },
      weekly: { pct: 61, resetsAt: FIXED_NOW + 4 * 24 * hour },
      scoped: [{ name: "Fable", pct: 91 }],
    },
    work: { state: "dead" },
    gramini: { state: "throttled" },
    zai: {
      state: "ok",
      fiveHour: { pct: 42, resetsAt: FIXED_NOW + hour },
      weekly: { pct: 55, resetsAt: FIXED_NOW + 6 * 24 * hour },
      scoped: [],
    },
  };
  const busy = new Map([
    ["claude", { working: 2, idle: 0, unknown: 0, total: 2, newest: 0 }],
    ["gramini", { working: 0, idle: 1, unknown: 0, total: 1, newest: 0 }],
  ]);
  const fakeStore = (options) => usageStore(options, readings);
  const all = Object.keys(readings);
  const modes = ["claude", "auto", "edits", "bypass"];
  const openMenu = (options) => () =>
    profileMenu.chooseProfileWithUsage(profiles, {
      defaultId: options.defaultId,
      store: options.store,
      usageEnabled: options.usageEnabled ?? true,
      busy,
      mode: options.mode,
      cycleMode: options.mode
        ? async () => {
            options.mode = modes[(modes.indexOf(options.mode) + 1) % modes.length];
            return options.mode;
          }
        : undefined,
    });
  await record(
    "menu-launch",
    openMenu({ store: fakeStore({ loading: false, known: all }) }),
    [DOWN, DOWN, "\r"],
    timing.menu,
  );
  await record(
    "menu-wrap",
    openMenu({ store: fakeStore({ loading: false, known: all }) }),
    [UP, UP, "\r"],
    timing.menu,
  );
  await record(
    "menu-default",
    openMenu({ defaultId: "gramini", store: fakeStore({ loading: false, known: all }) }),
    ["\r"],
    timing.menu,
  );
  await record(
    "menu-number",
    openMenu({ store: fakeStore({ loading: false, known: all }) }),
    ["4", "9", "\r"],
    timing.menu,
  );
  await record(
    "menu-sign-in",
    openMenu({ defaultId: "work", store: fakeStore({ loading: false, known: all }) }),
    ["s"],
    timing.menu,
  );
  await record(
    "menu-sign-in-not-offered",
    openMenu({ defaultId: "gramini", store: fakeStore({ loading: false, known: all }) }),
    ["s", "\r"],
    timing.menu,
  );
  await record("menu-add", openMenu({ store: fakeStore({ loading: false, known: all }) }), ["a"], timing.menu);
  await record(
    "menu-refresh",
    openMenu({ store: fakeStore({ loading: false, known: all }) }),
    ["r", "\r"],
    timing.menu,
  );
  await record(
    "menu-mode",
    openMenu({ mode: "claude", store: fakeStore({ loading: false, known: all }) }),
    ["m", "m", "\r"],
    timing.menu,
  );
  await record(
    "menu-missing",
    openMenu({ store: fakeStore({ loading: false, known: ["claude"] }) }),
    ["\r"],
    timing.menu,
  );
  await record(
    "menu-loading",
    openMenu({ store: fakeStore({ loading: true, known: ["claude", "work"] }) }),
    ["\r"],
    timing.loading,
  );
  await record("menu-no-usage", openMenu({ usageEnabled: false }), [DOWN, "\r"], timing.menu);
  await record(
    "menu-narrow",
    openMenu({ store: fakeStore({ loading: false, known: all }) }),
    [DOWN, DOWN, DOWN, DOWN, "\r"],
    {
      ...timing.menu,
      columns: 52,
    },
  );
  await record("menu-cancel", openMenu({ store: fakeStore({ loading: false, known: all }) }), [CTRL_C], timing.menu);

  const file = `${out}prompts.${colourMode}.json`;
  await mkdir(out, { recursive: true });
  await writeFile(file, `${JSON.stringify({ mode: colourMode, profiles, readings, models, cases }, undefined, 2)}\n`);
  process.stdout.write(`${cases.length} ${colourMode} prompt recordings written to ${file}\n`);
}

// ---------------------------------------------------------------------- run

if (mode) {
  await recordPrompts(mode);
} else {
  await mkdir(out, { recursive: true });
  for (const child of ["colour", "plain"]) {
    const environment = {
      ...process.env,
      NO_COLOR: child === "plain" ? "1" : undefined,
      FORCE_COLOR: child === "colour" ? "1" : undefined,
    };
    execFileSync(process.execPath, [here, `--mode=${child}`], { env: environment, stdio: "inherit" });
  }
  await writeBanner();
  console.log("ui goldens written to", out);
}
