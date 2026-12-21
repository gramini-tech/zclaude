// Guardrails for the pieces that must not drift silently: the Z.ai protocol
// constants, the environment handed to claude, the exit-code table, and the
// documentation of every flag and variable.

import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import { crc32 } from "node:zlib";
import { join, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, it } from "node:test";

import { buildPlainEnv, buildProfileEnv, buildZaiEnv } from "../src/claude.js";
import { COMMAND_NAMES } from "../src/cli.js";
import { ALL_HELP as HELP } from "../src/help.js";
import { cmdAccountGroup, cmdSelfGroup, cmdSetupGroup } from "../src/command-groups.js";
import { renewCommand } from "../src/renew-commands.js";
import { ROUTER_SUBCOMMANDS } from "../src/router-commands.js";
import { EDITORS, EXTENSION_ID, packagedVersion, vsixPath } from "../src/vscode/index.js";
import { vsixContents } from "../scripts/build-extension.js";
import { CLAUDE_COMMANDS } from "../src/profiles/paths.js";
import { BUILTIN_PROFILES } from "../src/profiles.js";
import { CALLBACK_SCHEME, CONSOLE_KEYS_URL, DEFAULT_MODELS, MODEL_CONTEXT_WINDOWS, zaiConfig } from "../src/config.js";
import { ANTHROPIC_MODELS_URL, DEFAULT_TTL_MS as CATALOGUE_TTL_MS, PROVIDERS } from "../src/router/catalogue.js";
import { EXIT } from "../src/errors.js";

const root = fileURLToPath(new URL("..", import.meta.url));

describe("protocol contract", () => {
  it("pins the Z.ai endpoints and the ZCode client id", () => {
    assert.deepEqual(zaiConfig({}), {
      clientId: "client_P8X5CMWmlaRO9gyO-KSqtg",
      authorizeUrl: "https://chat.z.ai/api/oauth/authorize",
      tokenUrl: "https://zcode.z.ai/api/v1/oauth/token",
      redirectUri: "zcode://zai-auth/callback",
      apiBase: "https://api.z.ai",
      bizLoginUrl: "https://api.z.ai/api/auth/z/login",
      anthropicBase: "https://api.z.ai/api/anthropic",
      modelsUrl: "https://api.z.ai/api/coding/paas/v4/models",
      quotaUrl: "https://api.z.ai/api/monitor/usage/quota/limit",
      keyName: "zclaude",
    });
    assert.equal(CALLBACK_SCHEME, "zcode");
    assert.equal(CONSOLE_KEYS_URL, "https://z.ai/manage-apikey/apikey-list");
  });

  it("pins where each provider's model list is asked for", () => {
    // The list itself is never pinned, on purpose: see src/router/catalogue.js.
    // Where it is asked for is protocol, and protocol must not drift silently.
    assert.equal(ANTHROPIC_MODELS_URL, "https://api.anthropic.com/v1/models");
    assert.deepEqual([...PROVIDERS], ["anthropic", "zai"]);
    assert.equal(CATALOGUE_TTL_MS, 6 * 60 * 60 * 1000);
  });

  it("pins the default models and known context windows", () => {
    assert.deepEqual(DEFAULT_MODELS, { primary: "glm-5.4", subagent: "glm-5.3-flash", fast: "glm-5.3-flash" });
    for (const id of Object.values(DEFAULT_MODELS))
      assert.ok(Object.hasOwn(MODEL_CONTEXT_WINDOWS, id), `${id} has a known context window`);
  });

  it("pins the exit-code table", () => {
    assert.deepEqual(EXIT, {
      OK: 0,
      INTERNAL: 1,
      USAGE: 2,
      NO_CLAUDE: 3,
      AUTH: 4,
      KEY_REJECTED: 5,
      NETWORK: 6,
      INTERRUPTED: 130,
    });
  });

  it("hands claude exactly the documented variables", () => {
    const env = buildZaiEnv({
      baseEnv: {},
      apiKey: "k",
      config: zaiConfig({}),
      models: DEFAULT_MODELS,
    });
    assert.deepEqual(
      Object.keys(env).toSorted((a, b) => a.localeCompare(b)),
      [
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_MODEL",
        "API_TIMEOUT_MS",
        "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
        "CLAUDE_CODE_SUBAGENT_MODEL",
      ],
    );
  });
});

