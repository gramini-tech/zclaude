# Reading a session: the log and the API

This page answers one question for somebody who writes another reader of cdeck's sessions: what is on disk, what the
daemon sends, and what each field means. The code is the authority: `rust/src/session/` for the log and
`rust/src/router/sessions/` for the API.

## On disk

A session is the folder `<home>/sessions/<id>/`, where `<home>` is `CDECK_HOME` or `~/.cdeck`.

| File           | What it is                                             |
| -------------- | ------------------------------------------------------ |
| `log.jsonl`    | one event a line, appended by the session's one worker |
| `writer.lock`  | locked while a writer is alive                         |
| `writer.pid`   | that writer's process id                               |
| `outside.lock` | locked by the process outside a session's container    |
| `place`        | `"terminal"` or `"editor"` while a person sits at it   |
| `wanted`       | somebody waits to sit at it: its idle worker lets go   |
| `piles/`       | large bytes by name; an event carries the name only    |

A session in a container has a second folder, `<home>/boxes/.rooms/<id>/`, which the container never gets: `room.json`
says what it was given when it was opened, and that counts, whatever the log or the project says later. What a project's
containers keep (their home folder and their cdeck's) is in `<home>/boxes/<the project's path with dashes>/`.

An id (session or pile) is 1 to 80 letters, digits, `-` or `_`. Ids that cdeck makes are 32 hex characters.

The writer is the session's worker, which the daemon starts, or the program that put Claude Code into a person's window.
`place` that outlives its writer means that the window was cut off: the daemon does not go on by itself then.

A line that does not end in a newline is unfinished: ignore it, because the next writer cuts it off and gives its
number to another event. Line n is event n. What a person said or decided, a model's reply and the first line are
synced to the disk before anything goes on; the rest is only out of the process.

## An event

```json
{
  "seq": 4,
  "at_ms": 1766660000000,
  "ms": 1200,
  "event": "ran",
  "call": "toolu_1",
  "how": "ok",
  "shown": [{ "kind": "text", "text": "ok" }]
}
```

`seq` counts from 1 without gaps, `at_ms` is milliseconds since 1970 in UTC, by the right time (see "The time" below), `ms` (absent on most) is how long a finished
piece of work took, and `event` names the kind. Every other key belongs to the kind. A field marked `?` below is left
out when it is empty. A reader keeps and passes on a kind or a field it does not know; new ones do not raise the
format number.

## The time

`rust/src/clock.rs` keeps it. A machine's clock may be wrong, and it is the machine's: cdeck reads it, asks how far it is off, and never sets it.

- The daemon asks when it starts, and a worker where the last answer is older than two hours. Both ask again after an hour, and within a minute of a sleep or of
  a change of the clock. Neither waits for the answer. A worker leaves the asking to the daemon for five minutes, so one process asks for all of them, and takes
  the answer from `<home>/clock.json`: `ahead`, `within` and `at`, in milliseconds.
- Four servers are asked at the same time (`rust/assets/time.json`, or `CDECK_TIME_SERVERS`). A question carries a random number and nothing about who asks. An answer
  counts when more than half of the answers, and at least two, can be true together; of these the surest is taken. An offset that is smaller than
  its own uncertainty is no offset.
- `time::now_ms` adds the offset. Every event, order, lease, stamp of a sync and deadline is that, in UTC. A file's time comes from the machine's clock and is
  corrected as it is read (`time::of_file`). Clippy refuses `SystemTime::now` and its like anywhere else.
- Each answer of the API has the right time in `x-cdeck-now`. A page or an editor whose own clock is more than two seconds off counts from that.
  A time zone is applied only where a person reads the time.
- Without an answer the machine's clock counts, and `cdeck router status`, the overview and `clock` in `GET overview` say that it was not checked.

## Kinds

| `event`    | Fields                                                                                                                      | Meaning                                                                                                                                                                                                                                                 |
| ---------- | --------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `opened`   | `format` (1), `version`, `id`, `parent?`, `root`, `moved_from?`, `machine`, `cwd`, `harness`, `profile?`, `tier?`, `image?`, `begun?`, `laid?` | always line 1, and only there. `root` is the session a person talks to. `begun` (`by`, `needs`): the main agent that started it, and what it asked for. `laid` (`did`, `failed?`): what the machine made in the folder before, and what it could not                                                                                                                                                                                  |
| `window`   | `system`, `tools` (piles), `carried?` (pile), `upto`                                                                        | a frozen prefix: every request until the next one starts with it. `carried` holds the messages taken over, up to event `upto`                                                                                                                           |
| `folded`   | `summary`                                                                                                                   | the conversation up to here was folded up, and the harness goes on with this in its place                                                                                                                                                               |
| `folding`  | `off?`                                                                                                                      | the conversation is being folded up, until the next `window`; `off`: nothing came of it                                                                                                                                                                 |
| `said`     | `id`, `by`, `content` (blocks)                                                                                              | something said to the model                                                                                                                                                                                                                             |
| `shown`    | `id`, `asked`, `blocks`                                                                                                     | the harness itself answered a line that began with `/`. No model reads it, and it is no item of the conversation                                                                                                                                        |
| `replied`  | `id`, `upto`, `parts`, `stop`, `request?`, `used?`                                                                           | a model's whole reply, logged before any of its calls starts. `upto` is the last event its request held. `used`: the `model` that wrote it and the provider's own count of tokens; logs of an older cdeck have none                                                                                                                                                 |
| `ran`      | `call`, `how`, `shown` (blocks), `full?` (pile), `touched?`                                                                 | a call's end. `shown` is what the model saw; `full` has all of it when that is a part                                                                                                                                                                   |
| `seen`     | `from`, `len`                                                                                                               | a byte range of another harness's own transcript; the API sends the event it stands for                                                                                                                                                                 |
| `asked`    | the fields of an ask, below                                                                                                 | somebody wants a value back                                                                                                                                                                                                                             |
| `answered` | `ask`, `by`, `value`, `assumed?`                                                                                            | `assumed`: the harness went on with its recommendation. A later `answered` for the same ask replaces it                                                                                                                                                 |
| `listed`   | `item`, `change`, `by?`, `heard?`                                                                                           | the list changed, see [tasks.md](tasks.md). `by` is whoever said it where it was not this session, `heard` the number of the event in the log of the child whose change it is                                                                           |
| `noted`    | `id`, `text`, `when?`                                                                                                       | something to remember                                                                                                                                                                                                                                   |
| `later`    | `id`, `due_ms`, `prompt`, `check?`, `every_ms?`, `again?`                                                                   | a wake to come; with `check`, that command runs every `every_ms` and the model wakes only when it exits 0. `again` has `every` (a time or a crontab line) and `until_ms`: it comes again and again                                                      |
| `rang`     | `text`, `files?`, `answers?`, `quotes?`, `card?`, `plan?`, `became?`                                                                                                            | a word to the person: by `ask` with `tell`, by `fleet` with `tell` to `owner`, and the files that `give` hands them, as blocks. Nobody waits for an answer. It goes to the phone, a `card` excepted |
| `woke`     | `later`, `late_ms`, `result`                                                                                                | `nothing`, `progress`, `done`, `blocked`, `needs_you` or `dropped` (called off)                                                                                                                                                                         |
| `rewound`  | `to`, `touched?`, `left?`                                                                                                   | go on from just before event `to`; `touched` were put back, `left` names what was not, with the reason                                                                                                                                                  |
| `told`     | `key`, `value`, `text`, `quoted?`                                                                                           | a fact the model was told. `quoted` is somebody else's text and is data only. A fired rule's `key` starts with `rule.`                                                                                                                                  |
| `set`      | `values` (an object)                                                                                                        | options set; Native and Claude Code take `tier` (T1 to T5), `effort` (`low`, `medium`, `high`, `xhigh`, `max`) and `mode` (`plan`, `ask`, `edits`, `auto`, `bypass`); Native alone `within` (minutes). What the harness refuses is told as `set.<option>`, and what was set before holds |
| `ended`    | `said` (ids), `how`                                                                                                         | a turn ended; `said` are the items it answered                                                                                                                                                                                                          |
| `closed`   | none                                                                                                                        | the session is over                                                                                                                                                                                                                                     |

A wake that is due is `said` by the harness with the wake's `id`, and `woke` says what came of it when that turn ends.
What was missed while the machine slept comes at once, in one turn. A stop calls the wakes of a session off.
A wake with a rhythm sets the one after it (`w1`, then `w1.2`) before it is said, so a crash between the two loses none.
It ends when it is dropped, when the session is stopped, or after 30 days. A crontab line is read in the machine's local time.
A turn that no account had room for sets a wake by itself, whose `id` starts with `room`; its `ended` holds the time in
`again_ms`.

### Shared values

| Type             | JSON                                                                                                                                                     |
| ---------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `by`             | `{"is":"owner","at":"terminal"}`, `{"is":"session","session":id}`, `{"is":"peer","machine":id,"session":id,"name":"den/1a2b3c4d","reply":true}` for the main agent of another session, or `{"is":"harness"}`                                                                  |
| part of a reply  | `{"type":"text","text"}`, `{"type":"thinking","thinking","signature"}`, `{"type":"redacted_thinking","data"}`, `{"type":"tool_use","id","name","input"}` |
| `stop`           | `calls`, `done`, `length`, `cut` (you stopped it), `paused`, `too_long`, `refused`, `empty`                                                              |
| `how` of `ran`   | `"ok"`, `{"failed":{"exit":2}}` (`exit` may be `null`), `{"denied":"why"}`, `"stopped"`, `"timed_out"`, `"unknown"` (its worker ended while it ran)      |
| `touched`        | a list of `{"path","before","after"}`; `before` and `after` are `"absent"`, `{"kept":pile}` or `"lost"`                                                  |
| `change`         | `{"do":"add","text","question?"}`, `{"do":"close","evidence":call,"level"}`, `{"do":"drop","owner_words"}`                                               |
| `level`          | `compiles`, `checked`, `ran`, `observed`, `released`, weakest first                                                                                      |
| `how` of `ended` | `"done"`, `"stopped"`, `"refused"`, `{"failed":{"what","next?","again_ms?"}}`                                                                            |

An ACP agent's session has these `key`s of `told`: `agent` (what it is and what its session offers), `agent.session` (the
session it keeps for this one), `plan` (a block of `steps`), `usage`, `notice`, `agent.update` (something it said that
this version does not know, whole) and `set.<option>` (an option that was not set, and why).

Native has these kinds of `key` of its own beside the facts about the place, the model and the project. `brief` is what
a child was given: `{"outcome","evidence","paths","kind?","role?","up_to?"}`, `up_to` being the strongest tier it may go on at. `check` in its log says how the command of an
item ended (`{"ran","ok"}`), each time that cdeck ran it. `child.<id>` in its parent's log says that it was started
(`{"outcome","kind","role","paths"}`), that it was told something more (`{"outcome"}`) or, with a value of `false`, that
nothing more is waited for. `unheard` names the children at work when the person says something. `rule.<id>` is a rule
that fired: its `value` is `{"wants":"change"|"leave","at":[paths]}`, and `cdeck rules` counts them.
`stage.<skill>` has the phases of a playbook that are done; the last one for a skill says where it stands. `area.<name>` is a rule file, or a rule of the project by
its path, that was told because its subject came up, with the `value` `"left out"` where this window goes without it;
`untold.<path>`, right after `window`, names a rule that this window goes without. `handed` is what an earlier
session left, told once a window, and `kept` what a turn left outside git. `goal` is what the person set with
`/goal` (`{"off":true}` once it is met, given up or cleared), `goal.round` a look at it that sent the model back to work, and
`forked` the session that this one is a copy of. Of the list, `list` is the news that the model had not heard, `list.shown` how far it has seen each item, `hand` what the
item that begins is held to, `late` that its time is over, `status` that nobody has said for a while how far it is, `question` the word about `ask` beside the first reply that only searched, `ready` and `undone` what sent the model back at the end of a turn, and `decide.<item>` what only the lead can decide.

A session of a stock Claude Code has `taught`, the project's rules and the list of its facts as they were handed to it at
the start, and the same `area.<path>` for a rule whose subject came up later.

The house of a project is a session too, with the harness `house` and an id made from the project's root. `GET sessions`
leaves it out. Every change it makes is a `ran` whose `touched` names the files, so that it can be undone. `house.did`
says what it did and why, `house.cursor` how far it has read, and `house.undone` what is not to be learned again.
`house.sort` is the person's yes to sorting the memory folder with the tokens given for it, `house.looked` what was
looked at (`{"seen","out","spent"}`), and `house.sorted` that it is done.

### What a hook is told by Native

Hooks are read from where Claude Code reads them: the settings files, plugins, and the heads of skills and roles. Native gives them Claude
Code's own fields and adds one: `owner_asked`, a list of what the person asked for in their
own words in this session (`branch` so far). A guard that lets something pass only on the person's word reads it there; it
is taken from what the person said, never from what the agent wrote. Claude Code does not send it.

| Moments | What a hook can do there |
| --- | --- |
| `PreToolUse`, `PermissionRequest` | allow, refuse, ask the person, change the input, add a word for the model |
| `PermissionDenied` | let the model try again (`retry`) |
| `PostToolUse`, `PostToolUseFailure`, `PostToolBatch` | add a word; the first can put other text in place of the output (`updatedToolOutput`) |
| `UserPromptSubmit`, `UserPromptExpansion` | refuse the prompt, or add to it |
| `Stop`, `SubagentStop`, `TaskCreated`, `TaskCompleted` | send the agent back with the reason |
| `PreCompact`, `PreModelSwitch`, `ConfigChange` | refuse it |
| `Elicitation`, `ElicitationResult` | answer a server's question in the person's place, or change the answer |
| `SessionStart`, `SubagentStart`, `PostCompact`, `PostModelSwitch`, `InstructionsLoaded`, `FileChanged`, `DirectoryAdded` | add a word |
| `SessionEnd`, `StopFailure`, `Interrupt`, `Notification` | hear of it; `idle_prompt` comes once the person has said nothing for a minute |

| `type` | What it is |
| --- | --- |
| `command` | a program, by a shell or by its `args`; `shell` names another one |
| `http` | an address that gets the fields; `allowedHttpHookUrls` and `httpHookAllowedEnvVars` in the settings bound it |
| `mcp_tool` | a tool of a connected server |
| `prompt`, `agent` | a question to a small model; an agent can also look at the files |

One hook may take ten minutes unless its `timeout` says otherwise; 30 seconds where the person waits (a prompt, an interrupt, a change of model) and for `prompt`,
60 for `agent`, 5 at the end of the session. `async` lets the session go on without it, `asyncRewake` wakes the model if it refuses later, and `once` runs it
once a session. A guard before a tool that cannot be run or takes too long refuses the call; with `onFailure: "continue"` it lets it through.
Variables that a hook writes into the file `CLAUDE_ENV_FILE` count for every later command of the session.

A changed settings file counts from the next request on. A hook hears of a changed file when it looks for it by name (`FileChanged` with the
name as `matcher`) or named it in `watchPaths`. `/hooks` lists what runs here and whose it is.

Native has no `Setup`, `CwdChanged` (`/cd` begins a new session), `WorktreeCreate`, `WorktreeRemove`, `MessageDisplay` or `TeammateIdle`, and passes over
`defer`, `initialUserMessage` and `terminalSequence`.

### What Native holds by itself

| When | What is looked at | Where a project sets it |
| --- | --- | --- |
| before a command | force push, new branches, work or history thrown away, hosted builds, places a credential may not go | `.cdeck/guard.toml`: `disable`, `[[ban]]` |
| before the first change to a program, and before a child that builds | whether product has [settled what is wanted](tasks.md#product-goes-first) | `.cdeck/guard.toml`: `disable = ["product"]` |
| before a build | a second build folder, room on the disk | `.cdeck/space.toml`: `[[build]]`, `min_free_gib` |
| before a test run | whether every test may run yet | `.cdeck/test_scope.toml`: `[[wide]]`, `[[allow]]` |
| before a commit, at the end of a turn | the change itself, by the rules that `cdeck slop` shows | the request: what it names may be there |
| at the end of a turn | what the session changed and git, or its remote, does not have | `.cdeck/project.toml`: `at_turn_end` below `[git]` |
| before a file is deleted | whether it is a plan: anything under `plans/` goes only with the person's yes | nowhere |
| at the end of a turn | a plan of this session that is not committed, in any project | `.gitignore`: a project that ignores `plans/` is not asked |
| when a session starts | the handover of the last one, and what is over its ceiling on the disk | `tmp/HANDOVER.md`; `.cdeck/space.toml` |
| before a commit | a file that the change makes too large or too long | `.cdeck/staged_check.toml`: `max_file_kib`, `big_file_allow`, `[file_lines]`, `exclude` |

`at_turn_end` is `report` (you are told what is left), `commit` (Native is sent back once to commit) or `push` (and to
push). Without it nothing is asked. A child leaves git to the session that started it.

All of this is part of the program: no Python is run for it, and none ships as a hook. Hooks of your own, in any
language, run beside it. One named `session_handover.py` or `push_reminder.py` says those two things in Native's place.

Some of these a person may allow: a file that others use, a data store, a login. The reason goes to the model first, since there is mostly another way. You are
asked when it makes the same call again, and until you answer nothing is done.

A finding has a rule's number, a file and a line. One that is certain holds the commit back until it is gone. One that may be
meant holds it back once; what is still there at the end of the turn goes on the session's list.

### A question about the code

`look` takes `{"ask": "…", "in": "folder"}` beside its reads and searches. A model of tier T4 then searches with `look` in a
conversation of its own, which no log keeps, and answers with paths and line numbers. Code reads those lines and shows
them: the small model's words never stand for the code.

| What | Bound |
| --- | --- |
| its searches | 24 replies, 150 seconds or 70,000 tokens, whichever comes first; then it has to answer. It is given up after 240 seconds |
| added to each place | 15 lines on both sides, and the file's imports as far as line 80 |
| shown for one call | 40 KB, in the order that it named them. What does not fit is named with its lines and not shown |
| what it may read | what the session may: each of its calls passes the same rules, hooks and fence |

`cdeck stats` lists what it cost as `question`. Where it has no answer, the call says why and the session searches for itself.
The first reply of a turn that does nothing but search, with `look` or a command, is told once that a question would do it.

In a turn that a wake began and that only looked, `later` without a `check` is refused once for each request: a
command can look at the same interval and costs nothing. Set again, the wake is taken as it is.

### What the model hears without asking

| It wants to know | It writes | What it costs until then |
| --- | --- | --- |
| when a command ends | `shell` with `background` | nothing |
| each line that a command prints | `shell` with `lines`: a log, `tail -f`, a build that is watched | nothing between two lines; lines that come close together are told at once |
| when something is so | `later` with `check` | one process at each interval |
| the time | `later` with `seconds`, or with `every` for each time | nothing |

`/loop 5m <what to do>` is a wake with a rhythm; without a time the model sets the next wake itself. A prompt may call up to six
skills, one after the other (`/one /two what to do`), and so may the prompt of a wake.

### Plan mode

Plan mode is led by the skill `plan`: it begins with the first request after the mode is set, whether or not anybody
names it. Nothing may be changed but files in the project's `plans/`, one for each plan (`plans/0007-<name>.md`). They
belong to the repository, since they are what shows which person asked for what, and who decided it. When the person agrees,
the plan is committed by itself before the first change. A child of a session that plans reads and answers, and follows no
phases.

### What a skill asks for

A skill is a folder with a `SKILL.md`, or a Markdown file in `commands/`: yours, the project's, a plugin's, or one in a folder that you
added to the session. Its text is filled in before a model reads it:

| In the text | Becomes |
| --- | --- |
| `$ARGUMENTS`, `$ARGUMENTS[0]`, `$0` | what was written after its name: all of it, or one word (what is in quotes is one). `\$0` stays as it is, and so does a price such as `$10` |
| `$name` | the word at the place that `arguments: [name, …]` in the head gives it |
| `${CLAUDE_SKILL_DIR}`, `_PROJECT_DIR`, `_SESSION_ID`, `_EFFORT`, `_PLUGIN_ROOT`, `_PLUGIN_DATA` | where its files, the project and the plugin's own data are, the session, and how hard it thinks |
| `` !`command` ``, or a block fenced with `` ```! `` | what the command prints. It is judged like a command of the model's, and has two minutes |

| In the head | What Native does with it |
| --- | --- |
| `allowed-tools`, `disallowed-tools` | rules, written as in the settings, that allow or refuse until the turn is over. A rule of yours that refuses or asks still counts |
| `model`, `effort` | another model, or another effort, until the turn is over. A model is taken by its class |
| `context: fork`, `agent` | a child does it, in that role. It may change files unless the role only looks |
| `hooks` | run beside yours from then on, for the session |
| `paths`, `when_to_use` | told to the model with what the skill is for |
| `disable-model-invocation`, `user-invocable: false` | only you call it; only the model does |

What a project's skill allows, and its commands and hooks, count once you trust the project. `disableSkillShellExecution` in the
settings leaves every command in a skill's text unrun.

### The phases of a skill

A skill with a `playbook.json` beside its `SKILL.md` goes by phases. The text of the next one is handed over when the exits of
the one before are met, and code looks at each exit:

| Exit | Met when |
| --- | --- |
| `read` | the named files were read |
| `list-was-read` | every file that the section names was read |
| `file` | the file is there, with its `headings` |
| `table` | the section has a table with a row, and no cell of it is empty |
| `asks` | the section's table has a row for each item on the list |
| `run` | the command ended well |
| `reader` | a fresh reader has answered |
| `verdict` | the line `Verdict: …` of the last fresh reader stands word for word in the section. One that begins with `falls` ends the work, unless a line `Ordered: "…"` quotes the person's own order to go on |
| `record` | the section quotes, with four words in a row, each message of four words or more that the person has sent since the skill began |

In the skill `plan` a verdict judges the plan as a whole: whether what it promises can come true at all, given what was
measured. A plan that falls is handed back with at least two other ways to the same goal.

### A rule of the project

`.cdeck/rules/<name>.md` holds one rule and `.cdeck/memory/<name>.md` one fact. The head is between two lines of `---`:

| Field         | Meaning                                                                                                                   |
| ------------- | ------------------------------------------------------------------------------------------------------------------------- |
| `description` | the rule or the fact in one line                                                                                          |
| `when`        | `edit <globs>`, `command <programs>`, or both with a bar between; globs alone mean `edit`. Without it a rule always holds |
| `replaces`    | the line of Native's own text that it stands in for, such as `work.4`                                                     |
| `sign`        | the exact text that a command or a new line which breaks the rule holds; code looks for it after each call                |
| `refuse`      | `yes`: what holds the `sign` is refused before it happens. Only you write this one                                        |
| `silent`      | `yes`: the text is told no more, since the `sign` is enough                                                               |
| `from`        | `you`, `failures` or `code`. What is from you is never rewritten or retired, only listed                                  |
| `since`       | the day it was written                                                                                                    |

`thinking` and `signature` are opaque: they go back to the provider that wrote them exactly as they came. What a reply
cost is not in the log. It is the row in `<home>/router/ledger/` whose `request` equals the reply's, with `usage`
(`input`, `output`, `cacheRead`, `cacheCreation`), `attempts`, `status`, `ms`, `model`, `tier` and `role`. `team` is the
session that asked, and `why` says what for where it was no turn of its own: `summary`, `claim check`, `command check`,
`goal check`, `aside` (a question on the side), `search` or `house`. There is one file a day (`YYYY-MM-DD.jsonl`, in UTC, by when the request started), kept for 90 days.

### Reading it right

`rewound` takes events back without removing them. The events that count are found from the end: take the last
`rewound`, keep it and all after it, drop the events numbered `to` or higher before it, and repeat on what is left.
A rewind of a rewind brings them in again. Cost is counted over all events, since they were paid for.

## Asks

```json
{
  "id": "a1",
  "from": "<session>",
  "title": "Publish it?",
  "why": [],
  "want": { "kind": "text" },
  "undoable": false,
  "stops": "all"
}
```

| Field                 | Meaning                                                                       |
| --------------------- | ----------------------------------------------------------------------------- |
| `id`, `from`, `title` | `from` is the session that asks; a child's ask reaches its root's inbox       |
| `about?`              | a ref to what it is about                                                     |
| `why?`                | blocks: what led to it                                                        |
| `want`                | `{"kind":"permit","grants"}`, `{"kind":"form","fields"}`, `{"kind":"text"}` or `{"kind":"run","command","folder","files","led_by_files?"}` |
| `recommended?`        | the team's own choice, as an answer                                           |
| `undoable`            | the team goes on with `recommended` and marks it `assumed`                    |
| `stops`               | `"all"`, `"nothing"` or `{"item":id}`: what stands still meanwhile            |
| `until_ms?`           | when it lapses                                                                |

A grant is `{"label","what","scope"}` with `scope` `"once"`, `"session"` or `{"project":{"root","until_ms?"}}`. A field
is `{"key","label","is","required","now?","help?"}`, where `is` is `{"kind":k}` with `k` one of `text` (`lines`),
`number` (`min?`, `max?`, `step?`), `switch`, `choice` (`options` of `{"value","label","help?","preview?"}`, `many`, `free?`),
`date` (`YYYY-MM-DD`), `path` and `secret`. A `label` and a `help` are Markdown; a `preview` shows what an option would look
like and is drawn as it stands, in a fixed width.

Answers: a permission takes `{"allow":n}` (the index of a grant) or `{"deny":"why"}`, and anything else refuses. A form
takes an object keyed by field `key`; `text` takes a string. A secret is logged as `{"given":true}`.

`run` is a command that wants the rights of root, for the person alone ([An agent's `sudo`](terminals.md#an-agents-sudo)). Each of its `files` is `{"path","text","sum"}`: a file that the command names and
that agents can write, as it was then. `led_by_files` names a program in it, such as `make`, that does what some file says. It takes `{"command":"…"}`, which asks anew for that command, or `{"deny":"why"}`.
`{"run":terminal}` says that it runs, and only the daemon gives that answer, for a terminal that it has opened.

## Blocks and refs

A block is what a session shows, as data. `kind` is one of:

| `kind`    | Fields                                                                                             |
| --------- | -------------------------------------------------------------------------------------------------- |
| `text`    | `text` (Markdown)                                                                                  |
| `code`    | `text`, `lang?`, `at?` (ref)                                                                       |
| `diff`    | `file` (ref), `before`, `after` (piles or `null`), `added`, `removed`                              |
| `table`   | `columns` of `{"label","unit?"}`, `rows` of cells: a number, a string, `{"text","link"}` or `null` |
| `measure` | `label`, `value`, `unit`, `of?`, `marks?` of `{"at","label"}`, `good` (`high`, `low`, `neither`)   |
| `series`  | `label`, `unit`, `points` of `[at_ms, value]`                                                      |
| `steps`   | `steps` of `{"label","state"}`: `waiting`, `running`, `done`, `failed`, `dropped`                  |
| `output`  | `pile`, `from`, `len`, `exit` (`null` while it runs)                                               |
| `image`   | `pile`, `alt`                                                                                      |
| `file`    | `file` (ref), `pile`, `len`: a file for the person, as it was when it was given                    |
| `group`   | `title`, `blocks`, `folded`                                                                        |

A `unit` is `count`, `percent`, `bytes`, `tokens`, `ms`, `usd` or any other string, written after the number. A block
of an unknown kind is shown by its `say` field. A ref says `to`: `file` (`path`, `line?`), `commit` (`hash`), `session`
(`session`), `event` (`session`, `seq`), `pile` (`pile`), `ask` (`ask`) or `url` (`url`).

## Piles

A pile whose content was known whole is named `h` and 32 hex characters of its SHA-256; one that a command writes as it
runs is named by a number (`#12` in what the model sees). Text over 16 KiB that is said to a session is kept as a pile
and cut in the log.

Numbers are never used twice in a session. An output (a numbered pile) goes 7 days after it was last written, and a
session goes with everything it holds 90 days after its last event. The records of the house stay. The daemon looks
when a session opens, at most every six hours; a session whose writer is alive is never taken.

## The API

The daemon serves `/__cdeck/api/` on loopback. `<home>/router/router.json` holds its `port` and `token`; send
`Authorization: Bearer <token>`. A page opened with `cdeck open` uses its cookie, and its writes need
`content-type: application/json` and `x-cdeck-csrf`. An error is `{"error","hint?"}` with 400, 401, 403, 404, 409, 500
or 502.

| Call                               | Body                                                                                                                                                                                                          | Answers                                                                                                                                                                                                                                                                                                                                                                                                                     |
| ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `GET machines`                     |                                                                                                                                                                                                               | `api` (the version of the link), `machines`: `id`, `label`, `me`, `up`, `leads`, `seen_ms`, `why`, `is` (`api`, `version`, `os`, `arch`, `cores`, `load`, `memory`, `disk`, `gpus`, `always_on`, `programs`, `harnesses`, `teams`, `room`: how many more teams it takes), and `most_room`, the id of the machine with the most of it. What a machine cannot tell is null; `is` of one that is away is what it last said, and each of its `teams` has `at` (`id`, `label`, `up`, `seen_ms`). `github`: the GitHub account that `gh` is signed in with there, and its organizations. `wrong`: what is wrong with the machine, each with `grade` (`info`, `warn`, `bad`), `text` and, where one of the looks shows more, `look`. `looks` (`id`, `name`, `icon`, `command`): commands that only read, for its terminal. `busy` of a GPU is its load in percent. `note` (`text`, `shared`): what the person says of that machine. `you` (`ms`, `at`): the last sign of the person at a surface, on any machine |
| `… at/{machine}/{path}`            | as there                                                                                                                                                                                                      | a call to another machine, by its id or label: everything under `sessions`, `harnesses`, `projects` and `stats`. 502 when it is not reached                                                                                                                                                                                                                                                                                 |
| `GET fleet` |  | `id`, `name`, `me`, `leader`, `machines`: how many, `version`, `waiting`: changes that the leader does not have yet, `knocks`: the machines that ask to join (`id`, `at`, `label`, `digits`, `at_ms`, `until_ms`), `joining` where this one asks (`fleet`, `host`, `digits`, `confirm`, `stage`: `asks`, `in` or `failed`, `why`), `fault`, `hindered`: why something of the store is not on this machine yet, `files`: the settings, skills and memory that the machines share (`wants` and `bytes`: what is on its way here, `hindered`: why one is not the same here, `beside`: versions that lost against another one, each with `name`, `file`, `of`, `at_ms`), `taken_out_of`, `copy` (`at`: `drive` or `cloud`, `called`, `email`, `address` of a browser deck, `kept_ms`, `fault`, `has_ended`) where it is kept at Google, `inbox_bytes`: what the chat takes of this machine's disk, `has_passphrase`, `signing`: the sign-in to Google that goes on, `known_outside`: what a removed machine still knows (`what`, `by`) |
| `POST fleet/join` | `name`, `at?`: a machine of that fleet | `host`: the machine that is asked; or `new`: nobody answered, and this machine's own fleet has the name; or `in`. 409 where this machine is with others already, or two fleets have the name |
| `POST fleet/confirm` | `yes`: the digits are the same there | `{}` |
| `POST fleet/knocks/{id}` | `accept` | `{}`; on any machine of the fleet |
| `POST fleet/add` | `member`, as `cdeck fleet key` prints it on that machine | the store for it, which `cdeck fleet take` reads there. The caller has to know whose key it is |
| `POST fleet/remove` | `name` | `removed`: that machine's label. Its key is never taken again |
| `POST fleet/leave` |  | `left`: the name, `told`: whether another machine wrote it down |
| `POST fleet/drive`, `POST fleet/cloud` | `step`: `start` (`passphrase?`, needed the first time; `anew?`: every sign-in before it ends; for `cloud` the `address?` of the browser deck, needed the first time), `code` (the address that a browser ended on elsewhere), `cancel`, `out` (`erase?`) | how the sign-in stands; its result is `signing.result` of `GET fleet`, with `left`: the place where the fleet was kept before. `out`: `was`, `fault`. 409 for `drive` while a browser deck keeps the fleet |
| `POST fleet/pick` | `step`: `start` (`address?` of a browser deck, else Google Drive), `code`, `cancel`, `take` (`fleet`, `passphrase`) | `start` ends with `fleets` (`id`, `name`, `version`, `can_be_picked`); `take`: `name`. 409 where this machine is with others |
| `POST fleet/note` | `machine`, `text`, `shared?` | `machine`, `note`; nothing given takes it away |
| `GET stats?days=N&session=id`      |                                                                                                                                                                                                               | `since_ms` and `blocks`: what was used, by whom, what for, who waited, and how the checks of children ended. `days` is 1 to 90 (7, and with `session` all that is kept), `session` one session with its children                                                                                                                                                                                                            |
| `GET harnesses`                    |                                                                                                                                                                                                               | `harnesses`: `id`, `state` (`ready` or `fault`), `can`, `options`                                                                                                                                                                                                                                                                                                                                                           |
| `PUT profiles/{name}/harness`      | `harness`: a name, or null for the usual one                                                                                                                                                                  | `name`, `harness`. `GET profiles/{name}` has `runs`: `on`, and what it `can` run on                                                                                                                                                                                                                                                                                                                                         |
| `POST sessions` | `id`, `ground` (below), `harness?` (`native`), `profile?`, `tier?`, `image?`, `set?` (options, as an order `set` takes them) | as `show`. The same id twice is one session: its options and its folder are then left as they are |
| `GET projects`                     |                                                                                                                                                                                                               | `projects`, one for each folder that a session was opened in, but for those made for one session alone: `path`, `home` (`~/…`), `within` (where in its repository) and `from` (`url` without a login, `branch`)                                                                                                                                                                                                                                                       |
| `GET folder?at=` | a whole path, or one from `~/` on | what is there, before anything is made: `folder`, `is` (`free`, `folder`, `git`, `shut`), `why?` nobody works there, `files?` that the first check-in would take, `out?` what it would leave out (`path`, `why`), `from?` its remote |
| `POST start` | as `POST sessions`, and `at`: a machine's id or label, or `any` for the one with the most room among those that can | as `show`; `at` (`id`, `label`) when it works on another machine, and `note`: what is only here and did not go along. See below |
| `GET sessions/{id}`                |                                                                                                                                                                                                               | `opened`, `now`, `can`, `place`, `live`, `account`, `options` (with the value each has now)                                                                                                                                                                                                                                                                                                                                            |
| `DELETE sessions/{id}`             |                                                                                                                                                                                                               | `removed`: the ids, its children with it. 409 while it works, waits or is open in a window                                                                                                                                                                                                                                                                                                                                  |
| `POST sessions/{id}/orders`        | `id`, `at`, `do` and its fields                                                                                                                                                                               | `{"taken":true}`; `false` when nobody took it within 10 s and it still waits                                                                                                                                                                                                                                                                                                                                                |
| `POST sessions/{id}/move`          | `id` of the new one, `at`, `to?`: a machine, `harness?`, `profile?`, `tier?`                                                                                                                                                    | the new session, as `show`; mode, effort and tier go along. The old one is stopped first when it is at work. On another machine also `at` and `note`, what git ignores and stayed ("To another machine", below)                                                                                                                                                                                                                                                                                                                 |
| `GET sessions/{id}/events?after=N` |                                                                                                                                                                                                               | a stream, below                                                                                                                                                                                                                                                                                                                                                                                                             |
| `GET sessions/{id}/ui?after=N` | | the same session in AG-UI, below |
| `POST sessions/{id}/ag-ui` | `RunAgentInput` of AG-UI 1.0, 32 MB at most | the standard's own call: one run as a stream, below |
| `GET sessions/{id}/messages?after=N&upto=M` | | `messages`: those of AG-UI that began after event N and not after event M |
| `GET sessions/{id}/piles/{pile}`   |                                                                                                                                                                                                               | the whole of it as it is on disk; `Range: bytes=a-b`, `a-` or `-n` gives 206. `?page` opens it as a page that is locked in, `?save=<name>` saves it as a file                                                                                                                                                                                                                                                                                                                                                |
| `POST sessions/{id}/piles`         | the bytes of a PDF or of a PNG, JPEG, GIF or WebP image, 3.7 MB at most                                                                                                                                                   | `pile`: name it in an `image` block of what is said next                                                                                                                                                                                                                                                                                                                                                                    |
| `GET sessions/{id}/commands`       |                                                                                                                                                                                                               | what can be called up in it as `/name`: `name`, `about`, and `takes`: what may follow the name                                                                                                                                                                                                                                                                                                                              |
| `GET sessions/{id}/files?like=T` | | `files`: at most 8 paths of the session's folder that fit what was typed, the best first. A folder ends in `/`; what git ignores is left out |
| `GET sessions/{id}/tree?at=F` | | `entries` of one folder of the session's, folders first: `name`, `kind` (`folder`, `file`, `link`, `other`), `size` of a file, `ignored` by git, and `out` for a link that leads out of the folder or nowhere. Such a link is never followed |
| `GET sessions/{id}/file?at=F` | | the bytes of a file, as a stream, `text/plain` for every text. `ETag` changes with the file, and `If-None-Match` saves a second copy. With `then=head` the file as the last commit has it |
| `GET sessions/{id}/changed` | | `files` that differ from the last commit, each with `path` and `git`: `M` changed, `A` added, `D` deleted, `?` new. `git` is false where there is no repository |
| `GET sessions/{id}/list?item=I`    |                                                                                                                                                                                                               | `rows`, the list in order, as `/list` shows it, `status` and `status_ms` being the latest word on how far it is; with `item` the `steps` of that one, each with `at_ms`, `by` and `said`; with `at=N` the list as event `N` left it, with `at=read` as the agent had it before its last answer                                                                                                                                                                                                                                                                                                     |

A session's worker holds one stream to the daemon for as long as it lives, `cdeck.Team/Work` in `rust/proto/cdeck.proto`, over gRPC on
the daemon's own port, or its socket in a container. Its ticket opens that stream for its own session alone. On it the daemon sends orders
and the worker says how far its log is, what came of each order, and what it wants of its children. When the stream breaks,
the worker dials again, says how things stand and asks anew for what nobody answered; an order or a child that arrives twice has
one effect. `places`, `mcp`, `code`, `fleet` and `GET stats?session=<its own id>` are the worker's calls beside it, and model calls go to the router
with the same ticket.

After an update a worker makes room for the new program: at once when its session is idle, else when the log holds all that it does, which for
Native is between two steps, or while a turn waits for its children, and for others the end of the turn. It looks every 20 seconds.
The next one goes on from the log. A worker with a command in the background keeps the old program until that ends, and one in a
container until its session is idle for ten minutes.

How machines find, trust and tell each other is in [fleet.md](fleet.md), and what goes over which line in [wire.md](wire.md).

### Where a session works

`ground` in `POST sessions` and `POST start` says it, by what it `is`:

| `is` | Its fields | What the machine does |
| --- | --- | --- |
| `none` | `called?` | makes a folder for this session alone, `~/cdeck/<called>-<8 letters>`. Such a session belongs to no project |
| `known` | `project`, `from?` (`url`, `branch`) | takes the folder, or clones it where it is missing. `POST start` also takes a project's name, and finds the machine that has it |
| `address` | `address` of a repository | takes the clone that the machine has, or makes one at `~/code/<name>` |
| `folder` | `folder`, `fresh?`, `repository?` (`owner`, `name`, `open?`) | makes the folder where it is not there; `fresh` refuses one that has something in it |

A folder of `none` and `folder` that is not under git gets there before the agent begins, so that its first change is one
that you can see: `git init`, and a first check-in of all files but those that look like a secret or hold a key, files over
50 MB, what tools make anew, and repositories of their own. Each of those goes into `.gitignore` and is named in `laid`. If git
does not take the folder, it stays as it was and the session does not begin. Then `repository` is made on GitHub by `gh`,
under the sign-in that it has on that machine, private unless `open`, and pushed to. Where that fails the session begins all the same, and
`laid.failed` has the reason and the command for another try. Refused are a whole home folder, folders of the system, those
that hold keys, and one inside another repository. When the session is removed, its own folder goes too if nothing came to
lie in it.

An agent that starts a session by `fleet` names a `project`, which may be an address, or a `folder`; it cannot ask for a repository on GitHub.

### To another machine

`POST sessions/{id}/move` with `to`, which `cdeck move <session> --to <machine>` sends, has a session go on elsewhere:

1. The other machine is asked first, while the session is still at work: whether it has the harness, the account and the container, and it fetches the project if it does not have it.
2. The session stops here.
3. What the remote does not have goes along as one git bundle: the commits that are not pushed, and one more with everything that is not committed. That one is made with a list of files of its own,
   so your folder and what you had chosen for a commit stay as they are. There it is taken apart again, and the changes lie in the folder uncommitted, on the same branch.
4. The new session, `moved_from` the old one, begins there with what you said, the open list and how it went last, and goes on by itself if the work was broken off.

It works in the folder that the machine has of the same project, if that has nothing of its own (it is clean, or as it was when this work left it), nobody works in it, and its branch holds no other commits.
Otherwise it gets a folder beside that, `<project>-<8 letters>`. What git ignores stays and is named in `note`; changes inside a submodule or another repository in the folder stay too. A folder that is not
under git, and one with an unfinished merge or rebase, are refused before anything stops. A project without a remote goes with its whole history.

If the other machine refuses at the third step or later, the old session is told why and goes on. If the line breaks there and nobody can say whether the new one began, the old one stands still and the answer says so.

### A new team on a machine

`POST start` finds the machine and the project on it: the clone of the same remote that it has already, or a new one at
the same place under the home folder, on the branch that is checked out here. A clone has half an hour, one at a time,
and is made beside its place until it is whole. It uses the git sign-in of the machine that clones. Only `https`,
`http`, `ssh`, `git` and `file` addresses are taken, and a login that is written into an address never leaves its
machine. A project without a remote stays where it is.

A machine lets a team start when it has 4 GB of memory for each that is at work, a tenth of its memory is free and
fewer others are starting than half its processors, two at least. A start is over once its worker says what it does. The only team always may, and so may the children of one that is at work. The rest
are `queued`, first come first served, with what they were told in their logs, so a restart loses none; `stop` takes one
out of the queue. `room` counts by the same rule, and by the load: one team for every two idle processors.

Heavy commands of Native (whole test suites, builds of everything, and what `heavy = ["make release"]` in the project's
`.cdeck/project.toml` names) run one at a time on a machine. One that waits says so in its output.

### Main agents of a fleet

Every main agent has `who`, `tell`, `note`, `recall` and `start` (`rust/assets/fleet.json`), whatever its harness. Native finds them as `fleet` with `more`. Claude Code, in a window or
without one, and agents over ACP get them from a server of tools, `cdeck-fleet`, which cdeck names to them for that one start; their own settings and lists of
servers stay as they are. That server is `cdeck mcp fleet`. It passes each call to the process that keeps the session's log, at the address in `CDECK_SEAT`,
and from there on all harnesses go the same way: `POST sessions/{id}/fleet` to the daemon, with the session's ticket, and words back. A child does not have it: only its lead speaks with others. No model is woken by news,
and an agent that uses none of it pays for one sentence in the text of `more`.

With its first request it is told which other machines there are: system, cores, memory, graphics cards and the person's rule for each, and that work for
another one goes to a main agent there and not over ssh. A machine that joins, leaves or changes is told later; what is free at the moment is not, `who` has
it. With that come the titles in `#memory` and what the person said in `#all` ([inbox.md](inbox.md#channels)); what is new there or was taken back is told with a later
request. The worker asks its daemon for all this at most every 20 seconds while it works, and every 10 minutes where the daemon does not answer.

`who` shows each machine with what is free on it now, the person's rule for it, and its main agents with their item in hand and last sign of life. An
agent is called by its machine and the first 8 letters of its session's id.

**Words to another one.** What `tell` writes lies in a file of the sender's machine (`fleet/letters/`) until the session it is for has it in its log. It goes over the
direct line, and again whenever that machine is back or 30 seconds have passed; its id makes a second one harmless. The reader is told by the harness
who wrote and whether an answer is wanted, ahead of the words, which are never shown as a person's. A letter that can never arrive is told to its writer.

`files` go along as they are at that moment, over the same line, each checked by its hash. They lie with the reader's session, in `given/<letter>/<n>/<name>`, and the letter
is handed over once all of them are there. A login or a key is never sent, and neither is a file that a rule of the person keeps from the sender.

**The answer comes by itself.** Where one was asked for (`reply`), the last words of the turn go back once nothing of it is open: no child at work, no wake
to come. They say how the turn ended and what the log shows of it: files changed, commands run. A turn that failed is told, and the answer stays owed; so
does one after which a command still runs. `answered.json` beside the log says how far the answers went.

**A new one.** `start` takes an outcome, the evidence for it, a brief, and what the work cannot do without: free memory of a graphics card, memory, disk, cores, a
system, programs, a machine by name. First what must hold, then in this order: the card's own memory before memory shared with the processor, a machine that
nobody else uses, room for one more, no other work there with the same need, more left over, less load, this machine. What a session at work asked for counts as
taken. Where none fits, the answer names what each lacks. The machine that is chosen looks once more before it begins, and the next one is asked if the
room is gone. The new session has the harness, tier, effort and mode of its starter, works in the project's clone there or in an
empty folder under `~/cdeck/`, and is nobody's child: its starter can write to it and not command it. Its last words come back as an answer.

`files` names files and folders of the starter's own folder that go along into the empty one: of a folder all but what its `.gitignore` leaves out, and never
a login. They go over the line between the two machines, each checked by its hash, and lie in place before the new session begins.

**Its questions go to its starter too.** What a session asks that another main agent started is on your deck and in the inbox as ever, and goes to that agent as a letter. The
first answer counts. The agent answers with `tell`: `question` names the ask, and `text` holds the answer. Your deck shows who gave it. `answered.json` keeps what was sent
there (`asked`), so that nothing is asked twice.

A request for leave is sent along only where it is for one single command, to run once, with nothing in it that looks like a secret. The starter gives leave with `allow` and the command in its exact words,
and only for what it may do itself: its own gate judges the command as one outside its folder. Where that gate would have to ask you, the leave is refused, since you have that question already.
Claude Code has no gate of cdeck's, so a session of it can answer questions and give no leave.

Some asks are yours alone, and no agent can answer them: what an MCP server wants to know, whether a project is trusted or is production, and one that went on with its
recommendation. Nothing that is asked leaves the fleet; the answer to an MCP server goes to that server.

### What is not done twice

Native answers a line that only checks (linters, type checkers, tests) from the log when every check in it has passed,
and since then no file of the project was changed, no other program ran, no child was at work and the person said
nothing. The result begins with "Not run:". The same line once more is run, since something outside the project may be
different. What follows an edit in `then` always runs. A read is answered the same way when this window holds the same
lines of the same file.

When a conversation is folded up, the next window gets the person's messages word for word, the model's summary, its own
words and a line for each thing it did (the last 30,000 bytes), what is open, and the last 20,000 tokens as they were.

### Commands

A line that begins with `/` and the name of something in `GET sessions/{id}/commands` is for the harness. Native answers
its own at once, also in the middle of a turn, with a `shown` that no model reads; a skill of yours with the same name
wins. `/btw` asks a model with the conversation as it stands and what runs at that moment, and leaves nothing in it. `/goal` is looked at whenever the
model has nothing left to do: `check <command>` by running the command, a goal in words by a small model that is given
what was run and what came of it, and not what the session's model says of itself. It sends the model back at most 25
times before a person has to say something. `/fork` makes a session of its own out of the log up to here. An unknown
name is answered with that; a path is a prompt.

`/recap` has a small model say in a sentence or two what the session is about, how far it is and what comes next. `/compact <what to keep>`
folds the conversation up and tells the summary what must stay in it. `/copy` puts the last reply on the clipboard of the terminal, `/copy 2`
the one before it; on the page you mark the text. Fifteen more are skills that come with
Native, among them `/init` (writes the project's instruction file, with commands that it has tried), `/simplify`, `/security-review`,
`/code-review` and `/loop`.

`!command` is the person's own command. It runs in the session's folder, outside the write fence and unjudged, since a person typed it. One with
`sudo` in it gets [a terminal](terminals.md#from-a-terminal-window), and `/terminal` opens one without a command. What it
prints is shown and is told to the model, which answers it. With `respondToBashCommands: false` in the settings it is told with the next
prompt instead. An agent cannot send one, and a harness that cannot do it (`can.runs`) refuses the order.

`@path` names a file or a folder of the session, `@path#5-10` some of its lines: they go along with the prompt. While you type a
name after `/` or `@`, the terminal and the page offer what fits; Tab or Enter takes the marked one.

`/add-dir <folder>` lets the session read and write in another folder from its next request on, and offers the skills and roles in
it; so do `cdeck run --add-dir` and `permissions.additionalDirectories` in the settings (which offers no skills). `/cd <folder>` goes on
with the conversation in another folder. That is a session of its own, since instructions, rules and trust belong to a folder.

### Servers of tools (MCP)

Native reads the `mcpServers` of Claude Code (`.claude.json`, for everything and for the project), of [plugins](#plugins), of the project's
`.mcp.json` once you trust it, and of cdeck's own list, `~/.cdeck/mcp.json`, which `cdeck setup mcp add` writes. That list is the same on every machine of the
fleet: a path below the home folder means the same on each, a program that cdeck fetched is fetched there too, and what `.claude.json` has for every project is put on it once. A window
of Claude Code gets the list by `--mcp-config` as it starts, without the agents on it, unless it was started with `--strict-mcp-config`. Files of other
programs are never written. `off` in its own list names, by project folder, the servers that `/mcp disable` has switched off.

| Field of an entry | What Native does with it |
| --- | --- |
| `command`, `args`, `env` | starts a program in the project's folder, with `CLAUDE_PROJECT_DIR` set |
| `url`, `headers`, `type` | speaks to an address; `"type": "sse"` is the way of 2024, which is also tried where an address takes no messages; `"type": "a2a"` is an agent (below) |
| `headersHelper` | a command that prints more headers as a JSON object; it has 10 seconds, and runs again when a server refuses them |
| `oauth` | `clientId`, `clientSecret`, `callbackPort`, `scopes`, `authServerMetadataUrl` of a client that is registered with the service |
| `timeout` | how long one call may take, in milliseconds; 10 minutes without it. Time that a person takes to answer does not count |

`${NAME}` and `${NAME:-otherwise}` are filled in from the environment. A server starts when something of it is used, and stops 10
minutes after the last use; what it offers is remembered, so nothing starts for a list. One that ended is started again, once.
It is spoken to by the version of 2026-07-28, else by those of 2025 and 2024.

**Signing in.** A server that refuses is asked whom it trusts, and `/mcp login <name>` shows the page to sign in on (PKCE; the client is
registered by itself where the service allows that). The login is kept in the fleet's store, so one sign-in serves all
your machines, and only a daemon renews it; a session's worker asks for the token of the moment and no surface is told one. Two sessions that find
a token out of date cause one renewal. When a server wants more rights, the next sign-in asks for them too. A login goes only to an `https` address or
to this machine, an answer that names another service is refused, and logins that Claude Code holds are neither read nor copied.

| The daemon is asked | With |
| --- | --- |
| `POST mcp/login` | `step`: `look`, `start` (`given?`), `code` (the address a browser ended on elsewhere), `cancel` or `logout`; and `url` |
| `POST sessions/{id}/mcp` | the same with the worker's ticket, and `token` (`refused?`, `scope?`) |

**Agents elsewhere (A2A).** An agent that speaks [A2A](https://a2a-protocol.org), version 1.0 or 0.3, goes on the same list by the address of its card:
`/mcp add dates https://agents.example/.well-known/agent-card.json`. Any other address of an agent needs `"type": "a2a"` in the file. It is then a server with one tool,
`ask`, so your leave, headers, `/mcp disable` and finding it hold as for the others. What it makes comes back as text, pictures and files. If it has a question, the
model gets it with the thread to go on in, and answers from what it knows or asks you. If it needs something that only you can give, it asks you. A task that is
stopped here is called off there; one that takes longer than a call goes on, and the model can look again. A key from `headers` or `headersHelper` goes to no
other host than that of the address you gave. For an agent on Google Cloud, `"headersHelper"` can print the header from `gcloud auth print-access-token`. An agent that wants you to sign in is added by the
address that it is spoken to at. Streams, push messages and the gRPC and REST forms of A2A are not used, and files are not sent to an agent.

**What else a server can do.** Its questions come to you as any question of the session: a form, or an address that is shown whole and
that only you open. Its prompts are commands, `/mcp__server__prompt`. `@server:address` in a prompt brings along what the
server shows there, and the model lists and reads such things as tools of that server. A sound or a file in a result is kept with the session.
Lists that change while it runs are learned anew. A server cannot ask for a model's answer (`sampling`).

**Servers that Native knows by name.** `/mcp add` in a session, or `cdeck setup mcp add`, lists them, and with a name puts that one on Native's own
list. Where it is a program, that is fetched into `~/.cdeck/programs` and compared with the checksum that this version of cdeck carries. Nothing is fetched or
asked unless a person adds it. `/mcp remove <name>` takes the server and the program away. An agent that looks for such a tool and has none is told
what you can add. The list is `rust/assets/programs.json`.

| Name | What it gives | Program |
| --- | --- | --- |
| `browser` | a browser without a window: pages, console, network, pictures; each session has its own | agent-browser, Apache-2.0 |
| `chrome` | the same in the Chrome that you have open, with every page that you are signed in to | agent-browser |
| `devtools` | Chrome's own DevTools: why a page is slow, what fills its memory, Lighthouse, CSS rules, log points | chrome-devtools-mcp, BSD-3-Clause; its counting of users is switched off |
| `desktop` | the windows of this machine: see, click, type; its counting of users is switched off | cua-driver, MIT |
| `microsoft-docs`, `aws-docs`, `cloudflare-docs`, `openai-docs` | the documentation of each, searched by its maker | none; no sign-in |
| `deepwiki` | questions about a public repository on GitHub | none; no sign-in |
| `linear`, `sentry`, `atlassian`, `notion` | your issues, errors and pages there | none; `/mcp login <name>` |

What a session asks such a service leaves the machine and goes to its maker.

Where a command does the job there is no server for it. For GitHub that is `gh` and for GitLab `glab`: they work inside the fence with your own login, and a
session pays for no tool descriptions. `/mcp add github` says so, and so does a search of the model. The programs around Chrome do need one: Chrome shuts each page
into a sandbox of its own, which does not start inside the fence, so it runs outside and each call to it passes the gate.

`devtools` is JavaScript and runs on the program of VS Code, or of an editor made from it, that is on the machine; nothing is installed for it. It needs Chrome.
For opening and using pages `browser` is lighter.

`chrome` does not ask for each site: whoever adds it lets the agent act as you wherever you are signed in. `desktop` needs, on macOS, Accessibility and
Screen Recording, which only you can allow. The skills `/ios` and `/android` drive a simulator, an emulator or a phone with what Xcode and Android's own tools
bring.

### Plugins

A plugin brings skills, commands, roles, hooks, servers, language servers and output styles together, in the form that Claude Code gave them. Native has those that
Claude Code installed, which it only reads, and those on its own list, `~/.cdeck/plugins/plugins.json`, which it fetches itself. What follows
`/plugin` in a session is what follows `cdeck setup plugin` in a terminal.

| You say | What happens |
| --- | --- |
| `add <owner/repo>` | the repository is fetched. A marketplace is put on the list, and its only plugin comes along; a plugin is there at once. `#name` after it takes a branch, a tag or a commit |
| `add <address>`, `add npm:<package>`, `add <folder>` | the same with another repository, a `.zip`, the `.json` of a marketplace, a package or a folder of yours |
| `add <name>@<marketplace>` | one plugin of a marketplace, with those that it needs from there |
| `find <words>`, `about <name>` | looks in the marketplaces that are here; shows all that a plugin brings and which of it Native does not use |
| `update [name]` | fetches it, or all, anew. Nothing is updated by itself |
| `enable`, `disable`, `remove <name>` | for one of Claude Code's, `disable` counts for Native alone |
| `set <name> <setting> <value>` | what the plugin asks for. In a terminal, without the value, it is asked for and a secret is not shown |

When a plugin comes, you see each command and address that it runs, before anything of it has run. It counts from the next request on, in every session
of the machine; sessions in a container get it to read. No code of a plugin runs while it is fetched, a package has to have the sum that its registry names, and a link that
leads out of its folder is left behind.

Whether one is on is said by the managed settings, then by you, then by `enabledPlugins` in the settings; one that you added is on unless it wants to begin off. `strictKnownMarketplaces`
and `blockedMarketplaces` bound where they may come from. A project that switches on a plugin which is not here fetches nothing: `/plugin` names it.

What you set is filled in for `${user_config.name}` in servers, skills and hooks with `args`; a hook that a shell runs reads it as `CLAUDE_PLUGIN_OPTION_NAME`. A
secret is kept from the text that a model reads. Native has no use for a plugin's themes, workflows, monitors and channels.

### Language servers

A plugin that names a language server switches it on, as in Claude Code: `/plugin add anthropics/claude-plugins-official`, then
`/plugin add rust-analyzer-lsp@claude-plugins-official`; there are such plugins for Go, C, Swift, Java, Python and others. The server itself is a program that you install;
where it is missing, `/plugin` says so. rust-analyzer also needs the sources of the standard library (`rustup component add rust-analyzer rust-src`): without
them it knows no `String` and overlooks errors. With one, Native tells the model two things that it would otherwise spend calls on:

| When | What it hears |
| --- | --- |
| `look` finds lines | what they are part of, as `[in impl Shop › sell]`, once for lines that follow each other |
| `edit` changes a file and no command follows | the errors that this file has now and did not have before, at most 10 |

Nobody waits for a server: a search gives it 300 ms and an edit 2.5 seconds, and one that starts, still reads the project or takes longer is passed over. The daemon runs one server
for each project and language, for all sessions of the machine, and ends it after ten minutes without a question. In a large Rust project one took
1.6 GB. It starts only in a project that you trust (the first session there asks, if you have not said so in Claude Code), and inside the fence that commands have. rust-analyzer runs without build scripts, macros of other crates and `cargo check`, so
that it does not hold up the commands of a session; `initializationOptions` in the plugin's entry changes that.

### PDFs and notebooks

`look` reads a PDF by its pages, 20 at a time, where `pdftotext` is on the machine; `from` and `to` are pages. Without it a PDF of at most 4 MB goes
to the model whole, which Claude's models can read; a provider that takes no PDFs gets its name only. On a Claude plan its program takes no file as
what came of a call, so it is stopped once it has the results and gets the file as its next message.

A notebook reads as its cells, each under a line `# %% [code] <id>`, with its outputs as lines that begin with `#> `. `edit` changes that text and writes a
notebook again: a cell that changed loses its outputs, which the answer says, and all others stay as they were.

### Programs with a screen

`sh` with `screen: true` starts a command in a terminal of 120 columns and 40 rows, for what draws or asks: an editor, a debugger, an installer. The
answer is the screen as text, with the cursor. `job` with `keys` types on: plain text, and named keys as `<enter>`, `<esc>`, `<c-c>`, `<down>` (`<lt>`
is the sign itself). A line that ends in `<enter>` passes the gate like any other command; single keys do not. The program ends with the session.

### Files for you

An agent hands you a file with `ask {give: ["report.html"], tell: "The comparison."}`: a report, a picture, a table, a program that it built. It is
kept with the session as it is at that moment, so it opens from any device that is signed in to the deck, wherever the session
works, and a later change of the file does not alter it. The line of `tell` goes to your phone.

### Words to you

`ask` with `tell`, and `fleet` with `tell` to `owner`, are the same thing: a word that you find in the [inbox](inbox.md), whatever else the agent does afterwards. Beside `files` it can carry
`answers` (the message of yours that it answers), `quotes` (passages with where they stand), `card` (a name: the next word with it takes its place, such as a table that fills), `paper` (a
document for your review, and as `kind` whether it is a plan, a report, a document or a text) and `became` (what it did with your comments on the last version). A card does not ring your phone.

A question says why the recommended answer is the recommended one (`because`). An agent that finds the answer by itself takes its question back with `withdraw`, and the inbox shows why.

The page of the session shows pictures, text and Markdown in place, and saves everything else. An `.html` opens in the log or in a tab of
its own. It may draw and run what is in it and nothing more: it has an origin of its own, so it cannot read the deck or act in your name, and it reaches no
network. So whatever it needs has to be in the one file. An editor over ACP gets a link to the file.

Such a page lives as long as its session, is open only to your own devices, and only while the machine is on. To show it to somebody else, save it and send it.

### Settings files

Native reads the settings where Claude Code does, the weakest first: `settings.json` of the person, of the project, `settings.local.json`, those given to
one session (`cdeck run --settings`), and those of whoever manages the machine (`managed-settings.json` and `managed-settings.d/*.json` in Claude
Code's folder for them). A project's count once it is trusted, except how long a window gets (`autoCompactWindow`, `modelSettings`), which you are not asked about. A changed file counts from the next request on. Beside permissions, hooks, `env` and what this
page names elsewhere:

| Setting | What it does | A project may set it |
| ------- | ------------ | -------------------- |
| `language` | the language it writes to you in | yes |
| `outputStyle` | `proactive`, `concise`, `explanatory`, `learning`, or the name of a file in `output-styles/` | yes |
| `claudeMdExcludes` | instruction files that are not read, as patterns | yes |
| `skillOverrides` | which skills are offered, by name | yes |
| `BASH_DEFAULT_TIMEOUT_MS`, `BASH_MAX_TIMEOUT_MS` in `env` | how long a command may take where the call does not say, and at most | yes |
| `MCP_TOOL_TIMEOUT` in `env` | the same for a tool of a server | yes |
| `deniedMcpServers`, `allowedMcpServers` | servers that are never started, or the only ones that are, by name, command or address | yes |
| `askUserQuestionTimeout` | after how long without an answer the work goes on with its own choice, such as `5m`; without it a question waits | no |

A refusal of `Read(...)` in `permissions.deny` holds for `look`, whose searches pass over those files without a word, and for a command that prints one by its name,
such as `cat .env` or `grep key .env`. It is no wall: a program that opens files itself is held by the fence alone. What one session was given (`--deny`,
`--settings`, `--mcp`) holds for its children too, but for its role and `--say`.

### Searches

`grep` in a command of Native's is a function of bash that leaves out `.git`, `.venv` and `node_modules`, unless the
search names one of them or says itself what to leave out.

### Auto mode

A small model looks at each call that goes further than the project, and is told what you have asked for. `autoMode` in your own settings
adds to what it goes by, in words: `environment` (what you trust), `allow`, `soft_deny` (unless you asked for it) and `hard_deny`. With
`classifyAllShell` it also sees every command that a rule allows and that does more than read. A project's settings cannot say any of this.

### In doubt

Native's text tells the model to look up what changes outside the project before it goes by what it remembers, and to run
what it found, since a page may be old too. Three checks hold that where it shows: a second call that a tool does not
know in that form with nothing looked up between (`08.3`), a dependency written at a version that no command and no page
named (`02.31`), and a last message that gives an address or a version which stands nowhere in the session.

### Children

A child is a session with a `parent`: `GET sessions` lists it, and you can read it, speak to it and stop it like any
other. Its parent's worker starts it, speaks to it, answers it and commands it over its own stream to the daemon, which runs it
in the parent's folder and container and lets no other session at it. When a turn of the child ends, the daemon says its
answer to the parent once, as a `said` with the id `<child>#<seq of ended>`: first what the child's log shows that it
changed and ran, then its last words, then what it chose without being told and what it still asks. The parent's turn
stays open until every child that it waits for has answered.

A task is for the child's model, a command for code. `tell` and `answer` are tasks. A `command` is carried out by the child's
process at the next safe point, and no model is asked for it:

| `do` | What happens at the child |
| --- | --- |
| `run` | a shell command, or a `/command` that needs no model. It passes the child's own gate and its hooks, as if the child had called it. `/btw`, `/recap` and `/goal` are refused: they are for the model |
| `set` | its `tier`, `effort` or `mode`, from its next request. A lead never gives a wider mode than it has itself, and other options stay yours |
| `compact` | its window begins anew with `keep`, the lead's own summary |
| `rewind` | to before the lead's last words, or to the event `to` |
| `stop`, `end` | it stops now, or ends |

What came of it is the answer to the lead's call. After 10 seconds the call ends with "not done yet", and the end of the command is
told with a later request; a lead that starts again before then learns that nobody saw how it ended.

What a child cannot decide it asks with `ask`. The question is on the deck like any other, and it is also said to the
parent, as a `said` with the id `<child>?<ask>`. The parent may answer it in words; the first answer counts, and the
child is told whose it was. A permission and anything secret are the user's alone: the parent is not told of them and
its answer is refused. What a child does after such an answer reaches the parent too, even when the child had ended.

A child works on the account of its kind of work. `kind` in its brief is one of the sixteen of [tasks.md](tasks.md#kinds-of-work), and each
belongs to a role that an account holds; `roles.json` may say another. `role` names a role that you wrote yourself, in `agents/`. In
balance mode its requests go to the accounts that hold the role, by the same order as a subagent of Claude Code, and
stay with the one that has its cache. Where nobody holds the role, in failover mode and for `T1` work it uses its
parent's account. An account paid by the token takes a child only where the session was started on it. Once roles are
given out, a profile without `master` serves no session of its own accord. `account` beside `opened` is the account that
answered the session's last request.

| In the head of a role | What a child with it has |
| --- | --- |
| `tools`, `disallowedTools` | these tools and no others, also where nothing is asked about; cdeck's own means, such as the list, stay |
| `model`, `effort`, `maxTurns` | the model's class and the effort where the lead names none; so many replies, the last of them for its answer |
| `skills` | their texts in its brief |
| `memory: user`, `project` or `local` | a folder of its own notes, from one session to the next. The first 200 lines of `MEMORY.md` there are in its brief |
| `mcpServers`, `hooks` | servers and hooks beside those of the session, a project's only once you trust it |
| `permissionMode` | a tighter mode than its lead's; never a looser one |
| `omitClaudeMd` | a start without your instructions and the project's |

`Explore`, `Plan` and `general-purpose`, which skills name, mean a child without a role. `agent` in the settings gives a role to each
session that you start yourself.

A child starts no children of its own, changes only the `paths` of its brief and never writes the project's git
repository. Rewinding the parent undoes what its children changed since then. No two children at work have a path in
common, and their parent's edits there are refused until they have answered; what its commands write is not held.

The daemon chooses the model of a child, by what is on record of such work here: `<home>/router/outcomes.jsonl` has one
line for each item, of a child or a lead, whose check was run, with its kind, its role, the time it took, the tiers it was worked on at and whether the check passed at each. Of
the tiers up to the parent's, a child with a `check` starts at the one with the lowest expected cost to a passed check.
That counts the price of a try, the time that somebody waits for it, and the stronger tries that follow a failure; the
last 30 tries of a kind at a tier are weighed against the record of its role, worth six tries, and that against a fixed belief worth as much. Without a check nobody would see a
failure, so the child starts at the tier of its kind. A `tier` that the parent names is taken, but none above its own.
The lead is told of `tier`, `up_to` and `why`.

When two or more children have changed files and no build or test has run since the last of them answered, the parent is
sent back once before its turn ends: each check saw its own part only.

What a child is given is the first item of its list, with its `check`: a command that has to succeed. The child's worker runs it when the child ends its turn and has done
something since the last time, for at most 15 minutes. A child whose check fails is told its output and goes on. When that does not
help, another attempt begins in the same session with the same paths: first on the model it has, which thinks harder, then a tier up, as far as
`up_to`. Each attempt starts with a clean window that has the item, its check with the last output and a line for each attempt before, and nothing of
the conversation ("Another attempt" in [tasks.md](tasks.md)). The answer to the parent says how the check ended last, whatever the child says itself. The
parent's gate has judged the command, as it does for one that the parent runs. A child with `paths` is also told what
the person said to its parent, the last 8,000 bytes of it.

`can` is `steer` (`at_next_tool`, `next_turn`), `rewind` (`talk_and_files`, `talk`, `only_there`, `no`), `asks`
(`all`, `{"some":words}`, `only_there`), `compact`, `runs` (a command of the person's), `wakes`, `commands` (it answers `/help` and what that lists
itself) and `gate` (`us`, `them`). Draw nothing that it says would
not work.

A message from the page can have files with it: `＋ File`, or an image or a PDF that is pasted or dropped. Each goes up at once to
`sessions/{id}/piles` as bytes (`application/octet-stream`). An image of more than 1 MB, or of a kind that no model takes, such as
HEIC, becomes a JPEG of at most 2,000 pixels first, since an image goes along with every later request. A Claude Code session that runs in a
terminal refuses files, because only typed keys reach it.

`now` is worked out from the log on each call: `state` (`idle`, `queued` with the number of teams `before` it, `working` with `calls`, `waiting`, `failed` with
`fault`, `closed`; a conversation that is being folded up is `working` with the call `compact`), `title`, `asks` (open
ones, each with `at_ms` and `words`, its `why` as plain text), `open`, `closed`, `item`, `assumed` (each `ask` with the `value` taken), `wakes_ms`, `status_ms` (since when its state and its
status are what they are), `at_ms` and `seq`.

Beside `now` stand the `account` that answered last, `takes` (what its model takes in besides words: `image`, `pdf`, `audio`, `video`; null where that is not known)
and `spent` (`usd`, `more`): what its requests come to at the list price of their models, whoever has paid for them, and a main agent's with those of its children on
that machine. `more` says that some were answered by a model without a list price, so it was more. Prices and what a model takes come from models.dev, which each daemon
asks once a day.

### Orders

`do` is `say` (`content`: blocks; the order's `id` becomes the item's), `answer` (`ask`, `value`), `stop`, `rewind`
(`to`), `set` (`values`), `compact` (`keep?`: what the summary must hold), `run` (`command`: the person's own, in Native) or `end`. `ran` (`command`, `exit`, `printed`), how a command ended that the person ran in a terminal for the session, comes from the daemon and from nobody else. An order counts when an event says so, and the same `id` twice has one
effect. A refusal is 409 (already answered, or the session has ended), 404 (no such ask) or 400 (a wrong value, or
something this harness cannot do).

An ask with `stops: all` is waited for by a call of the worker. When that worker ends, Native's next one waits on for a
question; a permission closes, and the command is judged again when the model repeats it. Claude Code and ACP agents
cannot take a question up again: theirs close.

### `events?after=N`

Server-sent events. First every event after number `N`, then each as it is written. A frame is `id: <seq>` and
`data: <the event's line>`, with `seen` replaced by what it stands for (it stays `seen` when the other record is
gone). Words of a reply on the way come as `event: live` with `{"item","text"}`, `{"item","thinking"}`, `{"item","call":{"id","name"}}` (a call begins),
`{"item","input":{"call","more"}}` (more of the JSON that it is called with) or
`{"item","again"}` (what came so far is void); they have no number, and the `replied` with that `id` brings them whole. The first words after a pause come at once, then those of
50 ms together. A `replied` has `used`, where the provider counted: `model`, `input` (neither read from its cache nor written to it), `cached`, `written`, `written_for_an_hour` and `output`, in tokens.
`: alive` comes every 15 s. After a cut, ask again with the last number you have (or send `Last-Event-ID`).

### `ui?after=N&most=M`

The session in [AG-UI 1.0](https://docs.ag-ui.com/spec/1.0), for whatever shows it, as server-sent events with an AG-UI event in each `data:`.
With `most`, a long session begins at its last `M` events, however small `N` is.
It opens with `RUN_STARTED`, a `MESSAGES_SNAPSHOT` of what came after event `N` and a `STATE_SNAPSHOT`, then goes on with what
happens. An older question that is open, or was answered since, is in that snapshot too. The number in `id:` is that of the last event of the log that was told.
Nothing of this is stored; `agui/tell.rs` makes it from the log, and the same log always gives the same messages.

After a cut, ask again from one before the last number you have, since what was told of that event may have been cut in the middle. The stream opens anew: forget
the run that was open, and join the snapshot onto what you hold. Its `metadata.cdeck.after` is `N`: your messages up to that event stay, those
of the snapshot take the place of the rest. `GET sessions/{id}/messages?after=N&upto=M` gives the messages of an earlier stretch.

| In the log | In AG-UI |
|---|---|
| `said` | a message: `user` for you, `user` with a `name` for another session, `system` for the harness |
| `replied` | text as the message `<id>`, thoughts as `<id>.thought`, then its calls. While it is written, each of these comes in pieces; a call with `TOOL_CALL_ARGS` |
| `ran` | `TOOL_CALL_RESULT`, in words |
| `asked`, `answered` | an activity `cdeck.asked`, which gets an `answer` |
| any other event | an activity `cdeck.<event>` with the event's own fields, and `say`: the same in plain words |
| `ended`, where the turn is not done | an activity `cdeck.ended`: stopped, refused or failed, and why |
| an item of the session's own list that is worked on | a step with the item's text, from when it is begun to the end of it or of the run; the item's id is in `metadata.cdeck.item` |
| a child at work | a subagent, with the call that gave it its work in `parentToolCallId`. It ends with its answer as `result`, with an error, or `suspended` with the run, where `interruptIds` are its open questions |
| `rewound` | an activity `cdeck.rewound`; `undoes` says that it took back an earlier rewind |
| what the session is, is set to and does; its list; its children | the state: `opened`, `set`, `now`, `list`, `children`, each child with `state`, its `status` and `since_ms` |
| what follows from several events | the state too: `turn`, whether one is not over; `held`, the messages of yours that the model has not read; `undone`, the stretches of events, each `[first, last]`, that a rewind took back; `edited`, the event since which `list` and `set` are as they are |

`metadata.cdeck` holds what AG-UI has no field for: `seq` and `at_ms` of the event, who said it, how a call ended, its blocks. On the
snapshot, `before` is how many earlier messages were left out. Words on their way that turned out void are closed with `void: true` and
`why`, and what counts comes under `<id>~2`. So is a call that was cut off or became another: it has the same marks, as has the empty result that closes it. Leave out whatever is `void`. A message is whole once it has its `seq`.

The terminal (`agui/screen.rs`), the console and the phone (`assets/app/agui.js`) read this stream and nothing else of a session's
history, and VS Code's chat (`extension/src/chat.js`) holds the console's page in a frame. Both readers are tested on the same recorded streams, `rust/src/agui/tests/*.told.jsonl`.

A run ends when nothing goes on, and at a question on which all stands still: with `outcome: interrupt` and every open question,
each with a JSON schema of its answers. A question of ours never lapses, so `expiresAt` is never set. `RUN_FINISHED` and `RUN_ERROR` say in `usage` what the replies of the run have read and
written, a sum for each model. The `code` of a `RUN_ERROR` is `refused` (the model would not), `later` (it can go on at a time that `metadata.cdeck.fault.again_ms` names) or `failed`.

### `ag-ui`

`POST sessions/{id}/ag-ui` lets any program that speaks [AG-UI 1.0](https://docs.ag-ui.com/spec/1.0) lead a session, over HTTP with server-sent events. Its address is all that a stock client needs, with
the daemon's token as a bearer. `at/{machine}/` before the path leads a session of another machine.

| In the request | What becomes of it |
|---|---|
| `threadId`, `runId` | the names under which the run is told. The session is the one in the address, whatever the thread is called |
| `messages` | your last ones, as far as the session does not know their ids, are said to it. The rest is what was told before. Text, and pictures and PDFs that come as data |
| `resume` | answers to questions. `cancelled` refuses a permission; it stops the turn where all stands still at a question; and where the work goes on without an answer, the question stays open |
| `context` | told to the agent once, with its next request; it wakes nobody |
| `state` | what differs in `set` is set. In `list`, another `text`, another order, a row that is missing and a row without an `id` change that item, move it, take it off or add one. This counts only with the newest `edited`: an older state differs without anybody having wished it. The rest of the state says what is, and is not read |
| `tools` | not offered to the agent, which has the tools of its harness |
| `forwardedProps` | not read |

The stream is one run: `RUN_STARTED`, the messages and the state so far (of a long session what came of its last 5,000 events), then what happens, up to `RUN_FINISHED` or `RUN_ERROR`. It lasts until the agent has read
what you said and its turn is over, or all stands still at a question. A request that says nothing new shows where the session stands, and follows the turn that is at work.

What could not be used is named in a `CUSTOM` event, `cdeck.left_out`, with `why`; for a question that somebody else had answered already also with that answer, and by whom. Everything else in the request counts.
An answer that is none for its question is refused with 400 before anything is given to the session.

A connection that breaks off stops nothing, and neither does a request that is sent twice. To stop a turn or to rewind something, use `orders`: the standard has no way to speak into a run. Words and answers that came this way
are the owner's, `at` `app`, in the log and in the inbox. A page of another origin cannot call it, since the daemon answers no such page.

## Claude Code in a window

`cdeck <profile>` and the editor extensions start the installed Claude Code as before, and the session is on the deck
beside every other. Its id is Claude Code's own. The process that started it reads the record Claude Code keeps
(`seen` events point into it) and adds a plugin with six hooks by `--plugin-dir`, so no settings file changes.
Only a permission's hook waits, for a person; every other is answered as it comes in, also while a long record is read.

- `say` is typed into the input box and sent (terminal), or given as a line of the extension's protocol (editor).
  It is refused while the box holds words or a question is open in the window. In a terminal, pictures are refused and a
  `!` at the start is only a character: the deck runs no shell command there.
- A permission, a question or a plan is an ask here and a dialog there at the same time. The first answer counts and the
  other side closes.
- Claude Code lets no hook allow a change under `.git` or `.claude` or to its plan file: its dialog stays after the
  answer. In a terminal the holder then presses Enter on it, once the dialog has stood for 3 seconds, an answer is a
  second old, the mark is on a plain "Yes" and the dialog names the file or shows the command that was allowed. A longer
  grant counts once there. A dialog of that kind that no ask is about becomes an ask with the dialog's words; allowing
  presses Enter and refusing Esc, if it still stands as it was read.
- `stop` is Esc or the protocol's interrupt. `compact` is `/compact`, with `keep` after it. Model, effort, rewind and `end` are the window's:
  typed there, a model or an effort would become the person's own default.
- A session in which nothing was said leaves nothing behind. When the window closes, the next order starts a worker that
  goes on in the same Claude Code session; when the window opens again, that worker lets go within a second or two.
- Not on the deck: the dialogs at Claude Code's start, those whose first answer is no plain "Yes", and sessions of its
  agent teams.

## How much Native tells a model

What holds for every model stands in `rust/assets/prompt/system.md`, in some 260 words: how the tools work, that the request's words decide, where new code
and tests go, and that done is said of what was seen. A session at T1 or T2 gets that alone. From T3 down it also gets `guided.md` (how to go about the
work), the demand to list every point of a request, what is in hand with how such work is done well, the hint about `ask`, and a word when a status is old.
A strong model does these by itself, and the more it is told the longer it thinks: up to the first change, on six benchmark tasks, 11,200 tokens a run with
two lines of text, 12,300 and 12,900 with one half or the other of the earlier text, 16,800 with all of it; a plain loop with one tool took 9,000. What is in hand is told to it too where somebody
else has given it or it was tried before. The checks, the gates, the rules of the project and "product goes first" are the same for all. A window keeps the
text that it was opened with.

## How hard Native thinks

At `effort`, if you have set it; else at the `effortLevel` of your Claude Code settings; else, at T1 and T2, at high from the first request to the last. A wrong thought about
what is built, or a wrong verdict on it, costs the whole outcome. A weaker model thinks as it does by itself. What holds for a child is in [tasks.md](tasks.md).

Nobody else writes what the first model has decided. Three ways of that were measured on benchmark tasks and taken out again: a weaker model from the first test on (11 of 19 tasks
passed, where the strong one alone passed 20 of 24), a weaker model that writes while the strong one judges (no more passes, 37% dearer than the strong one at low effort), and
the same model at medium effort while it writes (12 tasks for 33 USD, high throughout 32 USD, no difference in passes). Most of the thought comes before the first change, and
whoever takes over again has what was written meanwhile stored anew. That is dear on a small task and earns itself back only on a large one.

## `cdeck run`

`cdeck run [--on <harness>] [--tier T] [--effort E] [--mode M] [--within T] [--add-dir <folder>] [--profile P] [--at <machine>|any] [--resume [<machine>/]<id>] [--continue] [--in <image>] [--role R] [--say <text>] [--allow <rule>] [--deny <rule>] [--settings <json>] [--mcp <json>] [--trust] [--turns N] [--result] [--schema <json>] [--json] [prompt]`. A piped input
goes after the prompt, or is the prompt. It opens a session (or goes on with one), says the prompt and follows the
events until an ask appears or the work is over: that turn has ended, no member is at work for it, no wake is to come,
and what came of those has been answered. Ctrl-C between two turns leaves the session to go on without it. With `--resume`, the tier, effort and mode given are set first. `--json` prints each event's line to standard output, from the point it
started at (event 1 for a new session); without it, the model's text. Subagents that Claude Code has at work in the background count as members: the run
ends when their answers have been said. A command in the background does not, since a server that it started never ends.

`--continue` takes the session of this folder in which something happened last. `--allow`, `--deny`, `--say`, `--role`, `--settings` and `--mcp` become settings of
that session alone, above your files and below the machine's. With `--schema` the prompt asks for JSON of that form; an answer that does not fit is
asked for again, twice, with what is wrong, and then the run fails. `--trust` lets what the project brings along (hooks, leaves, servers, notes) work in
that session, as if you had said yes to it; without it a run in a project that nobody has agreed to goes without them and says so on standard error. `--result` prints one object at the end: `session`, `end`, `answer`,
`seconds`, and `value` with a schema.

| Exit | Meaning                                                              |
| ---- | -------------------------------------------------------------------- |
| 0    | the last turn ended `done`                                           |
| 1    | a turn failed or was refused, or something inside cdeck went wrong   |
| 2    | wrong use, or a call the daemon refused                              |
| 3    | it waits for an answer; `cdeck open` answers it                      |
| 6    | the daemon could not be reached, or was away for 10 minutes          |
| 130  | stopped, by Ctrl-C or an order                                       |

## On the terminal

`cdeck resume` puts up the main sessions of every machine, those of this folder first and the others by their last
sign of life; what you type narrows the list, and Enter goes in. `cdeck resume parser` goes straight to the session whose
work begins with that word or whose id does, and `den/parser` to the one on that machine; a name that fits several says
which. `/resume` inside a session is the same list and the same names, over the same machines. A session that ended
is taken up again from its log. One whose machine is off is listed with how long it has been away. A Claude Code
window that is open can be watched and written to; a closed one goes on in Claude Code itself, in its folder and on its
account: on this machine it is started, for another one the two lines to type there are printed, and `--plain` shows it
here all the same. `cdeck <account> --on native` opens a new session and shows it.

What is finished is printed once into the terminal's own history; under it stand the question, the running work, the
line you type in and the account. The screen keeps nothing of its own: it reads `events` from the start and sends
orders, so it can be left and opened again, twice at once and on a session that another surface leads. `--plain`, a
`dumb` terminal, `CDECK_PLAIN` and an output that is no terminal give lines only.

What a session runs on is decided in this order: `--on`; the account's own setting (`cdeck use <account> --harness`, the
console, the bar's menu); Claude Code in its own window where it is installed and the account holds a login for it; else
`native`. An account that holds only a key, a subscription or a server never runs in that window.

## In an editor: `cdeck acp`

`cdeck acp [--on <harness>] [--account <name>] [--tier T]` speaks version 1 of the Agent Client Protocol on standard
input and output, one JSON-RPC message a line. An editor starts it (`cdeck setup editor --acp` puts it into Zed and the
JetBrains IDEs). It holds nothing: each session is the daemon's, so it is on the deck too, and closing the editor leaves
it at work.

| The editor asks                      | What happens                                                                          |
| ------------------------------------ | ------------------------------------------------------------------------------------- |
| `session/new`, `load`, `resume`      | a session is opened, or followed again; `load` first sends all that was said and done |
| `session/list`, `close`, `delete`    | the sessions of the folder, without children; `close` stops the turn at hand          |
| `session/prompt`                     | `say`; it is answered when the turn ends. Files the editor points at go in as `@path` |
| `session/cancel`, `$/cancel_request` | `stop`                                                                                |
| `session/set_config_option`          | `set`; the options are those of the harness                                           |

A permission is the editor's own dialog, with each grant as an option. A question is a form where the editor has forms;
elsewhere it is written into the conversation and the next prompt answers it. `/compact` folds the conversation up and is
answered when that is over. The MCP servers that an editor offers are not used: a session has those of the project and
the account. An image goes in as one, and so does a PDF that the editor puts into the prompt; of another file only its name does.

An agent that speaks the same protocol runs under cdeck too (`rust/assets/agents.json`). What it takes is what it says when it starts:
images where `promptCapabilities` has `image`, PDFs where it has `embeddedContext`. For an agent that takes neither, their names go as words.

## Comparing with stock Claude Code

`rust/bench/audit.py` reads a log or a Claude Code transcript with one set of definitions, written at its head.
`rust/bench/harness.py` runs tasks under several arms and prints a verdict a hypothesis;
`rust/bench/tasks.example.json` shows the shape of a plan. Neither is part of any gate.

The hypotheses: H1 weighted tokens per accepted task at most 0.70 of stock (95% interval below 0.85), H2 model calls at
most 0.70 and 1.5 calls a turn, H3 as many accepted results, H4 at most half the false claims of done, H5 fewer stops
and corrections, H6 at most 60 MB, H7 at most a quarter of the time standing still, H8 corrected mistakes return half
as often. The plan states a condition on the interval for H1 only; for H2 the runner also wants the whole interval
below 1.0.

### Results

No run has been made yet.

| H   | measure | stock | native | ratio [95%] | verdict |
| --- | ------- | ----- | ------ | ----------- | ------- |
|     |         |       |        |             |         |
