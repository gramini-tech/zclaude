---
description: Make a change simpler without changing what it does: /simplify [what].
argument-hint: "[files, a commit or a range]"
disable-model-invocation: true
---
# Simplify

The words after the command say what to look at. Without them it is what this session has changed,
else what git shows as not committed. Only that change and what it touches is in question.

1. Read it, and the code around it that already does something like it. Look for: a helper, type or
   dependency that is there and was written again; a case that cannot happen; an option, layer or
   parameter with one use; state that can be worked out; work done twice or in a loop that could be
   done once; a name that hides what the thing is; a comment that repeats the code.
2. For each: what goes, what takes its place, and why the behaviour stays the same. Drop what is only
   another taste.
3. Make the changes, the largest saving first. Run the tests that cover them, once, at the end. No
   test is changed to fit.
4. Say what became simpler, how many lines are gone, and what you found and left, with the reason. A
   fault that you met on the way is named and not mixed in.
