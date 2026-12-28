// The router page: on or off and in which mode, the risk text a turn-on asks
// you to read, the class routes as they are edited, the targets, the model
// list, the accounts, the recent requests, the alternates, the permission mode
// and the kill switch. The tables are drawn by router-tables.js.

import { button, el, labelled, select, table } from "../dom.js";
import { clock, parseTokens, rightNow } from "../format.js";
import { buttonRow, head, notice, pill, section } from "../ui.js";
import { accountsBlock, modelsBlock, requestsBlock, routesBlock, targetsBlock, TYPE_IT } from "./router-tables.js";

const MODES = [
  [
    "sticky",
    "Sticky: each session stays on its own account; T3 and T4 (sonnet- and haiku-class) work goes to your alternates first.",
  ],
  [
    "balanced",
    "Balanced: the main agent goes to the account whose room runs out first, and each conversation stays where its cache is until another account's room would lapse much sooner.",
  ],
];
const ON_QUESTION = "Turn routing on for your Anthropic accounts anyway?";
export const OFF_QUESTION = "Switch cdeck off? No session starts until it is switched on again.";

function modeText(mode) {
  return MODES.find(([value]) => value === mode)?.[1] ?? "";
}

/** The daemon behind the router: pid, port, whether it answers, what it served. */
export function daemonLine(running) {
  if (!running) return el("p", { class: "empty", text: "The daemon is not running." });
  const answering = running.live ? "answering" : "not answering";
  const text = `Daemon pid ${running.pid} on port ${running.port}, ${answering}, ${running.health?.served ?? 0} requests served.`;
  return el("p", { class: "muted", text });
}

/** The risk text of one mode, as the daemon wrote it. */
export function riskPanel(lines, mode) {
  const items = (lines ?? []).map((line) => el("li", { text: line }));
  const list = el("ol", {}, ...items);
  return el(
    "div",
    { class: "risk" },
    el("h3", { text: "What routing risks" }),
    el("p", { class: "muted", text: modeText(mode) }),
    list,
  );
}

export function alternatesTable(alternates) {
  if (!alternates || alternates.length === 0) {
    const text = "No alternates. `cdeck account add <name> --provider local` adds a server of your own.";
    return el("p", { class: "empty", text });
  }
  const rows = alternates.map((alternate) => {
    const up = alternate.up === null ? "" : alternate.up ? "yes" : "no";
    return [alternate.name, alternate.kind, up, alternate.detail];
  });
  return table(["Name", "Kind", "Up", "Detail"], rows);
}

export function servingLine(serving) {
  const minutes = Math.round((serving?.windowMs ?? 0) / 60_000);
  const accounts = serving?.accounts?.length ?? 0;
  const models = serving?.models?.length ?? 0;
  return `In the last ${minutes} minutes, ${accounts} sessions answered and ${models} model targets served them.`;
}

/** The permission mode choice. */
export function modeForm(mode, actions) {
  if (!mode) return null;
  const choice = select(
    mode.modes.map((name) => [name, name]),
    mode.mode,
  );
  const save = button("Set mode", () => actions.setMode(choice.value), "primary");
  return section(
    "Permission mode",
    el("p", { class: "muted", text: mode.text }),
    buttonRow(labelled("Mode", choice), save),
  );
}

function offSwitch(actions) {
  const text = el("p", { text: "cdeck is switched off. Switching it on restores what was on before." });
  const on = button("Switch cdeck on", () => actions.on(), "primary");
  return section("Kill switch", text, buttonRow(on));
}

function onSwitch(actions) {
  const text = el("p", { class: "muted", text: "Off stops every session cdeck starts, and the routing." });
  const off = button(
    "Switch cdeck off",
    async () => {
      if (await actions.confirm(OFF_QUESTION)) actions.off();
    },
    "danger",
  );
  return section("Kill switch", text, buttonRow(off));
}

/** The kill switch as it stands. */
export function killSwitch(overview, actions) {
  return overview?.off ? offSwitch(actions) : onSwitch(actions);
}

