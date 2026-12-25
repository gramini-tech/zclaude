// Signing a profile in, as the add stepper and the profile page both show it. What the form is
// follows from what the profile holds (`holds`, as the daemon reads it off the provider): a
// Claude login, which Claude Code's own sign-in makes; a subscription, which the daemon signs in
// to; a key, which is pasted; or the vendor's own command, which has a login of its own.

import { button, el, input, labelled } from "../dom.js";
import { buttonRow, notice } from "../ui.js";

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

function outside(url, label) {
  return el("a", { class: "link", href: url, target: "_blank", rel: "noopener noreferrer", text: label });
}

function waiting({ profile, login, actions, view }, flow) {
  const { name } = profile;
  const cancel = buttonRow(button("Cancel the sign-in", () => actions.cancelLogin(name)));
  const link = flow.url
    ? outside(flow.url, "Open the sign-in page")
    : el("span", { class: "muted", text: "Waiting for the sign-in address..." });
  if (login?.holds === "subscription") return ownWaiting(flow, link, cancel);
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
    cancel,
  );
}

/** A sign-in the daemon runs itself: an address to open, and a short code to type there where there is one. */
function ownWaiting(flow, link, cancel) {
  const note = flow.userCode
    ? "Open the page on any device and enter this code there."
    : "Open the page in a browser on the machine the daemon runs on: it sends you back to that machine.";
  return el(
    "div",
    {},
    notice("Waiting for the browser sign-in."),
    el("p", {}, link),
    flow.userCode ? el("p", {}, el("strong", { text: flow.userCode })) : null,
    el("p", { class: "muted", text: note }),
    cancel,
  );
}

function startForm({ profile, login, actions, view, label }) {
  const claude = login?.holds !== "subscription";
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
    const plain = login?.notice ? { agreed: true } : {};
    const options = claude ? { email: view.email.trim(), sso: view.sso } : plain;
    const reply = await actions.startLogin(profile.name, options);
    if (reply) view.flowStarted = reply.startedAtMs;
    actions.changed();
  };
  // What the sign-in brings with it stands above the button that agrees to it.
  const submit = button(login?.notice ? `I agree: ${label.toLowerCase()}` : label, null, "primary");
  submit.type = "submit";
  return el(
    "form",
    { class: "form", on: { submit: go } },
    login?.notice ? notice(login.notice, "warn") : null,
    claude ? labelled("Email", email) : null,
    claude ? el("label", { class: "field check" }, sso, " Sign in with SSO") : null,
    buttonRow(submit),
  );
}

function keyForm({ profile, login, actions, view, label }) {
  const field = input(view.key, { type: "password", autocomplete: "off" });
  field.addEventListener("input", () => {
    view.key = field.value;
  });
  const go = async (event) => {
    event.preventDefault();
    if (!view.key.trim()) return;
    const saved = await actions.saveKey(profile.name, view.key.trim());
    view.keyError = saved.error;
    if (saved.ok) view.key = "";
    actions.changed();
  };
  const submit = button(label, null, "primary");
  submit.type = "submit";
  const from = login?.keysPage ? [" Keys are made on ", outside(login.keysPage, "its key page"), "."] : [];
  return el(
    "div",
    {},
    el(
      "p",
      { class: "muted" },
      `The key is checked with ${login?.provider ?? "its provider"} before it is stored.`,
      ...from,
    ),
    el("form", { class: "form", on: { submit: go } }, labelled("API key", field), buttonRow(submit)),
    view.keyError ? notice(view.keyError, "error") : null,
  );
}

/**
 * The sign-in controls of one profile. `view` keeps what was typed and which
 * flow is this page's (`code`, `email`, `sso`, `key`, `flowStarted`, and the
 * last refusals) across redraws. `label` names the start button.
 */
export function loginPanel({ label = "Sign in", ...rest }) {
  const signing = { ...rest, label };
  const { login, view } = signing;
  if (login?.holds === "key") return keyForm(signing);
  if (login?.holds === "command") {
    return notice("It uses the token its provider's own command prints: sign that command in on this machine.");
  }
  const flow = flowOf(login, view);
  if (flow?.state === "waiting") return waiting(signing, flow);
  if (flow?.state === "judging") return notice("Checking which account signed in...");
  if (flow?.state === "done" && flow.result?.ok === false) {
    const again = startForm({ ...signing, label: "Try again" });
    return el("div", {}, notice(refusal(flow.result), "error"), again);
  }
  return startForm(signing);
}

/** A fresh `view` for [`loginPanel`]. */
export function newLoginView() {
  return { code: "", codeError: "", email: "", sso: false, key: "", keyError: "", flowStarted: null };
}
