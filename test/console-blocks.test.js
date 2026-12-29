// How the page draws each kind of block (session/block.rs): every kind, a kind from a newer
// version, and one that cannot be read. What is long or in a pile is read only when opened, and
// a picture is the pile itself, asked for with no range.

import assert from "node:assert/strict";
import test from "node:test";

import {
  blockNode,
  blocksNodes,
  lineDiff,
  pilePath,
  refNode,
  toneOf,
  unitText,
  unknownText,
} from "../rust/assets/app/blocks.js";
import { el } from "../rust/assets/app/dom.js";
import { read } from "./console-dom.js";
import { installFakeDocument, settled } from "./console-world.js";

installFakeDocument();

/** The API as a block uses it: piles by name, read by range as text. */
function apiOf(piles) {
  const reads = [];
  const part = async (path, { start = 0, end } = {}) => {
    reads.push(`${path} ${start}..${end}`);
    const all = piles[path.split("/").at(-1)] ?? "";
    return { text: all.slice(start, end), total: all.length };
  };
  return { api: { part }, reads };
}

const opened = (node) => {
  node.open = true;
  node.dispatch("toggle");
  return node;
};

test("blocks: a text, code with its place, a table with a unit and links, and a group folded", () => {
  const { api } = apiOf({});
  const ctx = { session: "s", api, copy: () => {} };
  const [text, code, long, table, group] = blocksNodes(
    [
      { kind: "text", text: "**hi**" },
      { kind: "code", text: "fn a() {}", lang: "rust", at: { to: "file", path: "src/a.rs", line: 3 } },
      { kind: "code", text: Array.from({ length: 40 }, (_, i) => `l${i}`).join("\n") },
      {
        kind: "table",
        columns: [{ label: "test" }, { label: "time", unit: "ms" }],
        rows: [
          ["a", 1500],
          [{ text: "docs", link: { to: "url", url: "https://example.com" } }, null],
        ],
      },
      { kind: "group", title: "details", folded: true, blocks: [{ kind: "text", text: "inside" }] },
    ],
    ctx,
  );
  assert.equal(text.className, "md");
  assert.equal(text.byTag("STRONG")[0].textContent, "hi");
  assert.equal(read(code), "src/a.rs:3 fn a() {}");
  assert.equal(code.byTag("BUTTON")[0].className, "btn link path");
  assert.equal(long.byTag("PRE")[0].textContent.split("\n").length, 12);
  assert.equal(long.byTag("BUTTON")[0].textContent, "… 28 more");
  long.byTag("BUTTON")[0].click();
  assert.equal(long.byTag("PRE")[0].textContent.split("\n").length, 40);
  assert.equal(long.byTag("BUTTON").length, 0);
  assert.deepEqual(
    table.byTag("TD").map((td) => [td.className, td.textContent]),
    [
      ["", "a"],
      ["num", "2 s"],
      ["", "docs"],
      ["", ""],
    ],
  );
  assert.deepEqual(
    table.byTag("TH").map((th) => th.className),
    table
      .byTag("TD")
      .slice(0, 2)
      .map((td) => td.className),
    "a heading stands over its figures",
  );
  assert.equal(table.byTag("A")[0].getAttribute("href"), "https://example.com");
  assert.equal(group.open, false);
  assert.equal(group.textContent, "details");
  opened(group);
  assert.equal(read(group), "details inside");
});

test("blocks: a change compares its two sides when opened, and says when a file is new or gone", () => {
  const { api } = apiOf({ b: "one\ntwo\nthree\n", a: "one\n2\nthree\nfour\n" });
  const ctx = { session: "s", api };
  const [diff, made, gone] = blocksNodes(
    [
      { kind: "diff", file: { to: "file", path: "src/a.rs" }, before: "b", after: "a", added: 2, removed: 1 },
      { kind: "diff", file: { to: "file", path: "src/new.rs" }, before: null, after: "a", added: 4, removed: 0 },
      { kind: "diff", file: { to: "file", path: "src/old.rs" }, before: "a", after: null, added: 0, removed: 4 },
    ],
    ctx,
  );
  assert.equal(diff.open, false);
  opened(diff);
  return settled().then(() => {
    assert.deepEqual(
      diff.byClass("diff")[0].children.map((row) => row.textContent),
      ["  one", "- two", "+ 2", "  three", "+ four"],
    );
    assert.match(read(diff), /^src\/a\.rs \+2 -1 one - two \+ 2 three \+ four$/u);
    assert.match(read(made), /new file/u);
    assert.match(read(gone), /deleted/u);
    assert.deepEqual(
      lineDiff("a\nb\nc", "a\nB\nc\nd")
        .map(([sign]) => sign)
        .join(""),
      " -+ +",
    );
    assert.equal(lineDiff("", "x").length, 1);
  });
});

