// Usage: what was used, what it went on and who waited (`GET stats`), over some days or for one
// session. The daemon words it all as blocks; this only draws them. It is worked out when the page
// is opened and on Refresh, never on the feed: it reads every request of the time shown.

import { button, el } from "../dom.js";
import { blocksNodes } from "../blocks.js";
import { isDays } from "../state.js";
import { buttonRow, head, link } from "../ui.js";

const DAYS = [1, 7, 30, 90];
/** What the daemon looks at when nobody says how far back. */
const USUAL = 7;

/** The choices of time, the one shown now named and not a link. */
function choices(name) {
  const shown = name ? Number(name) : USUAL;
  return DAYS.map((days) => {
    const label = days === 1 ? "1 day" : `${days} days`;
    return days === shown ? el("b", { "aria-current": "page", text: label }) : link(label, `stats/${days}`);
  });
}

export function createStatsPage(actions) {
  return {
    render(data) {
      const { name, stats } = data;
      const ctx = { api: actions.api, copy: (words) => navigator.clipboard?.writeText(words) };
      const over =
        !name || isDays(name) ? choices(name) : [link("← the session", `session/${name}`), link("everything", "stats")];
      const again = button("Refresh", () => actions.refreshStats());
      const body = stats ? blocksNodes(stats.blocks ?? [], ctx) : [el("p", { class: "muted", text: "reading…" })];
      return el("section", { class: "stats" }, head("Usage", again), buttonRow(...over), ...body);
    },
  };
}
