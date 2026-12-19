import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { HELP, main, parseArgs, usageRecords } from "../src/cli.js";
import { cmdAccountGroup, cmdSelfGroup, cmdSetupGroup } from "../src/command-groups.js";
import { helpText } from "../src/help.js";
import { defaultLoginRecord } from "../src/usage/index.js";
import { captureOutput } from "./helpers.js";

describe("parseArgs", () => {
  const cases = [
    [[], { command: "launch", options: {}, passthrough: [] }],
    [["--account", "zai", "-p", "hi"], { command: "launch", options: { profile: "zai" }, passthrough: ["-p", "hi"] }],
    [
      ["--account=claude", "--no-banner"],
      { command: "launch", options: { profile: "claude", noBanner: true }, passthrough: [] },
    ],
    [["--", "--help"], { command: "launch", options: {}, passthrough: ["--help"] }],
    [
      ["--model", "glm-5.3", "--", "-p", "x"],
      { command: "launch", options: { model: "glm-5.3" }, passthrough: ["-p", "x"] },
    ],
    [["auth", "status"], { command: "launch", options: {}, passthrough: ["auth", "status"] }],
    [
      ["mcp", "list", "--profile", "zai"],
      { command: "launch", options: {}, passthrough: ["mcp", "list", "--profile", "zai"] },
    ],
    [["-p", "hi", "--verbose"], { command: "launch", options: {}, passthrough: ["-p", "hi", "--verbose"] }],
    [
      ["account", "add", "glm", "--provider", "zai", "--api-key", "--no-login"],
      {
        command: "account",
        options: { args: ["add", "glm"], provider: "zai", apiKey: true, noLogin: true },
        passthrough: [],
      },
    ],
    [
      ["account", "rename", "work", "acme"],
      { command: "account", options: { args: ["rename", "work", "acme"] }, passthrough: [] },
    ],
    [
      ["account", "best", "--class", "fable"],
      { command: "account", options: { args: ["best"], class: "fable" }, passthrough: [] },
    ],
    [
      [
        "account",
        "add",
        "ml",
        "--provider",
        "vllm",
        "--url",
        "https://ml.lan:8443/",
        "--model",
        "qwen",
        "--class",
        "opus",
      ],
      {
        command: "account",
        options: { args: ["add", "ml"], provider: "vllm", url: "https://ml.lan:8443/", model: "qwen", class: "opus" },
        passthrough: [],
      },
    ],
    [["use"], { command: "use", options: {}, passthrough: [] }],
    [["use", "work", "--json"], { command: "use", options: { args: ["work"], json: true }, passthrough: [] }],
    [["setup", "shims"], { command: "setup", options: { args: ["shims"] }, passthrough: [] }],
    [["setup", "shims", "--remove"], { command: "setup", options: { args: ["shims"], remove: true }, passthrough: [] }],
    [
      ["setup", "editor", "--remove"],
      { command: "setup", options: { args: ["editor"], remove: true }, passthrough: [] },
    ],
    [["setup", "renewal"], { command: "setup", options: { args: ["renewal"] }, passthrough: [] }],
    [["setup"], { command: "setup", options: {}, passthrough: [] }],
    [
      ["pin", "claude", "--dir", "/x/y"],
      { command: "pin", options: { args: ["claude"], dir: "/x/y" }, passthrough: [] },
    ],
    [["pin", "--clear"], { command: "pin", options: { clear: true }, passthrough: [] }],
    // exec is what the shims run: everything after -- is claude's.
    [["exec", "--", "-p", "hi"], { command: "exec", options: {}, passthrough: ["-p", "hi"] }],
    [
      ["exec", "--wrapper", "--", "/b/claude", "--x"],
      { command: "exec", options: { wrapper: true }, passthrough: ["/b/claude", "--x"] },
    ],
    [["self", "info", "--json"], { command: "self", options: { args: ["info"], json: true }, passthrough: [] }],
    [["self", "renew"], { command: "self", options: { args: ["renew"] }, passthrough: [] }],
    [["self", "update"], { command: "self", options: { args: ["update"] }, passthrough: [] }],
    [["usage", "--json"], { command: "usage", options: { json: true }, passthrough: [] }],
    [["help", "router"], { command: "help", options: { args: ["router"] }, passthrough: [] }],
    [["account", "--help"], { command: "help", options: { args: ["account"] }, passthrough: [] }],
    [["router", "--help"], { command: "help", options: { args: ["router"] }, passthrough: [] }],
    // Removed commands are claude's words now, which is to say a launch.
    [["logout"], { command: "launch", options: {}, passthrough: ["logout"] }],
    // The words of the old layout are claude's now, which is to say a launch.
    ...["models", "status", "profile", "pick", "list", "renew", "vscode", "self-update"].map((word) => [
      [word],
      { command: "launch", options: {}, passthrough: [word] },
    ]),
    [["--help"], { command: "help", options: { args: [] }, passthrough: [] }],
    [["-V"], { command: "version", options: {}, passthrough: [] }],
    [
      ["--customize", "--console"],
      { command: "launch", options: { reconfigure: true, console: true }, passthrough: [] },
    ],
    [
      ["--verbose", "--subagent-model=glm-5", "--fast-model", "f"],
      { command: "launch", options: { verbose: true, subagentModel: "glm-5", fastModel: "f" }, passthrough: [] },
    ],
    [
      ["account", "add", "work", "--provider", "anthropic", "--share=none"],
      {
        command: "account",
        options: { args: ["add", "work"], provider: "anthropic", share: "none" },
        passthrough: [],
      },
    ],
    [["account", "list", "--json"], { command: "account", options: { args: ["list"], json: true }, passthrough: [] }],
    [
      ["account", "remove", "work", "--yes"],
      { command: "account", options: { args: ["remove", "work"], yes: true }, passthrough: [] },
    ],
    [
      ["router", "on", "--balanced", "--yes"],
      { command: "router", options: { args: ["on"], balanced: true, yes: true }, passthrough: [] },
    ],
    [["router", "on"], { command: "router", options: { args: ["on"] }, passthrough: [] }],
    [["router", "off"], { command: "router", options: { args: ["off"] }, passthrough: [] }],
    [
      ["router", "endpoint", "add", "ml", "--url", "https://ml.gramini.lan:8003", "--model=qwen3"],
      {
        command: "router",
        options: { args: ["endpoint", "add", "ml"], url: "https://ml.gramini.lan:8003", model: "qwen3" },
        passthrough: [],
      },
    ],
    [
      ["router", "log", "--summary", "--json", "-n", "5"],
      { command: "router", options: { args: ["log"], summary: true, json: true, number: "5" }, passthrough: [] },
    ],
    // `zclaude trial` is gone: it is claude's word now, which is to say a launch.
    [["trial"], { command: "launch", options: {}, passthrough: ["trial"] }],
  ];
  for (const [argv, expected] of cases) {
    it(`parses ${JSON.stringify(argv)}`, () => {
      assert.deepEqual(parseArgs(argv), expected);
    });
  }
  it("rejects a value flag without a value", () => {
    assert.throws(() => parseArgs(["--account"]), /needs a value/u);
    assert.throws(() => parseArgs(["--model", "--verbose"]), /needs a value/u);
  });
  it("rejects unknown arguments after a subcommand", () => {
    assert.throws(() => parseArgs(["usage", "--bogus"]), /Unknown argument/u);
    assert.throws(() => parseArgs(["usage", "extra"]), /Unknown argument/u);
    assert.throws(() => parseArgs(["account", "--bogus"]), /Unknown argument/u);
  });
  it("collects positionals only for command groups", () => {
    assert.deepEqual(parseArgs(["account", "show", "work"]).options.args, ["show", "work"]);
    assert.equal(parseArgs(["usage", "--json"]).options.args, undefined);
  });
  it("help documents the switching commands and their flags", () => {
    for (const text of ["zclaude use", "setup shims", "zclaude pin", "--clear", "[--dir d]"]) {
      assert.ok(HELP.includes(text), `${text} is in --help`);
    }
  });
  it("help documents the router's switch, its consent flags and its log, and points a model server at account add", () => {
    for (const text of ["router on", "--balanced", "router off", "router log", "--summary", "--url"]) {
      assert.ok(HELP.includes(text), `${text} is in --help`);
    }
    assert.doesNotMatch(HELP, /router endpoint/u, "a model server is added with `account add --provider vllm`");
    assert.match(HELP, /account add \[name\][\s\S]*--provider vllm --url <base>/u);
    assert.equal(/zclaude trial/u.test(HELP), false, "trial no longer exists");
  });
  it("router flags belong to the router: --url needs a value, and --balanced takes none", () => {
    assert.throws(() => parseArgs(["router", "endpoint", "add", "ml", "--url"]), /needs a value/u);
    assert.deepEqual(parseArgs(["router", "on", "--balanced"]).options.balanced, true);
  });
  it("help mentions the passthrough separator", () => {
    assert.match(HELP, /zclaude -- --help/u);
  });
});

