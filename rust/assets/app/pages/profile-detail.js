// One profile in detail: what it is, where it lives, what it shares and how it
// signs in; with a check, a rename and a removal.

import { button, el, facts, input, labelled, shown } from "../dom.js";
import { dateTime } from "../format.js";
import { buttonRow, head, link, notice } from "../ui.js";
import { checkReport, providerText, shareText } from "./profiles.js";

/** What the removal asks, naming the profile. */
export function removeQuestion(name) {
  return `Remove profile "${name}"? Its login, its folder and its registry entry go with it.`;
}

/** The facts of one profile, from its detail and its row in the list. */
export function profileFacts(profile, row) {
  const binding = profile.binding ?? {};
  const credential = profile.credential
    ? `${profile.credential}, keychain item ${profile.credentialService ?? "none"}`
    : "";
  return facts([
    ["Provider", providerText(profile)],
    ["Account", row?.account ?? ""],
    ["Folder", profile.dir],
    ["Created", dateTime(profile.createdAt)],
    ["Shares", profile.provider === "vllm" ? "" : shareText(profile.share)],
    ["Credential", credential],
    ["Account key", profile.accountKey],
    ["Binding", binding.state ?? ""],
    ["Bound to", binding.boundTo],
    ["Signed in as", binding.signedInAs],
    ["Model", profile.model ? shown(profile.model) : ""],
    ["Stands in for", profile.equivalent],
    ["Network", profile.network],
    ["Detached shares", shown(profile.detachedShares)],
    ["Claude Code's own view", shown(profile.authStatus)],
    ["Z.ai key", shown(profile.zaiKey)],
  ]);
}

export function createProfileDetailPage(actions) {
  const view = { renaming: false, draft: "", report: null };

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

  function removeButton(name) {
    return button(
      "Remove",
      () => {
        if (actions.confirm(removeQuestion(name))) actions.remove(name);
      },
      "danger",
    );
  }

  return {
    render(data) {
      const { profile } = data;
      const profiles = data.profiles ?? [];
      if (!profile) return el("section", {}, head("Profile"), el("p", { class: "empty", text: "No profile is open." }));
      const { name } = profile;
      const row = profiles.find((candidate) => candidate.name === name);
      const report = view.report && view.report.name === name ? checkReport(view.report) : null;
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
        buttonRow(...buttons),
        view.renaming ? renameForm(name) : null,
      );
    },
  };
}
