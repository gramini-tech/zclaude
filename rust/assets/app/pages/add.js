// Adding a profile as a stepper: what kind (a Claude account, a Z.ai key, a
// server of your own), its name and options, signing it in, confirming the
// account it is bound to, done. The profile exists from the end of step 2; the
// hash names it (`#add/<name>`), so a reload lands on the step it was on, which
// is read from the profile and its login, not remembered.

import { button, el, facts, input, labelled, select } from "../dom.js";
import { buttonRow, head, link, notice } from "../ui.js";
import { loginPanel, newLoginView, flowOf } from "./login-panel.js";

export const STEPS = ["Kind", "Details", "Sign in", "Confirm", "Done"];

const KINDS = [
  ["anthropic", "A Claude account", "Claude Pro or Max, signed in with your browser."],
  ["zai", "A Z.ai key", "A GLM Coding Plan key, checked with Z.ai."],
  ["vllm", "A local server", "A model server of your own (vLLM, Ollama, anything that answers Anthropic's API)."],
];

const SHARES = [
  ["all", "Settings and history: ready to use at once, plus /resume and prompt history"],
  ["config", "Settings only: its own transcripts"],
  ["history", "History only: its own settings"],
  ["none", "Nothing: its own settings and its own history"],
];

const CLASSES = ["haiku", "sonnet", "opus", "fable"].map((klass) => [klass, klass]);

// A server of your own is usually plain HTTP on the LAN, so an address typed without a scheme gets http.
const withScheme = (address) => (/^https?:\/\//iu.test(address) ? address : `http://${address}`);

/** The request for a new profile, from the form's draft. */
export function addBody(kind, draft) {
  const name = draft.name.trim();
  if (kind === "vllm") {
    const model = draft.model.trim();
    return { name, provider: "vllm", url: withScheme(draft.url.trim()), model: model || null, class: draft.klass };
  }
  const both = draft.share === "all";
  const share = { config: both || draft.share === "config", history: both || draft.share === "history" };
  return { name, provider: kind, share, mcp: false, trust: share.config };
}

/** Which step a profile is on, from what the daemon says of it. */
export function stepOf({ profile, login, view }) {
  if (!profile) return 2;
  if (profile.provider === "vllm" || view.finished) return 5;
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
      kind: "",
      busy: false,
      error: "",
      finished: false,
      added: null,
      draft: { name: "", share: "all", url: "", model: "", klass: "sonnet" },
      ...newLoginView(),
    };
  }

  function kindStep() {
    const cards = KINDS.map(([kind, title, text]) => {
      const choose = () => {
        view.kind = kind;
        actions.changed();
      };
      return el(
        "article",
        { class: "card kind" },
        el("h3", { text: title }),
        el("p", { class: "muted", text }),
        buttonRow(button("Choose", choose, "primary")),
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
    if (view.kind === "vllm") {
      const address = bind(input(draft.url, { placeholder: "ml.lan:8003", required: true }), "url");
      const model = bind(input(draft.model, { placeholder: "the one it serves (optional)" }), "model");
      fields.push(labelled("Server address", address), labelled("Model", model));
      const klass = select(CLASSES, draft.klass);
      klass.addEventListener("change", () => {
        draft.klass = klass.value;
      });
      fields.push(labelled("Stands in for", klass));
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
      const made = await actions.addProfile(addBody(view.kind, draft));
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
      view.kind = "";
      view.error = "";
      actions.changed();
    });
    const slow =
      view.kind === "vllm"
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
    const added = view.added?.profile;
    const rows =
      profile.provider === "vllm"
        ? [
            ["Server", added?.url ?? profile.url],
            ["Network", added?.network],
            ["Model", added?.model?.id],
            ["Stands in for", added?.equivalent],
          ]
        : [["Profile", profile.name]];
    const tools =
      view.added?.toolsDetail && added?.model?.tools === false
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
        const body = view.kind ? detailsStep() : kindStep();
        return el("section", {}, title, stepper(view.kind ? 2 : 1), body);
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