describe("usageRecords", () => {
  const env = { HOME: "/home/tester" };

  it("gives the default login the record that reads ~/.claude.json, so its numbers follow its account", () => {
    const [record] = usageRecords([{ id: "claude" }], env);
    assert.deepEqual(record, defaultLoginRecord(env));
    assert.equal(record.configPath, "/home/tester/.claude.json");
  });

  it("gives a profile its own directory, and leaves out a menu row with no account of its own", () => {
    const records = usageRecords(
      [
        { id: "claude" },
        { id: "work", configDir: "/p/work" },
        { id: "glm", provider: "zai", configDir: "/p/glm" },
        { id: "auto" },
      ],
      env,
    );
    assert.deepEqual(
      records.map((one) => [one.name, one.provider]),
      [
        ["claude", "anthropic"],
        ["work", "anthropic"],
        ["glm", "zai"],
      ],
    );
    assert.equal(records[1].dir, "/p/work");
    assert.equal(records[1].configPath, undefined, "a profile's identity is the file inside its directory");
  });
});

/** Run `main` and collect what it printed on stdout. */
async function printed(argv) {
  const { out, value } = await captureOutput(() =>
    main(argv, { env: { ...process.env, ZCLAUDE_NO_LOG: "1", NO_COLOR: "1" } }),
  );
  return { code: value, out };
}

