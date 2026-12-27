// Settings, Sync and Updates against a fake daemon: what each page reads, what
// each button sends (method, path, body, CSRF header) and which ones ask first.

import assert from "node:assert/strict";
import test from "node:test";

import { approvalLine, BYPASS_QUESTION, lockLine } from "../rust/assets/app/shell.js";
import { RESTART_QUESTION, SHIMS_OFF_QUESTION } from "../rust/assets/app/pages/settings.js";
import { approveQuestion, denyQuestion, offQuestion } from "../rust/assets/app/pages/sync.js";
import { updateQuestion } from "../rust/assets/app/pages/updates.js";
import { buttonNamed, read } from "./console-dom.js";
import { alphabetical, boot, daemon, installFakeDocument, NOW, settled } from "./console-world.js";

installFakeDocument();

const HEADERS = { "content-type": "application/json", "x-cdeck-csrf": "csrf-value" };
const reads = (world) => world.reads().toSorted(alphabetical);

const RENEWAL = {
  schedule: { installed: true, mechanism: "launchd", loaded: true, current: true, since: "2026-12-20T09:00:00.000Z" },
  lastRun: "2026-12-21T01:00:00.000Z",
  results: {},
  quarantined: { side: "refresh refused" },
  problems: [],
};

function settingsWorld() {
  const world = daemon();
  Object.assign(world.answers, {
    setup: { services: [], renewal: RENEWAL },
    "setup/shims": { installed: true, dir: "/z/bin", wrapper: "/z/bin/claude", onPath: false },
    "setup/editor": {
      extension: "gramini-labs.cdeck",
      packaged: "0.17.0",
      editors: [{ id: "code", label: "VS Code", bin: "/usr/local/bin/code", state: "installed" }],
    },
    "setup/listen": { listen: "all" },
  });
  return world;
}

test("settings reads the mode, the kill switch, the schedule, the shims, the listening and (after the page) the editors", async () => {
  const world = settingsWorld();
  const { app, main } = boot(world, { hash: "#settings" });
  await app.start();
  await settled();
  assert.deepEqual(reads(world), [
    "/devices",
    "/mode",
    "/overview",
    "/setup",
    "/setup/editor",
    "/setup/listen",
    "/setup/shims",
  ]);
  const text = read(main);
  assert.match(text, /^Settings Permission mode/u);
  assert.match(text, /Kill switch/u);
  assert.match(
    text,
    /The daemon renews your logins every hour\. For when it is down there is a job of launchd since .*\. Last run .* Quarantined side/u,
  );
  assert.match(
    text,
    /Shims shims installed .* Folder \/z\/bin Wrapper \/z\/bin\/claude On PATH no: open a new terminal/u,
  );
  assert.match(text, /Editor item .* VS Code installed \/usr\/local\/bin\/code/u);
  assert.match(text, /Network .* Listen on/u);
  assert.match(text, /set on the Router page/u);
});

test("each setting's button sends its write with the CSRF header, and a removal asks first", async () => {
  const world = settingsWorld();
  world.answers["PUT setup/listen"] = { listen: "local", applies: "when the daemon restarts" };
  const questions = [];
  const { app, main } = boot(world, {
    hash: "#settings",
    confirm: (question) => {
      questions.push(question);
      return true;
    },
  });
  await app.start();
  await settled();
  const sent = () => world.writes().map((call) => `${call.method} ${call.path}`);

  buttonNamed(main, "Install again").click();
  await settled();
  buttonNamed(main, "Renew now").click();
  await settled();
  assert.deepEqual(sent(), ["POST setup/renewal", "POST renew"]);
  assert.deepEqual(world.writes()[0].headers, HEADERS);
  assert.match(read(main), /Renewal ran\./u);

  const removals = ["Remove", "Remove", "Remove"].map(
    (_, at) => main.byTag("button").filter((one) => one.textContent === "Remove")[at],
  );
  for (const one of removals) {
    one.click();
    await settled();
  }
  assert.deepEqual(sent().slice(2), ["DELETE setup/renewal", "DELETE setup/shims", "DELETE setup/editor"]);
  assert.equal(questions.length, 3);
  assert.ok(questions.includes(SHIMS_OFF_QUESTION));

  const choice = main.byTag("select").find((one) => one.value === "all");
  choice.value = "local";
  choice.dispatch("change");
  buttonNamed(main, "Save").click();
  await settled();
  const put = world.writes().at(-1);
  assert.equal(put.method, "PUT");
  assert.equal(put.path, "setup/listen");
  assert.deepEqual(put.body, { listen: "local" });
  assert.deepEqual(put.headers, HEADERS);
  assert.match(read(main), /Listening on this machine only from the next restart\./u);

  buttonNamed(main, "Restart the daemon").click();
  await settled();
  assert.equal(questions.at(-1), RESTART_QUESTION);
  assert.equal(world.writes().at(-1).path, "setup/restart");
});

