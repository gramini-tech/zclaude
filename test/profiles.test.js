import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { BUILTIN_PROFILES, findProfile, getProfile, listProfiles, takeProfileArgument } from "../src/profiles.js";
import { putRegistered } from "../src/profiles/registry.js";
import { isolatedEnv, tempHome } from "./helpers.js";

describe("profiles", () => {
  let home;
  let env;
  before(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
    await putRegistered({ name: "work", provider: "anthropic", dir: join(home.dir, "p", "work", "home") }, env);
    await putRegistered({ name: "glm", provider: "zai", dir: join(home.dir, "p", "glm", "home") }, env);
    // A file the old environment-only profiles used. It is not a profile.
    await mkdir(join(env.ZCLAUDE_HOME, "profiles"), { recursive: true });
    await writeFile(join(env.ZCLAUDE_HOME, "profiles", "plain.env"), "FOO=bar\n");
  });
  after(() => home.cleanup());

  it("lists the two built-ins first, then every registered profile and nothing else", async () => {
    const profiles = await listProfiles(env);
    assert.deepEqual(
      profiles.map((p) => p.id),
      ["auto", "claude", "glm", "work"],
    );
    const glm = profiles.find((p) => p.id === "glm");
    assert.equal(glm.zai, true);
    assert.equal(glm.description, "Z.ai GLM Coding Plan");
    const work = profiles.find((p) => p.id === "work");
    assert.equal(work.zai, false);
    assert.equal(work.configDir, join(home.dir, "p", "work", "home"));
  });

  it("returns the built-ins when nothing is registered", async () => {
    const profiles = await listProfiles(isolatedEnv(join(home.dir, "nothing")));
    assert.deepEqual(
      profiles.map((p) => p.id),
      BUILTIN_PROFILES.map((p) => p.id),
    );
    assert.ok(
      profiles.some((profile) => profile.meta),
      "Auto is always offered",
    );
    assert.ok(
      profiles.every((profile) => !profile.zai),
      "there is no built-in Z.ai entry",
    );
  });

  it("getProfile finds by id", async () => {
    assert.equal((await getProfile("claude", env)).builtin, true);
    assert.equal((await getProfile("glm", env)).builtin, false);
    assert.equal(await getProfile("missing", env), null);
  });
});

describe("naming a profile as the first argument", () => {
  const profiles = [{ id: "claude" }, { id: "zai" }, { id: "work" }, { id: "glm-2" }];

  it("takes a name that exists and hands the rest to claude", () => {
    assert.deepEqual(takeProfileArgument(["work", "-p", "hi"], profiles, "linux"), {
      profile: "work",
      args: ["-p", "hi"],
    });
    assert.deepEqual(takeProfileArgument(["zai"], profiles, "linux"), { profile: "zai", args: [] });
    assert.deepEqual(
      takeProfileArgument(["glm-2", "--", "--help"], profiles, "linux"),
      { profile: "glm-2", args: ["--help"] },
      "the separator has done its job once the name is taken",
    );
  });

  it("leaves claude's own arguments alone", () => {
    for (const args of [["mcp", "list"], ["-p", "hi"], ["--continue"], ["auth", "status"], []]) {
      assert.deepEqual(takeProfileArgument(args, profiles, "linux"), { profile: null, args });
    }
  });

  it("folds case only where the filesystem does", () => {
    assert.equal(takeProfileArgument(["Work"], profiles, "darwin").profile, "work");
    assert.equal(takeProfileArgument(["Work"], profiles, "linux").profile, null);
    assert.equal(findProfile(profiles, "WORK", "win32")?.id, "work");
    assert.equal(findProfile(profiles, "missing", "darwin"), null);
    assert.equal(findProfile(profiles, "", "darwin"), null);
  });
});
