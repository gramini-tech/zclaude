// The `zclaude setup renewal` and `zclaude self renew` command surface. The schedulers and the Keychain are
// faked, so nothing here installs a real timer or reads a real credential.

import assert from "node:assert/strict";
import { chmod, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, it } from "node:test";

import { claudeCredentialService } from "../src/profiles/keychain-name.js";
import { putRegistered } from "../src/profiles/registry.js";
import {
  installRenewal,
  removeRenewal,
  renewalStatus,
  renewCommand,
  refreshRenewal,
  renewNow,
  scheduleProblems,
} from "../src/renew-commands.js";
import { agentPath } from "../src/renew/schedule.js";
import { captureOutput, tempHome } from "./helpers.js";

const SOON = Date.now() + 60_000;

const credential = (who, expiresAt = SOON) =>
  JSON.stringify({
    claudeAiOauth: {
      accessToken: `sk-ant-oat-${who}`,
      refreshToken: `sk-ant-ort-${who}`,
      expiresAt,
      refreshTokenExpiresAt: Date.now() + 30 * 86_400_000,
      subscriptionType: "team",
    },
  });

const capture = captureOutput;

/** A launchctl that records rather than schedules. */
async function fakeLaunchctl(home) {
  const bin = join(home.dir, "fake-bin");
  const calls = join(home.dir, "launchctl.txt");
  await mkdir(bin, { recursive: true });
  await writeFile(join(bin, "launchctl"), `#!/bin/sh\necho "$*" >> "${calls}"\nexit 0\n`);
  await chmod(join(bin, "launchctl"), 0o755);
  return { bin, calls };
}

async function setup({ profiles = {} } = {}) {
  const home = await tempHome();
  const tools = await fakeLaunchctl(home);
  const env = {
    HOME: home.dir,
    ZCLAUDE_HOME: join(home.dir, ".zclaude"),
    USER: "tester",
    NO_COLOR: "1",
    PATH: `${tools.bin}:/usr/bin:/bin`,
  };
  const items = new Map();
  for (const [name, expiresAt] of Object.entries(profiles)) {
    const dir = join(home.dir, ".zclaude", "profiles", name, "home");
    await mkdir(dir, { recursive: true });
    await putRegistered({ name, provider: "anthropic", dir }, env);
    items.set(claudeCredentialService(dir), credential(name, expiresAt));
  }
  const security = async (args, { stdinText } = {}) => {
    const at = (flag) => args[args.indexOf(flag) + 1];
    if (args[0] === "find-generic-password") {
      const found = items.get(at("-s"));
      return found === undefined ? { code: 44, stdout: "", stderr: "" } : { code: 0, stdout: `${found}\n`, stderr: "" };
    }
    if (args[0] === "-i") {
      // A write that does not store is caught by the read-back, so the fake
      // has to actually store.
      const service = stdinText.match(/-s "([^"]+)"/u)[1];
      items.set(service, Buffer.from(stdinText.match(/-X ([\da-f]+)/u)[1], "hex").toString("utf8"));
    }
    return { code: 0, stdout: "", stderr: "" };
  };
  return { home, env, items, security };
}

const grant = async () => Response.json({ access_token: "new-access", expires_in: 3600 });

