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
| `POST terminals` `{session?, folder?, ask?, cols, rows}` | opens one, in the folder of that session, in `folder`, or at home. With `ask`, a question of that session, it runs what the question says |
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

## An agent's `sudo`

An agent cannot use `sudo`: its commands run in the write fence, and it has no password. So when one of Native's commands runs `sudo`, the command waits and you get a question, in every mode, also in the
one that asks for nothing. Rules and hooks that refuse the command still do so first, and in plan mode it is refused. `sudo -n`, which never asks for a password, runs as before, and so does a command in
which `sudo` is only text. A session in a container is told to put what it needs into the project's image, since nobody is root in there.

1. The question holds the whole command, its folder, the reason, and the files it names that agents can write, each with its text.
2. You run it, change it, or say no with your words. A change comes back as a new question.
3. `POST terminals` with the question's id opens the terminal. What runs there is what the question says, whatever else the call holds. When one of its files has changed since you read it, nothing
   opens and the question comes again with the new text. That is looked at once more when you give the password.
4. Your password goes to `sudo` before the first word of the command runs. The command runs in `bash -o pipefail`, where `sudo` is `/usr/bin/sudo` whatever the `PATH` says.
5. The agent works on from the moment that the command begins. At its end it gets the exit code and the last 16 KB of the output, with the secrets masked that the logs mask too.

Only you can answer. A lead, the session that started this one, an editor and an AG-UI program cannot, and neither can the router's token say that a command runs or how it ended. An editor shows the
question as words, and can only say no.

The command is known by its text. `bash -c 'sudo …'` and a script that calls `sudo` are not seen; they fail in the fence, and the agent is told to start the command with `sudo` itself. A file is
looked at when you read, when you press and when you give the password, and something may still change it in the moment after that.

| What | Where |
|---|---|
| which commands want root | `rust/src/native/command/sudo.rs`, `rust/src/native/gate/hands.rs` |
| what the session hears | `rust/src/terminal/told.rs`, `rust/src/router/sessions/hands.rs` |
| the daemon's side, the holder, the terminal | `rust/src/terminal/` |
| the calls, and who may make them | `rust/src/link/terminals.rs`, `rust/src/link/page.rs` |
| the messages | `rust/proto/cdeck.proto` |
