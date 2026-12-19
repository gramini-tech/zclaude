// The VS Code extension's own logic: turning zclaude's JSON into a list, and
// finding the binary to ask.
//
// extension/src is CommonJS and imports `vscode`, which only exists inside the
// editor. The two modules under test here deliberately do not import it, so
// they load with a plain require. The third, extension.js, is plumbing over
// these and is exercised by hand in VS Code rather than faked here.

import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { chmod, mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, it } from "node:test";

import { tempHome } from "./helpers.js";

const require = createRequire(import.meta.url);
const items = require("../extension/src/items.js");
const { hoverPanel } = items;
const cli = require("../extension/src/cli.js");

const usage = (fiveHour, weekly, scoped = []) => ({
  state: "ok",
  fiveHour: { pct: fiveHour },
  weekly: { pct: weekly },
  scoped,
});

const DEFAULT_DIR = "/home/me/.claude";
const defaultLogin = (extra = {}) => ({
  name: "claude",
  builtin: true,
  provider: "anthropic",
  dir: DEFAULT_DIR,
  signedIn: true,
  identity: { email: "me@example.com" },
  account: "me@example.com · Acme",
  ...extra,
});
const entry = (name, extra = {}) => ({
  name,
  provider: "anthropic",
  dir: `/home/me/.zclaude/profiles/${name}`,
  signedIn: true,
  account: `${name}@example.com`,
  sameAccountAs: [],
  ...extra,
});
const env = (...pairs) => pairs.map(([name, value]) => ({ name, value }));

describe("which profile a config directory belongs to", () => {
  const entries = [defaultLogin(), entry("work"), entry("home")];

  it("matches a directory to a profile's dir", () => {
    assert.equal(items.profileForDir("/home/me/.zclaude/profiles/home", entries), "home");
  });

  it("ignores a trailing slash, which settings often carry", () => {
    assert.equal(items.profileForDir("/home/me/.zclaude/profiles/work/", entries), "work");
  });

  it("is null for no directory or one zclaude does not know", () => {
    assert.equal(items.profileForDir(null, entries), null);
    assert.equal(items.profileForDir("", entries), null);
    assert.equal(items.profileForDir("/elsewhere", entries), null);
  });

  it("never reports the default login, whatever its dir is set to", () => {
    assert.equal(items.profileForDir(DEFAULT_DIR, entries), null);
  });

  it("reads the CLAUDE_CONFIG_DIR a settings array carries, and ignores one that is empty", () => {
    assert.equal(items.configDirOf(env(["FOO", "1"], ["CLAUDE_CONFIG_DIR", "/d"])), "/d");
    assert.equal(items.configDirOf(env(["CLAUDE_CONFIG_DIR", ""])), null);
    assert.equal(items.configDirOf(env(["FOO", "1"])), null);
    assert.equal(items.configDirOf(undefined), null);
  });
});

describe("which account a folder starts on", () => {
  const accounts = (extra = {}) => ({
    active: "work",
    pins: { "/a": "home", "/a/b": "max", "/z/": "work2" },
    shims: { installed: true },
    ...extra,
  });

  it("gives the folder's pin, and else the machine's active account", () => {
    assert.deepEqual(items.selection(accounts(), "/a"), { account: "home", pinned: true, followed: true });
    assert.deepEqual(items.selection(accounts(), "/elsewhere"), { account: "work", pinned: false, followed: true });
  });

  it("lets the deepest pinned folder win, for the folder itself and anything under it", () => {
    assert.equal(items.selection(accounts(), "/a/b").account, "max");
    assert.equal(items.selection(accounts(), "/a/b/c/d").account, "max");
    assert.equal(items.selection(accounts(), "/a/c").account, "home");
    assert.equal(items.pinFor("/a/b/c", accounts().pins).dir, "/a/b");
  });

  it("does not let a sibling that only shares a prefix match: /ab is not under /a", () => {
    assert.equal(items.pinFor("/ab", accounts().pins), null);
    assert.equal(items.selection(accounts(), "/ab").pinned, false);
  });

  it("ignores a trailing slash on either side", () => {
    assert.equal(items.pinFor("/z", accounts().pins).account, "work2");
    assert.equal(items.pinFor("/a/", accounts().pins).account, "home");
  });

  it("is the active account with no folder open, and the default login with nothing known", () => {
    assert.deepEqual(items.selection(accounts(), null), { account: "work", pinned: false, followed: true });
    assert.equal(items.pinFor(null, accounts().pins), null);
    assert.deepEqual(items.selection(null, "/a"), { account: "claude", pinned: false, followed: false });
    assert.equal(items.selection({ active: "work" }, "/a").followed, false);
  });

  it("reports whether the claude shims are installed, which is what makes editor sessions follow", () => {
    assert.equal(items.selection(accounts({ shims: { installed: false } }), "/a").followed, false);
  });
});

describe("rewriting claudeCode.environmentVariables", () => {
  it("removes only that entry, and returns null when nothing is left", () => {
    assert.deepEqual(items.withoutConfigDir(env(["A", "1"], ["CLAUDE_CONFIG_DIR", "/d"])), env(["A", "1"]));
    assert.equal(items.withoutConfigDir(env(["CLAUDE_CONFIG_DIR", "/d"])), null);
    assert.equal(items.withoutConfigDir(undefined), null);
  });

  it("no longer exports what 0.3 used to write or refuse", () => {
    for (const gone of ["canPin", "zaiRefusal", "withConfigDir", "pinnedProfile"])
      assert.equal(items[gone], undefined, gone);
  });
});

