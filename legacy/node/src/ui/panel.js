// The look of zclaude's status views (`use`, `usage`, `router status`, `sync
// status`): a bold title line, then label and value rows in two aligned
// columns, each row with the one command that changes it in grey at its end,
// then a single grey hint. One helper, so every view reads the same way.

import { paint } from "./log.js";

/** Wide enough for the longest label any view uses ("helpers", "sessions"). */
const LABEL = 9;

/** Text for stdout, coloured only when stdout is a terminal. */
export const style = (text, how) => paint(text, how, process.stdout);

/**
 * Print a view.
 * @param {{title?: string | null, rows?: Array<{label: string, value: string, action?: string | null} | null>, notes?: string[], hint?: string | null}} view
 *   title: the answer in one line; rows: the details, a falsy one skipped; notes: what changes the reading
 *   (shown in yellow); hint: the next commands, in grey
 */
export function printView({ title, rows = [], notes = [], hint = null }) {
  const shown = rows.filter(Boolean);
  // Actions line up in a column of their own, after the widest value.
  const valueWidth = Math.max(0, ...shown.filter((row) => row.action).map((row) => visible(row.value).length));
  const lines = [
    ...(title ? [style(title, "bold")] : []),
    ...shown.map((row) => {
      const value = row.action ? row.value + " ".repeat(valueWidth - visible(row.value).length) : row.value;
      const action = row.action ? `   ${style(`→ ${row.action}`, "grey")}` : "";
      return `  ${style(row.label.padEnd(LABEL), "grey")}${value}${action}`;
    }),
  ];
  for (const note of notes) lines.push(`  ${style("!", "yellow")} ${note}`);
  if (hint) lines.push(...(lines.length > 0 ? [""] : []), style(hint, "grey"));
  if (lines.length > 0) process.stdout.write(`${lines.join("\n")}\n`);
}

/** Text without its colour codes, for measuring. */
// eslint-disable-next-line no-control-regex -- the escape is what is being removed
const visible = (text) => String(text).replaceAll(/\u{1B}\[[0-9;]*m/gu, "");

/** Green while a window has room, yellow from 60%, red from 85%: the same thresholds as the editor's bars. */
export function severityStyle(pct) {
  if (pct >= 85) return "red";
  if (pct >= 60) return "yellow";
  return "green";
}
