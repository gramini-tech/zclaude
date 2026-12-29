// The page's way to the daemon: `api` for calls under /__cdeck/api,
// `followEvents` for the change feed behind api/events, and `followStream` for
// a session's own events, read from a cursor and read on after every cut.

import { hearTime } from "./format.js";

export const API = "/__cdeck/api";
const CSRF_COOKIE = "cdeck_router_csrf";
const FIRST_WAIT_MS = 1000;
const MAX_WAIT_MS = 30_000;
/** A session's stream says it is alive every 15 s (sessions/mod.rs `BEAT`); nothing for three beats is a dead line. */
const IDLE_MS = 45_000;

/**
 * The CSRF value, read from the readable half of the pair of cookies the
 * ticket exchange set. Echoing it in a header is something only a page served
 * from this origin can do, because a cross-site request cannot read it.
 */
export function csrfFrom(cookieHeader = document.cookie) {
  const found = cookieHeader
    .split(";")
    .map((part) => part.trimStart())
    .find((part) => part.startsWith(`${CSRF_COOKIE}=`));
  return found ? decodeURIComponent(found.slice(CSRF_COOKIE.length + 1)) : "";
}

/** A call the daemon refused: its status, its message and its hint, if any. */
export class ApiError extends Error {
  name = "ApiError";

  constructor(status, message, hint = "") {
    super(message);
    this.status = status;
    this.hint = hint;
  }
}

