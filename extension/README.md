# zclaude for VS Code

A `zc` item in the status bar that shows how much of each Claude Code account is left and switches the
account Claude Code sessions start on, for the whole machine or for one folder.

## What it does

The item names the account a new session here starts on: `zc work` for the profile `work`, `zc <you>`
(the local part of the address) for your default login, `zc auto` for whichever account the router
ranks first. A pin mark means this folder has an account of its own; a warning mark means the claude
shims are not installed, so the editor's sessions do not follow zclaude yet. A second item shows the
permission mode new sessions start in (`claude`, `auto`, `edits` or `bypass`); clicking it moves to
the next mode. Hovering the first opens a table with one row per account: your default login first,
then every profile `zclaude` knows. Each row has the rolling 5-hour window, the week and the separately
metered weekly window for each model, with a bar and the time the window resets, plus how many Claude
Code sessions are open on that account.

The hover leads with the account new sessions start on and a **Switch** link, then one line each for
the router and sync with their next action, then the live order. The order says, for each class of
work (fable, opus, sonnet, haiku), which account it goes to next, in bold, then the accounts after it.
An account with a deadline says when its remaining room must start being spent: `spend by 14:20`, or
`Sat 14:20` beyond a day. An account with nothing running waits as a reserve and says no time. Classes
that share an order share a line. [How zclaude chooses an
account](https://github.com/gramini-tech/zclaude/blob/main/docs/ranking.md) explains the order.
In the table each row has a **Use** link, which makes it the machine's account (`zclaude use`); a row
whose login has expired has a **Sign in** link that opens a terminal running
`zclaude account login <name>`. For the default login Claude Code asks for its own sign-in, so there
is no link.

Clicking the item opens a menu in sections:

- **New sessions start on**: Auto, the default login and each profile, with their usage.
- **This folder**: pin it to an account, or unpin it (`zclaude pin`).
- **Router**: sticky, balanced or off.
- **More**: set up or run sync, add an account (a terminal, because signing in needs a browser),
  remove one behind a confirmation, refresh usage past the cache, and turn zclaude off.

A command that needs a terminal (signing in, adding an account, setting up sync) opens one in the
editor area running zclaude itself, not typed into a shell.

After a switch, sessions already open move to the new account at their next turn boundary, with no
reload: the wrapper `zclaude setup shims` installs relays each panel's claude and ends it there, and
the panel's next message starts a new claude on the new account, resuming the same transcript.

With [sync](https://github.com/gramini-tech/zclaude#sync-the-same-profiles-on-every-machine) on, the
item shows sync's state and, when another machine asks to join, a notification with that machine's
label and six-digit code and **Allow** / **Deny**: allow it only if the other screen shows the same
code. Commands also turn the router on and off and start, run and stop sync.

The status bar, its hover and the mode item refresh whenever the zclaude daemon announces a change
on its event stream (the account in use, a pin, the mode, the router, sync, a profile, a new order),
and again when the window is focused. Nothing is polled. When the daemon is not running the item says
so, with the command that starts it, and comes back by itself once it does.

**zclaude: Turn zclaude off** (also the last row of the item's menu) is the kill switch: every new
Claude Code session, here and in every terminal, starts on your default login as if zclaude were not
installed, and the sessions open here move at their next turn boundary. **zclaude: Turn zclaude back
on** restores the shims and routing as they were.

## How the editor reaches the account

Every zclaude profile is its own `CLAUDE_CONFIG_DIR` with its own login. `zclaude setup shims`
writes a wrapper, `~/.zclaude/bin/claude-vscode-wrapper`, and points Claude Code's
`claudeCode.claudeProcessWrapper` user setting at it in every installed editor. Claude Code reads that
setting for each session it starts, so this works without a reload. The wrapper runs `zclaude exec`:
the folder's pin, else the machine's active account, decides the config directory, and the bundled
claude starts in it. Nothing names a profile in your settings, and Z.ai profiles work too, since their
key goes into the process environment.

A wrapper someone else set is left alone. `zclaude setup shims --remove` removes zclaude's own. The
CLI is the one writer of that setting: this extension only asks it to.

zclaude 0.3 pinned a workspace with a `CLAUDE_CONFIG_DIR` entry in `claudeCode.environmentVariables`.
Current Claude Code reads that setting from user settings only, so a workspace entry did nothing. The
extension moves such an entry to `zclaude pin` (or, in user settings, to `zclaude use` when the
default login is active) and removes it.

This extension never moves a login. Copying OAuth tokens between login stores gave one single-use
refresh token two owners and logged people out, which is why zclaude chooses a directory per session
instead.

## What it needs

The Rust [zclaude](https://github.com/gramini-tech/zclaude) on the machine, with its daemon running
(`zclaude setup services` installs it as a service; `zclaude router serve` runs it in a terminal):

```sh
curl -fsSL https://gramini-tech.github.io/zclaude/install | bash
```

When the daemon running has no API (a zclaude older than the Rust one) the item says so and offers
`zclaude self update`. The extension speaks to zclaude only through the Rust daemon's API over HTTP
(`/__zclaude/api/...`), finding it as the command line does: `ZCLAUDE_HOME`, else `~/.zclaude`, then
`router/router.json` for the port and the token. It spawns no `zclaude` command to read or change
anything, and it follows the daemon's change feed (`api/events`, server-sent events) so that every
change is shown as the daemon announces it. The binary itself runs only where a terminal-style channel
is needed: `sync on --editor` and `sync login --editor` (one JSON line per step on stdout, the
recovery passphrase on stdin), and a terminal for signing in, adding an account or updating. It holds
no credential logic of its own: every Keychain read happens in the daemon, which is also where the
tests for that live.

If VS Code was started from the dock on macOS its `PATH` is not your shell's, so the extension also
looks where the Rust installer puts zclaude: `~/.zclaude/bin` (or `$ZCLAUDE_HOME/bin`), a link in
`~/.local/bin` or `~/bin`, and Homebrew. When it still cannot find zclaude, a command that needs the
binary (setting up sync, signing in, updating) says so; set `zclaude.path`. Reading the status bar
needs no binary, only the daemon.

## Settings

| Setting             | Default | What it does                                                                               |
| ------------------- | ------- | ------------------------------------------------------------------------------------------ |
| `zclaude.path`      | `""`    | Where the `zclaude` command is. Empty means search `PATH` and the usual install locations. |
| `zclaude.showUsage` | `true`  | Show each account's usage reading in the hover. The daemon caches each reading.            |

## Notes

- Local model servers (`zclaude account add <name> --provider vllm`) are listed as "load balancing"
  with "no limits: your own machine": they take subagent work through the router and are never offered
  as an account to use or pin.
- Two profiles signed in to one account report one quota, so their rows show the same numbers. The hover
  says so above the table.
- The order the hover shows is the daemon's live ranking, the same one `zclaude router status` prints
  and the router routes by; the item's commands only turn the router on and off. How the ranking is
  made, and when the daemon recomputes it, is [docs/ranking.md](https://github.com/gramini-tech/zclaude/blob/main/docs/ranking.md).
- Installing or updating the extension needs a window reload; VS Code offers it.

## Licence

MIT, © 2026 Gramini Labs. Part of [zclaude](https://github.com/gramini-tech/zclaude), built by
[Gramini Labs](https://gramini.com).
