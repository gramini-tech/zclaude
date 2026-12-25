// What the page knows and how it is kept current: one read per endpoint, and
// a re-read of what the open page shows whenever the daemon announces a
// change. No kind of event is special: the feed says "something changed", and
// the page reads its own data again.

import { enc, sessionNamed } from "./api.js";

/**
 * What each page reads. An event of any kind re-reads the open page's keys,
 * so a change the page cannot show costs nothing and one it can is never missed.
 */
const PAGE_READS = {
  overview: ["overview", "state"],
  profiles: ["profiles"],
  profile: ["profile", "profiles", "login"],
  add: ["profiles", "login", "providers"],
  sessions: ["use", "sessions", "profiles", "machines"],
  // A session page reads its own log; this is what says whether its worker and its members are there.
  session: ["machines"],
  stats: ["stats"],
  router: ["router", "overview", "mode", "state", "log"],
  roles: ["roles"],
  sync: ["sync"],
  settings: ["overview", "mode", "devices", "setup", "shims", "listen"],
  updates: ["self"],
};

/** Reads too slow to hold a page's first drawing (the model list asks the providers, the editor check runs the editor's own command): drawn when they answer. */
const SLOW_READS = { sessions: ["overview"], router: ["models"], settings: ["editor"], updates: ["doctor"] };

/** The pages that show traffic as it happens; the others ignore the once-a-second announcement of a routed request. */
const LIVE_PAGES = new Set(["overview", "router", "sessions"]);

/** Read when opened and when asked to, whatever the feed says: each read goes over days of requests. */
const STILL_PAGES = new Set(["stats"]);

/** Whether an announcement changes nothing that `page` shows. */
const isUnmoved = (page, event) => STILL_PAGES.has(page) || (event?.kind === "request" && !LIVE_PAGES.has(page));

/** Whether what the hash of the usage page names is a number of days, and no session. */
export const isDays = (name) => /^\d{1,3}$/u.test(name);

/** What that hash names as the daemon's query; the usual days where it names nothing. */
export function statsPath(name) {
  if (!name) return "/stats";
  if (isDays(name)) return `/stats?days=${enc(name)}`;
  // What a team used is counted on the machine that it works on.
  const { at, id } = sessionNamed(name);
  return `${at ? `/at/${enc(at)}` : ""}/stats?session=${enc(id)}`;
}

export const EVERYTHING = [
  "overview",
  "state",
  "profiles",
  "providers",
  "profile",
  "use",
  "sessions",
  "machines",
  "stats",
  "router",
  "mode",
  "log",
  "models",
  "login",
  "roles",
  "setup",
  "shims",
  "editor",
  "listen",
  "devices",
  "sync",
  "self",
  "doctor",
];

