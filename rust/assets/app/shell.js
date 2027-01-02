// The app around its pages: which page the hash names, the writes every page
// offers, the lines it reports, and the re-render whenever the store changes.

import { enc } from "./api.js";
import { el } from "./dom.js";
import { createStore } from "./state.js";
import { notice } from "./ui.js";
import { createAddPage } from "./pages/add.js";
import { createFleetPage, knocks } from "./pages/fleet.js";
import { createOverviewPage } from "./pages/overview.js";
import { createProfileDetailPage } from "./pages/profile-detail.js";
import { createProfilesPage } from "./pages/profiles.js";
import { createRolesPage } from "./pages/roles.js";
import { createRouterPage } from "./pages/router.js";
import { createSessionPage } from "./pages/session.js";
import { createSessionsPage } from "./pages/sessions.js";
import { createSettingsPage } from "./pages/settings.js";
import { createStatsPage } from "./pages/stats.js";
import { createUpdatesPage } from "./pages/updates.js";
import { clock } from "./format.js";

export const NAV = [
  ["overview", "Overview"],
  ["profiles", "Profiles"],
  ["sessions", "Sessions"],
  ["stats", "Usage"],
  ["router", "Router"],
  ["roles", "Roles"],
  ["fleet", "Fleet"],
  ["settings", "Settings"],
  ["updates", "Updates"],
];

/** Pages whose hash can name something more: one profile, one session, the add stepper (with the profile it is adding once it exists), and the days or the session that usage is shown for. */
const NAMED = new Set(["profile", "session", "add", "stats"]);

/** The pages on top of which a machine that asks to join is shown: each reads the fleet. */
const KNOCKED_AT = new Set(["overview", "sessions", "fleet"]);

