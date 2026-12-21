// The sync watcher as a service the operating system keeps running
// (../daemon.js), on every machine where sync is on, whatever else zclaude is
// doing there. It runs `zclaude sync watch`, which exits 0 when sync is turned
// off, and the service then stays down until the next `zclaude sync on`
// installs it again.

import { defineService } from "../daemon.js";

export const SYNC_SERVICE = defineService({
  label: "com.zclaude.sync",
  unit: "zclaude-sync.service",
  description: "zclaude sync: keeps this machine's profiles in step with your other machines",
  args: ["sync", "watch"],
  logName: "sync.log",
  // It holds no connection anyone is waiting on, so an update restarts it onto the new code.
  restartOnUpdate: true,
});