describe("installer contract", () => {
  it("declares no npm lifecycle scripts that run on install", async () => {
    const pkg = JSON.parse(await readFile(join(root, "package.json"), "utf8"));
    // npm runs these when the package is installed. With one present, a
    // `github:` install needs a "prepare" step; when npm refuses to run
    // scripts it links its cache clone instead, leaving a dangling command.
    for (const name of ["preinstall", "install", "postinstall", "prepare", "prepack", "prepublish"]) {
      assert.equal(pkg.scripts[name], undefined, `package.json must not define a "${name}" script`);
    }
  });

  it("the short-URL copy (install) matches install.sh byte for byte", async () => {
    const [long, short] = await Promise.all([
      readFile(join(root, "install.sh"), "utf8"),
      readFile(join(root, "install"), "utf8"),
    ]);
    assert.equal(short, long, "run: cp install.sh install");
  });
});

// The files allowed to write Claude Code's own state, and the exact line each
// one may name a Claude path on. This list is the whole permission: everything
// else under src/ may only read. identity.js is on it for one write: putting a
// profile's own previous identity back into that profile's config file when a
// sign-in landed on the wrong account (binding.test.js). The default login's
// `~/.claude.json` is never written by anything.
//
// settings-sync.js and share.js are declared writers of the default
// installation's shared inputs, and of nothing else. share.js creates an absent
// shared directory in ~/.claude (plugins, skills, file-history ...) and moves a
// profile's own copy of one into it when adopting; settings-sync.js folds a
// change made inside a profile back into ~/.claude/settings.json. Neither names
// a Claude path in code (the directory arrives as an argument), so their
// pattern matches no line: any line in them that spells ~/.claude, .claude.json
// or a credential file fails the mention check below.
const NAMES_NO_CLAUDE_PATH = /(?!)/u;
const WRITE_ALLOWED = new Map([
  // The basename it writes, and the comment lines that explain which file that
  // is. Code that named any other Claude path would not match.
  ["credentials/identity.js", /^(const CONFIG_BASENAME = "\.claude\.json";|(\/\/| \*) .*~\/\.claude\.json[^"]*)$/u],
  // Shared directories: created in, and adopted into, the default installation.
  ["profiles/share.js", NAMES_NO_CLAUDE_PATH],
  // settings.json: the one default file a profile's edits are folded back into.
  ["profiles/settings-sync.js", NAMES_NO_CLAUDE_PATH],
]);

describe("claude config boundary", () => {
  it("names every file allowed to write Claude Code's own state", () => {
    assert.deepEqual(
      // [...map.keys()] rather than .keys().toArray(): Iterator helpers are
      // Node 22, and the test matrix still covers Node 20.
      [...WRITE_ALLOWED.keys()],
      ["credentials/identity.js", "profiles/share.js", "profiles/settings-sync.js"],
      "adding a writer here is a deliberate act; say why in the commit and prove it in a test",
    );
  });

  it("the two shared-input writers never name a credential, the account file or a keychain in code (the OAUTH env key excepted)", async () => {
    for (const file of ["profiles/share.js", "profiles/settings-sync.js"]) {
      const text = await readFile(join(root, "src", file), "utf8");
      const code = text.split("\n").filter((line) => !/^\s*(\/\/|\/\*|\*)/u.test(line));
      assert.ok(code.length > 50, `${file} was read`);
      for (const line of code) assert.doesNotMatch(line, /credential|\.claude\.json|keychain/iu, `${file}: ${line}`);
    }
  });

  it("source never writes to Claude Code's own files, apart from a profile's identity rollback", async () => {
    const dir = join(root, "src");
    const files = (await readdir(dir, { recursive: true })).filter((name) => name.endsWith(".js"));
    const writers =
      /\b(writeFile|writeFileSync|appendFile|appendFileSync|rename|renameSync|rm|rmSync|unlink|unlinkSync|truncate|copyFile|mkdir|mkdirSync)\s*\(/u;
    const allowedMentions = new Map([
      ...WRITE_ALLOWED,
      ["claude.js", /join\(home, "\.claude", "local"/u],
      // Reading Claude Code's settings tiers, never writing them.
      [
        "claude-settings.js",
        /join\((env\.HOME \|\| homedir\(\), "\.claude"\)|cwd, "\.claude", "settings(\.local)?\.json"\))/u,
      ],
      ["profiles/launch.js", /join\(env\.HOME \|\| homedir\(\), "\.claude"\)/u],
      // Profiles read the default installation's config file to seed a new
      // profile, and write only the copy inside that profile's own directory.
      // profile-share.test.js proves the write side stays inside the profile.
      ["profiles/seed.js", /join\(canonicalConfigDir\((defaultDir|configDir)\), "\.claude\.json"\)/u],
      ["profiles/probe.js", /join\(canonicalConfigDir\(configDir\), "\.claude\.json"\)/u],
    ]);
    const checkLine = (file, index, line) => {
      const where = `${file}:${index + 1}`;
      if (writers.test(line) && !WRITE_ALLOWED.has(file))
        assert.doesNotMatch(line, /\.claude(?!\/env)\b|claude\.json/u, `${where} writes near a Claude path`);
      const mentionsClaudePath = /"\.claude"|\.claude\.json|\.claude\//u.test(line) && !line.includes(".zclaude");
      if (!mentionsClaudePath) return;
      const allowed = allowedMentions.get(file);
      assert.ok(
        allowed && allowed.test(line),
        `${where} mentions a Claude config path outside the read-only allowlist`,
      );
    };
    for (const file of files) {
      const lines = (await readFile(join(dir, file), "utf8")).split("\n");
      for (const [index, line] of lines.entries()) checkLine(file, index, line);
    }
  });
});

describe("the router pins no model version", () => {
  // The whole point of the catalogue. A model id written into the router is a
  // route that means something different the day the provider ships, and the
  // failure is a 404 an hour later rather than an error anybody can read.
  const CONCRETE = /(?<!`)\b(?:claude-(?:opus|sonnet|haiku|fable)-\d|glm-\d)/u;

  it("has no concrete model id in any of its source, outside a comment", async () => {
    const dir = join(root, "src", "router");
    const files = (await readdir(dir, { recursive: true })).filter((name) => name.endsWith(".js"));
    assert.ok(files.length >= 15, "the router is where it was");
    for (const file of [...files, join("..", "router-commands.js")]) {
      const text = await readFile(join(dir, file), "utf8");
      for (const [index, line] of text.split("\n").entries()) {
        // A comment may name one, because explaining why `latest` used to
        // resolve to the oldest GLM requires saying which one.
        const code = line.replace(/^\s*(\/\/|\*).*$/u, "");
        assert.doesNotMatch(code, CONCRETE, `src/router/${file}:${index + 1} pins a model version`);
      }
    }
  });

  it("has no concrete model id in the local page either, where a dropdown would freeze one in", async () => {
    for (const name of ["app.js", "app.html", "app.css"]) {
      const text = await readFile(join(root, "src", "router", "ui", name), "utf8");
      assert.doesNotMatch(text, CONCRETE, `${name} pins a model version`);
    }
  });

  it("never reaches a provider to find out, so a release cannot break the suite", async () => {
    // The tests below this one do use real-looking ids, and should: they are
    // inputs to a parser and a classifier, where the id is the thing under
    // test. What would make a release break the suite is a test that asked a
    // provider what it has. Every catalogue test injects its own fetch instead.
    const text = await readFile(join(root, "test", "catalogue.test.js"), "utf8");
    const calls = text.match(/listModels\(|listAllModels\(/gu) ?? [];
    assert.ok(calls.length >= 8, "the catalogue is exercised");
    const lines = text.split("\n");
    for (const [index, line] of lines.entries()) {
      // A call that is expected to reject never gets as far as a request.
      if (!/listModels\(|listAllModels\(/u.test(line) || line.includes("assert.rejects")) continue;
      const window = lines.slice(index, index + 6).join(" ");
      assert.match(window, /fetchImpl/u, `catalogue.test.js:${index + 1} may call a real provider`);
    }
  });
});

describe("the router's structural rules", () => {
  const routerFiles = async () => {
    const dir = join(root, "src", "router");
    const names = (await readdir(dir, { recursive: true })).filter((name) => name.endsWith(".js"));
    return Promise.all(names.map(async (name) => [name, await readFile(join(dir, name), "utf8")]));
  };

  it("never spawns a child, which is the one real way to strand a listening port", async () => {
    // A forked child inherits the listening descriptor, so the port stays held
    // after the router exits and the next start fails with EADDRINUSE against
    // nothing anybody can find.
    const files = await routerFiles();
    for (const [name, text] of files) {
      assert.doesNotMatch(text, /\b(?:spawn|spawnSync|fork|execFile|exec)\s*\(/u, `src/router/${name} spawns`);
      assert.doesNotMatch(text, /from "node:child_process"/u, `src/router/${name} imports child_process`);
    }
  });

  it("imports statically, because install.sh removes the app directory under a running one", async () => {
    // `install.sh` does `rm -rf "$APP_DIR"`, so a module resolved lazily after
    // an upgrade resolves to nothing, mid-request, in a process that was fine a
    // second earlier.
    const files = await routerFiles();
    for (const [name, text] of files) {
      assert.doesNotMatch(text, /await import\(/u, `src/router/${name} imports lazily`);
    }
  });

  it("binds nowhere but loopback, with no setting that could change it", async () => {
    const files = await routerFiles();
    for (const [name, text] of files) {
      assert.doesNotMatch(text, /0\.0\.0\.0|::\s*"|"::"/u, `src/router/${name} names a non-loopback bind`);
    }
    const server = await readFile(join(root, "src", "router", "server.js"), "utf8");
    assert.match(server, /host: HOST/u, "the listen call takes the constant rather than anything configurable");
  });

  it("commits a response in exactly one place", async () => {
    // The moment after which no failover is possible. A second one means
    // mid-stream failover has been introduced by accident, and the failure mode
    // is duplicated or contradictory output in somebody's terminal.
    const handler = await readFile(join(root, "src", "router", "handler.js"), "utf8");
    const commits = handler.match(/res\.writeHead\(/gu) ?? [];
    assert.equal(commits.length, 2, "one in `commit`, one in the `fail` helper that never streams");
  });
});

describe("documentation contract", () => {
  it("every flag parsed by the CLI is described in --help and the README", async () => {
    const cli = await readFile(join(root, "src", "cli.js"), "utf8");
    const readme = await readFile(join(root, "README.md"), "utf8");
    const flags = new Set(cli.match(/"--[a-z-]+"/gu).map((flag) => flag.slice(1, -1)));
    assert.ok(flags.size >= 12);
    for (const flag of flags) {
      assert.ok(HELP.includes(flag), `${flag} missing from --help`);
      assert.ok(readme.includes(flag), `${flag} missing from README`);
    }
  });

  // The groups do not export their word lists; the usage error for a word they
  // do not have names the valid ones, which is what a person would read.
  const wordsOf = (group, call) => {
    try {
      call(
        { options: { args: ["nonsense"] }, env: {} },
        { info() {}, log() {}, update() {}, uninstall() {}, install() {} },
      );
    } catch (error) {
      assert.match(error.hint, /^One of: .+\.$/u, `${group} lists its words`);
      return error.hint.slice("One of: ".length, -1).split(", ");
    }
    throw new Error(`${group} accepted "nonsense"`);
  };
  const GROUPS = {
    account: (context, deps) => cmdAccountGroup(context, { ...deps, zaiLogin() {}, interactive: false, best() {} }),
    setup: cmdSetupGroup,
    self: cmdSelfGroup,
  };
  // Verbs that work for a script or a service and are in no help page:
  // `account best` is `api best`'s command, `self renew` the renewal job's.
  const UNLISTED = Object.freeze({ account: ["best"], self: ["renew"] });

  it("every account, setup and self subcommand is on a help line and in the README, under its group", async () => {
    const readme = await readFile(join(root, "README.md"), "utf8");
    for (const [group, call] of Object.entries(GROUPS)) {
      const words = wordsOf(group, call);
      assert.ok(words.length >= 3, `${group} has words`);
      const listed = words.filter((one) => !(UNLISTED[group] ?? []).includes(one));
      for (const word of listed) {
        // A group's words may be shown as `zclaude account add|list|...` or one per line.
        const shown = (text) =>
          new RegExp(`zclaude ${group}[^\\n]*\\b${word}\\b|zclaude ${group} ${word}\\b`, "u").test(text);
        assert.ok(shown(HELP), `${group} ${word} missing from --help`);
        assert.ok(shown(readme), `${group} ${word} missing from README`);
      }
    }
  });

  it("every router subcommand is listed in --help and the README", async () => {
    const readme = await readFile(join(root, "README.md"), "utf8");
    for (const sub of ROUTER_SUBCOMMANDS) {
      assert.ok(HELP.includes(`router ${sub}`), `router ${sub} missing from --help`);
      assert.ok(readme.includes(`router ${sub}`), `router ${sub} missing from README`);
    }
    // The internal verb and the removed ones are in neither.
    for (const gone of ["router serve", "router stop", "router routes", "router config show", "router config path"])
      for (const text of [HELP, readme]) assert.ok(!text.includes(gone), `${gone} is still documented`);
  });

  it("schedules this installation, by Node named in full, never through PATH", () => {
    // launchd starts a job with a bare PATH, so an entry that leans on its
    // `#!/usr/bin/env node` line failed every run from 21 Sep to 20 Dec 2026.
    const [node, entry, ...args] = renewCommand({ PATH: "/usr/bin:/bin" });
    assert.ok(node.startsWith("/") && /node(\.exe)?$/u.test(node), `Node by path: ${node}`);
    assert.match(entry, /bin[/\\]zclaude\.js$/u, "this installation's entry");
    assert.deepEqual(args, ["self", "renew"]);
  });

  // The vsix is a build artefact that is committed, so it can silently fall
  // behind its sources. These two tests are what notices.
  it("the committed vsix carries the manifest's version and identifier", async () => {
    const manifest = JSON.parse(await readFile(join(root, "extension", "package.json"), "utf8"));
    assert.equal(`${manifest.publisher}.${manifest.name}`, EXTENSION_ID);
    assert.equal(await packagedVersion(), manifest.version);
    const files = await vsixContents(vsixPath());
    assert.ok(files["extension/package.json"], "the vsix has no manifest");
  });

  it("the committed vsix holds exactly the extension's sources, byte for byte", async () => {
    const files = await vsixContents(vsixPath());
    // vsce renames these two; everything else keeps its path.
    const packagedAs = { "README.md": "extension/readme.md", "LICENSE": "extension/LICENSE.txt" };
    const sources = [
      "package.json",
      "README.md",
      "LICENSE",
      ...(await readdir(join(root, "extension", "src"))).map((name) => join("src", name)),
    ];
    for (const source of sources) {
      const path = packagedAs[source] ?? `extension/${source.split(sep).join("/")}`;
      assert.ok(files[path], `${source} is not in the vsix — run \`npm run build:extension\``);
      const bytes = await readFile(join(root, "extension", source));
      assert.equal(
        files[path],
        `${crc32(bytes).toString(16).padStart(8, "0")}:${bytes.length}`,
        `${source} changed since the vsix was built — run \`npm run build:extension\``,
      );
    }
  });

  // The installer installs the extension before zclaude can run, so it carries
  // its own copy of the list; removing it is `zclaude self uninstall`'s.
  it("the installer looks for the same editors the CLI does", async () => {
    const installer = await readFile(join(root, "install.sh"), "utf8");
    const listed = installer.match(/for id in ([a-z -]+); do/u)?.[1]?.split(" ");
    assert.deepEqual(
      listed,
      EDITORS.map((editor) => editor.id),
    );
    for (const editor of EDITORS) assert.ok(installer.includes(editor.app), `${editor.app} missing from install.sh`);
  });

  // The other direction: the docs must not invent a command. Only text the
  // reader would copy is checked, with trailing comments cut off and the
  // aligned description columns of the command reference (two spaces or more)
  // left alone, so prose like "zclaude never edits" is not read as a command.
  it("every command the README and the website show is one the CLI accepts", async () => {
    const [readme, html] = await Promise.all([
      readFile(join(root, "README.md"), "utf8"),
      readFile(join(root, "index.html"), "utf8"),
    ]);
    const spans = [
      ...Array.from(readme.matchAll(/```[a-z]*\n([\s\S]*?)```/gu), (match) => match[1]),
      ...Array.from(readme.matchAll(/`([^`\n]+)`/gu), (match) => match[1]),
      ...Array.from(html.matchAll(/<(?:code|pre)[^>]*>([\s\S]*?)<\/(?:code|pre)>/gu), (match) => match[1]),
    ];
    const lines = spans.flatMap((span) => span.split("\n")).map((line) => line.split("#", 1)[0]);
    // The docs also show profile names, because `zclaude work` is how you
    // start one, and claude's own commands, because those pass through. A
    // word that is none of the three is an invented command and fails.
    const examples = ["work", "company", "client", "personal", "glm", "glm-work", "glm2"];
    // The two built-in profiles are launched by name too.
    const builtins = BUILTIN_PROFILES.map((profile) => profile.id);
    const known = new Set([...COMMAND_NAMES, ...CLAUDE_COMMANDS, ...builtins, ...examples]);
    const groupWords = Object.fromEntries(Object.entries(GROUPS).map(([group, call]) => [group, wordsOf(group, call)]));
    groupWords.router = [...ROUTER_SUBCOMMANDS];
    let checked = 0;
    for (const line of lines) {
      for (const [, group, sub] of line.matchAll(/\bzclaude (account|setup|self|router) (?! )([a-z][a-z-]+)/gu)) {
        checked += 1;
        // The unlisted verbs (above) are implemented and deliberately undocumented.
        const valid = groupWords[group].includes(sub);
        assert.ok(valid, `\`zclaude ${group} ${sub}\` is documented but not implemented`);
      }
      for (const [, word] of line.matchAll(/\bzclaude (?! )(?!(?:account|setup|self|router)\b)([a-z][a-z-]+)/gu)) {
        checked += 1;
        assert.ok(known.has(word), `\`zclaude ${word}\` is documented but not implemented`);
      }
    }
    assert.ok(checked >= 30, `expected the docs to show commands, found ${checked}`);
  });

  it("every ZCLAUDE_* and ZAI_* variable read anywhere in src is documented in the README", async () => {
    const readme = await readFile(join(root, "README.md"), "utf8");
    const dir = join(root, "src");
    const files = (await readdir(dir, { recursive: true })).filter((name) => name.endsWith(".js"));
    const names = new Set();
    for (const file of files) {
      const text = await readFile(join(dir, file), "utf8");
      for (const match of text.matchAll(/\b(ZCLAUDE_[A-Z_]+|ZAI_[A-Z_]+)\b/gu)) names.add(match[1]);
    }
    assert.ok(names.size >= 15);
    for (const name of names) assert.ok(readme.includes(name), `${name} missing from README`);
  });
});

describe("profile isolation contract", () => {
  // Setting CLAUDE_CODE_OAUTH_TOKEN makes Claude Code delete the default
  // Keychain item when it exits (anthropics/claude-code#37512), which would
  // sign the user out of the account zclaude never touched.
  it("never assigns CLAUDE_CODE_OAUTH_TOKEN", async () => {
    const dir = join(root, "src");
    const files = (await readdir(dir, { recursive: true })).filter((name) => name.endsWith(".js"));
    for (const file of files) {
      const text = await readFile(join(dir, file), "utf8");
      assert.doesNotMatch(
        text,
        /CLAUDE_CODE_OAUTH_TOKEN"?\]?\s*[=:]\s*[^=]/u,
        `${file} assigns CLAUDE_CODE_OAUTH_TOKEN`,
      );
    }
  });

  // The test Claude Code applies is whether the variable is set, not what it
  // holds: CLAUDE_CONFIG_DIR=~/.claude is a different credential item and
  // reads as signed out.
  it("the default profile is launched without a config directory", () => {
    const plain = buildPlainEnv({ baseEnv: { HOME: "/home/x", PATH: "/bin" }, extra: { A: "1" } });
    assert.equal(Object.hasOwn(plain, "CLAUDE_CONFIG_DIR"), false);
    const inherited = buildPlainEnv({ baseEnv: { CLAUDE_CONFIG_DIR: "/somewhere" } });
    assert.equal(inherited.CLAUDE_CONFIG_DIR, "/somewhere", "an inherited value is reported, never rewritten");
  });

  it("a profile environment pins the config directory last and drops the hijacking variables", () => {
    const env = buildProfileEnv({
      baseEnv: { CLAUDE_SECURESTORAGE_CONFIG_DIR: "/x", ANTHROPIC_PROFILE: "other", CLAUDE_CONFIG_DIR: "/old" },
      configDir: "/p/home/",
      extra: { CLAUDE_CONFIG_DIR: "/hijack" },
    });
    assert.equal(env.CLAUDE_CONFIG_DIR, "/p/home");
    assert.equal(env.CLAUDE_SECURESTORAGE_CONFIG_DIR, undefined);
    assert.equal(env.ANTHROPIC_PROFILE, undefined);
  });

  // A routed launch adds four variables and no more. This pins the set because
  // each one has a consequence: ANTHROPIC_API_KEY instead of AUTH_TOKEN would
  // bill the API rather than the plan, and a fifth added quietly here is a
  // change to what Claude Code does that nobody reviewed.
  it("a routed launch adds exactly the four documented variables, and no credential", () => {
    const routed = {
      ANTHROPIC_BASE_URL: "http://127.0.0.1:34317",
      ANTHROPIC_CUSTOM_HEADERS: "x-zclaude-token: t\nx-zclaude-profile: work",
      ZCLAUDE_ROUTER: "34317",
      ENABLE_TOOL_SEARCH: "true",
    };
    const plain = buildProfileEnv({ baseEnv: { HOME: "/home/x" }, configDir: "/p/home" });
    const env = buildProfileEnv({ baseEnv: { HOME: "/home/x" }, configDir: "/p/home", extra: routed });
    const added = Object.keys(env).filter((key) => !Object.hasOwn(plain, key));
    const byName = (a, b) => a.localeCompare(b);
    assert.deepEqual(added.toSorted(byName), Object.keys(routed).toSorted(byName));
    assert.equal(Object.hasOwn(env, "ANTHROPIC_API_KEY"), false, "an API key bills the API, not the plan");
    assert.equal(
      Object.hasOwn(env, "ANTHROPIC_AUTH_TOKEN"),
      false,
      "the session keeps its own login; the router token is a header",
    );
    assert.match(env.ANTHROPIC_BASE_URL, /^http:\/\/127\.0\.0\.1:/u, "the router is loopback only");
  });
});
