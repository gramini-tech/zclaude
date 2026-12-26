// Adding a profile as a stepper: which provider (a card for each `GET providers` features,
// disabled ones included, and a search over the rest), its name and what that provider asks for,
// signing it in, confirming the account it is bound to, done. The profile exists from the end of step 2; the
// hash names it (`#add/<name>`), so a reload lands on the step it was on, which
// is read from the profile and its login, not remembered.

import { button, el, facts, input, labelled, select } from "../dom.js";
import { buttonRow, head, link, notice } from "../ui.js";
import { loginPanel, newLoginView, flowOf } from "./login-panel.js";

export const STEPS = ["Provider", "Details", "Sign in", "Confirm", "Done"];

const SHARES = [
  ["all", "Settings and history: ready to use at once, plus /resume and prompt history"],
  ["config", "Settings only: its own transcripts"],
  ["history", "History only: its own settings"],
  ["none", "Nothing: its own settings and its own history"],
];

const TIERS = [
  ["T4", "T4 (haiku)"],
  ["T3", "T3 (sonnet)"],
  ["T2", "T2 (opus)"],
  ["T1", "T1 (fable)"],
];

const PLANS = [
  ["metered", "Per token, under a daily budget", "The most it may spend a day, in US dollars"],
  ["credits", "A monthly credit", "The credit it has each month, in US dollars"],
  ["subscription", "A flat plan: the same price, used or not", ""],
  ["free", "Free: a free tier or a trial", ""],
];

/** How many matches of a search are shown. */
const MATCHES = 8;

