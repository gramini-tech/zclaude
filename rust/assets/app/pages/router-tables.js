// The router page's tables: the class routes as they are edited, the targets,
// the model list, the accounts as the router sees them, and the recent requests.

import { button, el, select, table } from "../dom.js";
import { clock, count, inText, stamp } from "../format.js";
import { notice, section } from "../ui.js";
import { classesOf } from "../state.js";

const ROUTES_NOTE =
  "Each class of model goes to the first target that can take it, then falls back through the rest. A class with one target is pinned: when that target is spent those requests wait and then fail rather than moving somewhere else.";

/** A chain's targets without a blank or a repeat, as the daemon's validator would want it. */
export function cleanChain(slots) {
  return [...new Set(slots.filter(Boolean))];
}

/**
 * One `<select>` per position in a chain and one more to extend it. Choosing
 * in a slot rewrites the chain: a blank in the middle removes that hop, a
 * repeat is dropped. `change` is told the new chain.
 */
export function chainEditor(chain, targetNames, change) {
  const slots = [...chain, ""];
  const picks = slots.map((current, index) => {
    const blank = ["", `-- ${index === 0 ? "nowhere" : "add"} --`];
    const names = targetNames.map((name) => [name, name]);
    const pick = select([blank, ...names], current);
    pick.setAttribute("aria-label", `Target ${index + 1}`);
    pick.addEventListener("change", () => {
      const next = [...slots];
      next[index] = pick.value;
      change(cleanChain(next));
    });
    return pick;
  });
  const pin = el("span", {
    class: "pin",
    title: "When this target is spent, these requests wait and then fail rather than moving elsewhere.",
    text: "pinned",
  });
  return el("div", { class: "chain" }, ...picks, chain.length === 1 ? pin : null);
}

/** Every class with its chain to edit. `draft` holds the chains changed since the last save. */
export function routesEditor(state, draft, changed) {
  const targetNames = Object.keys(state?.targets ?? {});
  const rows = classesOf({ classes: state?.routes }).map((klass) => {
    const saved = state?.routes?.[klass]?.to ?? [];
    const chain = draft[klass] ?? saved;
    const editor = chainEditor(chain, targetNames, (next) => changed({ ...draft, [klass]: next }));
    return [klass, editor];
  });
  return table(["Class", "Chain, first target first"], rows);
}

/** What a target's selector resolves to right now, against the live model list. */
export function resolvesTo(target, models) {
  if (target.kind !== "zai") return target.model ? `${target.model} (as asked)` : "whatever was requested";
  const catalogue = models?.zai;
  if (!catalogue) return "reading the model list...";
  const list = catalogue.models ?? [];
  const wanted = String(target.model ?? "latest");
  const first = list[0]?.id ?? "nothing published";
  if (wanted === "latest") return first;
  if (wanted === "latest:fast") return (list.find((one) => one.fast) ?? list[0])?.id ?? "nothing published";
  if (list.some((one) => one.id === wanted)) return wanted;
  return `${first}, and "${wanted}" is no longer listed`;
}

export function targetsTable(targets, models) {
  const entries = Object.entries(targets ?? {});
  if (entries.length === 0) return el("p", { class: "empty", text: "The table has no target." });
  const rows = entries.map(([name, target]) => {
    const where =
      target.kind === "zai"
        ? `${target.zaiProfile ?? "Z.ai"}, ${target.model ?? "latest"}`
        : [target.profile, target.model].filter(Boolean).join(", ");
    return [name, target.kind, where, resolvesTo(target, models)];
  });
  return table(["Name", "Kind", "Where", "Resolves to"], rows);
}

/** Where the model list came from, one line per provider. */
export function modelSource(models) {
  if (!models || models.unavailable) return "";
  return Object.entries(models)
    .map(
      ([provider, catalogue]) => `${provider}: ${catalogue.source}${catalogue.detail ? ` (${catalogue.detail})` : ""}`,
    )
    .join("; ");
}

function modelRows(catalogue) {
  return (catalogue.models ?? []).map((model) => [
    model.id,
    model.label ?? "",
    count(model.contextWindow),
    count(model.maxOutput),
    model.releasedAt ?? "",
    model.fast ? "yes" : "",
  ]);
}

/** One table per provider; why the list is missing when it is. */
export function modelsTables(models) {
  if (!models) return el("p", { class: "empty", text: "Reading the model list..." });
  if (models.unavailable) return notice(`The model list could not be read: ${models.unavailable}`, "error");
  const providers = Object.keys(models);
  if (providers.length === 0) return el("p", { class: "empty", text: "No provider lists a model." });
  const head = ["Model", "Label", "Context", "Max output", "Released", "Fast"];
  return el(
    "div",
    { class: "stack" },
    ...providers.map((provider) =>
      el("div", {}, el("h3", { text: provider }), table(head, modelRows(models[provider]))),
    ),
  );
}