describe("the picker's contents", () => {
  const entries = [defaultLogin(), entry("work"), entry("home")];
  const chosenOf = (account, pinned = false) => ({ account, pinned, followed: true });
  const uses = (rows) => rows.filter((row) => row.action === items.ACTIONS.use);

  it("opens with a separator, then Auto, the default login and each profile, all choosing the machine's account", () => {
    const rows = items.quickPickItems({ entries });
    assert.deepEqual(rows[0], { label: "New sessions start on", kind: -1 });
    assert.equal(rows[1].action, items.ACTIONS.use);
    assert.equal(rows[1].name, items.AUTO);
    assert.match(rows[2].label, /Default login$/u);
    assert.equal(rows[2].name, "claude");
    assert.deepEqual(
      uses(rows).map((row) => row.name),
      ["auto", "claude", "work", "home"],
    );
  });

  it("ticks the default login with nothing chosen, and the chosen account otherwise", () => {
    const unchosen = items.quickPickItems({ entries });
    assert.match(unchosen[2].label, /^\$\(check\) /u);
    const chosen = items.quickPickItems({ entries, chosen: chosenOf("home") });
    assert.match(chosen[2].label, /^\$\(blank\) /u);
    assert.match(chosen[4].label, /^\$\(check\) home$/u);
    assert.equal(chosen[4].here, true);
    assert.equal(chosen[3].description, "work", "with no numbers, the account without its address");
  });

  it("ticks Auto when auto is the account", () => {
    const rows = items.quickPickItems({ entries, chosen: chosenOf("auto") });
    assert.equal(rows[1].label, "$(check) $(sparkle) Auto");
    assert.equal(rows[1].here, true);
    assert.match(rows[2].label, /^\$\(blank\) /u);
    assert.equal(items.quickPickItems({ entries })[1].label, "$(blank) $(sparkle) Auto");
  });

  it("describes Auto from `pick --json`, on one line with no detail", () => {
    const rows = items.quickPickItems({ entries, auto: { profile: "home", reason: "the most room" } });
    assert.equal(rows[1].description, "most room now: home");
    assert.equal(rows[1].detail, undefined);
    assert.equal(items.quickPickItems({ entries })[1].description, "the account with the most room");
  });

  it("closes with a More section: add, remove, refresh and turning zclaude off", () => {
    const rows = items.quickPickItems({ entries });
    const actions = rows.filter((row) => row.kind !== -1).map((row) => row.action);
    assert.deepEqual(actions.slice(-4), [
      items.ACTIONS.add,
      items.ACTIONS.remove,
      items.ACTIONS.refresh,
      items.ACTIONS.off,
    ]);
    assert.deepEqual(
      rows.filter((row) => row.kind === -1).map((row) => row.label),
      ["New sessions start on", "More"],
    );
    assert.doesNotMatch(JSON.stringify(rows), /restore|switch/iu);
  });

  it("shows an account's usage, with a model's own week only once it has been used", () => {
    const rows = items.quickPickItems({
      entries: [
        entry("work", { usage: usage(12.4, 60.6, [{ name: "Fable", pct: 0 }]) }),
        entry("home", { usage: usage(3, 4, [{ name: "Fable", pct: 91 }]) }),
      ],
    });
    assert.equal(rows.find((one) => one.name === "work").description, "5h 12% · wk 61%");
    assert.equal(rows.find((one) => one.name === "home").description, "5h 3% · wk 4% · Fable 91%");
  });

  it("offers a sync row only when a sync status is given: set up when off, sync now when on", () => {
    assert.ok(items.quickPickItems({ entries }).every((row) => !/sync/iu.test(row.label)));
    const off = items.quickPickItems({ entries, sync: { enabled: false } }).find((row) => /sync/iu.test(row.label));
    assert.equal(off.label, "$(cloud) Set up sync…");
    assert.equal(off.action, items.ACTIONS.syncOn);
    const on = items.quickPickItems({ entries, sync: { enabled: true } }).find((row) => /sync/iu.test(row.label));
    assert.equal(on.label, "$(cloud) Sync now");
    assert.equal(on.action, items.ACTIONS.syncNow);
  });

  it("offers to sign in another machine only while sync is on and another machine syncs", () => {
    const row = (sync) => items.quickPickItems({ entries, sync }).find((one) => one.action === items.ACTIONS.syncLogin);
    assert.equal(row({ enabled: false, machines: [{ machine: "m", label: "mini" }] }), undefined);
    assert.equal(row({ enabled: true, machines: [] }), undefined);
    assert.equal(
      row({ enabled: true, machines: [{ machine: "m", label: "mini" }] }).label,
      "$(device-desktop) Sign in another machine…",
    );
  });

  it("offers them even with no accounts at all, so a first one can be added", () => {
    assert.ok(items.quickPickItems({}).some((row) => row.action === items.ACTIONS.add));
  });

  it("offers to pin an open folder that is not pinned", () => {
    const rows = items.quickPickItems({ entries, chosen: chosenOf("work"), folder: "/a" });
    assert.ok(rows.some((row) => row.action === items.ACTIONS.pin));
    assert.ok(rows.every((row) => row.action !== items.ACTIONS.unpin));
  });

  it("offers to unpin a folder that is pinned, and not to pin it again", () => {
    const rows = items.quickPickItems({ entries, chosen: chosenOf("work", true), folder: "/a" });
    assert.ok(rows.some((row) => row.action === items.ACTIONS.unpin));
    assert.ok(rows.every((row) => row.action !== items.ACTIONS.pin));
  });

  it("offers no pin row at all when no folder is open", () => {
    for (const chosen of [chosenOf("work"), chosenOf("work", true)]) {
      const rows = items.quickPickItems({ entries, chosen, folder: null });
      assert.ok(rows.every((row) => row.action !== items.ACTIONS.pin && row.action !== items.ACTIONS.unpin));
    }
  });

  it("does not refuse a Z.ai profile: it is a row like any other, named for what it is", () => {
    const rows = items.quickPickItems({ entries: [entry("chinese", { provider: "zai", account: null })] });
    const row = rows.find((one) => one.name === "chinese");
    assert.equal(row.action, items.ACTIONS.use);
    assert.equal(row.usable, undefined);
    assert.equal(row.detail, undefined);
    assert.equal(row.description, "Z.ai coding plan");
  });

  it("flags a profile whose login is out, so picking it signs it in", () => {
    const rows = items.quickPickItems({ entries: [{ ...entry("work"), usage: { state: "dead" } }] });
    assert.equal(rows.find((one) => one.name === "work").needsSignIn, true);
  });

  it("warns on the row of a profile signed in as someone else, and keeps twin names out of the menu", () => {
    const rows = items.quickPickItems({
      entries: [
        entry("a", { sameAccountAs: ["b"] }),
        entry("c", { binding: { state: "drifted", boundTo: "x", signedInAs: "y" } }),
      ],
    });
    assert.equal(rows.find((one) => one.name === "c").description, "$(warning) signed in as y");
    const twin = rows.find((one) => one.name === "a");
    assert.equal(twin.detail, undefined, "the twin warning lives in the hover's notes now");
    assert.doesNotMatch(twin.description, /same account/u);
  });

  it("says a login that is out needs signing in, in the row's description", () => {
    const rows = items.quickPickItems({ entries: [{ ...entry("work"), usage: { state: "dead" } }] });
    assert.equal(rows.find((one) => one.name === "work").description, "$(key) sign in needed");
  });

  it("does not repeat zclaude's 'signed out' for a Z.ai profile, which has no Anthropic login", () => {
    const rows = items.quickPickItems({ entries: [entry("chinese", { provider: "zai", account: "signed out" })] });
    assert.equal(rows.find((one) => one.name === "chinese").description, "Z.ai coding plan");
  });

  it("puts how busy an account is beside it", () => {
    const rows = items.quickPickItems({
      entries: [entry("work")],
      busy: { work: { working: 1, idle: 0, unknown: 0, total: 1 } },
    });
    assert.match(rows.find((one) => one.name === "work").description, /^work {3}\$\(circle-filled\) 1$/u);
    const waiting = items.quickPickItems({
      entries: [entry("work")],
      busy: { work: { working: 0, idle: 2, unknown: 0, total: 2 } },
    });
    assert.match(waiting.find((one) => one.name === "work").description, /\$\(circle-outline\) 2$/u);
  });

  it("puts the pin rows under a This folder separator, and only with a folder open", () => {
    const labels = (rows) => rows.filter((row) => row.kind === -1).map((row) => row.label);
    assert.ok(labels(items.quickPickItems({ entries, folder: "/a" })).includes("This folder"));
    assert.ok(!labels(items.quickPickItems({ entries })).includes("This folder"));
  });
});

