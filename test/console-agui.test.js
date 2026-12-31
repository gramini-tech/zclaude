// The page's reader of a session's AG-UI stream, held to what the daemon records as told and to the
// screen that the terminal's reader comes to from it.

import assert from "node:assert/strict";
import test from "node:test";

import { blocksOf, createScreen, isHidden, seqOf, wordsOf } from "../rust/assets/app/agui.js";
import { notes, opening, recorded, screenOf, toldIn } from "./console-told.js";

const LOGS = ["session", "kinds", "start", "talk", "back", "forms"];

test("agui: every recorded stream gives the messages and the state that the terminal has", () => {
  for (const name of LOGS) {
    const { steps, messages, state } = recorded(name);
    const screen = screenOf(steps);
    assert.deepEqual(screen.messages, messages, name);
    assert.deepEqual(screen.state, state, name);
  }
});

test("agui: a stream that is cut at any event and opened again from the one before goes on to the same", () => {
  for (const name of LOGS) {
    const { steps, messages, state } = recorded(name);
    for (let at = 1; at < steps.length; at += 1) {
      const mine = screenOf(steps.slice(0, at));
      // Something more happened while nobody was there.
      const there = screenOf(steps.slice(0, at + 1));
      for (const event of [...opening(there, Math.max(0, mine.seq - 1)), ...toldIn(steps.slice(at + 1))]) {
        mine.take(event);
      }
      assert.deepEqual(mine.messages, messages, `${name}, cut at ${at}`);
      assert.deepEqual(mine.state, state, `${name}, cut at ${at}`);
    }
  }
});

test("agui: words on their way have no number until their reply is whole, and are gone when a cut stream begins anew", () => {
  const screen = createScreen();
  const start = { type: "TEXT_MESSAGE_START", messageId: "r", role: "assistant" };
  screen.take(start);
  const message = screen.take({ type: "TEXT_MESSAGE_CONTENT", messageId: "r", delta: "Half" });
  assert.deepEqual([wordsOf(message), seqOf(message)], ["Half", undefined]);
  screen.take({ type: "TEXT_MESSAGE_CONTENT", messageId: "r", delta: " a word" });
  screen.take({ type: "TEXT_MESSAGE_END", messageId: "r", metadata: { cdeck: { seq: 4 } } });
  assert.deepEqual([wordsOf(message), seqOf(message), screen.seq], ["Half a word", 4, 4]);
  screen.take({ ...start, messageId: "r2" });
  screen.take({ type: "MESSAGES_SNAPSHOT", messages: [], metadata: { cdeck: { after: 4 } } });
  assert.deepEqual(
    screen.messages.map(({ id }) => id),
    ["r"],
  );
  assert.equal(screen.take({ type: "OF_A_NEWER_VERSION" }), null);
});

test("agui: an earlier stretch goes before what is held, once, and an old one can be let go", () => {
  const { steps } = recorded("talk");
  const screen = screenOf([]);
  for (const event of opening(screenOf(steps), 5)) screen.take(event);
  assert.equal(screen.resultOf("c1").id, "s1.6");
  const all = screenOf(steps).messages;
  const fresh = screen.before(all.filter((message) => seqOf(message) <= 6));
  assert.deepEqual(
    fresh.map((message) => seqOf(message)),
    [1, 2, 3, 5],
    "what it holds already stays where it is",
  );
  assert.deepEqual(screen.messages, all);
  screen.forget(7);
  assert.deepEqual(
    screen.messages.map((message) => seqOf(message)),
    [8, 9, 10],
  );
  assert.equal(screen.message("i"), undefined);
  assert.equal(notes(3, 2).at(-1).id, "s1.4");
});

test("agui: what a message shows are its blocks, and its words where these are all", () => {
  const { messages } = recorded("kinds");
  const named = (id) => messages.find((message) => message.id === id);
  assert.deepEqual(blocksOf(named("i")), [{ kind: "text", text: "go on" }]);
  assert.deepEqual(blocksOf(named("s1.7")), []);
  assert.deepEqual([isHidden(named("r")), isHidden(named("i"))], [true, false]);
});
