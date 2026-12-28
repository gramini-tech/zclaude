import assert from "node:assert/strict";
import test from "node:test";

import { ApiError, createApi, csrfFrom, followEvents } from "../rust/assets/app/api.js";
import { hearTime, rightNow } from "../rust/assets/app/format.js";

/** A fetch that records each call and answers from a table by path. */
function fakeFetch(answers, { refuse = false } = {}) {
  const calls = [];
  const fetchFn = async (url, init) => {
    calls.push({ url, ...init, body: init.body ? JSON.parse(init.body) : undefined });
    if (refuse) throw new TypeError("connection refused");
    const answer = answers[url.split("/__cdeck/api/", 2)[1]];
    if (!answer) throw new Error(`no answer for ${url}`);
    const [status, body] = answer;
    return { ok: status < 400, status, text: async () => JSON.stringify(body) };
  };
  return { calls, fetchFn };
}

test("the CSRF value is read from the cookie the ticket exchange set", () => {
  assert.equal(csrfFrom("other=1; cdeck_router_csrf=abc%20d; more=2"), "abc d");
  assert.equal(csrfFrom("other=1"), "");
  assert.equal(csrfFrom(""), "");
});

test("a read sends cookies and nothing a write needs", async () => {
  const { calls, fetchFn } = fakeFetch({ overview: [200, { off: false }] });
  const api = createApi({ fetchFn, csrf: "secret" });
  assert.deepEqual(await api.get("/overview"), { off: false });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, "GET");
  assert.equal(calls[0].credentials, "same-origin");
  assert.equal(calls[0].cache, "no-store");
  assert.deepEqual(calls[0].headers, {});
  assert.equal(calls[0].body, undefined);
});

test("the page goes by the daemon's time where this device's clock is wrong", async () => {
  const hour = 3_600_000;
  const off = () => Math.round((rightNow() - Date.now()) / 1000);
  const says = async (ms) => {
    const headers = new Map([["x-cdeck-now", String(ms)]]);
    const fetchFn = async () => ({ ok: true, status: 200, headers, text: async () => "{}" });
    await createApi({ fetchFn, csrf: "s" }).get("/overview");
  };
  await says(Date.now() + hour);
  assert.equal(off(), 3600);
  hearTime(undefined);
  assert.equal(off(), 3600, "an answer without the time changes nothing");
  await says(Date.now() + 300);
  assert.equal(off(), 0, "a moment on the way is no wrong clock");
});

test("every write carries the JSON content type and the CSRF header control.rs admits", async () => {
  const ok = [200, { renamed: true, to: "acme" }];
  const { calls, fetchFn } = fakeFetch({
    "profiles/work": ok,
    use: ok,
    mode: ok,
    "pin?dir=%2Fwork": ok,
  });
  const api = createApi({ fetchFn, csrf: "secret" });
  await api.patch("/profiles/work", { to: "acme" });
  await api.post("/use", { name: "acme" });
  await api.put("/mode", { mode: "auto" });
  await api.remove("/pin?dir=%2Fwork");
  const expected = { "content-type": "application/json", "x-cdeck-csrf": "secret" };
  assert.deepEqual(
    calls.map((call) => call.method),
    ["PATCH", "POST", "PUT", "DELETE"],
  );
  for (const call of calls) assert.deepEqual(call.headers, expected);
  assert.deepEqual(calls[0].body, { to: "acme" });
  assert.deepEqual(calls[3].body, {}, "a DELETE with nothing to say still goes as JSON");
});

