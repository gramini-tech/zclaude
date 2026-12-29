import assert from "node:assert/strict";
import test from "node:test";

import { buttonNamed, fakeDocument, read } from "./console-dom.js";
import { createOverviewPage, deadlineText, orderCard, rankFoot } from "../rust/assets/app/pages/overview.js";
import { createProfileDetailPage, removeQuestion } from "../rust/assets/app/pages/profile-detail.js";
import { checkReport, createProfilesPage, shareText } from "../rust/assets/app/pages/profiles.js";
import {
  accountOptions,
  byProfile,
  createSessionsPage,
  sessionRows,
  unpinQuestion,
} from "../rust/assets/app/pages/sessions.js";
import { createRouterPage, OFF_QUESTION, servingLine } from "../rust/assets/app/pages/router.js";

Object.defineProperty(globalThis, "document", { value: fakeDocument(), configurable: true });

const NOW = new Date(2026, 11, 20, 10, 0).getTime();
const MINUTE = 60_000;
/** Minutes past ten on the test's day. */
const at = (minutes) => NOW + minutes * MINUTE;
const rendered = (page, data) => page.render(data, { now: NOW });
const settled = () =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

const RANKING = {
  at: NOW,
  nextEvent: at(45),
  tiers: {
    T2: [
      { name: "work", deadline: at(32) },
      { name: "side", deadline: null },
    ],
    T3: [],
  },
  accounts: [],
  sittingOut: [{ name: "side", tier: "T2", until: at(5), why: "rate limited by Anthropic" }],
};
const OVERVIEW = {
  version: "0.1.0",
  permissionMode: "auto",
  off: false,
  accounts: [
    {
      name: "work",
      plan: "Max 5x",
      signedOut: true,
      sessions: 2,
      windowsPerWeek: 5,
      windows: [{ name: "fiveHour", pct: 93, critical: false, resetsAtMs: at(30) }],
    },
  ],
  profiles: [{ name: "glm", label: "Z.ai" }],
  router: { enabled: true, mode: "sticky" },
};
const PROFILES = [
  { name: "claude", builtin: true, provider: "anthropic", account: "not signed in", signedIn: false },
  {
    name: "work",
    provider: "anthropic",
    account: "me@example.com",
    signedIn: true,
    share: { config: true, history: false },
  },
  { name: "ml", provider: "local", model: { id: "qwen" }, account: "LAN model server" },
];
const PROFILE = {
  name: "work",
  provider: "anthropic",
  dir: "/home/.cdeck/profiles/work/home",
  createdAt: "2026-12-20T16:51:15.806Z",
  share: { config: true, history: true },
  credentialService: "Claude Code-credentials-001b",
  credential: "none",
  binding: { state: "unbound", boundTo: null, signedInAs: null },
  detachedShares: [],
  key: null,
  authStatus: null,
  accountKey: "slot:work",
};
const ROUTER = {
  enabled: false,
  anthropic: "sticky",
  risk: { sticky: ["sticky risk one", "sticky risk two"], balanced: ["balanced risk"] },
  config: { path: "/home/.cdeck/router.json", exists: false, warnings: ["a warning"] },
  running: { pid: 42, port: 34_317, live: true, health: { served: 7 } },
  alternates: [{ name: "ml", kind: "local", up: false, detail: "this machine" }],
  serving: { windowMs: 300_000, accounts: [{ session: "a" }], models: [] },
  routes: { T2: { to: ["session"], pinned: true, detail: null }, T5: { to: [] } },
};
const MODE = { mode: "claude", text: "left to Claude Code's own settings", modes: ["claude", "auto"], next: "auto" };
const WRITES = [
  "open",
  "check",
  "rename",
  "remove",
  "use",
  "pin",
  "unpin",
  "routerOn",
  "routerOff",
  "setMode",
  "off",
  "on",
];

/** Actions that record what a page asked of them and answer from `answers`. */
function fakeActions(answers = {}) {
  const calls = [];
  const actions = {
    confirm: (question) => {
      calls.push(["confirm", question]);
      return answers.confirm ?? false;
    },
    changed: () => {
      calls.push(["changed"]);
    },
  };
  for (const name of WRITES) {
    actions[name] = async (...args) => {
      calls.push([name, ...args]);
      return answers[name];
    };
  }
  return { actions, calls };
}

