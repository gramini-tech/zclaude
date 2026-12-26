// Markdown of a model's or a person's words as DOM nodes: text never becomes markup, a link leaves
// the page only over http, https or mailto, and each block kind is its own node.

import assert from "node:assert/strict";
import test from "node:test";

import { markdown, safeLink } from "../rust/assets/app/markdown.js";
import { read } from "./console-dom.js";
import { installFakeDocument } from "./console-world.js";

installFakeDocument();

const TAGS = (nodes) => nodes.map((node) => node.tagName).join(" ");

test("markdown: a tag, an event or a script in the words stays words, and only a web address becomes a link", () => {
  const nodes = markdown(
    "<img src=x onerror=alert(1)> **bold** [bad](javascript:alert(1)) [also bad](data:text/html,x) [ok](https://example.com/a?b=1) <script>alert(1)</script> `a < b`",
  );
  assert.equal(TAGS(nodes), "P");
  assert.equal(nodes[0].byTag("IMG").length, 0);
  assert.equal(nodes[0].byTag("SCRIPT").length, 0);
  const links = nodes[0].byTag("A");
  assert.deepEqual(
    links.map((a) => a.getAttribute("href")),
    ["https://example.com/a?b=1"],
  );
  assert.equal(links[0].getAttribute("rel"), "noopener noreferrer");
  assert.match(
    read(nodes[0]),
    /<img src=x onerror=alert\(1\)> bold \[bad\]\(javascript:alert\(1\)\) also bad \(data:text\/html,x\) ok <script>alert\(1\)<\/script> a < b/u,
  );
  assert.equal(nodes[0].byTag("STRONG")[0].textContent, "bold");
  assert.equal(nodes[0].byTag("CODE")[0].textContent, "a < b");
  assert.equal(safeLink("x", "HTTPS://example.com").tagName, "A");
  assert.equal(safeLink("x", "ftp://example.com").tagName, "#TEXT");
});

test("markdown: headings, lists, a table, a quote, a rule and fenced code are each their own node", () => {
  const nodes = markdown(
    [
      "# Title",
      "",
      "- one",
      "- two",
      "  - under two",
      "1. first",
      "2. second",
      "",
      "| a | b |",
      "|---|---|",
      "| 1 | 2 |",
      "",
      "> said",
      "> more",
      "",
      "---",
      "",
      "```rust",
      "fn main() {}",
      "```",
      "",
      "para one",
      "para two",
    ].join("\n"),
  );
  assert.equal(TAGS(nodes), "H3 UL OL DIV BLOCKQUOTE HR PRE P");
  assert.deepEqual(
    nodes[1].findAll((node) => node.tagName === "LI").map((li) => li.textContent),
    ["one", "twounder two", "under two"],
  );
  assert.deepEqual(
    nodes[2].byTag("LI").map((li) => li.textContent),
    ["first", "second"],
    "a numbered list after a bulged one is a list of its own",
  );
  assert.equal(nodes[1].byTag("UL").length, 2, "a list under an item is a list of its own");
  assert.deepEqual(
    nodes[3].byTag("TD").map((td) => td.textContent),
    ["1", "2"],
  );
  assert.equal(nodes[4].byTag("P")[0].byTag("BR").length, 1, "two lines of a quote are one paragraph");
  assert.equal(nodes[6].attributes["data-lang"], "rust");
  assert.equal(nodes[6].textContent, "fn main() {}");
  assert.equal(nodes[7].byTag("BR").length, 1);
  assert.equal(markdown("").length, 0);
  assert.equal(markdown("a\r\nb")[0].byTag("BR").length, 1, "a Windows newline is a line break");
});

test("markdown: a wrapped paragraph flows, and a line that was ended on purpose stays a line", () => {
  const breaks = (source) => markdown(source).reduce((sum, node) => sum + node.byTag("BR").length, 0);
  const wrapped = [
    "A shop sells tea in tins, in bags and by the crate, and every order is packed on the day it came. It has",
    "3,000 customers and 40 kinds of tea, and it ships `12 crates` a day to nine countries (six by train, two",
    "by sea, one by bicycle). Nobody has asked for coffee.",
  ];
  const [paragraph] = markdown(wrapped.join("\n"));
  assert.equal(paragraph.byTag("BR").length, 0);
  assert.match(paragraph.textContent, /It has 3,000 customers/u);
  assert.match(paragraph.textContent, /two by sea/u);
  assert.equal(breaks("Host: one\nPort: two\nUser: three"), 2, "short lines are lines");
  assert.equal(breaks(`Two words\n${wrapped[0]}`), 1, "the next word had room, so the break was meant");
  assert.equal(breaks(`${wrapped[0]}  \n${wrapped[1]}`), 1, "two spaces at the end break the line");
  assert.equal(markdown(`${wrapped[0]}\\\n${wrapped[1]}`)[0].textContent.includes("\\"), false);
  const dots = markdown("It has two parts:\n• **one**\n• two");
  assert.equal(TAGS(dots), "P UL");
  assert.equal(dots[1].byTag("LI").length, 2);
});
