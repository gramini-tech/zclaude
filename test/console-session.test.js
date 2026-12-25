// The page of one session against a fake daemon: the log read as a stream, the settings offered by
// the session itself, asks with their wait, a session that went on elsewhere, and one whose worker
// is gone.

import assert from "node:assert/strict";
import test from "node:test";

import { createApi } from "../rust/assets/app/api.js";
import { answeredByWords, createSessionPage } from "../rust/assets/app/pages/session.js";
import { buttonNamed, read } from "./console-dom.js";
import { installFakeDocument } from "./console-world.js";

installFakeDocument();

// The page reads the real clock, so what it is told is told from now.
const NOW = Date.now();

const wait = (ms) =>
  new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
/** The page reads a session's events with the global fetch. */
const useFetch = (value) => Object.defineProperty(globalThis, "fetch", { value, configurable: true, writable: true });
const choice = (key, label, words) => ({
  key,
  label,
  is: { kind: "choice", options: words.map((word) => ({ value: word, label: word })), many: false },
  required: false,
  help: "",
});
const OPTIONS = [
  choice("tier", "Model", ["T1", "T2"]),
  choice("effort", "Effort", ["low", "high"]),
  choice("mode", "Mode", ["ask", "auto"]),
];
const opened = (extra = {}) => ({
  id: "s1",
  root: "s1",
  cwd: "/w/shop",
  machine: "studio",
  harness: "native",
  tier: "T2",
  ...extra,
});

/** A daemon that serves one session: `events` as a stream left open, and `shown` for `GET sessions/{id}`. */
function daemon(events, shown) {
  const orders = [];
  const reads = [];
  const fetchFn = async (url, init = {}) => {
    const path = url.split("/__cdeck/api", 2)[1];
    if (path.startsWith("/sessions/s1/events")) {
      let seq = 0;
      const frames = events.map((body) => `data: ${JSON.stringify({ seq: ++seq, at_ms: NOW + seq, ...body })}\n\n`);
      // The frames, then nothing until the reader is stopped.
      const chunks = [new TextEncoder().encode(frames.join(""))];
      const stopped = new Promise((resolve, reject) => {
        init.signal?.addEventListener("abort", () => reject(new Error("stopped")));
      });
      const read = async () => (chunks.length > 0 ? { value: chunks.shift(), done: false } : stopped);
      const body = { getReader: () => ({ read }) };
      return { ok: true, status: 200, body };
    }
    if (init.method === "POST") orders.push(JSON.parse(init.body));
    else reads.push(path);
    const reply = path === "/sessions/s1" ? shown : { taken: true };
    return { ok: true, status: 200, text: async () => JSON.stringify(reply) };
  };
  return { fetchFn, orders, reads };
}

/** The page, drawn and caught up with the log; `stop` ends its stream and clocks. */
async function open(events, shown, teams = []) {
  const world = daemon(events, shown);
  const real = fetch;
  useFetch(world.fetchFn);
  const page = createSessionPage({ api: createApi({ fetchFn: world.fetchFn, csrf: "c" }) });
  const node = page.render({ name: "s1", sessions: { teams } });
  await wait(750);
  return {
    ...world,
    node,
    redraw: (rows) => page.render({ name: "s1", sessions: { teams: rows } }),
    stop: () => {
      page.leave();
      useFetch(real);
    },
  };
}

const said = {
  event: "said",
  id: "i",
  by: { is: "owner", at: "console" },
  content: [{ kind: "text", text: "Fix the shop" }],
};
const row = (id, now = {}, extra = {}) => ({
  opened: opened({ id, ...extra }),
  live: true,
  now: { state: "idle", title: "", asks: [], seq: 1, at_ms: NOW, ...now },
});
const shown = (extra = {}) => ({ opened: opened(), live: true, can: { rewind: "no" }, options: OPTIONS, ...extra });