test("overview: pills, who goes next, sitting out and the next re-rank", () => {
  const node = rendered(createOverviewPage(), { overview: OVERVIEW, ranking: RANKING });
  const text = read(node);
  assert.match(text, /cdeck on router on, sticky permissions auto/u);
  assert.match(text, /Ranked at 10:00\. Next re-rank 10:45 \(in 45m\)\./u);
  assert.match(text, /Next work spend by 10:32 \(in 32m\)/u);
  assert.match(text, /side no deadline/u);
  assert.match(text, /No account can take T1 work right now\./u);
  assert.match(text, /side T2, until 10:05 \(in 5m\) rate limited by Anthropic/u);
  assert.match(text, /work Max 5x signed out/u);
  assert.match(text, /5-hour 93% resets in 30m/u);
  assert.match(text, /2 sessions open, 5 windows a week/u);
  assert.match(text, /glm Z\.ai/u);
  assert.match(text, /daemon 0\.1\.0/u);
  assert.doesNotMatch(text, /switched off/u);

  const fill = node.find((n) => n.className === "hot");
  assert.equal(fill.style.width, "93%", "the bar is written through CSSOM, never an inline attribute");
  assert.equal(node.findAll((n) => n.getAttribute("style") !== null).length, 0);
  assert.deepEqual(
    node.byTag("h3").map((h) => h.textContent),
    ["T1", "T2", "T3", "T4", "T5"],
    "the page's tier order",
  );
  assert.doesNotMatch(text, /null|undefined|false/u, "what a view left out is not on the page");
});

test("overview: switched off, with the moment, and nothing ranked yet", () => {
  const data = {
    overview: { ...OVERVIEW, off: true, offSince: "2026-12-20T09:00:00.000Z", accounts: [] },
    ranking: { at: NOW, nextEvent: null, tiers: {}, sittingOut: [] },
  };
  const text = read(rendered(createOverviewPage(), data));
  assert.match(text, /cdeck off/u);
  assert.match(text, /cdeck is switched off since .*\. No session starts until it is switched on again\./u);
  assert.match(text, /No accounts yet\./u);
  assert.match(text, /Nobody is sitting out\./u);
  assert.equal(rankFoot(data.ranking, NOW), "Ranked at 10:00.");
});

test("overview: a machine's clock is spoken of only where it is wrong or unchecked", () => {
  const shown = (clock) => read(rendered(createOverviewPage(), { overview: { ...OVERVIEW, clock }, ranking: null }));
  assert.match(shown({ is_well: false, says: "the machine's clock is 3 min behind" }), /Clock: .* 3 min behind\./u);
  assert.doesNotMatch(shown({ is_well: true, says: "8 ms off" }), /Clock/u);
  assert.doesNotMatch(shown(undefined), /Clock/u);
});

test("overview: an account with a card is not named again among the other profiles", () => {
  const overview = {
    ...OVERVIEW,
    profiles: [
      { name: OVERVIEW.accounts[0].name, label: "Local", url: "http://127.0.0.1:1" },
      { name: "keyed", label: "Moonshot" },
    ],
  };
  const others = rendered(createOverviewPage(), { overview, ranking: null }).byTag("LI");
  assert.deepEqual(others.map(read), ["keyed Moonshot"]);
});

test("overview: deadlines in words", () => {
  assert.equal(deadlineText(null, NOW), "no deadline");
  assert.equal(deadlineText(null, NOW, "tokens"), "paid per token");
  assert.equal(deadlineText(at(32), NOW), "spend by 10:32 (in 32m)");
  assert.equal(deadlineText(at(-3), NOW), "spending since 09:57");
  const card = orderCard(
    "T4",
    [
      { name: "a", deadline: at(1) },
      { name: "b", deadline: at(70) },
    ],
    NOW,
  );
  assert.match(read(card), /^T4 Next a spend by 10:01 \(in 1m\) b spend by 11:10 \(in 1h 10m\)$/u);
});

test("profiles: one row each, with open and check only where cdeck manages the profile", () => {
  const { actions, calls } = fakeActions();
  const node = rendered(createProfilesPage(actions), { profiles: PROFILES });
  const rows = node.byTag("tbody")[0].byTag("tr");
  assert.equal(rows.length, 3);
  assert.match(read(rows[0]), /claude \(the default login\) Anthropic not signed in no nothing$/u);
  assert.match(read(rows[1]), /^work Anthropic me@example\.com yes config Check$/u);
  assert.match(read(rows[2]), /^ml local, qwen LAN model server no nothing Check$/u);
  assert.equal(buttonNamed(rows[0], "Check"), null, "the default login is not cdeck's to check");
  assert.equal(shareText({ config: false, history: false }), "nothing");
  assert.equal(shareText({ config: true, history: true }), "config + history");

  buttonNamed(rows[1], "work").click();
  buttonNamed(rows[2], "Check").click();
  assert.deepEqual(calls, [
    ["open", "profile", "work"],
    ["check", "ml"],
  ]);
});