test("a removal that is declined sends nothing, and bypass mode is asked about by name", async () => {
  const world = settingsWorld();
  const asked = [];
  const { app, main } = boot(world, {
    hash: "#settings",
    confirm: (question) => {
      asked.push(question);
      return false;
    },
  });
  await app.start();
  await settled();
  main
    .byTag("button")
    .filter((one) => one.textContent === "Remove")[1]
    .click();
  const mode = main.byTag("select").find((one) => one.value === "claude");
  mode.value = "bypass";
  mode.dispatch("change");
  buttonNamed(main, "Set mode").click();
  await settled();
  assert.deepEqual(asked, [SHIMS_OFF_QUESTION, BYPASS_QUESTION]);
  assert.equal(world.writes().length, 0);
});

test("sync shows the machine, the requests and the others; approving and denying ask first, naming the machine", async () => {
  const world = daemon();
  const request = { machine: "m-2", label: "Mini", code: "4821", at: NOW, requestId: "r-9" };
  world.answers.sync = {
    enabled: true,
    state: "on",
    email: "me@example.com",
    machine: { id: "m-1", label: "Studio" },
    lastSync: NOW,
    lastError: null,
    keys: 12,
    pending: [],
    conflicts: [],
    machines: [{ machine: "m-3", label: "Laptop" }],
  };
  world.answers["sync/requests"] = [request];
  world.answers["POST sync/approve"] = { result: "granted", machine: "m-2", label: "Mini" };
  world.answers["POST sync/deny"] = { removed: true };
  world.answers["POST sync/now"] = { applied: 2, pushed: 3 };
  world.answers["POST sync/off"] = { off: true };
  const questions = [];
  const { app, main } = boot(world, {
    hash: "#sync",
    confirm: (question) => {
      questions.push(question);
      return true;
    },
  });
  await app.start();
  assert.deepEqual(reads(world), ["/sync", "/sync/requests"]);
  const text = read(main);
  assert.match(text, /^Sync sync on This machine Machine Studio Signed in as me@example\.com State on/u);
  assert.match(text, /Keys applied 12/u);
  assert.match(text, /Join requests Machine Code Asked Mini 4821 .* Approve Deny/u);
  assert.match(text, /Other machines Name Machine Last seen Laptop m-3/u);

  buttonNamed(main, "Approve").click();
  await settled();
  assert.equal(questions[0], approveQuestion(request));
  assert.match(questions[0], /^Approve "Mini" showing the code 4821\?/u);
  const approve = world.writes()[0];
  assert.equal(approve.path, "sync/approve");
  assert.deepEqual(approve.body, { name: "m-2", requestId: "r-9" });
  assert.deepEqual(approve.headers, HEADERS);
  assert.match(read(main), /Approved Mini: it now has the vault key\./u);

  buttonNamed(main, "Deny").click();
  await settled();
  assert.equal(questions[1], denyQuestion(request));
  assert.deepEqual(world.writes()[1].body, { name: "m-2" });

  buttonNamed(main, "Sync now").click();
  await settled();
  assert.deepEqual(world.writes()[2].body, {});
  assert.match(read(main), /Synced: 2 applied, 3 sent\./u);

  buttonNamed(main, "Turn sync off").click();
  await settled();
  assert.equal(questions[2], offQuestion("Studio"));
  assert.deepEqual(world.writes()[3].body, { yes: true });
});

test("sync that is off says how to turn it on and asks for no requests; a refused request read is said", async () => {
  const world = daemon();
  world.answers.sync = { enabled: false, state: "off", machine: { label: "Studio" }, lastError: null };
  const { app, main } = boot(world, { hash: "#sync" });
  await app.start();
  assert.deepEqual(reads(world), ["/sync"], "a machine that does not sync has no join requests to read");
  assert.match(read(main), /Sync is off on this machine\. Turning it on signs in with Google .* cdeck sync on/u);
  assert.equal(main.byTag("button").length, 0);

  world.answers.sync = { enabled: true, state: "on", machine: { label: "Studio" }, machines: [] };
  world.refuse["GET sync/requests"] = [500, { error: "Drive did not answer." }];
  await app.store.handle({ kind: "sync" });
  assert.match(read(main), /Drive did not answer\./u);
});

