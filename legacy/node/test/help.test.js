// What `zclaude help` says: one overview by journey, a page per journey, and the
// promise that nothing in the help names a command or flag the parser does not
// accept, or leaves a flag the parser does accept unexplained.

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { describe, it } from "node:test";

import { cmdAccountGroup, cmdSelfGroup, cmdSetupGroup } from "../src/command-groups.js";
import { parseArgs } from "../src/cli.js";
import { ALL_HELP, helpText } from "../src/help.js";
import { OWN_COMMANDS } from "../src/profiles/paths.js";

const JOURNEYS = Object.freeze({
  switch: "Switch accounts for every session",
  account: "Manage accounts",
  usage: "See usage and what is running",
  router: "Route requests across accounts and models",
  sync: "Sync your profiles to your other machines",
  setup: "Connect zclaude to this machine",
  self: "zclaude itself",
});
const TOPICS = ["start", ...Object.keys(JOURNEYS)];

/** The subcommands each group's own usage error lists, so the help is held to the parser and not to a copy. */
async function listed(run) {
  try {
    await run();
  } catch (error) {
    return error.hint.match(/One of: (.+)\./u)[1].split(", ");
  }
  return assert.fail("expected a usage error");
}
const env = { HOME: "/nonexistent", ZCLAUDE_HOME: "/nonexistent/.zclaude", PATH: "" };
const GROUP_WORDS = {
  account: await listed(() => cmdAccountGroup({ options: { args: [] }, env }, {})),
  setup: await listed(() => cmdSetupGroup({ options: { args: ["frobnicate"] }, env })),
  self: await listed(() => cmdSelfGroup({ options: { args: [] }, env }, {})),
};

/**
 * Verbs that work and are offered to nobody: what a service or a script runs.
 * `account best` is `api best`'s command, for the editor; the rest are run by
 * the services. Each is kept out of the help, and the tests below leave it out
 * of the words a help page has to show.
 */
const HIDDEN = Object.freeze({ account: ["best"], router: ["serve"], self: ["renew"], sync: ["watch", "keys"] });
const shown = (group) => GROUP_WORDS[group].filter((word) => !(HIDDEN[group] ?? []).includes(word));

/** The flag names of `VALUE_FLAGS` and `BOOL_FLAGS` in cli.js; neither is exported. */
async function parserFlags() {
  const source = await readFile(fileURLToPath(new URL("../src/cli.js", import.meta.url)), "utf8");
  const flags = [];
  for (const table of ["VALUE_FLAGS", "BOOL_FLAGS"]) {
    const body = source.match(new RegExp(`const ${table} = Object\\.freeze\\(\\{([^}]*)\\}\\)`, "u"));
    assert.ok(body, `${table} was found in cli.js`);
    flags.push(...Array.from(body[1].matchAll(/"(-[-\w]+)":/gu), (match) => match[1]));
  }
  return flags;
}

describe("the help overview", () => {
  const overview = helpText(undefined);

  it("opens with the version and names every journey with the page that explains it", () => {
    assert.match(overview, /^zclaude \d+\.\d+\.\d+/u);
    for (const [topic, title] of Object.entries(JOURNEYS)) {
      assert.ok(overview.includes(title), `the overview has the journey "${title}"`);
      assert.match(overview, new RegExp(`zclaude help ${topic}\\b`, "u"), `and points at \`help ${topic}\``);
    }
  });

  it("shows how to start Claude Code and says that other words go to claude", () => {
    assert.match(overview, /^Start Claude Code\b/mu);
    assert.match(overview, /zclaude <account> \[args\]/u);
    assert.match(overview, /goes to claude unchanged/u);
  });

  it("the account page says how a model server is added and that it is never a session's account", () => {
    const page = helpText("account");
    assert.match(page, /--provider vllm --url <base> \[--model id\] \[--class c\]/u);
    for (const word of ["vLLM", "haiku, sonnet, opus or fable", "never a session's account", "no usage limits"])
      assert.ok(page.includes(word), `the account page says "${word}"`);
  });

  it("lists every account subcommand and every setup part in its lines", () => {
    for (const word of shown("account")) assert.match(overview, new RegExp(`\\b${word}\\b`, "u"), word);
    for (const word of GROUP_WORDS.setup) assert.match(overview, new RegExp(`\\b${word}\\b`, "u"), word);
  });
});