test("session page: settings are the session's own options, what they are now comes from the log, only the change is sent", async () => {
  const page = await open([{ event: "opened", ...opened() }, { event: "set", values: { mode: "ask" } }, said], shown());
  try {
    const [settings] = page.node.byClass("settings");
    assert.equal(settings.hidden, false);
    assert.equal(settings.byTag("SUMMARY")[0].textContent, "⚙ tier T2 · mode ask");
    assert.ok(!page.reads.includes("/harnesses"), "the harnesses are not asked for");
    const chosen = (key) =>
      settings.byTag("INPUT").filter((box) => box.getAttribute("name") === `set-${key}` && box.checked);
    assert.deepEqual(
      chosen("tier").map((box) => box.value),
      ["T2"],
    );
    assert.deepEqual(
      chosen("mode").map((box) => box.value),
      ["ask"],
    );
    assert.deepEqual(
      chosen("effort").map((box) => box.value),
      [""],
      "what was never set starts on leave it",
    );
    assert.match(read(settings), /leave it low high/u);
    const form = settings.byTag("FORM")[0];
    form.dispatch("submit");
    assert.equal(page.orders.length, 0, "nothing changed, nothing sent");
    assert.match(read(settings), /Nothing was changed\./u);
    const pick = (key, value) => {
      const boxes = settings.byTag("INPUT").filter((box) => box.getAttribute("name") === `set-${key}`);
      for (const box of boxes) box.checked = box.value === value;
    };
    pick("effort", "high");
    pick("mode", "ask");
    form.dispatch("submit");
    await wait(20);
    assert.deepEqual(
      page.orders.map((order) => [order.do, order.values]),
      [["set", { effort: "high" }]],
    );
  } finally {
    page.stop();
  }
});

test("session page: a session that was moved says where it went on, when the list tells", async () => {
  const page = await open([{ event: "opened", ...opened() }, said], shown());
  try {
    const banner = () => page.node.byClass("notice")[0];
    assert.equal(banner().hidden, true);
    page.redraw([row("s2", { title: "Fix the shop" }, { moved_from: "s1", cwd: "/w/shop" })]);
    assert.equal(banner().hidden, false);
    assert.equal(read(banner()), "This session went on as shop: Fix the shop .");
    assert.equal(banner().byTag("A")[0].getAttribute("href"), "#session/s2");
  } finally {
    page.stop();
  }
});

test("session page: asks show since when they wait and a member's are marked; assumed choices can be changed", async () => {
  const ask = { event: "asked", id: "mine", from: "s1", title: "Publish it?", want: { kind: "text" }, stops: "all" };
  const assumed = [
    { event: "asked", id: "u", from: "s1", title: "UTC?", want: { kind: "text" }, undoable: true, stops: "nothing" },
    { event: "answered", ask: "u", by: { is: "harness" }, value: "UTC", assumed: true },
  ];
  const kid = row(
    "k",
    {
      state: "waiting",
      title: "Test it",
      asks: [{ id: "kq", title: "Run live?", want: { kind: "text" }, at_ms: NOW - 900_000 }],
    },
    { root: "s1", parent: "s1" },
  );
  const page = await open([{ event: "opened", ...opened() }, said, ...assumed, ask], shown(), [kid]);
  try {
    assert.deepEqual(
      page.node
        .byClass("asks")[0]
        .byTag("H3")
        .map((title) => title.textContent),
      ["Run live?", "Publish it?"],
      "the longest wait first",
    );
    assert.match(read(page.node.byClass("asks")[0]), /↳ Test it · stops the team · asked 15 m ago/u);
    const chosen = page.node
      .byClass("assumed")
      .flatMap((box) => box.byClass("fold"))
      .at(0);
    chosen.byTag("TEXTAREA")[0].value = "local";
    chosen.byTag("FORM")[0].dispatch("submit");
    await wait(20);
    assert.deepEqual([page.orders.at(-1).ask, page.orders.at(-1).value], ["u", "local"]);
  } finally {
    page.stop();
  }
});

test("session page: a turn whose worker is gone is shown as interrupted, not as working", async () => {
  const page = await open([{ event: "opened", ...opened() }, said], shown({ live: false }));
  try {
    const [pill] = page.node.byClass("state");
    assert.equal(pill.textContent, "! failed");
    assert.equal(buttonNamed(page.node, "■ Stop").hidden, true);
  } finally {
    page.stop();
  }
});

test("session page: plain words answer the one question that stands in the way", () => {
  const text = { id: "t", want: { kind: "text" } };
  assert.equal(answeredByWords([text]).value("x"), "x");
  assert.equal(answeredByWords([text, { id: "u", want: { kind: "text" } }]), null);
  assert.equal(answeredByWords([{ ...text, stops: "nothing" }]), null);
  const form = { id: "f", want: { kind: "form", fields: [{ key: "a", is: { kind: "choice", free: true } }] } };
  assert.deepEqual(answeredByWords([form]).value("x"), { a: "x" });
  assert.equal(answeredByWords([{ id: "p", want: { kind: "permit", grants: [] } }]), null);
});
