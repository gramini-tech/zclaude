// `zclaude api <verb>`: the one interface the editor extension speaks. The
// human commands can be renamed when the help is rewritten; an extension
// already loaded in an editor cannot be, so these tests pin both sides of it:
// each verb reaches the right handler, and every argv the extension sends is
// one the CLI's api accepts.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import { parseArgs } from "../src/cli.js";
import { API_VERBS, cmdApiGroup } from "../src/command-groups.js";
import { EXIT } from "../src/errors.js";
import { ALL_HELP, helpText } from "../src/help.js";
import { validateProfileName } from "../src/profiles/paths.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const EXTENSION = readFileSync(join(HERE, "..", "extension", "src", "extension.js"), "utf8");

/** Stub handlers for every top-level command an api verb can stand for; each records what it got. */
function stubs() {
  const calls = [];
  const handler = (name) => (context) => {
    calls.push({ name, command: context.command, options: context.options });
    return name;
  };
  const handlers = Object.fromEntries(
    ["account", "sessions", "use", "pin", "router", "setup", "sync", "off", "on", "mode"].map((n) => [n, handler(n)]),
  );
  return { calls, handlers };
}

const context = (args, options = {}) => ({ options: { args, ...options }, env: {} });

/** What one verb did: the handler it reached and the arguments and options that handler saw. */
function dispatch(args, options) {
  const { calls, handlers } = stubs();
  const value = cmdApiGroup(context(args, options), handlers);
  assert.equal(calls.length, 1, "exactly one handler runs");
  return { ...calls[0], value };
}

function usageFailure(args) {
  try {
    cmdApiGroup(context(args), stubs().handlers);
  } catch (error) {
    return error;
  }
  assert.fail(`expected \`api ${args.join(" ")}\` to fail`);
  return null;
}

describe("zclaude api: each verb is one human command", () => {
  const cases = [
    { argv: ["accounts"], name: "account", args: ["list"], extra: {} },
    { argv: ["best"], name: "account", args: ["best"], extra: {} },
    { argv: ["sessions"], name: "sessions", args: [], extra: {} },
    { argv: ["state"], name: "use", args: [], extra: {} },
    { argv: ["router"], name: "router", args: ["status"], extra: {} },
    { argv: ["use", "work"], name: "use", args: ["work"], extra: {} },
    { argv: ["pin", "work"], name: "pin", args: ["work"], extra: {} },
    { argv: ["unpin"], name: "pin", args: [], extra: { clear: true } },
    { argv: ["shims"], name: "setup", args: ["shims"], extra: {} },
    { argv: ["router-on"], name: "router", args: ["on"], extra: { yes: true } },
    { argv: ["router-off"], name: "router", args: ["off"], extra: {} },
    { argv: ["sync"], name: "sync", args: ["status"], extra: {} },
    { argv: ["sync-now"], name: "sync", args: ["now"], extra: {} },
    { argv: ["sync-off"], name: "sync", args: ["off"], extra: {} },
    { argv: ["sync-approve", "air"], name: "sync", args: ["approve", "air"], extra: { yes: true } },
    { argv: ["sync-deny", "air"], name: "sync", args: ["deny", "air"], extra: {} },
    { argv: ["remove", "work"], name: "account", args: ["remove", "work"], extra: { yes: true } },
    { argv: ["sync-on"], name: "sync", args: ["on"], extra: { editor: true } },
    { argv: ["sync-login", "mini"], name: "sync", args: ["login", "mini"], extra: { editor: true } },
    { argv: ["off"], name: "off", args: [], extra: {} },
    { argv: ["on"], name: "on", args: [], extra: {} },
    { argv: ["mode"], name: "mode", args: [], extra: {} },
    { argv: ["mode-set", "next"], name: "mode", args: ["next"], extra: {} },
  ];

  for (const { argv, name, args, extra } of cases) {
    it(`api ${argv.join(" ")} runs \`${name}\` with ${JSON.stringify(args)} and --json`, () => {
      const got = dispatch(argv);
      assert.equal(got.name, name);
      assert.equal(got.command, name, "the context names the command the handler stands for");
      assert.deepEqual(got.options.args, args);
      assert.equal(got.options.json, true);
      for (const [key, value] of Object.entries(extra)) assert.equal(got.options[key], value, key);
      assert.equal(got.value, name, "the handler's own result is returned");
    });
  }

  it("covers every verb in API_VERBS and no other", () => {
    assert.deepEqual(
      cases.map((one) => one.argv[0]).toSorted((a, b) => a.localeCompare(b)),
      Object.keys(API_VERBS).toSorted((a, b) => a.localeCompare(b)),
    );
  });

  it("only router-on, remove and sync-approve add --yes, and only unpin adds --clear", () => {
    // The verbs whose question the person already answered in the editor.
    const answered = new Set(["router-on", "remove", "sync-approve"]);
    for (const [verb, spec] of Object.entries(API_VERBS)) {
      const argv = spec.takes ? [verb, "work"] : [verb];
      const { options } = dispatch(argv);
      assert.equal(options.yes === true, answered.has(verb), `${verb}: yes`);
      assert.equal(options.clear === true, verb === "unpin", `${verb}: clear`);
    }
  });

  it("forces --json even when the caller did not ask", () => {
    for (const verb of ["accounts", "state", "router"])
      assert.equal(dispatch([verb], { json: false }).options.json, true);
  });

  it("passes --balanced through to router on, with --yes", () => {
    const { options } = dispatch(["router-on"], { balanced: true });
    assert.equal(options.balanced, true);
    assert.equal(options.yes, true);
    assert.deepEqual(options.args, ["on"]);
  });

  it("passes the caller's other options (--usage, --force, --dir) through untouched", () => {
    const accounts = dispatch(["accounts"], { usage: true, force: true });
    assert.equal(accounts.options.usage, true);
    assert.equal(accounts.options.force, true);
    assert.equal(dispatch(["pin", "work"], { dir: "/folder" }).options.dir, "/folder");
    assert.equal(dispatch(["unpin"], { dir: "/folder" }).options.dir, "/folder");
  });
});

