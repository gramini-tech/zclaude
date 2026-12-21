// The menu the item's click opens: where new sessions start (Auto, the default login,
// every profile), this folder's pin, the router, and the rest. Each section is labelled,
// every row is one line, and the current choice is ticked.
//
// Pure: no VS Code, no child processes.
//
// One constraint shapes this list and the status bar text (hover.js). Both are drawn in
// the editor's UI font, which is proportional and offers no styling hook, so nothing there
// can be lined up or drawn as a gauge: blocks are proportional too, and rules render as
// one unbroken line whatever their value. Inside a fenced block in the hover the font is
// fixed. So the numbers go in the hover and the list carries names and who they are.

"use strict";

const { AUTO, DEFAULT_LOGIN, NEEDS_SIGN_IN, STATES, accountOf, usageByName } = require("./accounts.js");
const { usageText } = require("./usage.js");
const { isManual } = require("./lock.js");
const { assignable, rolesText } = require("./roles.js");

const ACTIONS = Object.freeze({
  use: "zclaude.action.use",
  routerSticky: "zclaude.action.routerSticky",
  routerBalanced: "zclaude.action.routerBalanced",
  routerOff: "zclaude.action.routerOff",
  off: "zclaude.action.off",
  syncOn: "zclaude.action.syncOn",
  syncNow: "zclaude.action.syncNow",
  syncLogin: "zclaude.action.syncLogin",
  pin: "zclaude.action.pin",
  unpin: "zclaude.action.unpin",
  refresh: "zclaude.action.refresh",
  add: "zclaude.action.add",
  lock: "zclaude.action.lock",
  unlock: "zclaude.action.unlock",
  console: "zclaude.action.console",
  setRoles: "zclaude.action.setRoles",
  rolesMode: "zclaude.action.rolesMode",
  remove: "zclaude.action.remove",
});
/** The router's rows in the menu: its three states, the current one ticked. */
function routerItems(router) {
  if (!router) return [];
  const current = router.enabled ? (router.anthropic === "balanced" ? "balanced" : "sticky") : "off";
  const mark = (state) => (current === state ? "$(check)" : "$(blank)");
  return [
    { label: "Router", kind: -1 },
    {
      label: `${mark("sticky")} Sticky`,
      description: "each session keeps its account; helpers take subagent work",
      action: ACTIONS.routerSticky,
      here: current === "sticky",
    },
    {
      label: `${mark("balanced")} Balanced`,
      description: "spread every request across your accounts",
      action: ACTIONS.routerBalanced,
      here: current === "balanced",
    },
    {
      label: `${mark("off")} Off`,
      description: "straight to Anthropic on the account in use",
      action: ACTIONS.routerOff,
      here: current === "off",
    },
  ];
}

/** One account's line in the menu: its windows and what runs on it, or why there are none. */
function accountDescription(entry, usage, counts) {
  const running = counts?.total
    ? `${counts.working > 0 ? "$(circle-filled)" : "$(circle-outline)"} ${counts.total}`
    : "";
  return [menuUsage(usage) || shortAccount(entry), running].filter(Boolean).join(" ".repeat(3));
}

/** "5h 54% · wk 42%", with a model's own week only once it has been used. */
function menuUsage(usage) {
  if (!usage || Object.hasOwn(STATES, usage.state)) return usageText(usage);
  const used = (usage.scoped ?? []).filter((scope) => Math.round(scope.pct) > 0);
  return usageText({ ...usage, scoped: used });
}

/** "vipinr · Hoomanely Inc", for a row with no numbers to show. */
function shortAccount(entry) {
  const account = accountOf(entry);
  return account.replace(/@[^ ]+/u, "");
}

/** Set a profile's roles, and the routing mode, once there is a profile to give one to. */
function rolesRows(entries, roles) {
  if (assignable(entries).length === 0) return [];
  return [
    {
      label: "$(organization) Set a profile's roles…",
      description: "master, researcher, coding, documentation",
      action: ACTIONS.setRoles,
    },
    {
      label: "$(settings-gear) Routing mode…",
      description: roles?.mode ? `now ${roles.mode}` : "failover or balance",
      action: ACTIONS.rolesMode,
    },
  ];
}

