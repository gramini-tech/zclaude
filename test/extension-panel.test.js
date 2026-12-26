// The hover panel and the view behind it, without a daemon or an editor: what a row says of its
// windows, which rows and columns are drawn, that the markup is what VS Code's sanitiser lets
// through, and that an announcement re-reads only what it can have changed.
//
//   node --test test/extension-panel.test.js

import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { describe, it } from "node:test";

const require = createRequire(import.meta.url);
const { PROBLEMS, hoverPanel, statusBarText } = require("../extension/src/hover.js");
const { quickPickItems } = require("../extension/src/menu.js");
const { PARTS, View } = require("../extension/src/view.js");

const NOW = Date.parse("2026-12-22T10:00:00Z");
const HOUR = 3_600_000;
const DAY = 24 * HOUR;

const account = (name, usage, more = {}) => ({
  name,
  signedIn: true,
  account: `${name}@example.test · Example`,
  sameAccountAs: [],
  locked: null,
  usage: { state: "ok", scoped: [], ...usage },
  ...more,
});
const window = (pct, inMs) => ({ pct, resetsAt: inMs === null ? null : NOW + inMs });
const WORK = account("work", { fiveHour: window(29, 72 * 60_000), weekly: window(79, 5 * DAY + 8 * HOUR) });
const panel = (args) => hoverPanel({ now: NOW, ...args });
/** The text of one account's row: tags and tooltips dropped, the bar's filler too. */
function rowOf(html, name) {
  const row = html.split("<tr").find((one) => one.includes(`>${name}<`));
  const pieces = row
    .replaceAll("</td>", " </td>")
    .replaceAll("<br>", " <br>")
    .split("<")
    .map((piece) => piece.slice(piece.indexOf(">") + 1));
  const text = pieces.join("").replaceAll("\u{202F}", "").replaceAll("&nbsp;", " ");
  return text.split(" ").filter(Boolean).join(" ");
}
/** A promise and what settles it (`Promise.withResolvers`, which the oldest Node 22 lacks). */
function deferred() {
  let resolve = null;
  // eslint-disable-next-line unicorn/prefer-promise-with-resolvers -- see above
  const promise = new Promise((_resolve) => {
    resolve = _resolve;
  });
  return { promise, resolve };
}
/** Parts in one order, to compare two sets of reads. */
const sorted = (parts) => parts.toSorted((a, b) => a.localeCompare(b));

describe("a row's windows", () => {
  it("shows each window's percentage and its reset, on one line", () => {
    assert.equal(rowOf(panel({ entries: [WORK] }), "work"), "work 29% 1h 12m 79% 5d 8h");
    const html = panel({ entries: [WORK] });
    assert.match(html, /<span title="Resets [^"]+">29%/u, "the clock time is in the tooltip");
  });

  it("gives no time for a window nothing is running in, a dash for a plan without one, and why there are no numbers", () => {
    const entries = [
      account("idle", { fiveHour: window(0, null), weekly: window(26, DAY) }),
      account("big", { fiveHour: null, weekly: window(100, 2 * DAY) }),
      account("unread", { state: "throttled", fiveHour: null, weekly: null }),
      account("out", { state: "ok" }, { signIn: { why: "signedOut", as: "me@example.test · Example" } }),
      { name: "ml", primary: false, url: "http://ml" },
    ];
    const html = panel({ entries });
    assert.equal(rowOf(html, "idle"), "idle 0% 26% 1d");
    assert.equal(rowOf(html, "big"), "big – 100% 2d");
    assert.equal(rowOf(html, "unread"), "unread no reading yet");
    assert.match(html, /command:cdeck\.signIn\?%5B%22out%22%5D/u);
    assert.doesNotMatch(html, /cdeck\.use\?%5B%22(out|ml)%22%5D/u, "neither can take a session");
  });

  it("gives every window one column of one width, a model's own week titled with its tier", () => {
    const fable = { name: "Fable", tier: "T1", ...window(34, DAY) };
    const entries = [account("work", { ...WORK.usage, scoped: [fable] }), account("side", WORK.usage)];
    const html = panel({ entries });
    const widthsIn = (text) =>
      text
        .split('<td width="')
        .slice(1)
        .map((cell) => cell.split('"', 1)[0]);
    assert.equal(widthsIn(html).length, 3);
    assert.equal(new Set(widthsIn(html)).size, 1);
    assert.match(html, />T1&nbsp;\(Fable\)</u);
    assert.equal(rowOf(html, "work"), "work 29% 1h 12m 79% 5d 8h 34% 1d");
    assert.match(rowOf(html, "side"), / –$/u, "no such week on this account");
    assert.equal(widthsIn(panel({ entries: [WORK] })).length, 2, "no column for a model nobody has");
  });
});

