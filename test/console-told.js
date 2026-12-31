// Sessions as the daemon tells them in AG-UI, recorded by its own teller (rust/src/agui/tests, written
// by `recorded.rs`), and a stream of one for a page that comes at any moment.

import { readFileSync } from "node:fs";

import { createScreen } from "../rust/assets/app/agui.js";

const FOLDER = new URL("../rust/src/agui/tests/", import.meta.url);

/** `{steps, messages, state}`: what was told of each event as `{seq, told}`, and the screen that all of it gives. */
export function recorded(name) {
  const lines = readFileSync(new URL(`${name}.told.jsonl`, FOLDER), "utf8").trim().split("\n");
  const all = lines.map((line) => JSON.parse(line));
  return { steps: all.slice(0, -1), ...all.at(-1) };
}

/** What `steps` told, one after the other. */
export const toldIn = (steps) => steps.flatMap(({ told }) => told);

/** A screen that was told `steps`. */
export function screenOf(steps) {
  const screen = createScreen();
  for (const event of toldIn(steps)) screen.take(event);
  return screen;
}

const seqIn = (message) =>
  message.metadata?.cdeck.seq ?? message.toolCalls?.[0]?.metadata?.cdeck.seq ?? Number.POSITIVE_INFINITY;
/** The last event that changed a message: a question is not done with until it is answered. */
const changedAt = (message) =>
  message.activityType === "cdeck.asked"
    ? (message.content.answer?.seq ?? Number.POSITIVE_INFINITY)
    : seqIn(message);

/** What a viewer is told that comes when `screen` was told and wants what came after event `after`. */
export function opening(screen, after = 0) {
  const messages = structuredClone(screen.messages.filter((message) => changedAt(message) > after));
  return [
    { type: "RUN_STARTED", threadId: "s1", runId: "again" },
    { type: "MESSAGES_SNAPSHOT", messages, metadata: { cdeck: { after } } },
    { type: "STATE_SNAPSHOT", snapshot: screen.state },
  ];
}

/** `count` notes in the way of the recorded one, from event `from` on, as messages. */
export function notes(from, count) {
  const one = recorded("kinds").messages.find((message) => message.activityType === "cdeck.noted");
  return Array.from({ length: count }, (_, n) => {
    const seq = from + n;
    return {
      ...one,
      id: `s1.${seq}`,
      content: { ...one.content, say: `noted: ${seq}` },
      metadata: { cdeck: { seq, at_ms: seq } },
    };
  });
}

export { seqIn };
