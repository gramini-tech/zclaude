// The one router for the machine, kept running by the operating system
// (daemon.js). Every routed session, in every terminal and editor window, talks
// to this router, so its affinity (which conversation's cache is on which
// account or model) is one map, and its log is one log. A router that finds
// routing off and nothing served for a while exits 0 (`router serve`), after
// the open sessions have moved off it at their next turn boundaries, and stays
// down until routing is turned on again.

import { defineService } from "../daemon.js";

const ROUTER = defineService({
  label: "com.zclaude.router",
  unit: "zclaude-router.service",
  description: "zclaude router: one router for every Claude Code session on this machine",
  args: ["router", "serve"],
  logName: "router.log",
  // A 2 MB young generation keeps RSS near the live set (measured in
  // tmp/audit/report-router.md: 213-246 MB with V8's default, about 155 MB with
  // this, same latency). The old generation is left at V8's default on purpose:
  // the router takes request bodies up to limits.bodyBytes (64 MB), held as a
  // buffer, a string and a parsed object at once, and a cap below that would
  // kill the process mid-stream and cut every routed session together.
  nodeFlags: ["--max-semi-space-size=2"],
});

export const {
  label: LABEL,
  agentPath,
  unitPath,
  command: serveCommand,
  plistFor,
  unitFor,
  install: installDaemon,
  refresh: refreshDaemon,
  start: startDaemon,
  uninstall: uninstallDaemon,
} = ROUTER;
