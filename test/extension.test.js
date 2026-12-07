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

describe("which profile a workspace is pinned to", () => {
  const entries = [defaultLogin(), entry("work"), entry("home")];

  it("matches the CLAUDE_CONFIG_DIR in the settings array to a profile's dir", () => {
    const variables = env(["FOO", "1"], ["CLAUDE_CONFIG_DIR", "/home/me/.zclaude/profiles/home"]);
    assert.equal(items.pinnedProfile(variables, entries), "home");
  });

  it("ignores a trailing slash, which settings often carry", () => {
    assert.equal(items.pinnedProfile(env(["CLAUDE_CONFIG_DIR", "/home/me/.zclaude/profiles/work/"]), entries), "work");
  });

  it("is null with no entry, an empty one, no array at all, or a directory zclaude does not know", () => {
    assert.equal(items.pinnedProfile(env(["FOO", "1"]), entries), null);
    assert.equal(items.pinnedProfile(env(["CLAUDE_CONFIG_DIR", ""]), entries), null);
    assert.equal(items.pinnedProfile(undefined, entries), null);
    assert.equal(items.pinnedProfile(env(["CLAUDE_CONFIG_DIR", "/elsewhere"]), entries), null);
    assert.equal(items.configDirOf(env(["CLAUDE_CONFIG_DIR", "/elsewhere"])), "/elsewhere");
  });

  it("never reports the default login as a pin, whatever its dir is set to", () => {
    assert.equal(items.pinnedProfile(env(["CLAUDE_CONFIG_DIR", DEFAULT_DIR]), entries), null);
  });
});

describe("rewriting claudeCode.environmentVariables", () => {
  it("adds the entry and keeps every other one", () => {
    const next = items.withConfigDir(env(["A", "1"], ["B", "2"]), "/d");
    assert.deepEqual(next, env(["A", "1"], ["B", "2"], ["CLAUDE_CONFIG_DIR", "/d"]));
    assert.deepEqual(items.withConfigDir(undefined, "/d"), env(["CLAUDE_CONFIG_DIR", "/d"]));
  });

  it("replaces the entry in place, so a person's ordering survives", () => {
    const next = items.withConfigDir(env(["A", "1"], ["CLAUDE_CONFIG_DIR", "/old"], ["B", "2"]), "/new");
    assert.deepEqual(next, env(["A", "1"], ["CLAUDE_CONFIG_DIR", "/new"], ["B", "2"]));
  });

  it("removes only that entry, and returns null when nothing is left", () => {
    assert.deepEqual(items.withoutConfigDir(env(["A", "1"], ["CLAUDE_CONFIG_DIR", "/d"])), env(["A", "1"]));
    assert.equal(items.withoutConfigDir(env(["CLAUDE_CONFIG_DIR", "/d"])), null);
    assert.equal(items.withoutConfigDir(undefined), null);
  });
});

