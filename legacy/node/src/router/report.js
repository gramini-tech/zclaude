// Where the requests went, added up: per class, per account or provider that
// answered, per model id. `zclaude router log --summary` prints this.

/**
 * @param {Array<{klass: string, target: string | null, via?: string | null, model: string | null, status: number, ms: number, attempts?: number, usage?: {input?: number, output?: number, cacheRead?: number} | null}>} entries
 */
export function summarise(entries) {
  const rows = new Map();
  for (const entry of entries) {
    const answeredBy = entry.via ?? entry.target ?? "(nobody)";
    const key = JSON.stringify([entry.klass, answeredBy, entry.model ?? ""]);
    const row = rows.get(key) ?? {
      klass: entry.klass,
      answeredBy,
      model: entry.model ?? null,
      requests: 0,
      failed: 0,
      moved: 0,
      input: 0,
      output: 0,
      cacheRead: 0,
      ms: 0,
    };
    row.requests += 1;
    if (entry.status < 200 || entry.status >= 300) row.failed += 1;
    if ((entry.attempts ?? 1) > 1) row.moved += 1;
    row.input += entry.usage?.input ?? 0;
    row.output += entry.usage?.output ?? 0;
    row.cacheRead += entry.usage?.cacheRead ?? 0;
    row.ms += entry.ms ?? 0;
    rows.set(key, row);
  }
  const order = ["fable", "opus", "sonnet", "haiku", "unknown"];
  const sorted = [...rows.values()].toSorted(
    (a, b) => order.indexOf(a.klass) - order.indexOf(b.klass) || b.requests - a.requests,
  );
  return {
    requests: entries.length,
    failed: sorted.reduce((sum, row) => sum + row.failed, 0),
    answeredBy: [...new Set(sorted.map((row) => row.answeredBy))],
    rows: sorted,
  };
}

/** The summary as lines of text. */
export function formatSummary(summary) {
  if (summary.requests === 0) return ["Nothing routed yet."];
  const lines = [
    `${summary.requests} request${summary.requests === 1 ? "" : "s"}, answered by ${summary.answeredBy.join(", ")}${summary.failed > 0 ? `; ${summary.failed} failed` : ""}:`,
  ];
  const width = Math.max(...summary.rows.map((row) => row.answeredBy.length), 8);
  for (const row of summary.rows) {
    const cached = row.cacheRead > 0 ? ` / ${row.cacheRead} cached` : "";
    const notes = [row.failed > 0 ? `${row.failed} failed` : "", row.moved > 0 ? `${row.moved} moved on` : ""]
      .filter(Boolean)
      .join(", ");
    lines.push(
      `  ${row.klass.padEnd(7)} ${row.answeredBy.padEnd(width)}  ${String(row.model ?? "-").padEnd(24)} ${String(row.requests).padStart(5)}×  ${row.input} in / ${row.output} out${cached}  ${Math.round(row.ms / 1000)}s${notes ? `  (${notes})` : ""}`,
    );
  }
  return lines;
}
