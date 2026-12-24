// Writes the service goldens through the Node version's own writers: the launchd
// plists and systemd units for the router, sync and keys services, the renewal
// schedule's plist, units and crontab line, and the scoped names. Nothing is
// loaded, installed or run; the texts are only produced.
// Run from the repository root: node rust/goldens/service-writers.mjs
import { copyFile, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir, userInfo } from "node:os";
import path from "node:path";

const out = new URL("service/", import.meta.url).pathname;
await mkdir(out, { recursive: true });

const { plistFor, unitFor, LABEL: routerLabel } = await import("../../legacy/node/src/router/daemon.js");
const { SYNC_SERVICE } = await import("../../legacy/node/src/sync/service.js");
const { KEYS_SERVICE } = await import("../../legacy/node/src/sync/keys-agent.js");
const schedule = await import("../../legacy/node/src/renew/schedule.js");
const { scopedLabel, scopedUnit, serviceScope } = await import("../../legacy/node/src/os-service.js");

// A scratch zclaude home gets a scope; the account's own ~/.zclaude gets none.
// eslint-disable-next-line sonarjs/publicly-writable-directories -- a path string the name writers put into their texts; nothing is written there
const scratch = { HOME: "/Users/u", ZCLAUDE_HOME: "/tmp/zc-golden/home" };
const own = { HOME: "/Users/u", ZCLAUDE_HOME: path.join(userInfo().homedir, ".zclaude") };
// A space and an ampersand in the binary path exercise XML escaping and systemd quoting.
const plain = ["/Users/u/.zclaude/bin/zclaude"];
const spaced = ["/Users/u/My Apps & Co/zclaude"];
const logs = "/Users/u/.zclaude/logs";
const router = [...plain, "router", "serve"];
const spacedRouter = [...spaced, "router", "serve"];
const routerLogs = { logFile: `${logs}/router.log` };
const sync = SYNC_SERVICE;
const keys = KEYS_SERVICE;
const renew = [...plain, "self", "renew"];
const spacedRenew = [...spaced, "self", "renew"];
const renewLogs = { logDir: logs };
const ownUnits = schedule.unitsFor(renew);

const files = {
  "router.scratch.plist": plistFor(router, { ...routerLogs, env: scratch }),
  "router.own.plist": plistFor(router, { ...routerLogs, env: own }),
  "router.spaced.plist": plistFor(spacedRouter, { ...routerLogs, env: scratch }),
  "router.own.service": unitFor(router),
  "router.spaced.service": unitFor(spacedRouter),

  "sync.scratch.plist": sync.plistFor([...plain, "sync", "watch"], { logFile: `${logs}/sync.log`, env: scratch }),
  "sync.own.service": sync.unitFor([...plain, "sync", "watch"]),
  "keys.own.plist": keys.plistFor([...plain, "sync", "keys"], { logFile: `${logs}/keys.log`, env: own }),
  "keys.own.service": keys.unitFor([...plain, "sync", "keys"]),

  "renew.scratch.plist": schedule.plistFor(renew, { ...renewLogs, env: scratch }),
  "renew.own.plist": schedule.plistFor(renew, { ...renewLogs, env: own }),
  "renew.nolog.plist": schedule.plistFor(renew, { env: own }),
  "renew.spaced.plist": schedule.plistFor(spacedRenew, { ...renewLogs, env: own }),
  "renew.own.service": ownUnits.service,
  "renew.own.timer": ownUnits.timer,
  "renew.spaced.service": schedule.unitsFor(spacedRenew).service,
  "renew.own.cron": `${schedule.cronLine(renew, { env: own })}\n`,
  "renew.scratch.cron": `${schedule.cronLine(renew, { env: scratch })}\n`,
  "renew.spaced.cron": `${schedule.cronLine(spacedRenew, { env: scratch })}\n`,
};

for (const [name, text] of Object.entries(files)) await writeFile(path.join(out, name), text);

const xdg = { ...scratch, XDG_CONFIG_HOME: "/Users/u/.config" };
// eslint-disable-next-line sonarjs/publicly-writable-directories -- a second home path, so the scope is seen to differ from the first
const other = { HOME: "/Users/u", ZCLAUDE_HOME: "/tmp/other" };
const names = {
  scratchScope: serviceScope(scratch),
  ownScope: serviceScope(own),
  routerLabelScratch: routerLabel(scratch),
  routerLabelOwn: routerLabel(own),
  syncLabelScratch: scopedLabel("com.zclaude.sync", scratch),
  keysUnitScratch: scopedUnit("zclaude-keys.service", scratch),
  renewTimerScratch: scopedUnit("zclaude-renew.timer", scratch),
  renewLabelScratch: schedule.LABEL(scratch),
  renewTimerPaths: schedule.timerPaths(xdg),
  syncAgentPath: sync.agentPath(scratch),
  syncUnitPath: sync.unitPath(xdg),
  renewAgentPath: schedule.agentPath(scratch),
  otherScope: serviceScope(other),
};
await writeFile(path.join(out, "names.json"), `${JSON.stringify(names, undefined, 2)}\n`);
process.stdout.write(`wrote ${Object.keys(files).length + 1} goldens into ${out}\n`);

// renew.json, through Node's own writer into a scratch home.
const { writeRenewState } = await import("../../legacy/node/src/renew/state.js");
const scratchHome = await mkdtemp(path.join(tmpdir(), "zclaude-service-goldens-"));
try {
  await writeRenewState(
    {
      lastRun: "2026-12-20T09:00:00.000Z",
      results: {
        work: { state: "renewed", at: "2026-12-20T09:00:00.000Z" },
        play: { state: "quarantined", at: "2026-12-20T09:00:00.000Z" },
      },
      quarantined: {
        play: { fingerprint: "454349e422f05297", at: "2026-12-19T09:00:00.000Z", detail: "invalid_grant" },
      },
      rotates: true,
    },
    { ...process.env, ZCLAUDE_HOME: scratchHome },
  );
  await copyFile(path.join(scratchHome, "renew.json"), path.join(out, "renew.json"));
} finally {
  await rm(scratchHome, { recursive: true, force: true });
}
