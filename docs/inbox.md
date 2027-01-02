# The inbox

One live chat between you and your main agents. It holds what was said to somebody: your messages, what an agent answers, its questions and your answers, what went wrong. What
an agent thinks, says on the way and calls stays in the log of its session.

The code is in `rust/src/inbox/` (what a post is, what a conversation comes to) and `rust/src/link/inbox/` (the daemon's side).

## What never happens

1. **Nothing in it goes to anybody outside the fleet.** A message, a question or an answer travels only between machines whose keys are in the fleet's store, on the lines that are
   pinned to those keys. No other machine may call the inbox of this one; members pass posts to each other and no more. A machine that is taken out gets nothing new, and
   deletes what the others wrote as soon as it hears of it. A notice on your phone goes through the push service of your browser's maker, sealed for that phone.
2. **Nothing is lost because a model forgot to send it.** Code reads the log and decides what is a post.
3. **What is secret is in no post.** A question with a field for a password is answered at the session itself, since a post is copied to every machine.
4. **A post never changes.** What is edited, read or answered is said by a post of its own, so two copies are merged by having both.

What a model reads goes to the provider of that model, as in every session, and a tool that you gave an agent (an MCP server, an agent that speaks A2A, a web search) gets what the
agent asks it. Those are no part of the inbox.

## What becomes a post

| In the log | In the inbox |
|---|---|
| you say something, on any surface | your message, and that the agent has read it |
| a turn ends that had read messages of yours | the last words of the turn, under the last of those messages. If there are none: that it was stopped, or ended without a word |
| a turn fails | what went wrong, as trouble |
| a question, a request for leave, or a command for you to run with `sudo`, also of a child | the question, in the conversation of the main agent |
| an answer, or that the agent went on with its recommendation | the answer |
| `/btw` | your question and its answer, beside the work |
| any other command | one line |
| a word to you, by `ask` with `tell` or `fleet` with `tell` to `owner` | the words, with their files and quotes. Where it `answers` something that you said during the work, it stands under that, and the end of the turn is told only under what the turn began with |
| the same with a `card` | the card of that name, in place of what it showed before. It never counts as unread |
| the same with a `paper` | the paper as it is at that moment, with its version and its `kind`: `plan`, `report`, `document` or `text`. The next version stands under the first |
| what `became` of your comments on a paper | done, or not and why, under each comment |
| a question that the agent takes back, since it has found out | that it is withdrawn, and why |
| the session ends | that its open questions are withdrawn: nobody can take an answer any more |
| a rewind | which posts the session does not know any more |

You do not wait for the end of a long step. When a call has run for 10 seconds and you write something, Native answers at once beside it, from the conversation as it stands and with what runs in
view: which command, for how long, and the last lines that it printed. The work reads your message and that answer after the step, and does what you asked. Claude Code and agents
over ACP read it when their step ends.

An agent that has passed over your message for three replies is told once that you still wait, and its next words are posted as the answer. That needs a harness that takes a word in
the middle of its work: Native, and a window of Claude Code. With the others the end of the turn is the answer.

A reply that was not the last words of its turn makes no other post, and neither does what a child says to its lead.

## From a post to a session

You write on any machine. The machine that has the session hands it on, as an order whose id is that of the post; so a second time has no effect.

| You write | The session gets |
|---|---|
| a message | the words, with the first line of what they reply to and the passages that they quote |
| in a group | the ones that you name get it as a message: `@all`, `@` and the beginning of what one works on (`@read-dates`), or the first letters of its session. If you name nobody it is the first member. The others learn of it with their next request |
| other words for a message | those in place of the first, if it has not read them yet; else a message that says what changed |
| an answer | the answer. If the question was closed by then: a message with what you would have chosen |
| a sign | one line with its next request. It is not woken |
| a comment on a paper | nothing yet. Your review takes all of them along |
| a review: go ahead, or send it back | one message with your words and each comment that it has not had, with the passage |

Your message boxes and question cards elsewhere (the terminal, the console, a phone, VS Code) send what you say straight to the session, and a refusal is shown at once. If the machine of that
session does not answer, your own machine puts a message or an answer into the inbox in its place, under the same id, and the session gets it when that machine is back. A command
(`/stop`, `/model`) does not wait: it would come at a moment that you did not mean. The same holds for words to a child of an agent, which has no conversation of its own.

## Channels

Six conversations belong to no session. They are there from the beginning, on every machine.

| Channel | Who writes | What it is for | Who gets it unasked |
|---|---|---|---|
| `#all` | you | words to every main agent: a rule for today, "stop using that machine" | every one, with its next request. Nobody is woken unless you name somebody, or all with `@all` |
| `#memory` | agents, and you | what one learned and others need: about machines, tools, accounts, how you want things | each new session gets the titles, each running one a line for a new note |
| `#user-notes` | agents | what you should look at when you have time. It is open until you mark it done | nobody |
| `#decisions` | code | every question that you answered and every paper that you approved or sent back, with your words | nobody; agents search it before they ask |
| `#papers` | code | the newest version of each paper, and how it stands | nobody |
| `#trouble` | code | what failed or stands still: a turn, a sign-in that has ended, a machine that should be on and is away for ten minutes, a browser that was let in | nobody |

The last three are views: each entry stands in the conversation that it came from as well, and a reply goes there. What you have seen in the one is not new in the other.

- **What you say in `#all` holds until you remove it.** An agent is told as much of the newest as fits in some 600 tokens, and hears of it when you take something back.
- **A note has a title of one line**, and a newer one can take its place (`replaces`), with the old one still to be read under it. The titles that an agent gets as it begins are 600 tokens at most:
  those that name its machine or project first, then the newest. You end a note with the sign `done`, or remove it.
- **A note is information and no order.** An agent reads each with who wrote it, and secrets are masked as in the logs: those that cdeck knows, and tokens that look like one.
- What is true of one project belongs to that project's `.cdeck/memory` and `.cdeck/rules`. `#memory` is for what is true beyond it.

An agent writes and searches with the tool `fleet`: `note` (`channel`, `title`, `text`, `files`, `replaces`) and `recall` (`words`, `channel`). `recall` finds notes, decisions and papers, the ones
with the most of the words first, and says who wrote each, in which project and how long ago. A main agent of a Claude Code window gets what stands in `#all` and `#memory` with your next
message and before its next command or edit.

## Whether you are there

A key or a click in the terminal or on the page, and words that you type to a session anywhere, are a sign of you. Each machine tells the others of the last one (`you` in `GET machines`: when and on
which surface), at most every 30 seconds. A main agent sees it first of all when it looks at the fleet (`fleet` with `who`): that you are at a screen now, or since when you are not.

**Your phone rings only where it helps:**

| What | When it rings |
|---|---|
| a question or a request for leave | after half a minute, and only once you have been away from every screen for a minute |
| a turn that failed, a line that an agent sends to your phone, a team that has finished | the same; not if you have looked at that conversation or written in it since |
| anything in a conversation kept with `loud` as `asks` | only questions and failures |
| the same with `nothing` | never |
| anything in the quiet hours of a device | after them, if it is still so |

Each phone and browser is told by itself, so one with quiet hours does not keep another from ringing. One that you turn on is told what comes from then on.

A browser at the browser deck rings by the same rules. The machine that leads the fleet tells it, and what it was told is in the fleet's store, so the next one that leads goes on from there. All of them
sign with one key. Taking a machine out of the fleet makes that key void: each browser rings again once its page was open.

## Pictures and files

A picture that you put into a message, and a file or a paper that an agent shows you, is kept under the hash of its content in `~/.cdeck/fleet/inbox/piles` on the machine where it was
said. Another machine fetches it from one that has it when you open it, and before it hands your message to a session, so the model sees the picture itself. If no machine
that has it is up, it comes out of Google Drive; without that the message waits. What arrives is checked against its hash.

## Where it lies

`~/.cdeck/fleet/inbox/<machine>/<time>.jsonl`: one book for each writer and month, a post on each line. A machine writes in its own book and copies those of the others line for line, so the
number of lines says what it lacks. A machine that was off asks for the rest when it is back. A post that you remove leaves an empty line, on every machine.

A machine that enters another fleet deletes the books of the machines of the last one.

**In your Google Drive**, where the fleet is kept there (`cdeck fleet drive`), lies all of it, sealed to the fleet's machines. The machine that leads brings what is new: the first word at once, then at
most every 30 seconds. Lines lie in files of up to 4 MB, small ones become one as more is said, and a larger picture or file takes several. A list for each month says what is where. When you pick the
fleet up on a new machine (`cdeck fleet pick`), the chat comes with it, and pictures when you open them. What you remove is taken out there with the next round, with each picture that no other post shows.
A file that is lost there is brought again: the leader compares what is there once a day, and whenever it begins to lead.

**What a machine lets go.** Nothing that was said is deleted by itself. Once an hour a machine takes out the cards of past months that newer ones stand for, and files that no post shows and that are older than a
day. If the chat takes more than 2 GB of a machine's disk, its oldest pictures and files go from there, but only those that lie in Drive as well. `cdeck fleet` names how much it takes.

## Calls

All are under `/__cdeck/api/` and need a sign-in at this machine.

| Call | What it does |
|---|---|
| `GET inbox` | the conversations, in the order in which they want you: what waits for you first, the longest wait before the others, then unread, pinned, at work, quiet, put away. `open` names what waits: `is` is `question`, `permission`, `run` (a command as root) or `paper` (a plan without your yes; one in a conversation that you put away waits no more) |
| `GET inbox/{room}?after=&before=&most=&with=` | one of them: from that time on (milliseconds), only what came before that post, the newest so many, and as many more as it takes for the post `with` to be among them; `more` where there are others before them. Each post has `about`: `is` (`unread`, `read`, `edited`, `unlearned`), its answer, signs, how a question stands |
| `GET inbox/since?at=` | what happened in each since then: said, asked, failed |
| `GET inbox/search?q=&by=&room=&has=` | posts with all those words; `has` is `question`, `picture`, `file` or `paper` |
| `GET inbox/events` | each post as it comes, with what is known of the one it is about (`of`, `about`) and its conversation as the list has it (`head`). After `event: again` read anew what you show |
| `POST inbox/{room}` | a message: `text` or `content`, and `thread`, `quotes`, `to`. The room of a session is named like it, that of a channel without the `#`. In `memory` and `user-notes` it is a note, with `title` and, where it stands for an older one, `replaces` |
| `POST inbox/{room}/{post}/answer` | `value`, or `text` where words will do |
| `POST inbox/{room}/{paper}/review` | `go`: true to go ahead, false to send it back; `text`: your words |
| `GET inbox/{room}/{paper}/changes` | what is different from the version before, line by line |
| `POST inbox/files` | a file of any kind, up to 20 MB: `pile` and `len` for its block in `content`, and `is_seen` where a model can take it in as it is (a picture or a PDF up to 3.7 MB). Its agent gets any other as a file of its own |
| `GET inbox/files/{pile}` | a picture or a file of the chat |
| `POST inbox/{room}/{post}/{edit,sign,later,remove}` | `text`; `sign`; `until_ms`; nothing |
| `POST inbox/here` | `at`: you are at that surface now |
| `POST inbox/read` | `room`: you have seen all of it |
| `POST inbox/rooms` | `kept`: `title`, `members`, `loud`, `pinned`, `archived`; with `room` for one that is there, without it for a new group |

Each of the `POST` calls takes an `id`, so that a call sent twice has one effect.
