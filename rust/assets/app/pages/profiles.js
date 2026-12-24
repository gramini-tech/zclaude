// The profiles: every login and model server on this machine, with a check
// for each, and the list of what a check found.

import { button, el, table } from "../dom.js";
import { head, link, notice } from "../ui.js";
import { PADLOCK } from "./lock.js";
import { signInBanner, signInText } from "./sign-in.js";

/** `config + history` for what a profile shares. */
export function shareText(share) {
  const parts = [share?.config && "config", share?.history && "history"].filter(Boolean);
  return parts.length === 0 ? "nothing" : parts.join(" + ");
}

export function providerText(row) {
  if (row.provider === "zai") return "Z.ai";
  if (row.provider === "local") return `local, ${row.model?.id ?? row.model ?? "model"}`;
  return row.provider === "anthropic" || !row.provider ? "Anthropic" : row.provider;
}

/** One problem as the page lists it: what is wrong, and how to fix it when the daemon said. */
export function problemRow(problem) {
  const fix = problem.fix ? el("span", { class: "muted", text: ` Fix: ${problem.fix}` }) : null;
  return el("li", {}, el("span", { text: problem.what }), fix);
}

/** The result of one check. */
export function checkReport(report) {
  if (!report) return null;
  const count = report.problems.length;
  if (count === 0) return notice(`No problems found on ${report.name}.`, "ok");
  const plural = count === 1 ? "" : "s";
  const title = el("p", { text: `${count} problem${plural} on ${report.name}:` });
  const list = el("ul", { class: "rows" }, ...report.problems.map(problemRow));
  return el("div", { class: "notice error", role: "status" }, title, list);
}

function rowCells(row, actions) {
  const managed = !row.builtin;
  const name = managed
    ? button(row.name, () => actions.open("profile", row.name), "link")
    : el("span", {}, el("b", { text: row.name }), el("span", { class: "muted", text: " (the default login)" }));
  const check = managed ? button("Check", () => actions.check(row.name)) : null;
  const label = row.locked ? el("span", {}, name, ` ${PADLOCK}`) : name;
  return [
    label,
    providerText(row),
    row.account ?? "",
    signInText(row) || (row.signedIn ? "yes" : "no"),
    shareText(row.share),
    check,
  ];
}

/** One row per profile; "Open" and "Check" for the ones cdeck manages. */
export function profileRows(profiles, actions) {
  return profiles.map((row) => rowCells(row, actions));
}

export function createProfilesPage(actions) {
  const view = { report: null };

  async function check(name) {
    const problems = await actions.check(name);
    view.report = { name, problems: problems ?? [] };
    actions.changed();
  }

  return {
    render(data) {
      const { profiles } = data;
      const count = el("span", { class: "muted", text: `${profiles.length} on this machine` });
      const add = link("Add a profile", "add");
      const body =
        profiles.length === 0
          ? el("p", {
              class: "empty",
              text: "No profiles yet. Add one with the button above, or from a terminal with `cdeck account add`.",
            })
          : table(
              ["Name", "Provider", "Account", "Signed in", "Shares", ""],
              profileRows(profiles, { ...actions, check }),
            );
      return el(
        "section",
        {},
        head("Profiles", count, add),
        signInBanner(profiles, actions),
        checkReport(view.report),
        body,
      );
    },
  };
}
