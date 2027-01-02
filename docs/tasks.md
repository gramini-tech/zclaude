# The list: how work is kept, handed on and shown to be done

Every session has one list. A lead's holds its own items and those of its children, so it is the master list of the team.
Each change is one event in the session's log, with its time, who said it and why. How an item stands, which one is next and how
long it took are worked out from those events when somebody asks.

The tables on this page are compared with the code by a test (`rust/src/session/list/tests.rs`).

## An item

| Field     | What it says                                                                                               |
| --------- | ---------------------------------------------------------------------------------------------------------- |
| `text`    | what is to be done                                                                                         |
| `kind`    | what the work is for, one of the words below                                                               |
| `words`   | the part of your request that it answers, word for word; a quote that you did not write is left out        |
| `rank`    | 0 to 9, 5 where nobody says; 0 stops everything else                                                       |
| `check`   | a command that succeeds when it is done, or `answer`, `look`, `reader`, `user`; a sentence is left out     |
| `within`  | about how many minutes it may take; else the time in which 9 of 10 of its kind were done here, else 30     |
| `effort`  | how hard whoever works on it thinks: `low`, `medium`, `high`, `xhigh`, or `max` where you name it         |
| `needs`   | items that have to be verified before it                                                                   |
| `found`   | the item whose work brought it up                                                                          |
| `from`    | the item of somebody else that it goes on with                                                             |
| `frame`   | what product settled of the problem that it is a part of                                                   |
| `status`  | how far it is, in at most 120 letters by whoever works on it: what is done and what is next                |

At home an item is `i3`. The lead calls the one of its child a `a/i3`, and a child calls the lead's own `lead/i3`.

## Kinds of work

An item has one kind: what the work is for, whichever file it touches. Work with two purposes is two items. The kind chooses
the account role, the model it starts on, what counts as proof and the usual time. The Roles page of the console, or `roles.json`,
sets another role or starting model for each kind.

| Kind            | What it is for                                                                              | Account       | Starts at | Thinks at | Changes files | After product | Checked again | What shows that it is done                                                                                                  |
| --------------- | ------------------------------------------------------------------------------------------- | ------------- | --------- | --------- | ------------- | ------------- | ------------- | --------------------------------------------------------------------------------------------------------------------------- |
| `research`      | facts from outside: documentation, versions, issues, papers                                 | researcher    | T3        |           | no            | no            | yes           | each fact with its address and date; look it up rather than remember it                                                     |
| `exploration`   | how this project or machine is now                                                          | researcher    | T3        |           | no            | no            | yes           | file and line, or the command that shows it                                                                                 |
| `product`       | what a new problem is about, before anything is built                                       | master        | T2        | high      | yes           | no            | yes           | outcome, scope, success, stories, journeys and approach in its `evidence`, each from the request or from what was looked up |
| `planning`      | what to do, and in which order                                                              | master        | T2        | high      | no            | yes           | yes           | its steps are items on the list, each with its kind, its check and what it needs                                            |
| `design`        | how the product itself looks and is used                                                    | coding        | T2        | medium    | yes           | yes           | yes           | a picture of it in the running app                                                                                          |
| `development`   | something that was not there before                                                         | coding        | T2        | medium    | yes           | yes           | yes           | a command that compares it with something other than your own expectation, and tries a case that the request does not give  |
| `debugging`     | the cause of a fault, and its repair                                                        | coding        | T2        | medium    | yes           | yes           | yes           | the command that showed the fault, seen failing before the repair and passing after it                                      |
| `refactoring`   | the same behaviour in a better shape                                                        | coding        | T2        | medium    | yes           | yes           | yes           | the tests from before pass, and none of them was changed                                                                    |
| `testing`       | tests, and what they find                                                                   | coding        | T2        | medium    | yes           | yes           | yes           | the test command, and each new test seen failing once                                                                       |
| `review`        | a judgement of what somebody made                                                           | coding        | T2        | high      | no            | no            | yes           | each finding with its place and a quote; never by whoever made it                                                           |
| `documentation` | how something works, for those who use or build it                                          | documentation | T4        |           | yes           | yes           | yes           | the commands and names in it exist, and it reads like a person wrote it                                                     |
| `marketing`     | whatever customers read or get, in any language: copy, messages, emails, and how those look | documentation | T3        |           | yes           | yes           | yes           | each claim with what proves it, and the thing as its reader gets it, in each language, with no placeholder left open        |
| `writing`       | a text that is read for itself: an article, a story, a talk, a letter                       | documentation | T2        |           | yes           | yes           | yes           | it says what was asked, in the voice that was agreed, and every passage the user commented on was looked at                 |
| `benchmarking`  | a number, to compare or decide                                                              | coding        | T2        | medium    | yes           | yes           | no            | the command that measures, with the commit, the machine and how often it ran                                                |
| `analysis`      | what measurements mean: product metrics, usage, profiles, speed, latency, quality           | researcher    | T2        | high      | yes           | no            | yes           | the query or sum behind each figure, what it counts and from when, and the main one reached by a second way                 |
| `data`          | moving or changing data                                                                     | coding        | T2        | medium    | yes           | yes           | yes           | a count or a sum against the source, which stays until then                                                                 |
| `operations`    | build, release, install, set up                                                             | coding        | T2        | medium    | yes           | yes           | no            | a command on the target that only reads                                                                                     |