describe("zclaude api: wrong calls are usage errors that list the verbs", () => {
  const listed = Object.keys(API_VERBS).join(", ");

  for (const args of [[], ["nope"], ["list"], ["account"], ["router", "status"].slice(1)]) {
    it(`api ${args.join(" ") || "(no verb)"} is not a verb`, () => {
      const error = usageFailure(args);
      assert.equal(error.exitCode, EXIT.USAGE);
      assert.match(error.message, /is not a verb/u);
      assert.ok(error.hint.includes(listed), `the hint lists the verbs: ${error.hint}`);
    });
  }

  it("a verb that takes an account refuses none, and one that takes none refuses one", () => {
    for (const [verb, spec] of Object.entries(API_VERBS)) {
      const takes = spec.takes ?? 0;
      for (const count of [takes + 1, ...(takes > 0 ? [takes - 1] : [])]) {
        const args = [verb, ...Array.from({ length: count }, (_, i) => `a${i}`)];
        const error = usageFailure(args);
        assert.equal(error.exitCode, EXIT.USAGE, args.join(" "));
        assert.match(error.message, new RegExp(`takes ${takes} argument`, "u"), args.join(" "));
      }
    }
  });

  it("a refused call runs no handler", () => {
    const { calls, handlers } = stubs();
    assert.throws(() => cmdApiGroup(context(["use"]), handlers));
    assert.throws(() => cmdApiGroup(context(["bogus"]), handlers));
    assert.deepEqual(calls, []);
  });
});

describe("zclaude api: it is the extension's, not a person's", () => {
  it("is a reserved name, so no profile can be called api", () => {
    assert.throws(() => validateProfileName("api"), /"api" is reserved/u);
  });

  it("is absent from `zclaude help` and from every help topic", () => {
    for (const text of [helpText(), ALL_HELP]) {
      assert.doesNotMatch(text, /zclaude api\b/u);
      assert.doesNotMatch(text, /(?<![-\w])api(?![-\w])/u, "no bare api word (the --api-key flag is another thing)");
    }
  });

  it("is a command the parser routes, with its words as arguments and flags as options", () => {
    const parsed = parseArgs(["api", "pin", "work", "--dir", "/folder", "--json"]);
    assert.equal(parsed.command, "api");
    assert.deepEqual(parsed.options.args, ["pin", "work"]);
    assert.equal(parsed.options.dir, "/folder");
  });
});

/** Everything between the bracket at `open` and its match, and the index after it. */
function balanced(text, open) {
  let depth = 0;
  let quote = null;
  for (let i = open; i < text.length; i++) {
    const c = text[i];
    if (quote) {
      if (c === "\\") i++;
      else if (c === quote) quote = null;
    } else if (`"'\``.includes(c)) quote = c;
    else if ("([{".includes(c)) depth++;
    else if (")]}".includes(c) && --depth === 0) return { inner: text.slice(open + 1, i), end: i + 1 };
  }
  throw new Error("unbalanced bracket in extension.js");
}

