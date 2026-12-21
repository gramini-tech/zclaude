# Legacy

`node/` is the Node.js zclaude, the version that shipped until 0.6.7 (git tag `node-0.6.7`). The Rust zclaude in
`rust/` replaced it in 0.7.0 and reads every file it wrote.

It stays for one job: the compatibility goldens under `rust/goldens/` are recorded by running Node's own writers
(`rust/goldens/*-writers.mjs` import `legacy/node/src`), and `rust/src/sync/interop_tests.rs` runs Node's sync round
over a vault the Rust version wrote. Nothing here is built, linted or released. Its dependencies install with
`npm --prefix legacy/node install` (the golden writers and the interop test need them), and its own tests run with
`npm --prefix legacy/node test` if a golden ever needs re-recording.
