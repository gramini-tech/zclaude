// The page of one session against a fake daemon that tells it in AG-UI as the real one was recorded: what
// it does, the last stretch of its log with what came before on demand, the questions after the last line, the settings that the
// session itself offers, one that went on elsewhere, and one whose worker is gone.

import assert from "node:assert/strict";
import test from "node:test";

import { createApi } from "../rust/assets/app/api.js";
import { readied } from "../rust/assets/app/pages/attach.js";
import { STRETCH } from "../rust/assets/app/pages/team-log.js";
import { createSessionPage } from "../rust/assets/app/pages/session.js";
import { buttonNamed, read } from "./console-dom.js";
import { notes, opening, recorded, screenOf, seqIn, toldIn } from "./console-told.js";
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
const choice = (key, label, words, now = null) => ({
  key,
  label,
  now,
  is: { kind: "choice", options: words.map((word) => ({ value: word, label: word })), many: false },
  required: false,
  help: "",
});
const OPTIONS = [
  choice("tier", "Model", ["T1", "T2"], "T2"),
  choice("effort", "Effort", ["low", "high"]),
  choice("mode", "Mode", ["ask", "auto"], "ask"),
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

/** The recorded session that the page is told: it is opened, somebody speaks, a question is asked and answered, and so on. */
const TALK = recorded("talk").steps;
const OPENED = TALK.slice(0, 2);
const ASKED = TALK.slice(0, 3);

/**
 * A daemon that serves one session, told up to the last of `steps`: a stream left open, and `shown` for `GET sessions/{id}`.
 * `now` in it is what the stream says of the session beside what is recorded. `tell(events)` is something that happens,
 * and `cut()` ends every stream.
 */
function daemon(steps, shown) {
  const orders = [];
  const reads = [];
  const streams = [];
  const open = new Set();
  const screen = screenOf(steps);
  const last = () => Math.max(0, ...screen.messages.map(seqIn).filter(Number.isFinite));
  // As the daemon says it of itself: what each ask waits since, and when something happened last.
  const now = (more = {}) => ({ ...screen.state.now, ...more });
  const told = { ...screen.state, now: now(shown.now) };
  screen.take({ type: "STATE_SNAPSHOT", snapshot: told });
  const is = () => ({ ...shown, now: { ...now(), at_ms: NOW, seq: last() } });
  const frame = (some) =>
    new TextEncoder().encode(some.map((event) => `id: ${last()}\ndata: ${JSON.stringify(event)}\n\n`).join(""));
  const tell = (events) => {
    for (const event of events) screen.take(event);
    for (const stream of open) stream.send(frame(events));
  };
  const cut = () => {
    for (const stream of open) stream.end();
  };
  const fetchFn = async (url, init = {}) => {
    const path = url.split("/__cdeck/api", 2)[1];
    const asked = new URLSearchParams(path.split("?", 2)[1]);
    if (path.includes("/sessions/s1/messages")) {
      const isIn = (message) => seqIn(message) > asked.get("after") && seqIn(message) <= asked.get("upto");
      reads.push(path);
      return { ok: true, status: 200, text: async () => JSON.stringify({ messages: screen.messages.filter(isIn) }) };
    }
    if (path.includes("/sessions/s1/ui")) {
      streams.push(path);
      // What is there already, then what happens, until the reader is stopped.
      const chunks = [frame(opening(screen, Number(asked.get("after"))))];
      let wake = null;
      let fail = null;
      const stream = {
        send(chunk) {
          chunks.push(chunk);
          wake?.();
        },
        end() {
          open.delete(stream);
          fail = new Error("stopped");
          wake?.();
        },
      };
      open.add(stream);
      init.signal?.addEventListener("abort", stream.end);
      const read = async () => {
        while (chunks.length === 0) {
          if (fail) throw fail;
          // eslint-disable-next-line no-await-in-loop -- one chunk after the other is what a stream is
          await new Promise((resolve) => {
            wake = resolve;
          });
        }
        return { value: chunks.shift(), done: false };
      };
      const body = { getReader: () => ({ read }) };
      return { ok: true, status: 200, body };
    }
    if (path.endsWith("/piles")) {
      const { body } = init;
      const isTaken = body.type !== "text/plain";
      const reply = isTaken ? { pile: `${body.type} of ${body.size}` } : { error: "No.", hint: "Name it." };
      return { ok: isTaken, status: isTaken ? 200 : 400, text: async () => JSON.stringify(reply) };
    }
    if (init.method === "POST") orders.push({ path, ...JSON.parse(init.body) });
    else reads.push(path);
    const known = { commands: shown.commands, files: shown.files, taken: true };
    const reply = path.endsWith("/sessions/s1") ? is() : known;
    return { ok: true, status: 200, text: async () => JSON.stringify(reply) };
  };
  return { fetchFn, orders, reads, streams, tell, cut };
}

/** The page, drawn and caught up with the log; `stop` ends its stream and clocks. */
async function open(steps, shown, teams = [], name = "s1") {
  const world = daemon(steps, shown);
  const real = fetch;
  useFetch(world.fetchFn);
  const page = createSessionPage({ api: createApi({ fetchFn: world.fetchFn, csrf: "c" }) });
  const deck = (rows) => ({ name, machines: { machines: [{ is: { teams: rows } }] } });
  const node = page.render(deck(teams));
  await wait(120);
  return {
    ...world,
    node,
    redraw: (rows) => page.render(deck(rows)),
    put: page.put,
    stop: () => {
      page.leave();
      useFetch(real);
    },
  };
}

const row = (id, now = {}, extra = {}) => ({
  opened: opened({ id, ...extra }),
  live: true,
  now: { state: "idle", title: "", asks: [], seq: 1, at_ms: NOW, ...now },
});
const shown = (extra = {}) => ({ opened: opened(), live: true, can: { rewind: "no" }, options: OPTIONS, ...extra });

test("session page: settings are the session's own options, what they are now comes with them, only the change is sent", async () => {
  const page = await open(OPENED, shown());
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
  const page = await open(OPENED, shown());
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
  const ask = { id: "mine", from: "s1", title: "Publish it?", want: { kind: "text" }, stops: "all", at_ms: NOW };
  const taken = { id: "u", from: "s1", title: "UTC?", want: { kind: "text" }, undoable: true, stops: "nothing" };
  const now = { state: "waiting", asks: [ask], assumed: [{ ask: taken, value: "UTC" }] };
  const kid = row(
    "k",
    {
      state: "waiting",
      title: "Test it",
      asks: [{ id: "kq", title: "Run live?", want: { kind: "text" }, at_ms: NOW - 900_000 }],
    },
    { root: "s1", parent: "s1" },
  );
  const page = await open(ASKED, shown({ now }), [kid]);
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
  const page = await open(OPENED, shown({ live: false, now: { state: "failed" } }));
  try {
    const [pill] = page.node.byClass("state");
    assert.equal(pill.textContent, "! failed");
    assert.equal(buttonNamed(page.node, "■ Stop").hidden, true);
  } finally {
    page.stop();
  }
});

test("session page: a team that waits for room says so, and can be called off", async () => {
  const waits = { state: "queued", before: 1 };
  for (const teams of [[], [{ ...row("s1", waits), live: false }]]) {
    const page = await open(OPENED, shown({ live: false, now: waits }), teams);
    try {
      const [pill] = page.node.byClass("state");
      assert.equal(pill.textContent, "… waits for room");
      assert.equal(buttonNamed(page.node, "■ Stop").hidden, false);
    } finally {
      page.stop();
    }
  }
});

test("session page: a question stands after the last line, is answered there, and goes when the log tells the answer", async () => {
  const page = await open(OPENED, shown());
  try {
    const log = page.node.byClass("log")[0];
    assert.equal(log.children.at(-1).className, "asks", "the questions are the end of the conversation");
    assert.equal(page.node.byClass("held").length, 0);
    page.tell(TALK[2].told);
    await wait(80);
    assert.equal(page.reads.length, 1, "the stream says what it waits for: nobody is asked again");
    assert.equal(page.node.byClass("state")[0].textContent, "? waiting for you");
    const [composer] = page.node.byClass("held");
    assert.match(read(composer.byClass("wait")[0]), /^The team waits for the answer above\. Say something else$/u);
    const [card] = log.byClass("ask");
    card.byTag("TEXTAREA")[0].value = "the first";
    card.byTag("FORM")[0].dispatch("submit");
    await wait(20);
    assert.equal(page.orders[0].value, "the first");
    assert.match(read(card), /✔ Sent\. The team goes on\./u);
    assert.equal(buttonNamed(card, "Send answer").disabled, true, "one that was taken is not sent twice");
    page.tell(TALK[3].told);
    await wait(80);
    assert.equal(log.byClass("ask").length, 0);
    assert.match(read(log), /\? Which one\? → the first \(you, at the console\)/u);
    assert.equal(page.node.byClass("held").length, 0, "and the box to write in is back");
    assert.equal(page.node.byClass("state")[0].textContent, "⠸ working");
    page.tell(toldIn(TALK.slice(4, 6)));
    await wait(80);
    assert.match(page.node.byClass("working").at(-1).textContent, /^⠸ look/u, "what runs is named");
  } finally {
    page.stop();
  }
});

test("session page: after a cut it goes on from the last event, once, with what was answered meanwhile", async () => {
  const page = await open(ASKED, shown());
  try {
    page.cut();
    page.tell(toldIn(TALK.slice(3, 5)));
    await wait(1200);
    assert.deepEqual(
      page.streams.map((path) => path.split("=")[1]),
      ["0", "2"],
    );
    const [log] = page.node.byClass("events");
    assert.equal(log.byClass("line").length, 3);
    assert.match(read(log), /Which one\? → the first .* The first/u);
    assert.equal(page.node.byClass("ask").length, 0);
  } finally {
    page.stop();
  }
});

test("session page: what a session is set to comes back with its options", async () => {
  const page = await open(OPENED, shown());
  try {
    page.tell(TALK[8].told);
    await wait(250);
    assert.equal(page.reads.filter((path) => path === "/sessions/s1").length, 2, "asked again, once");
  } finally {
    page.stop();
  }
});

test("session page: a slash offers the commands of the session, and what is typed in full is sent", async () => {
  const commands = [
    { name: "context", about: "What fills the window" },
    { name: "goal", about: "Work until this is so", takes: "<what>" },
    { name: "own:go", about: "One of yours" },
  ];
  const can = { rewind: "no", commands: true };
  const page = await open(OPENED, shown({ can, commands }));
  try {
    const [offer] = page.node.byClass("offer");
    const box = page.node.byTag("TEXTAREA").at(-1);
    const type = async (words) => {
      box.value = words;
      box.dispatch("input");
      await wait(5);
    };
    const names = () => offer.children.map((row) => row.byTag("B")[0].textContent);
    await type("go");
    assert.ok(!page.reads.some((path) => path.endsWith("/commands")), "nobody asked for them yet");
    await type("/go");
    assert.deepEqual(names(), ["/goal", "/own:go"], "what begins so stands first");
    assert.equal(box.getAttribute("aria-activedescendant"), "offer-0");
    box.dispatch("keydown", { key: "ArrowDown" });
    assert.deepEqual(
      offer.children.map((row) => row.getAttribute("aria-selected")),
      ["false", "true"],
    );
    box.dispatch("keydown", { key: "ArrowUp" });
    box.dispatch("keydown", { key: "Enter" });
    assert.equal(box.value, "/goal ", "it is put into the box, since something is to follow");
    assert.equal(offer.hidden, true);
    assert.equal(page.orders.length, 0);
    await type("/context");
    box.dispatch("keydown", { key: "Enter" });
    await wait(5);
    assert.equal(page.orders[0].content[0].text, "/context");
    assert.equal(page.reads.filter((path) => path.endsWith("/commands")).length, 1, "asked for once");
    await type("/go");
    box.dispatch("keydown", { key: "Escape" });
    assert.deepEqual([offer.hidden, box.value], [true, "/go"], "Esc closes the list and keeps the words");
  } finally {
    page.stop();
  }
});

test("session page: files that are chosen, pasted or dropped go along with what is said", async () => {
  const page = await open(OPENED, shown({ can: { rewind: "no", runs: true } }));
  try {
    const file = (name, type) => new File(["1234"], name, { type });
    const [chips] = page.node.byClass("attached");
    const [form] = page.node.byClass("composer");
    const box = form.byTag("TEXTAREA")[0];
    const chooser = form.byTag("INPUT").find((input) => input.getAttribute("type") === "file");
    chooser.files = [file("a plan.pdf", "application/pdf"), file("b.png", "image/png")];
    chooser.dispatch("change");
    assert.equal(read(chips), "a plan.pdf … ✕ b.png … ✕", "each is there at once, on its way");
    form.dispatch("submit");
    await wait(20);
    const pdf = { kind: "image", pile: "application/pdf of 4", alt: "a plan.pdf" };
    const png = { kind: "image", pile: "image/png of 4", alt: "b.png" };
    assert.deepEqual(page.orders[0].content, [pdf, png], "a file needs no words, and sending waits for it");
    assert.equal(read(chips), "");

    const words = form.dispatch("drop", { dataTransfer: { files: [] } });
    assert.equal(words.defaultPrevented, false, "words that are dropped go into the box");
    const pasted = box.dispatch("paste", { clipboardData: { files: [file("b.png", "image/png")] } });
    assert.equal(pasted.defaultPrevented, true);
    form.dispatch("drop", { dataTransfer: { files: [file("n.txt", "text/plain"), file("c.png", "image/png")] } });
    await wait(20);
    assert.equal(read(chips), "b.png ✕ c.png ✕");
    assert.match(read(form), /n\.txt: No\. Name it\./u);
    chips.byTag("BUTTON")[1].click();
    box.value = "! look";
    form.dispatch("submit");
    await wait(20);
    assert.deepEqual(page.orders[1].content, [{ kind: "text", text: "! look" }, png], "no command where a file is along");
  } finally {
    page.stop();
  }
});

test("a large image, or one of a kind that no model takes, is drawn anew; a PDF never is", () => {
  const drawn = (type, size) => readied({ type, size }, () => "anew") === "anew";
  const large = 1_000_001;
  assert.deepEqual(
    [drawn("image/png", 10), drawn("image/png", large), drawn("image/heic", 10), drawn("application/pdf", large)],
    [false, true, true, false],
  );
});

test("session page: an @ offers files where it is typed, and a ! runs a command of your own", async () => {
  const can = { rewind: "no", commands: true, runs: true };
  const files = ["src/", "src/main.rs"];
  const page = await open(OPENED, shown({ can, files }));
  try {
    const [offer] = page.node.byClass("offer");
    const box = page.node.byTag("TEXTAREA").at(-1);
    const type = async (words, cursor = words.length) => {
      box.value = words;
      box.selectionStart = cursor;
      box.dispatch("input");
      await wait(5);
    };
    await type("me@home");
    assert.equal(offer.hidden, true, "an address is no file");
    await type("fix @ma now", 7);
    assert.ok(page.reads.at(-1).endsWith("/files?like=ma"), page.reads.at(-1));
    assert.equal(offer.children[1].byTag("B")[0].textContent, "@src/main.rs");
    box.dispatch("keydown", { key: "ArrowDown" });
    box.dispatch("keydown", { key: "Tab" });
    assert.deepEqual([box.value, box.selectionStart], ["fix @src/main.rs  now", 17]);
    await type("! git status");
    box.dispatch("keydown", { key: "Enter" });
    await wait(5);
    const { do: what, command } = page.orders.at(-1);
    assert.deepEqual([what, command], ["run", "git status"]);
  } finally {
    page.stop();
  }
});

test("session page: a long history opens at its last stretch, and reads the one before when it is asked for", async () => {
  const messages = notes(1, 2 * STRETCH + 50);
  const page = await open([{ seq: 0, told: [{ type: "MESSAGES_SNAPSHOT", messages }] }], shown());
  try {
    const lines = () => page.node.byClass("line");
    assert.match(page.streams[0], new RegExp(`after=${STRETCH + 50}\\b`, "u"));
    assert.deepEqual([lines().length, read(lines()[0])], [STRETCH, `✎ noted: ${STRETCH + 51}`]);
    const earlier = buttonNamed(page.node, "↑ earlier");
    assert.equal(earlier.hidden, false);
    earlier.click();
    earlier.click();
    await wait(60);
    assert.deepEqual([lines().length, read(lines()[0])], [2 * STRETCH, "✎ noted: 51"], "a second click asks nothing");
    earlier.click();
    await wait(60);
    assert.deepEqual([lines().length, earlier.hidden], [2 * STRETCH + 50, true], "there is nothing before the first");
  } finally {
    page.stop();
  }
});

test("session page: a team of another machine is read, answered and followed there", async () => {
  const at = { id: "m2", label: "lab", up: true, seen_ms: NOW };
  const mine = { ...row("s1"), at };
  const child = { ...row("s2", { title: "Tests" }, { root: "s1", parent: "s1" }), at };
  const page = await open(
    ASKED,
    shown(),
    [mine, child],
    "m2/s1",
  );
  try {
    assert.deepEqual(page.reads, ["/at/m2/sessions/s1"]);
    assert.ok(page.streams.length > 0 && page.streams.every((path) => path.startsWith("/at/m2/sessions/s1/ui")));
    assert.match(read(page.node), /shop · lab · native/u, "the name it has on the deck");
    assert.equal(page.node.byClass("members")[0].byTag("A")[0].getAttribute("href"), "#session/m2/s2");
    const usage = page.node.byTag("A").find((link) => link.textContent === "usage");
    assert.equal(usage.getAttribute("href"), "#stats/m2/s1");
    const [card] = page.node.byClass("ask");
    card.byTag("TEXTAREA")[0].value = "the first";
    card.byTag("FORM")[0].dispatch("submit");
    await wait(20);
    assert.deepEqual([page.orders[0].path, page.orders[0].value], ["/at/m2/sessions/s1/orders", "the first"]);
  } finally {
    page.stop();
  }
});

test("session page: text marked in the editor goes where the cursor is; of another machine's session word for word", async () => {
  const marked = { path: "/w/shop/src/a.rs", name: "a.rs", lines: [3, 20], text: "fn a() {}" };
  const page = await open(OPENED, shown());
  try {
    const [box] = page.node.byClass("composer")[0].byTag("TEXTAREA");
    box.value = "Why? Thanks";
    box.selectionStart = 4;
    page.put(marked);
    assert.equal(box.value, "Why? @src/a.rs#L3-L20  Thanks");
  } finally {
    page.stop();
  }
  const there = await open(OPENED, shown(), [{ ...row("s1"), at: { id: "m2", label: "lab", up: true } }], "m2/s1");
  try {
    there.put(marked);
    const [box] = there.node.byClass("composer")[0].byTag("TEXTAREA");
    assert.equal(box.value, "a.rs, lines 3 to 20:\n```\nfn a() {}\n```\n");
  } finally {
    there.stop();
  }
});
