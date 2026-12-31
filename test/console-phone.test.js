// A phone on the deck: the page that takes a code, the browser's address for
// notices, the worker that shows them, and the part of Settings about it.

import assert from "node:assert/strict";
import test from "node:test";

import { tellSigns } from "../rust/assets/app/here.js";
import { enter, isTabOnIos, start } from "../rust/assets/app/enter.js";
import { clockOffset, keepUp, keyBytes, turnOff, turnOn, whyNot } from "../rust/assets/app/notices.js";
import { createDevices, FINISHED } from "../rust/assets/app/pages/devices.js";
import { buttonNamed, FakeNode, read } from "./console-dom.js";
import { boot, daemon, installFakeDocument, NOW, settled } from "./console-world.js";

installFakeDocument();

/** What a stand-in was asked for, in order: `[list, note]`. */
function noted() {
  const list = [];
  return [
    list,
    (what) => {
      list.push(what);
    },
  ];
}

const KEY = Buffer.from([4, 250, 255, 1]).toString("base64url");
const ENDPOINT = "https://push.example.com/send/1";

/** A browser that takes notices; `held` is the key of the address it has already. */
function browserWith({ held = null, permission = "default", answer = "granted" } = {}) {
  const [did, note] = noted();
  const listeners = [];
  const subscription = (key) => ({
    options: { applicationServerKey: Uint8Array.from(key).buffer },
    unsubscribe: async () => {
      note("unsubscribe");
      now.held = null;
    },
    toJSON: () => ({ endpoint: ENDPOINT, expirationTime: null, keys: { p256dh: "p", auth: "a" } }),
  });
  const now = { held: held && subscription(held) };
  const pushManager = {
    getSubscription: async () => now.held,
    subscribe: async ({ userVisibleOnly, applicationServerKey }) => {
      note(`subscribe ${userVisibleOnly} ${[...applicationServerKey]}`);
      now.held = subscription(applicationServerKey);
      return now.held;
    },
  };
  const serviceWorker = {
    register: async (path, { scope }) => note(`register ${path} for ${scope}`),
    ready: Promise.resolve({ pushManager }),
    addEventListener: (_, listener) => {
      listeners.push(listener);
    },
  };
  const Notices = {
    permission,
    requestPermission: async () => {
      note("ask");
      Notices.permission = answer;
      return answer;
    },
  };
  const browser = {
    isSecureContext: true,
    PushManager: class {},
    Notification: Notices,
    navigator: { userAgent: "Android", serviceWorker },
  };
  const tapped = (data) => {
    for (const listener of listeners) listener({ data });
  };
  return { browser, did, tapped };
}

function apiWith(answer = {}) {
  const [calls, note] = noted();
  const api = {
    get: async (path) => {
      note(`GET ${path}`);
      return answer;
    },
    put: async (path, body) => note(`PUT ${path} ${JSON.stringify(body)}`),
    remove: async (path) => note(`DELETE ${path}`),
  };
  return { api, calls };
}

const PUT = (finished, quiet) =>
  `PUT /devices/notices ${JSON.stringify({ endpoint: ENDPOINT, keys: { p256dh: "p", auth: "a" }, finished, quiet })}`;
const REGISTER = "register /__cdeck/app/worker.js for /__cdeck/app";

test("a code is sent as typed, and what the daemon answers is said in its words", async () => {
  const sent = [];
  const answers = (response) => async (path, options) => {
    sent.push([path, options.method, options.body]);
    return response;
  };
  assert.equal(await enter("Ab-cd", answers({ ok: true })), "");
  assert.deepEqual(sent, [["/__cdeck/app/enter", "POST", '{"code":"Ab-cd"}']]);
  const wrong = { ok: false, status: 403, json: async () => ({ error: "That code is not open." }) };
  assert.equal(await enter("x", answers(wrong)), "That code is not open.");
  const page = { ok: false, status: 502, json: () => Promise.reject(new Error("no JSON")) };
  assert.equal(await enter("x", answers(page)), "It answered 502.");
  const nobody = () => Promise.reject(new TypeError("Load failed"));
  assert.equal(await enter("x", nobody), "The cdeck daemon is not answering.");
});

test("the page opens at its own address once the code was right, and Safari on a phone is told what comes first", async (t) => {
  const nodes = {};
  for (const id of ["first", "form", "code", "note"]) nodes[id] = new FakeNode("div");
  nodes.code.value = "abcd";
  let reloads = 0;
  const world = {
    document: { getElementById: (id) => nodes[id] },
    navigator: { userAgent: "Mozilla/5.0 (iPhone)", standalone: false },
    location: { reload: () => (reloads += 1) },
  };
  start(world);
  assert.equal(nodes.first.hidden, false);
  let answer = { ok: false, json: async () => ({ error: "no" }) };
  t.mock.method(globalThis, "fetch", async () => answer);
  nodes.form.dispatch("submit", { preventDefault() {} });
  await settled();
  assert.deepEqual([nodes.note.textContent, reloads], ["no", 0]);
  answer = { ok: true };
  nodes.form.dispatch("submit", { preventDefault() {} });
  await settled();
  assert.deepEqual([nodes.note.textContent, reloads], ["", 1]);

  assert.ok(isTabOnIos({ userAgent: "Macintosh", maxTouchPoints: 5 }), "an iPad calls itself a Mac");
  assert.ok(!isTabOnIos({ userAgent: "Macintosh", maxTouchPoints: 0 }));
  assert.ok(!isTabOnIos({ userAgent: "iPhone", standalone: true }), "it is on the Home Screen");
  assert.ok(!isTabOnIos({ userAgent: "Linux; Android 17" }));
});

