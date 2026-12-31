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
| a question or a request for leave, also of a child | the question, in the conversation of the main agent |
| an answer, or that the agent went on with its recommendation | the answer |
| `/btw` | your question and its answer, beside the work |
| any other command | one line |
| a wake that rang | its words |
| a rewind | which posts the session does not know any more |

A reply that was not the last words of its turn makes no post, and neither does what a child says to its lead.

## From a post to a session

You write on any machine. The machine that has the session hands it on, as an order whose id is that of the post; so a second time has no effect.

| You write | The session gets |
|---|---|
| a message | the words, with the first line of what they reply to and the passages that they quote |
| in a group | the named ones get it as a message, or the first member if you name nobody. The others learn of it with their next request |
| other words for a message | those in place of the first, if it has not read them yet; else a message that says what changed |
| an answer | the answer. If the question was closed by then: a message with what you would have chosen |
| a sign | one line with its next request. It is not woken |

## Where it lies

`~/.cdeck/fleet/inbox/<machine>/<time>.jsonl`: one book for each writer and month, a post on each line. A machine writes in its own book and copies those of the others line for line, so the
number of lines says what it lacks. A machine that was off asks for the rest when it is back. A post that you remove leaves an empty line, on every machine.

A machine that enters another fleet deletes the books of the machines of the last one.

## Calls

All are under `/__cdeck/api/` and need a sign-in at this machine.

| Call | What it does |
|---|---|
| `GET inbox` | the conversations, in the order in which they want you: open questions first, the oldest before the others, then unread, pinned, at work, quiet, put away |
| `GET inbox/{room}?after=` | one of them, from that time on (milliseconds). Each post has `about`: `is` (`unread`, `read`, `edited`, `unlearned`), its answer, signs, how a question stands |
| `GET inbox/since?at=` | what happened in each since then: said, asked, failed |
| `GET inbox/search?q=&by=&room=&has=` | posts with all those words; `has` is `question`, `picture`, `file` or `plan` |
| `GET inbox/events` | each post as it comes. After `event: again` read anew what you show |
| `POST inbox/{room}` | a message: `text` or `content`, and `thread`, `quotes`, `to`. The room of a session is named like it |
| `POST inbox/{room}/{post}/answer` | `value`, or `text` where words will do |
| `POST inbox/{room}/{post}/{edit,sign,later,remove}` | `text`; `sign`; `until_ms`; nothing |
| `POST inbox/read` | `room`: you have seen all of it |
| `POST inbox/rooms` | `kept`: `title`, `members`, `loud`, `pinned`, `archived`; with `room` for one that is there, without it for a new group |

Each of the `POST` calls takes an `id`, so that a call sent twice has one effect.
