// Keeping a conversation where its prompt cache is: lifetimes and persistence.
// The key itself and the LRU bound are covered in router-server.test.js.

import assert from "node:assert/strict";
import { mkdir, readFile, stat, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { describe, it } from "node:test";

import { cacheTtlOf, createAffinity, DEFAULT_TTL_MS } from "../src/router/affinity.js";
import { tempHome } from "./helpers.js";

const NOW = 1_800_000_000_000;
const MINUTE = 60_000;
const HOUR = 3_600_000;
const convo = (text = "hi") => ({ systemText: "cwd: /r", toolNames: ["Read"], firstUserText: text });

describe("how long a request's cache lives", () => {
  const mark = (ttl) => ({ type: "ephemeral", ...(ttl && { ttl }) });

  it("is five minutes when no breakpoint names a lifetime", () => {
    assert.equal(cacheTtlOf(null), DEFAULT_TTL_MS);
    assert.equal(cacheTtlOf({}), DEFAULT_TTL_MS);
    assert.equal(cacheTtlOf({ system: [{ type: "text", text: "x", cache_control: mark() }] }), DEFAULT_TTL_MS);
    assert.equal(cacheTtlOf({ system: [{ type: "text", text: "x", cache_control: mark("5m") }] }), DEFAULT_TTL_MS);
  });

  it("is an hour when a breakpoint anywhere asks for one", () => {
    const hour = { type: "text", text: "x", cache_control: mark("1h") };
    assert.equal(cacheTtlOf({ system: [hour] }), HOUR);
    assert.equal(cacheTtlOf({ tools: [{ name: "t", cache_control: mark("1h") }] }), HOUR);
    assert.equal(cacheTtlOf({ messages: [{ role: "user", content: [hour] }] }), HOUR);
  });

  it("finds a breakpoint nested in a tool result's content", () => {
    const nested = {
      role: "user",
      content: [
        { type: "tool_result", tool_use_id: "t", content: [{ type: "text", text: "x", cache_control: mark("1h") }] },
      ],
    };
    assert.equal(cacheTtlOf({ messages: [nested] }), HOUR);
  });

  it("copes with string content and non-array fields", () => {
    const plain = { system: "plain", tools: "no", messages: [{ role: "user", content: "text" }] };
    assert.equal(cacheTtlOf(plain), DEFAULT_TTL_MS);
  });
});

describe("a binding's own lifetime", () => {
  it("gives each binding the lifetime it was bound with", () => {
    const affinity = createAffinity();
    affinity.bind(convo("short"), "a", NOW);
    affinity.bind(convo("long"), "b", NOW, HOUR);
    assert.equal(affinity.get(convo("short"), NOW + 6 * MINUTE), null);
    assert.equal(affinity.get(convo("long"), NOW + 59 * MINUTE), "b");
    assert.equal(affinity.get(convo("long"), NOW + 61 * MINUTE), null);
  });

  it("restarts the clock on a rebind, as a cache read slides Anthropic's window", () => {
    const affinity = createAffinity();
    affinity.bind(convo(), "a", NOW);
    affinity.bind(convo(), "a", NOW + 4 * MINUTE);
    assert.equal(affinity.get(convo(), NOW + 8 * MINUTE), "a");
  });

  it("forgets one that expired", () => {
    const affinity = createAffinity();
    affinity.bind(convo(), "a", NOW);
    assert.equal(affinity.get(convo(), NOW + DEFAULT_TTL_MS + 1), null);
    assert.equal(affinity.size(), 0);
  });

  it("is switched off by enabled false, and never binds nothing", () => {
    const off = createAffinity({ enabled: false });
    off.bind(convo(), "a", NOW);
    assert.equal(off.get(convo(), NOW), null);
    const on = createAffinity();
    on.bind(convo(), null, NOW);
    assert.equal(on.size(), 0);
  });

  it("takes new settings while it runs: off stops lookups at once, a new lifetime applies to new bindings", () => {
    const affinity = createAffinity();
    affinity.bind(convo("before"), "a", NOW);
    affinity.configure({ ttlMs: HOUR });
    affinity.bind(convo("after"), "b", NOW);
    assert.equal(
      affinity.get(convo("before"), NOW + 6 * MINUTE),
      null,
      "a binding keeps the lifetime it was made with",
    );
    assert.equal(affinity.get(convo("after"), NOW + 59 * MINUTE), "b");
    affinity.configure({ enabled: false });
    assert.equal(affinity.get(convo("after"), NOW + MINUTE), null);
    affinity.configure({ enabled: true, ttlMs: -5 });
    assert.equal(affinity.get(convo("after"), NOW + MINUTE), "b", "on again, and a nonsense lifetime is ignored");
    affinity.configure(undefined);
  });

  it("releases a conversation and keeps others apart", () => {
    const affinity = createAffinity();
    affinity.bind(convo("one"), "a", NOW);
    affinity.bind(convo("two"), "b", NOW);
    affinity.release(convo("one"));
    assert.equal(affinity.get(convo("one"), NOW), null);
    assert.equal(affinity.get(convo("two"), NOW), "b");
  });
});

describe("persisting across a restart", () => {
  async function inTemp(run) {
    const home = await tempHome();
    try {
      await run(join(home.dir, "state", "affinity.json"));
    } finally {
      await home.cleanup();
    }
  }

  it("saves what is bound and a new affinity loads it with each binding's lifetime", async () => {
    await inTemp(async (file) => {
      const before = createAffinity({ file });
      before.bind(convo("short"), "vllm", NOW);
      before.bind(convo("long"), "spark", NOW, HOUR);
      await before.save();

      const after = createAffinity({ file });
      assert.equal(await after.load(NOW + MINUTE), 2);
      assert.equal(after.get(convo("short"), NOW + 2 * MINUTE), "vllm");
      assert.equal(after.get(convo("long"), NOW + 30 * MINUTE), "spark");
      assert.equal(after.get(convo("short"), NOW + 6 * MINUTE), null);
    });
  });

  it("writes the file readable by its owner only", async () => {
    await inTemp(async (file) => {
      const affinity = createAffinity({ file });
      affinity.bind(convo(), "a", NOW);
      await affinity.save();
      assert.equal((await stat(file)).mode & 0o777, 0o600);
    });
  });

  it("drops what expired while the router was down", async () => {
    await inTemp(async (file) => {
      const before = createAffinity({ file });
      before.bind(convo("short"), "a", NOW);
      before.bind(convo("long"), "b", NOW, HOUR);
      await before.save();
      const after = createAffinity({ file });
      assert.equal(await after.load(NOW + 10 * MINUTE), 1);
      assert.equal(after.get(convo("long"), NOW + 10 * MINUTE), "b");
    });
  });

  it("starts empty from a missing, torn or foreign file, and skips bad entries", async () => {
    await inTemp(async (file) => {
      assert.equal(await createAffinity({ file }).load(NOW), 0);
      await mkdir(dirname(file), { recursive: true });
      await writeFile(file, '[["k",{"target":"a","at":');
      assert.equal(await createAffinity({ file }).load(NOW), 0);
      await writeFile(file, JSON.stringify({ not: "an array" }));
      assert.equal(await createAffinity({ file }).load(NOW), 0);
      const mixed = [
        ["k", { at: NOW }],
        [5, { target: "a", at: NOW }],
        ["ok", { target: "a", at: NOW }],
      ];
      await writeFile(file, JSON.stringify(mixed));
      assert.equal(await createAffinity({ file }).load(NOW), 1);
    });
  });

  it("does nothing without a file, and writes nothing when nothing changed", async () => {
    assert.equal(await createAffinity().load(NOW), 0);
    await assert.doesNotReject(createAffinity().save());
    await inTemp(async (file) => {
      await createAffinity({ file }).save();
      await assert.rejects(readFile(file));
    });
  });
});
