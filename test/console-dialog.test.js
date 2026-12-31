// The question the console asks over the page.

import assert from "node:assert/strict";
import { test } from "node:test";

import { sure } from "../rust/assets/app/dialog.js";
import { buttonNamed, FakeNode, fakeDocument, read } from "./console-dom.js";

const page = fakeDocument();
const make = page.createElement;
page.body = new FakeNode("body");
page.createElement = (tag) => {
  const node = make(tag);
  if (tag === "dialog") {
    node.showModal = () => {
      node.open = true;
    };
    node.close = () => {
      node.open = false;
      node.dispatch("close");
    };
  }
  return node;
};
Object.defineProperty(globalThis, "document", { value: page, configurable: true });

const open = () => page.body.byTag("dialog").at(-1);

test("a question is open until it is answered; OK alone means yes, and nothing is left of it", async () => {
  for (const [way, expected] of [
    [() => buttonNamed(open(), "OK").click(), true],
    [() => buttonNamed(open(), "Cancel").click(), false],
    // What the browser does on Escape.
    [() => open().close(), false],
  ]) {
    const answer = sure("Restart the daemon?");
    assert.equal(open().open, true);
    assert.match(read(open()), /^Restart the daemon\? OK Cancel$/u);
    way();
    assert.equal(await answer, expected);
    assert.equal(open(), undefined);
  }
});
