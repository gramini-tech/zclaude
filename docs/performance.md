# Performance, and the gates every change passes

cdeck sits in the path of every Claude Code request on a machine, so it has to cost nothing you can notice. This
page lists what was measured, what produces those numbers, and the checks that keep them.

## Measured

`rust/bench/gate10.py` starts a fake Anthropic API that streams a reply in chunks, starts the release daemon on a
scratch home pointed at it, and compares requests through the daemon with requests made directly. Measured on an
Apple-silicon MacBook Pro, 2 Jan 2027, with other work running on it:

| Measure                                                 | Budget     | Result                          |
| ------------------------------------------------------- | ---------- | ------------------------------- |
| Added latency to the first byte, median                 | 1 ms       | 0.161 ms                        |
| Added latency to the first byte, 99th percentile        | 5 ms       | 0.714 ms                        |
| Resident memory, just started                           | 15 MB      | 16.1 MB, over its budget        |
| Resident memory, once it has settled                    |            | 27 MB                           |
| Resident memory, 20 replies streaming at once           | 40 MB      | 30.6 MB                         |
| CPU while idle (30 s window)                            | about zero | 0.02 s                          |
| Start to listening                                      | 50 ms      | 11.6 ms                         |
| Release binary                                          | 13.5 MB    | 18.7 MB, over its budget        |
| Release binary, static for Linux                        | 18 MB      | 25.2 MB, over its budget        |
| Release binary for Windows                              | 21.5 MB    | 32.3 MB, over its budget        |
| A session's worker, from the order to its first request | 60 ms      | 45.1 ms                         |
| A session's worker, idle                                | 25 MB      | 20.2 MB                         |
| A session's worker, while a reply streams               | 40 MB      | 21.5 MB                         |
| A session's worker, threads while 20 commands run       | 20         | 6                               |
| What a tool call costs beside its command, median       | 25 ms      | 24.5 ms                         |

Once a day the daemon reads the public list of models and prices, some seven megabytes. It is read as it comes in, one model at a time, and under 1 MB of what
it holds stays in use; the rest of the 27 MB is room that the system's allocator keeps for what comes next.

The worker is measured with empty settings: hooks of yours that run when a session starts add their own time. So does the
handover guard in a project that has a `tmp/HANDOVER.md`. The first session after an install takes 75 ms more, once, to
unpack the built-in skills.

For comparison, the Node router cdeck replaced held about 155 MB resident.

## What produces those numbers

- **Async Rust end to end.** One tokio runtime, hyper for the server, reqwest on rustls for upstream. A streamed
  reply is forwarded frame by frame as it arrives; nothing re-buffers it. The tap that reads usage from the stream
  keeps a few counters and at most the one event that straddles two chunks, never the reply.
- **What waits holds no thread.** A session waits for models, commands, hooks, MCP servers and people, often for many of
  them at once. All of that is awaited. What reads the disk or computes goes to the blocking pool in one short piece,
  through `model/pool.rs` and nowhere else. The log is written at once, and synced off the runtime before a request goes
  out or a tool runs: one sync serves all that was written by then, and `Request::new` cannot be called without the proof
  of it. A whole session with a worker, 24 commands and 24 calls of a server runs on one thread beside one pool thread.
- **Nothing on the request path touches disk or spawns a process.** Each account's access token is held in memory
  and refilled when its login changes, so a routed turn never reads a file or runs `security`. The account order is
  a snapshot swapped in whole; a request reads it under a short lock and never waits on a re-rank.
- **No polling.** The daemon re-ranks only when something changes: a file event (FSEvents on macOS, inotify on
  Linux), a timer set for the next window reset, a penalty, or a wake from sleep. The full list is in
  [ranking.md](ranking.md). Idle, it does no work at all.
- **Clients are told, not asked.** The CLI, the VS Code extension and the web console read one HTTP API.
  `/__cdeck/api/events` is a server-sent event stream: each open client holds one idle connection and one parked
  task, the daemon writes an 11-byte keepalive every 15 seconds, and a change costs one small JSON message per
  client. Nothing re-reads state on a timer.
- **Quota readings are throttled.** Every response's quota headers are read, but `usage.json` is rewritten only when
  a window moves by a point or 30 seconds have passed, and the write happens off the request path.
- **Shared settings cost microseconds.** Profiles share one global settings file and history through links; the
  check that a profile is in step is a few `stat` calls (about 75 µs at launch). The daemon's watcher folds a change
  made inside one profile back into the global file and pushes it to the rest within about 150 ms of the last write.
- **A long past is not read for a short answer.** Of a session only the events that are shown are read whole; of those before them it is read where the session stands. So the last 120 events of 100,000 take
  15 ms. The inbox has the posts of a conversation by their places in its books, and a search parses only the lines that hold the words: 150,000 posts in 25 ms. Two tests hold both under 60 ms
  (`every_answer_to_the_browser_deck_is_there_within_60_ms`, `a_part_of_a_hundred_thousand_events_is_there_within_60_ms`; with `--release -- --ignored`).
