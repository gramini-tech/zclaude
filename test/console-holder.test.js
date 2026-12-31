// The page in an editor's frame: which links it hands to the editor and which it follows, the files and
// changes that open there, what the editor may tell it, and how marked text goes into a message. Out
// of a frame none of it happens.

import assert from "node:assert/strict";
import { afterEach, test } from "node:test";

import { blockNode, refNode } from "../rust/assets/app/blocks.js";
import { el } from "../rust/assets/app/dom.js";
import {
  askToOpenAgain,
  handOverLinks,
  hearHolder,
  markedWords,
  placeIn,
  standAlone,
} from "../rust/assets/app/holder.js";
import { markdown } from "../rust/assets/app/markdown.js";
import { buttonNamed, FakeNode, read } from "./console-dom.js";
import { installFakeDocument } from "./console-world.js";

installFakeDocument();

/** A page in a frame, on `hash`; what it says to the editor is in `sent`. */
function framed(hash = "#session/s1") {
  const sent = [];
  const page = {
    sent,
    listeners: {},
    addEventListener: (kind, handler) => (page.listeners[kind] = handler),
    document: Object.assign(new FakeNode("html"), { body: new FakeNode("body") }),
    location: { hash },
    history: { replaceState: (_state, _title, to) => (page.location.hash = to) },
    parent: { postMessage: (what, to) => sent.push([what, to]) },
  };
  return page;
}
/** What a click on `link` does: whether the page's own way was stopped, and what was said. */
function clicked(page, target) {
  const { defaultPrevented } = page.document.dispatch("click", { target });
  return [defaultPrevented, page.sent.splice(0).map(([what]) => what)];
}
/** The views ask the window itself whether an editor holds it. */
const hold = (parent) => Object.defineProperty(globalThis, "parent", { value: parent, configurable: true });
afterEach(() => hold(undefined));

test("holder: a link that would open a window goes to the editor; out of a frame the browser has it", () => {
  const link = el("a", { target: "_blank" }, el("b", { text: "sign in" }));
  link.href = "https://claude.ai/oauth/authorize";
  const page = framed();
  handOverLinks(page);
  assert.deepEqual(clicked(page, link.children[0]), [true, [{ cdeck: "open", url: link.href }]]);
  assert.deepEqual(clicked(page, el("p")), [false, []]);
  const alone = { ...framed(), document: new FakeNode("html") };
  alone.parent = alone;
  handOverLinks(alone);
  assert.equal(alone.document.dispatch("click", { target: link }).defaultPrevented, false);
  assert.equal(askToOpenAgain(alone), false);
  assert.equal(askToOpenAgain(page), true);
  assert.deepEqual(page.sent, [[{ cdeck: "over", hash: "#session/s1" }, "*"]]);
});

test("holder: a chat stands alone when its hash says so, and leaves every page but the sessions to the console", () => {
  const link = (href) => el("a", { href });
  const whole = framed("#sessions");
  standAlone(whole);
  handOverLinks(whole);
  assert.deepEqual(clicked(whole, link("#fleet")), [false, []], "the console has all pages itself");
  const chat = framed("#alone/session/lab/s1");
  standAlone(chat);
  handOverLinks(chat);
  assert.equal(chat.location.hash, "#session/lab/s1");
  assert.match(chat.document.body.className, /\balone\b/u);
  assert.deepEqual(clicked(chat, link("#stats/s1")), [true, [{ cdeck: "page", hash: "#stats/s1" }]]);
  for (const own of ["#sessions", "#session/s2"]) assert.deepEqual(clicked(chat, link(own)), [false, []]);
});

test("holder: words that name a file are told from words that do not", () => {
  const found = {
    "src/a.rs": ["src/a.rs", null],
    "src/a.rs:12": ["src/a.rs", 12],
    "src/a.rs:12:4": ["src/a.rs", 12],
    "src/a.rs#L3-L20": ["src/a.rs", 3],
    "a.rs:7": ["a.rs", 7],
    "/w/shop/.env.example": ["/w/shop/.env.example", null],
    "~/notes/a.md": ["~/notes/a.md", null],
    [String.raw`C:\w\a.rs:3`]: [String.raw`C:\w\a.rs`, 3],
  };
  for (const [words, [path, line]] of Object.entries(found)) assert.deepEqual(placeIn(words), { path, line }, words);
  for (const words of ["self.len", "Cargo.toml", "cat src/a.rs", "https://a.example/b.html", "src/agui", "", "a:1"])
    assert.equal(placeIn(words), null, words);
});

