// The `zclaude account` command group (entry profile-commands.js, handlers under profiles/commands/), called in process so the error and
// cancellation paths are exercised as well as the happy ones. Terminal output
// is captured rather than printed, and the Z.ai sign-in is injected.

import assert from "node:assert/strict";
import { chmod, lstat, mkdir, readFile, rm, stat, symlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, beforeEach, describe, it } from "node:test";

import { cmdProfile, forgetAllProfiles, launchContext, signInProfile } from "../src/profile-commands.js";
import { exportLines } from "../src/profiles/commands/shell.js";
import { forgetShadow } from "../src/profiles/shadow.js";
import { claudeCredentialService } from "../src/profiles/keychain-name.js";
import { getRegistered, listRegistered, putRegistered } from "../src/profiles/registry.js";
import { loadCredential, readState, saveCredential } from "../src/store.js";
import { captureOutput, tempHome } from "./helpers.js";

const capture = captureOutput;

/** Fails the assertion if the command succeeds; returns the error otherwise. */
async function rejects(run) {
  try {
    await capture(run);
  } catch (error) {
    return error;
  }
  throw new Error("expected the command to fail");
}

describe("profile commands", () => {
  let home;
  let env;
  let claudeCalls;
  const zaiCalls = [];
  const zaiLogin = async (context) => {
    zaiCalls.push(context);
    return { apiKey: "0123456789abcdef0123.ABCDEFGHIJKLMNOPQRSTUV", location: "memory" };
  };

  /** @param {string[]} args @param {object} [options] */
  const profile = (args, { interactive = false, ...options } = {}) =>
    capture(() => cmdProfile({ options: { args, ...options }, env, cwd: home.dir }, { zaiLogin, interactive }));

  beforeEach(async () => {
    home = await tempHome();
    claudeCalls = join(home.dir, "claude-calls.txt");
    const bin = join(home.dir, "claude");
    // Stands in for claude: records how it was called, and on a successful
    // `auth login` leaves behind what a real sign-in would leave in the
    // profile's directory.
    await writeFile(
      bin,
      [
        "#!/bin/sh",
        'if [ "$1" = "--version" ]; then echo "fake-claude 9.9.9"; exit 0; fi',
        `echo "$* | $CLAUDE_CONFIG_DIR" >> "${claudeCalls}"`,
        'if [ "$1" = "auth" ] && [ "$2" = "login" ]; then',
        '  if [ -n "$ZC_LOGIN_FAILS" ]; then exit 4; fi',
        '  ORG="${ZC_ORG:-Acme}"',
        '  if [ "$ORG" = "personal" ]; then ORG="me@x.y\'s Organization"; fi',
        // Claude Code records both uuids, and they are what says which account
        // this is: one address can hold a seat and a personal plan, and only
        // the organization uuid tells those apart.
        '  ACCT="${ZC_ACCOUNT_UUID:-uuid-1}"',
        `  printf '{"oauthAccount":{"emailAddress":"me@x.y","organizationName":"%s","accountUuid":"%s","organizationUuid":"org-%s"}}' "$ORG" "$ACCT" "$ORG" > "$CLAUDE_CONFIG_DIR/.claude.json"`,
        `  printf '{"token":"t"}' > "$CLAUDE_CONFIG_DIR/.credentials.json"`,
        "fi",
        'if [ "$1" = "auth" ] && [ "$2" = "status" ]; then',
        `  printf '{"loggedIn":true,"email":"me@x.y","subscriptionType":"max"}'`,
        "fi",
        "exit 0",
      ].join("\n"),
    );
    await chmod(bin, 0o755);
    env = {
      HOME: home.dir,
      PATH: "",
      ZCLAUDE_HOME: join(home.dir, ".zclaude"),
      ZCLAUDE_NO_KEYCHAIN: "1",
      ZCLAUDE_CLAUDE_BIN: bin,
      NO_COLOR: "1",
    };
    await mkdir(join(home.dir, ".claude", "agents"), { recursive: true });
    await writeFile(join(home.dir, ".claude", "agents", "reviewer.md"), "agent\n");
    await writeFile(join(home.dir, ".claude", "history.jsonl"), "{}\n");
    zaiCalls.length = 0;
  });
  afterEach(() => home.cleanup());

  const addWork = () => profile(["add", "work"], { provider: "anthropic", share: "all" });

  it("insists on a subcommand it knows", async () => {
    assert.match((await rejects(() => profile([]))).message, /needs a subcommand/u);
    const unknown = await rejects(() => profile(["frobnicate"]));
    assert.match(unknown.message, /is not a command/u);
    assert.match(unknown.hint, /doctor/u, "the hint lists what is available");
  });

  it("says which profiles exist when the name is wrong, and how to make one when none do", async () => {
    const empty = await rejects(() => profile(["show", "nope"]));
    assert.match(empty.hint, /Create one with/u);
    await addWork();
    const wrong = await rejects(() => profile(["show", "nope"]));
    assert.match(wrong.message, /There is no profile named "nope"/u);
    assert.match(wrong.hint, /work/u);
    for (const command of ["login", "logout", "remove", "env", "shell"]) {
      assert.match((await rejects(() => profile([command, "nope"]))).message, /no profile named/u);
    }
    assert.match((await rejects(() => profile(["show"]))).message, /Which profile\?/u);
  });

  it("will not guess a profile's provider without a terminal", async () => {
    assert.match((await rejects(() => profile(["add"]))).message, /needs both a name and a provider/u);
    assert.match((await rejects(() => profile(["add", "work"]))).message, /needs both a name and a provider/u);
    assert.deepEqual(await listRegistered(env), [], "a refused creation leaves nothing behind");
  });

  it("creates a profile, lists it and shows the detail", async () => {
    const created = await addWork();
    assert.match(created.err, /Created "work"/u);
    assert.match(created.err, /Sign it in with `zclaude account login work`/u);

    const listed = await profile(["list"], { json: true });
    const [, record] = JSON.parse(listed.out);
    assert.equal(record.name, "work");
    assert.equal(record.provider, "anthropic");
    assert.equal(record.signedIn, false);
    assert.deepEqual(record.share, { config: true, history: true });

    const text = await profile(["list"]);
    assert.match(text.out, /work\s+anthropic\s+signed out\s+shares config \+ history/u);

    const shown = await profile(["show", "work"], { json: true });
    const detail = JSON.parse(shown.out);
    assert.match(detail.credentialService, /^Claude Code-credentials-[\da-f]{8}$/u);
    assert.equal(detail.zaiKey, null, "an Anthropic profile has no Z.ai key");
    assert.deepEqual(detail.detachedShares, []);

    const readable = await profile(["show", "work"]);
    assert.match(readable.out, /config dir\s+\S+profiles\/work\/home/u);
    assert.match(readable.out, /credential\s+none/u);
  });

  it("reports an empty list as an invitation rather than an error", async () => {
    const empty = await profile(["list"]);
    assert.match(empty.err, /No profiles yet/u);
    // The default login is always listed, first, and never as a profile.
    const listed = JSON.parse((await profile(["list"], { json: true })).out);
    assert.deepEqual(
      listed.map((row) => [row.name, row.builtin === true]),
      [["claude", true]],
    );
  });

  it("refuses a duplicate name and a reserved one", async () => {
    await addWork();
    assert.match((await rejects(() => addWork())).message, /A profile named "work" already exists/u);
    assert.match((await rejects(() => profile(["add", "auto"], { provider: "zai" }))).message, /"auto" is reserved/u);
    for (const word of ["account", "setup", "self", "usage"]) {
      assert.match(
        (await rejects(() => profile(["add", word], { provider: "zai" }))).message,
        new RegExp(`"${word}" is reserved`, "u"),
        `${word} is a command word`,
      );
    }
    assert.match(
      (await rejects(() => profile(["add", "third"], { provider: "martian" }))).message,
      /--provider does not accept/u,
    );
    assert.match(
      (await rejects(() => profile(["add", "other"], { provider: "zai", share: "some" }))).message,
      /--share does not accept/u,
    );
    assert.equal((await listRegistered(env)).length, 1);
  });

  it("signs an Anthropic profile in through claude itself, scoped to its directory", async () => {
    await addWork();
    const result = await profile(["login", "work"], { sso: true, email: "me@x.y" });
    assert.equal(result.value, 0);
    const record = await getRegistered("work", env);
    const [call] = (await readFile(claudeCalls, "utf8")).trim().split("\n", 1);
    assert.equal(call, `auth login --sso --email me@x.y | ${record.dir}`);
  });

  it("reports a sign-in that claude refused, with its exit code", async () => {
    await addWork();
    env.ZC_LOGIN_FAILS = "1";
    const result = await profile(["login", "work"]);
    assert.equal(result.value, 4);
    assert.match(result.err, /exited with 4/u);
    assert.match(result.err, /zclaude account login work/u, "it says how to try again");
    assert.equal(JSON.parse((await profile(["list"], { json: true })).out).find((row) => !row.builtin).signedIn, false);
  });

  it("shows the account after a sign-in, from the profile's own files and from claude", async () => {
    await addWork();
    const signedIn = await profile(["login", "work"]);
    assert.match(signedIn.err, /"work" is signed in as me@x\.y/u);

    const listed = JSON.parse((await profile(["list"], { json: true })).out).find((row) => !row.builtin);
    assert.equal(listed.signedIn, true);
    assert.equal(listed.identity.email, "me@x.y");

    assert.equal(listed.account, "me@x.y · Acme", "the organization is part of the account, not a detail");

    const shown = await profile(["show", "work"]);
    assert.match(shown.out, /signed in as\s+me@x\.y/u);
    assert.match(shown.out, /organization\s+Acme/u);
    assert.match(shown.out, /claude auth\s+me@x\.y \(max\)/u);

    const doctor = await profile(["doctor"]);
    assert.match(doctor.err, /credentials are in a plaintext file/u);
  });

  // Two profiles can hold one login and still be two accounts to bill: a
  // company seat and a personal subscription on the same email.
  it("tells two profiles on the same login apart by their organization", async () => {
    await addWork();
    await profile(["add", "personal"], { provider: "anthropic", share: "none" });
    await profile(["login", "work"]);
    env.ZC_ORG = "personal";
    await profile(["login", "personal"]);

    const rows = JSON.parse((await profile(["list"], { json: true })).out);
    const accounts = Object.fromEntries(rows.map((row) => [row.name, row.account]));
    assert.equal(accounts.work, "me@x.y · Acme");
    assert.equal(accounts.personal, "me@x.y · personal", "a personal organization reads as personal");
    assert.notEqual(accounts.work, accounts.personal);

    const printed = await profile(["list"]);
    assert.match(printed.out, /work\s+anthropic me@x\.y · Acme\s+shares/u);
    assert.match(printed.out, /personal\s+anthropic me@x\.y · personal\s+shares/u);
  });

  // The invariant: a profile is an account, and an address is not an account.
  // One email holds a company seat and a personal subscription, one click apart
  // on the consent screen, and picking the wrong one is invisible afterwards.
  describe("a profile is tied to one account", () => {
    const bindingOf = async (name) => (await getRegistered(name, env)).account;
    const liveOrg = async (name) => {
      const record = await getRegistered(name, env);
      const parsed = JSON.parse(await readFile(join(record.dir, ".claude.json"), "utf8"));
      return parsed.oauthAccount.organizationUuid;
    };

    it("records the account on the first sign-in", async () => {
      await addWork();
      assert.equal(await bindingOf("work"), null, "nothing is assumed before a sign-in");
      await profile(["login", "work"]);
      assert.deepEqual(await bindingOf("work"), {
        accountUuid: "uuid-1",
        organizationUuid: "org-Acme",
        email: "me@x.y",
        organization: "Acme",
        boundAt: (await bindingOf("work")).boundAt,
      });
    });

    it("undoes a sign-in that lands on a different organisation on the same address", async () => {
      await addWork();
      await profile(["login", "work"]);

      env.ZC_ORG = "Other";
      const refused = await profile(["login", "work"]);
      assert.equal(refused.value, 4, "the browser flow succeeded; the account it reached did not");
      assert.match(refused.err, /is for me@x\.y · Acme, and that sign-in landed on me@x\.y · Other/u);
      assert.match(refused.err, /pick the other organisation/u);
      assert.match(
        refused.err,
        /add a profile of its own: `zclaude account add <name>`/u,
        "another account gets its own profile",
      );
      assert.match(refused.err, /Nothing was changed/u);

      assert.equal(await liveOrg("work"), "org-Acme", "the previous login is back in place");
      assert.equal((await bindingOf("work")).organizationUuid, "org-Acme");
    });

    it("never moves a profile to another account: there is no --rebind", async () => {
      await addWork();
      await profile(["login", "work"]);
      env.ZC_ORG = "Other";
      const refused = await profile(["login", "work"], { rebind: true });
      assert.equal(refused.value, 4);
      assert.equal(await liveOrg("work"), "org-Acme");
      assert.equal((await bindingOf("work")).organizationUuid, "org-Acme");
    });

    it("refuses a sign-in onto an account another profile already means", async () => {
      await addWork();
      await profile(["add", "twin"], { provider: "anthropic", share: "none" });
      await profile(["login", "work"]);

      const refused = await profile(["login", "twin"]);
      assert.equal(refused.value, 4);
      assert.match(refused.err, /me@x\.y · Acme is already "work"/u);
      assert.match(refused.err, /share one quota/u);
      assert.equal(await bindingOf("twin"), null, "the second profile stays unbound rather than colliding");
    });

    it("keeps two real accounts on one address apart", async () => {
      // The case this must never get wrong: same address, same accountUuid,
      // different organisation. Two plans, two quotas, two profiles.
      await addWork();
      await profile(["add", "personal"], { provider: "anthropic", share: "none" });
      await profile(["login", "work"]);
      env.ZC_ORG = "personal";
      const second = await profile(["login", "personal"]);
      assert.equal(second.value, 0, "a different organisation is a different account");
      assert.notEqual((await bindingOf("work")).organizationUuid, (await bindingOf("personal")).organizationUuid);
    });

    it("reports a login changed from outside, refuses to launch it, and only a sign-in as its own account clears it", async () => {
      await addWork();
      await profile(["login", "work"]);
      const record = await getRegistered("work", env);
      // What `/logout` and a fresh login inside a session leave behind.
      const other = {
        emailAddress: "me@x.y",
        organizationName: "Other",
        accountUuid: "uuid-1",
        organizationUuid: "org-Other",
      };
      await writeFile(join(record.dir, ".claude.json"), JSON.stringify({ oauthAccount: other }));

      const doctored = await profile(["doctor"]);
      assert.match(doctored.err, /work is for me@x\.y · Acme but is signed in as me@x\.y · Other/u);

      const listed = JSON.parse((await profile(["list"], { json: true })).out).find((row) => row.name === "work");
      assert.equal(listed.binding.state, "drifted");
      assert.equal(listed.binding.boundTo, "me@x.y · Acme");
      assert.equal(listed.binding.signedInAs, "me@x.y · Other");
      assert.match(
        (await profile(["list"])).out,
        /signed in to the wrong account: this profile is for me@x\.y · Acme/u,
      );

      assert.match(
        (await profile(["doctor"])).err,
        /`zclaude account add <name>`/u,
        "another account gets its own profile",
      );
      // The shadow kept at sign-in puts its own login back, so the /login lasted only in its session.
      const launched = await captureOutput(async () => launchContext(await getRegistered("work", env), env));
      assert.match(launched.err, /"work" was holding me@x\.y · Other/u);
      assert.match(launched.err, /Put back its own login, me@x\.y · Acme/u);
      assert.equal(await liveOrg("work"), "org-Acme", "its own account again");
      // With no shadow to put back, it does not launch as the wrong account.
      await forgetShadow(await getRegistered("work", env), { env });
      await writeFile(join(record.dir, ".claude.json"), JSON.stringify({ oauthAccount: other }));
      await assert.rejects(
        launchContext(await getRegistered("work", env), env),
        /"work" is for me@x\.y · Acme, but its login is now me@x\.y · Other, and no copy of its own login was kept/u,
      );
      await writeFile(join(record.dir, ".claude.json"), JSON.stringify({ oauthAccount: other }));
      const unknown = await rejects(() =>
        cmdProfile({ options: { args: ["rebind", "work"] }, env, cwd: home.dir }, { zaiLogin, interactive: false }),
      );
      assert.match(unknown.message, /not a command|Unknown|is not/u, "rebind is gone");

      env.ZC_ORG = "Acme";
      assert.equal((await profile(["login", "work"])).value, 0, "signed in again as its own account");
      assert.doesNotMatch((await profile(["doctor"])).err, /signed in as/u);
    });
  });

  it("starts a subshell with the profile pinned and says when you leave it", async () => {
    await addWork();
    const shellCalls = join(home.dir, "shell-calls.txt");
    const fakeShell = join(home.dir, "shell.sh");
    await writeFile(
      fakeShell,
      ["#!/bin/sh", `echo "$CLAUDE_CONFIG_DIR/$ZCLAUDE_PROFILE" > "${shellCalls}"`].join("\n"),
    );
    await chmod(fakeShell, 0o755);
    env.SHELL = fakeShell;
    const result = await profile(["shell", "work"], { interactive: true });
    assert.equal(result.value, 0);
    const record = await getRegistered("work", env);
    assert.equal((await readFile(shellCalls, "utf8")).trim(), `${record.dir}/work`);
    assert.match(result.err, /Launching `code \.` here would move the VS Code extension/u);
    assert.match(result.err, /Left the "work" shell/u);
  });

  it("signs a Z.ai profile in through the browser flow, under its own name", async () => {
    await profile(["add", "glm"], { provider: "zai", share: "none" });
    const result = await profile(["login", "glm"], { interactive: true });
    assert.equal(result.value, 0);
    assert.deepEqual(
      zaiCalls.map((call) => call.profile),
      ["glm"],
    );
    // Without a terminal the sign-in is the Z.ai flow's to refuse or to take
    // from ZAI_API_KEY, so it is handed over with interactive set to false.
    await profile(["login", "glm"]);
    assert.equal(zaiCalls.at(-1).interactive, false);
  });

  it("logs a Z.ai profile out and says when there was nothing to remove", async () => {
    await profile(["add", "glm"], { provider: "zai" });
    const result = await profile(["logout", "glm"]);
    assert.equal(result.value, 0);
    assert.match(result.err, /"glm" had no stored Z\.ai key/u);
    assert.match(result.err, /revoke it at/iu, "the key on the Z.ai account outlives the local copy");
  });

  it("logs an Anthropic profile out through claude, leaving the others alone", async () => {
    await addWork();
    const result = await profile(["logout", "work"]);
    assert.equal(result.value, 0);
    const record = await getRegistered("work", env);
    assert.equal((await readFile(claudeCalls, "utf8")).trim(), `auth logout | ${record.dir}`);
    assert.match(result.err, /your default login are untouched/u);
  });

  it("needs --yes to remove a profile without a terminal, then removes everything", async () => {
    await addWork();
    assert.match((await rejects(() => profile(["remove", "work"]))).message, /needs --yes/u);
    assert.ok(await getRegistered("work", env), "the refusal changed nothing");

    const record = await getRegistered("work", env);
    const removed = await profile(["remove", "work"], { yes: true });
    assert.equal(removed.value, 0);
    assert.equal(await getRegistered("work", env), null);
    await assert.rejects(stat(record.dir));
    assert.equal(await readFile(join(home.dir, ".claude", "agents", "reviewer.md"), "utf8"), "agent\n");
  });

  it("takes a profile away again when its first sign-in does not finish", async () => {
    env.ZC_LOGIN_FAILS = "1";
    const failed = await rejects(() =>
      profile(["add", "work"], { provider: "anthropic", interactive: true, share: "all" }),
    );
    assert.match(failed.message, /"work" was not added, because its sign-in did not finish/u);
    assert.equal(await getRegistered("work", env), null, "no half-made profile is left behind");
    await assert.rejects(stat(join(env.ZCLAUDE_HOME, "profiles", "work")), { code: "ENOENT" });
    delete env.ZC_LOGIN_FAILS;
  });

  it("signs a new profile in as part of adding it, unless told not to", async () => {
    const added = await profile(["add", "work"], { provider: "anthropic", interactive: true, share: "all" });
    assert.equal(added.value, 0);
    assert.match(await readFile(claudeCalls, "utf8"), /^auth login \| /mu);
    await profile(["add", "later"], { provider: "anthropic", interactive: true, share: "all", noLogin: true });
    assert.ok(await getRegistered("later", env));
    assert.equal((await readFile(claudeCalls, "utf8")).trim().split("\n").length, 1, "--no-login signs nothing in");
  });

  it("refuses a model server wherever a login, a shell or a directory is meant, and reads none", async () => {
    await putRegistered(
      { name: "ml", provider: "vllm", url: "http://127.0.0.1:8003", network: "machine", model: { id: "m" } },
      env,
    );
    for (const [args, what] of [
      ["login", "be signed in to; it has no login"],
      ["logout", "be signed out; it has no login"],
      ["shell", "run a session"],
      ["env", "run a session"],
    ]) {
      const error = await rejects(() => profile([args, "ml"]));
      assert.equal(error.exitCode, 2, args);
      assert.equal(error.message, `"ml" is a local model server, so it cannot ${what}.`);
      assert.match(error.hint, /through the router \(`zclaude router on`\)/u);
    }
    // The picker's `s` key signs a row in by name; a server's row never gets that far.
    const fromPicker = await rejects(() => signInProfile("ml", { env, zaiLogin, interactive: true }));
    assert.match(fromPicker.message, /cannot be signed in to; it has no login/u);
    assert.equal(await readFile(claudeCalls, "utf8").catch(() => ""), "", "claude was never run");
    await assert.rejects(stat(join(env.ZCLAUDE_HOME, "profiles", "ml")), "no directory was made or read");
    // It is still a profile for the commands that only read the registry.
    const shown = await profile(["show", "ml"], { json: true });
    assert.equal(JSON.parse(shown.out).primary, false);
    const renamed = await profile(["rename", "ml", "box"]);
    assert.match(renamed.err, /"ml" is now "box"\./u);
  });

  it("renames a profile without moving its directory or its login", async () => {
    await addWork();
    const before = await getRegistered("work", env);
    const renamed = await profile(["rename", "work", "acme"]);
    assert.equal(renamed.value, 0);
    assert.equal(await getRegistered("work", env), null);
    const after = await getRegistered("acme", env);
    assert.equal(after.dir, before.dir, "the Keychain item is named after the directory, so it stays");
    assert.match((await rejects(() => profile(["rename", "acme", "auto"]))).message, /reserved/u);
    assert.match((await rejects(() => profile(["rename", "acme"]))).message, /current name and the new one/u);

    // A new profile taking the old name gets a directory of its own, never the
    // renamed profile's.
    await addWork();
    const fresh = await getRegistered("work", env);
    assert.notEqual(fresh.dir, after.dir);
  });

  it("asks which profile to remove only when there is a terminal to ask on", async () => {
    await addWork();
    assert.match((await rejects(() => profile(["remove"]))).message, /Which profile\?/u);
  });

  it("prints exports with the warning on stderr, and refuses a subshell without a terminal", async () => {
    await addWork();
    const printed = await profile(["env", "work"]);
    assert.match(printed.out, /^export CLAUDE_CONFIG_DIR="[^"]+profiles\/work\/home"$/mu);
    assert.match(printed.out, /^export ZCLAUDE_PROFILE="work"$/mu);
    assert.match(printed.err, /# .*inherits the profile, including editors/u);
    assert.doesNotMatch(printed.out, /#/u, "only the exports go to stdout, so eval is safe");
    assert.match((await rejects(() => profile(["shell", "work"]))).message, /needs an interactive terminal/u);
  });

  it("writes the lines the shell in front of the user can actually evaluate", () => {
    const values = { CLAUDE_CONFIG_DIR: "/p/home", ZCLAUDE_PROFILE: "work" };
    assert.deepEqual(exportLines(values, { platform: "darwin", shell: "/bin/zsh" }), [
      'export CLAUDE_CONFIG_DIR="/p/home"',
      'export ZCLAUDE_PROFILE="work"',
    ]);
    assert.deepEqual(exportLines(values, { platform: "win32", shell: "" }), [
      '$env:CLAUDE_CONFIG_DIR = "/p/home"',
      '$env:ZCLAUDE_PROFILE = "work"',
    ]);
    assert.deepEqual(
      exportLines({ ZCLAUDE_PROFILE: "work" }, { platform: "win32", shell: "C:\\Program Files\\Git\\bin\\bash.exe" }),
      ['export ZCLAUDE_PROFILE="work"'],
      "a POSIX shell on Windows still wants export",
    );
  });

  it("doctor is quiet when everything is in order", async () => {
    await addWork();
    const result = await profile(["doctor"]);
    assert.equal(result.value, 0);
    assert.match(result.err, /Checked 1 profile\. Nothing looks wrong\./u);
  });

  it("doctor reports a pinned shell, inherited credentials and a Z.ai profile with no key", async () => {
    await profile(["add", "glm"], { provider: "zai" });
    env.CLAUDE_CONFIG_DIR = "/somewhere/else";
    env.ANTHROPIC_API_KEY = "sk-ant-inherited";
    const result = await profile(["doctor"]);
    assert.match(result.err, /This shell exports CLAUDE_CONFIG_DIR=\/somewhere\/else/u);
    assert.match(result.err, /default Claude Code login is unreachable/u);
    assert.match(result.err, /ANTHROPIC_API_KEY is set in this shell/u);
    assert.match(result.err, /glm: no Z\.ai key stored/u);
  });

  // One address can hold two accounts: a company seat and a personal
  // subscription are separate organisations with separate quotas. Two profiles
  // signed in to the *same* one are a mistake, and the only sign of it is two
  // rows of identical numbers, which reads as a fault in the numbers.
  it("spots two profiles signed in to one account, and keeps two real accounts apart", async () => {
    const seat = {
      accountUuid: "uuid-1",
      emailAddress: "me@x.y",
      organizationUuid: "org-acme",
      organizationName: "Acme",
    };
    const personal = { ...seat, organizationUuid: "org-personal", organizationName: "me@x.y's Organization" };
    for (const [name, account] of [
      ["work", seat],
      ["spare", personal],
    ]) {
      await profile(["add", name], { provider: "anthropic", share: "none" });
      const record = await getRegistered(name, env);
      await writeFile(join(record.dir, ".claude.json"), JSON.stringify({ oauthAccount: account }));
    }

    // Same address, two organisations: two accounts, and nothing to report.
    const apart = await profile(["doctor"]);
    assert.doesNotMatch(apart.err, /the same account/u);
    const listedApart = JSON.parse((await profile(["list"], { json: true })).out).filter((row) => !row.builtin);
    assert.deepEqual(
      listedApart.map((row) => row.sameAccountAs),
      [[], []],
    );

    // Now put the second one in the first one's organisation, which is what a
    // sign-in that picked the wrong organisation leaves behind.
    const spare = await getRegistered("spare", env);
    await writeFile(join(spare.dir, ".claude.json"), JSON.stringify({ oauthAccount: seat }));

    const together = await profile(["doctor"]);
    assert.match(together.err, /spare and work are signed in to the same account/u);
    assert.match(together.err, /pick the other organisation/u);

    const listed = JSON.parse((await profile(["list"], { json: true })).out).filter((row) => !row.builtin);
    assert.deepEqual(Object.fromEntries(listed.map((row) => [row.name, row.sameAccountAs])), {
      spare: ["work"],
      work: ["spare"],
    });
    assert.match((await profile(["list"])).out, /the same account as spare, so both rows report one quota/u);
  });

  it("doctor reports a deleted directory without trying to repair it", async () => {
    await addWork();
    const record = await getRegistered("work", env);
    await rm(record.dir, { recursive: true, force: true });
    const result = await profile(["doctor"]);
    assert.match(result.err, /is gone/u);
    assert.match(result.err, /An empty directory at the same path would reuse the old credential/u);
    assert.ok(await getRegistered("work", env), "the profile is reported, never silently dropped");
  });

  it("doctor spots a share a real file blocks, and --fix relinks it once the local copy is gone", async () => {
    await addWork();
    const record = await getRegistered("work", env);
    const shared = join(record.dir, "skills");
    await rm(shared);
    await writeFile(shared, "local copy\n");

    const found = await profile(["doctor"]);
    assert.match(found.err, /skills stopped being shared/u);
    const blocked = await profile(["doctor"], { fix: true });
    assert.match(blocked.err, /skills hold local copies/u);
    assert.equal(await readFile(shared, "utf8"), "local copy\n", "--fix never destroys the local copy");

    await rm(shared);
    const fixed = await profile(["doctor"], { fix: true });
    assert.match(fixed.err, /Relinked/u);
    assert.equal((await stat(shared)).isDirectory(), true);
    assert.match((await profile(["doctor"])).err, /Nothing looks wrong/u);
  });

  it("doctor --fix folds a detached history.jsonl into the shared one rather than refusing", async () => {
    await addWork();
    const record = await getRegistered("work", env);
    const shared = join(record.dir, "history.jsonl");
    await rm(shared);
    await writeFile(shared, '{"display":"local copy"}\n');
    assert.match((await profile(["doctor"])).err, /history\.jsonl stopped being shared/u);
    const fixed = await profile(["doctor"], { fix: true });
    assert.match(fixed.err, /Relinked/u);
    assert.doesNotMatch(fixed.err, /hold local copies/u);
    assert.match(await readFile(shared, "utf8"), /local copy/u, "the line is reachable through the link");
    assert.equal((await lstat(shared)).isSymbolicLink(), true);
  });

  // What `zclaude self uninstall` calls: the profile directories go with
  // ~/.zclaude, but the credentials live outside it.
  it("forgets every profile's credentials when zclaude is being removed", async () => {
    await addWork();
    await profile(["add", "glm"], { provider: "zai" });
    await saveCredential(
      { apiKey: "0123456789abcdef0123.ABCDEFGHIJKLMNOPQRSTUV", email: "z@x.y" },
      { env, platform: "linux", profile: "glm" },
    );
    assert.ok(await loadCredential({ env, platform: "linux", profile: "glm" }));

    const result = await forgetAllProfiles(env, { platform: "linux" });
    assert.deepEqual(result.profiles, ["glm", "work"]);
    assert.deepEqual(result.forgotten, ["glm (Z.ai key)"]);
    assert.equal(await loadCredential({ env, platform: "linux", profile: "glm" }), null);
  });

  it("on macOS removes each Claude login item and each Z.ai key from the Keychain it is given", async () => {
    await addWork();
    await profile(["add", "glm"], { provider: "zai" });
    const record = await getRegistered("work", env);
    const asked = [];
    const held = new Set([claudeCredentialService(record.dir), "zclaude"]);
    // A Keychain holding one item per service: the first delete finds it, the next does not.
    const security = async (args) => {
      const service = args[args.indexOf("-s") + 1];
      asked.push(service);
      return { code: held.delete(service) ? 0 : 44, stdout: "", stderr: "" };
    };
    const result = await forgetAllProfiles({ ...env, ZCLAUDE_NO_KEYCHAIN: "" }, { platform: "darwin", security });
    assert.ok(asked.includes(claudeCredentialService(record.dir)), "the work login was asked for by its service");
    assert.ok(asked.includes("zclaude"), "the Z.ai key too");
    assert.deepEqual(
      result.forgotten.toSorted((a, b) => a.localeCompare(b)),
      ["glm (Z.ai key)", `work (${claudeCredentialService(record.dir)})`],
    );
  });

  it("with ZCLAUDE_NO_KEYCHAIN never reaches the Keychain, which belongs to the user and not to HOME", async () => {
    await addWork();
    const reached = [];
    const security = async (args) => {
      reached.push(args);
      return { code: 44, stdout: "", stderr: "" };
    };
    const result = await forgetAllProfiles(env, { platform: "darwin", security });
    assert.deepEqual(reached, [], "the Keychain was never asked");
    assert.deepEqual(result.forgotten, []);
  });

  it("warns when a launch has to recreate a directory that was deleted", async () => {
    await addWork();
    const record = await getRegistered("work", env);
    await rm(record.dir, { recursive: true, force: true });
    const result = await profile(["env", "work"]);
    assert.match(result.err, /its directory was missing and has been recreated/u);
    assert.match(result.err, /an earlier login for it may still apply/u);
  });

  it("treats a corrupt registry as no profiles rather than failing the command", async () => {
    await addWork();
    await writeFile(join(env.ZCLAUDE_HOME, "profiles.json"), "{not json");
    const result = await profile(["list"]);
    assert.match(result.err, /is not valid JSON/u);
    assert.match(result.err, /No profiles yet/u);
  });

  it("creates a usable profile on a machine with no Claude Code setup at all", async () => {
    await rm(join(home.dir, ".claude"), { recursive: true, force: true });
    const created = await profile(["add", "fresh"], { provider: "anthropic", share: "all" });
    assert.match(created.err, /Created "fresh"/u);
    assert.doesNotMatch(created.err, /error|failed/iu, "nothing to share is not a problem");
    const record = await getRegistered("fresh", env);
    const seeded = JSON.parse(await readFile(join(record.dir, ".claude.json"), "utf8"));
    assert.equal(seeded.hasCompletedOnboarding, true);
  });

  it("leaves an existing file in place rather than turning it into a share", async () => {
    await addWork();
    const record = await getRegistered("work", env);
    await rm(join(record.dir, "agents"), { recursive: true, force: true });
    await mkdir(join(record.dir, "agents"), { recursive: true });
    await writeFile(join(record.dir, "agents", "own.md"), "mine\n");
    const result = await profile(["show", "work"], { json: true });
    assert.deepEqual(JSON.parse(result.out).detachedShares, ["agents"]);
    assert.equal(await readFile(join(record.dir, "agents", "own.md"), "utf8"), "mine\n");
  });

  it("keeps a share pointing at the original when the link is already correct", async () => {
    await addWork();
    const record = await getRegistered("work", env);
    await writeFile(join(home.dir, ".claude", "agents", "second.md"), "later\n");
    await profile(["doctor"], { fix: true });
    assert.equal(await readFile(join(record.dir, "agents", "second.md"), "utf8"), "later\n");
  });

  it("replaces a share that points somewhere else", async () => {
    await addWork();
    const record = await getRegistered("work", env);
    const link = join(record.dir, "agents");
    await rm(link);
    await symlink(join(home.dir, "elsewhere"), link);
    await profile(["doctor"], { fix: true });
    assert.equal(await readFile(join(link, "reviewer.md"), "utf8"), "agent\n");
  });
  // The default login is the one slot zclaude does not own. Anything can sign it
  // in to another account, so rows are tied to the account it holds and a change
  // is noticed, not absorbed.
  describe("the default login and the accounts behind it", () => {
    const seat = {
      accountUuid: "uuid-1",
      emailAddress: "me@x.y",
      organizationUuid: "org-acme",
      organizationName: "Acme",
    };
    const other = {
      accountUuid: "uuid-2",
      emailAddress: "you@x.y",
      organizationUuid: "org-you",
      organizationName: "You",
    };
    const signDefault = (account) =>
      writeFile(join(home.dir, ".claude.json"), JSON.stringify({ oauthAccount: account }));
    const signProfile = async (name, account) => {
      const record = await getRegistered(name, env);
      await writeFile(join(record.dir, ".claude.json"), JSON.stringify({ oauthAccount: account }));
    };
    const rowsOf = async () => JSON.parse((await profile(["list"], { json: true })).out);
    const defaultRow = async () => (await rowsOf()).find((row) => row.builtin);

    it("gives every row the key of the account it holds, and none to a signed-out profile", async () => {
      await profile(["add", "work"], { provider: "anthropic", share: "none" });
      await profile(["add", "fresh"], { provider: "anthropic", share: "none" });
      await signProfile("work", seat);
      await signDefault(other);
      const rows = Object.fromEntries((await rowsOf()).map((row) => [row.name, row]));
      assert.equal(rows.work.accountKey, "uuid-1/org-acme");
      assert.equal(rows.claude.accountKey, "uuid-2/org-you");
      assert.equal(rows.fresh.accountKey, "slot:fresh");
    });

    it("says the default login and a profile are one account, from both sides", async () => {
      await profile(["add", "work"], { provider: "anthropic", share: "none" });
      await signProfile("work", seat);
      await signDefault(other);
      let rows = Object.fromEntries((await rowsOf()).map((row) => [row.name, row]));
      assert.deepEqual(rows.claude.sameAccountAs, []);
      assert.deepEqual(rows.work.sameAccountAs, []);

      await signDefault(seat);
      rows = Object.fromEntries((await rowsOf()).map((row) => [row.name, row]));
      assert.deepEqual(rows.claude.sameAccountAs, ["work"]);
      assert.deepEqual(rows.work.sameAccountAs, ["claude"]);
      assert.equal(rows.claude.accountKey, rows.work.accountKey);
      assert.match((await profile(["list"])).out, /the same account as (work|claude), so both rows report one quota/u);
    });

    it("records the first identity silently, with no previous account", async () => {
      await signDefault(seat);
      const row = await defaultRow();
      assert.equal(row.previous, null);
      assert.equal(row.since, null);
      const text = await profile(["list"]);
      assert.doesNotMatch(text.out, /signed in outside zclaude/u);
      assert.deepEqual(
        { key: (await readState(env)).defaultLogin.key, previous: (await readState(env)).defaultLogin.previous },
        { key: "uuid-1/org-acme", previous: null },
      );
    });

    it("stays quiet while the account is unchanged, however often it is listed", async () => {
      await signDefault(seat);
      await defaultRow();
      const stored = (await readState(env)).defaultLogin;
      for (let index = 0; index < 3; index += 1) {
        const row = await defaultRow();
        assert.equal(row.previous, null);
      }
      assert.deepEqual((await readState(env)).defaultLogin, stored, "nothing was rewritten");
    });

    it("reports when it changed and what it was, and keeps saying so until it changes again", async () => {
      await signDefault(seat);
      await defaultRow();
      await signDefault(other);
      const changed = await defaultRow();
      assert.equal(changed.previous, "me@x.y · Acme");
      assert.match(changed.since, /^\d{4}-\d{2}-\d{2}T/u);
      assert.equal(changed.accountKey, "uuid-2/org-you");

      const text = await profile(["list"]);
      assert.match(text.out, /signed in outside zclaude at \d{4}-.*; was me@x\.y · Acme/u);
      assert.equal((await defaultRow()).since, changed.since, "the same change is reported with the same time");

      await signDefault(seat);
      const back = await defaultRow();
      assert.equal(back.previous, "you@x.y · You");
    });

    it("notices the slot being signed out, and what it held", async () => {
      await signDefault(seat);
      await defaultRow();
      await rm(join(home.dir, ".claude.json"));
      const out = await defaultRow();
      assert.equal(out.previous, "me@x.y · Acme");
      assert.equal(out.accountKey, "slot:claude");
    });
  });
});