describe("the help pages", () => {
  it("each topic has a page of its own that is not the overview", () => {
    const overview = helpText(undefined);
    const pages = new Set();
    for (const topic of TOPICS) {
      const page = helpText(topic);
      assert.notEqual(page, overview, `${topic} has its own page`);
      assert.match(page, /^\S.*\n\n {2}zclaude /u, `${topic} opens with a title and then commands`);
      pages.add(page);
    }
    assert.equal(pages.size, TOPICS.length, "no two topics share a page");
  });

  it("each journey page starts with the title the overview gave it", () => {
    for (const [topic, title] of Object.entries(JOURNEYS)) assert.ok(helpText(topic).startsWith(`${title}\n`), topic);
    assert.ok(helpText("start").startsWith("Start Claude Code\n"));
  });

  it("each page documents the commands of its journey", () => {
    const expect = {
      start: [/zclaude auto/u, /zclaude claude/u, /--account <name>/u, /--model <id>/u],
      switch: [/zclaude use <account>/u, /zclaude use auto/u, /zclaude pin <account>/u, /pin --clear/u],
      account: shown("account").map((word) => new RegExp(`zclaude account ${word}\\b`, "u")),
      usage: [/zclaude usage/u, /zclaude sessions/u],
      router: [
        /router on/u,
        /router off/u,
        /router status/u,
        /--balanced/u,
        /router log/u,
        /router config \[--init\]/u,
      ],
      sync: [/zclaude sync on/u, /zclaude sync approve/u, /zclaude sync status/u, /zclaude sync off/u],
      setup: [...GROUP_WORDS.setup.map((word) => new RegExp(`zclaude setup ${word}\\b`, "u")), /--remove/u],
      self: [/self info/u, /self log/u, /self update/u, /self uninstall/u, /self install/u],
    };
    for (const [topic, patterns] of Object.entries(expect)) {
      for (const pattern of patterns) assert.match(helpText(topic), pattern, `${topic}: ${pattern}`);
    }
  });

  it("a command word opens the page of its journey", () => {
    assert.equal(helpText("use"), helpText("switch"));
    assert.equal(helpText("pin"), helpText("switch"));
    assert.equal(helpText("sessions"), helpText("usage"));
    assert.equal(helpText("launch"), helpText("start"));
    for (const word of ["account", "usage", "router", "setup", "self"]) {
      assert.notEqual(helpText(word), helpText(undefined), `${word} has a page`);
    }
  });

  it("an unknown topic, and a word that only exists on Object, gives the overview", () => {
    for (const topic of ["frobnicate", "profile", "", "constructor", "__proto__", "toString"]) {
      assert.equal(helpText(topic), helpText(undefined), JSON.stringify(topic));
    }
  });

  it("`zclaude <command> --help` and `zclaude help <topic>` both reach a page", () => {
    assert.deepEqual(parseArgs(["use", "--help"]), { command: "help", options: { args: ["use"] }, passthrough: [] });
    assert.deepEqual(parseArgs(["help", "router"]).options.args, ["router"]);
    assert.deepEqual(parseArgs(["--help"]).options.args, []);
  });
});

describe("the help against the parser", () => {
  it("explains every flag the parser accepts", async () => {
    const flags = await parserFlags();
    for (const flag of flags) {
      assert.ok(ALL_HELP.includes(flag), `${flag} is accepted by the parser and explained by no help page`);
    }
  });

  it("finds the parser's flags at all", async () => {
    const flags = await parserFlags();
    for (const flag of ["--account", "--model", "-n", "--json", "--remove", "--balanced", "--yes"]) {
      assert.ok(flags.includes(flag), flag);
    }
    assert.ok(flags.length >= 30);
  });

  it("names only commands and subcommands the parser accepts", () => {
    const own = new Set([...OWN_COMMANDS, "auto", "claude", "work", "mcp"]);
    // A command is a line that starts with it or a `backticked` one; "zclaude itself" is the self journey's title.
    const words = [];
    for (const line of ALL_HELP.split("\n")) {
      const quoted = line.split("`").filter((_, index) => index % 2 === 1);
      for (const candidate of [line.trim(), ...quoted]) {
        const [head, first, second] = candidate.split(" ", 3);
        if (first && first !== "itself" && head === "zclaude" && /^[a-z]\w*$/u.test(first))
          words.push([candidate, first, second]);
      }
    }
    assert.ok(words.length > 40);
    for (const [phrase, first, second] of words) {
      if (first === "help") continue;
      assert.ok(own.has(first), `"${phrase}" starts with a word zclaude does not have`);
      if (!second || second.startsWith("<") || !Object.hasOwn(GROUP_WORDS, first)) continue;
      for (const word of second.replaceAll(/[[\]]/gu, "").split("|")) {
        assert.ok(GROUP_WORDS[first].includes(word), `"${phrase}": ${word} is not a ${first} subcommand`);
        assert.ok(!(HIDDEN[first] ?? []).includes(word), `"${phrase}": ${word} is deliberately unlisted`);
      }
    }
  });

  it("never mentions the old command line", () => {
    const gone = [
      /self-(update|uninstall|install)/u,
      /zclaude profile\b/u,
      /zclaude pick\b/u,
      /zclaude vscode\b/u,
      /zclaude renew\b/u,
      /zclaude models\b/u,
      /zclaude status\b/u,
      /zclaude log\b/u,
      /zclaude (add|list|remove|rename)\b/u,
      /zclaude list --usage/u,
      /use --(un)?install/u,
      /--profile\b/u,
      /\bdoctor\b/u,
      /--install\b/u,
      /--uninstall\b/u,
    ];
    for (const pattern of gone) assert.doesNotMatch(ALL_HELP, pattern, `${pattern} is in the help`);
    for (const topic of TOPICS) for (const pattern of gone) assert.doesNotMatch(helpText(topic), pattern, topic);
  });

  it("keeps the verbs nobody is meant to type out of the help", () => {
    const patterns = [
      /account best/u,
      /router serve/u,
      /router stop/u,
      /router routes/u,
      /sync watch/u,
      /self renew/u,
      /--customize/u,
    ];
    for (const pattern of patterns) assert.doesNotMatch(ALL_HELP, pattern, `${pattern} is in the help`);
  });
});