describe("help pages", () => {
  const topics = ["start", "switch", "account", "usage", "router", "setup", "self"];

  it("`help` is the overview, and it names every journey's page", async () => {
    const { code, out } = await printed(["help"]);
    assert.equal(code, 0);
    assert.equal(out, helpText());
    for (const topic of topics.slice(1)) assert.match(out, new RegExp(`zclaude help ${topic}`, "u"));
  });

  it("`help <topic>` prints that topic's page and not another", async () => {
    const pages = new Set();
    for (const topic of topics) {
      const { out } = await printed(["help", topic]);
      assert.equal(out, helpText(topic));
      assert.notEqual(out, helpText(), `${topic} has a page of its own`);
      pages.add(out);
    }
    assert.equal(pages.size, topics.length, "every topic is a different page");
  });

  it("`<group> --help` is the same page as `help <group>`", async () => {
    for (const group of ["account", "setup", "self", "router", "usage"]) {
      assert.equal((await printed([group, "--help"])).out, (await printed(["help", group])).out);
    }
    assert.equal((await printed(["use", "--help"])).out, helpText("switch"), "use and pin are on the switch page");
    assert.equal((await printed(["sessions", "--help"])).out, helpText("usage"));
  });

  it("the router page explains on, off, endpoint and log", async () => {
    const { out } = await printed(["help", "router"]);
    for (const word of ["router on", "--balanced", "router off", "router log", "--summary"]) {
      assert.ok(out.includes(word), `${word} is on the router page`);
    }
  });

  it("an unknown topic falls back to the overview rather than an empty page", async () => {
    assert.equal((await printed(["help", "nonsense"])).out, helpText());
  });
});

describe("the command groups", () => {
  const env = { ...process.env, NO_COLOR: "1" };
  const context = (args, extra = {}) => ({ options: { args, ...extra }, env });
  const listed = (work, group, words) => {
    assert.throws(work, (error) => {
      assert.equal(error.message, `\`zclaude ${group} nonsense\` is not a command.`);
      for (const word of words) assert.ok(error.hint.includes(word), `${word} is listed in: ${error.hint}`);
      return true;
    });
  };

  it("`account` with nothing, or a subcommand it does not have, is a usage error listing the valid ones", () => {
    const deps = { zaiLogin: async () => 0, interactive: false, best: async () => 0 };
    const words = [
      "add",
      "list",
      "show",
      "login",
      "logout",
      "rename",
      "remove",
      "rebind",
      "check",
      "shell",
      "env",
      "best",
    ];
    listed(() => cmdAccountGroup(context(["nonsense"]), deps), "account", words);
    assert.throws(() => cmdAccountGroup(context([]), deps), /needs a subcommand/u);
  });

  it("`account best` goes to the picker with the rest of its arguments, not to the profile handlers", async () => {
    let seen = null;
    const code = await cmdAccountGroup(context(["best"], { class: "fable" }), {
      zaiLogin: async () => 1,
      interactive: false,
      best: async (given) => {
        seen = given.options;
        return 7;
      },
    });
    assert.equal(code, 7);
    assert.equal(seen.class, "fable");
    assert.deepEqual(seen.args, []);
  });

  it("`setup` names its parts when given one it does not have, and takes one part at a time", async () => {
    assert.throws(
      () => cmdSetupGroup(context(["nonsense"])),
      (error) => /not a part/u.test(error.message) && /shims, editor, renewal/u.test(error.hint),
    );
    assert.throws(() => cmdSetupGroup(context(["shims", "editor"])), /one part at a time/u);
  });

  it("`self` reaches the handler named, hands it the rest, and lists the valid ones otherwise", async () => {
    const calls = [];
    const handlers = Object.fromEntries(
      ["info", "log", "update", "uninstall", "install"].map((name) => [
        name,
        async (given) => {
          calls.push([name, given.options.args]);
          return 0;
        },
      ]),
    );
    for (const name of Object.keys(handlers)) await cmdSelfGroup(context([name, "x"]), handlers);
    assert.deepEqual(
      calls,
      Object.keys(handlers).map((name) => [name, ["x"]]),
    );
    listed(() => cmdSelfGroup(context(["nonsense"]), handlers), "self", [
      "info",
      "log",
      "update",
      "uninstall",
      "install",
    ]);
    assert.throws(() => cmdSelfGroup(context([]), handlers), /needs a subcommand/u);
    assert.equal(calls.length, 5, "an unknown word called no handler");
  });

  it("`self renew` is the renewal job's entry and is not one of the listed subcommands", async () => {
    const handlers = {};
    let hint = "";
    try {
      cmdSelfGroup(context(["nonsense"]), handlers);
    } catch (error) {
      ({ hint } = error);
    }
    assert.ok(!hint.includes("renew"));
  });
});
