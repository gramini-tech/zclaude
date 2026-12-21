/* eslint-disable complexity, sonarjs/cognitive-complexity -- one request router for a fake server */
/* eslint-disable no-promise-executor-return, prefer-destructuring, unicorn/max-nested-calls, unicorn/no-return-array-push -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// Fakes shared by the sync tests: Drive's app folder in memory, and Google
// (the OAuth client, the token endpoint and Drive's REST API) on 127.0.0.1.
// Nothing here reaches past the loopback interface.

import { createHash } from "node:crypto";
import { createServer } from "node:http";

import { SCOPES } from "../src/sync/google.js";

/**
 * Drive's app folder in memory, with the surface the engine and the watch
 * use. It keeps a change feed like Drive's: every write or removal is one
 * entry, and `changes(token)` names the entries after `token`. `createdTime`
 * grows with every file created, as Drive's does with real time.
 * @returns {{files: Map<string, {id: string, name: string, text: string, createdTime: string}>, calls: string[], feed: Array<{seq: number, name: string}>, touch: (name: string) => void, list: Function, read: Function, create: Function, update: Function, remove: Function, changes: Function, startPageToken: Function}}
 */
export function fakeDrive() {
  let next = 1;
  let clock = Date.parse("2026-12-19T10:00:00.000Z");
  const files = new Map();
  const calls = [];
  const feed = [];
  const mark = (name) => feed.push({ seq: feed.length + 1, name });
  return {
    files,
    calls,
    feed,
    /** Make the change feed report `name`, as another machine's write would. */
    touch: mark,
    async list() {
      return [...files.values()].map(({ text: _text, ...file }) => file);
    },
    async read(id) {
      const file = files.get(id);
      if (!file) throw new Error(`no file ${id}`);
      return file.text;
    },
    async create(name, text) {
      const id = `file-${next}`;
      next += 1;
      clock += 7;
      files.set(id, { id, name, text, createdTime: new Date(clock).toISOString() });
      calls.push(`create ${name}`);
      mark(name);
      return id;
    },
    async update(id, text) {
      files.get(id).text = text;
      calls.push(`update ${files.get(id).name}`);
      mark(files.get(id).name);
    },
    async remove(id) {
      const file = files.get(id);
      if (!file) return;
      mark(file.name);
      files.delete(id);
    },
    async changes(pageToken) {
      const since = Number(pageToken ?? 0);
      return {
        names: feed.filter((entry) => entry.seq > since).map((entry) => entry.name),
        pageToken: String(feed.length),
      };
    },
    async startPageToken() {
      return String(feed.length);
    },
  };
}

/** An ID token as Google issues one: header, payload, signature, base64url. */
export function idToken(payload) {
  const part = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
  return `${part({ alg: "RS256" })}.${part(payload)}.signature`;
}

/**
 * A fake Google on 127.0.0.1: the published OAuth client, the token and revoke
 * endpoints, and Drive's REST API over a small in-memory folder.
 * @returns {Promise<{url: (path: string) => string, requests: object[], behaviour: object, folder: Map<string, {id: string, name: string, text: string}>, close: () => Promise<void>}>}
 */
