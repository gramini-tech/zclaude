// The one form for every kind of question (session/ask.rs): each field kind, a permission that
// starts on Deny when it cannot be undone, answers in words that never read as leave when they are
// not, the first answer winning, and a choice the team made without you.

import assert from "node:assert/strict";
import test from "node:test";

import {
  answerText,
  askCard,
  assumedRow,
  createAnswerer,
  fieldControl,
  formAnswer,
  waitText,
} from "../rust/assets/app/asks.js";
import { buttonNamed, read } from "./console-dom.js";
import { installFakeDocument, NOW, settled } from "./console-world.js";

installFakeDocument();

const ctx = { session: "s", api: {} };
const answerOf = () => {
  const sent = [];
  const answer = async (value) => {
    sent.push(value);
    return { ok: true };
  };
  return { sent, answer };
};
const permit = (extra = {}) => ({
  id: "p",
  title: "Write to the disk?",
  want: {
    kind: "permit",
    grants: [
      { label: "Allow once", what: "dd", scope: "once" },
      { label: "Allow this session", what: "dd", scope: "session" },
    ],
  },
  undoable: false,
  stops: "all",
  ...extra,
});
const tones = (node) =>
  Object.fromEntries(node.byTag("BUTTON").map((button) => [button.textContent, button.className]));

test("asks: a permission that cannot be undone starts on Deny unless a grant is recommended", () => {
  const of = (extra) => tones(askCard(permit(extra), { ctx, answer: answerOf().answer, now: NOW }).node);
  assert.deepEqual(of({}), { "Allow once": "btn", "Allow this session": "btn", Deny: "btn primary" });
  assert.equal(of({ recommended: { allow: 1 } })["Allow this session"], "btn primary");
  assert.equal(of({ recommended: { allow: 1 } }).Deny, "btn danger");
  assert.equal(of({ recommended: { deny: "no" } }).Deny, "btn primary");
  assert.equal(of({ undoable: true }).Deny, "btn danger", "what can be taken back does not start on refusal");
  assert.equal(of({ undoable: true })["Allow once"], "btn");
});

test("asks: leave is one of the grants offered, and nothing else reads as leave", () => {
  const ask = permit();
  assert.equal(answerText(ask, { allow: 1 }), "Allow this session");
  assert.equal(answerText(ask, { deny: "not now" }), "no: not now");
  assert.equal(answerText(ask, { deny: "" }), "no");
  for (const other of [{ allow: 2 }, { allow: -1 }, { allow: "0" }, { allow: true }, "yes", { ok: true }, null, {}]) {
    assert.equal(answerText(ask, other), "no", JSON.stringify(other));
  }
  const sent = answerOf();
  buttonNamed(askCard(ask, { ctx, answer: sent.answer, now: NOW }).node, "Deny").click();
  buttonNamed(askCard(ask, { ctx, answer: sent.answer, now: NOW }).node, "Allow this session").click();
  return settled().then(() => assert.deepEqual(sent.sent, [{ deny: "" }, { allow: 1 }]));
});

test("asks: every field kind is drawn, starts at what is recommended or now, and is read back as the daemon checks it", () => {
  const field = (key, is, extra = {}) => ({ key, label: key, is: { kind: is.kind, ...is }, ...extra });
  const fields = [
    field("t", { kind: "text", lines: 1 }, { required: true }),
    field("long", { kind: "text", lines: 4 }),
    field("n", { kind: "number", min: 1, max: 9 }, { now: 2 }),
    field("s", { kind: "switch" }),
    field("one", {
      kind: "choice",
      options: [
        { value: "a", label: "A" },
        { value: "b", label: "B" },
      ],
    }),
    field("many", {
      kind: "choice",
      many: true,
      options: [
        { value: "a", label: "A", help: "hint" },
        { value: "b", label: "B" },
      ],
    }),
    field("own", { kind: "choice", free: true, options: [{ value: "a", label: "A" }] }),
    field("d", { kind: "date" }),
    field("p", { kind: "path" }),
    field("k", { kind: "secret" }),
    field("z", { kind: "signature", say: "sign here" }),
  ];
  const controls = fields.map((one) => ({
    field: one,
    ...fieldControl(one, { many: ["b"], own: "mine" }[one.key] ?? one.now, one.key),
  }));
  const boxes = (key) => controls.find((one) => one.field.key === key).node.byTag("INPUT");
  assert.equal(controls[0].node.byTag("INPUT")[0].getAttribute("type"), "text");
  assert.equal(controls[1].node.byTag("TEXTAREA").length, 1);
  assert.equal(boxes("n")[0].getAttribute("type"), "number");
  assert.equal(boxes("n")[0].getAttribute("max"), "9");
  assert.equal(boxes("n")[0].value, "2");
  assert.equal(boxes("s")[0].getAttribute("type"), "checkbox");
  assert.deepEqual(
    boxes("one").map((box) => box.getAttribute("type")),
    ["radio", "radio"],
  );
  assert.deepEqual(
    boxes("many").map((box) => box.checked),
    [false, true],
  );
  assert.equal(boxes("own").at(-1).value, "mine", "a recommendation in one's own words is filled in");
  assert.equal(boxes("d")[0].getAttribute("type"), "date");
  assert.equal(boxes("k")[0].getAttribute("type"), "password");
  assert.match(read(controls.at(-1).node), /^z: sign here$/u);

  assert.deepEqual(formAnswer(controls), { missing: "t" });
  controls[0].node.byTag("INPUT")[0].value = " v1 ";
  boxes("k")[0].value = " spaced secret ";
  boxes("one")[1].checked = true;
  assert.deepEqual(formAnswer(controls), {
    value: { t: "v1", n: 2, s: false, one: "b", many: ["b"], own: "mine", k: " spaced secret " },
  });
});