test("a refusal keeps the daemon's message and hint; a dropped connection says so", async () => {
  const { fetchFn } = fakeFetch({
    "profiles/work": [409, { error: '"work" has 1 session running (pid 7).', hint: "Quit it first, or pass --force." }],
  });
  const api = createApi({ fetchFn, csrf: "secret" });
  await assert.rejects(api.remove("/profiles/work"), (error) => {
    assert.ok(error instanceof ApiError);
    assert.equal(error.status, 409);
    assert.equal(error.message, '"work" has 1 session running (pid 7).');
    assert.equal(error.hint, "Quit it first, or pass --force.");
    return true;
  });
  const { fetchFn: refused } = fakeFetch({}, { refuse: true });
  const down = createApi({ fetchFn: refused, csrf: "secret" });
  await assert.rejects(down.get("/overview"), ApiError);
  await assert.rejects(
    down.get("/overview"),
    (error) => error.status === 0 && error.message === "The cdeck daemon is not answering.",
  );
});

/** An EventSource stand-in: a test opens it, feeds it and drops it. */
class FakeSource {
  static instances = [];

  constructor(url) {
    this.url = url;
    this.listeners = {};
    this.closed = false;
    FakeSource.instances.push(this);
  }

  addEventListener(type, handler) {
    this.listeners[type] ??= [];
    this.listeners[type].push(handler);
  }

  emit(type, event = {}) {
    const handlers = this.listeners[type] ?? [];
    for (const handler of handlers) handler(event);
  }

  close() {
    this.closed = true;
  }
}

/** Timers a test fires by hand. */
function fakeTimers() {
  let next = 0;
  const timers = new Map();
  return {
    setTimer(fn, ms) {
      next += 1;
      timers.set(next, { fn, ms });
      return next;
    },
    clearTimer(id) {
      timers.delete(id);
    },
    /** Fire every timer due, and say how long each waited. */
    fire() {
      const waits = [...timers.values()].map((timer) => timer.ms);
      const due = [...timers.values()];
      timers.clear();
      for (const timer of due) timer.fn();
      return waits;
    },
    waiting: () => timers.size,
  };
}

test("a dropped feed reconnects with a pause that doubles, reset once it connects", () => {
  FakeSource.instances = [];
  const timers = fakeTimers();
  const opened = [];
  const events = [];
  const feed = followEvents({
    url: "/__cdeck/api/events",
    Source: FakeSource,
    onEvent: (event) => {
      events.push(event);
    },
    onOpen: () => {
      opened.push(FakeSource.instances.length);
    },
    setTimer: timers.setTimer,
    clearTimer: timers.clearTimer,
  });
  const [first] = FakeSource.instances;
  assert.equal(first.url, "/__cdeck/api/events");

  first.emit("open");
  first.emit("message", { data: '{"kind":"files"}' });
  first.emit("message", { data: '{"kind":"ranking","tiers":{}}' });
  assert.deepEqual(opened, [1], "the first connection is one to re-read after");
  assert.deepEqual(events, [{ kind: "files" }, { kind: "ranking", tiers: {} }]);

  first.emit("error");
  assert.equal(first.closed, true, "the browser's own fixed-pause retry is taken over");
  assert.equal(timers.waiting(), 1);
  assert.deepEqual(timers.fire(), [1000]);
  FakeSource.instances.at(-1).emit("error");
  assert.deepEqual(timers.fire(), [2000]);
  FakeSource.instances.at(-1).emit("error");
  FakeSource.instances.at(-1).emit("error");
  assert.deepEqual(timers.fire(), [4000], "a second error on a closed source schedules nothing more");
  assert.equal(FakeSource.instances.length, 4);

  FakeSource.instances.at(-1).emit("open");
  assert.deepEqual(opened, [1, 4], "every connection, the first again included, is told to the reader");
  FakeSource.instances.at(-1).emit("error");
  assert.deepEqual(timers.fire(), [1000], "a connection resets the pause");

  for (let drop = 0; drop < 10; drop++) {
    FakeSource.instances.at(-1).emit("error");
    timers.fire();
  }
  FakeSource.instances.at(-1).emit("error");
  assert.deepEqual(timers.fire(), [30_000], "and the pause stops growing at 30 s");

  feed.stop();
  FakeSource.instances.at(-1).emit("error");
  assert.equal(timers.waiting(), 0, "stopped for good: no timer, no reconnect");
  feed.stop();
});