- **A small binary.** The release profile builds for size, with fat link-time optimisation, one codegen unit and
  stripped symbols. The request path (hyper, h2, http, tokio, rustls) is built a step faster, and serde_json at full
  speed, because a whole conversation passes through it. The console's files and the provider table are carried packed,
  and TLS's own cipher library does the rest of the encryption too. 1.2 MB of it is the built-in
  skills (26 Dec 2026); for Windows the same code is larger, by the way it handles errors. A search uses
  the plain `regex` engine with the tables that code needs: ripgrep's own crates cost another 0.5 MB.

## The gates

### At every commit

A pre-commit hook judges only the staged paths, in about 30 seconds, and runs no tests:

- rustfmt on staged Rust files, and clippy with warnings as errors on the crate. The crate denies `unsafe` code and
  warns (as errors) on `unwrap`, `expect`, `panic`, unchecked indexing, stray printing, `dbg!`, `todo!`,
  `unimplemented!` and reference-counted clones that hide their cost, on top of clippy's pedantic set. Tests may
  unwrap and index.
- `scripts/one-test-binary.sh`: the whole application has exactly one test binary (the library's), no doctests and
  no separate integration-test targets, so a test run links once.
- `scripts/quality.py check`: complexity, size and structure. [big-code-analysis](https://github.com/dekobon/big-code-analysis)
  (the maintained successor of Mozilla's rust-code-analysis, whose last release is of January 2023) judges each function and
  file: cognitive and cyclomatic complexity, Halstead effort, arguments, exits, lines; the limits are in `rust/bca.toml`.
  [rustqual](https://crates.io/crates/rustqual) judges structure: a module that uses one above its layer, dead code,
  duplicates, structs and modules with several jobs, functions that both decide and call; the layers are in
  `rust/rustqual.toml`. A new or worse breach stops the commit. What was there when the gate came stands in
  `rust/quality.ledger`, one line a breach, and that file can only shrink: `scripts/quality.py less` strikes off what
  is fixed, no command adds a line, and a comment that switches a rule off in the source is refused. It takes 7 seconds.
- `scripts/async-core.py`: in the folders that serve or wait (`native`, `session`, `harness`, `router`, `house`), no
  blocking call: a sleep, a thread, a condition variable, a blocking channel or socket, a program run to its end, a
  runtime entered again. The few places where one is right (a process of its own, a lock at a log's opening) stand in the
  script with their number and reason; one more is a fault, and so is one less. It takes a second.
- eslint and prettier on staged JavaScript; the shell lint on staged shell scripts.

The tools, once: `cargo install --locked big-code-analysis-cli@2.7.0 rustqual@1.12.1`. Without them the commit is refused.

### At a push that touches them

`scripts/proofs.py` runs when a push changes a file with a proof in it or the crate with `unsafe` in it, in about a minute:

- [Kani](https://model-checking.github.io/kani/) proves the `#[kani::proof]` functions for every input: byte scanners that
  never read past the end or stand still, the reading of a DER signature, ranges, the calendar, the comparison of secrets.
- [Miri](https://github.com/rust-lang/miri) runs the test of `rust/win` as Windows would, on any machine, and finds
  undefined behaviour in its calls. The rest of the crate forbids `unsafe`, and Miri cannot run the C code of its
  cryptography, so it goes no further.

Text that is parsed or collected is too much for Kani; there a test tries every short input
(`nothing_typed_is_lost_whatever_it_is`). The script names the command that installs each tool, with its version. Both gates
have a `selftest` that plants a fault for each rule or tool and sees it caught; it runs when the gate itself changes.

### In every test and debug build

`pool::holds_its_thread()` stands in what reads whole logs or settings and in what runs a program to its end. Called from a
task of the runtime, it stops there and names the place. `native/tests/stall.rs` runs a session on two threads where each
wait ends only after both have had a turn, so a wait that holds one never ends, whatever else the machine is doing.

### Before a release

1. **Tests chosen by impact.** A test runs when one of its inputs changed. Every new test is proven to bite: the
   change it guards is reverted on purpose and the test must fail.
2. **Compatibility goldens.** Files written by the previous (Node) cdeck, recorded from its own writers, are read
   and rewritten by the Rust code and compared byte for byte, so a machine can move either way and keep its
   profiles, settings, sync vault and logs.
3. **Gate 10**, the performance table above, re-measured when anything on the request path or the build profile
   changes.
4. **Gate 11**, a written review of every module: what it does, dead or duplicated code removed, every error path
   tested, every buffer bounded.
5. **A shadow run**: the new daemon beside the old one on real logins, comparing every routing decision. Account
   choice differs from the Node version on purpose (see [ranking.md](ranking.md)); everything else must match.
6. **The move, there and back.** `cdeck self install` and `cdeck self restore-home` run on a scratch home that the
   version before made, with a session open; a move that is cut short is finished by the next one.
   `former/adopt_tests.rs` holds the same in the tests.