describe("which rows are drawn", () => {
  const twin = { sameAccountAs: ["claude"] };
  const fallback = account("claude", WORK.usage, { builtin: true, sameAccountAs: ["work"] });

  it("folds the default login into the profile that is the same account, and marks it when either is chosen", () => {
    const entries = [fallback, { ...WORK, ...twin }];
    for (const name of ["claude", "work"]) {
      const html = panel({ entries, chosen: { account: name, pinned: false, followed: true } });
      assert.equal(html.split("<tr").length - 1, 2, "the heading, one account");
      assert.match(rowOf(html, "work"), /^work = default/u);
      assert.match(html, /codicon-check/u);
      assert.doesNotMatch(html, /cdeck\.use/u, "sessions start there already");
    }
    const router = { enabled: true, serving: { accounts: [{ session: "side", account: "claude" }] } };
    assert.match(panel({ entries, router }), /Answering now for sessions started on side/u);
  });

  it("keeps both rows while only one is locked, and when no profile is the default login's account", () => {
    const locked = { source: "manual", until: null };
    const both = panel({ entries: [fallback, { ...WORK, ...twin, locked }] });
    assert.equal(both.split("<tr").length - 1, 3);
    const alone = panel({ entries: [{ ...fallback, sameAccountAs: [] }, WORK] });
    assert.equal(alone.split("<tr").length - 1, 3);
  });
});