test("blocks: a measure is a bar with its marks, a series a chart, and steps show their state", () => {
  const { api } = apiOf({});
  const [plain, count, series, steps, broken] = blocksNodes(
    [
      {
        kind: "measure",
        label: "week",
        value: 95,
        unit: "percent",
        of: 100,
        good: "low",
        marks: [{ at: 90, label: "limit" }],
      },
      { kind: "measure", label: "files", value: 3, unit: "count", good: "neither" },
      {
        kind: "series",
        label: "cost",
        unit: "usd",
        points: [
          [1, 1],
          [2, 3],
          [3, 2],
        ],
      },
      {
        kind: "steps",
        steps: [
          { label: "build", state: "done" },
          { label: "test", state: "running" },
          { label: "ship", state: "failed" },
        ],
      },
      { kind: "steps" },
    ],
    { session: "s", api },
  );
  const bar = plain.byTag("DIV").find((node) => node.getAttribute("role") === "meter");
  assert.equal(bar.getAttribute("aria-valuenow"), "95");
  assert.equal(bar.children.at(0).className, "hot", "95% used of a window that is better low is hot");
  assert.equal(bar.children.at(1).style.left, "90%");
  assert.match(read(plain), /limit at 90%/u);
  assert.equal(
    count.byTag("DIV").some((node) => node.getAttribute("role") === "meter"),
    false,
    "a plain count has no bar",
  );
  assert.equal(read(series), "cost: now $2.00, lowest $1.00, highest $3.00");
  assert.equal(series.byTag("POLYLINE")[0].getAttribute("points").split(" ").length, 3);
  assert.deepEqual(
    steps.byTag("LI").map((li) => li.className),
    ["step done", "step running", "step failed"],
  );
  assert.match(read(steps), /build \(done\) . test \(running\) . ship \(failed\)/u);
  assert.equal(read(broken), "(a steps block that cannot be read)");
});

