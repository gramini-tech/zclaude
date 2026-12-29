---
description: Write or tidy up the project's CLAUDE.md with what the code does not say by itself.
disable-model-invocation: true
---
# Init

Every session reads this file whole, so each line costs something in all of them. It earns its place
only if an agent would go wrong without it and could not see that in a minute from the code.

1. Read what is there: `CLAUDE.md`, `AGENTS.md`, `GEMINI.md`, `.github/copilot-instructions.md`,
   `.cursor/rules`, `.windsurfrules`, `.clinerules`, the README, the manifests, the scripts, the
   continuous integration and the hooks of git. Look at the last commits for what is usual.
2. Try each command that you mean to name. One that fails or that you have not run is not written.
3. Write at most 60 lines: how to build, test one thing, check and start; what differs from the usual
   in this language or framework; rules that a reader breaks without knowing; traps, with the reason;
   where the few places are that everything goes through. Leave out what the folders show, general
   advice, praise and history. Where `AGENTS.md` is the one the project keeps, that is the file, and
   `CLAUDE.md` holds `@AGENTS.md`.
4. A file that is there already is corrected, not replaced: name what is wrong or old in it, show the
   change, and keep what the user wrote.
5. Show the result, with the question that only the user can answer, if there is one.
