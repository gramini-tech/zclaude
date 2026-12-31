// Signing in, as the add stepper, the profile page and the fleet's page show it. What the form is
// follows from what the profile holds (`holds`, as the daemon reads it off the provider): a
// subscription, which the daemon signs in to; a key, which is pasted; or the vendor's own command,
// which has a login of its own.

import { button, el, input, labelled } from "../dom.js";
import { buttonRow, notice } from "../ui.js";

/** The sign-in this page started, or one in flight; a finished one from earlier is not this page's to show. */
export function flowOf(login, view) {
  const flow = login?.flow;
  if (!flow || (flow.state === "done" && flow.startedAtMs !== view.flowStarted)) return null;
  return flow;
}

/** What a sign-in that was not kept says: the reason, and the way out. */
export function refusal(result) {
  const why = String(result.why ?? "the sign-in did not finish").replace(/\.$/u, "");
  return [`Refused: ${why}.`, result.fix].filter(Boolean).join(" ");
}

function outside(url, label) {
  return el("a", { class: "link", href: url, target: "_blank", rel: "noopener noreferrer", text: label });
}

/**
 * A sign-in that waits for the person: an address to open, and a short code to type there, or what
 * to paste here where the browser is on another machine. `code` is `{value, error}`, kept across
 * redraws; `send(code)` answers `{ok, error}`.
 */
export function waitingFor(flow, code, { send, cancel, changed }) {
  const open = flow.url
    ? outside(flow.url, "Open the sign-in page")
    : el("span", { class: "muted", text: "Waiting for the sign-in address..." });
  return el(
    "div",
    {},
    notice("Waiting for the browser sign-in."),
    el("p", {}, open),
    ...(flow.userCode ? typedThere(flow.userCode) : pastedHere(code, send, changed)),
    buttonRow(button("Cancel the sign-in", cancel)),
  );
}

function typedThere(userCode) {
  return [
    el("p", {}, el("strong", { text: userCode })),
    el("p", { class: "muted", text: "Open the page on any device and enter this code there." }),
  ];
}

function pastedHere(code, send, changed) {
  const field = input(code.value, { placeholder: "address or code", autocomplete: "off" });
  field.addEventListener("input", () => {
    code.value = field.value;
  });
  const go = async (event) => {
    event.preventDefault();
    if (!code.value.trim()) return;
    const sent = await send(code.value.trim());
    code.error = sent.error;
    if (sent.ok) code.value = "";
    changed();
  };
  const submit = button("Send", null, "primary");
  submit.type = "submit";
  const note =
    "In a browser on the machine that the daemon runs on, that is all. In another one the last page does not load: paste its address here, or the code that it shows.";
  return [
    el("p", { class: "muted", text: note }),
    el("form", { class: "form", on: { submit: go } }, labelled("Address or code", field), buttonRow(submit)),
    code.error ? notice(code.error, "error") : null,
  ];
}

function startForm({ profile, login, actions, view, label }) {
  const go = async (event) => {
    event.preventDefault();
    const reply = await actions.startLogin(profile.name, login?.notice ? { agreed: true } : {});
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
 * flow is this page's (`code`, `key`, `flowStarted`, and the last refusal) across redraws. `label` names the start button.
 */
export function loginPanel({ label = "Sign in", ...rest }) {
  const signing = { ...rest, label };
  const { login, view } = signing;
  if (login?.holds === "key") return keyForm(signing);
  if (login?.holds === "command") {
    return notice("It uses the token its provider's own command prints: sign that command in on this machine.");
  }
  const flow = flowOf(login, view);
  if (flow?.state === "waiting") {
    const { actions, profile } = signing;
    return waitingFor(flow, view.code, {
      send: (code) => actions.pasteCode(profile.name, code),
      cancel: () => actions.cancelLogin(profile.name),
      changed: actions.changed,
    });
  }
  if (flow?.state === "judging") return notice("Checking which account signed in...");
  if (flow?.state === "done" && flow.result?.ok === false) {
    const again = startForm({ ...signing, label: "Try again" });
    return el("div", {}, notice(refusal(flow.result), "error"), again);
  }
  return startForm(signing);
}

/** A fresh `view` for [`loginPanel`]. */
export function newLoginView() {
  return { code: { value: "", error: "" }, key: "", keyError: "", flowStarted: null };
}