"Checked again" says whether its command is run again when files beside its own have changed since. A measurement and an
installation cost something or change something, so they are named as out of date and left to the agent.

"After product" says whether product settles first what is wanted. What only finds something out may come before that, as product may need it.

"Thinks at" is the effort of a child whose lead names none. To carry out what is settled takes less thought than to settle it or to judge it. Coding starts on the same model
as its lead at medium effort: in published figures a weaker model at high effort costs as much as the strong one at low and does no better.

The starting model holds until enough checks of that kind are on record; then the router takes the tier with the lowest expected
cost to a passed check. No child starts above its lead.

Whoever begins an item of a kind is told in a few sentences how such work is done well, once for each kind and window: a child in its first
words, a lead with its next request. A lead at T1 or T2 is not told: it knows (see "How much Native tells a model" in `harness.md`). The texts are in `rust/assets/prompt/kinds.md`. They stand beside the work, so what is stored of the
system text stays the same for every session.

## Product goes first

Each new problem goes to product before anything is built, however small it is: one user story gets one too. Product settles six things, each under its
own word: `Outcome:`, `Scope:`, `Success:`, `Stories:`, `Journeys:` and `Approach:`. A few words each are enough where the problem is small.

There is no state of its own for this. Product is an item, and what is built needs it, so the table below holds for both:

| What happens                                                                    | By the list                                                                                          |
| ------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| something to be built is put on the list, or its `needs` are changed            | cdeck adds product to what it needs; it is blocked                                                   |
| nobody has put product there                                                    | cdeck does, at the first item to be built, the first changed file or the first child                 |
| `start` or `done` of something that waits for product                           | refused, with the id of what it waits for                                                            |
| `done` of product without words under one of the six                            | refused; the answer names what is missing                                                            |
| `done` of product, or `add` with `evidence`, with all six                       | complete, and verified; a command as its check has to pass too. Nobody else is waited for: `ask` does that |
| product is found wrong, by you, the lead, or because you want something else    | new again; what needs it and has not begun is blocked again, and no code is changed until it is done |
| `cancel` of product                                                             | what needs it stays blocked, and the next change puts another there                                  |

Until product is verified, a lead can change no file that a program is made of and start no child that builds. It can read, search, measure and write
prose, also what product settles. A command that writes files by itself is not recognised.

A problem is new when the last turn ended with nothing open on the list. What you say while something is open belongs to the problem at hand; when it
changes what is wanted, product is opened again. A question that changes nothing needs no product. In plan mode the plan settles all of this instead.