/** Split on commas that are not inside brackets or strings. */
function topLevel(inner) {
  const parts = [];
  let depth = 0;
  let quote = null;
  let start = 0;
  for (let i = 0; i < inner.length; i++) {
    const c = inner[i];
    if (quote) {
      if (c === "\\") i++;
      else if (c === quote) quote = null;
    } else if (`"'\``.includes(c)) quote = c;
    else if ("([{".includes(c)) depth++;
    else if (")]}".includes(c)) depth--;
    else if (c === "," && depth === 0) {
      parts.push(inner.slice(start, i).trim());
      start = i + 1;
    }
  }
  parts.push(inner.slice(start).trim());
  return parts.filter(Boolean);
}

/**
 * The argv arrays the extension sends: the array literal given to runJson(binary, ...),
 * run(binary, ...) or change(...), or the const it names when it passes a variable.
 */
function extensionArgvs(source) {
  const found = [];
  const call = /\b(?:(?:runJson|run|converse)\(binary,\s*(?=\[)|(?<!function )change\()\s*(\[|[A-Za-z_]\w*)/gu;
  for (const match of source.matchAll(call)) {
    const first = match[1];
    let open = match.index + match[0].length - 1;
    let label = source.slice(match.index, open + 1);
    if (first !== "[") {
      const declared = new RegExp(`const ${first} = \\[`, "u").exec(source);
      assert.ok(declared, `${first} passed to ${match[0]} is declared as a const array`);
      open = declared.index + declared[0].length - 1;
      label += ` (const ${first})`;
    }
    found.push({ label, elements: topLevel(balanced(source, open).inner) });
  }
  return found;
}

describe("the extension sends only argv the CLI's api accepts", () => {
  const sent = extensionArgvs(EXTENSION);

  it("finds every call the extension makes (a floor, so the scan itself cannot rot)", () => {
    assert.ok(sent.length >= 14, `found ${sent.length} calls`);
    for (const verb of Object.keys(API_VERBS)) {
      assert.ok(
        sent.some(({ elements }) => elements[1] === `"${verb}"`),
        `the extension uses the api verb ${verb}`,
      );
    }
  });

  // That each argv the extension sends at run time is `api <verb>` is checked
  // where one is actually sent (extension-activate.test.js); here every call
  // written into the source is held to the same two words.
  it("every call is `api` and a verb the CLI has", () => {
    for (const { label, elements } of sent) {
      assert.equal(elements[0], '"api"', `${label} starts with "api"`);
      const verb = /^"([a-z-]+)"$/u.exec(elements[1] ?? "")?.[1];
      assert.ok(Object.hasOwn(API_VERBS, verb), `${label} names a verb: ${elements[1]}`);
    }
  });

  it("finds no other way the extension spawns zclaude", () => {
    // Every runJson/run call passes an array literal, except change's own
    // forwarding of the array its callers built.
    const spawns = [...EXTENSION.matchAll(/\b(?:runJson|run|converse)\(binary,\s*(\[|args\))/gu)];
    const literal = spawns.filter((m) => m[1] === "[").length;
    const forwarded = spawns.length - literal;
    assert.equal(forwarded, 1, "only change() forwards a variable");
    assert.equal(
      sent.filter((one) => !one.label.startsWith("change(")).length,
      literal,
      "every literal spawn was scanned",
    );
    assert.equal(
      [...EXTENSION.matchAll(/\b(?:execFile|spawn|exec)(?:Sync)?\(/gu)].length,
      0,
      "the extension never spawns a process itself; extension/src/cli.js does",
    );
  });

  it("the commands run in a terminal for the person stay human commands, never api", () => {
    for (const args of ['["account", "login", name]', '["account", "add"]', '["self", "update"]']) {
      assert.ok(EXTENSION.includes(args), `${args} is still what the person's terminal runs`);
    }
  });

  it("runs a terminal's command as its process, never typed into a shell", () => {
    assert.equal(EXTENSION.includes("sendText("), false, "typing into a fresh shell can be swallowed by its start-up");
    assert.match(EXTENSION, /createTerminal\(\{ name: title, shellPath: binary, shellArgs: args/u);
  });
});
