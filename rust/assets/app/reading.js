// What a page works out from the events of a session that it holds: which of them a rewind took
// back, what runs, and what going back would undo. Nothing here is stored or drawn.

/**
 * The events that still count: a rewind takes back those from where it goes to,
 * and rewinding to before that rewind brings them in again.
 */
export function liveEvents(events) {
  const stretches = [];
  let rest = events;
  for (;;) {
    const at = rest.findLastIndex((event) => event.event === "rewound");
    if (at === -1) break;
    const { to } = rest[at];
    stretches.push(rest.slice(at));
    rest = rest.slice(0, at).filter((event) => event.seq < to);
  }
  stretches.push(rest);
  return stretches.toReversed().flat();
}

const sayAll = (blocks) =>
  (blocks ?? [])
    .map((block) => block.text ?? block.say ?? "")
    .join("\n")
    .trim();

/**
 * The events of a session that this page holds: its last stretch, and as many before it as were
 * asked for. `add(event)` answers false for one held before; `dead()` is the set of numbers that a
 * rewind took back. What the session is doing is the daemon's to say (`now` of `GET sessions/{id}`).
 */
export function createReading() {
  let events = [];
  /** Every answer that was read, for words about a question that is closed. */
  const answers = new Map();
  let dead = new Set();

  const isRewind = (event) => event.event === "rewound";

  function count() {
    const kept = new Set(liveEvents(events).map((event) => event.seq));
    dead = new Set(events.filter((event) => !kept.has(event.seq)).map((event) => event.seq));
  }

  return {
    get events() {
      return events;
    },
    /** The number of the last event held. */
    get seq() {
      return events.at(-1)?.seq ?? 0;
    },
    add(event) {
      if (event.seq <= (events.at(-1)?.seq ?? 0)) return false;
      events.push(event);
      if (event.event === "answered") answers.set(event.ask, event);
      if (isRewind(event)) count();
      return true;
    },
    /** The stretch right before what is held. */
    before(stretch) {
      events = [...stretch, ...events];
      for (const event of stretch)
        if (event.event === "answered" && !answers.has(event.ask)) answers.set(event.ask, event);
      if (events.some(isRewind)) count();
    },
    /** Let go of the events up to number `seq`. */
    forget(seq) {
      events = events.filter((event) => event.seq > seq);
    },
    dead: () => dead,
    answerTo: (id) => answers.get(id),
    /** The names of the calls that run now. */
    running() {
      const live = liveEvents(events);
      const turn = live.slice(live.findLastIndex((event) => event.event === "ended") + 1);
      const calls = new Map();
      let isFolding = false;
      for (const event of turn) {
        if (event.event === "replied") {
          const asked = (event.parts ?? []).filter((part) => part.type === "tool_use");
          for (const part of asked) calls.set(part.id, part.name);
        } else if (event.event === "ran") calls.delete(event.call);
        else if (event.event === "folding") isFolding = !event.off;
        else if (event.event === "window") isFolding = false;
      }
      return [...calls.values(), ...(isFolding ? ["compact"] : [])];
    },
    /** Whether the last turn was stopped by a person. */
    isStopped: () => liveEvents(events).findLast((event) => event.event === "ended")?.how === "stopped",
  };
}

/**
 * What going back to just before event `to` would undo, from the log: each file
 * a change or a command touched from there on, with its counted lines.
 */
export function rewindCost(events, to) {
  const files = new Map();
  const add = (path, added = 0, removed = 0) => {
    const held = files.get(path) ?? { added: 0, removed: 0 };
    files.set(path, { added: held.added + added, removed: held.removed + removed });
  };
  for (const event of liveEvents(events)) {
    if (event.seq < to || event.event !== "ran") continue;
    const diffs = (event.shown ?? []).filter((block) => block.kind === "diff");
    for (const diff of diffs) add(diff.file?.path, diff.added, diff.removed);
    const changed = event.touched ?? [];
    for (const touched of changed) if (!files.has(touched.path)) add(touched.path);
  }
  return [...files];
}

/** Your own prompts that still count: where a rewind can go to. */
export function prompts(events) {
  return liveEvents(events)
    .filter((event) => event.event === "said" && event.by?.is === "owner")
    .map((event) => ({ seq: event.seq, words: sayAll(event.content).split("\n", 1)[0] }));
}