export async function startFakeGoogle() {
  const requests = [];
  const folder = new Map();
  let nextId = 1;
  /** What each endpoint answers; a test changes these. A route's status may be a function of its request. */
  const behaviour = {
    client: { client_id: "client-1", client_secret: "secret-1" },
    tokenStatus: 200,
    token: () => ({
      access_token: "access-1",
      expires_in: 3600,
      refresh_token: "refresh-1",
      scope: SCOPES.join(" "),
      id_token: idToken({ email: "someone@example.com" }),
    }),
    list: () => ({ files: [...folder.values()].map(({ text: _text, ...file }) => file) }),
    startPageToken: "start-1",
    changes: () => ({ newStartPageToken: "new-start", changes: [] }),
    status: {},
  };
  const server = createServer(async (req, res) => {
    const chunks = await Array.fromAsync(req);
    const body = Buffer.concat(chunks).toString("utf8");
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const request = {
      method: req.method,
      path: url.pathname,
      query: Object.fromEntries(url.searchParams),
      body,
      form: Object.fromEntries(new URLSearchParams(body)),
      authorization: req.headers.authorization ?? null,
      contentType: req.headers["content-type"] ?? null,
    };
    requests.push(request);
    const json = (path, status, value) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(value));
    };
    /** A route's status: a number, or a function of the request (a 401 for one token only). */
    const code = (route) => {
      const set = typeof behaviour.status === "function" ? behaviour.status(route) : behaviour.status;
      const status = set?.[route] ?? 200;
      return typeof status === "function" ? status(request) : status;
    };
    const base = `http://127.0.0.1:${server.address().port}`;
    if (req.method === "GET" && url.pathname === "/client.json")
      return json("/client", 200, {
        auth_uri: `${base}/auth`,
        token_uri: `${base}/token`,
        revoke_uri: `${base}/revoke`,
        ...behaviour.client,
      });
    if (req.method === "POST" && url.pathname === "/token")
      return json(
        "/token",
        behaviour.status.token ?? behaviour.tokenStatus,
        typeof behaviour.token === "function"
          ? behaviour.token(Object.fromEntries(new URLSearchParams(body)))
          : behaviour.token,
      );
    if (req.method === "POST" && url.pathname === "/revoke") return json("/revoke", 200, {});
    if (req.method === "GET" && url.pathname === "/drive/files")
      return json("/files", code("list"), behaviour.list(url.searchParams.get("pageToken")));
    if (req.method === "GET" && /^\/drive\/files\/[^/]+$/u.test(url.pathname)) {
      const file = folder.get(decodeURIComponent(url.pathname.split("/").at(-1)));
      if (!file) return json("", 404, { error: "notFound" });
      if (code("read") !== 200) return json("", code("read"), { error: "refused" });
      res.writeHead(200, { "content-type": "text/plain" });
      return res.end(file.text);
    }
    if (req.method === "DELETE" && url.pathname.startsWith("/drive/files/")) {
      folder.delete(decodeURIComponent(url.pathname.split("/").at(-1)));
      res.writeHead(204);
      return res.end();
    }
    if (req.method === "POST" && url.pathname === "/upload/files") {
      const id = `n${nextId}`;
      nextId += 1;
      folder.set(id, { id, ...parseMultipart(body) });
      return json("/upload", code("upload"), { id });
    }
    if (req.method === "PATCH" && url.pathname.startsWith("/upload/files/")) {
      folder.get(decodeURIComponent(url.pathname.split("/").at(-1))).text = body;
      return json("/upload", behaviour.status.upload ?? 200, { id: "ignored" });
    }
    if (req.method === "GET" && url.pathname === "/drive/changes/startPageToken")
      return json("/start", code("start"), { startPageToken: behaviour.startPageToken });
    if (req.method === "GET" && url.pathname === "/drive/changes")
      return json("/changes", 200, behaviour.changes(url.searchParams.get("pageToken")));
    return json(url.pathname, 404, { error: "unhandled" });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = /** @type {import("node:net").AddressInfo} */ (server.address()).port;
  return {
    port,
    url: (path) => `http://127.0.0.1:${port}${path}`,
    requests,
    behaviour,
    folder,
    close: () =>
      new Promise((resolve) => {
        server.closeAllConnections?.();
        server.close(() => resolve());
      }),
  };
}

/** The parts of a multipart/related upload Drive receives: the metadata and the content. */
export function parseMultipart(body) {
  const boundary = body.match(/^--(\S+)/u)?.[1];
  const parts = body
    .split(`--${boundary}`)
    .map((part) => part.trim())
    .filter((part) => part && part !== "--")
    .map((part) => part.slice(part.indexOf("\r\n\r\n") + 4));
  return { ...JSON.parse(parts[0]), text: parts[1] };
}

/** base64url(SHA-256(text)), the PKCE S256 challenge of a verifier. */
export function challengeOf(verifier) {
  return createHash("sha256").update(verifier).digest("base64url");
}
