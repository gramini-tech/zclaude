// Writes the goldens the launch crate is tested against through the Node
// version's own writers (shimScript, shellTable), never assembled by hand.
// Run from the repository root: node rust/goldens/launch-writers.mjs
import { mkdir, writeFile } from "node:fs/promises";

import { shimScript } from "../../legacy/node/src/global.js";
import { shellTable } from "../../legacy/node/src/launch-table.js";

const out = new URL("launch/", import.meta.url).pathname;
await mkdir(out, { recursive: true });

const base = { node: "/opt/node/bin/node", entry: "/opt/zclaude/bin/zclaude.js", runner: "/opt/zclaude/zclaude" };
const table = "/h/.zclaude/launch.env";
const off = "/h/.zclaude/off";
await writeFile(`${out}shim-claude.sh`, shimScript({ ...base, wrapper: false, table, off }));
await writeFile(`${out}shim-wrapper.sh`, shimScript({ ...base, wrapper: true }));
await writeFile(`${out}shim-wrapper-off.sh`, shimScript({ ...base, wrapper: true, off }));

const input = {
  claude: "/Users/u/.local/bin/claude",
  active: "work",
  autoPick: { name: "gramini", at: 1_766_221_200_000 },
  pins: [
    { dir: "/Users/u/work", account: "auto" },
    { dir: "/Users/u/work/deep/it's", account: "gramini" },
  ],
  profiles: [
    {
      name: "work",
      dir: "/Users/u/.zclaude/profiles/work/home",
      settings: "/Users/u/.zclaude/profiles/work/session-settings-abc.json",
    },
    // eslint-disable-next-line unicorn/no-null -- shellTable's contract is `settings: string | null` (src/launch-table.js): no session settings is null
    { name: "gramini", dir: "/Users/u/.zclaude/profiles/gramini/home", settings: null },
  ],
  router: { url: "http://127.0.0.1:34317", port: "34317", token: "zcr_exampletokenexampletoken", pid: 4242 },
  extra: { ZCLAUDE_NO_BANNER: "1", "BAD-NAME": "x", QUOTED: "it's here" },
};
await writeFile(`${out}table-routed.env`, shellTable(input));
// eslint-disable-next-line unicorn/no-null -- routing off and no `auto` pick standing are null in shellTable's contract (src/launch-table.js), not absent fields
await writeFile(`${out}table-plain.env`, shellTable({ ...input, router: null, autoPick: null, pins: [], extra: {} }));
console.log("launch goldens written to", out);