describe("the panel's markup", () => {
  const busy = { work: { total: 2, working: 1 } };
  const router = { enabled: true, anthropic: "sticky", alternates: [{ name: "ml", up: false }] };
  const sync = { enabled: true, lastSync: new Date(NOW - 120_000).toISOString(), lastError: "<no vault>" };
  const chosen = { account: "work", pinned: true, followed: false };
  const html = panel({ entries: [WORK], busy, router, sync, chosen, editorClaude: false });

  it("uses only what VS Code's sanitiser keeps, and no blank line, which would end the HTML block", () => {
    const style = /^(?:color:var\(--vscode-[a-zA-Z]+\);|background-color:#[0-9a-f]+;)$/u;
    for (const [, value] of html.matchAll(/style="([^"]*)"/gu)) assert.match(value, style);
    for (const [, value] of html.matchAll(/class="([^"]*)"/gu)) assert.match(value, /^codicon codicon-[a-z-]+$/u);
    assert.doesNotMatch(html, /\n/u);
    assert.doesNotMatch(html, /<no vault>/u, "somebody else's text is escaped");
  });

  it("gives every icon button a tooltip, and every icon in a row a cell of its own", () => {
    const links = html.split("<a ").slice(1);
    const buttons = links.filter((one) => one.slice(0, one.indexOf("</a>")).endsWith("</span></small>"));
    assert.ok(buttons.length >= 7, "the controls, the pin and the padlock");
    for (const one of buttons) assert.match(one, /^[^>]* title="[^"]+"/u);
    // Beside text in a narrow cell an icon wraps onto a line of its own.
    const cells = html.split("<td").map((cell) => cell.slice(cell.indexOf(">") + 1, cell.indexOf("</td>")));
    for (const name of ["pinned", "circle-filled", "unlock"]) {
      const cell = cells.find((one) => one.includes(`codicon-${name}"`));
      assert.equal(
        cell
          .replaceAll("&nbsp;", "")
          .split("<")
          .every((piece) => piece.endsWith(">") || piece === ""),
        true,
        name,
      );
    }
    assert.match(html, /codicon-circle-filled" title="2 sessions open, 1 working"/u);
  });

  it("says in words only what needs the person", () => {
    const notes = html.slice(html.indexOf("</table>"));
    for (const words of [
      "not installed in this editor",
      "Install the shims",
      "ml is not answering",
      "The last sync failed",
    ])
      assert.ok(notes.includes(words), words);
    assert.ok(panel({ entries: [WORK] }).endsWith("</table>"), "nothing wrong, nothing said");
  });

  it("has a panel and a bar for each way the accounts cannot be shown", () => {
    for (const problem of Object.values(PROBLEMS)) {
      assert.match(hoverPanel({ problem, detail: "it broke" }), /^<div><span class="codicon/u);
      assert.match(statusBarText({ problem }), /^cdeck \$\(/u);
    }
  });
});

describe("the menu's line for an account", () => {
  it("carries each window with the time to its reset", () => {
    const row = quickPickItems({ entries: [WORK] }).find((one) => one.name === "work");
    // The menu reads the clock itself, so only the shape is fixed here.
    assert.match(row.description, /^5h 29%.* · wk 79%/u);
  });
});

describe("the view in memory", () => {
  /** A view whose reads are counted, and whose answers a test can hold back or fail. */
  function counted(overrides = {}) {
    const asked = [];
    const reads = Object.fromEntries(
      PARTS.map((part) => [
        part,
        async (options) => {
          asked.push(options.force ? `${part}!` : part);
          return overrides[part]?.() ?? part;
        },
      ]),
    );
    return { view: new View(reads), asked };
  }
  const ranking = (accounts, sittingOut = []) => ({ kind: "ranking", accounts, sittingOut });

  it("reads everything once, then only what an announcement can have changed", async () => {
    const { view, asked } = counted();
    await view.current();
    assert.deepEqual(sorted(asked), sorted(PARTS));
    const after = async (event) => {
      asked.length = 0;
      const due = view.heard(event);
      await view.current();
      return due ? sorted(asked) : null;
    };
    assert.equal(await after({ kind: "request" }), null);
    assert.deepEqual(await after({ kind: "use" }), ["use"]);
    // The teams and their questions are read again when a session is said to have changed.
    assert.deepEqual(await after({ kind: "session", id: "s" }), ["machines", "sessions"]);
    assert.deepEqual(await after({ kind: "machine", machine: "m2" }), ["machines"]);
    // The first ranking also sets what the profiles are compared with, so that read is left out here.
    const ranked = (await after({ kind: "ranking" })).filter((part) => part !== "profiles");
    assert.deepEqual(ranked, ["router", "sessions", "usage"]);
    assert.deepEqual(await after({ kind: "files" }), sorted(PARTS), "a state file may have changed anything");
    assert.deepEqual(await after({ kind: "something-new" }), sorted(PARTS));
  });

  it("re-reads the profiles, the slow read, on a ranking only when someone's standing moved", async () => {
    const { view, asked } = counted();
    const max = { name: "max", locked: null, sessions: 0, windows: [{ pct: 1 }] };
    view.heard(ranking([max]));
    await view.current();
    asked.length = 0;
    view.heard(ranking([{ ...max, sessions: 1, windows: [{ pct: 2 }] }]));
    await view.current();
    assert.deepEqual(sorted(asked), ["router", "sessions", "usage"]);
    for (const event of [ranking([{ ...max, locked: { source: "auth" } }]), ranking([max]), ranking([max], ["max"])]) {
      asked.length = 0;
      view.heard(event);
      await view.current();
      assert.ok(asked.includes("profiles"));
    }
  });

  it("runs one refresh at a time, and reads again what was announced while it ran", async () => {
    const { promise: held, resolve: release } = deferred();
    const { view, asked } = counted({ usage: () => held });
    const both = [view.current(), view.current()];
    await Promise.resolve();
    view.heard({ kind: "use" });
    release("numbers");
    const [one, two] = await Promise.all(both);
    assert.equal(one, two);
    assert.equal(asked.filter((part) => part === "profiles").length, 1, "two callers, one read");
    assert.equal(asked.filter((part) => part === "use").length, 2, "the late announcement was read after");
  });

  it("keeps what it had when a read fails, asks for that part again, and forces a usage lookup once", async () => {
    let broken = true;
    const { view, asked } = counted({
      router: () => {
        if (broken) throw new Error("no answer");
        return "router";
      },
    });
    await assert.rejects(view.current(), /no answer/u);
    assert.equal(view.values.usage, "usage");
    broken = false;
    asked.length = 0;
    await view.current();
    assert.deepEqual(asked, ["router"]);
    asked.length = 0;
    view.forget({ force: true });
    await view.current();
    assert.ok(asked.includes("usage!"));
    asked.length = 0;
    view.forget();
    await view.current();
    assert.ok(asked.includes("usage"), "the next refresh is an ordinary one");
  });
});

describe("a login only the person can repair", () => {
  const as = "vip@example.test · personal";
  // As the daemon gave it on 23 Dec: numbers still there, the login dead.
  const dead = { ...WORK, signIn: { why: "expired", as } };
  const side = account("side", WORK.usage);

  it("takes the place of the numbers, says who to sign in as, and is one click away", () => {
    const html = panel({ entries: [dead, side], chosen: { account: "work", pinned: false, followed: true } });
    assert.equal(rowOf(html, "work"), `work Login expired sign in as ${as}`);
    assert.match(html, /errorForeground/u);
    assert.match(html, /command:cdeck\.signIn\?%5B%22work%22%5D/u);
    assert.match(rowOf(html, "side"), /29%/u, "the others are as they were");
    const wrong = panel({ entries: [{ ...dead, signIn: { why: "wrongAccount", as } }] });
    assert.match(rowOf(wrong, "work"), /Signed in to another account sign in as vip@/u);
  });

  it("is said in the bar in words for this window's account, by name for another", () => {
    const bar = (name) =>
      statusBarText({ entries: [dead, side], chosen: { account: name, pinned: false, followed: true } });
    assert.equal(bar("work"), "cdeck $(error) work: login expired");
    assert.equal(bar("side"), "cdeck side $(error) work");
  });

  it("is in the menu with the account to use, and picking it signs in", () => {
    const row = quickPickItems({ entries: [dead], chosen: { account: "work", pinned: false } }).find(
      (one) => one.name === "work",
    );
    assert.equal(row.description, `$(error) Login expired: sign in as ${as}`);
    assert.equal(row.needsSignIn, true);
  });
});
