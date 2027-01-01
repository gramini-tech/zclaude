# Terminals: a shell on any machine, from wherever you are

A machine of the fleet opens terminals for you: your own login shell, as your user, outside the write fence, for everything that draws or asks (`sudo`, `vim`, `htop`, an installer). Nothing judges what
you type there and no agent sees it. You reach one from the browser deck, for any machine that the daemon you are connected to can reach.

## Who may

Only a browser that was let in, over its sealed line ([A browser](fleet.md#a-browser)). The router's token is not enough here, though it is for everything else: each Claude Code window that goes
through the router has it among its variables, so an agent could type into a shell where `sudo` is open. A session's worker, another session and an editor's agent are refused as well.

For a terminal on another machine, the daemon that you are connected to checks who asks and writes the browser's name into the call (`x-cdeck-by`). The other machine believes that from a member of
the fleet and from nobody else. Its log says who opened and ended each terminal, and when. Keys are never logged, nor their number or times.

## The calls

All under `/__cdeck/api/`, and under `/__cdeck/api/at/{machine}/` for another machine.

| Call | What it does |
|---|---|
| `GET terminals` | those of the machine: `id`, `folder`, `session`, `command`, `by`, `since_ms`, `locked`, `viewers`, `runs` (the program in front), `ended` |
| `POST terminals` `{session?, folder?, cols, rows}` | opens one, in the folder of that session, in `folder`, or at home |
| `POST terminals/{id}/unlock` `{password?}` | opens `sudo` in it: `{open, refused}`. Without a password it says whether one is needed |
| `DELETE terminals/{id}` | hangs up, and ends what goes on after 2 s: `{still}` names what runs as somebody else and could not be ended |
| `POST terminals/{id}/line` | gRPC, `cdeck.Deck/Terminal`: what you type and see |

On the `line`, the first word is a `View`: who looks (a new name for each loaded page), the byte from which on the page lacks what was drawn, and its size. After that:

- **Keys carry a number**, the count of bytes that this page typed before. What was sent twice counts once, and a gap ends the call. `Drawn.taken` says how far the machine has got, so a page that lost its
  line sends the rest again.
- **`Drawn.end`** is the number of the last byte in it. A page that comes back asks from there on. The machine holds the last 1 MB; where that is not enough, or a page is more than 256 KB behind,
  it gets the screen as it stands, with `anew`, and starts from an empty one.
- **A page says what it has drawn** (`seen`). No more than 256 KB are ever under way to it, so a command that floods the screen does not hold up the key that ends it.
- **The size is that of whoever typed last.** `Drawn.size` tells it to the others.
- What programs ask of a terminal (its colours, where the cursor is) is answered by the machine alone. A page must not answer, or two pages would answer twice.

What follows a key goes out at once, and the rest every 50 ms.

## How it runs

Each terminal is a program of its own, `cdeck terminal-holder`, which the daemon starts and which dials the daemon, as a session's worker does. An update or a restart of the daemon therefore leaves an
`apt upgrade` alone: the holder dials again until the new daemon answers. Its ticket comes on its standard input and is good for that one terminal.

It ends with its shell, when you end it, or after 12 hours in which nobody looked or typed and nothing was drawn.

On Windows ending the service also ends the terminals, because the service manager ends everything that the service started.

## `sudo`

The first program in a terminal is `cdeck terminal-run`, which starts your shell or the command. It is also the one that opens `sudo`, since `sudo` remembers for each terminal apart. Your
password goes through the sealed line and a pipe into `/usr/bin/sudo -S -v`. It never passes through the terminal: any other program of yours can open a terminal that you type in and read from it, on macOS
and on Linux. cdeck writes the password nowhere. Typing `sudo` in the shell by hand works as in any window, and has that weakness.

| What | Where |
|---|---|
| the daemon's side, the holder, the terminal | `rust/src/terminal/` |
| the calls, and who may make them | `rust/src/link/terminals.rs`, `rust/src/link/page.rs` |
| the messages | `rust/proto/cdeck.proto` |