/** What a JSON text holds, or null when it is none. */
function parsed(raw) {
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

/**
 * `get(path)`, `send(method, path, body)` and `put`/`post`/`patch`/`remove`.
 * Every write carries the content type (JSON, or bytes) and the CSRF header the
 * daemon checks (control.rs `admit`); the browser adds the Origin itself. `at(id)` is
 * the same for another machine of the deck: this daemon passes its calls on.
 */
export function createApi({ fetchFn = fetch, csrf = csrfFrom(), base = API } = {}) {
  async function call(method, path, body) {
    const isFile = body instanceof Blob;
    const type = isFile ? "application/octet-stream" : "application/json";
    const headers = method === "GET" ? {} : { "content-type": type, "x-cdeck-csrf": csrf };
    let response;
    try {
      response = await fetchFn(`${base}${path}`, {
        method,
        credentials: "same-origin",
        cache: "no-store",
        headers,
        body: isFile || body === undefined ? body : JSON.stringify(body),
      });
    } catch {
      throw new ApiError(0, "The cdeck daemon is not answering.");
    }
    hearTime(response.headers?.get?.("x-cdeck-now"));
    const raw = await response.text();
    const value = raw ? parsed(raw) : null;
    if (!response.ok) {
      throw new ApiError(response.status, value?.error ?? raw ?? "", value?.hint ?? "");
    }
    return value;
  }

  return {
    /** What every path is put after. */
    base,
    at: (machine) => createApi({ fetchFn, csrf, base: `${API}/at/${enc(machine)}` }),

    /**
     * A part of a pile, as text: bytes `start..end` (`end` left out: up to the
     * end). `total` is how long the pile was when it was read, so a reader of a
     * command's output while it grows knows when there is more.
     */
    async part(path, { start = 0, end } = {}) {
      const to = end === undefined ? "" : String(end - 1);
      let response;
      try {
        response = await fetchFn(`${base}${path}`, {
          method: "GET",
          credentials: "same-origin",
          cache: "no-store",
          headers: { range: `bytes=${start}-${to}` },
        });
      } catch {
        throw new ApiError(0, "The cdeck daemon is not answering.");
      }
      const raw = new TextDecoder().decode(await response.arrayBuffer());
      if (!response.ok) {
        throw new ApiError(response.status, parsed(raw)?.error ?? raw);
      }
      // `bytes 0-99/2048`: what came, and how long the whole pile was.
      const shown = response.headers?.get?.("content-range") ?? "";
      const total = Number(/\/(\d+)$/u.exec(shown)?.[1]);
      return { text: raw, total: total || undefined, start };
    },

    get: (path) => call("GET", path),
    send: call,
    post: (path, body = {}) => call("POST", path, body),
    /** The bytes of a file. */
    upload: (path, file) => call("POST", path, file),
    put: (path, body) => call("PUT", path, body),
    patch: (path, body) => call("PATCH", path, body),
    remove: (path, body = {}) => call("DELETE", path, body),
  };
}

/** A path segment that keeps a profile's or a folder's characters intact. */
export function enc(value) {
  return encodeURIComponent(value);
}

/** The hash of a team's page; `at` is the id of its machine when that is another one. */
export const sessionHash = (session, at) => `#session/${at ? `${enc(at)}/` : ""}${enc(session)}`;

/** What such a hash names, decoded: `{at, id}`. */
export function sessionNamed(name) {
  const cut = name.indexOf("/");
  return { at: name.slice(0, Math.max(cut, 0)), id: name.slice(cut + 1) };
}

/**
 * Follow `api/events`: every message parsed and handed to `onEvent`; every
 * (re)connection told to `onOpen`, so the reader can re-read what it missed.
 * EventSource's own retry is a fixed pause, so the feed is closed on any
 * error and reopened after a pause that doubles from 1 s to 30 s, reset when
 * it connects. `stop` ends it for good. `onRetry(wait)` hears each pause
 * before a new attempt, so a page can say that nothing it shows is current.
 */
export function followEvents({
  url = `${API}/events`,
  Source = EventSource,
  onEvent,
  onOpen,
  onRetry = () => {},
  setTimer = setTimeout,
  clearTimer = clearTimeout,
  firstWait = FIRST_WAIT_MS,
  maxWait = MAX_WAIT_MS,
}) {
  let source = null;
  let attempt = 0;
  let timer = null;
  let stopped = false;

  function connect() {
    const mine = new Source(url);
    source = mine;
    mine.addEventListener("open", () => {
      attempt = 0;
      onOpen();
    });
    mine.addEventListener("message", (event) => onEvent(JSON.parse(event.data)));
    mine.addEventListener("error", () => {
      mine.close();
      // A source that already dropped is left alone: one feed at a time.
      if (stopped || mine !== source) return;
      source = null;
      const wait = Math.min(firstWait * 2 ** attempt, maxWait);
      attempt += 1;
      onRetry(wait);
      timer = setTimer(connect, wait);
    });
  }

  function stop() {
    stopped = true;
    clearTimer(timer);
    source?.close();
  }

  connect();
  return { stop };
}

/** The pause before the next attempt: doubles from `firstWait` to `maxWait`, from the first again once a connection holds. */
export function backoff({ firstWait = FIRST_WAIT_MS, maxWait = MAX_WAIT_MS } = {}) {
  let attempt = 0;
  return {
    reset: () => {
      attempt = 0;
    },
    next: () => Math.min(firstWait * 2 ** attempt++, maxWait),
  };
}

/**
 * Read a session's events from a cursor: `path?after=<seq>` as server-sent
 * events, read with `fetch` so that every line is seen. Numbered events go to
 * `onEvent`, the words of a reply on the way (`event: live`) to `onLive`, and
 * each line that says the stream is alive to `onBeat`. A cut, a silent server
 * (nothing for `idleMs`) or a stream that ends is followed by a pause, told to
 * `onRetry`, and a new read from the last number the reader has (`query` is
 * asked again). Only a refusal that will not change (404, 401) ends it, through
 * `onEnd(status)`. `stop` ends it for good.
 */
export function followStream({
  base = API,
  path,
  query = () => ({}),
  fetchFn = fetch,
  onEvent = () => {},
  onLive = () => {},
  onBeat = () => {},
  onOpen = () => {},
  onRetry = () => {},
  onEnd = () => {},
  idleMs = IDLE_MS,
  setTimer = setTimeout,
  clearTimer = clearTimeout,
  ...waits
}) {
  const pauses = backoff(waits);
  let controller = null;
  let timer = null;
  let stopped = false;

  function later(run, wait) {
    clearTimer(timer);
    timer = setTimer(run, wait);
  }

  function end(status) {
    if (stopped) return;
    stopped = true;
    onEnd(status);
  }

  function retry() {
    if (stopped) return;
    const wait = pauses.next();
    onRetry(wait);
    later(connect, wait);
  }

  async function read(response) {
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let held = "";
    const arm = () => later(() => controller?.abort(), idleMs);
    const frame = (chunk) => {
      let name = "message";
      const data = [];
      for (const line of chunk.split("\n")) {
        if (line.startsWith(":")) onBeat(line);
        else if (line.startsWith("event:")) name = line.slice(6).trim();
        else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /u, ""));
      }
      if (data.length === 0) return;
      // A line this page cannot read is skipped: the next one is read on its own.
      const value = parsed(data.join("\n"));
      if (value === null) return;
      if (name === "live") onLive(value);
      else if (typeof value?.seq === "number") onEvent(value);
    };
    arm();
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      arm();
      held += decoder.decode(value, { stream: true });
      let cut = held.indexOf("\n\n");
      while (cut !== -1) {
        frame(held.slice(0, cut));
        held = held.slice(cut + 2);
        cut = held.indexOf("\n\n");
      }
    }
  }

  async function connect() {
    if (stopped) return;
    controller = new AbortController();
    const asked = new URLSearchParams(query()).toString();
    try {
      const response = await fetchFn(`${base}${path}${asked ? `?${asked}` : ""}`, {
        credentials: "same-origin",
        cache: "no-store",
        signal: controller.signal,
      });
      if (!response.ok) {
        // A daemon that is away, or a proxy in front of it, comes back; a page or a team that is gone does not.
        if (response.status >= 500 || response.status === 429) retry();
        else end(response.status);
        return;
      }
      pauses.reset();
      onOpen();
      await read(response);
    } catch {
      // Cut, silent, or stopped: all the same to a reader that goes on from its cursor.
    }
    retry();
  }

  connect();
  return {
    stop() {
      stopped = true;
      clearTimer(timer);
      controller?.abort();
    },
  };
}

