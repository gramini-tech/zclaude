// Signing a profile in, as the add stepper and the profile page both show it.
// A Claude account is signed in by the daemon: it starts Claude Code's own
// login, the browser does the consent, and the page follows the state the
// daemon announces. A Z.ai profile takes a pasted coding-plan key.

import { button, el, input, labelled } from "../dom.js";
import { buttonRow, notice } from "../ui.js";

export const ZAI_KEYS_URL = "https://z.ai/manage-apikey/apikey-list";

/** The sign-in this page started, or one in flight; a finished one from earlier is not this page's to show. */
export function flowOf(login, view) {
  const flow = login?.flow;
  if (!flow || (flow.state === "done" && flow.startedAtMs !== view.flowStarted)) return null;
  return flow;
}

/** What a sign-in the daemon refused says: the reason, the way out, and what became of the login it had. */
export function refusal(result) {
  const why = String(result.why ?? "the sign-in did not finish").replace(/\.$/u, "");
  const kept = result.hadLogin
    ? "Nothing was changed; the profile still holds the login it had."
    : "The profile is signed out, as it was.";
  const lost =
    "The previous login could not be put back, so the profile is signed out rather than left on the wrong account.";
  const restored = { true: kept, false: lost }[result.restored];
  return [`Refused: ${why}.`, result.fix, restored].filter(Boolean).join(" ");
}

function waiting(name, flow, actions, view) {
  const link = flow.url
    ? el("a", {
        class: "link",
        href: flow.url,
        target: "_blank",
        rel: "noopener noreferrer",
        text: "Open the sign-in page",
      })
    : el("span", { class: "muted", text: "Waiting for Claude Code to print the sign-in address..." });
  const field = input(view.code, { placeholder: "code from the browser", autocomplete: "off" });
  field.addEventListener("input", () => {
    view.code = field.value;
  });
  const send = async (event) => {
    event.preventDefault();
    if (!view.code.trim()) return;
    const sent = await actions.pasteCode(name, view.code.trim());
    view.codeError = sent.error;
    if (sent.ok) view.code = "";
    actions.changed();
  };
  const submit = button("Send code", null, "primary");
  submit.type = "submit";
  const note =
    "Claude Code opened your browser on the machine the daemon runs on. If you are on another machine, or the page did not open, use the link, sign in, and paste the code it shows here.";
  return el(
    "div",
    {},
    notice("Waiting for the browser sign-in."),
    el("p", {}, link),
    el("p", { class: "muted", text: note }),
    el("form", { class: "form", on: { submit: send } }, labelled("Code", field), buttonRow(submit)),
    view.codeError ? notice(view.codeError, "error") : null,
    buttonRow(button("Cancel the sign-in", () => actions.cancelLogin(name))),
  );
}

function startForm(profile, actions, view, label) {
  const email = input(view.email, { placeholder: "email (optional)", autocomplete: "off" });
  email.addEventListener("input", () => {
    view.email = email.value;
  });
  const sso = el("input", { type: "checkbox" });
  sso.checked = view.sso;
  sso.addEventListener("change", () => {
    view.sso = sso.checked;
  });
  const go = async (event) => {
    event.preventDefault();
    const reply = await actions.startLogin(profile.name, { email: view.email.trim(), sso: view.sso });
    if (reply) view.flowStarted = reply.startedAtMs;
    actions.changed();
  };
  const submit = button(label, null, "primary");
  submit.type = "submit";
  return el(
    "form",
    { class: "form", on: { submit: go } },
    labelled("Email", email),
    el("label", { class: "field check" }, sso, " Sign in with SSO"),
    buttonRow(submit),
  );
}

function keyForm(profile, actions, view, label) {
  const field = input(view.key, { type: "password", placeholder: "id.secret", autocomplete: "off" });
  field.addEventListener("input", () => {
    view.key = field.value;
  });
  const go = async (event) => {
    event.preventDefault();
    if (!view.key.trim()) return;
    const saved = await actions.saveZaiKey(profile.name, view.key.trim());
    view.keyError = saved.error;
    if (saved.ok) view.key = "";
    actions.changed();
  };
  const submit = button(label, null, "primary");
  submit.type = "submit";
  const keys = el("a", {
    class: "link",
    href: ZAI_KEYS_URL,
    target: "_blank",
    rel: "noopener noreferrer",
    text: "Z.ai's key page",
  });
  return el(
    "div",
    {},
    el("p", { class: "muted" }, "Copy a coding-plan key from ", keys, ". It is checked with Z.ai before it is stored."),
    el("form", { class: "form", on: { submit: go } }, labelled("API key", field), buttonRow(submit)),
    view.keyError ? notice(view.keyError, "error") : null,
  );
}

/**
 * The sign-in controls of one profile. `view` keeps what was typed and which
 * flow is this page's (`code`, `email`, `sso`, `key`, `flowStarted`, and the
 * last refusals) across redraws. `label` names the start button.
 */
export function loginPanel({ profile, login, actions, view, label = "Sign in" }) {
  if (profile.provider === "zai") return keyForm(profile, actions, view, label);
  const flow = flowOf(login, view);
  if (flow?.state === "waiting") return waiting(profile.name, flow, actions, view);
  if (flow?.state === "judging") return notice("Checking which account signed in...");
  if (flow?.state === "done" && flow.result?.ok === false) {
    return el("div", {}, notice(refusal(flow.result), "error"), startForm(profile, actions, view, "Try again"));
  }
  return startForm(profile, actions, view, label);
}

/** A fresh `view` for [`loginPanel`]. */
export function newLoginView() {
  return { code: "", codeError: "", email: "", sso: false, key: "", keyError: "", flowStarted: null };
}
