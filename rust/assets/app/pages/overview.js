// The overview: cdeck and the router as pills, who goes next per class, the
// accounts with their usage windows, who sits out, and when the next re-rank is.

import { el } from "../dom.js";
import { clock, dateTime, inText, level, resetsText, rightNow } from "../format.js";
import { tiersOf } from "../state.js";
import { head, notice, pill, section } from "../ui.js";
import { createLockUi, PADLOCK } from "./lock.js";
import { signInBanner } from "./sign-in.js";

const WINDOW_NAMES = { fiveHour: "5-hour", weekly: "Weekly" };

/** cdeck on or off, the router, the permission mode. */
export function pills(overview) {
  const router = overview?.router ?? {};
  const bypass = overview?.permissionMode === "bypass";
  return [
    pill("cdeck", overview ? (overview.off ? "off" : "on") : "...", overview?.off ? "hot" : "ok"),
    pill("router", router.enabled ? `on, ${router.mode ?? "sticky"}` : "off", router.enabled ? "ok" : "warn"),
    pill("permissions", overview?.permissionMode ?? "claude", bypass ? "hot" : ""),
  ];
}

export function offNotice(overview) {
  if (!overview?.off) return null;
  const since = overview.offSince ? ` since ${dateTime(overview.offSince)}` : "";
  const text = `cdeck is switched off${since}. No session starts until it is switched on again.`;
  return notice(text, "error");
}

/** Said only where the machine's clock is wrong, or nobody could check it. */
export function clockNotice(overview) {
  const clock = overview?.clock;
  return clock && !clock.is_well ? notice(`Clock: ${clock.says}.`, "warn") : null;
}

/** One usage window: its name, how full, when it resets, and the bar. */
export function windowRow(win, now = rightNow()) {
  const pct = Math.max(0, Math.min(100, Number(win.pct) || 0));
  const fill = el("div", { class: level(pct, win.critical) });
  // CSSOM writes are allowed by the page's style-src 'self' policy; inline style attributes are not.
  fill.style.width = `${pct}%`;
  const name = `${WINDOW_NAMES[win.name] ?? win.name}${win.critical ? " (critical)" : ""}`;
  const figure = el("span", { class: "pct", text: `${Math.round(pct)}%` });
  const label = el("div", { class: "window-label" }, el("span", { text: name }), figure);
  label.append(` ${resetsText(win.resetsAtMs, now)}`);
  return el("div", { class: "window" }, label, el("div", { class: "bar" }, fill));
}

/** `lock` is the page's lock toggle (lock.js); without one the card only shows the padlock. */
export function accountCard(account, now = rightNow(), lock = null) {
  const flags = [
    account.locked && `${PADLOCK} locked`,
    account.signedOut && "signed out",
    account.refreshExpired && "login expired",
    account.quarantined && "quarantined",
    account.drifted && "signed in to another account",
  ].filter(Boolean);
  const title = el("div", { class: "card-head" }, el("span", { class: "name", text: account.name }));
  title.append(el("span", { class: "plan", text: account.plan ?? "" }));
  const card = el("article", { class: "card" }, title);
  // A card with no flag has no flag row (append(null) would write the word "null" into a real page).
  if (flags.length > 0) {
    card.append(el("div", { class: "flags" }, ...flags.map((flag) => el("span", { class: "flag", text: flag }))));
  }
  if (account.windows?.length > 0) for (const win of account.windows) card.append(windowRow(win, now));
  else card.append(el("p", { class: "empty", text: "No usage seen yet." }));
  const sessions = account.sessions === 1 ? "1 session open" : `${account.sessions ?? 0} sessions open`;
  const perWeek = account.windowsPerWeek ? `, ${account.windowsPerWeek} windows a week` : "";
  card.append(el("div", { class: "card-foot", text: `${sessions}${perWeek}` }));
  if (lock) card.append(lock.controls(account, now));
  return card;
}

/** "spend by HH:MM" for an account whose quota runs out; for one without a deadline, why it has none. */
export function deadlineText(deadline, now = rightNow(), paid = "plan") {
  if (!deadline) return paid === "tokens" ? "paid per token" : "no deadline";
  if (deadline <= now) return `spending since ${clock(deadline)}`;
  return `spend by ${clock(deadline)} (${inText(deadline, now)})`;
}