Most of the time this costs no request: product, with what it settles as `evidence`, and the first change stand in one reply, and product counts first
wherever it stands in it. A change that came too early is kept, and `edit` with only `again: true` makes it. What product settled goes along to every child that
works on a part of it, stays when the window is folded up, and stands in `/list i1`.

The six may also come as the `evidence` of the work itself: cdeck makes product of them, and the work stays to be done. Where product has a check and
only that has failed since, `done` runs it again and nothing is written anew.

## Stages

A change moves an item from the stage on the left to the one in the cell. An empty cell is refused, and the answer says which
stage the item is in. `set` is a change of its kind, check, time, needs or hold; `set rank` changes its place only.

| Stage       | `start`     | `done`   | `verify ok` | `verify not ok` | `fail`  | `cancel`  | `give`     | `set`       | `set rank`  | `set status` |
| ----------- | ----------- | -------- | ----------- | --------------- | ------- | --------- | ---------- | ----------- | ----------- | ------------ |
| new         | in progress |          |             |                 | errored | cancelled | reassigned | new         | new         | new          |
| in progress |             | complete |             |                 | errored | cancelled | reassigned | in progress | in progress | in progress  |
| errored     | in progress |          |             |                 |         | cancelled | reassigned | errored     | errored     | errored      |
| complete    |             |          | verified    | new             |         | cancelled |            |             | complete    |              |
| verified    |             |          |             | new             |         |           |            |             |             |              |
| cancelled   |             |          |             |                 |         |           |            |             |             |              |
| reassigned  |             |          |             |                 |         |           |            |             |             |              |

What causes each, and what follows:

1. **`start`**: cdeck says it as the first call that works on the next item begins; an agent says it to take another first. Its clock
   begins, and its words, its limits and what shows its kind are told with the next request.
2. **`done`**: its command passed, or its owner named what shows it: a command, or `user:` and words that you wrote after the item was added. A child's answer completes the item it was started for.
3. **`verify ok`**: cdeck where a command says so, the lead for a child's item, or you. The lead looks at what a child has made; where it brought an
   answer alone, the answer is what there is to look at. What needs it is free,
   and its kind, model and time go on record.
4. **`verify not ok`**: a verdict against it, or its check fails after a later change. It is new again and keeps its age and time.
5. **`fail`**: its worker ended four times, its turn failed for good, the last of its attempts was found wanting, or its owner says what
   is in the way.
6. **`give`**: somebody else goes on with it. A new item names the old one and takes over its words, check, needs and time, with
   a line for each attempt. Whatever needed the old one needs the new one.
7. **`cancel`**: nobody needs it any more. What needs it stays blocked and is told to whoever leads.

A log from before this list reads the same way: `close` as verified, `drop` as cancelled.

## Who may say it

| Change                             | A child, of its own | The lead, of its own | The lead, of a child's | You | cdeck |
| ---------------------------------- | ------------------- | -------------------- | ---------------------- | --- | ----- |
| start                              | yes                 | yes                  | yes                    | yes | yes   |
| set rank, needs, within, hold      | yes                 | yes                  | yes                    | yes | yes   |
| say it in other words              | no                  | yes                  | yes                    | yes | no    |
| put it before another, or last     | no                  | yes                  | yes                    | yes | no    |
| set a check where there is none    | yes                 | yes                  | yes                    | yes | no    |
| set another check than it was given | no                 | yes                  | yes                    | yes | no    |
| set another check than its own     | yes                 | yes                  | yes                    | yes | no    |
| set its effort                     | no                  | yes                  | yes                    | yes | yes   |
| ask for more, once                 | yes                 | yes                  | yes                    | yes | yes   |
| begin it anew                      | no                  | no                   | no                     | no  | yes   |
| say its status                     | yes                 | yes                  | no                     | no  | yes   |
| done                               | yes                 | yes                  | no                     | no  | yes   |
| verify ok                          | no                  | no                   | yes                    | yes | yes   |
| verify not ok                      | yes                 | yes                  | yes                    | yes | yes   |
| fail                               | yes                 | yes                  | no                     | no  | yes   |
| cancel what it added itself        | yes                 | yes                  | yes                    | yes | no    |
| cancel what it was given           | no                  | yes                  | yes                    | yes | no    |
| cancel what has the person's words | no                  | no                   | no                     | yes | no    |
| give to another                    | no                  | yes                  | yes                    | yes | no    |

