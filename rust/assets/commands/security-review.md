---
description: Look for holes that a change opens, and prove each one: /security-review [what].
argument-hint: "[files, a commit, a range or a branch]"
disable-model-invocation: true
---
# Security review

The words after the command say what to look at. Without them it is this branch against the one it
came from, with what is not committed.

1. Find where data comes in from somebody who is not trusted (requests, files, messages, names,
   headers, a model's own output, the database where others write to it), and follow it through the
   changed code to where it can do harm: a query, a shell, a path, a template, a deserialiser, an
   address that is fetched, a log, an answer to somebody else.
2. Look at who may do it: a check that is missing, made on the client, made for another object, or
   passed by before it is made; sessions, tokens and roles; what one customer can see of another's.
3. Look at secrets and keys, weak or home-made cryptography, predictable random numbers, new
   dependencies and their versions, defaults that are open, errors that tell too much.
4. For each suspicion write down the way in, step by step, with an input that does it. Try it where
   that is harmless and local. What has no way in is dropped, as is anything about missing limits on
   use, or tests and documents.
5. Have a child without your notes, `task` without paths, try to refute what is left.

Give what stands, the worst first: path:line, what an attacker does and gets, how sure you are, and
the repair. Say what you did not look at. Change nothing unless you are asked to.
