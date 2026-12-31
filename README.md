# cdeck

One command deck for the coding sessions on all your machines. Run [Claude Code](https://claude.com/claude-code) on more
than one account and keep a session going across them, or run cdeck's own harness, Native, on nearly any provider. See
what every session does, answer what it asks and give it work, from a terminal, a browser or your editor.

<p align="center">
  <img src="site/logo.svg" alt="cdeck" width="560">
</p>

<p align="center"><a href="https://gramini-tech.github.io/zclaude/">gramini-tech.github.io/zclaude</a></p>

Every command, with the options each takes, is in `cdeck help` and `cdeck help <topic>` (start, run,
switch, account, usage, router, sync, setup, self). This page explains how it all works.

cdeck is one binary, written in Rust. A daemon of its own routes the requests, keeps the sessions and serves one API to
the command line, the VS Code item and the web console. Version 0.7.0 and older
had another name: `cdeck self install` moves a machine from that version with its accounts and logins, and `cdeck self restore-home` moves
it back.

## The thing it fixes

Claude Code keeps one login per machine. Sign in to a second account and the first is signed out,
the VS Code extension along with it, so a work seat and a personal plan mean signing in and out all
day. And every plan has a rolling five-hour window that ends without warning, with nothing to tell
you which of your other accounts still has room.

```console
$ claude
…
✗ 5-hour limit reached. Resets at 7:50 pm.

$ # you have a personal plan too, but using it
$ # means signing out of work until tomorrow
```

With cdeck, the request that would have failed goes to another account you already pay for:

```console
$ cdeck work
…
  work's window fills up mid-task
… and it keeps going

$ cdeck router log
19:32  200  opus  any→work       8129ms
19:41  200  opus  any→personal   7204ms  2 tries
```

Same session, same terminal, nothing restarted.

## It never touches your default login

cdeck does not write the login plain `claude` uses: not the Keychain item `Claude Code-credentials`,
not `~/.claude.json`. It never copies a credential from one store into another. Each profile is its own
`CLAUDE_CONFIG_DIR` with its own login, and cdeck's whole job is to start `claude` inside one.

The reason is that an Anthropic refresh token is single-use, so one login in two stores signs itself
out ([One refresher per login](#one-refresher-per-login)). With nothing global written, a
`claude /login` made anywhere else cannot confuse cdeck, and nothing cdeck does can sign you out
of it. Switching accounts for the whole machine moves no login either: `cdeck use work` records
which account new sessions start on, and the `claude` shim starts every new claude in that
directory:

| You want                                               | Do this                                                                                 |
| ------------------------------------------------------ | --------------------------------------------------------------------------------------- |
| every terminal and editor on another account           | `cdeck use work` (the install puts the shims in)                                        |
| one folder on its own account                          | `cdeck pin work` in it, or "Pin this folder" in the VS Code item                        |
| each new session on the account the router ranks first | `cdeck use auto`                                                                        |
| carry a conversation on after a window fills           | `cdeck use <other>`; an editor session moves by itself, a terminal one with `claude -c` |
| a session that carries on mid-turn, unattended         | the [router](#routing-one-router-your-accounts-and-your-own-models)                     |
| one terminal on another login, nothing else            | `cdeck account shell work`                                                              |

## What people use it for

**Two accounts, both live.** A company seat in one terminal and your personal plan in another, at
the same time, each with its own login ([Several accounts at once](#several-accounts-at-once)). The
account you were already signed into carries on working in VS Code and in plain `claude`.

**Carry on past a limit.** With the router on, a session picks an account for every request instead
of once at startup. Read [the risk to your accounts](#before-you-turn-it-on-the-risk-to-your-accounts)
first: Anthropic's terms restrict exactly this, and `cdeck router on` asks you to accept that.

```sh
cdeck router on
cdeck work
```

**Send the small work somewhere cheaper.** Subagent turns, file searches and summaries do not need
your most expensive model. The router sends that class of work to your own model servers and a
[Z.ai GLM Coding Plan](https://z.ai/subscribe) first (`cdeck account add ml --provider local --url
http://ml.lan:8003`), so your Claude window lasts through a lot more work.

**Let no window's room lapse.** A five-hour window resets whether or not you spent it. The router
uses first the room that resets first and keeps as reserve the room that lasts, so a week of demand
on several accounts stalls less ([the order it picks in](#the-order-earliest-deadline-first)).

**Leave a session alone.** A session of [cdeck's own](#sessions-that-stay-native-and-the-deck) belongs to the daemon. It
goes on when you close the window, and its questions wait in one place, where you answer them from any surface.

**Know what is left before you start.** Claude Code says nothing about your remaining quota until it
stops you. `cdeck usage` says it ([below](#how-much-of-each-plan-is-left)), and the same table is
in the launch menu and in the VS Code status bar item.

## What it does not do

- **It gets you no extra quota.** It uses the plans you already pay for. With a single account the
  usage display and the VS Code item are still worth having; the routing is not.
- **Routing covers the sessions started on this machine.** With the shims installed that is every new
  claude; without them, only `cdeck <profile>` launches. A single router handles them all, kept running
  by the operating system; when it is not answering, a session starts unrouted.
- **The router never logs your prompts.** It records the class, the account, the model id, the
  status, the duration, the token counts and which session asked for what purpose. No prompts, no responses, and no
  flag that changes it. A session keeps its own history on this machine, as Claude Code does
  ([Security and privacy](#security-and-privacy)).
- **macOS and Linux are the tested platforms.** The installer and the services (launchd, systemd)
  are for them. Each release also carries `cdeck-x86_64-pc-windows-msvc.exe`: put it on your PATH
  as `cdeck.exe`; the scheduled token renewal is something you set up yourself there.
- **It is nobody's official product.** Independent and MIT licensed, using the environment variables
  Claude Code documents and the browser sign-in Z.ai's own desktop app uses.

## Install

Pick one. All of them end with a `cdeck` command on your PATH. Claude accounts need Claude Code, which the installer
puts in where it is missing. Every other account works without it, on Native.

```sh
curl -fsSL https://gramini-tech.github.io/zclaude/install | bash   # macOS or Linux, arm64 or x86_64
```

**A release binary.** Each release on
[github.com/gramini-tech/zclaude/releases](https://github.com/gramini-tech/zclaude/releases) carries
one binary per platform and a `SHA256SUMS` file: `cdeck-aarch64-apple-darwin`,
`cdeck-x86_64-apple-darwin`, `cdeck-x86_64-unknown-linux-musl`, `cdeck-aarch64-unknown-linux-musl`
and `cdeck-x86_64-pc-windows-msvc.exe`. Download the one for your machine, check it against
`SHA256SUMS`, put it on your PATH and run `cdeck self install` from it. The Linux binaries are
static, so they run on any distribution. This is the way on Windows, where the script above does
not run; [then `cdeck setup wsl`](#a-windows-machine).

**From source.** A recent Rust toolchain, then:

```sh
git clone https://github.com/gramini-tech/zclaude.git cdeck && cd cdeck
cargo build --release --manifest-path rust/Cargo.toml
rust/target/release/cdeck self install
```

The installer downloads the binary for this machine from the latest GitHub release
(`CDECK_INSTALL_REF=v1.2.3` names another) and refuses it unless its SHA-256 is the line for it
in the release's `SHA256SUMS`. It puts it at `~/.cdeck/bin/cdeck`, then `cdeck self install`
links the command into `~/.local/bin` or `~/bin` when one of those is on your PATH, and otherwise
adds `~/.cdeck/bin` to your shell profile. It puts the `claude` shims in (see
[Switching every claude at once](#switching-every-claude-at-once)) unless the kill switch is off or
you removed them yourself. It runs Anthropic's Claude Code installer if `claude` is missing. When
it finds VS Code it offers the status bar item, and with an Anthropic profile already there it
offers the token renewal; both install silently when there is no terminal to ask on. Last,
`cdeck setup services` installs the daemon as a user service (a LaunchAgent on macOS, a systemd
user unit on Linux). Most commands read or change the machine's state through that daemon (the
account order, usage, sessions, profiles), so keep it running: without it they refuse, naming
`cdeck setup services`. Re-running the installer updates cdeck in place, and
`curl -fsSL https://gramini-tech.github.io/zclaude/install | bash -s -- --uninstall` removes
everything (the binary, the command, the PATH line, `~/.cdeck`, the stored Z.ai keys and each
profile's Claude Code login; `--keep-config` keeps `~/.cdeck`).

Knobs: `CDECK_INSTALL_REF` (the release tag, default the latest), `CDECK_INSTALL_SOURCE` (a
local directory holding the binary and `SHA256SUMS`, for offline installs),
`CDECK_INSTALL_BASE_URL` (a mirror), `CDECK_INSTALL_NO_CLAUDE=1`, `CDECK_INSTALL_NO_RC=1` (do
not touch rc files), `CDECK_INSTALL_NO_VSIX=1` (skip the VS Code item),
`CDECK_INSTALL_NO_RENEW=1` (skip the token renewal), `CDECK_INSTALL_NO_SERVICES=1` (skip the
daemon's service). A private repository needs `gh` signed in, or `GH_TOKEN`.

### Updating

```sh
cdeck self update [--force]            # the latest release's binary for this platform
cdeck self uninstall [--keep-config]   # remove cdeck, its profiles and their logins; or keep ~/.cdeck
cdeck setup services all               # rewrite every service for the binary installed now
cdeck setup services router --restart  # restart a running service onto the binary installed now
cdeck setup renewal                    # rewrite the renewal schedule the same way
```

`cdeck self update` looks up the latest release on GitHub, downloads this platform's binary,
checks it against the release's `SHA256SUMS`, runs it once to see that it answers `--version`, and
only then replaces the installed binary, in one rename. The daemon and the other services that run
as services (sync, keys) are restarted onto the new version, which cuts any reply the daemon is
streaming at that moment, so update while nothing is streaming. A daemon started by hand
(`cdeck router serve`) keeps the old version until you restart it, and `self update` says so. A
source checkout is told to `git pull` and `cargo build --release` instead. A private repository needs
`gh` signed in or `GH_TOKEN`, which is sent to the GitHub API alone, and `CDECK_RELEASES_URL`
points at a mirror. After `cdeck self install` from a new binary, `cdeck setup services
[router|all] --restart` puts running services onto it (the installer does this for you).
`cdeck setup services all` and `cdeck setup renewal` rewrite the router, sync and keys services
and the renewal schedule where they no longer match this installation. `cdeck self uninstall` signs
every profile out through the running daemon (without one it refuses; `--force` leaves the profiles
signed in), then removes the shims, the editors' wrapper setting, the services, the renewal schedule,
the editor item, the PATH line and the binary itself, in that order, so nothing is left that names
a binary that is gone. It asks first (`--yes` skips the question and is needed without a terminal),
and it deletes `~/.cdeck` only when `CDECK_HOME` is a folder cdeck made.

`cdeck self info` and `cdeck self doctor` say when a newer release exists, from a lookup on
GitHub remembered for a day (`CDECK_NO_UPDATE_CHECK=1` skips the lookup).

### The kill switch

```sh
cdeck off      # every new claude starts on your default login, as if cdeck were not installed
cdeck on       # put back what `cdeck off` turned off
```

`cdeck off` writes `~/.cdeck/off`, turns routing off, and removes the `claude` shims, their PATH
line and the editors' process wrapper setting. The daemon goes on serving the sessions still pointed at it, so nothing open is cut; open editor sessions move to the default login at their next
turn boundary, and an open terminal session runs on as it started. Profiles, their logins, the
renewal job and sync stay, since none of them decides which login a claude starts on. `cdeck on`
writes the shims back and turns routing on again in the mode it was in.

If cdeck itself is broken, `touch ~/.cdeck/off` does the same for every shim on the machine: the
terminal shim starts the next `claude` on PATH and the editor wrapper starts the editor's own claude,
neither starting cdeck. `cdeck on` (or deleting the file) undoes it.

### The permission mode new sessions start in

```sh
cdeck mode            # show it
cdeck mode auto       # or claude, edits, bypass
cdeck mode next       # the next one, as the menu's m key and the editor's button do
```

`claude` (the default) leaves it to Claude Code's own settings; `auto` starts sessions in auto mode;
`edits` in Accept edits (file edits run, everything else asks); `bypass` with
`--dangerously-skip-permissions`, where nothing asks and nothing is checked, for any model, and
cdeck's own command check for helper turns never runs either. A session that chose its own mode
keeps it (the editor's permission setting wins), and `claude mcp list`-style commands are left alone.
The mode lives in `~/.cdeck/settings` as `CDECK_PERMISSION_MODE` and is read from that file only,
never from a project's `.cdeck/env`, so a cloned repository can never switch the checks off. New
sessions start in it; open editor sessions move at their next turn; an open terminal session keeps
the mode it started with. In bypass, the rules that only auto mode enforces (`autoMode` allow and
deny lists) do not apply; hooks still run.

`cdeck` on its own shows a menu of everything you have set up; naming a profile skips it. Anything
else you type is passed straight to `claude`, so `cdeck mcp list` and `cdeck -p "hi"` work as
you would expect, and a profile can never be named after one of claude's own commands.

## Several accounts at once

```sh
cdeck account add company --provider anthropic --share all
cdeck account add client  --provider anthropic --share config
cdeck account add personal --provider anthropic --share none
cdeck company        # terminal 1
cdeck client         # terminal 2
cdeck personal       # terminal 3
```

Each `account add` creates the profile and signs it in, in your browser, before it returns. One of
these can be the same email as another: a seat on a company plan and a personal subscription are
billed and metered apart, and Claude Code treats them as different logins. All three run at once.
Your default login is untouched, so a fourth terminal running plain `claude`, and the VS Code
extension, stay on the account they were on.

### What a profile is

A profile is a name plus four things:

| Field          | What it means                                                                                                                                                                                                                            |
| -------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **provider**   | `anthropic` (a Claude subscription or Console billing) or `zai` (a GLM Coding Plan); a [local profile](#your-own-model-servers-local-profiles) is a model server of your own, and [every other provider](#other-providers) serves models |
| **directory**  | its own Claude Code config directory, under `~/.cdeck/profiles/<name>/home`                                                                                                                                                              |
| **sharing**    | what it borrows from your main setup: settings, history, both (the default) or none                                                                                                                                                      |
| **credential** | its own login. Anthropic logins live in Claude Code's own store, Z.ai keys in yours                                                                                                                                                      |

Claude Code keys its credential store by the config directory: `Claude Code-credentials` for the
default login and `Claude Code-credentials-<8 hex>` for a profile; `cdeck account show <name>`
prints the exact item name. One more row in every listing is not a profile: **`claude`**, your default login, shown first and
read-only. `cdeck claude` launches it with nothing changed, and cdeck never sets a config
directory for it, because Claude Code treats the _presence_ of `CLAUDE_CONFIG_DIR` as a different
account, even when it points at `~/.claude`. There is no built-in Z.ai profile; a Z.ai plan is a
profile like the rest, added with `--provider zai`.

### Adding one

```sh
cdeck account add                        # asks for everything
cdeck account add work --provider anthropic --share all
cdeck account add glm --provider zai --share config
cdeck account add spare --no-login       # make the directory now, sign in later
```

The wizard asks for the name, the provider and what to share, and about your MCP servers only when
you have some (naming the ones whose definitions carry secrets). Then it signs the new profile in:
for an Anthropic profile, Claude Code's own browser login with the profile's directory in place,
which keeps the credential out of your default account's Keychain item (`--sso`, `--console` and
`--email you@example.com` go straight through to `claude auth login`). If the sign-in does not
finish, the half-made profile is removed, so `account add` leaves either a working profile or
nothing. `--no-login` skips the sign-in and keeps the profile; `cdeck account login <name>` does it
later. Without a terminal, `add` needs a name and `--provider` and skips the sign-in, except for a
Z.ai profile when `ZAI_API_KEY` holds a key.

### A profile is an account, not an address

A company seat and a personal subscription can share an address and an `accountUuid`, sit in
different organisations, and be metered entirely apart; Claude Code's consent screen offers both,
one click apart. So the first sign-in records which account the profile is for, by both uuids, and
every later sign-in is checked against it. One that lands somewhere else is **undone**: the previous
credential and identity go back, and nothing is left changed. A sign-in onto an account another
profile already means is refused the same way, because two profiles on one account share one quota.
The account can still change from outside cdeck (`/logout`
inside a session, or a plain `claude` run with that config directory); that is caught rather than
prevented. `cdeck account list`, `cdeck account show`, `cdeck account check` and the editor's
hover all say which account the profile is for and which one it is holding.

A `/login` inside a session cannot be stopped, so it is undone instead: cdeck keeps a shadow copy of
each profile's last login of its own account (a `cdeck-shadow-*` Keychain item on macOS, a 0600 file
in `~/.cdeck/shadow` elsewhere), written only while the login matches and again whenever a refresh
rotates it. The other account lasts only in that session; the next time the profile starts, its own
login is put back, with a line on the console and in the run log. Until then the router skips the
profile, and `sync login` never signs a profile in for another machine unless it is bound, nor does
the receiving machine install a login that is not its profile's account. A profile is one account for its whole life. When an account
is deleted or changed, add a new profile for the new one (`cdeck account add`) and remove the old;
nothing moves a profile from one account to another.

### Using and managing them

```sh
cdeck work                               # one launch; everything after the name goes to claude
cdeck auto                               # the Anthropic account the router ranks first
cdeck --account work                     # the explicit form, for scripts and aliases
CDECK_PROFILE=work cdeck               # same thing through the environment
cdeck account shell work                 # a subshell where plain `claude` is that account
eval "$(cdeck account env work)"         # the same variables for the shell you are in
cdeck account list [--usage]             # your default login first, then each profile
cdeck account best [--tier T]            # the account the router ranks first for a tier, and why
cdeck account share work config          # what it borrows: all, config, history or none
cdeck account show work                  # directory, credential item, identity, shares
cdeck account login work                 # sign in again, as the account it is for
cdeck account logout work                # sign out of that profile only
cdeck account rename work acme           # change the name; directory and login stay
cdeck account remove work                # delete the profile, its login and its directory
cdeck account check [--fix]              # check every profile and this shell; --fix relinks shares
cdeck account agent                      # agents with a program of their own, and their logins
cdeck account agent antigravity work     # a second login of one: its own program signs in, in a folder of its own
```

The first word is treated as a profile only when a profile by that name exists; a name that
matches nothing brings up the menu with your arguments still passed through. `eval "$(cdeck
account env …)"` warns, because everything you start from that shell inherits the variables: `code .`
from a pinned shell would move the VS Code extension onto that profile. On Windows the lines come
out in PowerShell syntax unless `SHELL` names a POSIX shell.

`cdeck account list` reads identity from each profile's own config file and asks the Keychain
whether an item exists, without ever reading the secret; a locked Keychain reports `unknown` rather
than pretending you are signed out. The organization after the address tells two accounts on one
email apart at a glance (a personal organization is shown as `personal`).

`cdeck account rename` keeps the profile's directory where it was, because Claude Code names the
Keychain item after the directory path and a moved directory would sign the profile out.
`cdeck account remove` with no name offers a picker. It refuses a profile that has a session
running unless you pass `--force`, and without a terminal it needs `--yes`. For an Anthropic profile
it deletes the login's Keychain item along with the directory; a key, or a sign-in of
cdeck's own, goes from every machine of the fleet; a Z.ai key still exists on your Z.ai account until you revoke it there.

## Switching every claude at once

```sh
cdeck setup shims        # the claude shims, on PATH and in the editor (every install does this)
cdeck use work             # every new session, anywhere on this machine, starts on work
cdeck use auto             # ... or on the Anthropic account the router ranks first
cdeck use claude           # back to your default login
cdeck pin personal [--dir d]  # this folder (or --dir) keeps its own account
cdeck pin --clear [--dir d]   # and follows the machine again
cdeck use                  # what is active, what is pinned, whether the shims are in place
```

Every install and update puts the shims in by default (`cdeck setup shims` does it by hand): two
shims in `~/.cdeck/bin`. `claude` goes first on PATH through a
marked line in `~/.zshrc` and `~/.bashrc`, so a plain `claude` typed anywhere starts through cdeck.
`claude-vscode-wrapper` becomes Claude Code's `claudeCode.claudeProcessWrapper` user setting, which
the same command writes into every installed editor's user settings, so every panel and tab does
too. The kill switch bypasses them: `cdeck off` takes them out with everything else and
`cdeck on` puts them back. `cdeck setup shims --remove` takes both out and records that choice,
so updates leave them out until `cdeck setup shims` is run again. The shims name the
cdeck that wrote them, and every install or update rewrites them for the new copy.

### The status row under Claude Code

`cdeck <profile>` in a terminal runs Claude Code under one status row at the bottom: the account and
its plan, the five-hour and weekly use with their resets, the router's mode, the account the router
would use next and anything that keeps an account out, live from the daemon. Ctrl-] or Alt-Z opens a
menu: routing on or off, sticky or balanced, the account new sessions start on, cdeck off and on,
the web console, and locks. Ctrl-Z suspends Claude Code and the row together and `fg` brings both
back. `CDECK_NO_BAR=1` starts Claude Code without it; an editor's wrapper never shows it.

### How a launch picks its account

The account is decided in this order: a `CLAUDE_CONFIG_DIR` already in the environment, left exactly
as it is (a shell from `cdeck account shell`, or a claude another claude started, which stays on
its parent's account); then the deepest pinned folder containing the working directory; then the
active account.

cdeck rewrites a small table (`~/.cdeck/launch.env`, `launch.cmd` on Windows) whenever the active
account, a pin, a profile or the routing changes. The `claude` shim reads it itself, matches the
folder against the pins, exports the profile's config directory (never for the default login) and
the router's variables, and runs claude directly. No cdeck process starts on that path, so a
`claude` through the shim starts about as fast as the plain one. The cdeck binary runs for a
session an editor starts (the wrapper, which can hand the session over to another account), the
menu, cdeck's own commands, and the few cases the table cannot answer: a Z.ai profile, whose key
stays in the Keychain; `auto` when its last pick is stale; routing on with the daemon not running;
a table that is missing, which the next `cdeck exec` rewrites. Every write that would
change an answer removes the table, so a stale answer cannot outlive the change that made it stale.

A switch takes effect for every session that starts after it. In the editor it also moves the
sessions already open, with no reload: the wrapper relays each panel's claude and reads only the type
at the start of each line, so it knows when a turn has ended. When the account a session should be on
changes, it waits for the turn to end and for claude to go quiet (a background task still reporting
keeps it waiting), then closes claude's input. claude ends cleanly at the turn boundary, as Claude
Code itself restarts a session after a sign-in; the panel's next message starts a new claude on the
new account, resuming the same transcript. In a terminal, leave the session and run `claude -c`. This
needs both profiles to share history (the default). For a move in the middle of a turn, use the
[router](#routing-one-router-your-accounts-and-your-own-models).

## The default login, and why numbers follow the account

Your default login is the one slot cdeck does not own: `claude /login` or the editor's own sign-in
can put a different account in it at any time. So nothing cdeck measures is filed under the slot.
Every per-account fact (each usage reading, each running session) is filed under the account's
identity, its account uuid and organisation uuid, read when the fact is recorded; a profile name and
the word `claude` are only views. A re-signed default login therefore never inherits the old
account's numbers, two rows holding one account are shown as one quota and answered by one lookup,
and `cdeck account list` and the VS Code hover say when the default login was signed in to another
account outside cdeck, and what it held before.

## How much of each plan is left

```sh
cdeck usage [--force]   # one table; --force skips the one-minute cache
```

```
  account   5 hours                  week                     Fable            sessions
✓ work      ████████░░  80%  2h 30m  ██░░░░░░░░  21%  6d 7h   ███░░░░░░░  33%  1 open
  claude    same account as work
  personal  ░░░░░░░░░░   3%  4h 10m  █░░░░░░░░░  12%
  ml        your own model server: a helper, no limits

Switch: `cdeck use <account>` · accounts: `cdeck account list` · refresh: `cdeck usage --force`
```

A row carries the rolling 5-hour window, the week, and each model window metered separately (Fable
has its own); the gauges turn yellow at 60% and red at 85%, and the account new sessions start on is
ticked. A second name for the same account says so rather than repeating its numbers, and an expired
login is listed under the table with the command that fixes it. The reset clock appears on any window at 50% or more, because below that nobody is
waiting for it. Reset times arrive in UTC and are shown in your own time zone and clock format: "in
2h 30m" answers how long, "07:50 pm" answers when.

The last line is pay-as-you-go credit, which Anthropic calls extra usage: `credits $37.66 left` when
it is on, `credits spent` when the account has used it, `credit limit reached` when a spend limit
stopped it, and nothing for an account that never turned it on.

## Routing: one router, your accounts and your own models

```sh
cdeck router on                 # sticky: each conversation stays on its account while nothing is lapsing
cdeck router on --balanced      # balanced: every turn takes the first account in the order
cdeck router status [--json]    # the mode, the order, the alternates and whether each answers
cdeck router log [-n 50]        # every routed request
cdeck stats [<session>] [--days 7] [--json]   # what was used, by whom and what for
cdeck router route sonnet glm   # change where a class goes
cdeck router config [--init]    # the route table and its file (~/.cdeck/router.json)
cdeck router models [--force]   # what each provider publishes now
cdeck open [--print] [--lan]    # the console in a browser: accounts, usage, the table and a live log
cdeck router off
```

The daemon is one for the machine, installed as a user service by every install (a LaunchAgent on
macOS, a systemd user unit on Linux) and kept running by the operating system whether routing is on
or off, since the CLI, the VS Code item and the console all read its API. `cdeck router on` turns
routing on: from then on every routed session, in every terminal and editor window, sends its
requests to the daemon. One daemon means one memory of which conversation is cached where, and one
log of where every request went. When it is not answering, a session starts unrouted rather than
running a private copy, and a command that needs live state (`cdeck usage`, `cdeck sessions`,
`cdeck account list`) says so and names `cdeck setup services`. Turning routing on or off reaches the editor's open sessions at their next
turn boundary, with no reload; after `router off` the daemon keeps running and goes on handling the
sessions still pointed at it. With routing off, sessions start on the account in use without the
router; `auto`, which picks by the router's order per session, is settled to the account it last ran
on. An editor session whose daemon has gone away (a crash, a service unloaded) moves at its next
turn boundary and starts again unrouted on the same account, and a launch that finds it down loads
its service again before starting unrouted. Switching between sticky and balanced, or editing the
route table, takes effect on the next request: the daemon sees the file change at once, and
`cdeck router on` never restarts a daemon already running, since a restart cuts every reply it is
streaming.

A session carries a token that admits it to the daemon, kept in `~/.cdeck/router/token` and reused
by every daemon that starts, so a restart leaves open sessions routed; a session without it is
passed to Anthropic with its own login, because a refusal reads to Claude Code as a lost sign-in.
Claude Desktop's Code sessions are not routed: Desktop carries their model traffic itself and its
only hook for a launcher is an administrator policy, which cdeck does not write.

### Sticky, balanced, and which account goes first

**Sticky** (the default) keeps each conversation on the account that holds its prompt cache.
Requests for Anthropic carry the session's own login exactly as Claude Code sent it; cdeck does not
read, store or refresh it. A conversation moves only when the account ranked first has much less time
to its deadline than its own (under two thirds: `MOVE_MARGIN` = 1.5), and then at once, also in the middle of a turn, since
quota that runs out unused is money lost and a move is paid once. That is so for the plans of every provider; an account that
is paid per token has no quota to lose, and a session on one goes back to a plan as soon as one has room. Short of that
it stays, because a move makes the new account re-read the whole cached context. A conversation with
no cache yet goes to the account ranked first, and an account with no deadline always yields to
one whose room is lapsing. When a conversation moves, cdeck reads the new account's login and sends
the request with it, as balanced does, until the session's own account ranks first again.

**Balanced** sends the main agent's work to the account ranked first at each turn, and cdeck reads
each account's login to do it.

Either way, [the alternates](#the-alternates) come first for sonnet- and haiku-class work, and room
is counted for the model class a request asks for. The 5-hour and weekly windows bind every model; a
model with a window of its own (Fable has a weekly one) is also bound by that. So a Fable session
moves between the accounts whose Fable window has room, skipping one whose Fable limit is spent even
when its other windows are nearly empty, while Opus, Sonnet and Haiku work keeps using that account.

### The order: least waste first, then least downtime

Every usage window holds room that is lost when the window resets. Whichever account does a piece of
work, the same work gets done, so the order the accounts are used in decides one thing: which room is
still there when demand outruns the pool. "Use the account with the most room left" gets this
backwards. It keeps a large plan busy while smaller plans' five-hour windows reset unused, and it
brings every account to its limit at the same moment.

So each account gets a deadline per class of work (fable, opus, sonnet, haiku): the latest moment it
can start being spent and still use all of its perishable room. The account with the earliest
deadline goes first.

| The account's windows                                                         | Its deadline                                                                        |
| ----------------------------------------------------------------------------- | ----------------------------------------------------------------------------------- |
| A five-hour window is running with room, and the plan is bound by its windows | that window's reset                                                                 |
| A weekly budget is running and the plan has five-hour windows                 | the weekly reset, less the time its five-hour windows need to deliver the room left |
| A weekly budget is running and the plan has no five-hour limit (Ultra-class)  | the weekly reset                                                                    |
| Nothing is running                                                            | none: the account waits in reserve, most room first                                 |

The second row matters most. A weekly budget can only be spent through five-hour windows, so 45% of
a week on a plan whose week holds eight windows needs 18 hours of windows. If the week resets in 20
hours, that account must start now. A plan without five-hour limits can spend its whole week in one
stretch, so it has no such pressure and becomes base load while the Pro windows are spent as they
come round.

Earliest deadline first wastes least, but on its own it leaves the five-hour clocks of plans whose
weekly room is not yet at risk standing still, and a five-hour window that never opens is capacity
the account can never deliver later. So the order has two states. When some account's room is due
within a day (its latest start, at the slower of its five-hour windows and your own pace of work,
falls inside 24 hours; the working times of all accounts add up, since you work on one at a time),
it is earliest deadline first. Otherwise the least-used five-hour window goes first, so every clock
keeps turning, and plans without a five-hour limit go last because they can catch up at any pace. A
Max 20x's five-hour window holds more than one person works in five hours, so its reset is not
counted as a deadline at all.

A window at 95% or more takes no more work, and a window whose reset time has passed counts as reset
at once. How many five-hour windows a week holds is not published: cdeck starts from 8 and learns
each account's own ratio from the quota headers on its responses; it also learns how many weekly
points a minute of your work costs on each account and what share of the week you work. All of it is
kept in `~/.cdeck/router/pace.json`; until a day has been watched the order is earliest deadline
first throughout. Ties are broken by room left, then by fewer open sessions, then by a
stable hash of the account, so two machines rank the same accounts the same way.

On 120 simulated weeks (`bench_the_order_against_the_alternatives` in `rust/src/router/rank_tests.rs`)
it lets less weekly room lapse than earliest deadline alone, most room first (0.6.7), round robin and
least loaded in every set of weeks, and as little as a planner that knows the next six hours of
demand; it stalls least in two sets of weeks and within 0.3% of round robin in the third, where round
robin lapses 27% more.

The order is applied at every turn, even while the current account still has room, because room that
lapses unused is money spent for nothing. It is recomputed only when something changes, never on a
timer: a window resets, a penalty starts or ends, quota headers arrive, a login, the route table or
the kill switch changes, a session starts or ends, or the Mac wakes from sleep. One file watcher
(FSEvents on macOS, inotify on Linux) and one timer set for the earliest reset cover all of it; idle,
the daemon does no work. `cdeck router status` prints the order as `order` rows
(`fable, opus → pro (spend by 14:20) then ultra`), who sits out until when, and when the next
re-rank is due. `cdeck account best` names the account ranked first for a class and why, and
`cdeck auto` and `cdeck use auto` start new sessions on it. The whole mechanism, with its
tables, is in [docs/ranking.md](docs/ranking.md).

### Locking an account

`cdeck account lock <name>` takes an account out of the order while you use it somewhere cdeck
does not see (claude.ai, Claude Desktop), so the router does not spend it under you.
`--for 2h` (or `30m`, `1d`) ends the lock by itself and `--why <text>` says why;
`cdeck account unlock <name>` lifts it. The lock lives in `profiles.json`, so it holds on every
machine that syncs, and its end re-ranks the accounts like a reset does. The status row, the web
console and the VS Code item lock and unlock too. An account the router cannot use (signed out, a
login that expired, a quarantine, a sit-out after errors) is shown the same way, with its reason.

### Roles: which profile takes which work

A profile can hold roles: `master` (main sessions), `researcher`, `coding` and `documentation`.
cdeck recognises a subagent as Claude Code starts it (Explore and Plan are researchers,
general-purpose is coding, a type named after a role is that role), knows the children of a Native
session by the [kind of work](docs/tasks.md#kinds-of-work) they were given, and sends their requests to the
profile holding its role whose room is most urgent, so a role narrows the candidates and the order
still decides among them. Two modes: **balance** (the default) spreads subagents over their role's
profiles and keeps the main session on the masters; **failover** keeps everything a session sends on
the masters, moving to the next master only when one is spent. With no roles set, nothing changes.
`cdeck account roles` shows them; `cdeck account roles <name> coding,researcher`,
`cdeck account roles mode failover`, `cdeck account roles agent <type> <role>` and
`cdeck account roles chain <names...>` set them, and the console has a Roles page.

### The alternates

Sonnet- and haiku-class work goes to your own model servers first (lowest class first), then each
Z.ai profile's GLM model (the latest for sonnet-class work and the latest fast one for haiku), then
to Anthropic. A request is offered to a server only when it fits: one that carries tools goes only
where tool calls are parsed, and one larger than the model's context window goes elsewhere. A
server's health is checked at most every thirty seconds with a two-and-a-half-second budget, so one
that went away is skipped rather than waited on; an alternate that refuses a request moves it on in
the same request, and one that did not answer sits out for a minute. Claude Code's auto-mode
permission checks never go to an alternate: they go to Anthropic whatever the table says. Those of
cdeck's own harness go to a Claude plan with room first, and to an alternate only when there is none.

### Your own model servers (local profiles)

```sh
cdeck account add ml --provider local --url http://ml.lan:8003
cdeck account add spark --provider local --url http://spark.lan:8000 --model qwen3.6-235b --stand-in T2
```

A local profile is one model on a server of your own (vLLM on a workstation or a DGX Spark) and the
tier of work it stands in for (T1 fable, T2 opus, T3 sonnet, T4 haiku, T5 below haiku). Adding one asks
the server which models it hosts (`--model` names one in a script), checks whether that model parses
tool calls, and asks which tier it stands in for (`--stand-in`; T3 when nobody says). It answers
requests of that tier and every weaker one, and never more than one tier above where the tier table
places its model. It has no plan and no limits ("no limits: your own
machine" in `cdeck usage` and the VS Code item), is marked local when it is on this machine, your
LAN or a VPN (a `100.64.0.0/10` address, which Tailscale, Headscale and most mesh VPNs use, or
Tailscale's IPv6 range), and is never an account a session runs on: launch, `use`, `pin`, sign-in,
shells and environments all refuse it, and the menu and the editor's list leave it out. The default
route table keeps opus- and fable-class requests on Claude, so an opus- or fable-equivalent server
is used only where you route that class to the alternates yourself
(`cdeck router route opus alternates session`). `cdeck account check` asks each local server
whether it still answers and still serves its model.

### Other providers

```sh
cdeck account providers                        # every provider, and how an account of it is let in
cdeck account providers cloud                  # the ones with "cloud" in their name
cdeck account add gpt --provider openai --way subscription      # your ChatGPT plan, in the browser
cdeck account add grok --provider xai --way subscription        # SuperGrok: a code to enter on any device
cdeck account add bedrock --provider amazon-bedrock --set region=eu-west-1 \
  --limits '{"plan":"metered","dailyBudgetUsd":10}'             # asks for the key
```

These accounts serve models through the router, to Native and to work that a Claude Code session hands on.
`cdeck gpt` starts Native on one, since Claude Code itself cannot. The providers are rows of [a table](rust/assets/providers.json); a new one is a row, never
code. There are three ways in, and a provider has one or more of them:

- **A key**, kept in the same store as your other keys. Say how it is paid for with `--limits`, since a key does not tell:
  `metered` with a daily budget that the router never passes, `credits` with a monthly sum, `subscription` or `free`.
- **A subscription**, signed in to in your browser: ChatGPT, GitHub Copilot, SuperGrok and GitLab Duo. cdeck signs in
  under its own name. Copilot and GitLab need an app registered with them first: put its id in `CDECK_GITHUB_CLIENT_ID` or
  `CDECK_GITLAB_CLIENT_ID` (or `--client-id`). Until then a token of yours works as the key.
- **Google AI Ultra** works the same way once you have a desktop client of your own at Google: put it in
  `CDECK_GOOGLE_AI_CLIENT_ID` and `CDECK_GOOGLE_AI_CLIENT_SECRET` (or `--client-id` and `--client-secret`). Google keeps what
  the plan is sent, may use it to improve its models and lets people read it. It also names the apps that may use the plan,
  and cdeck is not among them: Google may take the plan's use in other apps away from you for good. So cdeck
  shows this and asks before the first sign-in, and sends code there only from sessions that you start on that account.
  `agy` over ACP serves the same plan under Google's own client.
- **A command of the vendor** (`aws`, `gcloud`, `az`) that prints a short-lived token. cdeck runs it when it needs one and
  keeps the token in memory only.

Whether a provider lets you use its plan in a program like this one is between you and that provider.

### Before you turn it on: the risk to your accounts

Routed requests reach Anthropic from a small proxy in cdeck's process rather than from Claude Code.
Anthropic's [legal and compliance page](https://code.claude.com/docs/en/legal-and-compliance) says
third parties "may not collect, store, or intermediate Claude.ai credentials or session tokens" or
"route requests through Free, Pro, Max, or Ultra plan credentials on behalf of their users".

- **Sticky** passes each session's own login through untouched while its account ranks first. Whether
  a proxy of your own Claude Code on your own machine counts as intermediating is not something
  cdeck can tell you. When the session moves, sticky reads another account's login for it, as
  balanced does.
- **Balanced** reads your accounts' logins and sends requests with them, which is what those words
  describe. [better-ccflare](https://github.com/tombii/better-ccflare), a proxy that balances
  subscription accounts the same way, warns that Anthropic bans accounts used outside Claude Code.

`cdeck router on` prints the relevant one and asks; the answer defaults to no, and a script passes
`--yes` as the record that somebody read it. The VS Code item asks in a dialog. Work an alternate
answers never reaches Anthropic.

### Spent accounts, the log, and the local page

Two kinds of 429 arrive from Anthropic and they mean opposite things. A _quota_ 429 means the window
is used up, so the request moves to the next target and the account sits out until its reset. When
the response's headers show the 5-hour and weekly windows still open, what ran out is the model's own
limit, and the account sits out for that model class only, until that window resets; it keeps
answering every other class. A
_burst_ 429 means too many requests in a minute while the window is mostly free; moving would throw
away a warm cache, so the router waits out the `retry-after` and asks the same account again. When
nothing in a class's chain can take a request, it holds for up to 240 seconds, polling every five,
then returns a real `429` with a `retry-after`. Nothing is written to the response until an upstream
has answered, so there is no failover mid-stream. Every subscription response's
`anthropic-ratelimit-unified-*` headers are filed under the account that answered, in the same cache
the menu and `cdeck usage` read, so balancing decides on numbers seconds old.

Every request is a line in `~/.cdeck/router/ledger/`, one file a day, kept for 90 days: class, target, the account or
model that answered, model id, status, duration, token counts, which session asked and what for. No prompts and no
responses, not behind a flag.

Claude Code keeps a subagent's conversation in the provider's cache for five minutes, and the main one's for an hour on a
subscription. A subagent that waits longer than that for a build or a test run stores its whole window again. cdeck asks for the hour
there too; `subagentPromptCacheTtl` in your settings, or `CLAUDE_CODE_SUBAGENT_PROMPT_CACHE_TTL`, sets another time.

`cdeck stats` adds that up: what each account, model and session used, what it went on (turns, children, checks,
summaries, the house), how often a conversation was read again although it had been in the cache and why, how long
questions and finished turns waited for you, and which rules spoke up. Tokens are weighted the way they are priced: input
1, from the cache 0.1, kept in it 1.25 for five minutes and 2 for an hour, output 5. The newest models read from the
cache at 0.05, so there the figure for reading is too high.

`cdeck open` opens the console, a management page the daemon serves itself (it is embedded in the
binary): accounts with their windows, the teams on this machine with their questions and whole
history, usage, the route table, the live log, the modes, sync, settings and updates. Every action on it is the same API call the CLI command makes, so the page and
the CLI cannot disagree. The command mints a single-use link valid for sixty seconds (`--print`
prints it instead of opening the browser), and the browser's session is a cookie the proxy path never
accepts, so a hostile page cannot make your browser spend your quota. The daemon listens on every
interface by default, so `cdeck open --lan` prints one link per LAN or VPN address, for a phone or
another computer; `CDECK_LISTEN=local` in `~/.cdeck/settings` keeps it on this machine.

The router never writes a login, the default one or a profile's, and never `~/.claude.json`. It never
refreshes an OAuth token another process might be holding: a sticky session refreshes its own, and
balanced uses a token only while it is valid. The account Claude Code _displays_ comes from its own
config file, so in a balanced session the name on screen may not be the account that answered;
`cdeck router log` is the truth. `cdeck router models` lists what each provider publishes now,
live or cached for six hours (`--force` asks again).

## When a login has expired

A refresh token that the server has rejected reads as `login expired`, and a profile with no usable
token at all reads as `signed out`. Neither is fixed by waiting, so every surface names the account
that needs you and who to sign in as, in place of numbers that would make it look healthy.

```
work      anthropic you@company.com · Acme Inc    shares config + history

work: login expired, sign in as you@company.com · Acme Inc   → run `cdeck account login work`
```

In the launch menu the same thing appears on the detail line under the highlighted row, and **`s`**
signs that profile in without leaving the picker, then launches it. **`a` adds a profile** from the
same menu. The default login's row is read-only: when it has expired, Claude Code asks for a sign-in
itself the moment you launch it. In the editor, the status bar turns red and names the account, a
notice says who to sign in as, once, and the row in the hover has a **sign in as** link that opens a
terminal running the command, because the flow needs a browser. The console says the same above its
overview and its profiles. A login nobody ever signed in to is only an alarm when new sessions start
on it.

A session never has its sign-in replaced under it. If you sign a profile in to another account than
its own, cdeck puts its own login back only while that copy still works and no session is using the
new one. Otherwise the profile starts on the login you gave it, takes no routed work, and is shown
as signed in to another account until you sign it in as its own.

Usage costs a network call per profile; the launch menu makes none. Answers are cached for a
minute and a `Retry-After` is obeyed across every surface, so the CLI and the extension cannot
saturate the endpoint between them. Numbers served from that cache are marked `(cached)`.

## Sync: the same profiles on every machine

Optional. Sign in with Google on each machine and every profile you have, with its credential, the
router's table, your active account and your folder pins, is the same on each of them, and stays the
same as you change any of it on any of them.

```sh
cdeck sync on [--no-browser]   # sign in with Google; the first machine sets a recovery passphrase
                                 # (--callback-port <p> listens on p, for an SSH tunnel, and --editor speaks
                                 #  JSON steps: what `sync add` and VS Code use)
cdeck sync approve [machine]   # on a machine already syncing: let one that asked to join in
cdeck sync deny <machine>      # refuse a request
cdeck sync status [--json]
cdeck sync now                 # one round now
cdeck sync add mini            # join a machine you reach over SSH, and sign its accounts in, from here
cdeck sync login mini          # one page of links to sign the mini's Claude accounts in here (any part of
                                 # its name only it has: `mini` finds vrmacmini.local)
cdeck sync off                 # stop on this machine; --forget also removes its journal, --erase the whole vault
```

**How a machine joins.** The first machine sets a recovery passphrase once (typed twice); keep it in
your password manager, since nobody can reset it. Every other machine joins when a machine already
syncing approves it. It publishes a request carrying a label and its public key, and shows a
six-digit code. On a machine already syncing, `cdeck sync approve` (or the VS Code item's
notification) shows the same label and code: compare the two screens and allow it, and the vault key
reaches the joining machine sealed to its own device key, used once and then deleted. A request
expires after fifteen minutes, and `sync deny` refuses one sooner. The recovery passphrase joins a
machine too, for when no machine that syncs is at hand. `--no-browser` signs in over SSH: paste back
the address the browser lands on.

**Where it is kept.** A private cdeck folder in your own Google Drive (Drive's app data folder,
`drive.appdata`: only cdeck can see it, and cdeck sees nothing else in your Drive). Gramini
runs no server for sync and never receives your data, your Google sign-in or your credentials. The
sign-in screen is Gramini's, the storage is yours: [the cdeck privacy
policy](https://gramini.com/privacy/zclaude).

**How it is encrypted.** On your machine, before anything is uploaded. A random 256-bit vault key
encrypts every journal with AES-256-GCM. Each machine has its own device key (private half in its
credential store, public half in the vault), receives the vault key sealed to that key, and keeps it
in its own Keychain (or a 0600 file). A copy of the vault key is kept in Drive wrapped with scrypt
(N = 2^17, r = 8, p = 1) under the recovery passphrase, which is never stored or sent. Machine
labels, public keys and join requests sit in the folder in the clear; they name a machine and hold
nothing that opens anything.

**How machines stay in step without a server.** Each machine writes only its own journal file in the
vault: its latest change to each item, stamped with a hybrid logical clock. Every machine keeps, per
item, the change with the newest stamp, so all of them arrive at the same state in any order, and a
deletion spreads the same way. A background service (`dev.cdeck.sync` on macOS,
`cdeck-sync.service` on Linux) checks Drive's change feed every 30 seconds, and a change you make
here goes out on the next check. `sync on` installs it even when its first round fails, since that
service is what retries, and `sync now` puts it back if it is missing or stopped.

**A machine you reach over SSH.** `cdeck sync add mini` does all of it from here: it runs
`cdeck sync on` on the mini over SSH with a tunnel for the sign-in's callback, so Google's page
opens in the browser here and its return reaches the mini (nothing to paste); it reads the mini's
join code over that SSH session and approves the request only if the vault holds the same code;
then it signs the mini's Claude accounts in as `sync login` does.

On a Mac, sync's secrets (the Google sign-in, the vault key, the device key) stay in the Keychain,
which a process in an SSH session cannot reach. A command run over SSH asks the keys agent instead:
`dev.cdeck.keys`, a LaunchAgent in the logged-in desktop session, started on demand through
launchd and gone after a minute idle, that answers over a socket only your user can open
(`~/.cdeck/sync/keys.sock`). The secrets never leave the Keychain for it, the way ssh-agent keeps
keys. Over SSH this needs someone logged in at the Mac's desktop, where the Keychain is open. On
Linux the secrets are in a 0600 file and SSH needs nothing.

**Claude accounts.** A normal Claude login's refresh token is single-use and rotates, so a login
copied to a second machine signs both out; logins themselves never sync. Instead, sign a machine's
accounts in from this one: `cdeck sync login mini` (or **Sign in another machine…** in the VS Code
menu) opens one page listing every Claude profile with its address, organisation and its own link,
with a Copy button. The page is served on your network too, its VPN name first
(`http://<computer>.local:<port>/…`), so a phone or another computer can open it; the terminal
prints every address. Claude keeps one account per browser profile and signs in whoever is signed in
to claude.ai there, so open each link in the browser profile where that account lives and allow it.
Opened on another device, Claude shows a code instead, which you paste into that account's row.
Claude also signs in whichever organisation claude.ai is set to in that profile, with no choice on
its page, so a row whose address has more than one organisation says which to switch claude.ai to
first. Each consent mints a new login for the mini alone,
checked with Anthropic to be the profile's own account and organisation before anything is kept: a
consent made as another account answers with who it was, who it should be and the same link to try
again, and the rest of the batch goes on. The page shows each account's status as you go and says
Done when all are in; **Finish now** ends a batch early, and the terminal lists what is left with
the command that retries each. A login that passes is sealed to the mini's device key and left in
the vault at once; the mini's sync service installs it as that profile's login within 30 seconds,
and from then on only the mini refreshes it. A working login the mini already has is kept unless you
pass `--replace`, and one the mini has not picked up in 24 hours is deleted.

A Claude login itself never syncs, and cdeck never sets `CLAUDE_CODE_OAUTH_TOKEN` for a profile
(anthropics/claude-code#37512). Z.ai keys sync as they are.

**Claude Code's own configuration travels too.** The global `settings.json` (top-level key by key;
keys that hold a credential never), `CLAUDE.md`, `agents/`, `commands/`, `rules/`, `output-styles/`,
`workflows/`, `themes/`, `hooks/`, `skills/` and each project's auto-memory
(`projects/<project>/memory/`: `MEMORY.md` and its files) reach every machine the same way, in the
same encrypted vault. A change here reaches the vault about two seconds after your last edit, lands
in the other machines' global files, and their daemons push it to every sharing profile. `MEMORY.md`
merges three ways by line; any other text file changed on two machines keeps the newer and puts the
other beside it as `<name>.conflict-<machine>-<UTC>.md`, which `cdeck sync status` lists.
A deletion travels like an edit: delete a skill or a project's memory here and it goes from every
machine whose copy has not changed since, while a machine that edited it in the meantime keeps its
version. Nothing is lost for good, since the vault keeps every version it was sent.

A network that is briefly away (a laptop just awake) is retried quietly; the status, the hover and
the console say sync cannot reach Google Drive once three tries in a row have failed.

**What never syncs:** what hooks remember about their sessions (`hooks/state/`), transcripts, your default login (it belongs to Claude Code), usage, sessions,
logs, the Google sign-in and the device keys. A profile's private settings stay on their machine.

**Stopping.** `cdeck sync off` stops syncing on this machine, signs it out of Google and removes
the vault key and device key from it; profiles stay as they are. `--forget` also deletes this
machine's journal from the vault, so the other machines keep what they have. `--erase` (it asks, or
takes `--yes`) deletes the whole vault from Drive, for every machine.

`CDECK_GOOGLE_CLIENT_ID` and `CDECK_GOOGLE_CLIENT_SECRET` use an OAuth client of your own; by
default cdeck reads Gramini's published installed-app client from `gramini.com/zclaude/google-oauth.json`
(Google documents such a client's secret as not confidential).

## Sessions that stay: Native and the deck

Native is cdeck's own harness: the program that turns a prompt into model requests, runs the tools and keeps the
conversation. It reads what Claude Code reads (`CLAUDE.md` files, rules, skills, commands, hooks, MCP servers and
permission rules) and starts with fewer tokens. Its sessions belong to the daemon.

```sh
cdeck work --on native                   # Native on this terminal, on that account
cdeck use work --harness native          # ... every time cdeck starts that account
cdeck run "fix the failing test"         # one piece of work without a screen; exit code 0, 1, or 3 when it asks
cdeck run --on claude-code "..."         # the same, done by your installed Claude Code
cdeck box                                # what this project's sessions work in, tried out; "cdeck box sh" opens it
cdeck run --in none "..."                # ... on the machine itself, where the project has a box
cdeck run --within 8h "..."              # ... in this time: it is told as it runs out, and leaves what works
cdeck run --continue "..."               # ... in the session that you had last in this folder
cdeck run --schema form.json "..."       # ... with an answer that a program can read; --result tells session, end and time too
cdeck run --allow "Bash(make *)" "..."   # ... with a leave for this once; --deny, --role, --say, --mcp and --turns bound it as well
cdeck sessions                           # what is open, and the ids; the start of an id is enough
cdeck attach 3f2a                        # see a session and talk to it here; Ctrl-C twice leaves it at work
cdeck move 3f2a --as personal            # another account or harness goes on with its work
cdeck run --at lab "..."                 # ... on another of your machines; "--at any" takes the one with the most room
cdeck machines                           # your other machines: reached or not, their room, what waits there
cdeck attach lab/3f2a                    # a session of another machine, on this terminal
cdeck open                               # the deck in a browser
cdeck acp                                # what an editor starts (Zed, JetBrains): cdeck setup editor --acp
```

**Commands.** `/help` in a Native session lists what it answers itself, at once and without a model, under the names that
Claude Code gives them. A few that change how you work:

| Command | What it does |
| --- | --- |
| `/btw <question>` | asks on the side while the work goes on; nothing of it stays in the conversation |
| `/goal <what is to be so>` | works on until the commands that were run show it; `/goal check <command>` leaves that to a command |
| `/fork [name]` | copies the conversation into a session of its own, to try something else |
| `/add-dir <folder>`, `/cd <folder>` | works in another folder too; goes on with the conversation in another folder |
| `/context`, `/usage` | what fills the window; what the session and its children have used, and what for |
| `/list [item]` | all that is to be done, by the session and its children, in order; or everything that happened to one item |
| `/loop [5m] <what to do>` | does it again and again: at that interval, by a crontab line, or when it sees fit; it goes on after a restart |
| `!<command>`, `@file`, `@file#5-10` | runs a command of yours and tells the model what came out; takes a file or lines of it along |
| `/recap`, `/compact <what to keep>` | where the session stands, in two sentences; folds the conversation up and keeps what you name |
| `/init`, `/simplify`, `/code-review`, `/security-review` | writes the instruction file; cleans up the change at hand, or looks for faults in it |
| `/agents`, `/tasks`, `/diff` | the children and how they stand; what runs in the background; every file changed |

**Skills, commands and roles** are those of Claude Code, with what their heads ask for: tools, model, effort, arguments, hooks, commands
whose output goes into the text, a child to do it, and notes that a role keeps. [More](docs/harness.md#what-a-skill-asks-for).

**Hooks** run at 28 moments, as a program, an address, a tool of a server or a question to a small model.
[More](docs/harness.md#what-a-hook-is-told-by-native).

**MCP servers** are those that Claude Code has here, those of the project, and any that you add for Native alone. Claude Code is not needed for
any of it:

```sh
cdeck setup mcp list                                  # what a session here has
cdeck setup mcp add docs https://docs.example/mcp     # an address; for a program: add <name> -- <command>
cdeck setup mcp login docs                            # sign in to it in your browser; in a session: /mcp login docs
cdeck setup mcp add browser                           # known by name: browser, chrome (the one you have open), desktop
```

`/ios` and `/android` work with a simulator, an emulator or a phone.

The daemon keeps that login and renews it for every session, so you sign in once a machine. [More](docs/harness.md#servers-of-tools-mcp).

Plugins and marketplaces made for Claude Code work in Native, and it needs no Claude Code to fetch them:

```sh
cdeck setup plugin add owner/repository               # a marketplace or a plugin; in a session: /plugin add owner/repository
cdeck setup plugin find review                        # look in the marketplaces that are here
cdeck setup plugin add name@marketplace               # shows what it runs
```

[More about plugins](docs/harness.md#plugins).

**One list holds the work.** Each point of your request becomes an item that quotes your words, with a priority from 0 to 9, a
command that shows it is done, a time and the items it needs. 0 stops everything else, also at the children. A turn ends when every item
is verified or cancelled, or says what is still open. The list is on the disk: a session whose process ended goes on from it.
[How it works](docs/tasks.md).

**Children start on the model that fits.** Every item has one of sixteen kinds of work, which choose the account and the
model. With a command that checks it, the router starts a child where such work has passed at the least cost, and hands
it to a stronger model with a clean window when the check fails twice.

**A project says what its sessions work in.** With a `[box]` in `.cdeck/project.toml`, every Native session there,
from whichever surface it is opened, works in a podman container with the project's own tools and the machine's own
hardware. No login goes in: models are reached through the daemon, and the program that a Claude plan needs runs
outside.

```toml
[box]
file = ".cdeck/Containerfile"    # built here when it changes; or image = "...", fetched once; neither: Debian with a compiler and git
gpu = true                       # Nvidia, AMD and Intel cards, and Nvidia through WSL 2
usb = true                       # every device that you may open, also those plugged in later
devices = ["/dev/ttyUSB0"]       # or single ones
memory = "32g"                   # without these two, all that the machine has
cpus = 8
network = true                   # the default; false leaves models reachable and nothing else, on Linux
```

A machine adds to this, or says otherwise, in a file of its own that `cdeck box` names: the same words without `[box]`,
`off = true` for none, and `mounts = ["~/datasets", "~/out:write"]` for folders outside the project, which a project
cannot ask for. The home folder in a box stays from one session to the next, so what a session installs there is there
for the next one. Your instructions, skills and hooks come along to read. It needs podman, and `crun` for devices that
are open to a group. On a Mac, containers run in a virtual machine that has no USB; work that needs that, Metal or
Xcode stays on the machine itself.

**The deck** is the console's Sessions page. Open questions stand at the top, the longest wait first, then a card for
each session, of Claude Code as of Native. A session opens with its whole history and its live turn, and takes what you
type. The first answer to a question counts, wherever it was given.

**The deck is over all your machines.** The machines of one fleet find each other over any network that connects them (a
LAN, Tailscale, another VPN), and each shows the teams of all. You read, answer, steer and start a session of another
machine as if you sat there; it works, and keeps its history, where it was started. One that cannot be reached is shown as
it was, with its age. Machines speak TLS 1.3 with each other, each side holding the other's key, and one may ask another
for its teams, and is given the fleet's store. A machine that nobody can dial, behind NAT or with
`CDECK_LISTEN=local`, dials out and is led over its own line.

**Machines join a fleet by its name.**

```sh
cdeck fleet home                         # on each machine; the first one makes it, the next ones ask to join
cdeck fleet accept                       # on any machine that is in it already, once both show the same six digits
cdeck fleet add lab                      # or from here, for a machine that you reach over ssh: nothing to compare
cdeck fleet                              # which machine leads, and who asks
cdeck fleet note lab "ask before you use the graphics card" --shared
cdeck fleet remove lab                   # cuts a lost machine off; cdeck fleet leave takes this one out
cdeck fleet drive                        # keep the fleet in your Google Drive, sealed
cdeck fleet pick                         # on a new machine, when none of the others is on
```

The name is called out on the local network, then the neighbours on Tailscale are asked; `--at <host>` names a machine
where neither gets through. Which machines there are is written in one file, `~/.cdeck/fleet/store.age`, which every
member has and only members can open: an [age](https://age-encryption.org) file, sealed to the key of each. A machine's own key is
`~/.cdeck/keys/private`; keep it as you would an ssh key. A machine that was removed is never taken back with its old key.

**An API key or a sign-in is given once, for all of them.** The keys of your accounts, and the sign-ins that cdeck makes itself, are in that
file too. Claude logins are not yet. A sign-in is good for a few hours and is then renewed with a
token that works once, so your machines agree on which of them does it, by a file in the fleet's folder in Google Drive that only one of them can
make. The machine that leads renews at half the life of a sign-in, any other one that cannot reach it at a quarter: none of them is
needed for the others to go on. Without `cdeck fleet drive` only the machine that leads renews.

**Your accounts are the same on every machine**: which there are, their names and roles, the routes, the account that sessions start on, and those
of single folders (`~/work` is the same folder everywhere; one that a machine does not have yet waits for it). A change on one is on all
within seconds, or when a machine is back. Of two changes the later one counts. An account that gets another name keeps its folder and its history on each machine; one that is
removed stays where a session runs on it until that ends. A machine that joins brings its accounts along: the same account under two names becomes one, and
another one whose name is taken gets the machine's name behind it. When a machine leaves, the accounts that came from the fleet go from it. If
the file with your accounts is damaged or lost, nothing is removed anywhere.

**What you give Claude Code is the same on every machine too**: your settings, `CLAUDE.md`, agents, commands, rules, skills, hooks, output styles, workflows,
themes and the memory of your projects, in `~/.claude`, where Claude Code has them. An edit or a deletion is on the others a few seconds after the last
keystroke. Files go straight from machine to machine; with `cdeck fleet drive` a sealed copy of them lies in Drive for when the machine that has one is off. A path under your
home folder means the same on each machine, also on Windows, and a login in your settings (`ANTHROPIC_API_KEY` and the like) never leaves it. Where the same file was changed on two
machines, settings are put together by their keys and a memory's index by its lines; of any other file the later one counts and the other lies beside it
as `CLAUDE.conflict-lab-20261231093000.md`, which `cdeck fleet` names. A machine that joins brings its files along, one that lost them all gets them back, and when one leaves, what came
from the fleet goes from it unless you edited it there. Transcripts, `settings.local.json`, plugins and what hooks remember stay where they are.

In Drive there is one sealed copy of the store, in a folder that only cdeck sees. `cdeck fleet pick` opens it with the
passphrase that you chose with `cdeck fleet drive`; nobody can reset that. One Google account can hold several fleets.

What a removed machine has read it still knows. The fleet renews every sign-in that it had, which ends its copies; `cdeck fleet` names the
API keys that you have to replace; and `cdeck fleet remove` leads you through a new sign-in to Google with another passphrase.

**A new team goes where there is room.** Choose a machine, or leave the choice to cdeck. The project is cloned there from
its remote when it is missing, to the same place under the home folder, with that machine's own git sign-in; you are
told what you have not pushed, since the team works without it. No machine is overrun: it takes one team for every 4 GB
of memory, starts a few at a time, and the rest wait in line with what you told them. Whole test suites and full builds
run one at a time on a machine; name more such commands with `heavy = ["make release"]` in `.cdeck/project.toml`.

**A question seldom stops the work.** Native says what it recommends. What can be undone it does at once, marked as
assumed, and you can overturn it. What cannot be undone waits for you, while the other items go on.

**A full account does not end it either.** The next account takes over in the middle of a session. With none left, the
session goes on by itself when one may have room again and says at what time; Stop calls that off.

**It works by rules.** An item of its list is done only by a command that ran after the last edit, and is checked again when a later edit touches what it rests on. A second fix that
failed, a loosened test, a raised timeout or a public name that went without being asked for puts one line into the
result. Every test there is runs once, when the work is built; what failed then runs by name. `cdeck stats` counts how
often each rule fired, and what every session used and for what.

**A project keeps what it taught**, in a `.cdeck/` folder that git carries to your other machines. `cdeck remember
"always start the emulator first"` adds to it at once. The house goes over a project's sessions when they have been quiet
for ten minutes, for at most 1% of the project's tokens, and commits that folder alone. `cdeck house` shows what it
changed and `cdeck house undo <id>` takes it back; `house = false` in `.cdeck/project.toml` switches it off.

[docs/harness.md](docs/harness.md) describes a session's log and the API; [docs/deck.md](docs/deck.md) says where this
is going.

### On a phone

```sh
cdeck setup phone                         # through Tailscale; or: cdeck setup phone https://deck.example.net
cdeck setup phone "iPhone" --remove       # sign one device out; without a name, all, and the address goes too
```

It shows an address and a code. Open the address on the phone, type the code, and the same deck is there at the phone's
width; the phone stays signed in until it has not been seen for 90 days. On an iPhone or iPad add the page to the Home
Screen first and type the code there. Under Settings, "Phones and notices", you turn on being told, also while the page
is closed: when a question has waited for half a minute, when a team failed and, if you want, when one has finished and
stood still for ten minutes. A Native session can also send you a line of its own, where you asked it to say when something is
so. A tap opens that team, on whichever machine it is.

A browser takes notices only over `https`. `cdeck setup phone` has
[Tailscale](https://tailscale.com/docs/reference/tailscale-cli/serve) pass the console on with a certificate, inside your
own network; the phone needs Tailscale too. Certificates have to be turned on once in your network's admin page, and the
names of the machines that use one become public in the certificate logs. A proxy of your own serves as well: give its
address, and have it pass on `/__cdeck` with the `Host` header as it came. Notices go through the service of the
browser's maker (Apple, Google, Mozilla), encrypted for that one browser: it sees that something came and when, and no
word of it.

### A Windows machine

Windows itself can neither keep a session's commands inside their project nor run a box. Its Linux subsystem (WSL 2) can
do both, with the machine's own GPU, USB devices, processors and memory. So on Windows the sessions work in there, and
on your deck the machine is one like the others:

```powershell
cdeck setup wsl                  # the default distribution, or: cdeck setup wsl Debian
cdeck setup wsl usb              # what is plugged in; "usb 4-4" gives that port to Linux for good
wsl -d Debian                    # then `cdeck sync login`, and the machine is on your deck
```

It takes the distribution that is there, or installs Debian, and makes your account in it, after your folder in Windows
and without a password (`wsl -d Debian -u root` is the administrator there). It turns systemd on, installs podman, crun,
git and cdeck, and adds one service to Windows that keeps the distribution awake from your sign-in on: without it WSL
ends it 15 seconds after its last window closes, with the sessions in it. What only you can do is said with its command:
installing WSL (as administrator, once) and sharing a USB device (`usbipd bind`, as administrator, once for each). When
WSL has to restart and something runs in it, it asks for `--restart` first.

Work in there may use the whole machine, and Windows keeps enough to go on:

| | The distribution gets | Windows keeps |
|---|---|---|
| Memory | up to three quarters; what it does not use goes back | a quarter |
| Processors | seven of eight | one of eight, at least one |
| Disk | up to what is free on the drive | a twentieth of the drive (20 GB or more) and room for the swap file |
| GPU | all of it, through Windows' driver | shares it |

A limit that you wrote in `.wslconfig` stays. The disk is held so only in a distribution that nobody has used yet: WSL
gives each a disk of a terabyte, whatever the drive has. For one with your files on it, it says the command.

The machine's address needs nothing: a machine that others cannot dial, as this one behind Windows, dials out to them.
Its daemon listens on port 34318, beside the one of Windows on 34317, so `cdeck open` works on both sides.
Keep projects in the distribution's home folder; under `/mnt/c` every file goes through Windows and is slow. Windows
must be signed in for the machine to work, and awake. `cdeck setup wsl --remove` takes the service out and leaves the
distribution as it is.

## In VS Code

`cdeck` in the status bar, installed by `cdeck setup editor` into every editor that speaks the `code`
CLI (VS Code, Insiders, Cursor, Windsurf and VSCodium, each found separately); `cdeck setup` shows
which have it, and `cdeck setup editor --remove` takes it out. The installer offers it when it
finds an editor and installs it without asking when there is no terminal to ask on
(`CDECK_INSTALL_NO_VSIX=1` skips it). An open window shows it at once. Where
an older version was running, that window changes to the new one when it is next reloaded; a reload ends the
Claude Code sessions running in the window, and they can be resumed from its history.

**Hovering the item opens the panel**: one row per account and one equal column per window (5 hours, the
week, and Fable's own week, titled `T1 (Fable)`), each with a percentage, the time to its reset and a
bar. A window with nothing running shows no time, and a dash means the plan has no such limit. The
default login shares a row with the profile that is the same account (`gramini`, `= default`). A check marks
where new sessions start and a pulse the account answering now. Icons do the rest, each saying what it
does in its tooltip: on a row, the play button starts new sessions there (`cdeck use`) and the
padlock locks or unlocks the account; a row whose login has expired offers its sign-in. The line of
column titles also holds the router and sync (a click turns the router off, or syncs now) and refresh,
add, console and menu. A sentence appears only when something needs you. The popup is a hover because that is the only
anchored surface an extension has; there is no API to open one on command.

Clicking the item opens a menu in sections: where new sessions start (Auto, the default login, each
profile, with their usage and resets), **This folder** (pin or unpin, `cdeck pin`), **Router**
(sticky, balanced, off) and **More** (sync, add or remove an account, refresh, turn cdeck off). A
second item beside it shows the permission mode (`cdeck mode`) and cycles to the next one on a click,
asking first before bypass. Anything that needs a browser, such as signing in or setting up sync, opens
a terminal in the editor running that cdeck command. Choosing an account makes every new Claude Code
session, in every window and terminal, start on it; sessions already open move at their next turn
boundary, with no reload, as [above](#switching-every-claude-at-once). When sync is on and another
machine asks to join, a notification shows the machine's label and code with **Allow** and **Deny**
(`cdeck sync approve` and `cdeck sync deny`). Commands also turn the router on and off and start,
run and stop sync.

A third item counts the teams that wait for an answer or work, and one click opens the one that has
waited longest in the console. Each question a team asks is said once, in one line, in the window in
front, and **Answer** opens the team's page at it; `cdeck.askInEditor` turns that off.

The editor reaches the account through Claude Code's `claudeCode.claudeProcessWrapper` user setting,
which `cdeck setup shims` writes, pointing at `~/.cdeck/bin/claude-vscode-wrapper`, editing the
file in place so its comments survive; Claude Code reads the setting for every session it starts, so
nothing needs a reload. A wrapper someone else set is left alone, and the install says so.

The extension holds no credential logic and reads none of cdeck's files except the daemon's port
and token. It calls the same `/__cdeck/api` the CLI calls, with the router token as a bearer, and
follows `api/events`, the server-sent stream on which the daemon announces every change, so the
status bar and the hover redraw when something changes, reading only what that change can have moved,
and poll nothing. Every Keychain read happens
in the daemon, with one set of tests. The two flows that need a terminal (`cdeck sync on`,
`cdeck sync login`) run the binary in a VS Code terminal. If VS Code was started from the dock on
macOS its PATH is not your shell's, so the extension also looks in `~/.local/bin`, `~/bin` and
Homebrew; the `cdeck.path` setting covers anywhere else, and `cdeck.showUsage` (default on) turns
the usage lookup off. With a cdeck that has no daemon API (a version from before the rewrite)
the item marks itself with a warning and offers to run `cdeck self update`. The build packs
`extension/` into the cdeck binary, and `cdeck setup editor` installs it.
It is not on the Marketplace yet.

## What is already running

Two terminals on one account share its five-hour window. cdeck shows what is running so you can
see that before adding a third, rather than after the limit arrives.

```sh
cdeck sessions [--json]   # what is running, on which account, and whether it is busy
```

```
● work    active   just now           /Users/you/work/api
○ work    idle     42m ago            /Users/you/work/docs
· client  outside                     pid 65767
  ! work runs 2 sessions on one account's limits
```

The menu marks a busy profile before you pick it (`● 2 running`, `○ idle`), and launching one that is
already in use says so and carries on. It is information, never a gate.

**How it decides.** The running claude processes are found by scanning them and reading each one's
`CLAUDE_CONFIG_DIR`: `ps -wwE` on macOS, `/proc/<pid>/environ` on Linux. A directory that belongs
to a profile means that profile; no directory means your default login. Busy and merely open are
different questions: Claude Code appends to its transcript as a conversation goes, so the newest
transcript under that session's own project directory is when the account last did any work; quiet
for five minutes reads as `idle`. This is one machine: a session on your laptop is invisible to your
desktop and both spend the same account. The scan is an aid, so a session that cannot be seen still
runs, it just does not appear. `CDECK_NO_SESSIONS=1` turns the whole thing off.

## Keeping tokens alive

A profile you launch often looks after itself: Claude Code refreshes its token as it works. A
profile you have not opened for weeks does not: its access token lapses in hours, and the refresh
token behind it carries an expiry about a month out, so a personal account you use twice a term can
quietly go dead between uses. The daemon therefore renews your logins every hour, on every system and with nothing
to set up. A run refreshes **only** what is inside two hours of expiring (each token once, as it nears its end). A run
missed while the machine slept is made up for within five minutes of waking, and so is one that could not reach the
server. `cdeck setup` shows the last run and anything quarantined, and warns after two hours without one.

`cdeck setup renewal` adds a job of the system's own, for when the daemon is down; `cdeck setup renewal --remove` takes
it away. The two count each other's runs and never spend a token twice. The job is a LaunchAgent at
`~/Library/LaunchAgents/dev.cdeck.renew.plist` on macOS, a systemd user timer under `~/.config/systemd/user/` on
Linux (a marked `crontab` line where systemd is not in charge), and a scheduled task on Windows, which skips it on
battery. It names the cdeck binary in full, since a scheduler starts its job with a bare PATH; `cdeck setup` warns when
it runs some other command, and `cdeck setup renewal` rewrites it. `cdeck self doctor` checks the same, with the
services, the shims and the editors' wrapper setting.

On macOS the services start when you sign in at the screen. A system daemon would start before that, but macOS does not
let one read the Keychain, where the logins are. After a restart a Mac is back on the deck once you have signed in.

### One refresher per login

Anthropic rotates the refresh token every time one is spent and retires the old one immediately, so
a login has room for exactly one refresher. Two Keychain items holding one login means two
refreshers, and the one that spends second gets `invalid_grant`, which Claude Code answers by signing
out ([claude-code#61923](https://github.com/anthropics/claude-code/issues/61923)). That is how a
session that had worked all morning ends up asking for a login, and it is why cdeck never copies a
credential and mints a token only for a login nothing else can be holding. The default login is
Claude Code's (read-only to cdeck, however close to expiry); a profile with a session running
belongs to that session, whether cdeck started it or not (`cdeck sessions` finds both); and when
cdeck cannot tell what is running, it declines. `cdeck setup` reports these as `left alone`, with
the reason.

Because it runs unattended, the job is timid by design: it works one profile at a time, the first
refresh token the server rejects ends the run and quarantines that profile until you sign it in
again, and a Keychain that will not answer stops the run with a message. When cdeck does refresh,
the result is written into every copy that held the old token in one pass: the Keychain item and,
where one already exists, the plaintext `.credentials.json` fallback (Claude Code reads both and
prefers whichever is unexpired); cdeck never creates that file. Removing the last Anthropic
profile removes the schedule with it, and every uninstall path (`cdeck self uninstall`,
the installer's `--uninstall`) takes the plist, timer or crontab line away; `--keep-config` keeps the
profiles, so it keeps the schedule.

## Auto: the account the router ranks first

`cdeck auto` starts a session on the Anthropic account the router ranks first right now, and
`cdeck use auto` does the same for every new session. It is a choice made at launch, by
[the order above](#the-order-earliest-deadline-first): the account whose room runs out first, by its
five-hour window, its week and the model class asked for. It never moves a login or touches a running
session; for failover in the middle of a session use the
[router](#routing-one-router-your-accounts-and-your-own-models), which asks the same question on
every turn. Auto is the first row in the launch menu and a row in the editor's hover, and it never
refuses: when nothing has room it still names the account that comes back first, and when no account
can be read it launches your default login. `cdeck account best` prints the choice and the reason
(`--tier` for a tier other than T2).

Room is measured in work, not percent: 3% used on a Max 20x seat is more room than 55% used on a 5x
seat, so each percentage is multiplied by the plan's size. A profile at 95% is left alone, and a
login that failed is a state, never read as an empty account. The order is the daemon's one copy of
it (`ranking` in `GET /__cdeck/api/state`), so the CLI, the menu, the editor item and the router
cannot disagree.

## Z.ai GLM Coding Plan

One of the two providers that a Claude Code session can run on. From the outside it behaves
like any other profile. Underneath it differs in one way: a GLM plan is an endpoint plus a key,
reaching Claude Code through the environment rather than through its credential store.

```sh
cdeck account add glm --provider zai           # signs in through Z.ai's browser flow, then stores the key
cdeck account add glm --provider zai --api-key # paste a key from the Z.ai console instead
cdeck account add glm --provider zai --no-browser  # print the URL instead of opening a browser
cdeck account add glm --provider zai --paste   # always paste the redirect URL back
cdeck glm                              # launch it
cdeck account login glm                # sign it in again
cdeck account logout glm               # forget the stored key, on every machine of the fleet
cdeck --reconfigure glm                # choose the GLM models again
```

The sign-in is the standard OAuth authorization-code flow Z.ai's ZCode desktop app uses: you approve
the request at `chat.z.ai`; on macOS the redirect is captured automatically (the browser asks once
whether to open "cdeck OAuth Callback"), elsewhere you paste the `zcode://...` URL the browser
lands on; cdeck exchanges the code, has a coding-plan key named `cdeck` minted on your account,
checks it against the models endpoint and keeps it in the fleet's store. On the first launch the model wizard asks for a primary model, a
subagent model and a fast helper model, listing what your plan can use, and offers to save the
answer per project or as your user default.

`ZAI_API_KEY` is read for one job: adding a Z.ai profile where there is no terminal to paste into
(`ZAI_API_KEY=... cdeck account add glm --provider zai`). The key is checked and stored under that
profile. It is never read at launch, because an environment variable cannot say which profile it
belongs to. A router target of kind `zai` uses the profile named in its `zaiProfile`, or your first
Z.ai profile when it names none.

### What gets set in the child process

`ANTHROPIC_AUTH_TOKEN` carries the stored key and `ANTHROPIC_BASE_URL` is
`https://api.z.ai/api/anthropic`; `ANTHROPIC_MODEL` and `ANTHROPIC_DEFAULT_OPUS_MODEL` the primary
model, `ANTHROPIC_DEFAULT_SONNET_MODEL` and `CLAUDE_CODE_SUBAGENT_MODEL` the subagent model, and
`ANTHROPIC_DEFAULT_HAIKU_MODEL` the fast model; `CLAUDE_CODE_AUTO_COMPACT_WINDOW` the primary
model's context window, when one is known; `API_TIMEOUT_MS` is `3000000` and
`CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` `1`.

Z.ai's model list carries no context windows, so cdeck reads them from the table Z.ai publishes
in its models overview (docs.z.ai), with the list, every six hours. A window you set on the
console's Router page wins over it (`PUT /__cdeck/api/router/models/context`), and a model in
neither has no window: no `[1m]` and no compact window, so Claude Code keeps its own.

The profile's `CLAUDE_CONFIG_DIR` is set last so nothing in your config files can redirect it, and
`ANTHROPIC_API_KEY`, `CLAUDE_SECURESTORAGE_CONFIG_DIR`, `ANTHROPIC_CONFIG_DIR` and
`ANTHROPIC_PROFILE` are removed from the child environment, because each would repoint a profile's
credentials or raise Claude Code's auth-conflict prompt. Models with a context of 1M or more get
the `[1m]` suffix Claude Code expects. `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` and
`CLAUDE_CODE_OAUTH_TOKEN` inherited from your shell override an account login: cdeck reports them
and carries on, but never sets `CLAUDE_CODE_OAUTH_TOKEN` itself, for the reason under
[Sync](#sync-the-same-profiles-on-every-machine).

## Passing arguments to Claude Code

cdeck is a launcher, so most of what you type is not for it. The rule is positional: naming a
profile ends cdeck's own options, and after that word every argument is claude's. Bare words that
are not profiles are claude's too, so its subcommands work unchanged: `cdeck mcp list`, `cdeck
auth status`, `cdeck doctor`.

```sh
cdeck work --resume 1b4f0e9a-…          # claude gets --resume <id>
cdeck work --verbose -p "explain this"   # --verbose is claude's here
cdeck --verbose work -p "explain this"   # --verbose is cdeck's here
cdeck -- --help                          # claude's help; cdeck --help is cdeck's
cdeck -- --version                       # claude's version; cdeck -V is cdeck's
```

### The flags cdeck takes first

These matter only when they come **before** a profile name or without one:

| Flag                                                         | cdeck's meaning                                    | How to reach claude's           |
| ------------------------------------------------------------ | -------------------------------------------------- | ------------------------------- |
| `--account <name>`                                           | the account to start, for scripts and aliases      | after the profile name, or `--` |
| `--model <id>`, `--subagent-model <id>`, `--fast-model <id>` | the GLM models of a Z.ai profile                   | after the profile name, or `--` |
| `--reconfigure`                                              | choose those models again                          | n/a                             |
| `--stand-in <T>`                                             | the tier a local model server stands in for        | n/a                             |
| `--verbose`, `--quiet`                                       | more, or only warnings and errors, on the terminal | after the profile name, or `--` |
| `--json`                                                     | machine-readable output for `usage` and friends    | after the profile name, or `--` |
| `--no-banner`                                                | skip the splash                                    | n/a                             |
| `-h`, `--help`                                               | cdeck's help                                       | `cdeck -- --help`               |
| `-V`, `--version`                                            | cdeck's and claude's versions                      | `cdeck -- --version`            |

The rest belong to a command, and `cdeck help <topic>` lists them beside it: adding and signing in
(`--provider`, `--share`, `--url`, `--sso`, `--console`, `--email`, `--api-key`, `--no-browser`,
`--paste`, `--no-login`); `--force`, `--fix`, `--yes`, `--keep-config`; `--remove` for
`setup`; `--balanced`, `--summary`, `-n <count>`, `--init`, `--print` for the router; `--forget` and
`--erase` and `--replace` for sync; `--dir` for `pin`; `--path` for `self log`; `--wrapper`, which marks a session an
editor started, on `cdeck exec`; and `--log-level`, `--log-file`, `--no-log` for every command.
`--settings` is claude's alone: a profile that shares config already passes one, pointing at the
filtered copy, and claude reads the last `--settings` on the command line, so a file of your own
comes after and wins.

### Resuming a session

Session ids come from claude (`claude --resume` with no value lists them, and `--bg` prints the id of
a background session). They are per config directory, so they follow the profile: `cdeck work
--resume <id>` resumes in the work profile and `cdeck work -c` the most recent session there. With
**shared history**, a session started under any profile that shares it can be resumed from another,
rewind checkpoints included, and `--continue` picks the most recent session in the directory whoever
wrote it. That is how a conversation moves to another account: `cdeck use personal` (or `cdeck
personal -c`), then `claude -c`. With `--share config` or `--share none`, a profile sees only its own
sessions; `cdeck account list` shows which profiles share history.

## Sharing, and what profiles do not isolate

Every profile shares your settings and history by default: there is one global `~/.claude`, and a
profile's directory links to the items it shares, so every account reads and writes one copy of them.
Pick something else with `--share config`, `--share history` or `--share none`, or in the wizard, or
later with `cdeck account share <name> all|config|history|none`.

**Shared settings** link the directories Claude Code reads rather than owns (`agents`, `commands`,
`skills`, `rules`, `output-styles`, `workflows`, `themes`, `plugins` and `ide`) plus `CLAUDE.md`.
Your `settings.json` cannot be a link, because Claude Code rewrites it with a temp file and a
rename, so the profile's `settings.json` is a copy cdeck manages. The daemon watches it: a change
Claude Code makes inside a profile (`/model`, `/permissions`) is folded into `~/.claude/settings.json`
and pushed to every other sharing profile within about 150 ms of the last write, so your settings
keep one home and running sessions follow, since Claude Code reloads settings it sees change. Before
a profile starts, cdeck checks with a few `stat` calls (about 75 µs for the whole set) that its
copy is in step, and puts it in step itself only when the daemon is down. The copy drops
authentication keys always, and for a Z.ai profile also the model keys and `model`, which are never
folded back either, because a settings `env` block outranks the process environment and would
otherwise override the GLM models you selected.

**Shared history** links `projects/`, `history.jsonl` and what a transcript refers to: rewind
checkpoints, pasted text, `plans`, `tasks`, `todos` and `session-env`. So `/resume`, rewind and
prompt history span profiles, and a work transcript can be continued from a personal profile; make
the profile private if that is not what you want. A sharing profile found holding its own copy of
something (a write replaced the link with a real file) has that copy folded back into the shared one
and the link restored; a file that would overwrite a different one is kept beside the profile as
`<item>.unmerged-<time>`, and nothing is deleted that the shared copy does not already hold byte for
byte.

**Private by choice.** Turning privacy on starts the profile's private settings as a copy of the
global ones at that moment (hooks and permissions carry on working) and its private history empty.
Turning it off re-links the profile to the global items and moves what it made private, intact and
unmerged, to `<profile root>/private-archive/<UTC timestamp>/`; nothing private is folded back.

**Never shared:** credentials, `.claude.json`, caches, sessions and telemetry. A new profile is
seeded from a short allowlist of your `.claude.json` (onboarding state, theme, install method and
update preferences); identity, entitlement caches, the projects map with its tool permissions and
usage statistics are never copied, and MCP servers and trusted folders only if you say yes.

Not isolated, and worth knowing:

- **Managed settings** from an MDM policy (`/Library/Application Support/ClaudeCode/`,
  `/etc/claude-code/`) are machine-wide and apply to every profile. `cdeck account check` reports them.
- **`~/.claude/.device-keys.json`** is written by Claude Code in your home directory whatever the
  config directory says. cdeck itself writes only two things under `~/.claude`: your
  `settings.json`, with changes you made inside a profile, and the shared directories, by moving a
  profile's own entries into them. Never a credential, never `~/.claude.json`; a contract test names
  the only modules allowed to write there.
- **Your Z.ai API key** is an account-level object. Two profiles pointed at the same Z.ai account
  share that account's quota.
- **Anything you chose to share.** `cdeck account list` always shows the choice.

## Configuration

Two dotenv files, no secrets in either: `./.cdeck/env` (project choices, safe to commit) and
`~/.cdeck/settings` (user defaults).

```sh
CDECK_MODEL=glm-5.4
CDECK_SUBAGENT_MODEL=glm-5.3-flash
CDECK_FAST_MODEL=glm-5.3-flash
CDECK_PROFILE=glm          # optional: skip the menu for this project
```

Precedence per value: command-line flag, then process environment, then project file, then user file,
then the built-in default. Any other `KEY=value` lines in these files are passed through to `claude`.
The model wizard runs on a Z.ai profile's launch when there is no user settings file (and the project
file does not pin all three models), or with `--reconfigure`. A `CDECK_PROFILE` naming a profile
you do not have falls back to the menu with a warning, since the project file is committed and your
teammates have their own profiles. Profiles live in `~/.cdeck/profiles.json`, each with its
directory recorded at creation so that changing `CDECK_HOME` later cannot orphan its credentials;
the route table is `~/.cdeck/router.json`, the active account and pins `~/.cdeck/accounts.json`,
and the shims `~/.cdeck/bin`.

### Environment variables

| Variable                                                                                                                                           | Effect                                                                                                                                                  |
| -------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ZAI_API_KEY`                                                                                                                                      | a key for `cdeck account add <name> --provider zai` where there is no terminal; checked and stored, never read at launch                                |
| `CDECK_PROFILE`                                                                                                                                    | default profile, skips the menu                                                                                                                         |
| `CLAUDE_CONFIG_DIR`                                                                                                                                | never set by cdeck for the default login; an inherited value is left as it is, and it hides your default login                                          |
| `CDECK_HOME`                                                                                                                                       | config directory (default `~/.cdeck`)                                                                                                                   |
| `CDECK_CLAUDE_BIN`                                                                                                                                 | path to `claude`                                                                                                                                        |
| `CDECK_EXEC_DEPTH`                                                                                                                                 | set on a claude cdeck starts; a chain deeper than eight is refused as a shim calling itself                                                             |
| `CDECK_KEYS_AGENT`                                                                                                                                 | set by cdeck in the keys agent's own process, so it reads the Keychain itself and never asks itself                                                     |
| `CDECK_NO_KEYCHAIN=1`                                                                                                                              | use the file store even on macOS                                                                                                                        |
| `CDECK_NO_NATIVE_CALLBACK=1`                                                                                                                       | always paste the redirect URL                                                                                                                           |
| `CDECK_NO_BANNER=1`                                                                                                                                | skip the splash                                                                                                                                         |
| `CDECK_NO_SESSIONS=1`                                                                                                                              | do not track running sessions, and do not report them                                                                                                   |
| `CDECK_ALLOW_SETTINGS_OVERRIDE=1`                                                                                                                  | launch even when a settings `env` block overrides this session                                                                                          |
| `CDECK_NO_UPDATE_CHECK=1`                                                                                                                          | skip the daily check for a newer version                                                                                                                |
| `CDECK_LISTEN`                                                                                                                                     | `local` (or `loopback`) in `~/.cdeck/settings` keeps the daemon on `127.0.0.1`; unset, it listens on every interface, for the LAN and a VPN             |
| `CDECK_TIME_SERVERS`                                                                                                                               | time servers in place of the usual four, comma-separated, or `off`; also in `~/.cdeck/settings`. cdeck asks them how far this machine's clock is off, corrects what it records, and never sets the clock |
| `CDECK_LISTEN_NAMES`                                                                                                                               | comma-separated names a network peer may call this machine by (its host name and `<host>.local` are always allowed; add a Tailscale MagicDNS name, say) |
| `CDECK_RELEASES_URL`                                                                                                                               | where `self update` looks for releases (a mirror or a test server; default the GitHub API)                                                              |
| `CDECK_ROUTER`                                                                                                                                     | set on a routed session's child process, to the router's port; you never set this yourself                                                              |
| `CDECK_GOOGLE_AI_CLIENT_ID`, `CDECK_GOOGLE_AI_CLIENT_SECRET`                                                                                       | the desktop client that a Google AI Ultra account signs in under                                                                                        |
| `CDECK_GOOGLE_CLIENT_ID`, `CDECK_GOOGLE_CLIENT_SECRET`                                                                                             | sync: an OAuth client of your own instead of Gramini's published one                                                                                    |
| `CDECK_GOOGLE_CLIENT_URL`                                                                                                                          | sync: where the OAuth client is read from (default `https://gramini.com/zclaude/google-oauth.json`)                                                     |
| `CDECK_LOGIN_TIMEOUT`                                                                                                                              | seconds to wait for the browser (default 300)                                                                                                           |
| `CDECK_KEY_NAME`                                                                                                                                   | name of the key minted on your Z.ai account (default `cdeck`)                                                                                           |
| `CDECK_BASE_URL`                                                                                                                                   | API base (default `https://api.z.ai`)                                                                                                                   |
| `ZAI_OAUTH_CLIENT_ID`, `ZAI_OAUTH_AUTHORIZE_URL`, `ZAI_OAUTH_TOKEN_URL`, `ZAI_OAUTH_REDIRECT_URI`, `ZAI_BIZ_LOGIN_URL`, `CDECK_ANTHROPIC_BASE_URL` | endpoint overrides if Z.ai changes its allowlist or paths                                                                                               |
| `CDECK_ZAI`                                                                                                                                        | ignored: it belonged to the old environment-only profiles                                                                                               |

The installer's variables are under [Install](#install) and the log's under [Run logs](#run-logs).

## Settings that would override a session

Claude Code applies the `env` block of its settings files **over** the process environment, and it
reads four tiers: your user settings, `./.claude/settings.json`, `./.claude/settings.local.json`, and
machine-wide managed policy. On a cdeck launch (`cdeck <profile>`), if any of them sets a variable
cdeck is about to set to a different value, the session would silently run with the file's value,
so cdeck stops and asks whether to quit and edit the file or launch anyway. It never edits the
file, and a run without a terminal exits with code 2; `CDECK_ALLOW_SETTINGS_OVERRIDE=1` launches
anyway. A `claude` started through the shim does not stop: the file's value applies, as it does for a
plain `claude`. Identical values and the `opus`, `sonnet` and `haiku` aliases are not conflicts.

## Run logs (post-mortem)

A `cdeck` command writes a structured JSON-lines log to
`~/.cdeck/logs/cdeck-<date>-<time>-<pid>.log` (every one from the last day, up to 1000, and the
30 newest beyond that): the run header, every
settings file read, the profile and models chosen, each HTTP call with status and timing, and claude's
exit code, secrets redacted (`****xxxx`). A `claude` through the shim writes none, since it starts
claude itself.

```
cdeck self log            # latest run, one line per entry
cdeck self log --json     # the same as JSON
cdeck self log --path     # just the file path
cdeck self info [--json]  # versions and paths; also the current run's log file
```

Levels are `error`, `warn`, `info`, `debug` (default) and `trace` (adds request headers and bodies).

| Control                                       | Effect                                                                                            |
| --------------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `--log-level <level>`, `CDECK_LOG_LEVEL`      | detail written to the file; `off` disables it                                                     |
| `CDECK_LOG_CATEGORIES`                        | `auth,http` keeps only those; `-console,-http` drops those; forms mix                             |
| `--log-file <path>`, `CDECK_LOG=<path>`       | write this run's log to a specific file                                                           |
| `--no-log`, `CDECK_NO_LOG=1`, `CDECK_LOG=off` | no run log at all                                                                                 |
| `CDECK_LOG_DIR`                               | directory for run logs (default `~/.cdeck/logs`)                                                  |
| `CDECK_LOG_KEEP`                              | run logs kept beyond the last week (default 30; all written to in the last week stay, up to 1000) |

When a run fails, the error line on the terminal is followed by the path of that run's log.

## Troubleshooting

| Symptom                                                                       | What is going on                                                                                                                                                                                                                                                                                                        |
| ----------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `cdeck` exits 3 before doing anything                                         | Claude Code is not installed, or not on the PATH this shell has. The line names the install command; `CDECK_CLAUDE_BIN` points at a `claude` kept somewhere else.                                                                                                                                                       |
| A profile says "signed out" right after you signed in                         | The sign-in ran with a different config directory. `cdeck account show <name>` prints the directory and the credential item; run `cdeck account login <name>` again.                                                                                                                                                    |
| `cdeck account add` removed the profile it just made                          | The sign-in did not finish (browser closed, wrong account refused), and a half-made profile is never kept. Run it again, or pass `--no-login` and sign in later.                                                                                                                                                        |
| Plain `claude` in a new terminal is signed out                                | Your shell exports `CLAUDE_CONFIG_DIR`, probably from `eval "$(cdeck account env …)"`. `cdeck self info` reports it. Unset it, and prefer `cdeck account shell`.                                                                                                                                                        |
| Plain `claude` is on the wrong account                                        | cdeck never changes it. Whatever `claude /login` last signed in is what it uses; `cdeck account list` shows it as the first row.                                                                                                                                                                                        |
| The VS Code extension changed accounts                                        | Something launched the editor from a pinned shell. Start it from a clean terminal.                                                                                                                                                                                                                                      |
| `cdeck account remove` refuses                                                | A session is running on that profile. Quit it, or pass `--force`.                                                                                                                                                                                                                                                       |
| "unknown (keychain locked?)" in `cdeck account list`                          | The Keychain could not be queried, which happens over SSH and on a locked screen. It is not a claim that you are signed out.                                                                                                                                                                                            |
| A profile keeps asking to trust a folder                                      | Trust is per config directory. Answer once per profile, or let `cdeck account add` carry your trusted folders over when settings are shared.                                                                                                                                                                            |
| A profile was signed out on its own                                           | `invalid_grant` on a refresh: another client held the same login. Sign it in again with `cdeck account login <name>`; cdeck itself never refreshes a login it does not own.                                                                                                                                             |
| Shared agents or commands stopped updating                                    | A write turned the symlink into a real file. `cdeck account check` names it; move the local copy aside and run `cdeck account check --fix`.                                                                                                                                                                             |
| `cdeck` exits 2 naming a settings file, or a Z.ai profile ignores your models | A settings `env` block overrides the session. cdeck names the file and the keys; edit that block, or set `CDECK_ALLOW_SETTINGS_OVERRIDE=1`.                                                                                                                                                                             |
| A new machine waits to join                                                   | Nobody has approved it. On a machine already syncing, `cdeck sync status` shows its label and code; `cdeck sync approve <machine>` lets it in.                                                                                                                                                                          |
| `claude` through the shim starts cdeck for some accounts                      | The shim answers an Anthropic profile, your default login or a fresh `auto` pick from its table and runs claude itself, with no cdeck process. A Z.ai profile (its key is in the fleet's store), routing on    with the daemon not running, or a missing table goes through `cdeck exec`; `cdeck setup` shows what is in place. |

## Exit codes

| Code     | Meaning                                                                             |
| -------- | ----------------------------------------------------------------------------------- |
| claude's | `claude` ran; its exit code is passed through (128+n for signals)                   |
| 1        | unexpected error (re-run with `--verbose`)                                          |
| 2        | usage error, or no terminal where one is needed                                     |
| 3        | `claude` not installed                                                              |
| 4        | Z.ai sign-in or key provisioning failed                                             |
| 5        | a key you supplied (`ZAI_API_KEY` or inherited `ANTHROPIC_AUTH_TOKEN`) was rejected |
| 6        | Z.ai unreachable                                                                    |
| 130      | interrupted                                                                         |

Non-interactive use (CI, scripts) never prompts: pass an account name or `--account`. Without a
terminal `cdeck account add` needs a name and `--provider` and skips the sign-in (unless
`ZAI_API_KEY` holds a Z.ai key), `cdeck account remove` needs `--yes`, and signing an Anthropic
profile in needs a browser and so a terminal.

## Security and privacy

- Everything cdeck tells Claude Code travels in the environment of the one `claude` process it
  spawns, plus the profile's own directory. It never edits your project's `.claude/` files, and under
  `~/.claude` it writes only what [Sharing](#sharing-and-what-profiles-do-not-isolate) names.
- **It never writes your default login.** Not the Keychain item `Claude Code-credentials`, not
  `~/.claude.json`, and it copies no credential between stores. A contract test lists the few source
  files that may name a Claude Code path at all and checks that none of them writes one, and an
  end-to-end check hashes `~/.claude` before and after creating and removing a profile.
- cdeck never writes a Claude Code settings file or an editor's settings, with one exception: the
  `claudeCode.claudeProcessWrapper` user setting, which `cdeck setup shims` writes and `--remove`
  takes out.
- The launch table (`~/.cdeck/launch.env`) holds the account a `claude` started in each folder runs
  on and, while routing is on, the router's address and admission token. It is readable by you alone
  and is rewritten, never edited.
- API keys, and the sign-ins that cdeck makes itself (ChatGPT, Copilot, Grok, GitLab, MCP servers, Google Drive):
  `~/.cdeck/fleet/store.age`, an [age](https://age-encryption.org) file sealed to the key of each machine of your fleet. Nothing of it is in a
  Keychain or a credential manager, so commands over ssh work. `~/.cdeck/keys/private` (0600) opens it: whoever can read
  that file has all of them, so encrypt the disk of each machine.
- The `cdeck` key on your Z.ai account is durable: `cdeck account logout` and `cdeck account remove` take it off your machines, so
  revoke the key itself at https://z.ai/manage-apikey/apikey-list.
- Anthropic logins are stored by Claude Code itself, keyed by the config directory. cdeck reads one
  only to ask a plan how much quota is left, or to refresh a login nothing else holds; `cdeck account list`
  only asks whether an item exists. Every write is read back before it is called done.
- Uninstalling signs every profile out: each profile's Claude Code credential item sits outside
  `~/.cdeck`, so it is removed by name. `--keep-config` keeps the profiles, and therefore their
  logins. Your default login is never touched.
- The key travels only to `api.z.ai`, `zcode.z.ai` and `chat.z.ai`. No telemetry.
- **Routing Anthropic traffic carries an account risk** that no setting removes: Anthropic's terms
  restrict third parties intermediating subscription credentials. See
  [Before you turn it on](#before-you-turn-it-on-the-risk-to-your-accounts). Routing is off until
  you accept that, per machine, with `cdeck router on`.
- **The daemon listens on every interface by default**, so the LAN and a VPN reach the console and
  the API; `CDECK_LISTEN=local` in `~/.cdeck/settings` keeps it on `127.0.0.1`. A request from
  another machine must name this machine in its `Host` header (an IP address or one of its names),
  the proxy path takes the router token, and the console needs a ticket that only `cdeck open --lan`
  on this machine mints, through a single-use link that expires in sixty seconds. The link is plain
  HTTP: on a Wi-Fi LAN the token and the ticket travel in clear, so use it on a network you trust or
  over an encrypted VPN (Tailscale, WireGuard). The proxied paths ignore cookies entirely, so a
  hostile page in your browser cannot make the browser spend your quota; the console takes a cookie
  those paths never accept.
- **Through the address of `cdeck setup phone` only the console and its API are reached**, never the routes to a model.
  Who comes that way is a stranger until a code is typed: eight letters, for one device and ten minutes, and twenty wrong
  tries end every open code. The cookie is kept only as a digest in `~/.cdeck/devices.json`, beside the key that signs
  notices.
- **The router's request log is metadata only**: class, target, account, model id, status, duration,
  token counts, session and purpose. No prompts and no responses, not behind a flag, and no setting turns it on. It is
  kept for 90 days.
- **A session keeps what was said and done**, in `~/.cdeck/sessions/<id>`, readable by you alone and never synced:
  prompts, replies, and what commands printed. Text that looks like a secret is masked where output is shown or sent to
  a model. A session goes 90 days after its last event and full outputs after 7; `cdeck sessions rm <id>` removes one
  now.
- **What a Native session can touch.** On macOS and Linux the system keeps its commands from writing outside the project
  and from reading where logins are kept; on Windows itself it asks before
  each command that does more than read, and in its Linux subsystem it is as on Linux. The network
  is open to commands everywhere, so a command can send what it can read. A project's box with `network = false` closes that on Linux, and `cdeck run --in <image>` does.
- **A project's `.cdeck/` folder is committed**, so nothing goes into it that holds a secret, a name, a mail address or a
  path of yours. What fails that check stays on the machine.
- **Sync** keeps its secrets (the Google sign-in, the vault key, the device key) in your credential
  store and everything else encrypted, in your own Drive. [The cdeck privacy
  policy](https://gramini.com/privacy/zclaude) says what sits where. Secrets are masked in every log
  line and error message.

## Performance

cdeck sits in the path of every request on a machine, so it is built to cost nothing
you notice. `rust/bench/gate10.py` measures it against a fake Anthropic API that streams replies in
chunks, comparing requests through the daemon with requests made directly. Measured on an
Apple-silicon MacBook Pro, 26 Dec 2026:

| Measure                         | Result                                                  |
| ------------------------------- | ------------------------------------------------------- |
| Added latency to the first byte | 0.159 ms median, 0.791 ms at the 99th percentile        |
| Resident memory                 | 11.9 MB idle, 15.9 MB with 20 replies streaming at once |
| CPU while idle                  | 0.00 s in a 30 s window                                 |
| Start to listening              | 7 ms                                                    |
| Release binary                  | 12.3 MB on macOS, 16.1 on Linux, 19.4 on Windows        |
| A session's own process         | 19.5 ms to its first request, 16 MB                     |

For comparison, the router this one replaced held about 155 MB resident.

What produces those numbers:

- **Async Rust end to end.** One tokio runtime, hyper for the server, reqwest on rustls for
  upstream. A streamed reply is forwarded frame by frame as it arrives, and the tap that reads usage
  from the stream keeps a few counters, never the reply.
- **Nothing on the request path touches disk or spawns a process.** Each account's access token is
  held in memory and refilled when its login changes; the account order is a snapshot swapped in
  whole and read under a short lock, so a request never waits for a re-rank.
- **No polling.** The daemon re-ranks when a file event, a timer set for the next window reset, a
  penalty or a wake from sleep tells it to ([docs/ranking.md](docs/ranking.md)). Idle, it does no
  work at all.
- **Clients get events.** The CLI, the VS Code item and the console read one HTTP API.
  `/__cdeck/api/events` is a server-sent event stream: an open client holds one idle connection,
  the daemon writes an 11-byte keepalive every 15 seconds, and a change costs one small JSON message
  per client (`{"kind":"ranking", ...}` when the order changes, `{"kind":"files"}` when a state file
  was written outside the API).
- **Quota readings are throttled.** `usage.json` is rewritten only when a window moves by a point or
  30 seconds have passed, and off the request path.
- **Shared settings cost microseconds.** A profile's check that it is in step is a few `stat` calls
  (about 75 µs at launch), and a settings change made in one profile reaches the others within about
  150 ms of the last write.
- **A small binary.** Fat link-time optimisation, one codegen unit, stripped symbols and size
  optimisation for cold dependencies, with the request path (hyper, h2, http, bytes, tokio, rustls,
  serde_json) kept at full optimisation.

The budget each number is held to, and the gates every change passes, are in
[docs/performance.md](docs/performance.md).

## Development

| Path                             | What it is                                                                                               |
| -------------------------------- | -------------------------------------------------------------------------------------------------------- |
| `rust/`                          | the product: one crate (`src/lib.rs` every module, `src/main.rs` the binary), its goldens, bench         |
| `rust/assets/app/`               | the web console, embedded in the binary                                                                  |
| `extension/`                     | the VS Code extension; the build packs it into the binary                                                |
| `test/`                          | the console's and the extension's tests (`sh scripts/vscode-js.sh test`)                                 |
| `docs/`                          | how accounts are chosen, performance and the gates                                                       |
| `scripts/`                       | release builds and the lints of the commit hook                                                          |
| `index.html`, `install`, `site/` | the project page and the installer it serves                                                             |

Nothing here needs Node. The extension and the console are JavaScript, since VS Code and the browser run nothing else;
`scripts/vscode-js.sh` checks and tests them with the runtime and the TypeScript that VS Code itself carries.

```sh
cargo build --manifest-path rust/Cargo.toml     # rust/target/debug/cdeck
cargo test --manifest-path rust/Cargo.toml room_that_lapses_soon_is_spent_before_fresh_room   # one test, by name, in the one test binary
python3 rust/bench/gate10.py                    # the performance gate, against a fake Anthropic API
```

`git config core.hooksPath .githooks` installs the pre-commit hook. It judges the staged paths only,
in about 30 seconds, and runs no tests: rustfmt on the staged Rust files; clippy with warnings as
errors on the crate, which denies `unsafe` code and warns, as errors, on `unwrap`, `expect`, `panic`,
unchecked indexing, stray printing and `todo!` outside tests; `scripts/one-test-binary.sh`, which
holds that the whole application has exactly one test binary; `scripts/vscode-js.sh check` on
staged JavaScript; `scripts/no-node.sh`; ShellCheck on staged shell scripts; `scripts/quality.py`, which refuses a
function that is more complex, larger or more entangled than the limits allow, and lets the list of old breaches only
shrink. A push that touches a proof or the `unsafe` code runs `scripts/proofs.py` (Kani and Miri).
[docs/performance.md](docs/performance.md) has the tools and their versions. `CDECK_SKIP_HOOKS=1` bypasses both.

Tests run once, on a finished batch, chosen by impact: a test runs when one of its inputs changed,
and a new test is shown to fail when the change it guards is reverted. Before a release come the
compatibility goldens (files written by the previous cdeck, read and rewritten byte for byte), gate 10,
a written review of every module, a shadow run beside the old router on real logins, and the move
from the version before and back; [docs/performance.md](docs/performance.md) lists them.

## Who makes this

Built by [Gramini Labs](https://gramini.com), AI products designed to work reliably and respect
your privacy. More of what we put out is at [gramini.com/open-source](https://gramini.com/open-source),
and [gramini.com/contact](https://gramini.com/contact) reaches us.

[Privacy](https://gramini.com/privacy) ·
[Terms](https://gramini.com/terms) ·
[Cookies](https://gramini.com/cookies)

cdeck is an independent project. It is not affiliated with or endorsed by Anthropic, Z.ai or any other provider.
Claude Code is a product of Anthropic; GLM and the GLM Coding Plan are products of Z.ai.

## License

MIT, © 2026 Gramini Labs. See [LICENSE](LICENSE). What cdeck took from others is in
[THIRD_PARTY.md](THIRD_PARTY.md).
