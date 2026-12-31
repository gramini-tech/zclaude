// One profile in detail: what it is, where it lives, what it shares and how it
// signs in; with a check, a rename and a removal.

import { button, el, facts, input, labelled, select, shown } from "../dom.js";
import { dateTime, rightNow } from "../format.js";
import { buttonRow, head, link, notice, section } from "../ui.js";
import { createLockUi } from "./lock.js";
import { loginPanel, newLoginView } from "./login-panel.js";
import { checkReport, providerText, shareText } from "./profiles.js";
import { unassignedText } from "./roles.js";

/** What the removal asks, naming the profile. */
export function removeQuestion(name) {
  return `Remove profile "${name}"? Its login, its folder and its registry entry go with it.`;
}

/** What signing out asks, naming the profile. */
export function signOutQuestion(name) {
  return `Sign "${name}" out? Its login is removed from this machine, so it cannot take work until it is signed in again. Your other profiles and your default login are untouched.`;
}

/** A profile's roles as one phrase, or what a profile with none does. */
export function rolesText(profile) {
  const roles = profile.roles ?? [];
  if (roles.length > 0) return roles.join(", ");
  return unassignedText(profile.provider);
}

/** The facts of one profile, from its detail and its row in the list. */
export function profileFacts(profile, row) {
  const binding = profile.binding ?? {};
  const item = profile.credentialService;
  const credential = item ? `${profile.credential}, keychain item ${item}` : (profile.credential ?? "");
  return facts([
    ["Provider", providerText(profile)],
    ["Account", row?.account ?? ""],
    ["Folder", profile.dir],
    ["Created", dateTime(profile.createdAt)],
    ["Shares", profile.dir ? shareText(profile.share) : ""],
    ["Credential", credential],
    ["Account key", profile.accountKey],
    ["Roles", rolesText(profile)],
    ["Binding", binding.state ?? ""],
    ["Bound to", binding.boundTo],
    ["Signed in as", binding.signedInAs],
    ["Model", profile.model ? shown(profile.model) : ""],
    ["Stands in for", profile.standIn],
    ["Network", profile.network],
    ["Detached shares", shown(profile.detachedShares)],
    ["Claude Code's own view", shown(profile.authStatus)],
    ["Key", shown(profile.key)],
  ]);
}

export function createProfileDetailPage(actions) {
  const view = { renaming: false, draft: "", report: null, pinFolder: "", login: newLoginView() };
  const lock = createLockUi(actions);

  async function check(name) {
    const problems = await actions.check(name);
    view.report = { name, problems: problems ?? [] };
    actions.changed();
  }

  async function rename(name) {
    const to = view.draft.trim();
    if (!to) return;
    const renamed = await actions.rename(name, to);
    if (renamed) {
      view.renaming = false;
      view.draft = "";
    }
    actions.changed();
  }

  function cancel() {
    view.renaming = false;
    actions.changed();
  }

  function renameForm(name) {
    const field = input(view.draft, { placeholder: "new name" });
    field.addEventListener("input", () => {
      view.draft = field.value;
    });
    const save = button("Save", null, "primary");
    save.type = "submit";
    const submit = (event) => {
      event.preventDefault();
      rename(name);
    };
    const note =
      "A rename keeps the folder where it is, because Claude Code names the profile's Keychain item after it.";
    return el(
      "form",
      { class: "form", on: { submit } },
      labelled("New name", field),
      buttonRow(save, button("Cancel", cancel)),
      notice(note),
    );
  }

  function loginBlock(profile, data) {
    const { login } = data;
    const signedIn = Boolean(login?.signedIn);
    const status = signedIn ? "Signed in." : "Not signed in.";
    const out = button(
      "Sign out",
      async () => {
        if (await actions.confirm(signOutQuestion(profile.name))) actions.logout(profile.name);
      },
      "danger",
    );
    const panel = loginPanel({
      profile,
      login,
      actions,
      view: view.login,
      label: signedIn ? "Sign in again" : "Sign in",
    });
    return section("Login", el("p", { class: "muted", text: status }), panel, signedIn ? buttonRow(out) : null);
  }

  /** What its sessions run on; nothing to choose where only one thing can. */
  function harnessBlock(profile) {
    const { on = "", can = [] } = profile.runs ?? {};
    if (can.length < 2) return null;
    const choice = select(
      can.map((id) => [id, id]),
      on,
    );
    choice.addEventListener("change", () => actions.runOn(profile.name, choice.value));
    return section(
      "Runs on",
      el("p", { class: "muted", text: "What does the work of the sessions that cdeck starts on this account." }),
      el("form", { class: "form" }, labelled("Harness", choice)),
    );
  }

  function pinBlock(name) {
    const folder = input(view.pinFolder, { placeholder: "/absolute/path/to/project", required: true });
    folder.addEventListener("input", () => {
      view.pinFolder = folder.value;
    });
    const submit = (event) => {
      event.preventDefault();
      if (!folder.value.trim()) return;
      const dir = folder.value.trim();
      view.pinFolder = "";
      actions.pin(name, dir);
    };
    const pin = button("Pin folder", null, "primary");
    pin.type = "submit";
    return section(
      "Pin a folder",
      el("p", { class: "muted", text: "Sessions started in that folder always use this profile." }),
      el("form", { class: "form", on: { submit } }, labelled("Folder", folder), buttonRow(pin)),
    );
  }

  function removeButton(name) {
    return button(
      "Remove",
      async () => {
        if (await actions.confirm(removeQuestion(name))) actions.remove(name);
      },
      "danger",
    );
  }

  return {
    render(data, { now = rightNow() } = {}) {
      const { profile } = data;
      const profiles = data.profiles ?? [];
      if (!profile) return el("section", {}, head("Profile"), el("p", { class: "empty", text: "No profile is open." }));
      const { name } = profile;
      const row = profiles.find((candidate) => candidate.name === name);
      const report = view.report && view.report.name === name ? checkReport(view.report) : null;
      const managed = profile.provider !== "local";
      const account = { name, locked: row?.locked ?? profile.locked ?? null };
      const buttons = [
        button("Check", () => check(name)),
        view.renaming
          ? null
          : button("Rename", () => {
              view.renaming = true;
              actions.changed();
            }),
        removeButton(name),
      ];
      return el(
        "section",
        {},
        head(name, link("All profiles", "profiles")),
        report,
        profileFacts(profile, row),
        profile.provider === "anthropic" ? lock.controls(account, now) : null,
        buttonRow(...buttons),
        view.renaming ? renameForm(name) : null,
        managed ? loginBlock(profile, data) : null,
        harnessBlock(profile),
        profile.dir ? pinBlock(name) : null,
      );
    },
  };
}