// A server of your own is usually plain HTTP on the LAN, so an address typed without a scheme gets http.
const withScheme = (address) => (/^https?:\/\//iu.test(address) ? address : `http://${address}`);

/** The way in a draft uses: the one chosen, else the provider's first. */
export const wayOf = (entry, draft) => entry.ways.find((one) => one.way === draft.way) ?? entry.ways[0];

/** The declared limits of a draft; null where nothing was said. */
function limitsOf(way, draft) {
  if (way.way === "subscription") return null;
  const plan = draft.plan || (way.asksPlan ? PLANS[0][0] : "");
  if (!plan) return null;
  const amount = Number(draft.amount.replace("$", "").trim());
  if (plan === "metered") return { plan, dailyBudgetUsd: amount };
  if (plan === "credits") return { plan, monthlyUsd: amount };
  return { plan };
}

function modelAccountBody(entry, draft) {
  const way = wayOf(entry, draft);
  const said = Object.entries(draft.asked).filter(([, value]) => value.trim());
  return {
    name: draft.name.trim(),
    provider: entry.id,
    way: way.way,
    asked: Object.fromEntries(said.map(([name, value]) => [name, value.trim()])),
    limits: limitsOf(way, draft),
    apiKey: way.way === "key" ? draft.key.trim() : "",
    email: draft.email.trim(),
    check: way.way === "key",
  };
}

/** The request for a new profile, from the form's draft; `entry` is the provider as the daemon lists it. */
export function addBody(entry, draft) {
  if (entry.modelsOnly) return modelAccountBody(entry, draft);
  const provider = entry.id;
  const name = draft.name.trim();
  if (provider === "local") {
    const model = draft.model.trim();
    return {
      name,
      provider: "local",
      url: withScheme(draft.url.trim()),
      model: model || null,
      standIn: draft.tier,
    };
  }
  const both = draft.share === "all";
  const share = { config: both || draft.share === "config", history: both || draft.share === "history" };
  return { name, provider, share, mcp: false, trust: share.config };
}

/** Which step a profile is on, from what the daemon says of it. */
export function stepOf({ profile, login, view }) {
  if (!profile) return 2;
  if (profile.provider === "local" || view.finished) return 5;
  const running = flowOf(login, view)?.state;
  if (running === "waiting" || running === "judging") return 3;
  if (login?.holds === "command") return 5;
  if (!login?.signedIn) return 3;
  // A key names no account to confirm where the profile only serves models.
  return login.holds === "key" && !profile.dir ? 5 : 4;
}

function stepper(active) {
  const items = STEPS.map((label, at) => {
    const state = at + 1 < active ? "done" : at + 1 === active ? "active" : "";
    return el("li", { class: state, text: `${at + 1}. ${label}` });
  });
  return el("ol", { class: "steps" }, ...items);
}

export function createAddPage(actions) {
  let view = freshView("");

  function freshView(name) {
    return {
      name,
      provider: null,
      search: "",
      busy: false,
      error: "",
      finished: false,
      added: null,
      draft: {
        name: "",
        share: "all",
        url: "",
        model: "",
        tier: "T3",
        way: null,
        asked: {},
        key: "",
        email: "",
        plan: "",
        amount: "",
      },
      ...newLoginView(),
    };
  }

  function providerCard(entry) {
    const choose = () => {
      view.provider = entry;
      actions.changed();
    };
    const chooseButton = entry.enabled
      ? button("Choose", choose, "primary")
      : button("Not yet available", null, "primary");
    chooseButton.disabled = !entry.enabled;
    return el(
      "article",
      { class: `card kind${entry.enabled ? "" : " disabled"}` },
      el("h3", { text: entry.what }),
      el("p", { class: "muted", text: entry.description }),
      buttonRow(chooseButton),
    );
  }

  /** The provider cards: the ones the daemon features, then a search over the rest. */
  function kindStep(providers) {
    const rest = providers.filter((entry) => !entry.featured && entry.enabled);
    const cards = providers.filter((entry) => !rest.includes(entry)).map(providerCard);
    const found = el("div", { class: "cards" });
    const search = input(view.search, { placeholder: "its name", autocomplete: "off", type: "search" });
    const show = () => {
      const typed = view.search.trim().toLowerCase();
      const hits = typed
        ? rest.filter((entry) => entry.id.includes(typed) || entry.label.toLowerCase().includes(typed))
        : [];
      const more = hits.length > MATCHES ? notice(`${hits.length - MATCHES} more match: type more of its name.`) : null;
      const none = typed && hits.length === 0 ? notice("No provider matches that.") : null;
      found.replaceChildren(...hits.slice(0, MATCHES).map(providerCard), ...[more, none].filter(Boolean));
    };
    search.addEventListener("input", () => {
      view.search = search.value;
      show();
    });
    show();
    const others =
      rest.length > 0 ? el("div", {}, labelled(`Another provider (${rest.length} more)`, search), found) : null;
    return el("div", {}, el("div", { class: "cards" }, ...cards), others);
  }

  /** What an account that only serves models is asked for: the way in, what its provider needs, its key and its plan. */
  function modelAccountFields(entry, draft, bind) {
    const way = wayOf(entry, draft);
    const fields = [];
    const pick = (options, value, key) => {
      const node = select(options, value);
      node.addEventListener("change", () => {
        draft[key] = node.value;
        actions.changed();
      });
      return node;
    };
    if (entry.ways.length > 1) {
      const ways = entry.ways.map((one) => [one.way, one.label]);
      fields.push(labelled("Let in by", pick(ways, way.way, "way")));
    }
    for (const question of entry.asks) {
      const field = input(draft.asked[question.name] ?? "", {
        placeholder: question.default ?? "",
        required: !question.default,
        autocomplete: "off",
      });
      field.addEventListener("input", () => {
        draft.asked[question.name] = field.value;
      });
      const label = question.name.replaceAll("_", " ");
      fields.push(labelled(label.charAt(0).toUpperCase() + label.slice(1), field));
    }
    // The subscription says who it is and what it costs.
    if (way.way === "subscription") return fields;
    if (way.way === "key") {
      const key = input(draft.key, { type: "password", required: true, autocomplete: "off" });
      fields.push(labelled("API key", bind(key, "key")));
      const email = input(draft.email, { placeholder: "whose account it is (optional)", autocomplete: "off" });
      fields.push(labelled("Email", bind(email, "email")));
    }
    const unstated = way.asksPlan ? [] : [["", "Not stated: taken as free"]];
    const options = [...unstated, ...PLANS.map(([value, label]) => [value, label])];
    const plan = draft.plan || options[0][0];
    fields.push(labelled("Paid for", pick(options, plan, "plan")));
    const asks = PLANS.find(([value]) => value === plan)?.[2];
    if (asks) {
      const amount = input(draft.amount, {
        placeholder: "5",
        required: true,
        inputmode: "decimal",
        autocomplete: "off",
      });
      fields.push(labelled(asks, bind(amount, "amount")));
    }
    return fields;
  }

  function detailsStep() {
    const { draft } = view;
    const bind = (field, key) => {
      field.addEventListener("input", () => {
        draft[key] = field.value;
      });
      return field;
    };
    const fields = [
      labelled("Name", bind(input(draft.name, { placeholder: "work", required: true, autocomplete: "off" }), "name")),
    ];
    if (view.provider.modelsOnly) {
      fields.push(...modelAccountFields(view.provider, draft, bind));
    } else if (view.provider.id === "local") {
      const address = bind(input(draft.url, { placeholder: "ml.lan:8003", required: true }), "url");
      const model = bind(input(draft.model, { placeholder: "the one it serves (optional)" }), "model");
      fields.push(labelled("Server address", address), labelled("Model", model));
      const tier = select(TIERS, draft.tier);
      tier.addEventListener("change", () => {
        draft.tier = tier.value;
      });
      fields.push(labelled("Stands in for", tier));
    } else {
      const share = select(SHARES, draft.share);
      share.addEventListener("change", () => {
        draft.share = share.value;
      });
      fields.push(labelled("Shares with your main setup", share));
    }
    const go = async (event) => {
      event.preventDefault();
      if (view.busy || !draft.name.trim()) return;
      view.busy = true;
      view.error = "";
      actions.changed();
      const made = await actions.addProfile(addBody(view.provider, draft));
      view.busy = false;
      view.error = made.error ?? "";
      if (made.ok) {
        view.added = made.reply;
        draft.key = "";
        view.name = made.reply.profile.name;
        await actions.open("add", view.name);
      }
      actions.changed();
    };
    const submit = button(view.busy ? "Working..." : "Continue", null, "primary");
    submit.type = "submit";
    submit.disabled = view.busy;
    const back = button("Back", () => {
      view.provider = null;
      view.error = "";
      actions.changed();
    });
    const slow =
      view.provider.id === "local"
        ? notice("The server is asked what it serves and whether the model answers tool calls; that can take a minute.")
        : null;
    return el(
      "form",
      { class: "form", on: { submit: go } },
      ...fields,
      slow,
      view.error ? notice(view.error, "error") : null,
      buttonRow(submit, back),
    );
  }

  function discard(name) {
    return button(
      "Remove this unfinished profile",
      async () => {
        if (await actions.confirm(`Remove "${name}"? It was just created and is not signed in.`)) actions.remove(name);
      },
      "danger",
    );
  }

  function signInStep(profile, login) {
    const intros = {
      key: "Paste the key for this profile.",
      subscription: `Sign in to the ${login?.provider} account this profile is for. The profile is bound to the account that signs in.`,
    };
    const intro =
      intros[login?.holds] ??
      "Sign in to the Claude account this profile is for. Claude Code opens your browser; the profile is bound to the account that signs in.";
    return el(
      "div",
      {},
      el("p", { class: "muted", text: intro }),
      loginPanel({ profile, login, actions, view, label: "Sign in" }),
      buttonRow(discard(profile.name)),
    );
  }

  function confirmStep(profile, login) {
    const binding = login?.binding ?? {};
    const who = binding.signedInAs ?? login?.identity?.email ?? login?.key?.email ?? "";
    const rows = [
      ["Profile", profile.name],
      ["Signed in as", who],
      ["Bound to", binding.boundTo],
      ["Key from", login?.key?.source],
    ];
    const finish = () => {
      view.finished = true;
      actions.changed();
    };
    return el(
      "div",
      {},
      notice("Signed in. Check that this is the account you meant: a profile stays on that account for good.", "ok"),
      facts(rows),
      buttonRow(button("Finish", finish, "primary")),
    );
  }

  function doneStep(profile) {
    // The reply's profile is the version 2 record: the server's facts under `server`.
    const added = view.added?.profile;
    const server = added?.server;
    const rows =
      profile.provider === "local"
        ? [
            ["Server", server?.url ?? profile.url],
            ["Network", server?.network],
            ["Model", server?.model?.id],
            ["Stands in for", server?.standIn],
          ]
        : [["Profile", profile.name]];
    const warnings = (view.added?.warnings ?? []).map((warning) => notice(warning));
    const tools =
      view.added?.toolsDetail && server?.model?.tools === false
        ? notice(`It gets only requests without tools: ${view.added.toolsDetail}`)
        : null;
    const again = () => {
      view = freshView("");
      actions.open("add");
    };
    return el(
      "div",
      {},
      notice(`Added "${profile.name}".`, "ok"),
      facts(rows),
      tools,
      ...warnings,
      buttonRow(
        button("Open the profile", () => actions.open("profile", profile.name), "primary"),
        button("Add another", again),
      ),
    );
  }

  return {
    render(data) {
      const { name = "" } = data;
      if (view.name !== name) view = freshView(name);
      const title = head("Add a profile", link("All profiles", "profiles"));
      if (!name) {
        const body = view.provider ? detailsStep() : kindStep(data.providers ?? []);
        return el("section", {}, title, stepper(view.provider ? 2 : 1), body);
      }
      const profile = (data.profiles ?? []).find((row) => row.name === name);
      if (!profile) {
        return el("section", {}, title, el("p", { class: "empty", text: `There is no profile named "${name}".` }));
      }
      const { login } = data;
      const step = stepOf({ profile, login, view });
      const bodies = { 3: signInStep, 4: confirmStep, 5: doneStep };
      return el("section", {}, title, stepper(step), bodies[step](profile, login));
    },
  };
}
