// The Roles page against a fake daemon: what it draws from `GET roles`, and each write it
// sends (method, path, body, CSRF header), with the mode's question and the daemon's refusals.

import assert from "node:assert/strict";
import test from "node:test";

import { MODE_TEXT, modeQuestion, moved, toggled, unassignedText } from "../rust/assets/app/pages/roles.js";
import { rolesText } from "../rust/assets/app/pages/profile-detail.js";
import { buttonNamed, read } from "./console-dom.js";
import { boot, daemon, installFakeDocument, settled, WORK } from "./console-world.js";

installFakeDocument();

const HEADERS = { "content-type": "application/json", "x-cdeck-csrf": "csrf-value" };
const ROLE_NAMES = ["master", "researcher", "coding", "documentation"];

const ROLES = {
  mode: "failover",
  modes: ["failover", "balance"],
  roles: ROLE_NAMES,
  inUse: true,
  agents: { Explore: "researcher", Plan: "researcher", "general-purpose": "coding", docs: "documentation" },
  ownAgents: { docs: "documentation" },
  kinds: [
    { kind: "research", for: "facts from outside", role: "researcher", tier: "T3", ownRole: false, ownTier: false },
    { kind: "planning", for: "what to do", role: "coding", tier: "T2", ownRole: true, ownTier: false },
  ],
  tiers: ["T1", "T2", "T3", "T4", "T5"],
  chain: ["work"],
  profiles: [
    { name: "work", provider: "anthropic", roles: ["master"], assigned: true, mainSession: true },
    { name: "side", provider: "anthropic", roles: [], assigned: false, mainSession: true },
    { name: "glm", provider: "zai", roles: ["coding"], assigned: true, mainSession: true },
    { name: "ml", provider: "local", roles: ["researcher"], assigned: true, mainSession: false },
  ],
};

function world() {
  const one = daemon();
  one.answers.roles = structuredClone(ROLES);
  return one;
}
const rowOf = (main, name) => main.byTag("tr").find((tr) => tr.byTag("td")[0]?.textContent === name);
const puts = (one) => one.writes().filter((call) => call.path === "roles");