test("profiles: a check's findings stay on the page until the next check", async () => {
  const problems = [{ what: "its login expired" }, { what: "two profiles share a login", fix: "sign one out" }];
  const { actions, calls } = fakeActions({ check: problems });
  const page = createProfilesPage(actions);
  assert.match(
    read(rendered(page, { profiles: PROFILES })),
    /^Profiles 3 on this machine Add a profile Name Provider/u,
  );

  buttonNamed(rendered(page, { profiles: PROFILES }), "Check").click();
  await settled();
  const text = read(rendered(page, { profiles: PROFILES }));
  assert.match(text, /^Profiles 3 on this machine Add a profile 2 problems on work:/u);
  assert.match(text, /its login expired/u);
  assert.match(text, /two profiles share a login Fix: sign one out/u);
  assert.ok(
    calls.some((call) => call[0] === "changed"),
    "the page asks to be redrawn",
  );

  const clean = checkReport({ name: "side", problems: [] });
  assert.equal(read(clean), "No problems found on side.");
  assert.equal(clean.className, "notice ok");
});

test("profile detail: facts, a removal that names the profile, a rename that keeps its draft", async () => {
  const { actions, calls } = fakeActions({ confirm: true, rename: { renamed: true, to: "acme" } });
  const page = createProfileDetailPage(actions);
  const data = { profile: PROFILE, profiles: PROFILES };
  const text = read(rendered(page, data));
  assert.match(text, /^work All profiles/u);
  assert.match(text, /Provider Anthropic/u);
  assert.match(text, /Account me@example\.com/u);
  assert.match(text, /Folder \/home\/\.cdeck\/profiles\/work\/home/u);
  assert.match(text, /Shares config \+ history/u);
  assert.match(text, /Credential none, keychain item Claude Code-credentials-001b/u);
  assert.doesNotMatch(text, /null|undefined/u, "a fact the daemon left out is left out");

  buttonNamed(rendered(page, data), "Remove").click();
  await settled();
  assert.deepEqual(calls.slice(0, 2), [
    ["confirm", 'Remove profile "work"? Its login, its folder and its registry entry go with it.'],
    ["remove", "work"],
  ]);

  calls.length = 0;
  buttonNamed(rendered(page, data), "Rename").click();
  assert.deepEqual(calls, [["changed"]]);
  const form = rendered(page, data).byTag("form")[0];
  assert.match(read(form), /A rename keeps the folder where it is/u);
  const field = form.byTag("input")[0];
  field.value = "  acme ";
  field.dispatch("input");
  form.dispatch("submit");
  await settled();
  assert.deepEqual(calls.at(-1), ["changed"]);
  assert.deepEqual(calls.at(-2), ["rename", "work", "acme"], "the draft, trimmed");
  assert.doesNotMatch(read(rendered(page, data)), /A rename keeps the folder/u, "a rename that took closes the form");
});

test("profile detail: a removal refused, a rename cancelled, no profile open", async () => {
  const refused = fakeActions({ confirm: false });
  const node = rendered(createProfileDetailPage(refused.actions), { profile: PROFILE, profiles: PROFILES });
  buttonNamed(node, "Remove").click();
  await settled();
  assert.deepEqual(refused.calls, [["confirm", removeQuestion("work")]]);

  const cancelled = fakeActions();
  const page = createProfileDetailPage(cancelled.actions);
  buttonNamed(rendered(page, { profile: PROFILE }), "Rename").click();
  buttonNamed(rendered(page, { profile: PROFILE }), "Cancel").click();
  assert.doesNotMatch(read(rendered(page, { profile: PROFILE })), /A rename keeps the folder/u);
  assert.deepEqual(cancelled.calls, [["changed"], ["changed"]]);

  assert.match(read(page.render({ profile: null }, { now: NOW })), /No profile is open\./u);
});

