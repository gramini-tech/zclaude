// The usage page: the days or the session it shows, the daemon's blocks as they are, and no reading
// on the feed, since each read goes over days of requests.

import assert from "node:assert/strict";
import test from "node:test";

import { createStore, statsPath } from "../rust/assets/app/state.js";
import { createStatsPage } from "../rust/assets/app/pages/stats.js";
import { buttonNamed, read } from "./console-dom.js";
import { installFakeDocument } from "./console-world.js";

installFakeDocument();

const BLOCKS = [
  { kind: "text", text: "## 7 days" },
  { kind: "table", columns: [{ label: "account" }, { label: "used", unit: "percent" }], rows: [["work", 41]] },
];
const hrefs = (node) => node.byTag("A").map((a) => a.getAttribute("href"));

test("usage: the hash names days or a session, and the daemon is asked for just that", () => {
  assert.equal(statsPath(""), "/stats");
  assert.equal(statsPath("30"), "/stats?days=30");
  assert.equal(statsPath("m2/s1"), "/at/m2/stats?session=s1", "counted where it works");
  // A session's name may be all digits; it is longer than any number of days.
  assert.equal(statsPath("01234567890123456789012345678901"), "/stats?session=01234567890123456789012345678901");
});

test("usage: the daemon's blocks, the other days to choose, and a way back to the session", () => {
  let again = 0;
  const page = createStatsPage({ refreshStats: () => again++ });
  const week = page.render({ name: "", stats: { blocks: BLOCKS } });
  assert.deepEqual(hrefs(week), ["#stats/1", "#stats/30", "#stats/90"]);
  assert.match(read(week), /7 days .*account used work 41%/u);
  buttonNamed(week, "Refresh").click();
  assert.equal(again, 1);
  const one = page.render({ name: "abc", stats: null });
  assert.deepEqual(hrefs(one), ["#session/abc", "#stats"]);
  assert.match(read(one), /reading…/u);
});

test("usage: it is read when opened and when asked to, and never on the feed", async () => {
  const asked = [];
  const store = createStore({
    get: async (path) => {
      asked.push(path);
      return { blocks: [] };
    },
  });
  await store.open("stats", "30");
  await store.handle({ kind: "session" });
  await store.handle({ kind: "request" });
  await store.reload(["stats"]);
  assert.deepEqual(asked, ["/stats?days=30", "/stats?days=30"]);
  await store.open("sessions");
  assert.equal(store.current.stats, null, "another time's numbers are not shown under this one");
});