The words of an item and its place change only while nobody works on it. One that is put before another takes that one's rank and how
long it has waited, so the two stay beside each other; it never becomes urgent by that, and nothing goes before an urgent one.

Nobody verifies their own work: cdeck does it by the command, a reader by a fresh look, you by your word. An item with your words
leaves the list only by words of yours.

## States that follow from the time

These are never written. The first that fits is shown in place of the stage, for an item that is not finished.

| State     | When                                                                                                                                                                          | Since                             | Who is told                                   |
| --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------- | --------------------------------------------- |
| orphaned  | whoever had it has answered or was stopped, or gave it back, and nobody goes on with it                                                                                       | the event that ended that         | the lead                                      |
| blocked   | an item that it needs is not verified, a question about it is open, something was said to be in the way (`hold`, perhaps until a time), or something urgent is open elsewhere | the event that blocked it         | the lead, only if nobody will free it         |
| timed out | work on this attempt took longer than its `within`                                                                                                                            | the minute at which that was over | the lead, and again when the time has doubled |
| idle | begun, or to be begun by a child at work, or waiting for what nobody works at, and for 10 minutes no event, no word of the model and no command that its worker says runs | the last sign of life | the lead |

A late or idle item may still be completed. The clock informs; it stops nobody.

**Time** is working time: it runs while a turn of the session is open, and an item's own clock only while it is in hand and not
blocked. Time in which the machine slept or the worker was gone is taken off again. Every event has its time, so every state has a
beginning, and the same log gives the same times on any machine.

**A limit for the whole request** is set with `cdeck run --within 8h`, or with `limit` in the list. The agent is told at the start and
when 50, 75 and 90 % of it are over.

## The latest status

Whoever works on an item says in a few words how far it is: "two of four cases pass; next: time zones". It stands with its age in
every line about the item, on the deck's card and in the panel. The lead has it with its next request; no request is made for it.

It is part of every handoff:

| When                                       | What holds                                                                                                       |
| ------------------------------------------ | ---------------------------------------------------------------------------------------------------------------- |
| a child is started                         | its brief says to keep the status current                                                                        |
| after 10 minutes of work without a new one | the agent is asked for it beside a request that it makes anyway                                                  |
| a child gives the item back                | refused until it has said the status of this attempt                                                             |
| a turn ends with the item in hand          | if the agent said none in this turn, cdeck takes the first sentence of its last message                          |
| somebody else goes on with it              | the last status goes along, with how the attempt ended: another child, a stronger model, the lead, `cdeck move` |

A status is what an agent says of itself, so it moves no item to another stage. Only a check or a verdict does.

## How much time and thought

A lead says with an item, or as it starts a child, how hard that is to think (`effort`) and about how long it may take (`within`). The child is
told both. Neither is a limit, and running past it never makes an item done. Without a word a child thinks as the table of kinds says, and where that names nothing as your
settings say, or as its model does by itself.

When the effort changes, a provider may have to store the whole window anew; not every model does. So a child never thinks less hard than before in the same window.
A session that nobody leads keeps its effort: "How hard Native thinks" in [harness.md](harness.md).

When there is more in an item than its brief says:

| Which                                                                     | Who decides                                    | What happens                                       |
| ------------------------------------------------------------------------- | ---------------------------------------------- | -------------------------------------------------- |
| a child's first `more`, with a file or an output that shows what it found | code, at once                                  | one level more and twice the time; the lead reads it |
| its check has failed three times while it works                           | code, at once                                  | the same, and counts as the first                  |
| the second                                                                | the lead, whom the child asks                  | more, a cut in two, somebody else, or no           |
| `more` names nothing that is there                                        | code                                           | refused                                            |

