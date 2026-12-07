# zclaude

Run [Claude Code](https://claude.com/claude-code) on more than one account, and keep one session
going across them.

<p align="center">
  <img src="site/logo.svg" alt="zclaude" width="560">
</p>

<p align="center"><a href="https://gramini-tech.github.io/zclaude/">gramini-tech.github.io/zclaude</a></p>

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

With zclaude, the request that would have failed goes to another account you already pay for:

```console
$ zclaude work
…
  work's window fills up mid-task
… and it keeps going

$ zclaude router log
19:32  200  opus  any→work       8129ms
19:41  200  opus  any→personal   7204ms  2 tries
```

Same session, same terminal, nothing restarted.

## It never touches your default login

zclaude does not write the login plain `claude` uses: not the Keychain item `Claude Code-credentials`,
not `~/.claude.json`. It never copies a credential from one store into another, either. Each profile
is its own `CLAUDE_CONFIG_DIR` with its own login, and zclaude's whole job is to start `claude` inside
one.

The reason is how Anthropic's refresh tokens work. Each is single-use: spending one returns a new one
and retires the old. A login copied into two Keychain items has two refreshers, and the one that
spends second gets `invalid_grant`, which Claude Code answers by signing out. The VS Code extension
runs into the same race with itself
([anthropics/claude-code#61923](https://github.com/anthropics/claude-code/issues/61923)). Earlier
versions of zclaude moved logins between the global slot and the profiles (the switch and auto commands) and so
built that situation on purpose.

They also assumed zclaude was the only thing writing the slot. A `claude /login` made anywhere else
replaced what was there while zclaude's records still named the old account. On one machine the slot
held one account while zclaude believed another was in it, and a background watcher kept polling
over the mismatch. With nothing global written, a login made anywhere else cannot confuse zclaude, and
nothing zclaude does can sign you out of it.

The price is that zclaude no longer moves plain `claude` for you. What replaces that:

| You want                                      | Do this                                                                |
| --------------------------------------------- | ---------------------------------------------------------------------- |
| plain `claude` in a terminal on another login | `zclaude profile shell work`, or `eval "$(zclaude profile env work)"`  |
| the editor's Claude Code on another login     | "use here" in the VS Code item, per workspace; "use default" undoes it |
| a session that carries on when a window ends  | the [router](#routing-one-session-across-accounts-and-providers)       |
| a new session on the account with most room   | `zclaude auto`                                                         |

## Coming from switch and auto

0.3.0 removed the commands that wrote the global login. If you used them:

| Before                                                                          | Now                                                                                                  |
| ------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| the switch command, with its status, restore, capture and dry-run forms         | gone, and so are the backups. Use `zclaude profile shell <name>`, or the editor's "use here"         |
| the --switch flag                                                               | the same                                                                                             |
| the auto subcommands status and pick                                            | `zclaude pick [--class <c>] [--json]`                                                                |
| auto rotation and the --auto flag                                               | `zclaude auto` launches the Anthropic profile with the most room; mid-session failover is the router |
| the auto subcommands config, edit, run, off, attach and detach, and `auto.json` | gone, with the watcher and its leases. Delete `~/.zclaude/auto.json`                                 |
| the built-in `zai` profile, and the top-level login and logout commands         | `zclaude add glm --provider zai`, then `zclaude profile login glm` and `zclaude profile logout glm`  |
| `--login` and `--no-store`                                                      | `zclaude profile login <name>`; a key is always stored under its profile                             |
| `~/.zclaude/profiles/<name>.env` profiles                                       | `zclaude add`, with project values in `./.zclaude/env`                                               |
| `ZAI_API_KEY` at launch                                                         | only for adding a Z.ai profile without a terminal                                                    |

Profiles and their logins are left as they were. One case needs a hand: if an older version copied
your default login into a profile, the two share a refresh token, and zclaude declines to refresh that
copy because doing so would sign the default login out. `zclaude profile login <name>` gives the
profile a login of its own.

## What people use it for

**Two accounts, both live.** A company seat in one terminal and your personal plan in another, at
the same time. Each gets its own login and its own Claude Code configuration directory. The account
you were already signed into carries on working in VS Code and in plain `claude`.

```sh
zclaude add work                 # creates each profile and signs it in
zclaude add personal
zclaude work                     # terminal one
zclaude personal                 # terminal two
```

**Carry on past a limit.** Turn the router on and a session picks an account for every request
instead of once at startup. When one account's window fills, the next request goes to another. Read
[the risk to your accounts](#before-you-turn-it-on-the-risk-to-your-accounts) first: Anthropic's
terms restrict exactly this, and `zclaude router on` asks you to accept that before it does anything.

```sh
zclaude router on
zclaude work
```

**Send the small work somewhere cheaper.** Subagent turns, file searches and summaries do not need
your most expensive model. Point that class of work at a [Z.ai GLM Coding Plan](https://z.ai/subscribe)
and keep the hard reasoning on Anthropic, and your Claude window lasts through a lot more work.

```sh
zclaude router route haiku glm-fast     # helpers go to GLM
zclaude router route sonnet glm any     # subagents too, then fall back
zclaude router route opus work          # the hard turns stay on Claude
```

**Know what is left before you start.** Claude Code says nothing about your remaining quota until it
stops you. This is every account's five-hour window, its week, each model metered separately, and
when each one comes back in your own time zone.

```console
$ zclaude list --usage
work      anthropic  you@company.com · Acme Inc
          5 hours       80%  resets in 2h 30m (07:50 pm)
          week          21%  resets in 6d 7h (Thu, 24 Sept, 12:30 am)
          Fable week    33%  resets in 6d 7h (Thu, 24 Sept, 12:30 am)
          credits spent
personal  anthropic  you@company.com · personal
          5 hours        3%  resets in 4h 10m (09:30 pm)
          week          12%
```

Around those: a VS Code status bar item showing the same table, a count of what is already running on
each account, a renewal job that keeps a rarely-used login from going stale, and a one-key repair
when one has expired anyway.

## What it does not do

- **It gets you no extra quota.** It uses the plans you already pay for and makes the ones you have
  easier to use together. With a single account the usage display and the VS Code item are still
  worth having; the routing is not.
- **Routing covers the sessions you start with zclaude.** Plain `claude`, your editor and anything
  else on the machine go straight to Anthropic as before. Routing everything would mean writing your
  Claude Code settings and making a local process something every editor window depends on. That is
  [designed and not built](#session-mode-and-what-is-not-built).
- **It never logs your prompts.** The router records the class, the account, the model id, the
  status, the duration and the token counts. No prompts, no responses, and no flag that changes it.
- **macOS and Linux are the tested platforms.** Windows works through the npm install; the scheduled
  token renewal is something you set up yourself there.
- **It is nobody's official product.** Independent and MIT licensed, using the environment variables
  Claude Code documents and the browser sign-in Z.ai's own desktop app uses.

## Install

Pick one. All of them end with a `zclaude` command on your PATH.

**New machine, nothing installed** (macOS or Linux, x64 or arm64; needs only `curl` and `tar`):

```sh
curl -fsSL https://gramini-tech.github.io/zclaude/install | bash
```

The installer uses the Node.js already on your machine when it is 20.17 or newer. Only when Node is
missing or older does it download an official build into `~/.zclaude/node` for zclaude alone
(checksum-verified against nodejs.org); a system Node is never replaced or upgraded. It then puts
zclaude in `~/.zclaude/app`, links `~/.local/bin/zclaude`, adds `~/.local/bin` to your shell PATH,
and runs Anthropic's Claude Code installer if `claude` is missing. When it finds VS Code it offers
the status bar item, and when there is an Anthropic profile already it offers the token renewal;
both install silently when there is no terminal to ask on. Re-running it updates zclaude in
place; `curl -fsSL https://gramini-tech.github.io/zclaude/install | bash -s -- --uninstall` removes
everything: the app, the private Node, the command, the PATH line it added, `~/.zclaude`, the
stored Z.ai keys and the Claude Code login of each profile. Add `--keep-config` to keep `~/.zclaude`. Knobs: `ZCLAUDE_INSTALL_REF` (git ref,
default `main`), `ZCLAUDE_INSTALL_DIR`, `ZCLAUDE_BIN_DIR`, `ZCLAUDE_NODE_VERSION` (default 22),
`ZCLAUDE_INSTALL_FORCE_NODE=1` (private Node even if one exists), `ZCLAUDE_INSTALL_NO_CLAUDE=1`,
`ZCLAUDE_INSTALL_NO_RC=1` (do not touch rc files), `ZCLAUDE_INSTALL_NO_VSIX=1` (skip the VS Code
item), `ZCLAUDE_INSTALL_NO_RENEW=1` (skip the token renewal), `ZCLAUDE_INSTALL_SOURCE` (a local
checkout or `.tgz` for offline installs).

**Node.js already installed:**

```sh
npx github:gramini-tech/zclaude                 # run it once, nothing kept
npx github:gramini-tech/zclaude self-install    # install globally through npm, then just type zclaude
npm install -g github:gramini-tech/zclaude      # the same, directly
npm install -g zclaude                     # once published to the npm registry
```

**From a clone:**

```sh
git clone https://github.com/gramini-tech/zclaude.git && cd zclaude && npm install
ln -s "$PWD/zclaude" ~/.local/bin/zclaude
```

The `zclaude` bash runner finds a suitable Node (PATH, `~/.zclaude/node`, nvm, volta, fnm, Homebrew)
and executes `bin/zclaude.js`.

### Updating

The version number goes up with every commit, so every push is a new version. Once a day an
interactive launch checks GitHub (2.5 s timeout, `ZCLAUDE_NO_UPDATE_CHECK=1` disables it) and prints
a one-line notice when a newer version exists.

```sh
zclaude self-update                        # re-runs whichever install path put zclaude here
zclaude self-update --force                # install anyway, when the check says you are current
npx github:gramini-tech/zclaude self-update     # the same, without a global install
zclaude self-uninstall                     # remove zclaude, its profiles, their logins, settings and logs
zclaude self-uninstall --keep-config       # keep ~/.zclaude
```

`self-update` re-runs the curl installer for installer-based setups, `npm install -g` for npm-based
ones, and tells you to `git pull` in a checkout. It reads the version back from what it installed and
reports that, rather than asking you to go and check.

The check reads `package.json` from the default branch through GitHub's contents API, which answers
with the file as it is now. `raw.githubusercontent.com`, the obvious place to read it from, serves a
copy that can be several minutes old, so it is only the fallback for when the API's rate limit is
reached. If a check still says you are current when you know better, `--force` installs anyway.

### Then what

`zclaude` on its own shows a menu of everything you have set up; naming a profile skips it. Anything
else you type is passed straight to `claude`, so `zclaude mcp list` and `zclaude -p "hi"` work as
you would expect, and a profile can never be named after one of claude's own commands.

## Several accounts at once

This is the thing zclaude exists for. Say you have a company account, a client account and a personal
one:

```sh
zclaude add company --provider anthropic --share all
zclaude add client  --provider anthropic --share config
zclaude add personal --provider anthropic --share none
```

Each command creates the profile and signs it in, in your browser, before it returns. One of these can
be the same email as another. What makes them separate accounts is the organization: a seat on a
company plan and a personal subscription are billed and metered apart, and Claude Code treats them as
different logins. Give each one a profile.

Then, in three terminals:

```sh
zclaude company        # terminal 1
zclaude client         # terminal 2
zclaude personal       # terminal 3
```

All three run at once. Your default login is untouched, so a fourth terminal running plain `claude`,
and the VS Code extension, stay on the account they were on. Each profile keeps its own transcripts,
permissions, trust decisions and MCP servers.

Claude Code keys its credential store by the config directory: the Keychain item is
`Claude Code-credentials` for the default login and `Claude Code-credentials-<8 hex>` for a profile,
where the suffix is a hash of the directory path. `zclaude profile show <name>` prints the exact item
name, which is what you would look for in Keychain Access.

### What a profile is

A profile is a name plus four things:

| Field          | What it means                                                                          |
| -------------- | -------------------------------------------------------------------------------------- |
| **provider**   | `anthropic` (a Claude subscription or Console billing) or `zai` (a GLM Coding Plan)    |
| **directory**  | its own Claude Code config directory, under `~/.zclaude/profiles/<name>/home`          |
| **sharing**    | what it borrows from your main setup: settings, history, both (the default) or nothing |
| **credential** | its own login. Anthropic logins live in Claude Code's own store, Z.ai keys in yours    |

There is one more row in every listing that is not a profile: **`claude`**, your default login, shown
first and read-only. `zclaude claude` launches it with nothing changed, and zclaude never sets a
config directory for it, because Claude Code treats the _presence_ of `CLAUDE_CONFIG_DIR` as a
different account, even when it points at `~/.claude`. Every other row is a profile you added. There
is no built-in Z.ai profile; a Z.ai plan is a profile like the rest, added with `--provider zai`.

### Adding one

```sh
zclaude add                        # asks for everything
zclaude add work --provider anthropic --share all
zclaude add glm --provider zai --share config
zclaude add spare --no-login       # make the directory now, sign in later
```

The wizard asks for the name, the provider and what to share. It asks about your MCP servers only when
you have some, and names the ones whose definitions carry secrets. When settings are shared, the
folders you already trust come along with them. Nothing is copied that you did not agree to.

Then it signs the new profile in. For an Anthropic profile that is Claude Code's own browser login
with the profile's directory in place, which is what keeps the credential out of your default
account's Keychain item. Pass `--sso`, `--console` or `--email you@example.com` and they go straight
through to `claude auth login`. If the sign-in does not finish, the half-made profile is removed, so
`zclaude add` leaves either a working profile or nothing. `--no-login` skips the sign-in and keeps the
profile; `zclaude profile login <name>` does it later. Without a terminal, `add` needs a name and
`--provider` and skips the sign-in, except for a Z.ai profile when `ZAI_API_KEY` holds a key.

### A profile is an account, not an address

One email can hold two accounts. A company seat and a personal subscription share an address and an
`accountUuid`, sit in different organisations, and are metered entirely apart. Claude Code's consent
screen offers both, one click apart.

So the first sign-in records which account the profile is for, by both uuids, and every later sign-in
is checked against it. One that lands somewhere else is **undone**: the previous credential and
identity go back, and nothing is left changed.

```console
$ zclaude profile login personal
· "personal" is for you@company.com · personal.
· Signing in to "personal". Claude Code will open your browser.
! Refused: "personal" is for you@company.com · personal, and that sign-in landed on
  you@company.com · Acme Inc.
·   One address can hold two accounts. Pick the other organisation on the consent screen,
    or run `zclaude profile login personal --rebind` to move "personal" to this account.
·   Nothing was changed; "personal" still holds the login it had.
```

A sign-in onto an account another profile already means is refused the same way, because two profiles
on one account share one quota and report identical usage under two names. Never compare accounts by
email: both uuids are what identify one.

The account can still change from outside zclaude: `/logout` inside a session, or a plain `claude`
run with that config directory. That is caught rather than prevented. `zclaude <profile>` warns and
starts anyway, because refusing there would leave you mid-task with nothing to run, and `zclaude list`,
`zclaude profile show`, `zclaude profile doctor` and the editor's hover all say which account the
profile is for and which one it is holding.

Two escape hatches, both deliberate: `zclaude profile login <name> --rebind` accepts the account a
sign-in lands on, and `zclaude profile rebind <name>` accepts the one a profile is already holding.
Profiles made before this existed have no binding and acquire one the first time they are launched,
unless that account is already another profile's, which is reported instead.

### Using one

```sh
zclaude work                               # one launch
zclaude work -p "review this diff"         # everything after the name goes to claude
zclaude auto                               # whichever Anthropic profile has the most room
zclaude --profile work                     # the explicit form, for scripts and aliases
zclaude profile shell work                 # a subshell where plain `claude` is that account
ZCLAUDE_PROFILE=work zclaude               # same thing through the environment
```

The first word is treated as a profile only when a profile by that name exists. Anything else is
claude's: `zclaude mcp list` reaches claude's MCP command, and since profile names cannot be one of
claude's commands, the two can never collide. A name that matches nothing brings up the menu, with
your arguments still passed through.

`zclaude profile shell` is the way to pin a terminal: it starts your shell with the profile in
place and tells you when you leave. `eval "$(zclaude profile env work)"` applies the same variables to
the shell you are in, with a warning, because everything you start from that shell inherits them.
Launching `code .` from a pinned shell would move the VS Code extension onto that profile. On Windows
the lines come out in PowerShell syntax unless `SHELL` names a POSIX shell.

Two terminals can run the same profile, exactly as two terminals can run one login today. They share
the profile's transcripts and interface state, so the last one to write a preference wins.

### Managing them

```sh
zclaude list                               # your default login first, then each profile
zclaude profile show work                  # directory, credential item, identity, shares
zclaude profile login work                 # sign in again (add --rebind to accept another account)
zclaude profile logout work                # sign out of that profile only
zclaude rename work acme                   # change the name; directory and login stay
zclaude remove work                        # delete the profile, its login and its directory
zclaude profile doctor                     # check every profile and this shell
```

`zclaude list` reads identity from each profile's own config file and asks the Keychain whether an
item exists, without ever reading the secret. A locked Keychain reports `unknown` rather than
pretending you are signed out. The default login is the first row and says it is never changed by
zclaude.

```
claude    anthropic you@company.com · Acme Inc    your default login, never changed by zclaude
work      anthropic you@company.com · Acme Inc    shares config + history
personal  anthropic you@company.com · personal     shares config
client    anthropic you@client.com · Client Ltd    shares nothing
glm       zai       z.ai coding plan               shares config
```

`work` and `personal` are one email address and two accounts: a team seat billed to the company, and
a subscription billed to you. They have separate usage, so they get separate profiles, and the
organization after the address is what tells them apart at a glance. A personal organization, which
Claude names after the account that owns it, is shown as `personal`.

`zclaude rename` keeps the profile's directory where it was, because Claude Code names the Keychain
item after the directory path and a moved directory would sign the profile out. Only the name in
`profiles.json` and the menu changes.

`zclaude remove` with no name offers a picker. It refuses a profile that has a session running unless
you pass `--force`, and without a terminal it needs `--yes`. For an Anthropic profile it deletes the
login's Keychain item along with the directory; for a Z.ai profile it deletes the stored key, which
still exists on your Z.ai account until you revoke it there.

## How much of each plan is left

Picking a profile is usually a question about quota, so the menu and `zclaude list --usage` answer
it. A row carries the rolling 5-hour window, the week, and each model window metered separately
(Fable has its own), and the reset clock appears on any window at 50% or more, because below that nobody is
waiting for it, and a clock on every window buries the numbers that were the point.

```sh
zclaude list --usage           # the numbers, spelled out
zclaude list --usage --force   # skip the cache
```

```
work      anthropic you@company.com · Acme Inc    shares config + history
           5 hours       80%  resets in 2h 30m (07:50 pm)
           week          21%  resets in 6d 7h (Thu, 24 Sept, 12:30 am)
           Fable week    33%  resets in 6d 7h (Thu, 24 Sept, 12:30 am)
           credits spent
```

Reset times arrive in UTC and are shown in your own time zone and clock format, because nobody plans
their afternoon in UTC. Both forms are there on purpose: "in 2h 30m" answers how long, "07:50 pm"
answers when. There is no timeago dependency: `Intl.DateTimeFormat` and the countdown do it, and
they work identically in the VS Code extension, which ships no dependencies at all.

The last line is pay-as-you-go credit, which Anthropic calls extra usage. When it is switched on the
row shows what is left (`credits $37.66 left`); when the account has spent it, `credits spent`; when
a spend limit stopped it, `credit limit reached`. An account that simply never turned it on says
nothing, since that is a choice rather than news. A Z.ai coding plan has no equivalent tier.

## Routing one session across accounts and providers

A profile picks an account when the session starts. The router picks one for every request.

It is a small HTTP proxy on `127.0.0.1` that Claude Code points at for the length of a session.
Requests arrive already labelled by class, opus or sonnet or haiku or fable, and each class goes
wherever a route table says. So the main turn can rotate across your Anthropic accounts as their
windows fill while the subagent turns are answered by a GLM model, inside one session, with nothing
changed in Claude Code and nothing to restart when an account runs out.

It routes generation and nothing else. The request and the response stay in Anthropic Messages shape;
what changes per hop is the URL, the authorization header and the `model` string. Usage lookups,
token counting and every other endpoint pass through to the real provider untouched.

```sh
zclaude router config init          # write ~/.zclaude/router.json with its explanation
zclaude router route sonnet glm     # sonnet-class work goes to the Z.ai target named "glm"
zclaude router on                   # and sessions zclaude starts are routed
zclaude router serve                # hold this terminal; launches elsewhere use it
zclaude work -p "say hi"            # in another terminal
zclaude router log                  # what went where
```

```
19:32:45  200  sonnet  any→work          3454ms  2in/3out +24124c
19:32:45  200  sonnet  any→personal      1380ms  2in/5out
19:31:02  200  haiku   glm-fast→glm       412ms  2in/9out
```

`any→work` is the route table entry and then the account that actually answered; the real output
carries the model id between them. Two sessions running at the same moment landed on different
accounts because the ranking looks at what is left on each. The last line is a helper model answered
by a different provider, in the same session as the ones above it.

Nothing routes until `zclaude router on`. Editing `~/.zclaude/router.json` by hand is expected: the
file carries its own `_readme`, and a value out of range is clamped with a warning rather than
rejected.

### Before you turn it on: the risk to your accounts

Routing an Anthropic class means your Claude subscription logins (Pro, Max, Team) answer through a
local proxy. The request still reaches Anthropic, but it is sent by zclaude's process carrying the
profile's access token, and the client is no longer Claude Code.

Anthropic's [legal and compliance page](https://code.claude.com/docs/en/legal-and-compliance) says
subscription OAuth is intended for ordinary use of Claude Code and Anthropic's own apps, and that
third parties "may not collect, store, or intermediate Claude.ai credentials or session tokens" or
"route requests through Free, Pro, Max, or Ultra plan credentials on behalf of their users".
[better-ccflare](https://github.com/tombii/better-ccflare), a proxy that load-balances subscription
accounts the same way, warns in its README that Anthropic bans accounts used outside Claude Code.

zclaude cannot tell you whether your own use is allowed, and an account that gets suspended is yours,
with whatever work and history it holds. So:

- `zclaude router on` prints this, then asks you to accept it; the answer defaults to no. Without a
  terminal it needs `--yes`, which is the record that somebody read it.
- `zclaude router status` carries a `risk` line for as long as any class routes to Anthropic.
- A table that only sends work to Z.ai uses a Z.ai key, touches no Anthropic login, and is turned
  on without the question.
- Launching a profile without the router runs the unmodified `claude` with its own login, which is
  the setup Anthropic documents for several accounts. None of this applies to it.

Two smaller things zclaude does with a subscription login outside Claude Code, router or not: it asks
`api.anthropic.com/api/oauth/usage` how much of a plan is left (only when you ask for usage, cached
for a minute), and the renewal job refreshes a login nothing else is holding, using Claude Code's
public client id. Both are read-only or bookkeeping and low in volume. They are still zclaude acting
as the client, and `ZCLAUDE_NO_USAGE=1` plus `zclaude renew uninstall` turn both off.

### Why this is different from picking a profile

Choosing a profile, or Auto, decides once, when the session starts. The router decides again for
every request, and changes nothing outside the session it serves. It writes no login anywhere: it
reads each profile's usage and sends the request with that profile's token. Two routed sessions can be
on two different accounts in the same millisecond, and a third terminal running plain `claude` does
not know either of them exists.

The two answer different questions and you can use both. Pick a profile (or `zclaude auto`) for a
session that will stay where it started; use the router for the session that has to outlast one
account's window.

### The route table

```jsonc
{
  "enabled": true,
  "targets": {
    "any": { "kind": "anthropic", "profile": "auto" },
    "work": { "kind": "anthropic", "profile": "work" },
    "glm": { "kind": "zai", "model": "latest" },
    "glm-fast": { "kind": "zai", "model": "latest:fast" },
  },
  "routes": {
    "opus": { "to": ["work", "any"] },
    "sonnet": { "to": ["any", "glm"] },
    "haiku": { "to": ["glm-fast", "any"] },
    "unknown": { "to": ["any"] },
  },
}
```

A target is somewhere a request can go. A `zai` target uses the Z.ai profile named in its `zaiProfile`,
or your first Z.ai profile when it names none. `"profile": "auto"` means whichever Anthropic account has the
most room, ranked by the same policy [Auto](#auto-the-profile-with-the-most-room) uses; a profile name pins it to that account.

A route is an ordered list of target names, and the order is both the preference and the fallback
chain. **A list of one pins that class**: when its target is spent, those requests wait and then fail
rather than quietly answering from somewhere else. That surprises people, so `router status` marks it.

No model version appears anywhere in this file. A Z.ai target names a selector (`latest`,
`latest:fast`, or an exact id if you really mean one) and it is resolved against what the provider
publishes at the moment a request is sent. `zclaude router models` shows what each one means today.
An exact id the provider has retired falls forward to the newest with a warning, because a route that
stops working the day a model is withdrawn is worse than one that moves on and says so.

### What it does when an account is spent

Two kinds of 429 arrive from Anthropic and they mean opposite things. A _quota_ 429 means the window
is used up, so the request moves to the next target in the chain. A _burst_ 429 means too many
requests in a minute while the window is still mostly free, and moving would be a mistake: rotating
to another account discards a warm prompt cache, which on an agentic turn is most of the input
tokens. The router waits out the `retry-after` and asks the same account again.

When nothing in a class's chain can take a request, it holds silently for up to 240 seconds, polling
every five, and then returns a real `429` with a `retry-after` that Claude Code's own retry handles.
Nothing is written to the response until an upstream has answered, so there is exactly one moment
where a request becomes uninterruptible, and no failover after it.

A conversation stays on the account that holds its prompt cache for five minutes, keyed on the system
prompt, the tool names and the first user turn. After a compaction those change, so the binding
releases at exactly the moment the cache it was protecting stopped existing.

### The numbers get better while you use it

Every subscription response carries Anthropic's `anthropic-ratelimit-unified-*` headers, which say
how full that account's five-hour and weekly windows are and when each resets. A routed session is
therefore producing a fresh reading of its own account on traffic you were sending anyway, and the
router folds those into the same cache the menu, `zclaude list --usage` and the VS Code
status bar all read.

The usage endpoint becomes the fallback rather than the only source. It is a merge and never a
replacement: the headers know two windows, and the endpoint also reports per-model limits and your
pay-as-you-go balance, so nothing the headers are silent about is overwritten. Writes are throttled
to a percentage point or thirty seconds per account, because an agentic session produces several
responses a second.

### Two sessions at once

Nothing about the router is per-session state. Start `zclaude router serve` in a terminal and every
launch afterwards shares it: one route table, one ledger, one page. Two sessions asking for the same
class at the same moment are ranked independently and usually land on different accounts, because the
ranking is by what is left rather than by a fixed order.

`zclaude sessions` marks a routed session, because its profile name is where it started rather than
where it is. `zclaude router log` is the record of where each request actually went.

Without a shared router each launch runs its own inside the zclaude process that started it, on a
port of its own, and closes it when `claude` exits. That works, and the only thing you lose is the
shared view: a router nobody else knows about keeps its log to itself.

### Session mode, and what is not built

The router runs for a session, not for the machine. `zclaude <profile>` starts one (or uses the one
`zclaude router serve` is already running) and points that session at it with `ANTHROPIC_BASE_URL`,
`ANTHROPIC_AUTH_TOKEN` and `ZCLAUDE_ROUTER`. When claude exits, a router zclaude started for it exits
too. Plain `claude`, other terminals and the VS Code extension are untouched.

Machine-wide interception would mean writing those keys into Claude Code's own user settings, which
makes a local process a dependency of every Claude Code on the machine. That is designed and not
built. `zclaude router status` says `session` and will keep saying it until it is.

Two things to know about pointing Claude Code at any non-first-party base URL, router or not:
MCP tool search turns off unless `ENABLE_TOOL_SEARCH=true` is set, which zclaude sets for you; and
Remote Control is disabled and does not come back for that session. The WebFetch domain check and
the fast-mode availability check talk to `api.anthropic.com` directly and never reach the router.

### The local page

`zclaude router open` edits the route table in a browser, shows what each selector resolves to right
now, and streams the request log. It binds to loopback only, with no setting to change that, and the
`Host` header is checked on every request so a page on someone else's domain resolving to 127.0.0.1
is refused.

The command mints a single-use link valid for sixty seconds; opening it trades the link for a cookie
scoped to `/__zclaude/`. The router's bearer token never reaches the browser, and the proxy path
ignores cookies entirely, so a hostile page cannot make your browser spend your quota.

**The request log is metadata only.** Class, target, model id, status, duration and token counts. No
prompts and no responses, not behind a flag, and there is no setting that turns that on.

### What the router never does

It never writes a login, the default one or a profile's. `~/.claude.json` is not touched either,
which has one cost: the account Claude Code _displays_ comes from that file, so during a routed
session the name on screen may not be the account that answered. `zclaude router log` is the truth.

It also never refreshes an OAuth token that something else might be holding. A routed session
authenticates with a local token and never reads its profile's credential, so it is not counted as a
refresher; see [One refresher per login](#one-refresher-per-login).

## When a login has expired

A refresh token that the server has rejected reads as `login expired`, and a profile with no usable
token at all reads as `sign in to see usage`. Neither is fixed by waiting, so every surface that
shows the state also shows the way out of it.

```
work      anthropic you@company.com · Acme Inc    shares config + history
           login expired
           fix it: run `zclaude profile login work`
```

In the launch menu the same thing appears on the detail line under the highlighted row, and **`s`
signs that profile in** without leaving the picker: the sign-in runs, then the launch carries on
into the profile you chose, because signing in is why you chose it. The key is only offered on a row
that needs it. **`a` adds a profile** from the same menu.

The default login's row is read-only. When it has expired, Claude Code asks for a sign-in itself the
moment you launch it, so there is nothing for zclaude to run and no key is offered.

In the editor, the hover's action column becomes a **sign in** link on any row in this state. It opens
a terminal with the command already typed, because the flow needs a browser and a code coming back,
which an extension has nowhere to host.

Usage costs a network call per profile, so it never happens on the launch path, never without a
terminal, and is off entirely with `--no-usage` or `ZCLAUDE_NO_USAGE=1`. Answers are cached for a
minute and a `Retry-After` is obeyed across every surface, so the CLI and the extension cannot
saturate the endpoint between them. Numbers served from that cache are marked `(cached)`.

## In VS Code

`zc` in the status bar. **Hovering it opens the panel**: every account as a row (your default login
and each profile), a coloured bar and a percentage for each window, when each one comes back, and how
many sessions are already on it. Clicking opens a plain list of accounts for picking, which is the one
thing a QuickPick is good at.

The popup is a hover because that is the only anchored surface an extension has. VS Code renders
Copilot's version of this with an internal `DomWidget` that extensions cannot reach, and there is no
API to open a hover on command, so the rich view lives in the hover and the click stays simple.

```sh
zclaude vscode install      # into every editor found on this machine
zclaude vscode status       # which have it, at which version
zclaude vscode uninstall    # take it out again
```

The installer offers this when it finds an editor, and installs it without asking when there is no
terminal to ask on (a `curl | bash`). Set `ZCLAUDE_INSTALL_NO_VSIX=1` to skip it. "VS Code" means
anything that speaks the `code` CLI: VS Code, Insiders, Cursor, Windsurf and VSCodium are each
found and installed separately, on PATH and in the usual application directories. A new window, or
Developer: Reload Window, picks it up.

### Use here, use default

**Use here** pins one workspace's Claude Code to a profile. It writes `CLAUDE_CONFIG_DIR`, as an
absolute path to the profile's directory, into the `claudeCode.environmentVariables` setting of that
workspace, which is Claude Code's own way of passing the variable to its process (it needs Claude
Code 2.1.284 or newer, and an absolute path because the setting does no `~` expansion). **Use
default** removes the entry again. Other windows, the terminal and the global login are not touched,
so two windows can sit on two accounts at once.

The click list has Auto (the profile `zclaude pick` would launch, which this pins), your default
login and each profile. It also adds a profile (in a terminal, since signing in needs a browser),
removes one behind a confirmation (a workspace pinned to it goes back to the default login) and
re-fetches usage. That last one matters more than it sounds: percentages go stale while a list sits
open, and it is the retry when the usage API was rate limited or unreachable.

The extension holds no credential logic. It finds `zclaude`, shells out to it asking for `--json`,
and renders the answer, so every Keychain read happens in one place with one set of tests. If VS Code
was started from the dock on macOS its PATH is not your shell's, so the extension also looks in
`~/.local/bin`, `~/bin`, `~/.zclaude/app`, the npm global bin and Homebrew; the `zclaude.path`
setting covers anywhere else. An older zclaude answers `--json` calls with nothing, so the item marks
itself with a warning and offers to run `zclaude self-update` rather than showing an empty list. This
version of the extension (0.7.0) needs zclaude 0.3.0.

The packaged `extension/zclaude.vsix` is committed to this repository and ships inside the npm
package, which is the whole distribution story for now. It is not on the Marketplace yet.

## What is already running

Two terminals on one account share its five-hour window. zclaude shows what is running so you can
see that before adding a third, rather than after the limit arrives.

```sh
zclaude sessions          # what is running, on which account, and whether it is busy
zclaude sessions --json   # the same, for scripts
```

```
work     active                  pid 41233  just now  /Users/you/work/api
work     idle                    pid 39980  42m ago   /Users/you/work/docs
client   not tracked (outside zclaude)  pid 65767

"work" is running 2 sessions, which share one account's limits.
```

The menu marks a busy profile before you pick it (`● 2 running`, `○ idle`), and launching one that is
already in use says so and carries on. It is information, never a gate: two sessions on one account
is a reasonable thing to do, as long as it is a decision.

**How it decides.** Each launch writes a small file under `~/.zclaude/sessions/`, one per session, so
two terminals starting at once cannot race for a shared list and a crash leaves one orphan rather
than a corrupt file. A session counts as running only when its process id still exists _and_ that
process still started when the record says it did; without that second check a recycled pid would
have an account looking busy for ever. Records whose process is gone are cleared away by whatever
reads the list next.

Busy and merely open are different questions. Claude Code appends to its transcript as a conversation
goes, so the newest transcript under that session's own project directory is when the account last
did any work; quiet for five minutes reads as `idle`. A terminal you left open at lunch is not
spending anything, and the list says so.

**Sessions zclaude did not start** (a plain `claude`, the editor's extension) are found by scanning
the running claude processes and reading each one's `CLAUDE_CONFIG_DIR`: `ps -wwE` on macOS,
`/proc/<pid>/environ` on Linux. A directory that belongs to a profile means that profile; no
directory means your default login. Nothing outside those processes says when they last did anything,
so they are listed as open rather than active. A process whose environment cannot be read, or whose directory
is no profile's, is listed without an account.

Two limits. This is one machine: a session on your laptop is invisible to your desktop and both
spend the same account. And the scan is an aid, so a session that cannot be seen still runs, it just
does not appear. `ZCLAUDE_NO_SESSIONS=1` turns the whole thing off.

## Keeping tokens alive

A profile you launch often looks after itself: Claude Code refreshes its token as it works. A profile
you have not opened for weeks does not. Its access token lapses in hours, and the refresh token
behind it carries an expiry about a month out, so a personal account you use twice a term can quietly
go dead between uses.

```sh
zclaude renew install      # schedule it
zclaude renew status       # is it scheduled, and what did it do last time
zclaude renew run          # do it now; this is what the scheduler calls
zclaude renew uninstall    # remove the schedule
```

The job runs every six hours and refreshes **only** what is inside two hours of expiring, so a
profile you use is left alone entirely. Where it lives depends on the system: a LaunchAgent at
`~/Library/LaunchAgents/com.zclaude.renew.plist` on macOS, a systemd user timer under
`~/.config/systemd/user/` on Linux, and a marked `crontab` line where systemd is not in charge. On
Windows it prints the `schtasks` command rather than running it. `ZCLAUDE_BIN` names the command a
scheduler runs, when it should not be the copy on your PATH.

Because it runs unattended it is timid by design. It works one profile at a time; the first
refresh token the server rejects ends the run and that profile is quarantined rather than retried on
a timer, until you sign it in again; and a Keychain that will not answer stops the run with a message
instead of being asked again every six hours. `zclaude renew status` shows the last run, anything
quarantined, and whether your account rotates refresh tokens, which decides whether renewing extends
the lineage or merely keeps the access token fresh.

### One refresher per login

Anthropic rotates the refresh token every time one is spent and retires the old one immediately, so a
login has room for exactly one refresher. If the same login sat in two Keychain items and zclaude spent
one copy, the other would be left holding a token the server rejects, and Claude Code answers that by
signing out. That is how a session that had worked all morning ends up asking for a login.

So zclaude never copies a credential, which means each login lives in one config directory, and it
mints a token only for a login nothing else can be holding:

- **The default login is Claude Code's.** The CLI, the VS Code extension and the desktop app all read
  it, and the extension keeps what it read in memory and refreshes on its own clock without taking
  any lock ([claude-code#61923](https://github.com/anthropics/claude-code/issues/61923)). No lock on
  this side would have helped. That account is read-only to zclaude, however close to expiry it is.
- **A profile with a session running belongs to that session**, whether zclaude started it or not
  (`zclaude sessions` finds both), for the same reason.
- **When it cannot tell what is running, it declines.** Not knowing has to read as "something is".

`zclaude renew` reports these as `left alone`, with the reason. Nothing is lost by waiting: the
client that owns the login refreshes it, and the next read picks the new token up out of the
Keychain.

When zclaude does refresh, the result is written into every copy that held the old token in one
pass: the Keychain item and, where one already exists, the plaintext `.credentials.json` fallback.
Claude Code reads both and prefers whichever is unexpired, so updating the Keychain alone would let a
stale file win. zclaude never creates that file, since doing so would put on disk a secret the
Keychain was keeping off it. A copy that could not be written is named rather than logged and
forgotten.

A profile that shares a lineage with the default login (one an older version copied into it) is
treated as the default login's and left alone.

Removing the last Anthropic profile removes the schedule with it, and every uninstall path
(`zclaude self-uninstall`, `install.sh --uninstall`) takes the plist, timer or crontab line away.
`--keep-config` keeps the profiles, so it keeps the schedule.

## Auto: the profile with the most room

Long work ends the same way every time: one account hits a wall while the others still have room.
`zclaude auto` starts a session on the Anthropic profile that has the most. It is a choice made once,
at launch, and it never moves a login or touches a running session; for failover in the middle of a
session use the [router](#routing-one-session-across-accounts-and-providers), which asks the same
question on every request.

```sh
zclaude auto                       # launch on the profile with the most room
zclaude auto -p "review this"      # the rest goes to claude
zclaude pick                       # which profile it would launch, and why
zclaude pick --class fable         # ask about a different model class
zclaude pick --json                # the same, for scripts
```

Auto is the first row in the launch menu and a row in the editor's hover, beside the accounts. It
resolves at launch and says which profile it picked and why. It never refuses: when nothing has room
it still names the account that comes back first, and when no account can be read at all it launches
your default login rather than standing between you and Claude Code. Only Anthropic profiles take
part; a Z.ai profile is never a candidate.

```
$ zclaude pick
personal: the most room left (3% of its tightest window used).
```

Four rules make up the ranking, in `src/accounts/rank.js`:

**Room is measured in work, not percent.** 3% used on a Max 20x seat is 18.40 units of work left;
55% used on a 5x seat is 2.00. Percentages cannot be compared across plans, so each is multiplied by
the plan's size, which zclaude reads from the credential. An unrecognised plan weighs 1, the smallest
there is: over-estimating a seat sends long work to a small account, while under-estimating only
costs some spread.

**The tightest window decides.** Hitting either the five-hour limit or the weekly one blocks every
prompt, whatever the model, so the constraint is always the worst window that applies.

**The model class binds too.** `zclaude pick --class fable` can name a different profile from the
default `opus`, because the Fable window has a ceiling of its own. Work never drops to a weaker model
to keep going.

**A profile at 95% is left alone**, and a login that failed is never an empty account. The usage cache
keeps serving its last good numbers when a lookup fails, which is right for a display and wrong for a
chooser: a row reading 0% is how an exhausted account gets picked first. `dead` and `unauthorized`
are states, not zeroes.

The routing is the same code the router uses for `"profile": "auto"`, so the two cannot disagree about
which account has room.

zclaude's own process reads `api.anthropic.com/api/oauth/usage` with each profile's token to build
this, which is the same read-only usage call `zclaude list --usage` makes, and nothing else. Holding
several Claude accounts is not what gets accounts actioned. Putting subscription tokens into
third-party harnesses, sharing or reselling accounts, and deliberate limit evasion are. zclaude
launches the official `claude` binary with the official credential in the location Claude Code reads.
Choosing the account with room is a judgement you are making; the tool does it only when you ask.

## Z.ai GLM Coding Plan

One of the two providers a profile can have, and the reason for the `z`. From the outside it behaves
like any other profile: it appears in the menu, it carries its own usage, and naming it runs
a terminal on it. Underneath it differs in one way: a GLM plan is an endpoint plus a key, reaching
Claude Code through the environment rather than through its credential store.

There is no built-in Z.ai entry. A GLM plan is a profile you add, with any name you like, and you can
add as many as you have plans:

```sh
zclaude add glm --provider zai           # signs in through Z.ai's browser flow, then stores the key
zclaude add glm --provider zai --api-key # paste a key from the Z.ai console instead
zclaude add glm --provider zai --no-browser  # print the URL instead of opening a browser
zclaude add glm --provider zai --paste   # always paste the redirect URL back
zclaude glm                              # launch it
zclaude profile login glm                # sign it in again
zclaude profile logout glm               # forget the stored key
zclaude models                           # every model each provider currently has
zclaude --reconfigure glm                # re-run the model wizard
```

The sign-in goes through Z.ai's own browser flow, mints a coding-plan key on your account, stores it
in the macOS Keychain (or a 0600 file in the profile's directory elsewhere) and starts Claude Code on
GLM models. Signing in goes like this:

1. `zclaude add` (or `zclaude profile login <name>` later) opens `chat.z.ai` in your browser.
   Approve the request.
2. On macOS the redirect is captured automatically (the browser asks once whether to open "zclaude
   OAuth Callback"). On Linux and Windows, paste the `zcode://...` URL the browser lands on.
3. zclaude exchanges the code, mints a key named `zclaude` on your account, checks it against the
   models endpoint and stores it.
4. On the first launch the model wizard asks for a primary model, a subagent model and a fast helper
   model, listing what your plan can actually use, and offers to save the answer per project or as
   your user default.
5. `claude` starts on GLM. Quit it and you are back to a clean shell.

`ZAI_API_KEY` is read for one job: adding a Z.ai profile where there is no terminal to paste into
(`ZAI_API_KEY=... zclaude add glm --provider zai`). The key is checked and stored under that profile.
It is never read at launch, because an environment variable cannot say which profile it belongs to,
and a profile always uses its own stored key. A router target of kind `zai` uses the profile named in
its `zaiProfile`, or your first Z.ai profile when it names none.

### What gets set in the child process

| Variable                                                       | Value                               |
| -------------------------------------------------------------- | ----------------------------------- |
| `ANTHROPIC_AUTH_TOKEN`                                         | the stored key                      |
| `ANTHROPIC_BASE_URL`                                           | `https://api.z.ai/api/anthropic`    |
| `ANTHROPIC_MODEL`, `ANTHROPIC_DEFAULT_OPUS_MODEL`              | primary model                       |
| `ANTHROPIC_DEFAULT_SONNET_MODEL`, `CLAUDE_CODE_SUBAGENT_MODEL` | subagent model                      |
| `ANTHROPIC_DEFAULT_HAIKU_MODEL`                                | fast model                          |
| `CLAUDE_CODE_AUTO_COMPACT_WINDOW`                              | context window of the primary model |
| `API_TIMEOUT_MS`                                               | `3000000`                           |
| `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`                     | `1`                                 |

The profile's `CLAUDE_CONFIG_DIR` is set last so nothing in your config files can redirect
it. `ANTHROPIC_API_KEY` is removed from the Z.ai child environment to avoid Claude Code's
auth-conflict prompt. `CLAUDE_SECURESTORAGE_CONFIG_DIR`, `ANTHROPIC_CONFIG_DIR` and
`ANTHROPIC_PROFILE` are removed from every child environment, because each of them would quietly
repoint a profile's credentials. Models with a 1M context (`glm-5.4`, `glm-5.3`, `glm-5.3-flash`,
`glm-5.2`) get the `[1m]` suffix Claude Code expects.

`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` and `CLAUDE_CODE_OAUTH_TOKEN` inherited from your shell
override an account login. zclaude reports them and carries on, because you may have set them
on purpose. It never sets `CLAUDE_CODE_OAUTH_TOKEN` itself: Claude Code deletes the default
Keychain item when that variable is present
([claude-code#37512](https://github.com/anthropics/claude-code/issues/37512)).

### How the sign-in works

Z.ai does not document a CLI login. Its ZCode desktop app uses a standard OAuth authorization-code
flow against `chat.z.ai` with a public client id, and the same flow is used by zcode-cli, oh-my-pi and
CLIProxyAPI. zclaude does the same:

1. `GET https://chat.z.ai/api/oauth/authorize` with `redirect_uri=zcode://zai-auth/callback` and a
   random state.
2. Z.ai only allows that custom scheme as redirect target. On macOS, zclaude compiles a tiny
   background AppleScript app, registers it as the temporary `zcode://` handler, and restores the
   previous handler when done (a recovery journal cleans up if the process dies). Elsewhere you paste
   the URL.
3. `POST https://zcode.z.ai/api/v1/oauth/token` exchanges the code for a short-lived token.
4. Z.ai's business API turns that into a durable coding-plan key: login, default org and project,
   find-or-create a key named `zclaude`, copy its secret.
5. The key is checked against `GET https://api.z.ai/api/coding/paas/v4/models`, which also yields the
   model list for the wizard.

## Which models exist

`zclaude models` asks each provider what it has, rather than printing a list compiled when the tool
was written.

```console
$ zclaude models
anthropic  (live: 12 models)
  claude-opus-5-5             1M context   Claude Opus 5.5  2026-09-21
  claude-sonnet-5             1M context   Claude Sonnet 5  2026-06-29
  ...
zai  (live: 12 models)
  glm-5.4                     1M context
  glm-5.3                     1M context
  glm-5.3-flash               1M context
  ...
```

Anthropic publishes `GET /v1/models`, which accepts the OAuth token a subscription login already
carries and reports each model's release date and context window. Z.ai publishes ids only, so their
context windows come from the table in `src/config.js`, and the ordering comes from the version
numbers in the id because nobody publishes a date. Newest is first in both.

The answer is cached for six hours under `~/.zclaude/models.json`; `--force` asks again. A provider
that cannot be reached says so and falls back, and the header on each block tells you which you are
looking at:

| Header               | Meaning                                                                                                |
| -------------------- | ------------------------------------------------------------------------------------------------------ |
| `(live: N models)`   | asked just now                                                                                         |
| `(cached)`           | a live answer from within the last six hours, or an older one kept because the provider is unreachable |
| `(fallback: reason)` | the built-in table, for the reason given                                                               |

The same catalogue is what a route table's `latest` and `latest:fast` resolve against, so
[a route](#routing-one-session-across-accounts-and-providers) written today keeps meaning the current
model without anybody editing it.

Listing models never signs anything in and never refreshes a token. An account whose token has
lapsed is skipped rather than renewed, because seeing a model list is not worth spending a rotation;
[Keeping tokens alive](#keeping-tokens-alive) explains why that matters.

## Passing arguments to Claude Code

zclaude is a launcher, so most of what you type is not for it. The rule is positional:

```
zclaude [its own options] [profile] [everything else goes to claude]
```

Naming a profile ends zclaude's own options. After that word, every argument is claude's, including
the ones zclaude also defines:

```sh
zclaude work --resume 1b4f0e9a-…          # claude gets --resume <id>
zclaude work -c                            # claude gets --continue
zclaude work --verbose -p "explain this"   # --verbose is claude's here
zclaude --verbose work -p "explain this"   # --verbose is zclaude's here
```

Without a profile name, `--` does the same job, and you need it for anything zclaude would otherwise
claim:

```sh
zclaude -- --resume 1b4f0e9a-…             # menu first, then claude with --resume
zclaude -- --help                          # claude's help; zclaude --help is zclaude's
zclaude -- --version                       # claude's version; zclaude -V is zclaude's
zclaude work -- --verbose                  # the separator after a name is allowed and dropped
```

Bare words that are not profiles are claude's too, so its subcommands work unchanged:
`zclaude mcp list`, `zclaude auth status`, `zclaude doctor`. Profile names cannot be one of claude's
command names, so there is nothing to disambiguate.

### The handful of flags zclaude takes first

These matter only when they come **before** a profile name or without one:

| Flag                                 | zclaude's meaning                                | How to reach claude's           |
| ------------------------------------ | ------------------------------------------------ | ------------------------------- |
| `--model <id>`                       | the primary model for a Z.ai profile             | after the profile name, or `--` |
| `--class <c>`                        | which model class `zclaude pick` ranks for       | n/a                             |
| `--verbose`                          | show what zclaude is doing                       | after the profile name, or `--` |
| `--json`                             | machine-readable output for `status` and friends | after the profile name, or `--` |
| `-h`, `--help`                       | zclaude's help                                   | `zclaude -- --help`             |
| `-V`, `--version`                    | zclaude's and claude's versions                  | `zclaude -- --version`          |
| `--profile`, `--share`, `--provider` | zclaude's own, no claude equivalent              | n/a                             |

`--settings` is claude's alone. A profile that shares config already passes one, pointing at the
filtered copy; claude reads the last `--settings` on the command line, so a file of your own comes
after and wins.

### Resuming a session

Session ids come from claude (`claude --resume` with no value lists them, and `--bg` prints the id of
a background session). They are per config directory, so they follow the profile:

```sh
zclaude work --resume 1b4f0e9a-…           # resume in the work profile
zclaude work -c                            # most recent session in this directory
zclaude work --resume 1b4f0e9a-… --fork-session
```

With **shared history**, `projects/` is shared, so a session started under any profile that shares it
can be resumed from another, and `--continue` picks the most recent session in the directory whoever
wrote it. With `--share config` or `--share none`, a profile sees only its own sessions and an id
from elsewhere will not be found. `zclaude list` shows which profiles share history.

## Sharing, and what profiles do not isolate

A new profile shares your settings and history by default, so it is usable straight away. Pick
something else with `--share config`, `--share history` or `--share none`, or in the wizard.

**Shared settings** symlink the directories Claude Code reads rather than owns (`agents`, `commands`,
`skills`, `rules`, `output-styles`, `workflows`, `themes`) plus `CLAUDE.md`, and pass a filtered copy
of your `settings.json` with `--settings`, which is a read-only tier. The copy is not a symlink
because Claude Code rewrites `settings.json` with a temp file and a rename, which would silently
replace a link. The filter drops authentication keys always, and for a Z.ai profile it also drops the
model keys and `model`, because a settings `env` block outranks the process environment and would
otherwise override the GLM models you selected.

**Shared history** symlinks `projects/` and `history.jsonl`, so `/resume` and prompt history span
profiles. That cuts both ways: `claude --continue` picks the most recent session in the directory
whoever wrote it, and project memory is loaded automatically, so a work transcript can be continued
from a personal profile. Use `--share config` if that is not what you want.

**Never shared:** credentials, `.claude.json`, installed plugins, caches, sessions and telemetry.

A new profile is seeded from a short allowlist of your `.claude.json`: onboarding state, theme,
install method and update preferences. Identity, entitlement caches, the projects map with its tool
permissions, and usage statistics are never copied. MCP servers and trusted folders are copied only
if you say yes.

Not isolated, and worth knowing:

- **Managed settings** from an MDM policy (`/Library/Application Support/ClaudeCode/`,
  `/etc/claude-code/`) are machine-wide. They apply to every profile, including a personal one, and
  no profile can opt out. `zclaude profile doctor` reports them.
- **`~/.claude/.device-keys.json`** is written by Claude Code in your home directory whatever the
  config directory says. zclaude writes no files under `~/.claude`, and a contract test plus an
  end-to-end hash check enforce that, but this one file is Claude Code's own and it will appear.
- **Your Z.ai API key** is an account-level object. Two profiles pointed at the same Z.ai account
  share that account's quota.
- **Anything you chose to share**, obviously. `zclaude list` always shows the choice.

## Command reference

```
zclaude                                    menu of every profile, then launch
zclaude <profile> [claude args...]         launch that profile, pass the rest to claude
zclaude <profile> --resume <session-id>    resume one of that profile's sessions
zclaude auto [claude args...]              launch the Anthropic profile with the most room
zclaude claude [claude args...]            launch your default login, unchanged
zclaude -p "explain this repo"             menu, then launch claude with those arguments
zclaude --profile <name>                   the same as naming the profile first
zclaude -- [claude args...]                everything after -- is claude's
zclaude -- --help                          claude's own help
zclaude add [name]                         create a profile and sign it in (wizard)
zclaude list [--usage] [--json]            default login first, then every profile
zclaude remove [name]                      delete a profile, its login and its directory
zclaude rename <old> <new>                 change a profile's name; its login stays
zclaude pick [--class <c>] [--json]        which profile Auto would launch, and why
zclaude profile show <name>                everything about one profile
zclaude profile login <name>               sign that profile in (again)
zclaude profile logout <name>              sign that profile out
zclaude profile rebind <name>              tie a profile to the account it holds now
zclaude profile shell <name>               a subshell where plain claude is that profile
zclaude profile env <name>                 print the exports, with a warning
zclaude profile doctor                     check every profile and this shell
zclaude router status [--json]             where each class of model goes, and whether one is serving
zclaude router on [--session-only]         route sessions started by zclaude
zclaude router off                         stop routing new launches
zclaude router route <class> [target...]   send a class somewhere; one target pins it there
zclaude router models [--json] [--force]   what each provider publishes now, and what selectors mean
zclaude router serve [--port n]            be the router in this terminal
zclaude router stop                        stop the one that is serving
zclaude router log [-n 50] [--json]        what it has served lately, metadata only
zclaude router open [--print]              open the local page
zclaude router config [show|path|init]     the route table: ~/.zclaude/router.json
zclaude renew status [--json]              is the renewal job scheduled, and what did it do
zclaude renew install                      schedule the renewal
zclaude renew uninstall                    remove the schedule
zclaude renew run                          renew now; this is what the scheduler calls
zclaude vscode install                     put the status bar item into the editors found here
zclaude vscode uninstall                   take it out again
zclaude vscode status [--json]             which editors have it, and at which version
zclaude sessions [--json]                  what is running now, and on which profile
zclaude status [--json]                    versions, config files and every profile
zclaude models [--json] [--force]          every model each provider currently has
zclaude log                                the latest run log
zclaude self-install | self-update | self-uninstall
```

`zclaude profile add`, `profile list`, `profile remove` and `profile rename` are the
same commands as the short forms above.

All zclaude options go before any argument meant for `claude`.

| Option                                  | Effect                                                                                                |
| --------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| `--profile <name>`                      | the same as naming the profile first; useful in scripts and aliases                                   |
| `--provider <anthropic\|zai>`           | `add`: what the profile signs in to                                                                   |
| `--share <all\|config\|history\|none>`  | `add`: what it borrows from your main setup                                                           |
| `--no-login`                            | `add`: create the profile without signing in                                                          |
| `--sso`, `--console`, `--email <addr>`  | passed to `claude auth login` for an Anthropic profile                                                |
| `--api-key`                             | Z.ai sign-in: paste a key instead of the browser flow                                                 |
| `--no-browser`, `--paste`               | Z.ai sign-in: print the URL instead of opening a browser; always paste the redirect back              |
| `--rebind`                              | `profile login`: accept an account other than the one the profile is for                              |
| `--yes`                                 | `remove`: do not ask                                                                                  |
| `--force`                               | `remove`: also remove a profile in use; `self-update`: install anyway; `list --usage`: skip the cache |
| `--fix`                                 | `profile doctor`: relink what it can                                                                  |
| `--class <c>`                           | `pick`: the model class to rank for (default `opus`)                                                  |
| `--usage`                               | `list`: fetch each plan's usage, reset times and credit                                               |
| `--no-usage`                            | menu: skip the usage lookup and its network calls                                                     |
| `--reconfigure`, `--customize`          | Z.ai launch: run the model wizard even when config exists                                             |
| `--model <id>`                          | primary model for a Z.ai profile; forwarded to `claude` otherwise                                     |
| `--subagent-model <id>`                 | Z.ai subagent model (`CLAUDE_CODE_SUBAGENT_MODEL`)                                                    |
| `--fast-model <id>`                     | Z.ai haiku-class helper model                                                                         |
| `--json`                                | `status`, `list`, `profile show`, `pick`, `sessions`, `vscode`, `log`: machine-readable output        |
| `--no-banner`                           | skip the splash                                                                                       |
| `--verbose`                             | show each step (use `zclaude -- --verbose` to pass it to `claude`)                                    |
| `--quiet`                               | terminal shows only warnings and errors                                                               |
| `--log-level`, `--log-file`, `--no-log` | run-log controls, see "Run logs" below                                                                |
| `--keep-config`                         | `self-uninstall`: keep `~/.zclaude`                                                                   |
| `--path`                                | `zclaude log`: print only the log file path                                                           |
| `--port <n>`                            | `router serve`: listen on this port instead of the one in `router.json`                               |
| `--print`                               | `router open`: print the link instead of opening a browser                                            |
| `--session-only`                        | `router on`: route only what zclaude launches, which is the only mode there is                        |
| `--machine-wide`                        | `router on`: refused, because that mode is designed and not built                                     |
| `--help`, `--version`                   | zclaude help and versions (`zclaude -- --help` for claude's own)                                      |

## Configuration

Two dotenv files, no secrets in either:

```
./.zclaude/env          project choices, safe to commit
~/.zclaude/settings     user defaults
```

```sh
ZCLAUDE_MODEL=glm-5.4
ZCLAUDE_SUBAGENT_MODEL=glm-5.3-flash
ZCLAUDE_FAST_MODEL=glm-5.3-flash
ZCLAUDE_PROFILE=glm          # optional: skip the menu for this project
```

Precedence per value: command-line flag, then process environment, then project file, then user file,
then the built-in default. Any other `KEY=value` lines in these files are passed through to `claude`.
`ZCLAUDE_ZAI` is the one name that is not: it belonged to the old environment-only profiles and is
ignored.

A `ZCLAUDE_PROFILE` naming a profile you do not have falls back to the menu with a warning, since the
project file is committed and your teammates have their own profiles.

The model wizard runs on a Z.ai profile's launch when there is no user settings file (and the project
file does not already pin all three models), or whenever you pass `--reconfigure`.

Profiles themselves live in `~/.zclaude/profiles.json`, with each profile's directory recorded at
creation so that changing `ZCLAUDE_HOME` later cannot move it and orphan its credentials. The route
table is `~/.zclaude/router.json`. Hand-written `~/.zclaude/profiles/<name>.env` profiles no longer
exist; `zclaude add` replaces them, and a stray `.env` file there is ignored.

### Environment variables

| Variable                                                                                                                                             | Effect                                                                                                             |
| ---------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| `ZAI_API_KEY`                                                                                                                                        | a key for `zclaude add <name> --provider zai` where there is no terminal; checked and stored, never read at launch |
| `ZCLAUDE_PROFILE`                                                                                                                                    | default profile, skips the menu                                                                                    |
| `CLAUDE_CONFIG_DIR`                                                                                                                                  | never set by zclaude for the default login; an inherited value is reported, because it hides your default login    |
| `ZCLAUDE_HOME`                                                                                                                                       | config directory (default `~/.zclaude`)                                                                            |
| `ZCLAUDE_CLAUDE_BIN`                                                                                                                                 | path to `claude`                                                                                                   |
| `ZCLAUDE_BIN`                                                                                                                                        | the command a renewal scheduler runs, when it should not be this installation                                      |
| `ZCLAUDE_NO_KEYCHAIN=1`                                                                                                                              | use the file store even on macOS                                                                                   |
| `ZCLAUDE_NO_NATIVE_CALLBACK=1`                                                                                                                       | always paste the redirect URL                                                                                      |
| `ZCLAUDE_NO_BANNER=1`                                                                                                                                | skip the splash                                                                                                    |
| `ZCLAUDE_NO_USAGE=1`                                                                                                                                 | never look up plan usage for the menu                                                                              |
| `ZCLAUDE_NO_SESSIONS=1`                                                                                                                              | do not track running sessions, and do not report them                                                              |
| `ZCLAUDE_ALLOW_SETTINGS_OVERRIDE=1`                                                                                                                  | launch even when a settings `env` block overrides this session                                                     |
| `ZCLAUDE_NO_UPDATE_CHECK=1`                                                                                                                          | skip the daily check for a newer version                                                                           |
| `ZCLAUDE_ROUTER`                                                                                                                                     | set on a routed session's child process, to the router's port; you never set this yourself                         |
| `ZCLAUDE_INSTALL_NO_VSIX=1`                                                                                                                          | installer: do not offer or install the VS Code status bar item                                                     |
| `ZCLAUDE_INSTALL_NO_RENEW=1`                                                                                                                         | installer: do not offer or install the background token renewal                                                    |
| `ZCLAUDE_INSTALL_KIND`                                                                                                                               | force how `self-update` and `self-uninstall` work: `installer`, `npm` or `checkout`                                |
| `ZCLAUDE_LOGIN_TIMEOUT`                                                                                                                              | seconds to wait for the browser (default 300)                                                                      |
| `ZCLAUDE_KEY_NAME`                                                                                                                                   | name of the key minted on your Z.ai account (default `zclaude`)                                                    |
| `ZCLAUDE_BASE_URL`                                                                                                                                   | API base (default `https://api.z.ai`)                                                                              |
| `ZAI_OAUTH_CLIENT_ID`, `ZAI_OAUTH_AUTHORIZE_URL`, `ZAI_OAUTH_TOKEN_URL`, `ZAI_OAUTH_REDIRECT_URI`, `ZAI_BIZ_LOGIN_URL`, `ZCLAUDE_ANTHROPIC_BASE_URL` | endpoint overrides if Z.ai changes its allowlist or paths                                                          |

## Settings that would override a session

Claude Code applies the `env` block of its settings files **over** the process environment (measured
with claude 2.1.273), and it reads four tiers: your user settings, `./.claude/settings.json`,
`./.claude/settings.local.json`, and machine-wide managed policy. If any of them sets a variable
zclaude is about to set to a different value, the session would silently run with the file's value.
zclaude stops and asks whether to quit and edit the file or launch anyway. It never edits the file.
Non-interactive runs exit with code 2; `ZCLAUDE_ALLOW_SETTINGS_OVERRIDE=1` launches anyway. Identical
values and the `opus`, `sonnet` and `haiku` aliases are not conflicts.

## Run logs (post-mortem)

Every invocation writes a structured JSON-lines log to
`~/.zclaude/logs/zclaude-<date>-<time>-<pid>.log` (the 30 newest are kept). It records the run header
(version, Node, arguments, which relevant variables were set), every settings file read, the profile
and models chosen, the credential source and its validation result, each HTTP call with status and
timing, the browser callback mode, the exact `claude` spawn with its environment variable names, and
claude's exit code. Secrets are redacted before anything is written; a key only ever appears as
`****xxxx`.

```
zclaude log            # latest run, one line per entry
zclaude log --json     # the same as JSON
zclaude log --path     # just the file path
zclaude status         # also shows the current run's log file
```

Levels are `error`, `warn`, `info`, `debug` (default) and `trace` (adds request headers and bodies).
Categories are `cli`, `config`, `profile`, `auth`, `callback`, `provision`, `store`, `zai`, `http`,
`claude` and `console` (everything printed to the terminal).

| Control                                           | Effect                                                                |
| ------------------------------------------------- | --------------------------------------------------------------------- |
| `--log-level <level>`, `ZCLAUDE_LOG_LEVEL`        | detail written to the file; `off` disables it                         |
| `ZCLAUDE_LOG_CATEGORIES`                          | `auth,http` keeps only those; `-console,-http` drops those; forms mix |
| `--log-file <path>`, `ZCLAUDE_LOG=<path>`         | write this run's log to a specific file                               |
| `--no-log`, `ZCLAUDE_NO_LOG=1`, `ZCLAUDE_LOG=off` | no run log at all                                                     |
| `ZCLAUDE_LOG_DIR`                                 | directory for run logs (default `~/.zclaude/logs`)                    |
| `ZCLAUDE_LOG_KEEP`                                | how many run logs to keep (default 30)                                |

When a run fails, the error line on the terminal is followed by the path of that run's log.

## Troubleshooting

| Symptom                                               | What is going on                                                                                                                                                                |
| ----------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A profile says "signed out" right after you signed in | The sign-in ran with a different config directory. `zclaude profile show <name>` prints the directory and the credential item; run `zclaude profile login <name>` again.        |
| `zclaude add` removed the profile it just made        | The sign-in did not finish (browser closed, wrong account refused), and a half-made profile is never kept. Run it again, or pass `--no-login` and sign in later.                |
| Plain `claude` in a new terminal is signed out        | Your shell exports `CLAUDE_CONFIG_DIR`, probably from `profile env`. `zclaude status` reports it. Unset it, and prefer `zclaude profile shell`.                                 |
| Plain `claude` is on the wrong account                | zclaude never changes it. Whatever `claude /login` last signed in is what it uses; `zclaude list` shows it as the first row.                                                    |
| The VS Code extension changed accounts                | Either a workspace has "use here" set (the extension's "use default" removes it), or something launched the editor from a pinned shell. Start it from a clean terminal.         |
| "use here" does nothing                               | It needs Claude Code 2.1.284 or newer and writes an absolute path; open the workspace's settings and look for `claudeCode.environmentVariables`.                                |
| `zclaude remove` refuses                              | A session is running on that profile. Quit it, or pass `--force`.                                                                                                               |
| "unknown (keychain locked?)" in `zclaude list`        | The Keychain could not be queried, which happens over SSH and on a locked screen. It is not a claim that you are signed out.                                                    |
| A profile keeps asking to trust a folder              | Trust is per config directory. Answer once per profile, or let `zclaude add` carry your trusted folders over when settings are shared.                                          |
| A profile was signed out on its own                   | `invalid_grant` on a refresh: another client held the same login. Sign it in again with `zclaude profile login <name>`; zclaude itself never refreshes a login it does not own. |
| Shared agents or commands stopped updating            | A write turned the symlink into a real file. `zclaude profile doctor` names it; move the local copy aside and run `zclaude profile doctor --fix`.                               |
| A Z.ai profile ignores your models                    | A settings `env` block is overriding them. zclaude refuses to launch quietly in that case and names the file and the keys.                                                      |
| `zclaude` exits 2 complaining about a settings file   | Same cause. Edit that `env` block, or set `ZCLAUDE_ALLOW_SETTINGS_OVERRIDE=1`.                                                                                                  |
| An enterprise policy blocks a personal profile        | Managed settings are machine-wide and no profile escapes them. `zclaude profile doctor` reports which file applies.                                                             |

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

Non-interactive use (CI, scripts) never prompts: pass a profile name or `--profile`, and models come
from config or defaults. `zclaude add` needs a name and `--provider` when there is no terminal and
skips the sign-in unless `ZAI_API_KEY` holds a Z.ai key, `zclaude remove` needs `--yes`, and signing
an Anthropic profile in needs a browser and so a terminal.

## Security and privacy

- Everything zclaude tells Claude Code travels in the environment of the one `claude` process it
  spawns, plus the profile's own directory. It never edits `~/.claude/settings.json` or your
  project's `.claude/` files, and it writes nothing under `~/.claude`. It reads them, to seed a
  profile you asked for and to detect an `env` block that would override the session.
- **It never writes your default login.** Not the Keychain item `Claude Code-credentials`, not
  `~/.claude.json`, and it copies no credential between stores. A contract test lists the few source
  files that may name a Claude Code path at all and checks that none of them writes one, and an
  end-to-end check hashes `~/.claude` before and after creating and removing a profile.
- The one write inside a Claude Code location that is not a profile is the VS Code item's "use here",
  and it goes to the workspace's own settings (`claudeCode.environmentVariables`), never to a Claude
  Code file.
- Z.ai keys: macOS Keychain, service `zclaude`, one item per profile, written over stdin to the
  `security` tool so the secret never appears in a process listing. Elsewhere a 0600 file under the
  profile's directory.
- Anthropic logins are stored by Claude Code itself, keyed by the config directory. zclaude reads one
  only to ask a plan how much quota is left, or to refresh a login nothing else holds; `zclaude list`
  only asks whether an item exists. Every write is read back before it is called done.
- The `zclaude` key on your Z.ai account is durable. `zclaude profile logout` and `zclaude remove`
  delete the local copy; revoke the key itself at https://z.ai/manage-apikey/apikey-list.
- Uninstalling signs every profile out: each profile's Claude Code credential item sits outside
  `~/.zclaude`, so it is removed by name. `--keep-config` keeps the profiles, and therefore their
  logins. Your default login is never touched.
- The key travels only to `api.z.ai`, `zcode.z.ai` and `chat.z.ai`. No telemetry.
- **Routing Anthropic traffic carries an account risk** that no setting removes: Anthropic's terms
  restrict third parties intermediating subscription credentials. See
  [Before you turn it on](#before-you-turn-it-on-the-risk-to-your-accounts). Routing is off until
  you accept that, per machine, with `zclaude router on`.
- **The router binds `127.0.0.1` and nothing else**, with no setting that changes it in any mode, and
  a contract test asserts no other address appears in its source. A `Host` header that does not name
  it is refused, which is what stops a page on someone else's domain resolving to 127.0.0.1 and
  talking to it. The proxied paths take a bearer token and ignore cookies entirely, so a hostile page
  in your browser cannot make the browser spend your quota; the local page takes a cookie those paths
  never accept, obtained through a single-use link that expires in sixty seconds.
- **The router's request log is metadata only**: class, target, account, model id, status, duration
  and token counts. No prompts and no responses, not behind a flag, and no setting turns it on. It
  lives in memory, capped, and goes when the process does.
- Secrets are masked in every log line and error message.

## Development

```sh
npm test               # node:test unit, contract and end-to-end suites
npm run lint           # eslint (recommended + unicorn + n + promise + security + sonarjs), prettier, knip, tsc --checkJs, shellcheck
npm run test:coverage  # same tests with coverage thresholds (80% lines, 75% branches and functions)
npm run check          # everything CI runs, plus npm pack --dry-run
```

The lint toolchain needs Node 22 or newer (the runtime itself works on 20.17+). `npm install` points
git at `.githooks`, so the pre-commit hook runs `npm run lint` and the coverage-gated tests before
every commit (`ZCLAUDE_SKIP_HOOKS=1` bypasses it).

Guardrails worth knowing about before changing anything: `test/contract.test.js` pins the Z.ai
endpoints, the child environment, the exit codes, the credential-key derivation and the documentation
of every flag, subcommand and variable. `test/profile-launch.test.js`
hashes `~/.claude` before and after creating and deleting a profile; `test/e2e.test.js` runs the real
binary against a fake Z.ai server and a fake `claude`; `test/interactive.test.js` drives the menu
inside a real pseudo-terminal on macOS.

Publishing to npm: `npm publish --access public` from a clean checkout.

## Who makes this

Built by [Gramini Labs](https://gramini.com), AI products designed to work reliably and respect
your privacy. More of what we put out is at [gramini.com/open-source](https://gramini.com/open-source),
and [gramini.com/contact](https://gramini.com/contact) reaches us.

[Privacy](https://gramini.com/privacy) ·
[Terms](https://gramini.com/terms) ·
[Cookies](https://gramini.com/cookies)

zclaude is an independent project. It is not affiliated with or endorsed by Anthropic or Z.ai.
Claude Code is a product of Anthropic; GLM and the GLM Coding Plan are products of Z.ai.

## License

MIT, © 2026 Gramini Labs. See [LICENSE](LICENSE).
