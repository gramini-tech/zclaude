# Terminals: a shell on any machine, from wherever you are

A machine of the fleet opens terminals for you: your own login shell, as your user, outside the write fence, for everything that draws or asks (`sudo`, `vim`, `htop`, an installer). Nothing judges what
you type there and no agent sees it. You reach one from the browser deck, for any machine that the daemon you are connected to can reach, and from a terminal window in which you
have a session open with `cdeck resume` or run Native.

## Who may

Two callers, and nobody else:

- a browser that was let in, over its sealed line ([A browser](fleet.md#a-browser));
- a terminal window, for a machine that it is not on, once you have given the six digits of your authenticator there. They are asked for at each opening. `POST terminals/enter` takes them and answers
  with a pass, which the program in the window keeps in its memory and shows with each call (`x-cdeck-pass`). A pass holds for 12 hours and opens terminals and nothing else. Wrong digits count with
  those of browsers: after five, none are taken for a day.

On its own machine a window needs no call at all. What you start there runs in that window, as a child of it.

The router's token is not enough here, though it is for everything else: each Claude Code window that goes
through the router has it among its variables, so an agent could type into a shell where `sudo` is open. A session's worker, another session and an editor's agent are refused as well.

For a terminal on another machine, the daemon that you are connected to checks who asks and writes the name of the browser or of the window's machine into the call (`x-cdeck-by`). The other machine believes that from a member of
the fleet and from nobody else. Its log says who opened and ended each terminal, and when. Keys are never logged, nor their number or times.

## The calls

All under `/__cdeck/api/`, and under `/__cdeck/api/at/{machine}/` for another machine.

| Call | What it does |
|---|---|
| `GET terminals` | those of the machine: `id`, `folder`, `session`, `command`, `by`, `since_ms`, `locked`, `viewers`, `runs` (the program in front), `ended` |
| `POST terminals` `{id?, session?, folder?, ask?, command?, admin?, cols, rows}` | opens one, in the folder of that session, in `folder`, or at home. With `ask`, a question of that session, it runs what the question says; otherwise with `command` what you give it, and the session hears how that ended. `admin` opens a shell with administrator rights. Who gives an `id` of 16 hex digits can look at it at once, and gets the same one when it asks again |
| `POST terminals/enter` `{digits}` | `{pass}`, for a terminal window |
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

On Windows ending the service ends everything that the service started, by who started whom. There the program that the daemon starts hands the terminal to a second one and goes, so an update leaves
that one alone too.

## From a terminal window

In a session that you have open with `cdeck resume`, or in Native's own screen:

| You | What happens |
|---|---|
| press 1 at an agent's question for `sudo` | the window is the command's until it ends; then the session is back |
| type `!sudo …` | the same for a command of your own, in the session's folder. The agent gets its exit code and the end of its output, as after every `!` command |
| type `/terminal` | a shell on the session's machine, in its folder |

Your password is asked for before the command begins. When the session works on another machine, the six digits are asked for first, and the window then shows a terminal there: Ctrl-] leaves it, and what
runs in it goes on. A line that breaks is taken up again for half a minute, and what you typed meanwhile is sent again without anything coming twice. `--plain` has no window to give; use the browser deck.

## `sudo`

The first program in a terminal is `cdeck terminal-run`, which starts your shell or the command. It is also the one that opens `sudo`, since `sudo` remembers for each terminal apart. Your
password goes through the sealed line and a pipe into `/usr/bin/sudo -S -v`. It never passes through the terminal: any other program of yours can open a terminal that you type in and read from it, on macOS
and on Linux. cdeck writes the password nowhere. Typing `sudo` in the shell by hand works as in any window, and has that weakness.

On Windows there is no `sudo` that could be opened from afar: Windows asks for administrator rights on the machine's own screen. What needs them (`admin`, or a command that an agent wants to run with
`sudo`) therefore goes through the machine's own `ssh` server, which gives an administrator all rights and takes the password of the Windows account. cdeck makes sure that the program which listens there is
the system's service and that nobody else listens on the same port, lets no key in, and uses nothing of your own `ssh` settings. `ssh` asks for the password in the terminal; no other program can open one by
name there. Only the name of a file and the sum of its text cross `ssh`, and the other end runs nothing whose sum differs. Where the server is not installed or does not run, the terminal says how to switch
it on. When a key on the machine opens it without a password, the terminal warns you, since every program of yours could then become administrator. In a command of an agent `sudo` is a function that runs
what follows it. The agent is told that its command runs when the terminal opens, before you have given the password; a password that is refused comes back to it as the command's end.

## Your other windows

An agent could otherwise open the windows that you have on the machine and read what you type in them. On macOS the write fence of a command leaves out all terminals that are open when the command
starts. A terminal that the command opens itself works (`script`, `expect`, `tmux`). A window that you open while a long command runs is not covered. On Linux the fence can only grant and never take away,
so this is open there, as are Claude Code's own commands, which do not run in cdeck's fence.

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
| the calls, and who may make them | `rust/src/link/terminals.rs`, `rust/src/link/passes.rs`, `rust/src/link/page.rs` |
| a terminal window | `rust/src/deck/window.rs`, `rust/src/terminal/here.rs` |
| administrator rights on Windows | `rust/src/terminal/elevated.rs` |
| the messages | `rust/proto/cdeck.proto` |
