// Updates: the version this daemon runs, the latest release, an update now
// (which restarts the daemon), and the doctor's checks of the install.

import { button, el, facts, table } from "../dom.js";
import { buttonRow, head, notice, pill, section } from "../ui.js";

/** What the update asks, naming both versions. */
export function updateQuestion(self) {
  return `Update cdeck ${self.version} to ${self.latest}? The binary is replaced and the daemon restarts. Running sessions reconnect, and this page's session ends: open it again with \`cdeck open\`.`;
}

const TONES = { ok: "ok", warn: "warn", fail: "hot", error: "hot" };

export function checkRows(doctor) {
  return (doctor?.checks ?? []).map((one) => [
    pill("", one.status, TONES[one.status] ?? ""),
    one.name,
    one.detail ?? "",
    one.hint ?? "",
  ]);
}

export function createUpdatesPage(actions) {
  return {
    render(data) {
      const { self, doctor } = data;
      if (!self) return el("section", {}, head("Updates"), el("p", { class: "empty", text: "Reading the version..." }));
      const status = self.updateAvailable
        ? pill("update", `${self.latest} available`, "warn")
        : pill("version", self.latest ? "up to date" : "latest unknown", self.latest ? "ok" : "");
      const update = button(
        "Update now",
        async () => {
          if (await actions.confirm(updateQuestion(self))) actions.updateNow();
        },
        "primary",
      );
      update.disabled = !self.updateAvailable;
      const check = button("Check for updates", () => actions.checkUpdates());
      const rows = checkRows(doctor);
      const checks = doctor
        ? table(["", "Check", "Detail", "Fix"], rows)
        : el("p", { class: "empty", text: "Running the checks..." });
      return el(
        "section",
        {},
        head("Updates", el("div", { class: "pills" }, status)),
        section(
          "This install",
          facts([
            ["Version", self.version],
            ["Latest release", self.latest],
            ["Installed as", self.install?.kind],
            ["Binary", self.install?.path],
            ["Platform", self.platform],
            ["Home", self.home],
          ]),
          self.install?.kind === "checkout"
            ? notice("This is a source build: `self update` does not replace it.")
            : null,
          buttonRow(update, check),
        ),
        section("Doctor", checks),
      );
    },
  };
}