test("holder: a file named in a reply, a link or a block opens in the editor where the session's folder is here", () => {
  hold(framed().parent);
  const page = framed();
  handOverLinks(page);
  const said = markdown("See `src/a.rs:12`, [the test](test/a.js#L3) and `self.len`.");
  const log = el("div", { "data-cwd": "/w/shop" }, ...said, refNode({ to: "file", path: "Cargo.toml", line: 2 }, {}));
  const links = log.byClass("file");
  assert.deepEqual(links.map(read), ["src/a.rs:12", "the test", "Cargo.toml:2"]);
  const asked = links.map((link) => clicked(page, link)[1][0]);
  assert.deepEqual(asked, [
    { cdeck: "file", path: "src/a.rs", line: 12, cwd: "/w/shop" },
    { cdeck: "file", path: "test/a.js", line: 3, cwd: "/w/shop" },
    { cdeck: "file", path: "Cargo.toml", line: 2, cwd: "/w/shop" },
  ]);
  log.removeAttribute("data-cwd");
  assert.deepEqual(clicked(page, links[0]), [true, []], "the files of another machine are not here");
  hold(undefined);
  assert.equal(el("div", {}, ...markdown("`src/a.rs:12`")).byClass("file").length, 0, "no editor, no link");
});

test("holder: a change has a button that opens it as the editor's diff, with both versions", () => {
  const change = { kind: "diff", file: { to: "file", path: "src/a.rs" }, before: "p1", after: "p2", added: 3, removed: 1 };
  const ctx = { session: "s1", at: "lab", cwd: "/w/shop", api: {} };
  assert.equal(buttonNamed(blockNode(change, ctx), "open"), null, "no editor, no button");
  const editor = framed();
  hold(editor.parent);
  buttonNamed(blockNode(change, ctx), "open").click();
  assert.deepEqual(editor.sent, [
    [{ cdeck: "diff", at: "lab", session: "s1", cwd: "/w/shop", path: "src/a.rs", before: "p1", after: "p2" }, "*"],
  ]);
});

test("holder: only what holds the frame is heard, and only in a frame", () => {
  const heard = [];
  const page = framed();
  hearHolder((said) => heard.push(said), page);
  page.listeners.message({ source: page.parent, data: { cdeck: "go", hash: "#sessions" } });
  page.listeners.message({ source: {}, data: { cdeck: "go", hash: "#fleet" } });
  page.listeners.message({ source: page.parent, data: "hello" });
  assert.deepEqual(heard, [{ cdeck: "go", hash: "#sessions" }]);
  const free = framed();
  free.parent = free;
  hearHolder((said) => heard.push(said), free);
  assert.deepEqual(free.listeners, {});
});

test("holder: marked text goes by path and lines where the session has the file, else word for word", () => {
  const marked = { path: "/w/shop/src/a.rs", name: "a.rs", lines: [3, 20], text: "fn a() {}\n" };
  assert.equal(markedWords(marked, "/w/shop"), "@src/a.rs#L3-L20 ");
  assert.equal(markedWords({ ...marked, lines: [3, 3] }, "/w/shop"), "@src/a.rs#L3 ");
  assert.equal(markedWords(marked, "/w/sho"), "@/w/shop/src/a.rs#L3-L20 ", "a folder that only begins alike");
  const windows = { ...marked, path: String.raw`C:\w\shop\src\a.rs` };
  assert.equal(markedWords(windows, String.raw`C:\w\shop`), "@src/a.rs#L3-L20 ");
  const whole = "a.rs, lines 3 to 20:\n```\nfn a() {}\n```\n";
  assert.equal(markedWords(marked, null), whole, "a session on another machine");
  assert.equal(markedWords({ ...marked, path: null }, "/w/shop"), whole, "a file that is not saved");
  assert.match(markedWords({ ...marked, path: null, text: "```\nx\n```" }, null), /^a\.rs[^\n]+\n````\n```\nx\n```\n````\n$/u);
});
