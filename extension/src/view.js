// What the items show, kept in memory: the last answer of each read, and which of them an
// announcement has made stale. A refresh asks the daemon for the stale ones only, since listing
// the profiles costs it a Keychain read per account, and the common announcement (a new ranking)
// moves nothing but the numbers and the count of sessions per account.
//
// Pure: no VS Code. The reads are handed in.

"use strict";

/** Every part of the view, by the name `READS` in calls.js gives its read. */
const PARTS = Object.freeze(["profiles", "usage", "use", "sessions", "machines", "router", "fleet", "roles", "mode"]);

/** What each kind of announcement can have changed. A kind not listed here may have changed anything. */
const CHANGED_BY = new Map([
  // A routed request, about one a second while work flows: the usage it moves arrives as its own event.
  ["request", []],
  ["ranking", ["usage", "sessions", "router"]],
  ["use", ["use"]],
  ["pin", ["use"]],
  ["shims", ["use"]],
  ["mode", ["mode"]],
  // A session opened, moved or ended, or said to be in another state: the teams and their questions.
  ["session", ["sessions", "machines"]],
  // Another machine came, went, or has a team that changed.
  ["machine", ["machines"]],
  ["router", ["router"]],
  // A machine asks to join, or this one is on its way in.
  ["fleet", ["fleet"]],
  ["roles", ["roles", "profiles"]],
  ["profiles", ["profiles", "usage"]],
]);

/** What of a ranking the profiles list shows too (who is signed out, locked or sitting out), as one string to compare. */
function standingOf(event) {
  const accounts = (event.accounts ?? []).map(({ windows: _windows, sessions: _sessions, ...rest }) => rest);
  return JSON.stringify([accounts, event.sittingOut ?? []]);
}

class View {
  /**
   * @param {Record<string, (options: {force: boolean}) => Promise<any>>} reads one per part
   */
  constructor(reads) {
    this.reads = reads;
    this.values = {};
    this.stale = new Set(PARTS);
    this.standing = null;
    this.force = false;
    /** The refresh in flight; a second caller waits for it, and it runs on until nothing is stale. */
    this.running = null;
  }

  /** Mark what `event` can have changed; false when that is nothing shown. */
  heard(event) {
    const changed = CHANGED_BY.get(event?.kind) ?? PARTS;
    for (const part of changed) this.stale.add(part);
    if (event?.kind === "ranking") {
      const standing = standingOf(event);
      if (standing !== this.standing) this.stale.add("profiles");
      this.standing = standing;
    }
    return this.stale.size > 0;
  }

  /** Everything is to be read again: after a write, a lost connection, or the Refresh command, which also looks usage up again. */
  forget({ force = false } = {}) {
    for (const part of PARTS) this.stale.add(part);
    this.force ||= force;
  }

  /** The values, once every stale part has been read. A read that fails leaves its part stale and rejects. */
  async current() {
    this.running ??= this.catchUp().finally(() => {
      this.running = null;
    });
    await this.running;
    return this.values;
  }

  async catchUp() {
    while (this.stale.size > 0) {
      const parts = [...this.stale];
      const { force } = this;
      this.stale.clear();
      this.force = false;
      const settled = await Promise.allSettled(parts.map((part) => this.reads[part]({ force })));
      const values = { ...this.values };
      let failed = null;
      for (const [at, one] of settled.entries()) {
        if (one.status === "fulfilled") values[parts[at]] = one.value;
        else {
          this.stale.add(parts[at]);
          failed ??= one.reason;
        }
      }
      this.values = values;
      if (failed) throw failed;
    }
  }
}

module.exports = { CHANGED_BY, PARTS, View };