test("approval answers are worded, and a lock's end is a clock time", () => {
  const request = { machine: "m-2", label: "Mini" };
  assert.equal(approvalLine({ result: "expired" }, request), "Mini's request expired: it has to ask again.");
  assert.equal(approvalLine({ result: "nobody" }, request), "No machine is waiting to join.");
  assert.match(approvalLine({ result: "other" }, request), /answered other/u);
  assert.equal(lockLine("work", { until: null }), "work is locked until you unlock it.");
  assert.match(lockLine("work", { until: NOW }), /^work is locked until \d\d:\d\d\.$/u);
});

test("updates shows the version and the doctor after the page; an update asks first, naming both versions, and says the daemon restarts", async () => {
  const world = daemon();
  const self = {
    version: "0.7.0",
    latest: "0.8.0",
    updateAvailable: true,
    install: { kind: "managed", path: "/z/bin/cdeck" },
    platform: "macos-aarch64",
    home: "/z",
  };
  world.answers.self = self;
  world.answers["self?check=1"] = { ...self, latest: "0.9.0" };
  world.answers["self/doctor"] = {
    ok: true,
    checks: [
      { name: "binary", status: "ok", detail: "/z/bin/cdeck" },
      { name: "home", status: "warn", detail: "/z is readable by other users", hint: "chmod 700 it" },
    ],
  };
  world.answers["POST self/update"] = { outcome: "updated", from: "0.7.0", to: "0.8.0", restart: "scheduled" };
  const questions = [];
  const { app, main } = boot(world, {
    hash: "#updates",
    confirm: (question) => {
      questions.push(question);
      return true;
    },
  });
  await app.start();
  assert.match(read(main), /Doctor Running the checks/u, "the page is drawn before the doctor answers");
  await settled();
  assert.deepEqual(reads(world), ["/self", "/self/doctor"]);
  const text = read(main);
  assert.match(text, /update 0\.8\.0 available/u);
  assert.match(text, /Version 0\.7\.0 Latest release 0\.8\.0 Installed as managed/u);
  assert.match(text, /warn home \/z is readable by other users chmod 700 it/u);

  buttonNamed(main, "Check for updates").click();
  await settled();
  assert.ok(world.reads().includes("/self?check=1"));
  assert.match(read(main), /Asked the release feed\./u);
  assert.match(read(main), /Latest release 0\.9\.0/u);

  buttonNamed(main, "Update now").click();
  await settled();
  assert.deepEqual(questions, [updateQuestion({ version: "0.7.0", latest: "0.9.0" })]);
  const update = world.writes()[0];
  assert.equal(update.path, "self/update");
  assert.deepEqual(update.headers, HEADERS);
  assert.match(
    read(main),
    /Updated 0\.7\.0 to 0\.8\.0\. The daemon is restarting: open this page again with `cdeck open`\./u,
  );
});

test("an update that leaves a hand-started daemon on the old version says so, promising no restart", async () => {
  const world = daemon();
  world.answers.self = {
    version: "0.7.0",
    latest: "0.8.0",
    updateAvailable: true,
    install: { kind: "managed", path: "/z/bin/cdeck" },
    platform: "macos-aarch64",
    home: "/z",
  };
  world.answers["self/doctor"] = { checks: [] };
  world.answers["POST self/update"] = { outcome: "updated", from: "0.7.0", to: "0.8.0", restart: "manual" };
  const { app, main } = boot(world, { hash: "#updates", confirm: () => true });
  await app.start();
  await settled();
  buttonNamed(main, "Update now").click();
  await settled();
  assert.doesNotMatch(read(main), /is restarting/u);
  assert.match(
    read(main),
    /Updated 0\.7\.0 to 0\.8\.0\. The daemon was started by hand and still runs 0\.7\.0: stop it and run `cdeck router serve` again\./u,
  );
});

test("update now is off when nothing is newer, and a routed request does not re-read a page that shows no traffic", async () => {
  const world = daemon();
  world.answers.self = { version: "0.7.0", latest: "0.7.0", updateAvailable: false, install: { kind: "checkout" } };
  world.answers["self/doctor"] = { checks: [] };
  const { app, main } = boot(world, { hash: "#updates" });
  await app.start();
  await settled();
  assert.equal(buttonNamed(main, "Update now").disabled, true);
  assert.match(read(main), /This is a source build/u);
  const before = world.calls.length;
  await app.store.handle({ kind: "request" });
  assert.equal(world.calls.length, before, "traffic is not this page's business");
  await app.store.handle({ kind: "self" });
  assert.ok(world.calls.length > before, "a change it shows is");
});
