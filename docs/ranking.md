# How cdeck chooses an account

cdeck routes Claude Code turns across several subscription accounts. This page describes how it decides which
account takes the next turn, when it changes its mind, and what it avoids doing while it waits. The code is
`rust/src/router/rank.rs` (the order), `rust/src/router/ranker.rs` (when it is recomputed), `rust/src/router/select.rs`
(the per-turn choice) and `rust/src/router/pace.rs` (what is learned from the traffic).

## The problem

Every usage window holds perishable room. A five-hour window that resets with 40% unused loses that 40%; so does a
weekly budget. Whichever account does a piece of work, the same work gets done, so the order in which accounts are
used decides only one thing: which room is still there when demand outruns the pool. A bad order leaves every
account near its limit at the same moment and the whole pool stalls until the first reset. A good one spends the room
that is about to lapse and keeps the room that lasts.

The obvious rule, "use the account with the most room left", gets this backwards. It keeps a large Ultra plan busy
while the smaller Pro accounts' five-hour windows reset unused, and it drains every account towards the same level,
so they all hit their limits together.

## Two states: urgent and turning

The owner's objective (21 Dec 2026): "optimize for lesser waste as primarily, lower downtime as secondary, but still
optimize in away that both objectives are met". Waste is weekly room that resets unused; downtime is a minute with
work to do and no account able to take it.

Earliest deadline first, described next, is the order that wastes least. On its own it has one blind spot: an
account whose weekly room is not yet at risk sits idle, and its five-hour clock does not turn. Five-hour room is not
money, but a five-hour window that never opens is rate the account can never deliver later. When the big accounts run
dry late in the week, the Pro accounts can then supply only one window's worth every five hours, and the pool stalls.

So the order has two states:

- **Urgent**, when some weekly room is due within 24 hours (`URGENT_WITHIN_MS`): its latest start, computed below,
  falls before then. The order is earliest deadline first.
- **Turning**, otherwise. The account whose five-hour window is least used goes first, which opens idle windows and
  keeps every five-hour clock turning; plans without a five-hour limit go last, because they can catch up at any pace.
  Ties fall back to the deadline order.

Until the daemon has learned the pace of work (a day of traffic, below), the order is always the urgent one.

### Earliest deadline first

Each account gets a deadline per tier of work (T1 fable, T2 opus, T3 sonnet, T4 haiku, T5 below haiku): the latest moment
it can start being spent and still use all of its perishable room. The account with the earliest deadline goes first.
Every account is ranked, whatever its provider: its windows come from the readings its driver files in usage.json,
its billing from `Driver::billing`. Subscription accounts (Anthropic, Z.ai) are ordered as described here; an account
that is pay-per-token or free is never ahead of subscription room, and the owner's own model servers come last. A
window is read by its status before its percentage (a refused window is full at any percentage), and a model-scoped
window binds only its tier. An Anthropic account that has run past its plan into extra-usage credits counts as full,
unless `roles.json` says `"overageOk": true`.

| The account's windows                                                              | Its deadline                                                                        |
| ---------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------- |
| A five-hour window is running and has room, and the plan is bound by its windows   | that window's reset                                                                 |
| A weekly (or model-specific) budget is running, and the plan has five-hour windows | the weekly reset, less the time its five-hour windows need to deliver the room left |
| A weekly budget is running and the plan has no five-hour limit (Ultra-class)       | the weekly reset                                                                    |
| Nothing is running                                                                 | none: the account waits in reserve                                                  |

The second row matters most. A weekly budget can only be spent through five-hour windows, so 45% of a week on a plan
whose week holds eight windows needs 0.45 × 8 × 5 h = 18 hours of windows. If the week resets in 20 hours, that
account must start now.

The first row applies only to a plan bound by its windows: one whose weekly room takes longer to deliver through its
five-hour windows than through the person's own pace of work. A Max 20x under one person's work is the opposite case:
its five-hour window holds more than anyone works in five hours, so the window resetting unfilled costs nothing, and
counting it as a deadline would keep that account first all week while the Pro clocks stood still. Until the pace is
learned every running five-hour window counts, as before.

A window at 95% or more (`CEILING`) takes no more work. A window Anthropic marks critical counts as 99%. A window
whose reset time has passed counts as reset at once, without waiting for a new reading.