const LOG_ROWS = 100;
const TIERS = ["T1", "T2", "T3", "T4", "T5"];
const TIER_SET = new Set(TIERS);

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
    /** `GET providers`: the drivers as `account add` lists them, enabled or not. */
    providers: [],
    profile: null,
    use: null,
    sessions: null,
    /** `GET machines`: this machine and the others, each with its room and its teams. */
    machines: null,
    /** When `machines` was last read: what is shown of the teams is at least that old. */
    machinesAt: 0,
    /** `GET stats` for what the hash names: blocks. */
    stats: null,
    router: null,
    mode: null,
    /** The whole `api/state`: tiers, targets, routes and the summary. */
    table: null,
    /** The newest requests, newest first. */
    log: null,
    /** The model list per provider, or `{ unavailable }` when it could not be read. */
    models: null,
    /** The open profile's login: signed in or not, the account it is bound to, and the sign-in in flight, if any. */
    login: null,
    /** `GET roles`: the routing mode, every profile's roles, the subagent map and the master order. */
    roles: null,
    /** `GET setup`: the services and the renewal schedule. */
    setup: null,
    shims: null,
    editor: null,
    listen: null,
    /** `GET devices`: which are signed in to stay, which of them is this one, and the key that notices come from. */
    devices: null,
    /** `GET sync`, with the join requests under `requests` when sync is on (`requestsError` when they could not be read). */
    sync: null,
    /** `GET self`: the version, the latest release and how this daemon was installed. */
    self: null,
    doctor: null,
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
    providers: async () => {
      data.providers = (await api.get("/providers"))?.providers ?? [];
    },
    profile: async () => {
      if (!route.name) return;
      try {
        data.profile = await api.get(`/profiles/${enc(route.name)}`);
      } catch (error) {
        // A rename or a removal announced just before this read (the daemon answers 400 or 404 to a name it no longer has): the page that named it is being left.
        if (error.status !== 404 && error.status !== 400) throw error;
      }
    },
    use: async () => {
      data.use = await api.get("/use");
    },
    sessions: async () => {
      data.sessions = await api.get("/sessions");
    },
    machines: async () => {
      data.machines = await api.get("/machines");
      data.machinesAt = Date.now();
    },
    stats: async () => {
      data.stats = await api.get(statsPath(route.name));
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
    login: async () => {
      if (!route.name) return;
      try {
        data.login = await api.get(`/profiles/${enc(route.name)}/login`);
      } catch (error) {
        // The profile is not there (yet, or any more): the page that named it says so.
        if (error.status !== 400 && error.status !== 404) throw error;
        data.login = null;
      }
    },
    roles: async () => {
      data.roles = await api.get("/roles");
    },
    setup: async () => {
      data.setup = await api.get("/setup");
    },
    shims: async () => {
      data.shims = await api.get("/setup/shims");
    },
    editor: async () => {
      data.editor = await api.get("/setup/editor");
    },
    listen: async () => {
      data.listen = await api.get("/setup/listen");
    },
    devices: async () => {
      data.devices = await api.get("/devices");
    },
    sync: async () => {
      const record = await api.get("/sync");
      data.sync = { ...record, requests: [], requestsError: "" };
      if (!record?.enabled) return;
      try {
        data.sync.requests = (await api.get("/sync/requests")) ?? [];
      } catch (error) {
        if (error.status === 401) throw error;
        data.sync.requestsError = error.message;
      }
    },
    self: async () => {
      data.self = await api.get("/self");
    },
    /** `GET self?check=1`: asks the release feed now instead of using the daemon's last answer. */
    selfCheck: async () => {
      data.self = await api.get("/self?check=1");
    },
    doctor: async () => {
      data.doctor = await api.get("/self/doctor");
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
  let status = { ended: false, failure: "", message: null, loading: true, lost: null };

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
      return { ...data, ...status, page: route.page, name: route.name };
    },

    /** The keys the open page reads. */
    pageKeys: () => PAGE_READS[route.page] ?? EVERYTHING,

    /** Show another page (`profile` names the profile) and read what it shows. */
    open(page, name = "") {
      route.page = page;
      route.name = ["profile", "add", "session", "stats"].includes(page) ? name : "";
      if (page !== "profile") data.profile = null;
      data.login = null;
      data.stats = null;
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

    /** The change feed dropped and comes back in `wait` ms, or is back (0): until then nothing shown is current. */
    lost(wait) {
      status = { ...status, lost: wait ? { until: Date.now() + wait } : null };
      notify();
    },

    /** Re-read `keys` (the open page's by default); resolves once every read has answered. An ended session reads nothing. */
    reload(keys = store.pageKeys()) {
      if (status.ended) return Promise.resolve();
      for (const key of keys) if (Object.hasOwn(readers, key)) pending.add(key);
      return flush();
    },

    /** One announced change from `api/events`, of any kind: re-read the open page. */
    handle: (event) => (isUnmoved(route.page, event) ? Promise.resolve() : store.reload()),
  };
  return store;
}

/**
 * Every session of every machine. One of another machine says where it is
 * (`at`: the machine's id, label, whether it is reached and when it was last).
 */
export const rowsOf = (machines) => (machines?.machines ?? []).flatMap((one) => one.is?.teams ?? []);

/** The tiers in the order the page shows them, then any other the daemon names. */
export function tiersOf(ranking) {
  const named = Object.keys(ranking?.tiers ?? {});
  return [...TIERS, ...named.filter((tier) => !TIER_SET.has(tier))];
}
