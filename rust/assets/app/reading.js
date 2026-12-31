// What a page works out from the messages of a session that it holds: what a rewind took back, and what
// going back would undo. Nothing here is stored or drawn.

import { activityOf, blocksOf, isOwner, marks, seqOf, wordsOf } from "./agui.js";

/** Whether a rewind took back what event `seq` brought; the state has the stretches. */
export function isUndone({ state }, seq) {
  return (state.undone ?? []).some(([from, to]) => from <= seq && seq <= to);
}

const live = (screen) => screen.messages.filter((message) => !isUndone(screen, seqOf(message)));

/** Whether the last turn was stopped by a person. */
export function isStopped(screen) {
  const last = live(screen).findLast(
    (message) => ["user", "assistant"].includes(message.role) || activityOf(message) === "ended",
  );
  return last?.content?.how === "stopped";
}

/**
 * What going back to just before event `to` would undo: each file that a change, a command or a
 * rewind touched from there on, with its counted lines.
 */
export function rewindCost(screen, to) {
  const files = new Map();
  for (const message of live(screen).filter((one) => seqOf(one) >= to)) {
    const touched = message.content?.touched ?? marks(message).touched ?? [];
    for (const { path } of touched) if (!files.has(path)) files.set(path, { added: 0, removed: 0 });
    for (const block of blocksOf(message)) {
      const file = block.kind === "diff" && files.get(block.file?.path);
      if (!file) continue;
      file.added += block.added;
      file.removed += block.removed;
    }
  }
  return [...files];
}

/** Your own words that still count, the first line of each: where a rewind can go to. */
export function prompts(screen) {
  return live(screen)
    .filter((message) => isOwner(message) && seqOf(message) !== undefined)
    .map((message) => ({ seq: seqOf(message), words: wordsOf(message).split("\n", 1)[0] }));
}