Ties are broken by room left (most first), then by fewer open sessions, then by a stable hash of the account, so two
machines rank the same accounts the same way.

### When room is due

An account's latest start (`latest_start`) is its weekly reset less the longer of two times: what its five-hour
windows need to deliver the room (above), and what the person's work needs to use it (the room divided by the
account's burn and the duty, both learned below). The pool's latest start (`pool_latest_start`) adds the second time
up across accounts in reset order, because one person works on one account at a time: two accounts that each need 20
hours of work before a reset 45 hours away have 25 hours of slack alone and 5 together. This is the demand test of
earliest-deadline-first scheduling (Baruah, Rosier and Howell, 1990), applied to the budgets that are running. The
order is urgent when the pool's latest start is within 24 hours. Thresholds from 12 to 30 hours give results within
half a percent of each other in the benchmark below.

### What the daemon learns

`rust/src/router/pace.rs` learns three things from the daemon's own traffic and keeps them in
`~/.cdeck/router/pace.json`:

- **Windows per week.** Anthropic does not publish the ratio between a plan's five-hour window and its weekly budget.
  cdeck starts from 8 and learns each account's own ratio from its quota headers: between two readings inside the
  same windows, it adds up how far the five-hour and weekly percentages each rose. Once the weekly side has risen by 5
  points, the ratio of the two sums replaces the prior (bounded to 1 to 40). Past 50 weekly points both sums halve, so
  a plan change shows within a week or two. Rises across a reset are skipped.
- **Burn.** Weekly points per minute of work on each account: the same weekly rises, over the distinct minutes that
  had a response from that account between the two readings. Trusted after 30 minutes; halved past 50 points.
- **Duty.** The share of the last week's minutes that had any work routed through the daemon. Trusted after a day of
  watching. The minutes are stored as runs, so a week costs a few kilobytes at most.

A 0.7.0 `pace.json` (the windows-per-week sums alone) still loads; burn and duty then start from nothing.

### Measured against the alternatives

The benchmark (`bench_the_order_against_the_alternatives` in `rust/src/router/rank_tests.rs`, a business case kept
out of every gate) plays seeded random weeks minute by minute: 3 to 6 accounts with Pro, Max 5x and Max 20x weights,
weekly budgets part spent with random resets or not yet started, and bursty work inside a daily stretch of 10 to 16
hours. The urgency threshold was chosen on the first 24 weeks; the next 48 it never saw; the last 48 add plans without
a five-hour limit. Lapsed is weekly room (points times plan weight) that reset unused.

| Policy                                   | 24 tuned: stalled | lapsed | 48 unseen: stalled | lapsed | 48 with Ultra: stalled | lapsed |
| ---------------------------------------- | ----------------: | -----: | -----------------: | -----: | ---------------------: | -----: |
| cdeck                                    |              7025 |  21034 |              21930 |  39392 |                   8726 |  50613 |
| Earliest deadline alone (0.7.0)          |              7244 |  21129 |              22185 |  39523 |                   9010 |  50912 |
| Most room first (Node 0.6.7)             |              7114 |  32110 |              22445 |  53073 |                   9412 |  70141 |
| Round robin                              |              7111 |  28802 |              22701 |  50939 |                   8698 |  64333 |
| Least loaded                             |              7064 |  27906 |              22434 |  48876 |                   8872 |  66888 |
| Clairvoyant 6-hour rollout (tuned weeks) |              7022 |  21034 |                    |        |                        |        |

- cdeck lapses less than every other policy in all three sets, and on the tuned weeks as little as a planner that
  knows the next six hours of demand and tries every account at every minute.
- It stalls least in the first two sets. With Ultra-class plans, round robin stalls 28 minutes fewer (0.3%) while
  lapsing 27% more.
- The learned pace can be 30% off either way: lapse moves by at most 1%, stalls by at most 2.6%.
- The urgency gate is what buys the stall reduction: the same order without it (deadlines only, paced five-hour rule
  kept) stalls 7277, 22135 and 9030 minutes, and lapses 0.2% less. That 0.2% is the price of the downtime saved.

The benchmark asserts the outcome: no more lapse than any of the four other policies, and stalls within 0.5% of the
least-stalling one, in every set.

### Cost and where this sits in the literature

A decision sorts the eligible accounts once and runs the demand test over their running budgets: O(n log n) for n
accounts, about 0.6 µs in a release build for six accounts. The clairvoyant rollout, which plays the future out for
every candidate, costs about 650 µs per decision with perfect knowledge of demand that no router has.

