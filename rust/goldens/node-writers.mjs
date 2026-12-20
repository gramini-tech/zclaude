// Writes the goldens the Rust crates are tested against, through the Node
// version's own writers (never assembled by hand), into a scratch home.
// Run from the repository root: node rust/goldens/node-writers.mjs
import { copyFile, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";

const out = new URL("../crates/zclaude-core/tests/goldens/", import.meta.url).pathname;
const home = await mkdtemp(path.join(tmpdir(), "zclaude-goldens-"));
const environment = { ...process.env, ZCLAUDE_HOME: home };
const { putRegistered } = await import("../../src/profiles/registry.js");

try {
  await putRegistered(
    {
      name: "gramini",
      provider: "anthropic",
      dir: "/Users/u/.zclaude/profiles/gramini/home",
      share: { history: false },
      account: {
        accountUuid: "a-1",
        organizationUuid: "o-1",
        email: "me@example.com",
        organization: "Example Inc",
        boundAt: "2026-12-01T00:00:00.000Z",
      },
    },
    environment,
  );
  await putRegistered(
    { name: "chinese", provider: "zai", label: "GLM", dir: "/Users/u/.zclaude/profiles/chinese/home" },
    environment,
  );
  await putRegistered(
    {
      name: "ml",
      provider: "vllm",
      // A local server on the LAN is plain HTTP; the registry keeps the URL as given.
      // eslint-disable-next-line sonarjs/no-clear-text-protocols, unicorn/prefer-https
      url: "http://ml.example.lan:8003/",
      network: "vpn",
      model: { id: " qwen-local ", contextWindow: 131_072, tools: true },
      equivalent: "haiku",
    },
    environment,
  );
  await putRegistered({ name: "2", provider: "anthropic", dir: "/srv/two/./home/" }, environment);
  await copyFile(path.join(home, "profiles.json"), path.join(out, "profiles.json"));
  console.log(`wrote ${path.join(out, "profiles.json")}`);
} finally {
  await rm(home, { recursive: true, force: true });
}
