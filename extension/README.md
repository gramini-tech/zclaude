# cdeck for VS Code

A `cdeck` item in the status bar that shows how much of each Claude Code account is left and switches the
account Claude Code sessions start on, for the whole machine or for one folder.

## What it does

The item names the account a new session here starts on: `cdeck work` for the profile `work`, `cdeck <you>`
(the local part of the address) for your default login, `cdeck auto` for whichever account the router
ranks first. A pin mark means this folder has an account of its own; a warning mark means the claude
shims are not installed, so the editor's sessions do not follow cdeck yet. A second item shows the
permission mode new sessions start in (`claude`, `auto`, `edits` or `bypass`); clicking it moves to
the next mode. Hovering the first opens the panel.

The panel has one row per account and one equal column per window: the rolling 5 hours, the week, and
each model's own week, titled with its tier (`T1 (Fable)`). Each shows a percentage, the time to its
reset and a bar; the clock time is in the tooltip. A window with nothing running shows no time, and a
dash means the plan has no such limit. The default login shares a row with the profile that is the same
account. Icons say the
rest, and every one names what it does in its tooltip:

- a check: new sessions start here; a pin: this folder is pinned here, and a click unpins it;
- a pulse: the account answering now, and for which sessions;
- a dot and a number: the sessions open on it, filled while one is working;
- play: start new sessions on this account (`cdeck use`);
- a padlock: lock the account so no new work goes to it, or, closed, why it is locked;
- a red error in place of the numbers: the login has expired, or is signed out.
  The link under it names the account to sign in as and opens a terminal running `cdeck account login
<name>`; for the default login, use `/login` in Claude Code. The status bar turns red and names the
  account too, and a notice asks once.