/** How long a stretch of a session's history may take to come. */
const STRETCH_MS = 20_000;

/** The events after number `after` up to number `upto` of the stream at `path`, all at once; rejects when they do not come. */
export function readStretch({ base, path, after, upto, fetchFn }) {
  return new Promise((resolve, reject) => {
    const held = [];
    let stream = null;
    const done = (settle, value) => {
      clearTimeout(timer);
      stream?.stop();
      settle(value);
    };
    const timer = setTimeout(() => done(reject, new ApiError(0, "The history does not come. Try again.")), STRETCH_MS);
    stream = followStream({
      base,
      path,
      query: () => ({ after: held.at(-1)?.seq ?? after }),
      ...(fetchFn && { fetchFn }),
      onEvent: (event) => {
        if (event.seq <= upto && event.seq > (held.at(-1)?.seq ?? after)) held.push(event);
        if (event.seq >= upto) done(resolve, held);
      },
      onEnd: (status) => done(reject, new ApiError(status, "The history cannot be read.")),
    });
  });
}

/** A name for an order or a session: 32 hex characters. (`randomUUID` is absent on a page served over a LAN.) */
export function newId() {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return [...bytes].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

/**
 * The one way in (session/order.rs): say, answer, stop, rewind, compact. The
 * same `id` sent twice has one effect, so a caller that could not tell whether
 * it arrived sends it again. Answers `{taken}`.
 */
export function sendOrder(api, session, what, id = newId()) {
  return api.post(`/sessions/${enc(session)}/orders`, { id, at: "console", ...what });
}