test("asks: a text and a form send what is filled in, a missing required field is said, a kind from a newer version has no controls", async () => {
  const text = answerOf();
  const card = askCard(
    { id: "q", title: "Which clock?", want: { kind: "text" }, recommended: "UTC" },
    { ctx, answer: text.answer, now: NOW },
  );
  card.node.byTag("FORM")[0].dispatch("submit");
  await settled();
  assert.deepEqual(text.sent, ["UTC"]);
  const form = answerOf();
  const filled = askCard(
    {
      id: "f",
      title: "Settings",
      want: { kind: "form", fields: [{ key: "t", label: "Name", is: { kind: "text" }, required: true }] },
    },
    { ctx, answer: form.answer, now: NOW },
  );
  filled.node.byTag("FORM")[0].dispatch("submit");
  assert.match(read(filled.node), /Name is required\./u);
  assert.equal(form.sent.length, 0);
  const unknown = askCard(
    { id: "u", title: "?", want: { kind: "gesture", say: "wave" } },
    { ctx, answer: answerOf().answer, now: NOW },
  );
  assert.match(read(unknown.node), /wave Answer it where it was asked\./u);
  assert.equal(unknown.node.byTag("BUTTON").length, 0);
  const elsewhere = askCard(permit(), { ctx, answer: answerOf().answer, elsewhere: true, now: NOW });
  assert.equal(elsewhere.node.byTag("BUTTON").length, 0);
  assert.match(read(elsewhere.node), /Answer it in the window where this team runs\./u);
});

test("asks: how long it has waited comes from when it was asked, and is nothing when that is unknown", () => {
  assert.equal(waitText({ at_ms: NOW - 120_000 }, NOW), "asked 2 m ago");
  assert.equal(waitText({ at_ms: NOW - 120_000, until_ms: NOW + 3_600_000 }, NOW), "asked 2 m ago · expires in 1h 0m");
  assert.equal(waitText({}, NOW), "");
  const card = askCard(permit({ at_ms: NOW - 1000 }), { ctx, answer: answerOf().answer, now: NOW });
  assert.match(read(card.node), /stops the team · asked now/u);
  card.tick(NOW + 180_000);
  assert.match(read(card.node), /asked 3 m ago/u);
});

test("asks: a choice made without you is one line that opens onto the same question, answered again under that ask", async () => {
  const sent = [];
  const ask = { id: "u1", title: "Stamps in UTC?", want: { kind: "text" }, undoable: true, stops: "all" };
  const answer = async (which, value) => {
    sent.push([which.id, value]);
    return { ok: true };
  };
  const row = assumedRow({ ask, value: "UTC" }, { ctx, answer });
  assert.equal(row.tagName, "DETAILS");
  assert.equal(row.byTag("SUMMARY")[0].textContent, "▲ assumed: Stamps in UTC? → UTC · change");
  assert.match(read(row), /stops nothing/u, "nothing waits on a choice already made");
  const box = row.byTag("TEXTAREA")[0];
  assert.equal(box.value, "UTC");
  box.value = "local";
  row.byTag("FORM")[0].dispatch("submit");
  await settled();
  assert.deepEqual(sent, [["u1", "local"]]);
});

test("asks: a repeat of one answer goes under one order id, another value under another, and a 409 says who was first", async () => {
  const orders = [];
  let refuse = null;
  const api = {
    post: async (path, body) => {
      orders.push(body);
      if (refuse) throw refuse;
      return { taken: false };
    },
  };
  const first = { by: { is: "owner", at: "terminal" }, value: "keep" };
  const answerer = createAnswerer(api, async () => first);
  const ask = { id: "a", want: { kind: "text" } };
  assert.deepEqual(await answerer("s", ask, "keep"), { ok: true, queued: true });
  await answerer("s", ask, "keep");
  await answerer("s", ask, "drop");
  assert.equal(orders[0].id, orders[1].id);
  assert.notEqual(orders[0].id, orders[2].id);
  assert.deepEqual([orders[0].do, orders[0].ask, orders[0].at], ["answer", "a", "console"]);
  refuse = Object.assign(new Error("a was already answered"), { status: 409 });
  assert.deepEqual(await answerer("s", ask, "drop"), {
    ok: false,
    error: "Already answered by you, at the terminal: keep.",
  });
  refuse = Object.assign(new Error("gone"), { status: 0 });
  assert.match((await answerer("s", ask, "drop")).error, /not answering/u);
});