describe("the picker's contents", () => {
  const entries = [defaultLogin(), entry("work"), entry("home")];

  it("leads with Auto, then the default login, then each profile", () => {
    const rows = items.quickPickItems({ entries, pinned: null });
    assert.equal(rows[0].action, items.ACTIONS.auto);
    assert.match(rows[1].label, /Default login$/u);
    assert.equal(rows[1].action, items.ACTIONS.useDefault);
    assert.deepEqual(
      rows.slice(2, 4).map((row) => row.name),
      ["work", "home"],
    );
    assert.ok(rows.slice(2, 4).every((row) => row.action === items.ACTIONS.use));
  });

  it("ticks the default login when nothing is pinned, and the pinned profile otherwise", () => {
    const unpinned = items.quickPickItems({ entries, pinned: null });
    assert.match(unpinned[1].label, /^\$\(check\) /u);
    const pinned = items.quickPickItems({ entries, pinned: "home" });
    assert.match(pinned[1].label, /^\$\(blank\) /u);
    assert.match(pinned[3].label, /^\$\(check\) home$/u);
    assert.equal(pinned[3].here, true);
    assert.equal(pinned[2].description, "work@example.com");
  });

  it("describes Auto from `pick --json`", () => {
    const rows = items.quickPickItems({ entries, auto: { profile: "home", reason: "the most room" } });
    assert.equal(rows[0].description, "would use home");
    assert.equal(rows[0].detail, "the most room");
  });

  it("always offers refresh, add and remove after a separator, and nothing about switching", () => {
    const rows = items.quickPickItems({ entries });
    const actions = rows.filter((row) => row.kind !== -1).map((row) => row.action);
    assert.deepEqual(actions.slice(-3), [items.ACTIONS.refresh, items.ACTIONS.add, items.ACTIONS.remove]);
    assert.equal(rows.filter((row) => row.kind === -1).length, 1);
    assert.doesNotMatch(JSON.stringify(rows), /restore|switch/iu);
  });

  it("offers them even with no accounts at all, so a first one can be added", () => {
    assert.ok(items.quickPickItems({}).some((row) => row.action === items.ACTIONS.add));
  });

  it("says before the pick that a Z.ai profile cannot be used here", () => {
    const rows = items.quickPickItems({ entries: [entry("chinese", { provider: "zai", account: null })] });
    const row = rows.find((one) => one.name === "chinese");
    assert.equal(row.usable, false);
    assert.match(row.detail, /endpoint and a key/u);
    assert.equal(row.description, "Z.ai coding plan");
  });

  it("flags a profile whose login is out, so picking it signs it in", () => {
    const rows = items.quickPickItems({ entries: [{ ...entry("work"), usage: { state: "dead" } }] });
    assert.equal(rows.find((one) => one.name === "work").needsSignIn, true);
  });

  it("says when two names are one account or a profile is signed in as someone else", () => {
    const rows = items.quickPickItems({
      entries: [
        entry("a", { sameAccountAs: ["b"] }),
        entry("c", { binding: { state: "drifted", boundTo: "x", signedInAs: "y" } }),
      ],
    });
    assert.match(rows.find((one) => one.name === "a").detail, /the same account as b/u);
    assert.match(rows.find((one) => one.name === "c").detail, /signed in as y, not x/u);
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
    assert.match(
      rows.find((one) => one.name === "work").description,
      /work@example\.com {3}\$\(circle-filled\) running/u,
    );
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
    assert.equal(items.isSupported("0.2.99"), false, "0.2.x still has `switch` and no `dir` in `list --json`");
    assert.equal(items.MINIMUM_ZCLAUDE, "0.3.0");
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

  it("names the pinned profile, behind the name of the extension", () => {
    assert.equal(items.statusBarText({ entries, pinned: "work" }), "zc work");
  });

  it("falls back to the default login's account when nothing is pinned", () => {
    const text = items.statusBarText({ entries, pinned: null });
    assert.ok(text.startsWith("zc "), `"${text}" does not identify itself`);
    assert.equal(text, "zc me");
  });

  it("falls back to 'default' when the default login has no address", () => {
    assert.equal(items.statusBarText({ entries: [defaultLogin({ identity: null })] }), "zc default");
  });

  it("marks a signed-out default login, an unknown pinned directory and an old zclaude", () => {
    assert.equal(items.statusBarText({ entries: [defaultLogin({ signedIn: false })] }), "zc $(circle-slash)");
    assert.equal(items.statusBarText({ entries, pinnedDir: "/elsewhere" }), "zc $(question)");
    assert.equal(items.statusBarText({ entries, pinned: "work", version: "0.2.14" }), "zc $(warning)");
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

describe("what a workspace can be pointed at", () => {
  it("refuses a Z.ai profile, whose key would have to be written into settings as text", () => {
    const said = items.canPin({ provider: "zai" });
    assert.equal(said.ok, false);
    assert.match(said.reason, /endpoint and a key/u);
    assert.match(items.zaiRefusal("chinese"), /run `zclaude chinese` in a terminal/u);
  });

  it("allows an Anthropic profile", () => {
    assert.equal(items.canPin({ provider: "anthropic" }).ok, true);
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
  const panel = (extra = {}) =>
    hoverPanel({ entries, pinned: "gramini", busy: {}, version: "9.9.9", now: PANEL_NOW, ...extra });
  const withUsage = (name, usage) => entries.map((one) => (one.name === name ? { ...one, usage } : one));

  it("says which account this workspace uses", () => {
    assert.match(panel(), /This workspace uses \*\*gramini\*\*\./u);
    assert.match(panel({ pinned: null }), /This workspace uses your default login \(me@example\.com · Acme\)\./u);
    assert.match(panel({ pinned: null, pinnedDir: "/elsewhere" }), /\/elsewhere, which is not a zclaude profile/u);
  });

  it("puts the default login first, labelled as such, with its own usage", () => {
    const text = panel({ pinned: null });
    const rows = text.split("<tr>").slice(2);
    assert.match(rows[0], /<b>default login<\/b>/u);
    assert.match(rows[0], /&nbsp;40%<br><small>1h<\/small>/u);
    assert.match(rows[0], /codicon-check/u, "it is ticked while nothing is pinned");
    assert.doesNotMatch(panel().split("<tr>", 3)[2], /codicon-check/u, "and not ticked while a profile is pinned");
  });

  it("gives the default login no link of its own: Claude Code asks for its sign-in", () => {
    const out = panel({ entries: [defaultLogin({ signedIn: false, usage: { state: "unauthorized" } })], pinned: null });
    assert.match(out, /Claude Code asks/u);
    assert.doesNotMatch(out, /zclaude\.signIn/u);
  });

  it("offers `use here` on every Anthropic row but the pinned one", () => {
    const text = panel();
    assert.match(text, /<a href="command:zclaude\.useHere\?%5B%22max%22%5D">use here<\/a>/u);
    assert.doesNotMatch(text, /useHere\?%5B%22gramini%22%5D/u, "gramini is the pinned one");
    assert.doesNotMatch(text, /useHere\?%5B%22chinese%22%5D/u, "a Z.ai login cannot be pinned");
    assert.match(text, /<td>terminal<br>/u);
  });

  it("marks the pinned row `in use here` with a `use default` link", () => {
    const text = panel();
    assert.match(text, /codicon codicon-check"><\/span>&nbsp;<b>gramini<\/b>/u);
    assert.match(text, /<td>in use here<br><small><a href="command:zclaude\.useDefault">use default<\/a><\/small>/u);
    assert.doesNotMatch(panel({ pinned: null }), /zclaude\.useDefault/u);
  });

  it("offers a sign-in on a broken profile login, ahead of `use here`", () => {
    const text = panel({ entries: withUsage("max", { state: "dead", fiveHour: null, weekly: null, scoped: [] }) });
    assert.match(text, /login expired/u);
    assert.match(text, /href="command:zclaude\.signIn\?%5B%22max%22%5D">sign in<\/a>/u);
    assert.doesNotMatch(text, /useHere\?%5B%22max%22%5D/u);
  });

  it("still offers `use here` to an account whose numbers merely failed to arrive", () => {
    const text = panel({ entries: withUsage("max", { state: "offline", fiveHour: null, weekly: null, scoped: [] }) });
    assert.match(text, /useHere\?%5B%22max%22%5D/u);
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
    assert.match(text, /hoomanely and max are one account, so those rows report one quota/u);
    assert.equal(text.match(/are one account/gu).length, 1);
    assert.match(text, /same as max/u);
    assert.match(text, /same as hoomanely/u);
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
    for (const label of ["5 hours", "week", "Fable"]) assert.match(text, new RegExp(`<th>${label}`, "u"));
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
    assert.match(panel({ busy: { max: { total: 2, working: 1 } } }), /<td>2 active<br>/u);
    assert.match(panel({ busy: { claude: { total: 1, working: 0 } } }), /<td>1 open<br>/u);
  });

  it("says why a row has no numbers instead of drawing an empty bar", () => {
    assert.match(panel({ entries: withUsage("gramini", { state: "unauthorized" }) }), /sign in to see usage/u);
  });

  it("carries refresh, add and remove as links, and no switching or restoring", () => {
    const text = panel();
    for (const command of ["refresh", "add", "remove"])
      assert.match(text, new RegExp(`command:zclaude\\.${command}`, "u"));
    assert.doesNotMatch(text, /switch|restore|[Aa]uto/u);
  });

  it("drops the table entirely when zclaude is too old to fill it", () => {
    const text = hoverPanel({ entries, version: "0.0.1" });
    assert.doesNotMatch(text, /<table>/u);
    assert.match(text, /older than/u);
  });

  it("says why when the list could not be read at all", () => {
    assert.match(hoverPanel({ entries: [], error: "exit 2", version: "9.9.9" }), /could not be read: exit 2/u);
  });

  // An account name is an email address and an organisation: somebody else's
  // text, arriving over the network, going into a document.
  it("escapes what it is given rather than trusting it", () => {
    assert.equal(items.escapeHtml('<img src=x onerror="go()">'), "&lt;img src=x onerror=&quot;go()&quot;&gt;");
    const text = panel({ entries: [entry("<script>evil</script>")], pinned: null });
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
