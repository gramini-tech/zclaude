// The console against a fake daemon: every call recorded, each answered from a
// table, so a test drives the real app (shell, store, pages) and reads what it
// drew and what it sent.

import { createApi } from "../rust/assets/app/api.js";
import { createApp } from "../rust/assets/app/shell.js";
import { fakeDocument } from "./console-dom.js";

/** The `document` the views build with; a test file calls this once, before it renders anything. */
export function installFakeDocument() {
  Object.defineProperty(globalThis, "document", { value: fakeDocument(), configurable: true });
}

export const NOW = new Date(2026, 11, 20, 10, 0).getTime();
export const alphabetical = (a, b) => a.localeCompare(b);
export const settled = () =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

export const RANKING = { at: NOW, nextEvent: null, classes: { opus: [] }, accounts: [], sittingOut: [] };
export const WORK = { name: "work", provider: "anthropic", account: "me@example.com", signedIn: true, dir: "/p/work" };

/** The daemon as the page's fetch sees it: every call recorded, each answered from a table. */
export function daemon() {
  const world = {
    calls: [],
    refuse: {},
    ended: false,
    answers: {
      overview: {
        version: "0.1.0",
        off: false,
        permissionMode: "claude",
        accounts: [],
        profiles: [],
        router: { enabled: false, mode: "sticky" },
      },
      state: {
        classes: ["opus"],
        targets: { session: { kind: "session" }, alternates: { kind: "alternates" } },
        routes: { opus: { to: ["session"] } },
        ranking: RANKING,
        summary: { requests: 2, tokens: 12 },
      },
      "log?n=100": { entries: [] },
      "router/models": {
        zai: {
          provider: "zai",
          models: [
            { id: "glm-5", fast: false, contextWindow: 200_000, contextFrom: "published" },
            { id: "glm-5-air", fast: true, contextWindow: 128_000, contextFrom: "override" },
          ],
          source: "cached",
          detail: "an hour old",
        },
      },
      profiles: [WORK],
      "profiles/work": { ...WORK, binding: { state: "unbound" } },
      // `GET providers`: the drivers as `account add` lists them (the same shape the CLI's wizard reads).
      providers: {
        providers: [
          {
            id: "anthropic",
            label: "Anthropic",
            what: "An Anthropic account",
            description: "Claude subscription or Console billing, signed in through Claude Code",
            enabled: true,
            launchesClaudeCode: true,
            syncs: false,
            signIn: [
              { kind: "claudeCodeBrowser", label: "Sign in with your browser, through Claude Code", environment: null },
            ],
          },
          {
            id: "zai",
            label: "Z.ai",
            what: "A Z.ai GLM Coding Plan",
            description: "GLM models through api.z.ai, signed in through your browser",
            enabled: true,
            launchesClaudeCode: true,
            syncs: true,
            signIn: [
              { kind: "browserPkce", label: "Sign in with your browser", environment: null },
              { kind: "pasteKey", label: "Paste an API key", environment: null },
            ],
          },
          {
            id: "local",
            label: "Local model server",
            what: "A model server of your own (vLLM)",
            description:
              "on your LAN or VPN; takes sonnet- and haiku-class work through the router, never the main agent",
            enabled: true,
            launchesClaudeCode: false,
            syncs: false,
            signIn: [],
          },
          {
            id: "google",
            label: "Google Gemini",
            what: "A Google Gemini key",
            description: "Gemini through the Gemini API, under a daily budget; not yet available",
            enabled: false,
            launchesClaudeCode: false,
            syncs: false,
            signIn: [],
          },
          {
            id: "openai",
            label: "OpenAI",
            what: "An OpenAI key",
            description: "not yet available",
            enabled: false,
            launchesClaudeCode: false,
            syncs: false,
            signIn: [],
          },
          {
            id: "xai",
            label: "xAI",
            what: "An xAI key",
            description: "not yet available",
            enabled: false,
            launchesClaudeCode: false,
            syncs: false,
            signIn: [],
          },
        ],
      },
      use: { active: "claude", since: null, pins: {} },
      sessions: { sessions: [], byProfile: {} },
      router: {
        enabled: false,
        anthropic: "sticky",
        risk: { sticky: ["a risk"], balanced: ["another"] },
        running: null,
        routes: {},
        alternates: [],
      },
      mode: { mode: "claude", text: "", modes: ["claude", "auto"], next: "auto" },
    },
  };
  world.fetchFn = async (url, init = {}) => {
    const path = url.split("/__zclaude/api/", 2)[1];
    const body = init.body ? JSON.parse(init.body) : undefined;
    world.calls.push({ method: init.method, path, headers: init.headers, body });
    if (world.ended) return { ok: false, status: 401, text: async () => '{"error":"open this page"}' };
    const named = `${init.method} ${path}`;
    if (Object.hasOwn(world.refuse, named)) {
      const [status, reply] = world.refuse[named];
      return { ok: false, status, text: async () => JSON.stringify(reply) };
    }
    const reply = world.answers[named] ?? world.answers[path] ?? { ok: true, echo: body };
    return { ok: true, status: 200, text: async () => JSON.stringify(reply) };
  };
  world.reads = () => world.calls.filter((call) => call.method === "GET").map((call) => `/${call.path}`);
  world.writes = () => world.calls.filter((call) => call.method !== "GET");
  return world;
}

/** An app over a fake daemon, drawn into a fake page, its hash kept on a fake location. */
export function boot(world, { confirm = () => true, hash = "" } = {}) {
  const location = { hash };
  const questions = [];
  const app = createApp({
    api: createApi({ fetchFn: world.fetchFn, csrf: "csrf-value" }),
    confirm: (question) => {
      questions.push(question);
      return confirm(question);
    },
    now: () => NOW,
    location,
  });
  const main = fakeDocument().createElement("main");
  const nav = fakeDocument().createElement("nav");
  app.mount({ main, nav });
  return { app, main, nav, location, questions };
}