test("the page draws the mode, a profile by role grid, the subagent map and the master order from one read", async () => {
  const one = world();
  const { app, main } = boot(one, { hash: "#roles" });
  await app.start();
  assert.deepEqual(one.reads(), ["/roles"]);
  const text = read(main);
  assert.match(text, /^Roles mode failover Mode one master does all of a session's work/u);
  assert.match(text, /Profiles .* Profile master researcher coding documentation/u);
  const work = rowOf(main, "work");
  assert.deepEqual(
    work.byTag("input").map((box) => box.checked),
    [true, false, false, false],
  );
  assert.match(read(rowOf(main, "side")), /none: acts as a master, as before roles/u);
  assert.match(read(rowOf(main, "glm")), /^glm$/u);
  assert.doesNotMatch(read(rowOf(main, "glm")), /none:/u);
  const ml = rowOf(main, "ml");
  assert.equal(ml.byTag("input")[0].disabled, true, "a local server is never a master");
  assert.equal(ml.byTag("input")[1].disabled, false);
  assert.match(text, /Subagents .* docs .* yours Remove my entry Explore .* built in general-purpose/u);
  assert.match(text, /Master order .* 1\. work Up Down Remove/u);
});

test("a role is toggled with one PUT of that profile's whole list, and a refusal is shown on its row", async () => {
  const one = world();
  one.answers["PUT roles"] = { ...ROLES };
  const { app, main } = boot(one, { hash: "#roles" });
  await app.start();
  const box = rowOf(main, "side").byTag("input")[2];
  box.checked = true;
  box.dispatch("change");
  await settled();
  const [put] = puts(one);
  assert.equal(put.method, "PUT");
  assert.deepEqual(put.body, { profiles: { side: ["coding"] } });
  assert.deepEqual(put.headers, HEADERS);
  assert.match(read(main), /side: roles saved\./u);

  one.refuse["PUT roles"] = [
    400,
    {
      error: '"glm" is a local model server, which never runs a main session, so it cannot be a master.',
      hint: "Give it researcher, coding or documentation.",
    },
  ];
  const off = rowOf(main, "glm").byTag("input")[2];
  off.checked = false;
  off.dispatch("change");
  await settled();
  assert.deepEqual(puts(one)[1].body, { profiles: { glm: [] } }, "the last role off sends none");
  assert.match(
    read(rowOf(main, "glm")),
    /which never runs a main session, so it cannot be a master\. Give it researcher, coding or documentation\./u,
  );
  assert.ok(
    main.byClass("notice").every((one) => !/never runs a main session/u.test(read(one))),
    "the refusal is beside the row, not repeated at the top",
  );
});

test("the mode changes after a question that says what changes, and not when declined or unchanged", async () => {
  const one = world();
  const asked = [];
  const { app, main } = boot(one, {
    hash: "#roles",
    confirm: (question) => {
      asked.push(question);
      return asked.length > 1;
    },
  });
  await app.start();
  buttonNamed(main, "Set mode").click();
  await settled();
  assert.deepEqual(asked, [], "the mode is already failover");
  const choice = main.byTag("select")[0];
  choice.value = "balance";
  choice.dispatch("change");
  buttonNamed(main, "Set mode").click();
  await settled();
  assert.deepEqual(asked, [modeQuestion("failover", "balance")]);
  assert.equal(puts(one).length, 0, "a no sends nothing");
  buttonNamed(main, "Set mode").click();
  await settled();
  assert.deepEqual(puts(one)[0].body, { mode: "balance" });
  assert.deepEqual(puts(one)[0].headers, HEADERS);
  assert.match(asked[0], /^Switch routing from failover to balance\? Now: the main agent stays on masters/u);
  assert.match(asked[0], /Before: one master does all of a session's work/u);
  assert.match(asked[0], /applies from the next request, in every running session\.$/u);
  assert.match(read(main), /Routing is balance\./u);
});

test("a subagent type goes to a role, an owner's entry is removed, a new type is added and a refused role is said", async () => {
  const one = world();
  const { app, main } = boot(one, { hash: "#roles" });
  await app.start();
  const plan = rowOf(main, "Plan").byTag("select")[0];
  plan.value = "coding";
  plan.dispatch("change");
  await settled();
  assert.deepEqual(puts(one)[0].body, { agents: { Plan: "coding" } });

  buttonNamed(rowOf(main, "docs"), "Remove my entry").click();
  await settled();
  assert.deepEqual(puts(one)[1].body, { agents: { docs: null } }, "null removes the owner's entry");
  assert.equal(
    buttonNamed(rowOf(main, "Plan"), "Remove my entry"),
    null,
    "a built-in entry has nothing of the owner's to remove",
  );

  const form = main.byTag("form")[0];
  form.byTag("input")[0].value = "  reviewer ";
  form.byTag("input")[0].dispatch("input");
  form.byTag("select")[0].value = "researcher";
  form.byTag("select")[0].dispatch("change");
  form.dispatch("submit");
  await settled();
  assert.deepEqual(puts(one)[2].body, { agents: { reviewer: "researcher" } });
  assert.deepEqual(puts(one)[2].headers, HEADERS);

  one.refuse["PUT roles"] = [400, { error: "chef is not a role (master, researcher, coding, documentation)." }];
  const again = main.byTag("form")[0];
  again.byTag("input")[0].value = "cook";
  again.byTag("input")[0].dispatch("input");
  again.dispatch("submit");
  await settled();
  assert.match(read(main), /chef is not a role \(master, researcher, coding, documentation\)\./u);
});

test("a kind of work goes to another role or starts at another model, and back to what is usual", async () => {
  const one = world();
  one.answers.roles.agents.research = "researcher";
  const { app, main } = boot(one, { hash: "#roles" });
  await app.start();
  const rows = main.byTag("tr").filter((tr) => tr.byTag("td")[0]?.textContent === "research");
  assert.equal(rows.length, 1, "a kind stands in its own table, not among the names");
  const [role, tier] = rows[0].byTag("select");
  assert.match(read(role), /researcher \(default\)/u);
  role.value = "coding";
  role.dispatch("change");
  await settled();
  assert.deepEqual(puts(one)[0].body, { agents: { research: "coding" } });
  const [, again] = rowOf(main, "research").byTag("select");
  again.value = "T2";
  again.dispatch("change");
  await settled();
  assert.deepEqual(puts(one)[1].body, { kindTiers: { research: "T2" } });
  const own = rowOf(main, "planning").byTag("select")[0];
  own.value = "";
  own.dispatch("change");
  await settled();
  assert.deepEqual(puts(one)[2].body, { agents: { planning: null } }, "null is what cdeck does by itself");
});

test("the master order moves a profile up and down, drops one and adds one that can run a session", async () => {
  const one = world();
  one.answers.roles.chain = ["work", "glm"];
  const { app, main } = boot(one, { hash: "#roles" });
  await app.start();
  buttonNamed(rowOf(main, "2. glm"), "Up").click();
  await settled();
  assert.deepEqual(puts(one)[0].body, { chain: ["glm", "work"] });
  assert.deepEqual(puts(one)[0].headers, HEADERS);
  buttonNamed(rowOf(main, "1. work"), "Down").click();
  await settled();
  assert.deepEqual(
    puts(one)[1].body,
    { chain: ["glm", "work"] },
    "the first row cannot move up, the last cannot move down",
  );
  buttonNamed(rowOf(main, "1. work"), "Remove").click();
  await settled();
  assert.deepEqual(puts(one)[2].body, { chain: ["glm"] });

  const picker = main.byTag("select").at(-1);
  assert.deepEqual(
    picker.children.map((option) => option.getAttribute("value")),
    ["", "side"],
    "only a profile that can run a session and is not in the order yet is offered",
  );
  picker.value = "side";
  picker.dispatch("change");
  main
    .byTag("button")
    .findLast((one) => one.textContent === "Add")
    .click();
  await settled();
  assert.deepEqual(puts(one).at(-1).body, { chain: ["work", "glm", "side"] });

  one.refuse["PUT roles"] = [404, { error: 'There is no profile named "gone".' }];
  buttonNamed(rowOf(main, "1. work"), "Up").click();
  buttonNamed(rowOf(main, "1. work"), "Remove").click();
  await settled();
  assert.match(read(main), /There is no profile named "gone"\./u);
});

test("the page re-reads on the roles event and says nothing is assigned when no profile has a role", async () => {
  const one = world();
  one.answers.roles.inUse = false;
  const { app, main } = boot(one, { hash: "#roles" });
  await app.start();
  assert.match(read(main), /No profile has a role yet, so routing behaves as before roles/u);
  one.answers.roles = { ...structuredClone(ROLES), mode: "balance" };
  await app.store.handle({ kind: "roles" });
  assert.match(read(main), /^Roles mode balance Mode the main agent stays on masters/u);
  assert.doesNotMatch(read(main), /No profile has a role yet/u);
  assert.equal(one.reads().length, 2);
});

test("a profile's page shows its roles, or what a profile with none does", async () => {
  const one = daemon();
  one.answers["profiles/work"] = { ...WORK, roles: ["master", "coding"], binding: { state: "bound" } };
  const { app, main } = boot(one, { hash: "#profile/work" });
  await app.start();
  assert.match(read(main), /Roles master, coding/u);
  assert.equal(rolesText({ provider: "anthropic", roles: [] }), unassignedText("anthropic"));
  assert.equal(rolesText({ provider: "zai" }), "none: an alternate where the route table sends it");
  assert.equal(rolesText({ provider: "local", roles: [] }), unassignedText("local"));
});

test("the helpers: a toggle adds or drops one role, a move stays inside the list, both modes are explained", () => {
  assert.deepEqual(
    toggled({ roles: ["master"] }, "coding").toSorted((a, b) => a.localeCompare(b)),
    ["coding", "master"],
  );
  assert.deepEqual(toggled({ roles: ["master"] }, "master"), []);
  assert.deepEqual(toggled({}, "coding"), ["coding"]);
  assert.deepEqual(moved(["a", "b", "c"], 1, -1), ["b", "a", "c"]);
  assert.deepEqual(moved(["a", "b", "c"], 0, -1), ["a", "b", "c"]);
  assert.deepEqual(moved(["a", "b", "c"], 2, 1), ["a", "b", "c"]);
  assert.deepEqual(Object.keys(MODE_TEXT), ["failover", "balance"]);
});
