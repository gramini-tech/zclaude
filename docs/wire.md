# What goes over which wire

Three kinds of talk, three carriers. Each says a thing once: an order, an event and a block have one definition, that of the session's log ([harness.md](harness.md)), and are carried as the
bytes that the log holds.

| Between | Carrier | What is said |
|---|---|---|
| you and a main agent | HTTP and server-sent events: the [inbox](inbox.md), and the session in AG-UI | messages, questions and their answers, plans, cards, pictures |
| main agents of a fleet, by their machines | gRPC, `cdeck.Fleet` | orders, new sessions, news, the store, files, the chat |
| a main agent and its children, by the daemon | gRPC, `cdeck.Team` | tasks for a model, commands for code, and what came of them |
| you and a [terminal](terminals.md) | gRPC, `cdeck.Deck` from the browser to the daemon and `cdeck.Holder` between the daemon and the terminal | what you type, what is drawn |

Editors that speak ACP keep that protocol ([harness.md](harness.md#in-an-editor-cdeck-acp)); tools come over MCP.

## gRPC

`rust/proto/cdeck.proto` has the services and messages, each with a word on what it is for. `sh scripts/wire.sh` makes `rust/src/wire/made.rs` of it, which is checked in, so no build needs
`protoc`; the commit hook compares the two. There is no listener and no dialler for gRPC: it runs on the HTTP/2 lines that there are.

| Service | On | Who may call |
|---|---|---|
| `Team` | the daemon's own port on loopback, or its socket in a container | the worker of a session, with a ticket for that session alone |
| `Holder` | the daemon's own port on loopback | the program that holds a terminal, with a ticket for that terminal alone |
| `Deck` | the sealed line of a browser | a browser that was let in |
| `Fleet` | the line between two machines, TLS 1.3 pinned to the keys of both | a machine of the same fleet |
| `Gate` | a line whose other end has a key that nobody here knows | anybody who wants to know whether a fleet is here, or to be let in |

A field that this version does not know passes through unread. A machine that does not have a call yet is said to need an update of cdeck, and no work is given to it.
Who sent an order is written by the daemon that took it in and never read from the sender.

### Tasks and commands

An order is for the model or for code, and `What::is_for` in `rust/src/session/order.rs` is the one place that says which. A command is executed at the next safe point, costs no request to a
model, and is answered with an `Outcome`.

| For the model | For code |
|---|---|
| `say`, `answer` | `stop`, `end`, `set`, `compact`, `rewind`, `run`, `list`, and `note`, which goes along with the next request and wakes nobody |

## AG-UI

[AG-UI 1.0](https://docs.ag-ui.com/spec/1.0) is the open protocol between an agent and what shows it. The types are in `rust/src/agui/event.rs`, by the names of the standard's schema;
`agui/tell.rs` makes the stream out of a log and is the only place that says what an event of a session means to a front end; `agui/rules.rs` holds what the standard forbids, and every
test's stream passes it.

There are two doors to the same stream. `GET sessions/{id}/ui` is for screens of cdeck: it begins anywhere, goes on for ever and after a cut
([more](harness.md#uiaftern)). `POST sessions/{id}/ag-ui` is the standard's own, for any other program: one request, one run ([more](harness.md#ag-ui)).

| Kind of event | Here |
|---|---|
| `RUN_STARTED`, `RUN_FINISHED`, `RUN_ERROR` | from the first thing that happens until nothing goes on, or all stands still at a question |
| `TEXT_MESSAGE_START`, `_CONTENT`, `_END` | what you, another session or the harness said; the text of a reply while it is written |
| `REASONING_START`, `_END`, `REASONING_MESSAGE_START`, `_CONTENT`, `_END` | the thoughts of a reply |
| `TOOL_CALL_START`, `_ARGS`, `_END`, `_RESULT` | a call, and what came of it in words |
| `STATE_SNAPSHOT`, `STATE_DELTA` | what the session is, does and is set to; its list; its children |
| `MESSAGES_SNAPSHOT` | what was said so far, for whoever begins to read |
| `ACTIVITY_SNAPSHOT`, `ACTIVITY_DELTA` | every other event, as `cdeck.<event>` with its plain words in `say`; a question, and then its answer |
| `SUBAGENT_STARTED`, `SUBAGENT_FINISHED` | a child begins; it is done, or goes on in a later run |
| `CUSTOM` | `cdeck.left_out`: something of a request that could not be used, and why |

Seven kinds are never sent, each since another one says it: `TEXT_MESSAGE_CHUNK`, `TOOL_CALL_CHUNK` and `REASONING_MESSAGE_CHUNK` are short forms of start, content and end; how a child failed is in
the result that its lead gets (`SUBAGENT_ERROR`); the steps of the work are the session's list, in the state (`STEP_STARTED`, `STEP_FINISHED`); and what a provider sends is told in the kinds above (`RAW`). An eighth,
`REASONING_ENCRYPTED_VALUE`, is of no use to a program that never talks to the provider itself: the session keeps the sealed thoughts. `usage` of a run is left out: `GET stats?session=<id>` has it from the router's ledger.