test("blocks: a command's output is read by ranges when opened, and a picture is the pile itself", () => {
  const { api, reads } = apiOf({ 12: Array.from({ length: 100 }, (_, i) => `line ${i}\n`).join("") });
  const ctx = { session: "s", api };
  const shown = el("div");
  const [output, image] = blocksNodes(
    [
      { kind: "output", pile: "12", from: 0, len: 880, exit: 2 },
      { kind: "image", pile: "img", alt: "a chart" },
    ],
    ctx,
  );
  shown.append(image);
  assert.equal(image.getAttribute("src"), "/__cdeck/api/sessions/s/piles/img");
  assert.equal(image.getAttribute("alt"), "a chart");
  assert.match(output.children.at(0).textContent, /^output #12, 880 B, exit 2$/u);
  assert.equal(reads.length, 0, "nothing is read before it is opened");
  opened(output);
  assert.equal(reads[0], "/sessions/s/piles/12 0..65536", "read from its start, one piece");
  image.dispatch("error");
  assert.equal(read(shown), "a chart save", "what is no picture can be saved");
  assert.equal(shown.byTag("A")[0].getAttribute("href"), "/__cdeck/api/sessions/s/piles/img?save=a%20chart");
  return settled().then(() => assert.match(output.byTag("PRE")[0].textContent, /^line 0\nline 1/u));
});

test("blocks: a file that is given opens as a page that is locked in, as text or not at all", async () => {
  const { api, reads } = apiOf({ m: "# Findings", p: "<h1>x</h1>" });
  const given = (path, pile) => ({ kind: "file", file: { to: "file", path }, pile, len: 2048 });
  const ctx = { session: "s", api: { ...api, base: "/__cdeck/api/at/far" }, copy: () => {} };
  const all = [given("/w/a b.html", "p"), given("C:\\w\\notes.md", "m"), given("/w/app.zip", "z")];
  const [page, notes, packed] = blocksNodes(all, ctx);
  const at = "/__cdeck/api/at/far/sessions/s/piles";
  const links = (node) => node.byTag("A").map((link) => link.getAttribute("href"));
  assert.deepEqual(links(page), [`${at}/p?page`, `${at}/p?save=a%20b.html`]);
  assert.deepEqual(links(packed), [`${at}/z?save=app.zip`]);
  assert.match(read(page), /^a b\.html 2 KB/u);
  assert.equal(page.byTag("IFRAME").length, 0, "nothing of it runs before it is opened");
  opened(page.byTag("DETAILS")[0]);
  const frame = page.byTag("IFRAME")[0];
  assert.equal(frame.getAttribute("src"), `${at}/p?page`);
  assert.ok(!frame.getAttribute("sandbox").includes("same-origin"));
  opened(notes.byTag("DETAILS")[0]);
  await settled();
  assert.equal(notes.byTag("H1").length + notes.byTag("H3").length + notes.byTag("H2").length, 1);
  assert.equal(packed.byTag("DETAILS").length, 0);
  assert.equal(reads.length, 1);
});

test("blocks: a kind from a newer version shows its own words, and a ref opens what it names", () => {
  const { api } = apiOf({});
  const copied = [];
  const asked = [];
  const copy = (words) => {
    copied.push(words);
  };
  const goAsk = (id) => {
    asked.push(id);
  };
  const ctx = { session: "s", api, copy, goAsk };
  const [globe, unnamed, empty] = blocksNodes([{ kind: "globe", say: "a globe" }, { kind: "orb" }, null], ctx);
  assert.equal(globe.textContent, "a globe", "a block from a newer version speaks for itself");
  assert.equal(unnamed.textContent, "(something this version cannot show: orb)");
  assert.equal(empty.textContent, "(something this version cannot show: unnamed)");
  assert.equal(unknownText({ event: "dreamt" }), "(something this version cannot show: dreamt)");
  const [file, commit, session, at, pile, ask, url, other] = [
    { to: "file", path: "/w/a.rs" },
    { to: "commit", hash: "0123456789abcdef" },
    { to: "session", session: "kid" },
    { to: "event", session: "kid", seq: 4 },
    { to: "pile", pile: "9" },
    { to: "ask", ask: "a1" },
    { to: "url", url: "javascript:alert(1)" },
    { to: "planet", say: "Mars" },
  ].map((ref) => refNode(ref, ctx));
  file.click();
  assert.deepEqual(copied, ["/w/a.rs"]);
  assert.equal(commit.textContent, "012345678");
  assert.equal(session.getAttribute("href"), "#session/kid");
  assert.equal(at.getAttribute("href"), "#session/kid");
  assert.equal(pile.className, "fold output");
  pile.open = false;
  ask.click();
  assert.deepEqual(asked, ["a1"]);
  assert.equal(url.tagName, "#TEXT");
  assert.equal(other.textContent, "Mars");
  assert.equal(blockNode({ kind: "text", text: "x" }, ctx).className, "md");
});

test("blocks: a value with its unit as the daemon words it, and which side of a share is good", () => {
  assert.deepEqual(
    [
      unitText("bytes", 1_048_576),
      unitText("bytes", 1536),
      unitText("tokens", 1_500_000),
      unitText("ms", 72_000),
      unitText("usd", 1.5),
      unitText("percent", 41.5),
      unitText("loaves", 3),
      unitText("count", null),
    ],
    ["1 MB", "1.5 KB", "1.5M tokens", "1 m 12 s", "$1.50", "41.5%", "3 loaves", "unknown"],
  );
  assert.deepEqual(
    [
      toneOf(82, 100, "low"),
      toneOf(82, 100, "high"),
      toneOf(50, 100, "neither"),
      toneOf(5, null, "low"),
      toneOf(72, 100, "low"),
    ].join(" "),
    "warn ok   warn",
  );
  assert.equal(pilePath("a/b", "c d"), "/sessions/a%2Fb/piles/c%20d");
});
