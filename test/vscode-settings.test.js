import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import {
  isOurWrapper,
  pointEditorsAt,
  userSettingsPath,
  withWrapper,
  WRAPPER_SETTING,
} from "../src/vscode/settings.js";
import { tempHome } from "./helpers.js";

const OURS = "/Users/me/.zclaude/bin/claude-vscode-wrapper";

describe("the wrapper setting in an editor's user settings", () => {
  it("adds the key and keeps every comment, trailing comma and other key", () => {
    const text = '{\n    // my theme\n    "workbench.colorTheme": "Dark", // keep\n    "a": [1, 2],\n}\n';
    const { text: next, outcome } = withWrapper(text, OURS);
    assert.equal(outcome, "set");
    assert.match(next, /\/\/ my theme/u);
    assert.match(next, /\/\/ keep/u);
    assert.match(next, /"workbench\.colorTheme": "Dark"/u);
    assert.match(next, new RegExp(`\\n    "${WRAPPER_SETTING.replaceAll(".", "\\.")}": "${OURS}"`, "u"));
  });

  it("changes nothing when ours is already there, and replaces an older zclaude's", () => {
    const set = withWrapper("{}", OURS).text;
    assert.deepEqual(withWrapper(set, OURS), { text: set, outcome: "unchanged" });
    const moved = withWrapper(set.replace(OURS, "/old/.zclaude/bin/claude-vscode-wrapper"), OURS);
    assert.equal(moved.outcome, "set");
    assert.ok(moved.text.includes(OURS));
  });

  it("never touches a wrapper somebody else set", () => {
    const theirs = `{ "${WRAPPER_SETTING}": "/usr/local/bin/devcontainer-claude" }`;
    assert.deepEqual(withWrapper(theirs, OURS), { text: theirs, outcome: "foreign" });
    assert.deepEqual(withWrapper(theirs, null), { text: theirs, outcome: "foreign" });
  });

  it("removes only its own key, and says when there was nothing to remove", () => {
    const text = `{\n  // keep me\n  "x": 1,\n  "${WRAPPER_SETTING}": "${OURS}"\n}\n`;
    const { text: next, outcome } = withWrapper(text, null);
    assert.equal(outcome, "removed");
    assert.doesNotMatch(next, /claudeProcessWrapper/u);
    assert.match(next, /\/\/ keep me/u);
    assert.equal(withWrapper('{ "x": 1 }', null).outcome, "unchanged");
  });

  it("starts an empty or missing file as an object", () => {
    assert.equal(withWrapper("", OURS).outcome, "set");
    assert.match(withWrapper("  \n", OURS).text, /claudeProcessWrapper/u);
  });

  it("matches tab indentation", () => {
    const { text } = withWrapper('{\n\t"x": 1\n}\n', OURS);
    assert.match(text, /\n\t"claudeCode\.claudeProcessWrapper"/u);
  });

  it("knows its own wrapper by name only", () => {
    assert.equal(isOurWrapper(OURS), true);
    assert.equal(isOurWrapper("/x/claude"), false);
    assert.equal(isOurWrapper(null), false);
  });

  it("finds each platform's user settings file", () => {
    const editor = { dataDir: "Code" };
    assert.equal(
      userSettingsPath(editor, { env: { HOME: "/h" }, platform: "darwin" }),
      "/h/Library/Application Support/Code/User/settings.json",
    );
    assert.equal(
      userSettingsPath(editor, { env: { HOME: "/h" }, platform: "linux" }),
      "/h/.config/Code/User/settings.json",
    );
    assert.equal(
      userSettingsPath(editor, { env: { HOME: "/h", XDG_CONFIG_HOME: "/x" }, platform: "linux" }),
      "/x/Code/User/settings.json",
    );
    assert.equal(
      userSettingsPath(editor, { env: { HOME: "/h", APPDATA: "/a" }, platform: "win32" }),
      join("/a", "Code", "User", "settings.json"),
    );
  });
});

describe("pointing the installed editors at the wrapper", () => {
  let home;
  before(async () => {
    home = await tempHome();
  });
  after(() => home.cleanup());

  it("writes only editors whose settings folder exists, and takes it out again", async () => {
    const env = { HOME: home.dir };
    const code = join(home.dir, ".config", "Code", "User");
    await mkdir(code, { recursive: true });
    await writeFile(join(code, "settings.json"), '{\n  // mine\n  "editor.fontSize": 13\n}\n');
    const cursor = join(home.dir, ".config", "Cursor", "User");
    await mkdir(cursor, { recursive: true });

    const set = await pointEditorsAt(OURS, { env, platform: "linux" });
    assert.deepEqual(
      set.map((one) => [one.label, one.outcome]),
      [
        ["VS Code", "set"],
        ["Cursor", "set"],
      ],
      "editors that are not installed are not given a settings file",
    );
    const written = await readFile(join(code, "settings.json"), "utf8");
    assert.match(written, /\/\/ mine/u);
    assert.match(written, /claude-vscode-wrapper/u);
    assert.match(await readFile(join(cursor, "settings.json"), "utf8"), /claude-vscode-wrapper/u);

    const again = await pointEditorsAt(OURS, { env, platform: "linux" });
    assert.ok(again.every((one) => one.outcome === "unchanged"));

    const removed = await pointEditorsAt(null, { env, platform: "linux" });
    assert.ok(removed.every((one) => one.outcome === "removed"));
    const back = await readFile(join(code, "settings.json"), "utf8");
    assert.doesNotMatch(back, /claudeProcessWrapper/u);
    assert.match(back, /\/\/ mine/u);
  });
});
