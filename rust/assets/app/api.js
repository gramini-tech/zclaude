// The page's way to the daemon: `api` for calls under /__zclaude/api, and
// `followEvents` for the change feed behind api/events.

const API = "/__zclaude/api";
const CSRF_COOKIE = "zclaude_router_csrf";
const FIRST_WAIT_MS = 1000;
const MAX_WAIT_MS = 30_000;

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

/**
 * `get(path)`, `send(method, path, body)` and `put`/`post`/`patch`/`remove`.
 * Every write carries the JSON content type and the CSRF header the daemon
 * checks (control.rs `admit`); the browser adds the Origin itself.
 */
export function createApi({ fetchFn = fetch, csrf = csrfFrom() } = {}) {
  async function call(method, path, body) {
    const json = { "content-type": "application/json", "x-zclaude-csrf": csrf };
    const headers = method === "GET" ? {} : json;
    let response;
    try {
      response = await fetchFn(`${API}${path}`, {
        method,
        credentials: "same-origin",
        cache: "no-store",
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
      });
    } catch {
      throw new ApiError(0, "The zclaude daemon is not answering.");
    }
    const raw = await response.text();
    let value = null;
    if (raw) {
      try {
        value = JSON.parse(raw);
      } catch {
        value = null;
      }
    }
    if (!response.ok) {
      throw new ApiError(response.status, value?.error ?? raw ?? "", value?.hint ?? "");
    }
    return value;
  }

  return {
    get: (path) => call("GET", path),
    send: call,
    post: (path, body = {}) => call("POST", path, body),
    put: (path, body) => call("PUT", path, body),
    patch: (path, body) => call("PATCH", path, body),
    remove: (path, body = {}) => call("DELETE", path, body),
  };
}

/** A path segment that keeps a profile's or a folder's characters intact. */
export function enc(value) {
  return encodeURIComponent(value);
}

/**
 * Follow `api/events`: every message parsed and handed to `onEvent`; every
 * (re)connection told to `onOpen`, so the reader can re-read what it missed.
 * EventSource's own retry is a fixed pause, so the feed is closed on any
 * error and reopened after a pause that doubles from 1 s to 30 s, reset when
 * it connects. `stop` ends it for good.
 */
export function followEvents({
  url = `${API}/events`,
  Source = EventSource,
  onEvent,
  onOpen,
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