/** The page and profile a hash names; anything else is the overview. */
export function parseHash(hash) {
  const [page, ...rest] = String(hash ?? "")
    .replace(/^#\/?/u, "")
    .split("/");
  // A session of another machine is `session/<machine>/<id>`.
  if ((page === "profile" || page === "session") && rest.length > 0) {
    return { page, name: decodeURIComponent(rest.join("/")) };
  }
  if (page === "add" || page === "stats")
    return { page, name: rest.length > 0 ? decodeURIComponent(rest.join("/")) : "" };
  return { page: NAV.some(([id]) => id === page) ? page : "overview", name: "" };
}

export function hashFor(page, name = "") {
  if (!NAMED.has(page)) return `#${page}`;
  return name ? `#${page}/${name.split("/").map(enc).join("/")}` : `#${page}`;
}

/** The mode whose switch asks first: nothing asks and nothing is checked. */
export const BYPASS_QUESTION =
  "Set the permission mode to bypass? Nothing asks and nothing is checked in any session cdeck starts, for any model.";

/** What the lock call answered, as a line. */
export function lockLine(name, locked) {
  if (!locked?.until) return `${name} is locked until you unlock it.`;
  return `${name} is locked until ${clock(locked.until)}.`;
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

  /** A write whose refusal is shown beside its own form: `{ok, error, reply}`. */
  async function form(run, reads, line) {
    refusal = null;
    const reply = await write(run, reads, line, true);
    return { ok: reply !== undefined, error: refusal, reply };
  }

  return {
    api,
    confirm,
    changed: store.touch,
    readDevices: () => store.reload(["devices"]),
    signOut: (name) =>
      write(
        () => api.remove(`/devices/${enc(name)}`),
        ["devices"],
        () => `${name} is signed out.`,
      ),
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
    /** A profile, as the stepper's form collected it. */
    addProfile: (body) =>
      form(
        () => api.post("/profiles", body),
        ["profiles"],
        (made) => `Added ${made.profile.name}.`,
      ),
    startLogin: (name, options) =>
      write(() => api.post(`/profiles/${enc(name)}/login`, { step: "start", ...options }), ["login"]),
    pasteCode: (name, code) => form(() => api.post(`/profiles/${enc(name)}/login`, { step: "code", code }), ["login"]),
    cancelLogin: (name) =>
      write(
        () => api.post(`/profiles/${enc(name)}/login`, { step: "cancel" }),
        ["login"],
        () => "The sign-in was cancelled.",
      ),
    /** A key, checked with its provider by the daemon before it is stored. */
    saveKey: (name, apiKey) =>
      form(
        () => api.post(`/profiles/${enc(name)}/login`, { key: { apiKey, source: "console" }, check: true }),
        ["login", "profiles", "profile"],
        () => `The key was stored for ${name}.`,
      ),
    logout: (name) =>
      write(
        () => api.post(`/profiles/${enc(name)}/login`, { step: "logout" }),
        ["login", "profiles", "profile"],
        () => `${name} is signed out.`,
      ),
    lock: (name, body) =>
      write(
        () => api.post(`/profiles/${enc(name)}/lock`, body),
        store.pageKeys(),
        (locked) => lockLine(name, locked),
      ),
    unlock: (name) =>
      write(
        () => api.remove(`/profiles/${enc(name)}/lock`),
        store.pageKeys(),
        () => `Unlocked ${name}.`,
      ),
    runOn: (name, harness) =>
      write(
        () => api.put(`/profiles/${enc(name)}/harness`, { harness }),
        ["profile", "profiles"],
        () => `Sessions started on ${name} run on ${harness}.`,
      ),
    /** Any of `mode`, `agents`, `chain` and `profiles` of `PUT roles`; the refusal comes back for the page to show beside what was edited. */
    setRoles: (body, line) => form(() => api.put("/roles", body), store.pageKeys(), line),
    setListen: (listen) =>
      write(
        () => api.put("/setup/listen", { listen }),
        ["listen"],
        () => `Listening on ${listen === "all" ? "every interface" : "this machine only"} from the next restart.`,
      ),
    restartDaemon: () =>
      write(
        () => api.post("/setup/restart"),
        [],
        () => "The daemon is restarting. Open this page again with `cdeck open`.",
      ),
    shimsOn: () =>
      write(
        () => api.post("/setup/shims", {}),
        ["shims"],
        () => "The shims are installed. Open a new terminal to pick them up.",
      ),
    shimsOff: () =>
      write(
        () => api.remove("/setup/shims"),
        ["shims"],
        () => "The shims are removed.",
      ),
    editorOn: () =>
      write(
        () => api.post("/setup/editor", {}),
        ["editor"],
        () => "The editor item is installed.",
      ),
    editorOff: () =>
      write(
        () => api.remove("/setup/editor"),
        ["editor"],
        () => "The editor item is removed.",
      ),
    /** Yes or no to a machine that asks to join. */
    answerKnock: (knock, accept) =>
      write(
        () => api.post(`/fleet/knocks/${enc(knock.id)}`, { accept }),
        store.pageKeys(),
        () => (accept ? `${knock.label} is let in.` : `${knock.label} was refused.`),
      ),
    joinFleet: (body) => form(() => api.post("/fleet/join", body), ["fleet"]),
    /** Whether the digits here are the ones that the other machine shows. */
    confirmFleet: (yes) => write(() => api.post("/fleet/confirm", { yes }), store.pageKeys()),
    leaveFleet: () =>
      write(
        () => api.post("/fleet/leave", {}),
        store.pageKeys(),
        (done) =>
          done.told
            ? `This machine left ${done.left}.`
            : `This machine left ${done.left}. No other machine was reached, so take it out on one of them.`,
      ),
    removeMachine: (machine) =>
      write(
        () => api.post("/fleet/remove", { name: machine.id }),
        store.pageKeys(),
        (done) => `Removed ${done.removed}. The fleet renews its logins now, which ends the ones it has.`,
      ),
    noteMachine: (body) =>
      write(
        () => api.post("/fleet/note", body),
        ["machines"],
        (done) => `Every session is told so before it uses ${done.machine}.`,
      ),
    /** A key for commands, or an MCP server, on every machine; without `value` or `url` it goes. */
    keepKey: (body) => form(() => api.post("/fleet/key", body), ["fleet"]),
    keepServer: (body) => form(() => api.post("/fleet/server", body), ["fleet"]),
    /** One step of the sign-in to an MCP server. */
    serverLogin: (body) => form(() => api.post("/mcp/login", body), ["fleet"]),
    /** One step of the fleet's sign-in at Google, `at` the "drive" or the browser deck ("cloud"), and of picking a fleet up from there. */
    keepAt: (at, body) => form(() => api.post(`/fleet/${at}`, body), ["fleet"]),
    pick: (body) => form(() => api.post("/fleet/pick", body), store.pageKeys()),
    keepNoMore: (at, erase) =>
      write(
        () => api.post(`/fleet/${at}`, { step: "out", erase }),
        ["fleet"],
        () => (erase ? "Signed out; what the fleet had there is erased." : "Signed out."),
      ),
    /** The key for codes: made without a body, kept once `{key, code}` shows that the authenticator has it. */
    fleetCode: (body = {}) => form(() => api.post("/fleet/code", body), ["fleet"]),
    openBrowsers: () =>
      write(
        () => api.post("/browsers/open", {}),
        ["fleet"],
        () => "New browsers can be let in again.",
      ),
    removeBrowser: (browser) =>
      write(
        () => api.post("/browsers/remove", { browser: browser.id }),
        ["fleet"],
        (done) => `${done.removed} is out.`,
      ),
    checkUpdates: async () => {
      await store.reload(["selfCheck"]);
      store.report("Asked the release feed.");
    },
    updateNow: () =>
      write(
        () => api.post("/self/update", {}),
        ["self"],
        (done) =>
          done.outcome !== "updated"
            ? `Already on the latest release (${done.to}).`
            : done.restart === "scheduled"
              ? `Updated ${done.from} to ${done.to}. The daemon is restarting: open this page again with \`cdeck open\`.`
              : `Updated ${done.from} to ${done.to}. The daemon was started by hand and still runs ${done.from}: stop it and run \`cdeck router serve\` again.`,
      ),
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
      for (const [tier, to] of Object.entries(draft)) {
        const reply = await write(() => api.put("/router/routes", { tier, to }), [], undefined, true);
        if (!reply) break;
        delete left[tier];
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
    refreshStats: () => store.reload(["stats"]),
    /** The model list again, straight from the providers. */
    refreshModels: () => store.reload(["models"]),
    routerOff: () =>
      write(
        () => api.post("/router/off"),
        ["router", "overview", "state"],
        () => "Routing is off.",
      ),
    setMode: async (mode) => {
      if (mode === "bypass" && !(await confirm(BYPASS_QUESTION))) return;
      await write(
        () => api.put("/mode", { mode }),
        ["mode", "overview"],
        () => `Permission mode set to ${mode}.`,
      );
    },
    off: () =>
      write(
        () => api.post("/off"),
        ["overview", "router"],
        () => "cdeck is switched off.",
      ),
    on: () =>
      write(
        () => api.post("/on"),
        ["overview", "router"],
        () => "cdeck is switched on.",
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
    overview: createOverviewPage(actions),
    profiles: createProfilesPage(actions),
    profile: createProfileDetailPage(actions),
    sessions: createSessionsPage(actions),
    session: createSessionPage(actions),
    stats: createStatsPage(actions),
    router: createRouterPage(actions),
    roles: createRolesPage(actions),
    add: createAddPage(actions),
    fleet: createFleetPage(actions),
    settings: createSettingsPage(actions),
    updates: createUpdatesPage(actions),
  };
  let view = null;

  /**
   * A page that is `kept` hands back the same node each time and updates it
   * itself, so only the lines above it are redrawn: a log keeps its scroll and
   * a box keeps what is typed in it.
   */
  const above = el("div", {});
  let kept = null;

  function drawMain(data) {
    const { message } = data;
    const ended =
      "This page's session has ended: open it again with `cdeck open`, or load it again and type a code from `cdeck setup phone`.";
    const lines = [
      data.ended ? notice(ended, "error") : null,
      data.failure ? notice(data.failure, "error") : null,
      message ? notice(message.text, message.tone) : null,
      KNOCKED_AT.has(route.page) ? knocks(data.fleet, actions) : null,
    ].filter(Boolean);
    const page = pages[route.page];
    const node = page.render(data, { now: now() });
    if (!page.kept) {
      kept = null;
      view.main.replaceChildren(...lines, node);
      return;
    }
    above.replaceChildren(...lines);
    if (kept !== node) view.main.replaceChildren(above, node);
    kept = node;
  }

  let drawn = "";

  function drawNav() {
    // A session belongs to Sessions.
    const current = route.page === "session" ? "sessions" : route.page;
    if (current === drawn) return;
    drawn = current;
    const links = NAV.map(([id, label]) =>
      el("a", { href: `#${id}`, class: id === current ? "active" : "", text: label }),
    );
    // On a narrow screen the links give way to one dropdown (app.css).
    const picker = el(
      "select",
      { class: "nav-select", "aria-label": "Page" },
      ...NAV.map(([id, label]) => el("option", { value: id, text: label })),
    );
    picker.value = current;
    picker.addEventListener("change", () => navigate(picker.value));
    view.nav.replaceChildren(...links, picker);
  }

  /** How often another page was asked for, and which of these is shown. */
  let asked = 0;
  let shown = 0;

  function render() {
    // While another page is read, what is held is no longer the one that is open.
    if (asked !== shown || !view || !route.page) return;
    drawMain(store.current);
    drawNav();
  }

  /** Show a page; the hash follows it, so a refresh or the history returns to it. */
  async function navigate(page, name = "") {
    if (route.page && (route.page !== page || route.name !== name)) pages[route.page].leave?.();
    asked += 1;
    const mine = asked;
    await store.open(page, name);
    // Another one was asked for meanwhile: that one is shown.
    if (mine !== asked) return;
    shown = mine;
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
    /** What was marked in the editor that holds the page, for the message box of the open page. */
    put(marked) {
      pages[route.page]?.put?.(marked);
    },
  };
}