The line of column titles has the router (a click turns it on or off), the roles mode when roles are
in use, and the fleet (a click opens its page), then refresh, add an account, the console and the menu. Sentences
appear under the accounts only when something needs you. Which account each kind of work goes to next,
and by when an account must start being spent, is in the console and `cdeck router status`; [how
cdeck chooses an account](https://github.com/gramini-tech/zclaude/blob/main/docs/ranking.md) explains
it.

Clicking the item opens a menu in sections:

- **New sessions start on**: Auto, the default login and each profile, with their usage and resets.
- **This folder**: pin it to an account, or unpin it (`cdeck pin`).
- **Router**: sticky, balanced or off.
- **More**: the fleet, add an account (a terminal, because signing in needs a browser),
  remove one behind a confirmation, refresh usage past the cache, and turn cdeck off.

A command that needs a terminal (signing in, adding an account) opens one in the
editor area running cdeck itself, not typed into a shell.

After a switch, sessions already open move to the new account at their next turn boundary, with no
reload: the wrapper `cdeck setup shims` installs relays each panel's claude and ends it there, and
the panel's next message starts a new claude on the new account, resuming the same transcript.

Your machines share their accounts as a [fleet](https://github.com/gramini-tech/zclaude#sessions-that-stay-native-and-the-deck). When one
asks to join, a notification shows its name and six digits, with **Accept** and **Refuse**: accept it only if its own screen shows the
same digits. On the machine that joins, the editor asks whether they are the same.

The status bar, its hover and the mode item refresh whenever the cdeck daemon announces a change
on its event stream (the account in use, a pin, the mode, the router, the fleet, a profile, a new order),
and reads only what that change can have moved. Nothing is polled; focusing the window redraws from
memory. When the daemon is not running the item says
so, with the command that starts it, and comes back by itself once it does.

**cdeck: Turn cdeck off** (also the last row of the item's menu) is the kill switch: every new
Claude Code session, here and in every terminal, starts on your default login as if cdeck were not
installed, and the sessions open here move at their next turn boundary. **cdeck: Turn cdeck back
on** restores the shims and routing as they were.

## Teams and their questions

A third item counts the sessions on this machine that cdeck follows, which it calls teams:
`$(question) 2` in the error colour while 2 wait for an answer, `$(sync~spin) 2` while 2 work, and
nothing on screen while none does. Its hover lists them by title and project. One click opens the team
that has waited longest; when none waits, the list opens. A session another one started counts for the
one you talk to, and its questions count too.

**cdeck: Sessions** lists the teams: those that wait first, then those that work, then the rest by last
activity, this folder's first in each, and **New session in this folder**, which asks for the folder when
the window has several, and for the machine when you have more than one: this one, then the one with the
most room. The project is cloned there when it is missing. A team opens in the chat.

Each question is said once, in one line, in the window in front, and holds nothing up. **Answer** opens the
team's page at the question: it stands after the last line of the conversation, so what led to it is right
above, with each option as a card and **Send answer** always in sight. A permission that fits the line whole
can be given there and then (**Allow once**, **Deny**, or **Open** for the longer grants), and so can a choice
of up to three options. Dismissing sends nothing, and the team goes on waiting. An answer given somewhere
else first is said once, quietly. A session opened in an editor is asked in its own window there.
`cdeck.askInEditor` turns the messages off; the item stays.

The console tab is light or dark as the editor is. When its sign-in ends, it opens itself again where it was.

## The chat

The cdeck icon in the side bar holds the sessions of all your machines and, one click further, the chat with one of
them. It is the page that the console and your phone show, so a session reads the same on each and an answer given on
one closes the question on all. Closing the chat leaves the session at work; the next time it opens where it was. The two
buttons above it start a session in this folder and open the chat in a tab of its own, one for each session if you like.

What only the editor can do:

- **open**, beside a change, shows it as VS Code's own diff. Both sides are what the session kept, so a change of last week or
  of another machine opens too; the right side is your file itself as long as it is still as the session left it.
- A path in a reply or a call, such as `src/cart.rs:12`, opens the file at that line, for a session on this machine.
- **cdeck: Put the marked text into the message** (also in the context menu of marked text) names file and lines in the message box, as
  `@src/cart.rs#L3-L20`. For a session on another machine, or a file that is not saved, the text itself goes in. Nothing is sent
  until you send it.

Usage, the fleet and the other pages open in the console tab.

## How the editor reaches the account

Every cdeck profile is its own `CLAUDE_CONFIG_DIR` with its own login. `cdeck setup shims`
writes a wrapper, `~/.cdeck/bin/claude-vscode-wrapper`, and points Claude Code's
`claudeCode.claudeProcessWrapper` user setting at it in every installed editor. Claude Code reads that
setting for each session it starts, so this works without a reload. The wrapper runs `cdeck exec`:
the folder's pin, else the machine's active account, decides the config directory, and the bundled
claude starts in it. Nothing names a profile in your settings, and Z.ai profiles work too, since their
key goes into the process environment.

A wrapper someone else set is left alone. `cdeck setup shims --remove` removes cdeck's own. The
CLI is the one writer of that setting: this extension only asks it to.

This extension never sees a login or a key: the daemon has them.

## What it needs

The Rust [cdeck](https://github.com/gramini-tech/zclaude) on the machine, with its daemon running
(`cdeck setup services` installs it as a service; `cdeck router serve` runs it in a terminal):

```sh
curl -fsSL https://gramini-tech.github.io/zclaude/install | bash
```

When the daemon running has no API (a cdeck older than the Rust one) the item says so and offers
`cdeck self update`. The extension speaks to cdeck only through the Rust daemon's API over HTTP
(`/__cdeck/api/...`), finding it as the command line does: `CDECK_HOME`, else `~/.cdeck`, then
`router/router.json` for the port and the token. It spawns no `cdeck` command to read or change
anything, and it follows the daemon's change feed (`api/events`, server-sent events) so that every
change is shown as the daemon announces it. The binary itself runs only in a
terminal: for signing in, adding an account or updating. The extension holds no credential logic of its own.

If VS Code was started from the dock on macOS its `PATH` is not your shell's, so the extension also
looks where the Rust installer puts cdeck: `~/.cdeck/bin` (or `$CDECK_HOME/bin`), a link in
`~/.local/bin` or `~/bin`, and Homebrew. When it still cannot find cdeck, a command that needs the
binary (signing in, updating) says so; set `cdeck.path`. Reading the status bar
needs no binary, only the daemon.

## Settings

| Setting             | Default | What it does                                                                                         |
| ------------------- | ------- | ---------------------------------------------------------------------------------------------------- |
| `cdeck.path`        | `""`    | Where the `cdeck` command is. Empty means search `PATH` and the usual install locations.             |
| `cdeck.showUsage`   | `true`  | Show each account's usage reading in the hover. The daemon caches each reading.                      |
| `cdeck.askInEditor` | `true`  | Say each question a session waits for, once, in the focused window. The item counts them either way. |

## Notes

- Local model servers (`cdeck account add <name> --provider local`) show as your own server, with no
  limits: they take subagent work through the router and are never offered as an account to use or pin.
- Two profiles signed in to one account report one quota, so their rows show the same numbers, and each
  row names the other.
- Installing or updating the extension needs a window reload; VS Code offers it.

## Licence

MIT, © 2026 Gramini Labs. Part of [cdeck](https://github.com/gramini-tech/zclaude), built by
[Gramini Labs](https://gramini.com).
