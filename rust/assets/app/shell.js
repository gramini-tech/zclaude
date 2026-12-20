// The app around its pages: which page the hash names, the writes every page
// offers, the lines it reports, and the re-render whenever the store changes.

import { enc } from "./api.js";
import { el } from "./dom.js";
import { createStore } from "./state.js";
import { notice } from "./ui.js";
import { createOverviewPage } from "./pages/overview.js";
import { createProfileDetailPage } from "./pages/profile-detail.js";
import { createProfilesPage } from "./pages/profiles.js";
import { createRouterPage } from "./pages/router.js";
import { createSessionsPage } from "./pages/sessions.js";

export const NAV = [
  ["overview", "Overview"],
  ["profiles", "Profiles"],
  ["sessions", "Sessions"],
  ["router", "Router"],
];

/** The page and profile a hash names; anything else is the overview. */
export function parseHash(hash) {
  const [page, ...rest] = String(hash ?? "")
    .replace(/^#\/?/u, "")
    .split("/");
  if (page === "profile" && rest.length > 0) return { page, name: decodeURIComponent(rest.join("/")) };
  return { page: NAV.some(([id]) => id === page) ? page : "overview", name: "" };
}

export function hashFor(page, name = "") {
  return page === "profile" ? `#profile/${encodeURIComponent(name)}` : `#${page}`;
}

/**
 * Every write the pages offer. Each re-reads what it changed once the daemon
 * took it and reports one line; one the daemon refused is reported with its
 * reason and resolves to `undefined`, so a page never has to catch.
 */
function createActions(api, store, confirm, open) {
  /** The reason of the last write the daemon refused, for a page that shows it beside its own form. */
  let refusal = null;

  async function write(run, reads, line, quiet = false) {
    let reply;
    try {
      reply = await run();
      await store.reload(reads);
      if (line) store.report(line(reply));
    } catch (error) {
      reply = undefined;
      refusal = error.hint ? `${error.message} ${error.hint}` : error.message;
      // A page that shows the refusal beside its own form asks not to repeat it at the top.
      if (!quiet) store.report(refusal, "error");
    }
    return reply;
  }

  return {
    confirm,
    changed: store.touch,
    /** Show another page (`profile` names the one); a write that moved a profile follows it. */
    open: (page, name = "") => open(page, name),
    check: async (name) => {
      const reply = await write(() => api.post(`/profiles/${enc(name)}/check`), []);
      return reply?.problems ?? [];
    },
    rename: async (from, to) => {
      const reply = await write(
        () => api.patch(`/profiles/${enc(from)}`, { to }),
        [],
        (renamed) => `Renamed to ${renamed.to}.`,
      );
      if (reply?.renamed) await open("profile", reply.to);
      return reply;
    },
    remove: async (name) => {
      const reply = await write(
        () => api.remove(`/profiles/${enc(name)}`),
        [],
        () => `Removed ${name}.`,
      );
      if (reply) await open("profiles");
      return reply;
    },
    use: (name) =>
      write(
        () => api.post("/use", { name }),
        ["use"],
        () => `New sessions start on ${name}.`,
      ),
    pin: (name, dir) =>
      write(
        () => api.post("/pin", { name, dir }),
        ["use"],
        () => `${dir} is pinned to ${name}.`,
      ),
    unpin: (dir) =>
      write(
        () => api.remove(`/pin?dir=${enc(dir)}`),
        ["use"],
        () => `${dir} is no longer pinned.`,
      ),
    routerOn: (balanced) =>
      write(
        () => api.post("/router/on", { balanced }),
        ["router", "overview", "state"],
        () => `Routing is on, ${balanced ? "balanced" : "sticky"}.`,
      ),
    /** Every changed chain as its own `PUT router/routes`; a chain the daemon refused stays in the draft, with the reason. */
    saveRoutes: async (draft) => {
      refusal = null;
      const left = { ...draft };
      for (const [klass, to] of Object.entries(draft)) {
        const reply = await write(() => api.put("/router/routes", { class: klass, to }), [], undefined, true);
        if (!reply) break;
        delete left[klass];
      }
      if (Object.keys(left).length === 0) {
        await store.reload(["router", "state"]);
        store.report("Routes saved.");
      }
      return { left, error: refusal };
    },
    /** One model's context window by hand (`null` goes back to the published one); the refusal is returned for the row. */
    setContext: async (id, contextWindow) => {
      refusal = null;
      const put = () => api.put("/router/models/context", { id, contextWindow });
      const reply = await write(put, ["models"], undefined, true);
      return { ok: Boolean(reply), error: refusal };
    },
    /** The model list again, straight from the providers. */
    refreshModels: () => store.reload(["models"]),
    routerOff: () =>
      write(
        () => api.post("/router/off"),
        ["router", "overview", "state"],
        () => "Routing is off.",
      ),
    setMode: (mode) =>
      write(
        () => api.put("/mode", { mode }),
        ["mode", "overview"],
        () => `Permission mode set to ${mode}.`,
      ),
    off: () =>
      write(
        () => api.post("/off"),
        ["overview", "router"],
        () => "zclaude is switched off.",
      ),
    on: () =>
      write(
        () => api.post("/on"),
        ["overview", "router"],
        () => "zclaude is switched on.",
      ),
  };
}

/**
 * The app: the store, the pages and the hash. `mount` draws into a document's
 * `main` and `nav`; `start` reads the page the hash names and follows the feed.
 */
export function createApp({ api, confirm, now = () => Date.now(), location = globalThis.location }) {
  const store = createStore(api);
  const route = { page: "", name: "" };
  const actions = createActions(api, store, confirm, navigate);
  const pages = {
    overview: createOverviewPage(),
    profiles: createProfilesPage(actions),
    profile: createProfileDetailPage(actions),
    sessions: createSessionsPage(actions),
    router: createRouterPage(actions),
  };
  let view = null;

  function drawMain(data) {
    const { message } = data;
    const ended = "This page's session has ended: open it again with `zclaude open`.";
    const parts = [
      data.ended ? notice(ended, "error") : null,
      data.failure ? notice(data.failure, "error") : null,
      message ? notice(message.text, message.tone) : null,
      pages[route.page].render(data, { now: now() }),
    ];
    view.main.replaceChildren(...parts.filter(Boolean));
  }

  function drawNav() {
    const links = NAV.map(([id, label]) =>
      el("a", { href: `#${id}`, class: id === route.page ? "active" : "", text: label }),
    );
    view.nav.replaceChildren(...links);
  }

  function render() {
    if (!view || !route.page) return;
    drawMain(store.current);
    drawNav();
  }

  /** Show a page; the hash follows it, so a refresh or the history returns to it. */
  async function navigate(page, name = "") {
    await store.open(page, name);
    route.page = page;
    route.name = name;
    if (location && location.hash !== hashFor(page, name)) location.hash = hashFor(page, name);
    render();
  }

  /** The hash changed elsewhere (a link, the history): show what it names. */
  function followHash(hash) {
    const { page, name } = parseHash(hash);
    if (page === route.page && name === route.name) return Promise.resolve();
    return navigate(page, name);
  }

  return {
    store,
    actions,
    navigate,
    render,
    followHash,
    mount(target) {
      view = target;
      store.subscribe(render);
    },
    /** The page the hash names, read and drawn. */
    start() {
      return followHash(location?.hash);
    },
  };
}
