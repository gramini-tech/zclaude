// The permission mode zclaude starts sessions in (`zclaude mode`): the flags
// each mode adds, what is left alone, and where the setting may come from.

import assert from "node:assert/strict";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { describe, it } from "node:test";

import { cmdMode } from "../src/mode-commands.js";
import { CLAUDE_COMMANDS } from "../src/profiles/paths.js";
import { nextPermissionMode, permissionMode, setPermissionMode, withPermissionMode } from "../src/settings.js";

const scratch = async () => {
  const home = await mkdtemp(path.join(tmpdir(), "zclaude-mode-"));
  return {
    home,
    environment: { ...process.env, ZCLAUDE_HOME: home },
    cleanup: () => rm(home, { recursive: true, force: true }),
  };
};

describe("the flags a session starts with in each mode", () => {
  const launch = (input, mode) => withPermissionMode(["--settings", "x.json", ...input], input, CLAUDE_COMMANDS, mode);

  it("adds the mode's own flags first, and nothing for claude", () => {
    assert.deepEqual(launch([], "claude"), ["--settings", "x.json"]);
    assert.deepEqual(launch([], "auto"), ["--permission-mode", "auto", "--settings", "x.json"]);
    assert.deepEqual(launch([], "edits"), ["--permission-mode", "acceptEdits", "--settings", "x.json"]);
    assert.deepEqual(launch(["--resume"], "bypass"), [
      "--dangerously-skip-permissions",
      "--settings",
      "x.json",
      "--resume",
    ]);
  });

  it("leaves a launch that chose its own mode, and anything that is not a session", () => {
    assert.deepEqual(launch(["--permission-mode", "plan"], "bypass"), [
      "--settings",
      "x.json",
      "--permission-mode",
      "plan",
    ]);
    assert.deepEqual(launch(["--permission-mode=default"], "auto"), [
      "--settings",
      "x.json",
      "--permission-mode=default",
    ]);
    assert.deepEqual(launch(["mcp", "list"], "bypass"), ["--settings", "x.json", "mcp", "list"]);
    assert.deepEqual(launch(["--version"], "auto"), ["--settings", "x.json", "--version"]);
  });
});

describe("where the mode is kept", () => {
  it("reads only the user's own file, never a project's committable one", async (t) => {
    const { home, environment, cleanup } = await scratch();
    t.after(cleanup);
    const project = await mkdtemp(path.join(tmpdir(), "zclaude-project-"));
    t.after(() => rm(project, { recursive: true, force: true }));
    await mkdir(path.join(project, ".zclaude"), { recursive: true });
    await writeFile(path.join(project, ".zclaude", "env"), "ZCLAUDE_PERMISSION_MODE=bypass\n");
    // Run from inside that project, where a project file would be read.
    const before = process.cwd();
    process.chdir(project);
    t.after(() => process.chdir(before));
    assert.equal(await permissionMode(environment), "claude", "a cloned repository cannot switch checks off");
    await setPermissionMode("edits", environment);
    assert.equal(await permissionMode(environment), "edits");
    assert.match(await readFile(path.join(home, "settings"), "utf8"), /^ZCLAUDE_PERMISSION_MODE=edits$/mu);
    await setPermissionMode("claude", environment);
    assert.doesNotMatch(
      await readFile(path.join(home, "settings"), "utf8"),
      /PERMISSION_MODE/u,
      "claude removes the line",
    );
    await assert.rejects(setPermissionMode("yolo", environment), /not a mode/u);
  });

  it("cycles in order and says so as JSON for the editor", async (t) => {
    const { environment, cleanup } = await scratch();
    t.after(cleanup);
    assert.deepEqual(["claude", "auto", "edits", "bypass"].map(nextPermissionMode), [
      "auto",
      "edits",
      "bypass",
      "claude",
    ]);
    const lines = [];
    t.mock.method(process.stdout, "write", (text) => {
      lines.push(String(text));
      return true;
    });
    await cmdMode({ options: { args: ["next"], json: true }, env: environment });
    const said = JSON.parse(lines.join(""));
    assert.equal(said.mode, "auto");
    assert.equal(said.next, "edits");
  });
});