## Another attempt

What was said to be done and is found wanting is begun anew. That is so when its check fails as the turn would end, and when the lead, a reader or
you judge it wrong. A check that fails on the way changes nothing, and neither does one that took too long or that a later change broke.

| Attempt | Model                                                                    | Effort of a child       |
| ------- | ------------------------------------------------------------------------ | ----------------------- |
| 1       | that of its kind                                                         | that of the item        |
| 2       | the same                                                                 | one more, at least high |
| 3       | one tier stronger, where the child may go up; else the same              | as before; else one more |
| 4       | the next tier, where there is one                                        | as before               |
| after   | errored; the lead cuts it in two, mends the check, asks you or cancels it |                         |

A child begins it in a clean window. It gets instructions of their own (`rust/assets/prompt/again.md`), which put how the request was read in doubt
first; the request word for word, the item, what the check printed and which files were changed. The conversation of the attempt before stays
out. Whoever is led by nobody gets the same instructions, and keeps its window, which holds what you said, and its effort.

## Which item is next

Worked out whenever the list is read:

1. what is urgent (0),
2. what was begun already,
3. the higher priority, after ageing and inheritance,
4. the one that more items wait for,
5. the older one.

**Ageing:** an item rises by one for every 15 minutes of working time in which it could have been begun, up to 1. A blocked one does
not. **Inheritance:** what an item needs is as urgent as the item.

## The copy on the disk, and the scheduler

The log is the truth and is written before anything else happens. Beside it lies `list.json`: the list as one object, with the number
of the last event in it. A session's worker writes it anew at most every 10 seconds, off the threads that wait for the model,
and in one step, so no reader sees half of it. Whoever needs the list reads this copy and the end of the log after it. A copy that is
missing, damaged or of another version is ignored, and the list is read from the log.

Once every 5 minutes the daemon goes round all sessions with one timer. It asks no model. For a session whose log has not changed it
reads one date. For the others it

- starts a lead again whose worker ended in the middle of its work, from its log and its list,
- reports to leads what their children did while they could not be told,
- leaves alone what you stopped, and what ended with something open.

While a turn is open the session's worker looks at its own list as often: whether something is late, somebody is silent, or
the machine was away.

## A. Something urgent

| Who sets 0             | What happens                                                                                                                             |
| ---------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| you, or the lead       | each child finishes its running call and then waits without a request; clocks stop; the lead works on nothing else and starts no child    |
| a child                | it turns to it at once; its lead is asked whether everybody is to stop for it (`set` it to 0) or not (another rank)                      |

What the urgent item needs is urgent too. When it is verified or cancelled, all go on where they were.

## B. A new task turns up

| Found by | Inside its own paths                                              | Outside them                                                     |
| -------- | ----------------------------------------------------------------- | ---------------------------------------------------------------- |
| a child  | `add` with `found`; it takes its turn, and the lead sees it       | `add` with `to: "lead"`: the lead decides who does it            |
| the lead | `add`, or `add` with `to: "a"`, which checks the paths of others  | `task` with `item` starts a child for it                         |

## C. An item is complete

| Its check       | Who verifies it                                                                    | Requests                  |
| --------------- | ---------------------------------------------------------------------------------- | ------------------------- |
| a command       | cdeck; a run that passed counts if no code changed since, also one into a pipe     | none                      |
| `answer`        | cdeck: there is a reply after the question                                         | none                      |
| `look`          | for a lead's own item what it looked at; for a child's the lead, after its own look | part of one it makes anyway |
| `reader`        | a child of kind `review` that did not do the work                                  | those of that child       |
| `user`          | you; only this item waits for that                                                 | none                      |

cdeck stops a check of its own after 15 minutes. Nobody knows then whether it passes, so the item is not verified, and the agent is told to make the
check faster or to run it itself with more time.

