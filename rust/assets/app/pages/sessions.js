// Sessions: the deck (what asks for you and every team), then which account new
// sessions start on, the folders that keep one of their own, and everything
// running with the profile each runs on.

import { button, el, input, labelled, select, table } from "../dom.js";
import { dateTime } from "../format.js";
import { buttonRow, head, notice, section } from "../ui.js";
import { createDeck } from "./deck.js";

const BUILTIN_ACCOUNTS = ["auto", "claude"];

/** The accounts a session can start on: the two built-ins and every login that is not a model server. */
export function accountOptions(profiles) {
  const named = (profiles ?? []).filter((row) => !row.builtin && row.provider !== "local").map((row) => row.name);
  return [...new Set([...BUILTIN_ACCOUNTS, ...named])].map((name) => [name, name]);
}

/** "New sessions start on X (since ...)", and the choice to change it. `draft` keeps what was chosen across a redraw. */
export function startOn(data, actions, draft = {}) {
  const { use, profiles } = data;
  const choice = select(accountOptions(profiles), draft.useAccount ?? use?.active ?? "claude");
  choice.addEventListener("change", () => {
    draft.useAccount = choice.value;
  });
  const since = use?.since ? ` since ${dateTime(use.since)}` : "";
  const line = el("p", {}, el("b", { text: use?.active ?? "..." }));
  line.append(el("span", { class: "muted", text: `${since}. A pinned folder keeps its own account below.` }));
  const useButton = button("Use this account", () => actions.use(choice.value), "primary");
  return section("New sessions start on", line, buttonRow(labelled("Account", choice), useButton));
}

export function unpinQuestion(dir, account) {
  return `Unpin ${dir}? Sessions there start on the account every new session uses, instead of ${account}.`;
}

export function pinRows(pins, actions) {
  return Object.entries(pins ?? {}).map(([dir, account]) => {
    const unpin = button("Unpin", () => {
      if (actions.confirm(unpinQuestion(dir, account))) actions.unpin(dir);
    });
    return [dir, account, unpin];
  });
}

/** The folder and account to pin. `draft` keeps what was typed across a redraw (a change on the feed redraws the page). */
export function pinForm(data, actions, draft = {}) {
  const { use, profiles } = data;
  const folder = input(draft.pinFolder ?? "", { placeholder: "/absolute/path/to/project", required: true });
  const choice = select(accountOptions(profiles), draft.pinAccount ?? use?.active ?? "claude");
  const submit = (event) => {
    event.preventDefault();
    if (!folder.value.trim()) return;
    draft.pinFolder = "";
    actions.pin(choice.value, folder.value.trim());
  };
  folder.addEventListener("input", () => {
    draft.pinFolder = folder.value;
  });
  choice.addEventListener("change", () => {
    draft.pinAccount = choice.value;
  });
  const pin = button("Pin folder", null, "primary");
  pin.type = "submit";
  return el(
    "form",
    { class: "form", on: { submit } },
    labelled("Folder", folder),
    labelled("Account", choice),
    buttonRow(pin),
  );
}

function sessionRow(session) {
  const started = session.tracked ? dateTime(session.startedAt) : "";
  const requests = session.routed ? "through the router" : "on its own login";
  return [session.profile ?? "", session.account ?? "", session.state ?? "", started, session.cwd ?? "", requests];
}

export function sessionRows(sessions) {
  return (sessions ?? []).map(sessionRow);
}

/** The counts by profile as one line: `work: 4, side: 1`. */
export function byProfile(sessions) {
  const counts = Object.entries(sessions?.byProfile ?? {});
  const parts = counts.map(([profile, count]) => {
    const total = typeof count === "number" ? count : (count.total ?? 0);
    return `${profile}: ${total}`;
  });
  return parts.length === 0 ? "" : `By profile: ${parts.join(", ")}.`;
}

function runningBlock(data) {
  const sessions = data.sessions?.sessions ?? [];
  const body =
    sessions.length === 0
      ? el("p", { class: "empty", text: "No session is running." })
      : table(["Profile", "Account", "State", "Started", "Folder", "Requests go"], sessionRows(sessions));
  return section("Running", notice(byProfile(data.sessions)), body);
}

export function createSessionsPage(actions) {
  const draft = {};
  let parts = null;
  function build() {
    const deck = createDeck(actions);
    const top = el("div", {});
    const rest = el("div", {});
    return { deck, top, rest, node: el("section", {}, top, deck.node, rest) };
  }
  return {
    // The deck holds what is being typed into its forms, so the page's node stays.
    kept: true,
    render(data, { now } = {}) {
      parts ??= build();
      const count = data.sessions?.sessions?.length ?? 0;
      parts.top.replaceChildren(head("Sessions", el("span", { class: "muted", text: `${count} running` })));
      const pins = data.use?.pins ?? {};
      const pinned =
        Object.keys(pins).length === 0
          ? el("p", { class: "empty", text: "No folder is pinned." })
          : table(["Folder", "Account", ""], pinRows(pins, actions));
      parts.rest.replaceChildren(
        startOn(data, actions, draft),
        section("Pinned folders", pinned, pinForm(data, actions, draft)),
        runningBlock(data),
      );
      parts.deck.update(data, now);
      return parts.node;
    },
    leave() {
      parts?.deck.stop();
      parts = null;
    },
  };
}