/** An account's state in two words. */
export function accountState(account) {
  if (account.quarantined) return "quarantined";
  if (account.signedOut) return "signed out";
  if (account.refreshExpired) return "login expired";
  return "ok";
}

function windowPct(windows, name) {
  const win = (windows ?? []).find((candidate) => candidate.name === name);
  return win ? `${Math.round(win.pct)}%` : "";
}

/** The accounts as the router ranks them, with their two windows. */
export function accountsTable(ranking) {
  const accounts = ranking?.accounts ?? [];
  if (accounts.length === 0) return el("p", { class: "empty", text: "No Claude account yet." });
  const rows = accounts.map((account) => [
    account.name,
    account.plan ?? "",
    accountState(account),
    windowPct(account.windows, "fiveHour"),
    windowPct(account.windows, "weekly"),
  ]);
  return table(["Account", "Plan", "State", "5-hour", "Weekly"], rows);
}

export function sittingOutText(list, now = Date.now()) {
  if (!list || list.length === 0) return "Nobody is sitting out.";
  const names = list.map(
    (one) =>
      `${one.name}${one.klass ? ` for ${one.klass}` : ""} until ${clock(one.until)} (${inText(one.until, now)}), ${one.why}`,
  );
  return `Sitting out: ${names.join("; ")}.`;
}

function statusTone(status) {
  if (status >= 200 && status < 300) return "ok";
  return status === 429 ? "wait" : "bad";
}

/** One request as a row: when, which class, who answered, with what, and how it went. */
export function requestRow(entry) {
  const via =
    entry.via && entry.via !== entry.target ? `${entry.target ?? ""} then ${entry.via}` : (entry.target ?? "");
  const status = el("span", { class: `status ${statusTone(entry.status)}`, text: String(entry.status ?? "") });
  const tokens = entry.usage ? `${entry.usage.input ?? 0} in, ${entry.usage.output ?? 0} out` : "";
  return [stamp(entry.at), entry.klass ?? "", via, entry.model ?? "", status, String(entry.ms ?? ""), tokens];
}

export function requestsTable(log) {
  const entries = log?.entries ?? [];
  if (entries.length === 0) return el("p", { class: "empty", text: "No request has gone through the router yet." });
  return table(["At", "Class", "Target", "Model", "Status", "ms", "Tokens"], entries.map(requestRow));
}

export function totalsLine(state) {
  const summary = state?.summary;
  if (!summary) return "";
  return `${count(summary.requests)} requests, ${count(summary.tokens)} tokens.`;
}

/** The routes with their note, the save button once a chain was changed, and the refusal when there was one. */
export function routesBlock(state, view, handlers) {
  const save = button("Save routes", handlers.save, "primary");
  save.disabled = Object.keys(view.draft).length === 0;
  const error = view.error ? notice(view.error, "error") : null;
  return el(
    "div",
    { class: "stack" },
    el("p", { class: "muted", text: ROUTES_NOTE }),
    error,
    routesEditor(state, view.draft, handlers.change),
    el("div", { class: "actions" }, save),
  );
}

export function targetsBlock(state, models) {
  const note =
    "A Z.ai target names a selector rather than a version. latest and latest:fast are resolved against what the provider publishes when a request is sent, so the list here does not go stale when they ship something new.";
  return el("div", { class: "stack" }, el("p", { class: "muted", text: note }), targetsTable(state?.targets, models));
}

export function modelsBlock(models, view, refresh) {
  const label = view.refreshing ? "Reading the providers..." : "Refresh the model list";
  const refresh_ = button(label, refresh);
  refresh_.disabled = view.refreshing;
  const source = modelSource(models);
  return el(
    "div",
    { class: "stack" },
    modelsTables(models),
    source ? el("p", { class: "muted", text: source }) : null,
    el("div", { class: "actions" }, refresh_),
  );
}

/** The accounts as the router ranks them, and who sits out. */
export function accountsBlock(ranking, now = Date.now()) {
  return section(
    "Accounts",
    accountsTable(ranking),
    el("p", { class: "muted", text: sittingOutText(ranking?.sittingOut, now) }),
  );
}

/** The newest requests, metadata only, and the totals. */
export function requestsBlock(state, log) {
  const note = "Metadata only. No prompts and no responses are recorded here, by this page or by the router.";
  return section(
    "Recent requests",
    el("p", { class: "muted", text: `${totalsLine(state)} ${note}` }),
    requestsTable(log),
  );
}
