# cdeck

One command deck from which one person leads many teams on many machines, answers what they ask and trusts
what they report. Read [docs/deck.md](docs/deck.md) before you design anything here: every change names the line of it
that it serves.

- One crate, one binary, one test binary: `rust/`. `unsafe` only in `rust/win/`.
- The interface texts, goldens and docs change with the code that they describe, in the same commit.
- Model ids and provider lists are never written into code: they come from catalogues and `rust/assets/*.json`.
- The fleet shares its logins; a refresh token is used only by the machine that holds its claim (docs/fleet.md). Never write another program's
  credential store beyond the token of the moment in a cdeck profile.
- Ask what a harness, tool, surface or driver can do, never which one it is.
- Nothing here needs Node. The extension's and the console's JavaScript is checked and tested with what VS Code
  carries (`sh scripts/vscode-js.sh check|test`).
- The browser deck, a page, is closed and lives in a private repository. No file, test data or address of it comes in here. What it
  and the daemon agree on is here: `rust/proto`, `rust/goldens/told`, `rust/goldens/line`.
- The commit hook (`git config core.hooksPath .githooks`) holds the static rules.
  Tests run once, by impact, when a batch is finished.
- `rust/quality.ledger` lists the breaches that were there before the complexity gate, and only shrinks: in a function
  that you touch, fix its lines and run `python3 scripts/quality.py less`. Never raise a limit to pass.
- This repository is public. No private project, machine, account or usage figure goes into a tracked file.
