import assert from "node:assert/strict";
import test from "node:test";

import { ApiError } from "../rust/assets/app/api.js";
import { classesOf, createStore, EVERYTHING } from "../rust/assets/app/state.js";

const HINT = "One of: auto, claude.";
const alphabetical = (a, b) => a.localeCompare(b);
const settled = () =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

/** An api that records each read, answers `200 {}` and refuses the paths it is told to. */
function fakeApi({ refuse = {}, answers = {}, gate = false } = {}) {
  const reads = [];
  const waiting = [];
  let open = false;
  const gated = new Set(["/state", "/overview", "/sessions"]);
  const api = {
    get: async (path) => {
      reads.push(path);
      if (Object.hasOwn(refuse, path)) throw refuse[path];
      if (!open && gate && gated.has(path)) {
        await new Promise((resolve) => {
          waiting.push(resolve);
        });
      }
      return answers[path] ?? {};
    },
  };
  /** Let every gated read finish, the ones waiting now and the ones to come. */
  const release = () => {
    open = true;
    for (const resolve of waiting) resolve();
  };
  return { api, reads, release };
}

test("a read asked for during another's round joins the next round, once, and there is no third", async () => {
  const { api, reads, release } = fakeApi({ gate: true });
  const store = createStore(api);
  const first = store.reload(["overview", "state"]);
  const second = store.reload(["state", "sessions"]);
  await new Promise((resolve) => {
    setImmediate(resolve);
  });
  assert.deepEqual([...reads].toSorted(alphabetical), ["/overview", "/state"], "one round in flight");
  release();
  await Promise.all([first, second]);
  assert.deepEqual(reads.toSorted(alphabetical), ["/overview", "/sessions", "/state", "/state"]);
});

test("whatever kind of change the daemon announces, the open page is re-read", async () => {
  const { api, reads } = fakeApi();
  const store = createStore(api);
  await store.reload(EVERYTHING);

  const after = async (event, page, expected) => {
    reads.length = 0;
    await store.handle(event);
    assert.deepEqual([...reads].toSorted(alphabetical), expected, `${event.kind} on ${page}`);
  };
  await after({ kind: "files" }, "overview", ["/overview", "/state"]);
  await after({ kind: "ranking" }, "overview", ["/overview", "/state"]);
  await after({ kind: "something-new" }, "overview", ["/overview", "/state"]);

  reads.length = 0;
  await store.open("profiles");
  assert.deepEqual(reads, ["/profiles"], "a page is opened with its own reads only");
  await after({ kind: "files" }, "profiles", ["/profiles"]);

  await store.open("profile", "work");
  await after({ kind: "profiles", name: "work" }, "profile", ["/profiles", "/profiles/work", "/profiles/work/login"]);

  await store.open("sessions");
  await after({ kind: "session" }, "sessions", ["/profiles", "/sessions", "/use"]);

  reads.length = 0;
  await store.open("router");
  assert.deepEqual(
    reads.slice(0, 5).toSorted(alphabetical),
    ["/log?n=100", "/mode", "/overview", "/router", "/state"],
    "the page's own round first",
  );
  await settled();
  assert.deepEqual(reads.slice(5), ["/router/models"], "then the slow model list");
  await after({ kind: "mode" }, "router", ["/log?n=100", "/mode", "/overview", "/router", "/state"]);

  reads.length = 0;
  await store.open("overview");
  assert.equal(store.current.profile, null, "leaving a profile's page forgets it");
  assert.deepEqual(reads, ["/overview", "/state"]);
});

test("a failed read is said with its hint until one succeeds", async () => {
  const refuse = { "/router": new ApiError(500, "the call failed inside the daemon", HINT) };
  const { api, reads } = fakeApi({ refuse });
  const store = createStore(api);
  await store.open("router");
  assert.equal(store.current.failure, `the call failed inside the daemon ${HINT}`);
  assert.equal(store.current.router, null, "a failed read leaves what was held");

  delete refuse["/router"];
  reads.length = 0;
  await store.handle({ kind: "router" });
  assert.equal(store.current.failure, "");
});

test("an ended session is said once and nothing more is read", async () => {
  const { api, reads } = fakeApi({ refuse: { "/overview": new ApiError(401, "open this page") } });
  const store = createStore(api);
  let drawn = 0;
  store.subscribe(() => {
    drawn += 1;
  });
  await store.reload(EVERYTHING);
  assert.equal(store.current.ended, true);
  assert.equal(drawn, 1);
  reads.length = 0;
  await store.handle({ kind: "files" });
  assert.deepEqual(reads, []);
});

test("a profile renamed or removed just before its read is not an error", async () => {
  const refuse = { "/profiles/old": new ApiError(404, 'There is no profile named "old".') };
  const { api } = fakeApi({ refuse, answers: { "/profiles/old": { name: "old" } } });
  const store = createStore(api);
  delete refuse["/profiles/old"];
  await store.open("profile", "old");
  assert.deepEqual(store.current.profile, { name: "old" });

  refuse["/profiles/old"] = new ApiError(404, "gone");
  await store.handle({ kind: "profiles" });
  assert.equal(store.current.failure, "", "a 404 on an open profile is a page being left");
  assert.deepEqual(store.current.profile, { name: "old" });

  // The daemon words an unknown name as a 400 ("There is no profile named ..."), the same page being left.
  refuse["/profiles/old"] = new ApiError(400, 'There is no profile named "old".');
  refuse["/profiles/old/login"] = new ApiError(400, 'There is no profile named "old".');
  await store.handle({ kind: "profiles" });
  assert.equal(store.current.failure, "");
  assert.equal(store.current.login, null);
});

test("the classes keep the page's order and name any other the daemon adds", () => {
  assert.deepEqual(classesOf(null), ["fable", "opus", "sonnet", "haiku"]);
  assert.deepEqual(classesOf({ classes: { haiku: [], opus: [], mistral: [] } }), [
    "fable",
    "opus",
    "sonnet",
    "haiku",
    "mistral",
  ]);
});

test("the model list is a fact on the page: where it came from, or why it is missing", async () => {
  const answers = { "/router/models": { zai: { models: [], source: "live" } } };
  const { api } = fakeApi({ answers });
  const store = createStore(api);
  await store.reload(["models"]);
  assert.deepEqual(store.current.models, answers["/router/models"]);

  const offline = fakeApi({ refuse: { "/router/models": new ApiError(502, "api.z.ai is not answering") } });
  const down = createStore(offline.api);
  await down.reload(["models"]);
  assert.deepEqual(down.current.models, { unavailable: "api.z.ai is not answering" });
  assert.equal(down.current.failure, "", "a missing list is shown with the list, not as a page failure");

  const ended = fakeApi({ refuse: { "/router/models": new ApiError(401, "open this page") } });
  const gone = createStore(ended.api);
  await gone.reload(["models"]);
  assert.equal(gone.current.ended, true);
  assert.equal(gone.current.models, null);
});

test("the whole state is kept, with the ranking beside it, and the log newest first", async () => {
  const state = { classes: ["opus"], targets: {}, routes: {}, ranking: { at: 1 }, summary: { requests: 3 } };
  const log = { entries: [{ at: 9 }, { at: 8 }] };
  const { api } = fakeApi({ answers: { "/state": state, "/log?n=100": log } });
  const store = createStore(api);
  await store.reload(["state", "log"]);
  assert.equal(store.current.table, state);
  assert.equal(store.current.ranking, state.ranking);
  assert.equal(store.current.log, log);
});