test("sessions: the account new ones start on, pins with a question, and what runs where", async () => {
  assert.deepEqual(accountOptions(PROFILES), [
    ["auto", "auto"],
    ["claude", "claude"],
    ["work", "work"],
  ]);
  const data = {
    profiles: PROFILES,
    use: { active: "work", since: "2026-12-20T09:00:00.000Z", pins: { "/work/alpha": "work" } },
    sessions: {
      sessions: [
        {
          id: "pid:1",
          profile: "work",
          account: "me@example.com",
          state: "working",
          tracked: true,
          startedAt: 1,
          cwd: "/w",
          routed: true,
        },
        {
          id: "pid:2",
          profile: null,
          account: null,
          state: "unknown",
          tracked: false,
          startedAt: 0,
          cwd: null,
          routed: false,
        },
      ],
      // As the daemon sends it: pairs, in the order the sessions were met.
      byProfile: [["work", { working: 1, idle: 0, unknown: 0, total: 1, newest: 1 }]],
    },
  };
  const { actions, calls } = fakeActions({ confirm: true });
  const node = rendered(createSessionsPage(actions), data);
  const text = read(node);
  assert.match(text, /Sessions 2 running/u);
  assert.match(text, /New sessions start on work since .*\. A pinned folder keeps its own account below\./u);
  assert.match(text, /\/work\/alpha work Unpin/u);
  assert.match(text, /By profile: work: 1\./u);
  assert.match(text, /work me@example\.com working .* \/w through the router/u);
  assert.match(text, /unknown on its own login$/u);
  assert.deepEqual(sessionRows(data.sessions.sessions)[1], ["", "", "unknown", "", "", "on its own login"]);
  assert.equal(byProfile({}), "");

  const account = node.byTag("select")[0];
  account.value = "auto";
  buttonNamed(node, "Use this account").click();
  assert.deepEqual(calls.pop(), ["use", "auto"]);

  buttonNamed(node, "Unpin").click();
  await settled();
  assert.deepEqual(calls, [
    ["confirm", "Unpin /work/alpha? Sessions there start on the account every new session uses, instead of work."],
    ["unpin", "/work/alpha"],
  ]);
  assert.equal(
    unpinQuestion("/w", "a"),
    "Unpin /w? Sessions there start on the account every new session uses, instead of a.",
  );

  const form = node.byTag("form")[0];
  const folder = form.byTag("input")[0];
  const pinAccount = form.byTag("select")[0];
  folder.value = " /proj ";
  pinAccount.value = "side";
  assert.equal(form.dispatch("submit").defaultPrevented, true, "the form never posts by itself");
  assert.deepEqual(calls.pop(), ["pin", "side", "/proj"]);
  folder.value = " ".repeat(3);
  form.dispatch("submit");
  assert.equal(calls.length, 2, "a blank folder is not pinned");
});

test("sessions: what was typed survives a redraw caused by a change on the feed", () => {
  const { actions } = fakeActions();
  const page = createSessionsPage(actions);
  const data = { profiles: PROFILES, use: { active: "work", since: null, pins: {} }, sessions: { sessions: [] } };
  const form = rendered(page, data).byTag("form")[0];
  form.byTag("input")[0].value = "/proj";
  form.byTag("input")[0].dispatch("input");
  const redrawn = rendered(page, data).byTag("form")[0];
  assert.equal(redrawn.byTag("input")[0].value, "/proj");
  assert.equal(redrawn.byTag("input")[0].getAttribute("required"), "");
  redrawn.dispatch("submit");
  assert.equal(
    rendered(page, data).byTag("form")[0].byTag("input")[0].value,
    "",
    "a pin that was sent clears the folder",
  );
});

