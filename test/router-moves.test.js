// The watch on sessions moved to an account in another organization: said once
// per move, with whether it worked and how many thinking blocks were dropped,
// and counted in `router status`.

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { crossOrgMoves } from "../src/router-commands.js";
import { createLedger } from "../src/router/ledger.js";
import { createMoveWatch } from "../src/router/moves.js";
import { droppedThinking, readWholeUsage } from "../src/router/sse.js";

const ORGS = {
  gramini: { id: "o-work", name: "Hoomanely Inc" },
  hoomanely: { id: "o-work", name: "Hoomanely Inc" },
  max: { id: "o-me", name: "personal" },
};

const watch = () => createMoveWatch({ orgOf: (name) => ORGS[name] ?? null });

describe("the move watch", () => {
  it("marks nothing while a session stays in its own organization, rotation inside it included", () => {
    const moves = watch();
    assert.deepEqual(moves.note({ session: "gramini", account: "gramini", status: 200 }), {
      crossOrg: false,
      moved: false,
    });
    assert.deepEqual(moves.note({ session: "gramini", account: "hoomanely", status: 200 }), {
      crossOrg: false,
      moved: false,
    });
  });

  it("marks the first request in another organization as the move, and every one there as across", () => {
    const moves = watch();
    moves.note({ session: "gramini", account: "gramini", status: 200 });
    assert.deepEqual(moves.note({ session: "gramini", account: "max", status: 200, dropped: 2 }), {
      crossOrg: true,
      moved: true,
    });
    assert.deepEqual(moves.note({ session: "gramini", account: "max", status: 200 }), { crossOrg: true, moved: false });
  });

  it("marks a failed move as a move too, so it is counted and announced", () => {
    const moves = watch();
    const seen = moves.note({ session: "gramini", account: "max", status: 400, error: "invalid_request_error: x" });
    assert.deepEqual(seen, { crossOrg: true, moved: true });
  });

  it("marks the next move away again, after the session came back", () => {
    const moves = watch();
    assert.equal(moves.note({ session: "gramini", account: "max", status: 200 }).moved, true);
    assert.equal(moves.note({ session: "gramini", account: "gramini", status: 200 }).moved, false);
    assert.equal(moves.note({ session: "gramini", account: "max", status: 200 }).moved, true);
  });

  it("knows nothing about an account it cannot place", () => {
    const moves = watch();
    assert.deepEqual(moves.note({ session: "claude", account: "max", status: 200 }), { crossOrg: false, moved: false });
    assert.deepEqual(moves.note({ session: null, account: "max", status: 200 }), { crossOrg: false, moved: false });
  });
});

describe("what Anthropic dropped, and the tally", () => {
  it("counts the thinking blocks a reply says were dropped, streamed or whole", () => {
    const message = {
      input_transformations: [
        { type: "thinking_dropped", path: "messages.1.content.0", reason: "organization_binding_mismatch" },
        { type: "something_else" },
      ],
    };
    assert.equal(droppedThinking(message), 1);
    assert.equal(droppedThinking({}), 0);
    assert.equal(readWholeUsage(JSON.stringify({ model: "m", usage: {}, ...message })).dropped, 1);
  });

  it("survives the ledger: the marks a move sets are kept on its row, and absent where unset", () => {
    const ledger = createLedger();
    ledger.record({ at: 1, status: 200, moved: true, crossOrg: true, dropped: 2, commandCheck: true, unchecked: true });
    ledger.record({ at: 2, status: 200 });
    const [plain, move] = ledger.recent(2);
    assert.deepEqual(
      [move.moved, move.crossOrg, move.dropped, move.commandCheck, move.unchecked],
      [true, true, 2, true, true],
    );
    assert.equal(Object.hasOwn(plain, "moved"), false);
    assert.equal(crossOrgMoves(ledger.recent(2)).worked, 1);
  });

  it("counts moves that worked and failed from the ledger, and keeps the last", () => {
    const entries = [
      { at: 1, crossOrg: true, moved: true, status: 200, session: "gramini", account: "max" },
      { at: 2, crossOrg: true, status: 200 },
      { at: 3, crossOrg: true, moved: true, status: 400, session: "hoomanely", account: "max" },
    ];
    const moves = crossOrgMoves(entries);
    assert.equal(moves.worked, 1);
    assert.equal(moves.failed, 1);
    assert.equal(moves.last.at, 3);
    assert.equal(crossOrgMoves([]).last, null);
  });
});
