# What cdeck took from others

The crates in `rust/Cargo.toml` come under their own licences, all of them permissive. This page is for text and code
that was adapted by hand.

## OpenCode

The sign-in flows in rust/src/accounts/oauth/ are adapted from OpenCode
(https://github.com/anomalyco/opencode), MIT License, Copyright (c) 2025 opencode.
Only the flows are taken: every client id and application name there is cdeck's own.
From the same project: the shape of Google's Interactions API in rust/src/providers/translate/google_interactions.rs with
its recorded exchanges (fixtures/interactions_*), and the reading of its plan's errors in
rust/src/providers/keyed/plan_limits.rs.

MIT License

Copyright (c) 2025 opencode

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Quotations in the built-in skills

The review skill quotes public mailing-list posts and talks (`arch-review/references/torvalds.md` in the pack), each
with its author and source. The words belong to their authors and are not under this project's licence.