export function createRouterPage(actions) {
  const view = {
    mode: "sticky",
    accepted: false,
    draft: {},
    error: null,
    refreshing: false,
    /** What was typed in a model's context field, by model id. */
    drafts: {},
  };

  function modeChoice() {
    const choice = select(
      MODES.map(([value]) => value),
      view.mode,
    );
    choice.addEventListener("change", () => {
      view.mode = choice.value;
      view.accepted = false;
      actions.changed();
    });
    return labelled("Mode", choice);
  }

  function acceptance() {
    const box = el("input", { type: "checkbox" });
    box.checked = view.accepted;
    box.addEventListener("change", () => {
      view.accepted = box.checked;
      actions.changed();
    });
    return el("label", { class: "field check" }, box, ` I have read what ${view.mode} routing risks.`);
  }

  function turnOn() {
    const on = button(
      "Turn routing on",
      async () => {
        const yes = await actions.confirm(ON_QUESTION);
        view.accepted = false;
        actions.changed();
        if (yes) actions.routerOn(view.mode === "balanced");
      },
      "primary",
    );
    on.disabled = !view.accepted;
    return on;
  }

  function consentPanel(router) {
    return section(
      "Turn routing on",
      buttonRow(modeChoice()),
      riskPanel(router.risk?.[view.mode], view.mode),
      acceptance(),
      buttonRow(turnOn()),
    );
  }

  function routingBlock(data) {
    const { router, ranking } = data;
    const warnings = router.config?.warnings ?? [];
    const tablePath = el("p", { class: "muted", text: `Table: ${router.config?.path ?? ""}` });
    const off =
      router.enabled === true
        ? buttonRow(
            button("Turn routing off", () => actions.routerOff()),
            el("span", { class: "muted", text: ` Last re-ranked ${clock(ranking?.at)}.` }),
          )
        : null;
    return section(
      "Routing",
      daemonLine(router.running),
      warnings.length > 0 ? notice(warnings.join(" "), "error") : null,
      tablePath,
      off,
    );
  }

  /** The routes as saved, the draft since, a refusal, and Save. */
  function routes(data) {
    const stale = Object.values(data.router.routes ?? {})
      .map((route) => route.detail)
      .filter(Boolean);
    const warning = stale.length > 0 ? notice(stale.join("; "), "error") : null;
    const handlers = {
      change: (draft) => {
        view.draft = draft;
        view.error = null;
        actions.changed();
      },
      save: async () => {
        const saved = await actions.saveRoutes(view.draft);
        view.draft = saved.left ?? {};
        view.error = saved.error ?? null;
        actions.changed();
      },
    };
    return section("Routes", routesBlock(data.table, view, handlers), warning);
  }

  /** The models with each context window's editor. */
  function models(data) {
    const refresh = async () => {
      view.refreshing = true;
      actions.changed();
      await actions.refreshModels();
      view.refreshing = false;
      actions.changed();
    };
    /** Type it as here, or say why not; nothing is sent for what is not a count. */
    const set = async (id, typed) => {
      const tokens = parseTokens(typed);
      if (tokens === null) {
        view.error = { id, text: TYPE_IT };
        actions.changed();
        return;
      }
      view.error = null;
      const saved = await actions.setContext(id, tokens);
      if (saved.ok) {
        delete view.drafts[id];
      } else {
        view.error = { id, text: saved.error ?? "The daemon did not take it." };
      }
      actions.changed();
    };
    const clear = async (id) => {
      view.error = null;
      const cleared = await actions.setContext(id, null);
      if (!cleared.ok) view.error = { id, text: cleared.error ?? "The daemon did not take it." };
      actions.changed();
    };
    const handlers = { refresh, set, clear };
    return section("Models", modelsBlock(data.models, view, handlers));
  }

  return {
    render(data, { now = rightNow() } = {}) {
      const { router } = data;
      if (!router) {
        return el("section", {}, head("Router"), el("p", { class: "empty", text: "Reading the router..." }));
      }
      const tone = router.enabled ? "ok" : "warn";
      const state = pill("routing", router.enabled ? `on, ${router.anthropic ?? "sticky"}` : "off", tone);
      const title = head("Router", el("div", { class: "pills" }, state));
      const traffic = section("Traffic", notice(servingLine(router.serving)));
      return el(
        "section",
        {},
        title,
        routingBlock(data),
        router.enabled ? null : consentPanel(router),
        routes(data),
        section("Targets", targetsBlock(data.table, data.models)),
        models(data),
        accountsBlock(data.ranking, now),
        requestsBlock(data.table, data.log),
        section("Alternates", alternatesTable(router.alternates)),
        traffic,
        modeForm(data.mode, actions),
        killSwitch(data.overview, actions),
      );
    },
  };
}
