// What is worked out from a session's events, by one reducer (the page's side
// of session/reading.rs): its state, its open questions, its list and what a
// rewind took back. Nothing here is stored or drawn.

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

const fresh = () => ({
  opened: null,
  title: "",
  said: new Map(),
  running: new Map(),
  asks: new Map(),
  assumed: new Map(),
  /** What each option is set to, as far as the log says (`set` events; the tier it opened with), and what each was before it was set last. */
  set: {},
  before: {},
  last: "",
  list: new Map(),
  touched: null,
  fault: null,
  folding: false,
  stopped: false,
  closed: false,
});

const APPLY = {
  opened: (now, event) => {
    now.opened = event;
    if (event.tier) now.set.tier = event.tier;
  },
  window: (now) => {
    now.folding = false;
  },
  folding: (now, { off }) => {
    now.folding = !off;
  },
  said: (now, event) => {
    // A member is named by what it is to bring: its brief opens with that.
    if (!now.title && (event.by?.is === "owner" || now.opened?.parent))
      now.title = sayAll(event.content)
        .replace(/^Outcome: /u, "")
        .split("\n", 1)[0];
    now.fault = null;
    now.stopped = false;
    now.said.set(event.id, event.seq);
  },
  replied: (now, event) => {
    const parts = event.parts ?? [];
    for (const part of parts) {
      if (part.type === "tool_use") now.running.set(part.id, part.name);
    }
    // The first line of its last words.
    const said = parts.findLast((piece) => piece.type === "text" && piece.text.trim());
    if (said) now.last = said.text.trim().split("\n", 1)[0];
  },
  ran: (now, event) => {
    now.running.delete(event.call);
  },
  asked: (now, event) => {
    now.asks.set(event.id, event);
  },
  answered: (now, event) => {
    const ask = now.asks.get(event.ask) ?? now.assumed.get(event.ask)?.ask;
    now.asks.delete(event.ask);
    now.assumed.delete(event.ask);
    if (ask && event.assumed) now.assumed.set(event.ask, { ask, value: event.value });
  },
  set: (now, { values }) => {
    // A harness that refuses a setting goes on with what was set before (session/options.rs).
    const set = Object.entries(values ?? {}).filter(([, value]) => typeof value === "string");
    for (const [key, value] of set) {
      now.before[key] = now.set[key];
      now.set[key] = value;
    }
  },
  told: (now, { key, value }) => {
    const option = key?.startsWith("set.") ? key.slice(4) : null;
    if (option === null || typeof value?.refused !== "string" || now.set[option] !== value.value) return;
    const was = now.before[option];
    if (was === undefined) delete now.set[option];
    else now.set[option] = was;
  },
  listed: (now, { item, change }) => {
    if (change?.do === "add") {
      if (!now.list.has(item)) now.list.set(item, { text: change.text, question: change.question, end: null });
      now.touched = item;
    } else if (now.list.has(item)) now.list.get(item).end = change;
  },
  ended: (now, { said, how }) => {
    now.running.clear();
    const answered = said ?? [];
    for (const id of answered) now.said.delete(id);
    now.fault = how?.failed ?? null;
    now.stopped = how === "stopped";
  },
  closed: (now) => {
    now.closed = true;
  },
};

/** `idle`, `working`, `waiting`, `failed`, `stopped` or `closed`, in the order the daemon decides it. */
function stateOf(now) {
  if (now.closed) return "closed";
  if (now.asks.values().some((ask) => (ask.stops ?? "all") === "all")) return "waiting";
  if (now.folding || now.said.size > 0) return "working";
  if (now.fault) return "failed";
  return now.stopped ? "stopped" : "idle";
}

/**
 * A session's reading. `add(event)` answers false for one read before;
 * `view()` is what the page shows. `dead()` is the set of numbers a rewind took
 * back.
 */
export function createReading() {
  const events = [];
  /** Every ask and answer there ever was, for words about one that is closed. */
  const everAsked = new Map();
  const answers = new Map();
  let now = fresh();
  let dead = new Set();

  const lastSeq = () => events.at(-1)?.seq ?? 0;

  const apply = (event) => {
    if (Object.hasOwn(APPLY, event.event)) APPLY[event.event](now, event);
  };

  function rebuild() {
    const live = liveEvents(events);
    const kept = new Set(live.map((event) => event.seq));
    dead = new Set(events.filter((event) => !kept.has(event.seq)).map((event) => event.seq));
    now = fresh();
    for (const event of live) apply(event);
  }

  return {
    events,
    get seq() {
      return lastSeq();
    },
    add(event) {
      if (event.seq <= lastSeq()) return false;
      events.push(event);
      if (event.event === "asked") everAsked.set(event.id, event);
      else if (event.event === "answered") answers.set(event.ask, event);
      if (event.event === "rewound") rebuild();
      else apply(event);
      return true;
    },
    dead: () => dead,
    ask: (id) => everAsked.get(id),
    answerTo: (id) => answers.get(id),
    view() {
      const items = [...now.list.values()];
      const open = items.filter((item) => !item.end);
      const touched = now.list.get(now.touched);
      return {
        state: stateOf(now),
        opened: now.opened,
        title: now.title,
        asks: [...now.asks.values()],
        assumed: [...now.assumed.values()],
        set: { ...now.set },
        last: now.last,
        running: [...now.running.values(), ...(now.folding ? ["compact"] : [])],
        fault: now.fault,
        open: open.length,
        closed: items.filter((item) => item.end?.do === "close").length,
        item: (touched && !touched.end ? touched : open[0])?.text ?? "",
        atMs: events.at(-1)?.at_ms ?? 0,
      };
    },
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