What it frees goes on by itself: the same agent takes it next, another child is told by cdeck, and the lead is woken only for an
item of its own or one that nobody has.

## D. Nobody works on it

The lead takes the first that fits: `cancel` it if nobody wants it; the same child again, which knows the files; another child at work
in those paths; a new child; itself. An item goes from one child to another at most twice; after that the lead does it or asks.

## E. An agent wants to end its turn

| What is left                                          | What happens                                                                                                |
| ----------------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| checks that have not run since something changed      | cdeck runs each once                                                                                        |
| something ready                                       | it is sent back with what is next, at most twice while the list does not change; then the turn ends and the deck says what is open |
| children at work, or an item that waits for them      | the turn rests without a request                                                                            |
| only what waits for your answer                       | it waits for you                                                                                            |
| something that nobody will free                       | the lead is told once                                                                                       |
| a check whose last run failed, and that no open item is about | a small model looks whether the last message says so; it is sent back once where it does not |

An item that waits for another begins by itself, so a `hold` on top of its `needs` is not recorded.

## F. Errored, timed out, idle

| What happened                                        | By itself                                                             | What the lead can do                                                     |
| ---------------------------------------------------- | --------------------------------------------------------------------- | ------------------------------------------------------------------------ |
| a worker ended                                       | it is started again from its log, up to three times                   |                                                                          |
| it ended again and again, or its turn failed for good | errored, with the reason                                             | the same child on another model, another child, itself, or `cancel`      |
| an account says "again at 14:00"                     | blocked until then                                                    |                                                                          |
| its check fails as the turn would end                | another attempt: see above                                            | once that is over: cut it in two, mend the check if that is wrong, ask   |
| its time is over                                     | it goes on                                                            | more time, a hint, somebody else, or stop it                             |
| 10 minutes without a sign of life                    | the daemon starts a dead worker again                                 | say something to it, stop it, or give the item away                      |
| a child has waited 10 minutes for what nobody works at | idle, with what it waits for; it costs nothing but holds its paths and its place | see to what it waits for, give it something else, or stop it |

## G. When things break

- A `needs` that would close a circle is refused, and the answer names the circle.
- Every message between sessions has an id made from its event, so a second one has no effect.
- What a lead says of a child's item counts once the child's log has it; the answer waits a second for that and says where it has not come. A child
  that was stopped and does not answer cannot write the end of its item: `cancel` and `to` are then written in the lead's log.
- `give` first makes the new item, then tells the old owner. Cut short between the two, both have it until the round after; never nobody.
- A rewound session has the list that it had then. Its children's changes are told to it again.
- `cdeck move` takes the open items along with priority, needs, check, words and time.

## H. Who does what

| The item                                                                             | Goes to                                          |
| ------------------------------------------------------------------------------------ | ------------------------------------------------ |
| planning, a few minutes of work, or files that the lead is changing                  | the lead                                         |
| a review                                                                             | a fresh child, never whoever made the change     |
| inside the paths of a child at work, and of its kind of account                      | that child                                       |
| much to read for a short answer, or data that is only read or counted                | a child without paths                            |
| independent, with paths of its own and a command as check                            | a child, at the account and model of its kind    |

When the kind of an item turns out to be another, the lead is told both places and the time that went into it, and decides. Refused by
code are work that changes files for a child that may change none (product, marketing, writing, benchmarking, analysis and operations may do without), a review by whoever made the change, and a third change of hands.
What goes along is the item, its check with the last output, the files as they are and a line for each attempt with its last
status. The conversation stays behind.

## Where to see it

`/list` shows the master list on every surface, and `/list a/i3` all that happened to one item. The console and VS Code have it as a
panel on the session's page, the deck counts it on each card, and `GET sessions/{id}/list` gives the same rows as JSON.
With `at=read` they are as the agent had them before its last answer, so a page can show which of your changes it has not read yet.
