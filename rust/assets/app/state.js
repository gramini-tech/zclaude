// What the page knows and how it is kept current: one read per endpoint, and
// a re-read of what the open page shows whenever the daemon announces a
// change. No kind of event is special: the feed says "something changed", and
// the page reads its own data again.

import { enc } from "./api.js";

/**
 * What each page reads. An event of any kind re-reads the open page's keys,
 * so a change the page cannot show costs nothing and one it can is never missed.
 */
const PAGE_READS = {
  overview: ["overview", "state"],
  profiles: ["profiles"],
  profile: ["profile", "profiles"],
  sessions: ["use", "sessions", "profiles"],
  router: ["router", "overview", "mode", "state", "log"],
};

/** Reads too slow to hold a page's first drawing (the model list asks the providers): drawn when they answer. */
const SLOW_READS = { router: ["models"] };

export const EVERYTHING = [
  "overview",
  "state",
  "profiles",
  "profile",
  "use",
  "sessions",
  "router",
  "mode",
  "log",
  "models",
];

const LOG_ROWS = 100;
const CLASSES = ["fable", "opus", "sonnet", "haiku"];
const CLASS_SET = new Set(CLASSES);

/**
 * The store over an `api`. `reload(keys)` re-reads those keys and tells the
 * listeners once they have all answered; reads asked for while a batch is
 * running join the next batch, so a burst of events costs one extra round and
 * never two overlapping reads of a key; the promise answers once every read
 * asked for has answered. With no keys, the open page's are read.
 */
export function createStore(api) {
  const data = {
    overview: null,
    ranking: null,
    profiles: [],
    profile: null,
    use: null,
    sessions: null,
    router: null,
    mode: null,
    /** The whole `api/state`: classes, targets, routes and the summary. */
    table: null,
    /** The newest requests, newest first. */
    log: null,
    /** The model list per provider, or `{ unavailable }` when it could not be read. */
    models: null,
  };
  const route = { page: "overview", name: "" };
  const listeners = new Set();
  const pending = new Set();
  const readers = {
    overview: async () => {
      data.overview = await api.get("/overview");
    },
    state: async () => {
      data.table = await api.get("/state");
      data.ranking = data.table.ranking ?? null;
    },
    profiles: async () => {
      data.profiles = (await api.get("/profiles")) ?? [];
    },
    profile: async () => {
      if (!route.name) return;
      try {
        data.profile = await api.get(`/profiles/${enc(route.name)}`);
      } catch (error) {
        // A rename or a removal announced just before this read: the page that named it is being left.
        if (error.status !== 404) throw error;
      }
    },
    use: async () => {
      data.use = await api.get("/use");
    },
    sessions: async () => {
      data.sessions = await api.get("/sessions");
    },
    router: async () => {
      data.router = await api.get("/router");
    },
    mode: async () => {
      data.mode = await api.get("/mode");
    },
    log: async () => {
      data.log = await api.get(`/log?n=${LOG_ROWS}`);
    },
    models: async () => {
      try {
        data.models = await api.get("/router/models");
      } catch (error) {
        // No network or a provider down is a fact about the list, shown where the list would be.
        if (error.status === 401) throw error;
        data.models = { unavailable: error.message };
      }
    },
  };
  let status = { ended: false, failure: "", message: null, loading: true };

  function notify() {
    for (const listener of listeners) listener();
  }

  /** Why each key whose last read was refused; the entry goes when that key's next read succeeds. */
  const failures = new Map();

  function failed(key, error) {
    if (error?.status === 401) {
      status = { ...status, ended: true, loading: false, failure: "" };
      failures.clear();
      pending.clear();
      return;
    }
    failures.set(key, error?.hint ? `${error.message} ${error.hint}` : String(error?.message ?? error));
  }

  /** The round in flight; a read asked for meanwhile joins it and its promise answers when everything has. */
  let running = null;

  async function flush() {
    if (running) {
      // A round is in flight: what was just asked for joins its next batch.
      await running;
      if (pending.size === 0) return;
    }
    running = drain().finally(() => {
      running = null;
    });
    await running;
  }

  async function drain() {
    while (pending.size > 0) {
      const batch = [...pending];
      pending.clear();
      const results = await Promise.allSettled(batch.map((key) => readers[key]()));
      for (const [at, result] of results.entries()) {
        if (result.status === "rejected") failed(batch[at], result.reason);
        else failures.delete(batch[at]);
      }
      status = { ...status, loading: false, failure: [...failures.values()].join(" ") };
      notify();
    }
  }

  const store = {
    /** The page's data, with the daemon's own status beside it. */
    get current() {
      return { ...data, ...status, page: route.page };
    },

    /** The keys the open page reads. */
    pageKeys: () => PAGE_READS[route.page] ?? EVERYTHING,

    /** Show another page (`profile` names the profile) and read what it shows. */
    open(page, name = "") {
      route.page = page;
      route.name = page === "profile" ? name : "";
      if (page !== "profile") data.profile = null;
      const shown = store.reload(store.pageKeys());
      // The slow reads start once the page is drawn, and draw again when they answer.
      const slow = async () => {
        // Once the page's own round is done: a slow read must not hold its first drawing.
        await shown;
        await store.reload(SLOW_READS[page] ?? []);
      };
      slow();
      return shown;
    },

    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },

    /** Re-render from what is held (a draft changed, a list item was chosen). */
    touch: notify,

    /** A line about the last write (or why it was refused), shown until the next read. */
    report(text, tone = "ok") {
      status = { ...status, message: { text, tone } };
      notify();
    },

    /** Re-read `keys` (the open page's by default); resolves once every read has answered. An ended session reads nothing. */
    reload(keys = store.pageKeys()) {
      if (status.ended) return Promise.resolve();
      for (const key of keys) if (Object.hasOwn(readers, key)) pending.add(key);
      return flush();
    },

    /** One announced change from `api/events`, of any kind: re-read the open page. */
    handle: () => store.reload(),
  };
  return store;
}

/** The classes in the order the page shows them, then any other the daemon names. */
export function classesOf(ranking) {
  const named = Object.keys(ranking?.classes ?? {});
  return [...CLASSES, ...named.filter((klass) => !CLASS_SET.has(klass))];
}
