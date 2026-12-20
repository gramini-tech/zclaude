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
  router: ["router", "overview", "mode", "state"],
};

export const EVERYTHING = ["overview", "state", "profiles", "profile", "use", "sessions", "router", "mode"];

const CLASSES = ["fable", "opus", "sonnet", "haiku"];
const CLASS_SET = new Set(CLASSES);

/**
 * The store over an `api`. `reload(keys)` re-reads those keys and tells the
 * listeners once they have all answered; reads asked for while a batch is
 * running join the next batch, so a burst of events costs one extra round and
 * never two overlapping reads of a key. With no keys, the open page's are read.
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
  };
  const route = { page: "overview", name: "" };
  const listeners = new Set();
  const pending = new Set();
  const readers = {
    overview: async () => {
      data.overview = await api.get("/overview");
    },
    state: async () => {
      data.ranking = (await api.get("/state")).ranking ?? null;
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
  };
  let status = { ended: false, failure: "", message: null, loading: true };
  let flushing = false;

  function notify() {
    for (const listener of listeners) listener();
  }

  function failed(error) {
    if (error?.status === 401) {
      status = { ...status, ended: true, loading: false };
      pending.clear();
      return;
    }
    const text = error?.hint ? `${error.message} ${error.hint}` : String(error?.message ?? error);
    status = { ...status, failure: text };
  }

  async function flush() {
    if (flushing) return;
    flushing = true;
    try {
      while (pending.size > 0) {
        const batch = [...pending];
        pending.clear();
        status = { ...status, failure: "" };
        const results = await Promise.allSettled(batch.map((key) => readers[key]()));
        for (const result of results) if (result.status === "rejected") failed(result.reason);
        status = { ...status, loading: false };
        notify();
      }
    } finally {
      flushing = false;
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
      return store.reload(store.pageKeys());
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