test("why a browser cannot be told says what to do about it", () => {
  const { browser } = browserWith();
  assert.equal(whyNot(browser), "");
  assert.match(whyNot({ ...browser, isSecureContext: false }), /cdeck setup phone/u);
  const bare = { isSecureContext: true, navigator: { userAgent: "iPhone" } };
  assert.match(whyNot(bare), /Home Screen/u);
  assert.match(whyNot({ ...bare, navigator: { userAgent: "Android" } }), /takes no notices/u);
  assert.match(whyNot(browserWith({ permission: "denied" }).browser), /settings/u);
});

test("turning notices on asks first and gives the daemon this browser's address for the daemon's key", async () => {
  assert.deepEqual([...keyBytes(KEY)], [4, 250, 255, 1]);
  const { browser, did } = browserWith();
  const { api, calls } = apiWith();
  await turnOn(api, { key: KEY, finished: false }, browser);
  assert.deepEqual(did, ["ask", REGISTER, "subscribe true 4,250,255,1"]);
  assert.deepEqual(calls, [PUT(false)]);

  const refused = browserWith({ answer: "denied" });
  const none = apiWith();
  await assert.rejects(turnOn(none.api, { key: KEY, finished: true }, refused.browser), /not allowed/u);
  assert.deepEqual([refused.did, none.calls], [["ask"], []]);

  const same = browserWith({ held: [4, 250, 255, 1] });
  await turnOn(apiWith().api, { key: KEY, finished: true }, same.browser);
  assert.deepEqual(same.did, ["ask", REGISTER], "the address it has serves");
  const other = browserWith({ held: [9, 9] });
  await turnOn(apiWith().api, { key: KEY, finished: true }, other.browser);
  assert.deepEqual(other.did.slice(2), ["unsubscribe", "subscribe true 4,250,255,1"]);
});

test("turning them off tells the daemon and gives the address up", async () => {
  const { browser, did } = browserWith({ held: [1] });
  const { api, calls } = apiWith();
  await turnOff(api, browser);
  assert.deepEqual([calls, did], [["DELETE /devices/notices"], [REGISTER, "unsubscribe"]]);
});

test("when the app opens, the browser and the daemon agree again on whether it is told", async () => {
  const run = async (me, options) => {
    const world = browserWith({ permission: "granted", ...options });
    const { api, calls } = apiWith({ key: KEY, devices: [{ name: "Mac" }, me] });
    const [opened, open] = noted();
    await keepUp(api, open, world.browser);
    return { ...world, calls, opened };
  };
  const lost = await run({ me: true, notices: true, finished: true }, {});
  assert.deepEqual(lost.calls, ["GET /devices", PUT(true)]);
  const held = [4, 250, 255, 1];
  const fine = await run({ me: true, notices: true, finished: true }, { held });
  assert.deepEqual(fine.calls, ["GET /devices"]);
  const off = await run({ me: true, notices: false, finished: false }, { held });
  assert.deepEqual([off.calls, off.did.at(-1)], [["GET /devices"], "unsubscribe"]);
  const never = await run({ me: true, notices: true }, { permission: "default" });
  assert.deepEqual([never.calls, never.did], [[], []], "nobody is asked without a click");

  fine.tapped({ to: "#session/m1/s1" });
  fine.tapped({ to: "https://evil.example" });
  fine.tapped(null);
  assert.deepEqual(fine.opened, ["#session/m1/s1"]);
});

/** The worker as a browser runs it; `opens` are the addresses of the pages that are open. */
async function worker() {
  const listeners = {};
  const [did, note] = noted();
  const pages = [];
  const opens = (url) => {
    pages.push({ url, postMessage: ({ to }) => note(`${url} shows ${to}`), focus: () => note("focus") });
  };
  const scope = {
    addEventListener: (kind, listener) => (listeners[kind] = listener),
    clients: { matchAll: async () => pages, openWindow: async (url) => note(`open ${url}`) },
    registration: { showNotification: async (title, { body, tag, data }) => note([title, body, tag, data.to]) },
  };
  Object.defineProperty(globalThis, "self", { value: scope, configurable: true });
  await import("../rust/assets/app/worker.js");
  const wake = async (kind, event) => {
    let work;
    listeners[kind]({ ...event, waitUntil: (promise) => (work = promise) });
    await work;
  };
  return { did, wake, opens };
}