- Earliest deadline first minimises the maximum lateness on one machine (Jackson's rule, 1955) and is optimal for
  preemptive scheduling on one processor whenever any order meets every deadline; the demand test above is the
  feasibility check for it (Baruah, Rosier and Howell, "Algorithms and complexity concerning the preemptive scheduling
  of periodic, real-time tasks on one processor", Real-Time Systems, 1990).
- Least laxity first (Mok, 1983) orders by slack the way the latest start does; cdeck uses slack only to decide
  between the two states and keeps the deadline order inside the urgent one.
- Perishable inventory is issued first-expired-first-out for the same reason the earliest reset goes first.
- No online policy is optimal for every future demand. For online allocation of reusable resources, 1 − 1/e of the
  offline optimum is the best any online algorithm can guarantee when capacities are large (Goyal, Iyengar and
  Udwani, "Asymptotically Optimal Competitive Ratio for Online Allocation of Reusable Resources", arXiv:2002.02430).
  That is why the benchmark measures against a clairvoyant planner as the practical ceiling rather than claiming
  optimality.
- Rate-limit guides for LLM APIs mostly describe round robin, least loaded or weighted spreading across keys. None of
  them weighs reset times, which is where the lapse difference in the table comes from.

## When the order is recomputed

A deadline is a moment, not a rate. Time passing does not reorder accounts by itself; only an event does. So the
daemon never polls. It recomputes the order when one of these happens:

| Event                                                                  | How the daemon learns of it                          |
| ---------------------------------------------------------------------- | ---------------------------------------------------- |
| A window resets                                                        | a timer set for the earliest reset                   |
| Some weekly room comes within 24 hours of its latest start             | the same timer                                       |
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
nothing. The prompt cache is the last thing weighed: a move makes the new account store the whole context again,
so a conversation never moves without urgency. It is decided at every request, also in the middle of a turn: storing a
conversation again is paid once, and a turn can run for hours while the quota runs out.

What an account is paid by decides whether it can be urgent at all:

| Paid by | What is left at the reset | So |
| --- | --- | --- |
| a plan of any provider, or a monthly credit | is lost | it has a deadline and draws sessions to it |
| the token | nothing was paid for it; a spending limit is no quota | it has no deadline and draws nobody; a session on it goes to a plan as soon as one has room |
| nothing: a free tier, a server of your own | costs nothing | it has no deadline |

This holds for a session of cdeck's own harness as for one of Claude Code. Where you started a session on an account
yourself, only another account of the same provider takes over, so the models stay the ones you chose; a session that
names none can go to any plan that serves its tier.

`bench_waiting_for_the_end_of_a_turn_wastes_more_quota_than_it_saves` weighs the two costs over 240 made-up weeks, with
turns from under a minute to five hours and a move at 5 minutes of work. Waiting for the turn's end saves 10 to 12 minutes
of work a week in storing and loses 64 to 69 in quota. A margin of 1.0, 2 or 3 in place of 1.5 costs more as well; 1.2 costs
0.1% less, too little to tell them apart.

- A conversation moves off the account holding its prompt cache only when the first-ranked account's time to its
  deadline is under two thirds of its own (`MOVE_MARGIN` = 1.5); then it moves at once. An account with no deadline
  always yields to one whose room is lapsing.
- Short of that it stays where its cache is, however the order shifts. A conversation with no cache yet (a new one,
  or one whose cache expired) goes to the account ranked first.

Sticky mode (each session on its own login) follows the same rule: a session keeps its own login only while no other
account's room is lapsing that much sooner. Balanced mode always takes the order.

## What you can see

The daemon keeps the order in memory and every client reads that copy:

- `cdeck router status` prints it as `rank` rows: `rank T1, T2 → pro (spend by 14:20) then ultra`, who sits out
  until when, and when the next re-rank is due.
- `cdeck account best` names the account the router ranks first and why.
- `GET /__cdeck/api/state` returns it as `ranking`, and `/__cdeck/api/events` (server-sent events) announces each
  change as `{"kind":"ranking", ...}`. The VS Code extension and the web console follow that feed and redraw when
  it speaks. A state file written outside the API (by the sync job, say) is announced as `{"kind":"files"}`.