test("router: the risk text is shown and accepted before routing can be turned on", async () => {
  const { actions, calls } = fakeActions({ confirm: true, routerOn: { enabled: true } });
  const page = createRouterPage(actions);
  const table = {
    targets: { session: { kind: "session" }, alternates: { kind: "alternates" } },
    routes: { T2: { to: ["session"] }, T3: { to: ["alternates", "session"] } },
  };
  const data = { router: ROUTER, table, overview: { off: false }, ranking: RANKING, mode: MODE };
  const node = rendered(page, data);
  const text = read(node);
  assert.match(text, /Router routing off/u);
  assert.match(text, /Daemon pid 42 on port 34317, answering, 7 requests served\./u);
  assert.match(text, /a warning/u);
  assert.match(text, /sticky risk one sticky risk two/u);
  assert.match(text, /Sticky: each session stays on its own account/u);
  assert.match(text, /ml local no this machine/u);
  assert.equal(
    servingLine(ROUTER.serving),
    "In the last 5 minutes, 1 sessions answered and 0 model targets served them.",
  );
  const chains = node.byClass("chain").map((chain) =>
    chain
      .byTag("select")
      .map((pick) => pick.value)
      .join(" > "),
  );
  assert.deepEqual(
    chains,
    ["", "session > ", "alternates > session > ", "", ""],
    "one chain per tier, a spare slot to extend each",
  );
  assert.equal(read(node.find((n) => n.className === "pin")), "pinned");
  assert.match(text, /Reading the model list/u);
  assert.match(text, /Recent requests Metadata only\..* No request has gone through the router yet\./u);

  const turnOn = buttonNamed(node, "Turn routing on");
  assert.equal(turnOn.disabled, true, "nothing is sent before the risk is accepted");
  turnOn.click();
  assert.equal(calls.length, 0);

  const accept = node.byTag("input")[0];
  accept.checked = true;
  accept.dispatch("change");
  assert.deepEqual(calls, [["changed"]]);
  buttonNamed(rendered(page, data), "Turn routing on").click();
  await settled();
  assert.deepEqual(calls.slice(-3), [
    ["confirm", "Turn routing on for your Anthropic accounts anyway?"],
    ["changed"],
    ["routerOn", false],
  ]);
  assert.equal(buttonNamed(rendered(page, data), "Turn routing on").disabled, true, "accepted once per turn-on");

  const choice = rendered(page, data).byTag("select")[0];
  choice.value = "balanced";
  choice.dispatch("change");
  const balanced = read(rendered(page, data));
  assert.match(balanced, /balanced risk/u);
  assert.doesNotMatch(balanced, /sticky risk/u);
  assert.match(balanced, /Balanced: the main agent goes to the account whose room runs out first/u);
});

test("router: routing on, the mode, and the kill switch both ways", async () => {
  const { actions, calls } = fakeActions({ confirm: true });
  const page = createRouterPage(actions);
  const on = {
    router: { ...ROUTER, enabled: true, anthropic: "balanced", config: { warnings: [] } },
    overview: { off: false },
    ranking: RANKING,
    mode: MODE,
  };
  const node = rendered(page, on);
  assert.match(read(node), /routing on, balanced/u);
  assert.equal(buttonNamed(node, "Turn routing on"), null);
  buttonNamed(node, "Turn routing off").click();
  assert.deepEqual(calls.pop(), ["routerOff"]);

  const mode = node.byTag("select").find((pick) => pick.value === "claude");
  assert.deepEqual(
    mode.byTag("option").map((option) => option.textContent),
    ["claude", "auto"],
  );
  mode.value = "auto";
  buttonNamed(node, "Set mode").click();
  assert.deepEqual(calls.pop(), ["setMode", "auto"]);

  buttonNamed(node, "Switch cdeck off").click();
  await settled();
  assert.deepEqual(calls.slice(-2), [["confirm", OFF_QUESTION], ["off"]]);

  const refused = fakeActions({ confirm: false });
  buttonNamed(rendered(createRouterPage(refused.actions), on), "Switch cdeck off").click();
  await settled();
  assert.deepEqual(refused.calls, [["confirm", OFF_QUESTION]], "a no at the question switches nothing off");

  const off = { ...on, overview: { off: true, offSince: "2026-12-20T09:00:00.000Z" } };
  const back = rendered(createRouterPage(actions), off);
  assert.match(read(back), /cdeck is switched off\. Switching it on restores what was on before\./u);
  buttonNamed(back, "Switch cdeck on").click();
  assert.deepEqual(calls.pop(), ["on"]);
});

test("a dead login is said at the top of the overview and the profiles, with who to sign in as", () => {
  const actions = { open: () => {} };
  const dead = { ...PROFILES[0], builtin: false, name: "work", signIn: { why: "expired", as: "me@example.test" } };
  const overview = { ...OVERVIEW, accounts: [{ ...OVERVIEW.accounts[0], ...dead }] };
  const pages = [
    rendered(createOverviewPage(actions), { overview, ranking: RANKING }),
    rendered(createProfilesPage(actions), { profiles: [dead] }),
  ];
  for (const page of pages) assert.match(read(page), /work login expired: sign in as me@example\.test/u);
  const well = rendered(createProfilesPage(actions), { profiles: PROFILES });
  assert.doesNotMatch(read(well), /sign in as/u);
});
