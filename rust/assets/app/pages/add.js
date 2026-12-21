// Adding a profile as a stepper: which provider (the cards are the drivers as
// `GET providers` lists them, disabled ones included), its name and options,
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

// A server of your own is usually plain HTTP on the LAN, so an address typed without a scheme gets http.
const withScheme = (address) => (/^https?:\/\//iu.test(address) ? address : `http://${address}`);

/** The request for a new profile, from the form's draft. */
export function addBody(provider, draft) {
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
  return login?.signedIn ? 4 : 3;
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
      provider: "",
      busy: false,
      error: "",
      finished: false,
      added: null,
      draft: { name: "", share: "all", url: "", model: "", tier: "T3" },
      ...newLoginView(),
    };
  }

  /** The provider cards: every driver the daemon lists, the ones it cannot add yet shown disabled. */
  function kindStep(providers) {
    const cards = providers.map((entry) => {
      const choose = () => {
        view.provider = entry.id;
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
    });
    return el("div", { class: "cards" }, ...cards);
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
    if (view.provider === "local") {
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
        view.name = made.reply.profile.name;
        await actions.open("add", view.name);
      }
      actions.changed();
    };
    const submit = button(view.busy ? "Working..." : "Continue", null, "primary");
    submit.type = "submit";
    submit.disabled = view.busy;
    const back = button("Back", () => {
      view.provider = "";
      view.error = "";
      actions.changed();
    });
    const slow =
      view.provider === "local"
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
      () => {
        if (actions.confirm(`Remove "${name}"? It was just created and is not signed in.`)) actions.remove(name);
      },
      "danger",
    );
  }

  function signInStep(profile, login) {
    const intro =
      profile.provider === "zai"
        ? "Paste the key for this profile."
        : "Sign in to the Claude account this profile is for. Claude Code opens your browser; the profile is bound to the account that signs in.";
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