/** "Lock an account…" when one is free to lock, "Unlock an account…" when the person locked one. */
function lockRows(entries) {
  const accounts = entries.filter((entry) => entry.primary !== false);
  const lock = {
    label: "$(lock) Lock an account…",
    description: "take it out of contention while you use it elsewhere",
    action: ACTIONS.lock,
  };
  const unlock = { label: "$(unlock) Unlock an account…", action: ACTIONS.unlock };
  return [
    accounts.some((entry) => !entry.locked) ? lock : null,
    accounts.some((entry) => isManual(entry.locked)) ? unlock : null,
  ].filter(Boolean);
}

/** "Sign in another machine…", once sync is on and another machine syncs. */
function signInMachineRow(sync) {
  if (!sync?.enabled || (sync.machines ?? []).length === 0) return [];
  return [
    {
      label: "$(device-desktop) Sign in another machine…",
      description: "its Claude accounts, from this browser",
      action: ACTIONS.syncLogin,
    },
  ];
}

/**
 * The menu: where new sessions start (Auto, the default login, every
 * profile), this folder's pin, the router, and the rest. Each section is
 * labelled, every row is one line, and the current choice is ticked.
 *
 * @param {{entries?: Array<object>, chosen?: {account: string, pinned: boolean} | null, folder?: string | null, auto?: {profile?: string, reason?: string} | null, busy?: Record<string, object>, router?: object | null, sync?: object | null, roles?: object | null}} args
 */
function quickPickItems({
  entries = [],
  chosen = null,
  folder = null,
  auto = null,
  busy = {},
  router = null,
  sync = null,
  roles = null,
}) {
  const usage = usageByName(entries);
  const current = chosen?.account ?? DEFAULT_LOGIN;
  const mark = (here) => (here ? "$(check)" : "$(blank)");
  const accounts = entries
    .filter((entry) => entry.primary !== false)
    .map((entry) => {
      const needsSignIn = NEEDS_SIGN_IN.has(usage[entry.name]?.state);
      const drifted = entry.binding?.state === "drifted" ? `$(warning) signed in as ${entry.binding.signedInAs}` : null;
      const detail =
        drifted ??
        (needsSignIn ? "$(key) sign in needed" : accountDescription(entry, usage[entry.name], busy[entry.name]));
      return {
        label: `${mark(entry.name === current)} ${entry.name === DEFAULT_LOGIN ? "Default login" : entry.name}`,
        description: [entry.locked ? "$(lock) locked" : null, detail, rolesText(entry) || null]
          .filter(Boolean)
          .join(" ".repeat(3)),
        action: ACTIONS.use,
        name: entry.name,
        here: entry.name === current,
        needsSignIn,
      };
    });
  const pinning = folder
    ? [
        { label: "This folder", kind: -1 },
        chosen?.pinned
          ? { label: "$(pinned) Unpin", description: "follow the machine's account again", action: ACTIONS.unpin }
          : { label: "$(pin) Pin to an account…", description: "only sessions in this folder", action: ACTIONS.pin },
      ]
    : [];
  const syncRow = sync?.enabled
    ? { label: "$(cloud) Sync now", action: ACTIONS.syncNow }
    : { label: "$(cloud) Set up sync…", description: "same profiles on your other machines", action: ACTIONS.syncOn };
  return [
    { label: "New sessions start on", kind: -1 },
    {
      label: `${mark(current === AUTO)} $(sparkle) Auto`,
      description: auto?.profile ? `ranked first now: ${auto.profile}` : "the account the router ranks first",
      action: ACTIONS.use,
      name: AUTO,
      here: current === AUTO,
    },
    ...accounts,
    ...pinning,
    ...routerItems(router),
    { label: "More", kind: -1 },
    ...(sync ? [syncRow] : []),
    ...signInMachineRow(sync),
    { label: "$(add) Add account…", action: ACTIONS.add },
    ...lockRows(entries),
    ...rolesRows(entries, roles),
    {
      label: "$(browser) Open the console",
      description: "the management page, in an editor tab",
      action: ACTIONS.console,
    },
    { label: "$(trash) Remove account…", action: ACTIONS.remove },
    { label: "$(refresh) Refresh usage", action: ACTIONS.refresh },
    {
      label: "$(debug-disconnect) Turn zclaude off",
      description: "every session on your default login",
      action: ACTIONS.off,
    },
  ];
}

module.exports = { ACTIONS, quickPickItems };