function orderRow(row, now) {
  const when = el("span", { class: "muted", text: ` ${deadlineText(row.deadline, now, row.paid)}` });
  return el("li", {}, el("span", { text: row.name }), when);
}

/** One tier's order: who goes next on top, the rest below, each with its deadline. */
export function orderCard(tier, rows, now = rightNow()) {
  const [next, ...rest] = rows ?? [];
  const body = [];
  if (!next) body.push(el("p", { class: "empty", text: `No account can take ${tier} work right now.` }));
  else {
    const nextName = el("b", { text: next.name });
    const nextWhen = el("span", { class: "muted", text: ` ${deadlineText(next.deadline, now, next.paid)}` });
    body.push(el("div", { class: "next" }, el("span", { class: "k", text: "Next" }), nextName, nextWhen));
    if (rest.length > 0) body.push(el("ol", { class: "order" }, ...rest.map((row) => orderRow(row, now))));
  }
  return el("article", { class: "card order-card" }, el("h3", { text: tier }), ...body);
}

export function sittingOutList(list, now = rightNow()) {
  if (!list || list.length === 0) return el("p", { class: "empty", text: "Nobody is sitting out." });
  const rows = list.map((row) => {
    const until = ` ${row.tier ?? "every tier"}, until ${clock(row.until)} (${inText(row.until, now)})`;
    return el(
      "li",
      {},
      el("b", { text: row.name }),
      el("span", { class: "muted", text: until }),
      el("span", { class: "why", text: row.why }),
    );
  });
  return el("ul", { class: "rows" }, ...rows);
}

/** When the ranking was made and when the next re-rank is due. */
export function rankFoot(ranking, now = rightNow()) {
  if (!ranking) return "";
  const next = ranking.nextEvent
    ? ` Next re-rank ${clock(ranking.nextEvent)} (${inText(ranking.nextEvent, now)}).`
    : "";
  return `Ranked at ${clock(ranking.at)}.${next}`;
}

/** Who goes next, per tier, in the page's fixed tier order. */
export function orderSection(ranking, now = rightNow()) {
  const tiers = ranking?.tiers ?? {};
  const cards = tiersOf(ranking).map((tier) => orderCard(tier, tiers[tier], now));
  return section("Who goes next", el("div", { class: "cards" }, ...cards));
}

/** The profiles that are not ranked: `accounts` have their card already. */
export function otherProfiles(profiles, accounts = []) {
  const ranked = new Set(accounts.map((account) => account.name));
  const others = (profiles ?? []).filter((profile) => !ranked.has(profile.name));
  if (others.length === 0) return null;
  const rows = others.map((profile) => {
    const kind = [profile.label, profile.url].filter(Boolean).join(", ");
    return el("li", {}, el("span", { text: profile.name }), el("span", { class: "muted", text: ` ${kind}` }));
  });
  return section("Other profiles", el("ul", { class: "rows" }, ...rows));
}

export function createOverviewPage(actions = null) {
  const lock = actions ? createLockUi(actions) : null;
  return {
    render(data, { now = rightNow() } = {}) {
      const { overview, ranking } = data;
      const accounts = overview?.accounts ?? [];
      const cards = accounts.map((account) => accountCard(account, now, lock));
      const title = head("Overview", el("div", { class: "pills" }, ...pills(overview)));
      const rank = el("footer", { class: "foot", text: rankFoot(ranking, now) });
      return el(
        "section",
        {},
        title,
        signInBanner(accounts, actions),
        offNotice(overview),
        clockNotice(overview),
        orderSection(ranking, now),
        section("Sitting out", sittingOutList(ranking?.sittingOut, now), rank),
        section(
          "Accounts",
          accounts.length > 0
            ? el("div", { class: "cards" }, ...cards)
            : el("p", { class: "empty", text: "No accounts yet." }),
        ),
        otherProfiles(overview?.profiles, accounts),
        overview?.version ? el("footer", { class: "foot", text: `daemon ${overview.version}` }) : null,
      );
    },
  };
}