describe("zclaude setup renewal and self renew", () => {
  const HANDLERS = { install: installRenewal, status: renewalStatus, remove: removeRenewal, run: renewNow };
  const renew = (verb, { env, security, options = {}, platform = "darwin" }) =>
    capture(() => HANDLERS[verb]({ options: { args: [], ...options }, env, security, fetchImpl: grant, platform }));

  it("reports that nothing is scheduled yet", async () => {
    const { home, env, security } = await setup();
    try {
      const result = await renew("status", { env, security });
      assert.match(result.out, /schedule\s+not scheduled/u);
      assert.match(result.out, /last run\s+never/u);
    } finally {
      await home.cleanup();
    }
  });

  it("declines to schedule anything when there is nothing to keep alive", async () => {
    const { home, env, security } = await setup();
    try {
      const result = await renew("install", { env, security });
      assert.match(result.err, /no Anthropic profiles to keep alive yet/u);
      assert.match(result.err, /--force to schedule it anyway/u);
    } finally {
      await home.cleanup();
    }
  });

  it("schedules, reports and unschedules", async () => {
    const { home, env, security } = await setup({ profiles: { work: SOON } });
    try {
      const installed = await renew("install", { env, security });
      assert.match(installed.err, /Scheduled with launchd/u);
      assert.match(installed.err, /every 6 hours/u);

      const reported = await renew("status", { env, security });
      assert.match(reported.out, /schedule\s+launchd/u);
      assert.match(reported.out, new RegExp(agentPath(env).replaceAll(/[/.]/gu, "\\$&"), "u"));

      const removed = await renew("remove", { env, security });
      assert.match(removed.err, /Removed: .*com\.zclaude\.renew\.[0-9a-f]{8}\.plist/u);
      assert.match((await renew("remove", { env, security })).err, /Nothing was scheduled/u);
    } finally {
      await home.cleanup();
    }
  });

  it("an install or update rewrites a schedule an older zclaude wrote, and leaves a current one", async () => {
    const { home, env, security } = await setup({ profiles: { work: SOON } });
    try {
      assert.equal((await refreshRenewal({ env, platform: "darwin" })).state, "absent", "nothing is added");
      await renew("install", { env, security });
      assert.equal((await refreshRenewal({ env, platform: "darwin" })).state, "current");
      // What 0.5.9 and earlier wrote: the entry alone, so launchd's bare PATH could not find node.
      const old = (await readFile(agentPath(env), "utf8")).replace(/<string>[^<]*node<\/string>\s*/u, "");
      await writeFile(agentPath(env), old);
      assert.match((await renew("status", { env, security })).err, /not this installation's command/u);
      assert.equal((await refreshRenewal({ env, platform: "darwin" })).state, "rewritten");
      assert.ok((await readFile(agentPath(env), "utf8")).includes(`<string>${renewCommand(env)[0]}</string>`));
    } finally {
      await home.cleanup();
    }
  });

  it("keeps a long profile name a column apart from its state", async () => {
    const { home, env, security } = await setup({ profiles: { "hoomanely-alt": Date.now() + 8 * 3_600_000 } });
    try {
      await renew("run", { env, security });
      assert.match((await renew("status", { env, security })).out, /^hoomanely-alt {2,}fresh/mu);
    } finally {
      await home.cleanup();
    }
  });

  it("runs, and prints a line for every profile", async () => {
    const { home, env, security } = await setup({ profiles: { soon: SOON, later: Date.now() + 8 * 3_600_000 } });
    try {
      const result = await renew("run", { env, security });
      assert.match(result.out, /later\s+still fresh for 8\.0h/u);
      assert.match(result.out, /soon\s+renewed/u);

      const after = await renew("status", { env, security });
      assert.match(after.out, /last run\s+20\d\d-/u, "the run is recorded for the next status");
      assert.match(after.out, /rotation\s+your account keeps the same refresh token/u);
    } finally {
      await home.cleanup();
    }
  });

  it("answers in JSON, without carrying a token", async () => {
    const { home, env, security } = await setup({ profiles: { soon: SOON } });
    try {
      const result = await renew("run", { env, security, options: { json: true } });
      const payload = JSON.parse(result.out);
      assert.equal(payload.results[0].state_, "renewed");
      assert.doesNotMatch(result.out, /sk-ant/u);
    } finally {
      await home.cleanup();
    }
  });
});

describe("what is wrong with a schedule", () => {
  const HOUR = 3_600_000;
  const now = Date.parse("2026-12-20T09:00:00Z");
  const env = { HOME: "/h", ZCLAUDE_HOME: "/h/.zclaude", PATH: "/usr/bin:/bin" };

  it("nothing, for this installation's command that ran recently", () => {
    const schedule = { installed: true, command: renewCommand(env) };
    assert.deepEqual(scheduleProblems(schedule, { lastRun: new Date(now - 5 * HOUR).toISOString() }, { env, now }), []);
  });

  it("names a command an older zclaude wrote: the entry alone, leaning on PATH for Node", () => {
    const schedule = { installed: true, command: ["/h/.zclaude/app/bin/zclaude.js", "self", "renew"] };
    const [problem] = scheduleProblems(schedule, { lastRun: new Date(now - HOUR).toISOString() }, { env, now });
    assert.match(problem, /not this installation's command.*zclaude setup renewal/u);
  });

  it("says so when the job has not run for two intervals, and where its log is", () => {
    const schedule = { installed: true, command: renewCommand(env) };
    const [problem] = scheduleProblems(schedule, { lastRun: "2026-09-21T14:33:50.025Z" }, { env, now });
    assert.match(problem, /has not run since 2026-09-21.*\/h\/\.zclaude\/logs\/renew\.log/u);
    const scheduled = (hoursAgo) => ({ ...schedule, since: new Date(now - hoursAgo * HOUR).toISOString() });
    assert.equal(scheduleProblems(scheduled(13), { lastRun: null }, { env, now }).length, 1, "never run in 13 h");
    assert.deepEqual(scheduleProblems(scheduled(1), { lastRun: null }, { env, now }), [], "scheduled an hour ago");
  });

  it("nothing when nothing is scheduled", () => {
    assert.deepEqual(scheduleProblems({ installed: false }, { lastRun: null }, { env, now }), []);
  });
});
