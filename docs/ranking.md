# How zclaude chooses an account

zclaude routes Claude Code turns across several subscription accounts. This page describes how it decides which
account takes the next turn, when it changes its mind, and what it avoids doing while it waits. The code is
`rust/src/router/rank.rs` (the order), `rust/src/router/ranker.rs` (when it is recomputed), `rust/src/router/select.rs`
(the per-turn choice) and `rust/src/router/pace.rs` (the learned plan shape).

## The problem

Every usage window holds perishable room. A five-hour window that resets with 40% unused loses that 40%; so does a
weekly budget. Whichever account does a piece of work, the same work gets done, so the order in which accounts are
used decides only one thing: which room is still there when demand outruns the pool. A bad order leaves every
account near its limit at the same moment and the whole pool stalls until the first reset. A good one spends the room
that is about to lapse and keeps the room that lasts.

The obvious rule, "use the account with the most room left", gets this backwards. It keeps a large Ultra plan busy
while the smaller Pro accounts' five-hour windows reset unused, and it drains every account towards the same level,
so they all hit their limits together.

## Earliest deadline first

Each account gets a deadline per class of work (fable, opus, sonnet, haiku): the latest moment it can start being
spent and still use all of its perishable room. The account with the earliest deadline goes first.

| The account's windows                                                              | Its deadline                                                                        |
| ---------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------- |
| A five-hour window is running and has room                                         | that window's reset                                                                 |
| A weekly (or model-specific) budget is running, and the plan has five-hour windows | the weekly reset, less the time its five-hour windows need to deliver the room left |
| A weekly budget is running and the plan has no five-hour limit (Ultra-class)       | the weekly reset                                                                    |
| Nothing is running                                                                 | none: the account waits in reserve                                                  |

The second row matters most. A weekly budget can only be spent through five-hour windows, so 45% of a week on a plan
whose week holds eight windows needs 0.45 × 8 × 5 h = 18 hours of windows. If the week resets in 20 hours, that
account must start now. A plan without five-hour limits can spend its whole week in one stretch, so it has no such
pressure and becomes base load while the Pro windows are spent as they come round.

A window at 95% or more (`CEILING`) takes no more work. A window Anthropic marks critical counts as 99%. A window
whose reset time has passed counts as reset at once, without waiting for a new reading.

Ties are broken by room left (most first), then by fewer open sessions, then by a stable hash of the account, so two
machines rank the same accounts the same way.

### How many windows a week holds

Anthropic does not publish the ratio between a plan's five-hour window and its weekly budget. zclaude starts from 8
and learns each account's own ratio from its quota headers: between two readings inside the same windows, it adds up
how far the five-hour and weekly percentages each rose. Once the weekly side has risen by 5 points, the ratio of the
two sums replaces the prior (bounded to 1 to 40). Past 50 weekly points both sums halve, so a plan change shows within
a week or two. Rises across a reset are skipped. The sums live in `~/.zclaude/router/pace.json`.

### Measured against most-room-first

The tests replay the same demand against both orders (`rust/src/router/rank_tests.rs`):

| Scenario                                                      | Most room first | Earliest deadline first |
| ------------------------------------------------------------- | --------------- | ----------------------- |
| Weekly budgets binding, minutes with no account able to work  | 1254            | 935                     |
| Five-hour windows binding, minutes stalled                    | 2046            | 2046                    |
| One Ultra and two Pro accounts, Pro weekly room left to lapse | 190%            | 24%                     |

When only the five-hour windows bind, both orders stall equally: there is no reset-time information to exploit.

## When the order is recomputed

A deadline is a moment, not a rate. Time passing does not reorder accounts by itself; only an event does. So the
daemon never polls. It recomputes the order when one of these happens:

| Event                                                                  | How the daemon learns of it                          |
| ---------------------------------------------------------------------- | ---------------------------------------------------- |
| A window resets                                                        | a timer set for the earliest reset                   |
| A refresh token expires                                                | the same timer                                       |
| A penalty ends (a 429, an overload, a Retry-After)                     | the same timer                                       |
| A penalty starts                                                       | in process, from the retry layer                     |
| Quota headers arrive on a response                                     | written to `usage.json`, which the file watcher sees |
| `usage.json` is written by another process                             | file watcher                                         |
| A login changes (`.credentials.json` or `.claude.json` of any profile) | file watcher                                         |
| Renewal marks a login quarantined (`renew.json`)                       | file watcher                                         |
| A profile is added, removed or renamed (`profiles.json`)               | file watcher                                         |
| The route table changes (`router.json`)                                | file watcher                                         |
| The kill switch is set or cleared                                      | file watcher                                         |
| A Claude Code session starts or ends (`sessions/`)                     | file watcher                                         |
| The Mac wakes from sleep                                               | the wall clock ran ahead of the monotonic clock      |

The file watcher is one FSEvents (macOS) or inotify (Linux) watch on a handful of directories, shared with the
settings follower. Transcripts and other busy files sit outside the watched set, so a long session's writes wake
nothing. The timer never sleeps more than 60 seconds between looks at the wall clock, because the monotonic clock
stops while a Mac sleeps.

Without a platform watcher (a filesystem that offers none) the daemon falls back to re-reading every 30 seconds and
logs that it did.

## Every turn decides

Urgency applies even while the current account still has room, because room that lapses unused is money spent for
nothing. The prompt cache is the last thing weighed: a move makes the new account re-read the whole cached context,
so a conversation never moves without urgency.

- A conversation moves off the account holding its prompt cache only when the first-ranked account's time to its
  deadline is under two thirds of its own (`MOVE_MARGIN` = 1.5); then it moves at once. An account with no deadline
  always yields to one whose room is lapsing.
- Short of that it stays where its cache is, however the order shifts. A conversation with no cache yet (a new one,
  or one whose cache expired) goes to the account ranked first.

Sticky mode (each session on its own login) follows the same rule: a session keeps its own login only while no other
account's room is lapsing that much sooner. Balanced mode always takes the order.

## What you can see

The daemon keeps the order in memory and every client reads that copy:

- `zclaude router status` prints it as `order` rows: `fable, opus → pro (spend by 14:20) then ultra`, who sits out
  until when, and when the next re-rank is due.
- `zclaude account best` names the account the router ranks first and why.
- `GET /__zclaude/api/state` returns it as `ranking`, and `/__zclaude/api/events` (server-sent events) announces each
  change as `{"kind":"ranking", ...}`. The VS Code extension and the web console follow that feed and redraw when
  it speaks. A state file written outside the API (by the sync job, say) is announced as `{"kind":"files"}`.