test("the worker shows each notice, also one that it cannot read, and a tap opens its place", async () => {
  const { did, wake, opens } = await worker();
  const said = { key: "ask/1", title: "shop on lab asks", body: "Drop it?", to: "#session/m1/s1" };
  await wake("push", { data: { json: () => said } });
  await wake("push", { data: null });
  assert.deepEqual(did, [
    ["shop on lab asks", "Drop it?", "ask/1", "#session/m1/s1"],
    ["cdeck", "A team needs you.", "cdeck", "#sessions"],
  ]);
  const tap = { notification: { data: { to: "#session/m1/s1" }, close() {} } };
  await wake("notificationclick", tap);
  assert.equal(did.at(-1), "open /__cdeck/app#session/m1/s1");

  const page = "https://deck.example.net/__cdeck/app#stats";
  opens("https://deck.example.net/other");
  opens(page);
  await wake("notificationclick", tap);
  assert.deepEqual(did.slice(3), [`${page} shows #session/m1/s1`, "focus"]);
});

const PHONE = { name: "iPhone", seen_ms: NOW - 60_000, notices: true, finished: false, fault: null };
const THIS = { name: "Mac", seen_ms: NOW, me: true, notices: false, finished: false, fault: null };

test("settings lists the devices, and signing one out asks first and names it", async () => {
  const world = daemon();
  Object.assign(world.answers, {
    "devices": { devices: [PHONE, THIS], key: KEY, front: null },
    "setup/shims": { installed: false },
    "setup/editor": { editors: [] },
    "setup/listen": { listen: "local" },
  });
  const [questions, ask] = noted();
  const { app, main } = boot(world, {
    hash: "#settings",
    confirm: (question) => {
      ask(question);
      return true;
    },
  });
  await app.start();
  await settled();
  const text = read(main);
  assert.match(text, /Phones and notices/u);
  assert.match(text, /iPhone 1 ?m.* questions, failures Sign out Mac \(this one\)/u);
  buttonNamed(main, "Sign out").click();
  await settled();
  assert.match(questions[0], /^Sign iPhone out\?/u);
  const [out] = world.writes();
  assert.deepEqual([out.method, out.path], ["DELETE", "devices/iPhone"]);
});

test("the button tells this browser, and what stands in the way is said beside it", async () => {
  const draw = (me, options) => {
    const { api, calls } = apiWith();
    const world = browserWith(options);
    const [rereads, reread] = noted();
    const actions = { api, confirm: () => true, readDevices: async () => reread(1) };
    const part = createDevices(actions, world.browser);
    const node = part.render({ devices: me ? [me] : [], key: KEY }, NOW);
    return { node, calls, rereads };
  };
  const on = draw({ ...THIS }, {});
  assert.ok(read(on.node).includes(FINISHED));
  buttonNamed(on.node, "Tell me here when a team needs me").click();
  await settled();
  await settled();
  assert.deepEqual([on.calls, on.rereads.length], [[PUT(true)], 1]);

  const no = draw(null, { answer: "denied" });
  buttonNamed(no.node, "Tell me here when a team needs me").click();
  await settled();
  assert.match(read(no.node), /not allowed to show notices/u);

  const told = draw({ ...THIS, notices: true, finished: true, fault: "403" }, { held: [1], permission: "granted" });
  assert.match(read(told.node), /did not arrive here: 403/u);
  buttonNamed(told.node, "Stop telling me here").click();
  await settled();
  await settled();
  assert.deepEqual(told.calls, ["DELETE /devices/notices"]);
});

test("quiet hours go with this browser's own clock, and are set right when that has moved", async () => {
  const nightly = { from: 22 * 60, to: 7 * 60, offset: clockOffset() };
  const me = { ...THIS, notices: true, finished: false, quiet: { ...nightly, offset: nightly.offset - 60 } };
  const { browser } = browserWith({ held: [...keyBytes(KEY)], permission: "granted" });
  const { api, calls } = apiWith({ key: KEY, devices: [me] });
  await keepUp(api, () => {}, browser);
  assert.deepEqual(calls, ["GET /devices", PUT(false, nightly)]);
  calls.length = 0;
  me.quiet = nightly;
  await keepUp(api, () => {}, browser);
  assert.deepEqual(calls, ["GET /devices"], "it is right as it is");

  const part = createDevices({ api, confirm: () => true, readDevices: async () => {} }, browser);
  const node = part.render({ devices: [me], key: KEY }, NOW);
  assert.match(read(node), /questions, failures; quiet from 22:00 to 07:00/u);
});

test("a sign is told with the first key and not with every one", async () => {
  const listeners = {};
  const page = { addEventListener: (kind, listener) => (listeners[kind] = listener) };
  const [posts, note] = noted();
  const api = {
    post: async (path, body) => {
      note([path, body.at]);
      throw new Error("the daemon is not there");
    },
  };
  let now = 0;
  tellSigns(api, page, () => now);
  assert.deepEqual(posts, [], "an open page is nobody");
  for (const [kind, at] of [["keydown", 0], ["pointerdown", 29_999], ["wheel", 30_000]]) {
    now = at;
    listeners[kind]();
  }
  assert.deepEqual(posts, [["/inbox/here", "console"], ["/inbox/here", "console"]]);
});