describe("the bar in the hover", () => {
  // VS Code's hover sanitiser lets a span carry a background-colour and little
  // else, so the bar is two coloured spans filled with figure spaces. It is the
  // only way to draw one in the one anchored surface an extension has.
  it("fills in proportion to the number", () => {
    const cells = (text, colour) => (text.match(new RegExp(`${colour};">(\\u{2007}+)`, "u"))?.[1] ?? "").length;
    assert.equal(cells(items.bar(0), "#6e768166"), 5, "nothing spent is an empty track");
    assert.equal(cells(items.bar(50), "#3fb950"), 3);
    assert.equal(cells(items.bar(100), "#f85149"), 5);
  });

  it("shows a cell for anything spent at all, so 5% is not an empty bar", () => {
    assert.match(items.bar(5), /#3fb950;">\u{2007}<\/span>/u);
    assert.match(items.bar(0.4), /#3fb950;">\u{2007}<\/span>/u);
  });

  it("clamps rather than overflowing on a number outside the range", () => {
    assert.equal([...items.bar(140).matchAll(/\u{2007}/gu)].length, 5);
    assert.equal([...items.bar(-5).matchAll(/\u{2007}/gu)].length, 5);
  });

  it("colours by how close the window is to stopping you", () => {
    assert.equal(items.severity(5), "calm");
    assert.equal(items.severity(60), "warn");
    assert.equal(items.severity(92), "critical");
    assert.match(items.bar(92), /#f85149/u);
    assert.match(items.bar(70), /#d29922/u);
  });
});

describe("an account that is already busy", () => {
  it("says how many and whether they are doing anything", () => {
    assert.match(items.busyText({ working: 2, idle: 0, unknown: 0, total: 2 }), /2 running/u);
    assert.match(items.busyText({ working: 1, idle: 0, unknown: 0, total: 1 }), /\brunning\b/u);
    assert.match(items.busyText({ working: 0, idle: 1, unknown: 0, total: 1 }), /\bidle\b/u);
    assert.match(items.busyText({ working: 0, idle: 0, unknown: 3, total: 3 }), /3 open/u);
  });

  it("says nothing about an account nobody is using", () => {
    assert.equal(items.busyText(undefined), "");
    assert.equal(items.busyText({ working: 0, idle: 0, unknown: 0, total: 0 }), "");
  });
});

describe("usage as a line", () => {
  it("says why there are no numbers rather than leaving a blank", () => {
    assert.equal(items.usageText({ state: "unauthorized" }), "sign in to see usage");
    assert.equal(items.usageText({ state: "dead" }), "login expired");
    assert.equal(items.usageText({ state: "throttled" }), "usage rate limited");
    assert.equal(items.usageText({ state: "offline" }), "usage unavailable");
  });

  it("marks cached numbers as cached", () => {
    assert.equal(items.usageText({ ...usage(3, 4), state: "stale" }), "5h 3% · wk 4% (cached)");
  });

  it("rounds, because a percentage with decimals reads as noise", () => {
    assert.equal(items.usageText(usage(12.4, 60.6)), "5h 12% · wk 61%");
  });

  it("is empty when there is nothing to say", () => {
    assert.equal(items.usageText(null), "");
    assert.equal(items.usageText({ state: "ok", fiveHour: null, weekly: null, scoped: [] }), "");
  });
});

describe("which zclaude it needs", () => {
  it("compares versions numerically, not as strings", () => {
    assert.equal(items.compareVersions("0.2.10", "0.2.9"), 1, "0.2.10 is newer than 0.2.9");
    assert.equal(items.compareVersions("0.2.18", "0.2.18"), 0);
    assert.equal(items.compareVersions("0.3", "0.2.99"), 1);
    assert.equal(items.compareVersions("1.0.0", "0.9.9"), 1);
  });

  it("accepts the minimum and anything above it", () => {
    assert.equal(items.isSupported(items.MINIMUM_ZCLAUDE), true);
    assert.equal(items.isSupported("9.9.9"), true);
    assert.equal(items.isSupported("0.3.9"), false, "0.3.x has no `use --json` and no `pin`");
    assert.equal(items.MINIMUM_ZCLAUDE, "0.4.0");
    assert.equal(items.isSupported("0.4.0"), true);
    assert.equal(items.isSupported("0.2.14"), false);
    assert.equal(items.isSupported(null), false);
  });

  it("names the version it found, so the message is actionable", () => {
    assert.match(items.outdatedText("0.2.14"), /zclaude 0\.2\.14 is older than 0\.\d+\.\d+/u);
    assert.match(items.outdatedText(null), /needs zclaude 0\.\d+\.\d+ or newer/u);
  });
  it("marks the status bar and the hover rather than showing a wrong account", () => {
    assert.equal(items.statusBarText({ entries: [defaultLogin()], version: "0.2.14" }), "zc $(warning)");
    assert.match(items.hoverPanel({ version: "0.2.14" }), /older than/u);
    // Without a version the checks stay out of the way, which is what every
    // other caller wants.
    assert.equal(items.statusBarText({ entries: [defaultLogin()] }), "zc me");
  });
});

describe("the status bar", () => {
  const entries = [defaultLogin(), entry("work")];
  const chosenOf = (account, extra = {}) => ({ account, pinned: false, followed: true, ...extra });

  it("names the chosen account, behind the name of the extension", () => {
    assert.equal(items.statusBarText({ entries, chosen: chosenOf("work") }), "zc work");
  });

  it("falls back to the default login's account when it is the one chosen or nothing is", () => {
    const text = items.statusBarText({ entries, chosen: chosenOf("claude") });
    assert.ok(text.startsWith("zc "), `"${text}" does not identify itself`);
    assert.equal(text, "zc me");
    assert.equal(items.statusBarText({ entries, chosen: null }), "zc me");
  });

  it("falls back to 'default' when the default login has no address", () => {
    assert.equal(items.statusBarText({ entries: [defaultLogin({ identity: null })] }), "zc default");
  });

  it("marks a folder's pin, so it can be told from the machine's account", () => {
    assert.equal(items.statusBarText({ entries, chosen: chosenOf("work", { pinned: true }) }), "zc $(pinned) work");
    assert.equal(items.statusBarText({ entries, chosen: chosenOf("claude", { pinned: true }) }), "zc $(pinned) me");
  });

  it("warns when the claude shims are not installed, because editor sessions then ignore the choice", () => {
    assert.equal(items.statusBarText({ entries, chosen: chosenOf("work", { followed: false }) }), "zc work $(warning)");
    assert.equal(
      items.statusBarText({ entries, chosen: chosenOf("work", { followed: false, pinned: true }) }),
      "zc $(pinned) work $(warning)",
    );
  });

  it("shows Auto as its own name", () => {
    assert.equal(items.statusBarText({ entries, chosen: chosenOf("auto") }), "zc auto");
  });

  it("marks a signed-out default login and an old zclaude", () => {
    assert.equal(items.statusBarText({ entries: [defaultLogin({ signedIn: false })] }), "zc $(circle-slash)");
    assert.equal(items.statusBarText({ entries, chosen: chosenOf("work"), version: "0.3.9" }), "zc $(warning)");
  });

  it("is the bare name when nothing is known", () => {
    assert.equal(items.statusBarText(), "zc");
    assert.equal(items.statusBarText({ entries: [] }), "zc");
  });
});

describe("when a window comes back", () => {
  const NOW = Date.parse("2026-09-17T12:00:00Z");
  const at = (ms) => NOW + ms;

  it("counts down in the units that matter at that distance", () => {
    assert.equal(items.countdown(at(30_000), NOW), "now");
    assert.equal(items.countdown(at(45 * 60_000), NOW), "45m");
    assert.equal(items.countdown(at(2 * 3_600_000 + 8 * 60_000), NOW), "2h 8m");
    assert.equal(items.countdown(at(6 * 86_400_000 + 7 * 3_600_000), NOW), "6d 7h");
  });

  it("says nothing about a reset already past, rather than counting down to yesterday", () => {
    assert.equal(items.countdown(at(-60 * 60_000), NOW), "");
    assert.equal(items.countdown(null, NOW), "");
    assert.equal(items.countdown(undefined, NOW), "");
  });

  it("keeps the clocks out of the list, where they would be clipped", () => {
    const pressed = {
      state: "ok",
      fiveHour: { pct: 78, resetsAt: at(2 * 3_600_000) },
      weekly: { pct: 4, resetsAt: at(6 * 86_400_000) },
      scoped: [],
    };
    assert.equal(items.usageText(pressed), "5h 78% · wk 4%");
  });

  it("converts to local time, which is the point of converting at all", () => {
    // Asserted through the formatter rather than against a fixed string: the
    // machine's zone is what it renders in, and a test that pinned one would
    // pass only where it was written.
    const expected = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" }).format(at(3_600_000));
    assert.equal(items.localTime(at(3_600_000), NOW), expected);
    assert.match(items.localTime(at(3 * 86_400_000), NOW), /,/u, "a date further out carries its day");
  });

  it("draws the bar and the clock in the hover, where both fit", () => {
    const text = items.hoverPanel({
      entries: [
        entry("work", {
          usage: { state: "ok", fiveHour: { pct: 78, resetsAt: at(2 * 3_600_000) }, weekly: null, scoped: [] },
        }),
      ],
      version: "9.9.9",
      now: NOW,
    });
    assert.match(text, /background-color:#d29922;/u, "78% is in the warning band");
    assert.match(text, /&nbsp;78%<br><small>2h<\/small>/u);
  });
});

describe("busyByName", () => {
  const rows = [
    { name: "claude", accountKey: "k-me" },
    { name: "work", accountKey: "k-me" },
    { name: "home", accountKey: "k-home" },
  ];
  const counts = (total, working = 0) => ({ total, working });

  it("prefers byAccount, by each row's accountKey, over byProfile", () => {
    const got = items.busyByName(rows, {
      byAccount: [["k-home", counts(4, 1)]],
      byProfile: [["home", counts(9, 9)]],
    });
    assert.deepEqual(got, { home: counts(4, 1) });
  });

  it("falls back to byProfile when byAccount is absent or empty", () => {
    const byProfile = [["work", counts(2, 1)]];
    assert.deepEqual(items.busyByName(rows, { byProfile }), { work: counts(2, 1) });
    assert.deepEqual(items.busyByName(rows, { byAccount: [], byProfile }), { work: counts(2, 1) });
  });

  it("falls back to byProfile for a row with no accountKey", () => {
    const got = items.busyByName([{ name: "work" }], {
      byAccount: [["k-me", counts(5)]],
      byProfile: [["work", counts(1)]],
    });
    assert.deepEqual(got, { work: counts(1) });
  });

  it("shows the same counts on two rows holding one account", () => {
    const got = items.busyByName(rows, { byAccount: [["k-me", counts(3, 2)]] });
    assert.deepEqual(got, { claude: counts(3, 2), work: counts(3, 2) });
  });

  it("does not give a re-signed default login the counts of the account it held before", () => {
    const resigned = [{ name: "claude", accountKey: "k-new" }];
    assert.deepEqual(
      items.busyByName(resigned, { byAccount: [["k-old", counts(3, 3)]], byProfile: [["claude", counts(3, 3)]] }),
      {},
    );
  });

  it("tolerates no answer at all, or a malformed one", () => {
    assert.deepEqual(items.busyByName(rows, null), {});
    assert.deepEqual(items.busyByName(rows, undefined), {});
    assert.deepEqual(items.busyByName(rows, { byAccount: "x", byProfile: 7 }), {});
  });
});

describe("the default login changed outside zclaude", () => {
  const NOW = 1_800_000_000_000;
  const panel = (extra) =>
    items.hoverPanel({ entries: [defaultLogin(extra), entry("work")], version: "9.9.9", now: NOW });

  it("says so, with the previous account and the time, when the default entry has `previous`", () => {
    const since = new Date(NOW - 60_000).toISOString();
    const text = panel({ previous: "old@example.com · Old", since });
    assert.match(text, /\$\(info\) Your default login is now me@example\.com · Acme \(signed in outside zclaude/u);
    assert.match(text, /it was old@example\.com · Old\)\./u);
    const when = items.localTime(Date.parse(since), NOW);
    assert.ok(text.includes(` at ${when};`), "the time of the change");
  });

  it("omits the time when none is known", () => {
    assert.match(panel({ previous: "old@example.com" }), /outside zclaude; it was old@example\.com/u);
  });

  it("is silent when the default entry has no `previous`", () => {
    assert.doesNotMatch(panel({}), /outside zclaude/u);
    assert.doesNotMatch(panel({ previous: null, since: new Date(NOW).toISOString() }), /outside zclaude/u);
  });

  it("ignores a `previous` on a registered profile", () => {
    const text = items.hoverPanel({
      entries: [defaultLogin(), entry("work", { previous: "x@example.com" })],
      version: "9.9.9",
      now: NOW,
    });
    assert.doesNotMatch(text, /outside zclaude/u);
  });

  it("escapes the previous account", () => {
    assert.doesNotMatch(panel({ previous: "<b>x</b>" }), /<b>x<\/b>/u);
  });
});

describe("credits", () => {
  it("shows what is left when the account has them switched on", () => {
    assert.equal(items.creditsText({ enabled: true, remaining: 12.5, currency: "USD" }), "credits $12.50 left");
    assert.equal(items.creditsText({ enabled: true, remaining: 8, currency: "EUR" }), "credits 8.00 EUR left");
    assert.equal(items.creditsText({ enabled: true, remaining: null }), "credits on");
  });

  it("reports running out, and stays quiet about a deliberate off", () => {
    assert.equal(items.creditsText({ enabled: false, reason: "out_of_credits" }), "credits spent");
    assert.equal(items.creditsText({ enabled: false, spendLimitReached: true }), "credit limit reached");
    assert.equal(items.creditsText({ enabled: false, userDisabled: true, reason: null }), "");
    assert.equal(items.creditsText(null), "");
  });
});

describe("the hover panel", () => {
  const PANEL_NOW = 1_800_000_000_000;
  const window = (pct) => ({ pct, resetsAt: PANEL_NOW + 3_600_000 });
  const entries = [
    defaultLogin({ usage: { state: "ok", fiveHour: window(40), weekly: window(10), scoped: [] } }),
    entry("chinese", {
      provider: "zai",
      account: null,
      usage: { state: "ok", fiveHour: window(21), weekly: window(72), scoped: [] },
    }),
    entry("gramini", {
      account: "g@x.com · Gramini",
      usage: { state: "ok", fiveHour: window(66), weekly: window(33), scoped: [{ name: "Fable", ...window(54) }] },
    }),
    entry("max", {
      usage: { state: "ok", fiveHour: window(5), weekly: window(3), scoped: [{ name: "Fable", ...window(4) }] },
    }),
  ];
  const chosenOf = (account, extra = {}) => ({ account, pinned: false, followed: true, ...extra });
  const panel = (extra = {}) =>
    hoverPanel({ entries, chosen: chosenOf("gramini"), busy: {}, version: "9.9.9", now: PANEL_NOW, ...extra });
  const withUsage = (name, usage) => entries.map((one) => (one.name === name ? { ...one, usage } : one));
  const noChoice = { chosen: chosenOf("claude") };

  // The first row of a table is its heading, so the first account is the third piece.
  const rowFor = (text, name) => text.split("<tr>").find((part) => part.includes(`<b>${name}</b>`));

  it("opens with a heading naming the account new sessions start on, and a link to switch", () => {
    const text = panel();
    assert.ok(text.startsWith("#### $(account) gramini\n\n"), text.slice(0, 60));
    assert.match(
      text,
      /new sessions start here, in every window and terminal&nbsp;&nbsp;\[\$\(arrow-swap\) Switch\]\(command:zclaude\.pick\)/u,
    );
    const bare = panel(noChoice);
    assert.ok(bare.startsWith("#### $(account) Default login\n\n"));
    assert.match(bare, /me@example\.com · Acme · new sessions start here, in every window/u);
    const auto = panel({ chosen: chosenOf("auto") });
    assert.ok(auto.startsWith("#### $(sparkle) Auto\n\n"));
    assert.match(auto, /each new session starts on the account with the most room/u);
  });

  it("says when the folder is pinned, with a link to unpin it", () => {
    const text = panel({ chosen: chosenOf("gramini", { pinned: true }) });
    assert.match(text, /\$\(pinned\) this folder is pinned here · \[Unpin\]\(command:zclaude\.unpin\)/u);
    assert.doesNotMatch(text, /new sessions start here/u);
    assert.doesNotMatch(panel(), /zclaude\.unpin/u);
  });

  it("warns, with an install link, when the claude shims are not installed", () => {
    const text = panel({ chosen: chosenOf("gramini", { followed: false }) });
    assert.match(
      text,
      /\$\(warning\) Only `zclaude` launches follow this\. \[Install the shims\]\(command:zclaude\.install\)/u,
    );
    assert.doesNotMatch(panel(), /Install the shims/u);
  });

  it("puts the default login first, named default, with its own usage", () => {
    const text = panel(noChoice);
    const rows = text.split("<tr>").slice(2);
    assert.match(rows[0], /<b>default<\/b>/u);
    assert.match(rows[0], /&nbsp;40%<br><small>1h<\/small>/u);
    assert.match(rows[0], /codicon-check/u, "it is ticked while it is the account");
    assert.doesNotMatch(panel().split("<tr>", 3)[2], /codicon-check/u, "and not ticked while a profile is");
  });

  it("gives the default login no link of its own: Claude Code asks for its sign-in", () => {
    const out = panel({ entries: [defaultLogin({ signedIn: false, usage: { state: "unauthorized" } })], ...noChoice });
    assert.match(out, /sign in to Claude Code/u);
    assert.doesNotMatch(out, /zclaude\.signIn/u);
  });

  it("offers `Use` on every row but the current one, Z.ai profiles included, and no pin link", () => {
    const text = panel();
    assert.match(text, /<a href="command:zclaude\.use\?%5B%22max%22%5D">Use<\/a>/u);
    assert.match(
      text,
      /<a href="command:zclaude\.use\?%5B%22chinese%22%5D">Use<\/a>/u,
      "a Z.ai login is offered like any other",
    );
    assert.doesNotMatch(text, /zclaude\.use\?%5B%22gramini%22%5D/u, "gramini is the current one");
    assert.doesNotMatch(text, /pinHere|useHere|useDefault/u, "pinning moved to the menu; the 0.3 commands are gone");
  });

  it("ticks the current row and leaves its action empty, with a pin icon when the folder's pin put it there", () => {
    const text = panel();
    assert.match(text, /codicon codicon-check"><\/span>&nbsp;<b>gramini<\/b>/u);
    assert.doesNotMatch(rowFor(text, "gramini"), /zclaude\.use|codicon-pinned/u);
    assert.doesNotMatch(text, /in use|pinned here/u);
    const pinned = panel({ chosen: chosenOf("gramini", { pinned: true }) });
    assert.match(rowFor(pinned, "gramini"), /<td><span class="codicon codicon-pinned"><\/span><br>/u);
    assert.doesNotMatch(rowFor(pinned, "max"), /codicon-pinned/u, "only the current row carries the pin");
  });

  it("offers a sign-in on a broken profile login, in place of `Use`", () => {
    const text = panel({ entries: withUsage("max", { state: "dead", fiveHour: null, weekly: null, scoped: [] }) });
    assert.match(text, /login expired/u);
    assert.match(text, /href="command:zclaude\.signIn\?%5B%22max%22%5D">Sign in<\/a>/u);
    assert.doesNotMatch(text, /zclaude\.use\?%5B%22max%22%5D/u);
  });

  it("still offers `use` to an account whose numbers merely failed to arrive", () => {
    const text = panel({ entries: withUsage("max", { state: "offline", fiveHour: null, weekly: null, scoped: [] }) });
    assert.match(text, /zclaude\.use\?%5B%22max%22%5D/u);
    assert.doesNotMatch(text, /zclaude\.signIn/u);
  });

  // One address can hold a company seat and a personal subscription, which are
  // two accounts with two quotas. Two profiles signed in to the same one report
  // one quota, and matching numbers with nothing said about them read as a fault.
  it("says when two profiles are one account, once per pair", () => {
    const twinned = [
      defaultLogin(),
      entry("gramini"),
      entry("hoomanely", { sameAccountAs: ["max"] }),
      entry("max", { sameAccountAs: ["hoomanely"] }),
    ];
    const text = panel({ entries: twinned });
    assert.match(text, /\$\(info\) hoomanely and max are one account: their rows show one quota\./u);
    assert.equal(text.match(/are one account/gu).length, 1);
    assert.match(rowFor(text, "hoomanely"), /<small>= max<\/small>/u);
    assert.match(rowFor(text, "max"), /<small>= hoomanely<\/small>/u);
  });

  it("says when a profile is holding an account it is not for", () => {
    const text = panel({
      entries: [
        defaultLogin(),
        entry("max", { binding: { state: "drifted", boundTo: "me@x.y · personal", signedInAs: "me@x.y · Acme" } }),
      ],
    });
    assert.match(text, /max is for me@x\.y · personal but is signed in as me@x\.y · Acme/u);
    assert.match(text, /wrong account/u);
  });

  it("keeps the organisation under the name when the accounts are different", () => {
    const text = panel({ entries: [entry("max", { account: "a@b.com · Acme" })] });
    assert.match(text, /<b>max<\/b><br><small>Acme<\/small>/u);
    assert.doesNotMatch(text, /<small>a@b\.com · Acme<\/small>/u);
    assert.doesNotMatch(text, /are one account/u);
  });

  it("lays the accounts out as a table with a bar and a reset in every window", () => {
    const text = panel();
    assert.match(text, /<table>/u);
    for (const label of ["5h", "Week", "Fable"]) assert.match(text, new RegExp(`<th>${label}`, "u"));
    assert.doesNotMatch(text, /<th>(?:5 hours|week)/u, "the headings are the short ones");
    assert.match(text, /&nbsp;66%<br><small>1h<\/small>/u);
    const cells = [...text.matchAll(/<td[^>]*>(.*?)<\/td>/gu)].map((match) => match[1]);
    assert.ok(
      cells.every((cell) => (cell.match(/<br>/gu) ?? []).length === 1),
      "every cell is two lines, or the rows do not line up",
    );
    assert.match(text, /<td>–<br>/u, "chinese has no Fable window");
    assert.doesNotMatch(text, /<small>\d+[a-z] \d+[a-z]<\/small>/u, "a plain space there would wrap");
  });

  it("counts sessions in their own column, for the default login too", () => {
    const working = panel({ busy: { max: { total: 2, working: 1 } } });
    assert.match(rowFor(working, "max"), /<td><span class="codicon codicon-circle-filled"><\/span>&nbsp;2<br>/u);
    const waiting = panel({ busy: { claude: { total: 1, working: 0 } } });
    assert.match(rowFor(waiting, "default"), /<td><span class="codicon codicon-circle-outline"><\/span>&nbsp;1<br>/u);
    assert.doesNotMatch(rowFor(waiting, "max"), /codicon-circle/u, "an account nobody uses shows no count");
  });

  it("puts the organisation under the name, or the credits when the account has them on", () => {
    const credits = { enabled: true, remaining: 12.5, currency: "USD" };
    const text = panel({
      entries: [entry("max", { account: "a@b.com · Acme", usage: { ...usage(5, 3), credits } })],
    });
    assert.match(text, /<b>max<\/b><br><small>credits \$12\.50 left<\/small>/u);
    const spent = panel({
      entries: [
        entry("max", {
          account: "a@b.com · Acme",
          usage: { ...usage(5, 3), credits: { enabled: false, reason: "out_of_credits" } },
        }),
      ],
    });
    assert.match(
      spent,
      /<b>max<\/b><br><small>Acme<\/small>/u,
      "'spent' on an account that never had credits says nothing",
    );
    const limit = panel({
      entries: [
        entry("max", {
          account: "a@b.com · Acme",
          usage: { ...usage(5, 3), credits: { enabled: false, spendLimitReached: true } },
        }),
      ],
    });
    assert.match(limit, /<small>credit limit reached<\/small>/u);
  });

  it("says why a row has no numbers instead of drawing an empty bar", () => {
    assert.match(panel({ entries: withUsage("gramini", { state: "unauthorized" }) }), /sign in to see usage/u);
  });

  it("ends with a rule and a footer of refresh, add and the menu; removing lives in the menu", () => {
    const text = panel();
    const footer = text.slice(text.lastIndexOf("---"));
    assert.equal(
      footer,
      "---\n\n[$(refresh) Refresh](command:zclaude.refresh)&nbsp;&nbsp;·&nbsp;&nbsp;[$(add) Add account](command:zclaude.add)&nbsp;&nbsp;·&nbsp;&nbsp;[$(list-unordered) Menu](command:zclaude.pick)",
    );
    assert.doesNotMatch(text, /zclaude\.remove|restore/u);
  });

  it("joins its blocks with blank lines, in the order a glance needs them", () => {
    const text = panel({
      router: { enabled: false, alternates: [] },
      sync: { enabled: false },
      editorClaude: false,
    });
    const at = (needle) => text.indexOf(needle);
    const order = ["#### ", "Claude Code's extension is not installed", "**Router**", "**Sync**", "<table>", "---"];
    const positions = order.map(at);
    assert.ok(
      positions.every((position) => position >= 0),
      "every block is present",
    );
    assert.ok(
      positions.every((position, index) => index === 0 || position > positions[index - 1]),
      `in order: ${positions}`,
    );
    assert.match(text, /\n\n\$\(arrow-swap\) \*\*Router\*\* off/u);
  });

  it("drops the table entirely when zclaude is too old to fill it", () => {
    const text = hoverPanel({ entries, version: "0.0.1" });
    assert.doesNotMatch(text, /<table>/u);
    assert.match(text, /older than/u);
  });

  it("says why when the list could not be read at all", () => {
    const text = hoverPanel({ entries: [], error: "exit 2", version: "9.9.9" });
    assert.ok(text.startsWith("#### $(warning) zclaude could not read your accounts"));
    assert.match(text, /\n\nexit 2$/u);
    assert.ok(hoverPanel({ entries: [], version: "0.0.1" }).startsWith("#### $(warning) zclaude needs an update"));
  });

  // An account name is an email address and an organisation: somebody else's
  // text, arriving over the network, going into a document.
  it("escapes what it is given rather than trusting it", () => {
    assert.equal(items.escapeHtml('<img src=x onerror="go()">'), "&lt;img src=x onerror=&quot;go()&quot;&gt;");
    const text = panel({ entries: [entry("<script>evil</script>")], ...noChoice });
    assert.doesNotMatch(text, /<script>evil/u);
    assert.match(text, /&lt;script&gt;evil/u);
  });
});

describe("finding zclaude", () => {
  it("prefers the setting over everything else", () => {
    const paths = cli.candidatePaths({
      env: { PATH: "/usr/bin", HOME: "/home/x" },
      platform: "linux",
      setting: "/s/z",
    });
    assert.equal(paths[0], "/s/z");
  });

  it("looks where the installers put it, because a dock launch has no shell PATH", () => {
    const paths = cli.candidatePaths({ env: { PATH: "", HOME: "/home/x" }, platform: "darwin" });
    assert.ok(paths.includes("/home/x/.local/bin/zclaude"));
    assert.ok(paths.includes("/home/x/.zclaude/app/zclaude"));
    assert.ok(paths.includes("/opt/homebrew/bin/zclaude"));
  });

  it("asks for the .cmd on Windows and splits PATH on semicolons", () => {
    // path.join uses this machine's separator, so the assertion is about the
    // two PATH entries being separate and about the .cmd, not about slashes.
    const paths = cli.candidatePaths({ env: { PATH: "C:\\a;C:\\b", HOME: "C:\\u" }, platform: "win32" });
    assert.ok(paths[0].startsWith("C:\\a") && paths[0].endsWith("zclaude.cmd"));
    assert.ok(paths[1].startsWith("C:\\b") && paths[1].endsWith("zclaude.cmd"));
  });

  it("returns the first candidate that can actually be run", async () => {
    const home = await tempHome();
    try {
      const bin = join(home.dir, "bin");
      await mkdir(bin, { recursive: true });
      await writeFile(join(bin, "zclaude"), "#!/bin/sh\nexit 0\n");
      await chmod(join(bin, "zclaude"), 0o755);
      assert.equal(cli.findBinary({ env: { PATH: bin, HOME: home.dir }, platform: "linux" }), join(bin, "zclaude"));
    } finally {
      await home.cleanup();
    }
  });

  it("returns null rather than a path that is not there", () => {
    // The fixed fallbacks (Homebrew, /usr/local/bin) may genuinely hold a
    // zclaude on the machine running this, so the check is injected.
    const access = () => {
      throw new Error("ENOENT");
    };
    assert.equal(
      cli.findBinary({ env: { PATH: "/nonexistent", HOME: "/nonexistent" }, platform: "linux", access }),
      null,
    );
  });
});

// The bug this guards: an editor launched from the dock on macOS has
// PATH=/usr/bin:/bin:/usr/sbin:/sbin, which has no node on any machine using
// Homebrew, nvm, volta or fnm. zclaude starts `#!/usr/bin/env node`, so every
// call failed with "env: node: No such file or directory" and the status bar
// had nothing to report.
describe("running it where node can be found", () => {
  const dock = { PATH: "/usr/bin:/bin:/usr/sbin:/sbin", HOME: "/Users/x" };

  it("puts the binary's own directory first, since npm installs node beside it", () => {
    const path = new Set(cli.pathFor("/opt/homebrew/bin/zclaude", dock, "darwin").split(":"));
    assert.ok(path.has("/opt/homebrew/bin"));
    assert.ok(path.has("/usr/bin"), "the editor's own PATH is kept, not replaced");
  });

  it("adds the places a node ends up on a Mac", () => {
    const path = new Set(cli.pathFor("/somewhere/zclaude", dock, "darwin").split(":"));
    for (const dir of ["/opt/homebrew/bin", "/usr/local/bin", "/Users/x/.local/bin", "/Users/x/.volta/bin"]) {
      assert.ok(path.has(dir), `${dir} is missing`);
    }
    assert.ok(path.has("/Users/x/.zclaude/node/bin"), "the private node the installer can download");
  });

  it("never repeats a directory already on PATH", () => {
    const path = cli.pathFor("/usr/local/bin/zclaude", { PATH: "/usr/local/bin:/usr/bin", HOME: "/Users/x" }, "darwin");
    const entries = path.split(":");
    assert.equal(new Set(entries).size, entries.length);
  });

  it("leaves Windows alone, where the shebang is not how anything starts", () => {
    assert.equal(cli.pathFor("C:\\bin\\zclaude.cmd", { PATH: "C:\\windows" }, "win32"), "C:\\windows");
  });

  it("hands that PATH to the child", async () => {
    let handed = null;
    const execFileImpl = (bin, args, options, callback) => {
      handed = options.env.PATH;
      callback(null, "", "");
    };
    await cli.run("/opt/homebrew/bin/zclaude", ["--version"], { env: dock, execFileImpl, platform: "darwin" });
    assert.ok(handed.includes("/opt/homebrew/bin"));
  });
});

describe("talking to zclaude", () => {
  const fake = (result) => (bin, args, options, callback) =>
    callback(result.error ?? null, result.stdout ?? "", result.stderr ?? "");

  it("asks for JSON and parses it", async () => {
    let asked = null;
    const execFileImpl = (bin, args, options, callback) => {
      asked = args;
      callback(null, '{"owner":"work"}', "");
    };
    const { data, error } = await cli.runJson("/z", ["switch", "--status"], { execFileImpl });
    assert.deepEqual(data, { owner: "work" });
    assert.equal(error, null);
    assert.deepEqual(asked, ["switch", "--status", "--json"]);
  });

  it("reports the reason when zclaude fails, rather than throwing", async () => {
    const execFileImpl = fake({ error: Object.assign(new Error("exit"), { code: 2 }), stderr: "Unknown profile\n" });
    const { data, error } = await cli.runJson("/z", ["switch", "nope"], { execFileImpl });
    assert.equal(data, null);
    assert.equal(error, "Unknown profile");
  });

  it("reports output that is not JSON as such", async () => {
    const execFileImpl = fake({ stdout: "not json at all" });
    const { error } = await cli.runJson("/z", ["profile", "list"], { execFileImpl });
    assert.match(error, /did not answer in JSON/u);
  });

  it("reads the version out of --version, ignoring the claude line under it", async () => {
    const execFileImpl = (bin, args, options, callback) =>
      callback(null, "zclaude 0.2.18 — interactive preloader\nclaude 2.1.274 (Claude Code)\n", "");
    assert.equal(await cli.version("/z", { execFileImpl }), "0.2.18");
  });

  it("returns null when the binary answers with something else entirely", async () => {
    const execFileImpl = (bin, args, options, callback) => callback(null, "command not found", "");
    assert.equal(await cli.version("/z", { execFileImpl }), null);
  });

  it("never rejects on a non-zero exit, so the extension can report it", async () => {
    const execFileImpl = fake({ error: Object.assign(new Error("boom"), { code: 3 }), stderr: "went wrong" });
    const result = await cli.run("/z", ["switch", "x"], { execFileImpl });
    assert.deepEqual(result, { ok: false, code: 3, stdout: "", stderr: "went wrong" });
  });
});

describe("the router in the hover and the click list", () => {
  const off = { enabled: false, anthropic: "sticky", alternates: [] };
  const sticky = { enabled: true, anthropic: "sticky", alternates: [{ name: "ml", up: true }] };
  const balanced = {
    enabled: true,
    anthropic: "balanced",
    alternates: [
      { name: "ml", up: true },
      { name: "glm.<b>", up: false },
    ],
  };

  it("routerLine is null without a router status, so an older zclaude shows nothing", () => {
    assert.equal(items.routerLine(null), null);
    assert.deepEqual(items.routerItems(null), []);
  });

  it("routerLine offers to turn it on when off, and off when on, each as a command link", () => {
    assert.equal(items.routerLine(off), "$(arrow-swap) **Router** off&nbsp;&nbsp;[Turn on](command:zclaude.routerOn)");
    assert.equal(
      items.routerLine(sticky),
      "$(arrow-swap) **Router** on · sticky · helpers ml&nbsp;&nbsp;[Turn off](command:zclaude.routerOff)",
    );
  });

  it("routerLine names the balanced mode, marks an unreachable helper and escapes its name", () => {
    const line = items.routerLine(balanced);
    assert.match(line, /\*\*Router\*\* on · balanced · helpers ml, \$\(warning\) glm\.&lt;b&gt; unreachable&nbsp;/u);
    assert.doesNotMatch(line, /<b>/u);
    const bare = items.routerLine({ ...sticky, alternates: [] });
    assert.doesNotMatch(bare, /helpers/u, "no helpers to name");
    assert.match(bare, /\*\*Router\*\* on · sticky&nbsp;/u);
  });

  it("routerItems has a header and the three states, ticking exactly the current one", () => {
    for (const [router, here] of [
      [off, "routerOff"],
      [sticky, "routerSticky"],
      [balanced, "routerBalanced"],
    ]) {
      const rows = items.routerItems(router);
      assert.equal(rows[0].kind, -1, "a separator header");
      assert.deepEqual(
        rows.filter((row) => row.here).map((row) => row.action),
        [items.ACTIONS[here]],
      );
    }
  });

  it("the hover and the click list carry the router rows only when a router status is given", () => {
    const entries = [defaultLogin(), entry("work")];
    assert.doesNotMatch(hoverPanel({ entries }), /Router/u);
    assert.match(hoverPanel({ entries, router: off }), /\*\*Router\*\* off/u);
    const labels = new Set(items.quickPickItems({ entries, router: sticky }).map((row) => row.label));
    assert.ok(labels.has("Router"), "a Router separator");
    for (const label of ["$(check) Sticky", "$(blank) Balanced", "$(blank) Off"]) assert.ok(labels.has(label), label);
    assert.equal(
      items.quickPickItems({ entries }).some((row) => /^zclaude\.action\.router/u.test(row.action ?? "")),
      false,
    );
    const actions = new Set(items.quickPickItems({ entries, router: sticky }).map((row) => row.action));
    for (const action of ["routerSticky", "routerBalanced", "routerOff"]) assert.ok(actions.has(items.ACTIONS[action]));
  });

  it("the manifest declares every command the extension registers, the router's and sync's among them", () => {
    const manifest = require("../extension/package.json");
    const declared = new Set(manifest.contributes.commands.map((one) => one.command));
    const source = require("node:fs").readFileSync(require.resolve("../extension/src/extension.js"), "utf8");
    const registered = [...source.matchAll(/registerCommand\("(zclaude\.\w+)"/gu)].map((match) => match[1]);
    assert.ok(registered.length >= 14, registered.join(", "));
    for (const command of registered) assert.ok(declared.has(command), `${command} is registered but not declared`);
    for (const command of [
      "zclaude.routerOn",
      "zclaude.routerOff",
      "zclaude.syncOn",
      "zclaude.syncNow",
      "zclaude.syncOff",
    ]) {
      assert.ok(declared.has(command), command);
    }
  });

  it("routerItems describes each mode, sticky as each session keeping its account", () => {
    const rows = items.routerItems(sticky);
    const say = (action) => rows.find((row) => row.action === action).description;
    assert.equal(say(items.ACTIONS.routerSticky), "each session keeps its account; helpers take subagent work");
    assert.equal(say(items.ACTIONS.routerBalanced), "spread every request across your accounts");
    assert.equal(say(items.ACTIONS.routerOff), "straight to Anthropic on the account in use");
    assert.deepEqual(
      rows.slice(1).map((row) => row.label),
      ["$(check) Sticky", "$(blank) Balanced", "$(blank) Off"],
    );
  });

  it("routerLine no longer says what answered each class lately, whatever serving data it carries", () => {
    const lately = {
      ...sticky,
      serving: {
        models: [
          { klass: "haiku", via: "ml", at: 1 },
          { klass: "sonnet", via: "chinese", at: 2 },
        ],
      },
    };
    assert.equal(items.routerLine(lately), items.routerLine(sticky));
    assert.doesNotMatch(items.routerLine(lately), /Lately|chinese/u);
  });

  it("syncLine is null without a sync status, so an older zclaude shows nothing", () => {
    assert.equal(items.syncLine(null), null);
    assert.doesNotMatch(hoverPanel({ entries: [defaultLogin()] }), /Sync/u);
  });

  it("syncLine offers set-up when off, and sync now and stop when on, with when it last ran", () => {
    const NOW = 1_800_000_000_000;
    assert.equal(
      items.syncLine({ enabled: false }),
      "$(cloud) **Sync** off&nbsp;&nbsp;[Set up with Google](command:zclaude.syncOn)",
    );
    const lastSync = new Date(NOW - 120_000).toISOString();
    assert.equal(
      items.syncLine({ enabled: true, lastSync }, NOW),
      "$(cloud) **Sync** on · synced 2 min ago&nbsp;&nbsp;[Sync now](command:zclaude.syncNow) · [Stop](command:zclaude.syncOff)",
    );
    assert.doesNotMatch(items.syncLine({ enabled: true }, NOW), /synced/u, "never synced, so no time");
    assert.match(hoverPanel({ entries: [defaultLogin()], sync: { enabled: false } }), /\*\*Sync\*\* off/u);
  });

  it("syncLine adds the failure of the last sync, escaped", () => {
    const line = items.syncLine({ enabled: true, lastError: "<b>no</b> network" });
    assert.match(line, /\n\n\$\(warning\) The last sync failed: &lt;b&gt;no&lt;\/b&gt; network$/u);
    assert.doesNotMatch(items.syncLine({ enabled: true }), /failed/u);
  });
});

describe("which account is answering now", () => {
  const NOW = 1_800_000_000_000;
  const window = (pct) => ({ pct, resetsAt: NOW + 3_600_000 });
  const entries = [
    defaultLogin({ usage: { state: "ok", fiveHour: window(40), weekly: window(10), scoped: [] } }),
    entry("gramini", { usage: { state: "ok", fiveHour: window(80), weekly: window(30), scoped: [] } }),
    entry("max", { usage: { state: "ok", fiveHour: window(95), weekly: window(60), scoped: [] } }),
    entry("hoomanely-alt", { usage: { state: "ok", fiveHour: window(10), weekly: window(5), scoped: [] } }),
  ];
  const chosenOf = (account, extra = {}) => ({ account, pinned: false, followed: true, ...extra });
  const serving = (...accounts) => ({ accounts, windowMs: 600_000, models: [] });
  const row = (account) => (accounts) => ({ session: account, account: accounts, klass: "opus", at: NOW });
  const sticky = { enabled: true, anthropic: "sticky", alternates: [{ name: "ml", up: true }] };
  // max's sessions are answered by hoomanely-alt; gramini answers its own.
  const moved = { ...sticky, serving: serving(row("gramini")("gramini"), row("max")("hoomanely-alt")) };
  const off = { enabled: false, anthropic: "sticky", alternates: [], serving: moved.serving };
  const panel = (extra = {}) =>
    hoverPanel({ entries, chosen: chosenOf("gramini"), busy: {}, version: "9.9.9", now: NOW, ...extra });
  const rowOf = (text, name) => {
    const found = text.split("<tr>").find((part) => part.includes(`<b>${name}</b>`));
    assert.ok(found, `no row for ${name}`);
    return found.slice(found.lastIndexOf("<td>", found.lastIndexOf("<td>") - 1));
  };
  const bar = (extra = {}) => items.statusBarText({ entries, chosen: chosenOf("gramini"), version: "9.9.9", ...extra });

  const answering = (names = "&nbsp;") =>
    `<td><span class="codicon codicon-pulse"></span>&nbsp;answering<br><small>${names}</small>`;
  const useLink = (name) => new RegExp(`href="command:zclaude\\.use\\?%5B%22${name}%22%5D">Use</a>`, "u");

  it("marks the account answering now `answering`, and the ones it stands in for by name", () => {
    const text = panel({ router: moved });
    assert.ok(rowOf(text, "gramini").includes(answering()), "an account answering its own sessions");
    assert.ok(rowOf(text, "hoomanely-alt").includes(answering("for max")));
    assert.match(rowOf(text, "max"), useLink("max"), "the account that moved off is simply offered again");
    assert.doesNotMatch(text, /codicon-arrow-right/u, "the chosen account's sessions did not move");
  });

  it("says where the chosen account's sessions went, with its pin kept beside the arrow", () => {
    const arrow = '<span class="codicon codicon-arrow-right"></span>&nbsp;hoomanely-alt';
    const movedChoice = panel({ router: moved, chosen: chosenOf("max") });
    assert.ok(rowOf(movedChoice, "max").includes(`<td><br><small>${arrow}</small>`));
    assert.doesNotMatch(rowOf(movedChoice, "max"), /answering/u, "it is answering nothing itself");
    assert.ok(rowOf(movedChoice, "hoomanely-alt").includes(answering("for max")));

    const pinned = panel({ router: moved, chosen: chosenOf("max", { pinned: true }) });
    assert.ok(
      rowOf(pinned, "max").includes(`<td><span class="codicon codicon-pinned"></span><br><small>${arrow}</small>`),
    );
  });

  it("shows answering, not the pin, on a pinned account that answers its own sessions", () => {
    // The pin is still said in the heading above the table.
    const ownPin = panel({ router: moved, chosen: chosenOf("gramini", { pinned: true }) });
    assert.ok(rowOf(ownPin, "gramini").includes(answering()));
    assert.match(ownPin, /this folder is pinned here/u);
  });

  it("keeps `answering` on a chosen account that is answering other accounts' sessions too, and names them", () => {
    const forTwo = {
      ...sticky,
      serving: serving(row("gramini")("gramini"), row("max")("gramini"), row("hoomanely-alt")("gramini")),
    };
    const text = panel({ router: forTwo });
    assert.ok(rowOf(text, "gramini").includes(answering("for max, hoomanely-alt")));
    assert.match(rowOf(text, "max"), useLink("max"));
    const pinned = panel({ router: forTwo, chosen: chosenOf("gramini", { pinned: true }) });
    assert.ok(rowOf(pinned, "gramini").includes(answering("for max, hoomanely-alt")));
  });

  it("shows a router that is off as no movement, whatever stale serving data it carries", () => {
    for (const router of [off, null]) {
      const text = panel({ router, chosen: chosenOf("max") });
      assert.doesNotMatch(text, /answering|codicon-arrow-right|for max/u);
      assert.doesNotMatch(rowOf(text, "max"), /zclaude\.use/u, "the current row has no `Use`");
      assert.equal(bar({ router, chosen: chosenOf("max") }), "zc max");
    }
    const untouched = panel({ router: off, chosen: chosenOf("gramini") });
    assert.match(rowOf(untouched, "max"), useLink("max"));
  });

  it("escapes every name it repeats", () => {
    const evil = { ...sticky, serving: serving(row("gramini")("<b>alt</b>"), row("<i>max</i>")("gramini")) };
    const text = panel({ router: evil });
    assert.match(rowOf(text, "gramini"), /<small>for &lt;i&gt;max&lt;\/i&gt;<\/small>/u);
    const elsewhere = panel({ router: evil, chosen: chosenOf("hoomanely-alt") });
    assert.doesNotMatch(elsewhere, /<b>alt|<i>max/u);
    assert.equal(
      bar({ router: evil }),
      "zc gramini $(arrow-right) <b>alt</b>",
      "the status bar takes codicons, so names are not escaped there",
    );
  });

  it("puts the account answering this one's sessions after an arrow in the status bar", () => {
    assert.equal(bar({ router: moved }), "zc gramini");
    assert.equal(bar({ router: moved, chosen: chosenOf("max") }), "zc max $(arrow-right) hoomanely-alt");
    assert.equal(
      bar({ router: moved, chosen: chosenOf("max", { pinned: true }) }),
      "zc $(pinned) max $(arrow-right) hoomanely-alt",
    );
    assert.equal(
      bar({ router: moved, chosen: chosenOf("max", { followed: false }) }),
      "zc max $(arrow-right) hoomanely-alt $(warning)",
    );
    assert.equal(bar(), "zc gramini", "no router status, no arrow");
    assert.equal(bar({ router: off, chosen: chosenOf("max") }), "zc max", "a router that is off moves nothing");
    assert.equal(
      bar({ router: sticky, chosen: chosenOf("max") }),
      "zc max",
      "a router with nothing served lately moves nothing",
    );
    const defaultMoved = bar({
      router: { ...sticky, serving: serving(row("claude")("ml")) },
      chosen: chosenOf("claude"),
    });
    assert.equal(defaultMoved, "zc me $(arrow-right) ml", "the default login is named by its short label, as always");
  });

  it("leaves a model server's row as a helper, even while it is answering sessions", () => {
    const server = entry("ml", {
      primary: false,
      local: true,
      usage: { state: "ok", fiveHour: window(99), weekly: window(99), scoped: [] },
    });
    const text = panel({
      entries: [...entries, server],
      router: { ...sticky, serving: serving(row("gramini")("ml")) },
    });
    const mlRow = rowOf(text, "ml");
    assert.match(mlRow, /<td>helper<br><small>&nbsp;<\/small>/u);
    assert.doesNotMatch(mlRow, /answering|for gramini/u);
  });
});

describe("a model server in the hover and the click list", () => {
  const NOW = 1_800_000_000_000;
  const window = (pct) => ({ pct, resetsAt: NOW + 3_600_000 });
  const chosenOf = (account, pinned = false) => ({ account, pinned, followed: true });
  const server = (extra = {}) =>
    entry("ml", {
      provider: "vllm",
      dir: null,
      account: "local (LAN) model server",
      primary: false,
      local: true,
      url: "https://ml.lan:8003",
      network: "lan",
      model: { id: "qwen3.6-35b-a3b", contextWindow: 131_072, tools: true },
      equivalent: "sonnet",
      ...extra,
    });
  const entries = [
    defaultLogin({ usage: { state: "ok", fiveHour: window(40), weekly: window(10), scoped: [] } }),
    entry("work"),
    server(),
  ];

  it("says it has no limits across the window columns, whatever usage numbers it carries", () => {
    // The CLI never looks a server up, so this is what a stale or foreign reading would do.
    const withNumbers = server({
      usage: { state: "ok", fiveHour: window(100), weekly: window(77), scoped: [{ name: "Fable", ...window(50) }] },
    });
    const text = hoverPanel({
      entries: [entries[0], withNumbers],
      chosen: chosenOf("claude"),
      busy: {},
      version: "9.9.9",
      now: NOW,
    });
    const row = text.split("<tr>").find((part) => part.includes("<b>ml</b>"));
    assert.match(
      row,
      /<td colspan="3"><span class="codicon codicon-server"><\/span>&nbsp;no limits<br><small>&nbsp;<\/small><\/td>/u,
    );
    assert.doesNotMatch(row, /%|codicon-circle|Fable/u, "no bar and no number is drawn for it");
    const without = hoverPanel({ entries, chosen: chosenOf("claude"), busy: {}, version: "9.9.9", now: NOW });
    const plain = without.split("<tr>").find((part) => part.includes("<b>ml</b>"));
    assert.match(
      plain,
      /<td colspan="2"><span class="codicon codicon-server"><\/span>&nbsp;no limits<br>/u,
      "it adds no window column of its own",
    );
    assert.match(
      without.split("<tr>").find((part) => part.includes("<b>work</b>")),
      /<td>–<br>/u,
      "the account beside it still has its cells",
    );
  });

  it("offers it no use or pin, in the hover or the click list", () => {
    const text = hoverPanel({
      entries,
      chosen: chosenOf("work"),
      busy: { ml: { total: 2, working: 1 } },
      version: "9.9.9",
      now: NOW,
    });
    const row = text.split("<tr>").find((part) => part.includes("<b>ml</b>"));
    assert.match(row, /<td>helper<br>/u);
    assert.match(
      row,
      /<td><span class="codicon codicon-circle-filled"><\/span>&nbsp;2<br>/u,
      "the router's sessions on it are still counted",
    );
    assert.doesNotMatch(text, /zclaude\.(?:use|pinHere|signIn)\?%5B%22ml%22%5D/u);
    assert.match(text, /zclaude\.use\?%5B%22claude%22%5D/u, "the default login is still offered");

    const far = hoverPanel({
      entries: [entries[0], server({ local: false, network: "internet" })],
      chosen: chosenOf("claude"),
      busy: {},
      version: "9.9.9",
      now: NOW,
    });
    assert.match(
      far.split("<tr>").find((part) => part.includes("<b>ml</b>")),
      /<td>helper<br><small>&nbsp;<\/small>/u,
      "a server on the internet is a helper too",
    );

    const rows = items.quickPickItems({ entries, chosen: chosenOf("work") });
    assert.deepEqual(
      rows.filter((item) => item.action === items.ACTIONS.use).map((item) => item.name),
      ["auto", "claude", "work"],
      "the click list leaves it out and offers the account beside it",
    );
  });

  it("does not change the status bar, whichever account is chosen", () => {
    assert.equal(items.statusBarText({ entries, chosen: chosenOf("work"), version: "9.9.9" }), "zc work");
    assert.equal(items.statusBarText({ entries, chosen: chosenOf("claude"), version: "9.9.9" }), "zc me");
  });
});
