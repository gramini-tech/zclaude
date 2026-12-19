# zclaude for VS Code

A `zc` item in the status bar that shows how much of each Claude Code account is left and switches the
account Claude Code sessions start on, for the whole machine or for one folder.

## What it does

The item names the account a new session here starts on: `zc work` for the profile `work`, `zc <you>`
(the local part of the address) for your default login, `zc auto` for whichever profile has the most
room. A pin mark means this folder has an account of its own; a warning mark means the claude shims
are not installed, so the editor's sessions do not follow zclaude yet. Hovering opens a table with one
row per account: your default login first, then every profile `zclaude` knows. Each row has the
rolling 5-hour window, the week and the separately metered weekly window for each model, with a bar
and the time the window resets, plus how many Claude Code sessions are open on that account.

Each row has a `use` link, which makes it the machine's account (`zclaude use`), and a `pin here`
link, which gives this folder that account (`zclaude pin`). A row whose login has expired has a
`sign in` link that opens a terminal running `zclaude account login <name>`; for the default login
Claude Code asks for its own sign-in, so there is no link.

Clicking the item opens a list: Auto, the default login and each profile, each making that the
machine's account. The list also carries:

- **Pin this folder to an account…** or, on a pinned folder, **Unpin this folder**.
- **Refresh usage** fetches past the cache. This is the retry when the usage API errored.
- **Add a profile…** opens a terminal running `zclaude account add`, because signing in needs a browser.
- **Remove a profile…** runs `zclaude account remove <name> --yes` behind a confirmation.

After any switch it offers **Restart sessions now**. Sessions already open keep the account they
started on until their process restarts; restarting the extension host restarts them, and Claude
Code's `continueAfterReload` carries each one on from where it was, on the new account.

## How the editor reaches the account

Every zclaude profile is its own `CLAUDE_CONFIG_DIR` with its own login. `zclaude setup shims`
writes a wrapper, `~/.zclaude/bin/claude-vscode-wrapper`, and points Claude Code's
`claudeCode.claudeProcessWrapper` user setting at it in every installed editor. Claude Code reads that
setting for each session it starts, so this works without a reload, and before this extension is
even updated. Claude Code then starts every session through
the wrapper, which runs `zclaude exec`: the folder's pin, else the machine's active account, decides
the config directory, and the bundled claude starts in it. Nothing names a profile in your settings,
and Z.ai profiles work too, since their key goes into the process environment.

A wrapper someone else set is left alone. `zclaude setup shims --remove` removes zclaude's own. This
extension never writes that setting: the CLI is its one writer.

zclaude 0.3 pinned a workspace with a `CLAUDE_CONFIG_DIR` entry in `claudeCode.environmentVariables`.
Current Claude Code reads that setting from user settings only, so a workspace entry did nothing. The
extension moves such an entry to `zclaude pin` (or, in user settings, to `zclaude use` when the
default login is active) and removes it.

This extension never moves a login. Copying OAuth tokens between login stores gave one single-use
refresh token two owners and logged people out, which is why zclaude chooses a directory per session
instead.

## What it needs

[zclaude](https://github.com/gramini-tech/zclaude) 0.4.0 or newer on the machine:

```sh
curl -fsSL https://gramini-tech.github.io/zclaude/install | bash
# or, if you already have Node.js 20.17 or newer
npm install -g github:gramini-tech/zclaude
```

When it finds an older one the item says so and offers `zclaude self update`. The extension shells out
to `zclaude account list --json`, `zclaude sessions --json`, `zclaude account best --json` and `zclaude use --json`
and renders the answers; every change it makes is a `zclaude use` or `zclaude pin` command.
It holds no credential logic of its own: every Keychain read happens in zclaude, which is also where
the tests for that live.

If VS Code was started from the dock on macOS its `PATH` is not your shell's, so the extension also
looks in `~/.local/bin`, `~/bin`, `~/.zclaude/app`, the npm global bin and Homebrew. When it still
cannot find zclaude, set `zclaude.path`.

## Settings

| Setting             | Default | What it does                                                                               |
| ------------------- | ------- | ------------------------------------------------------------------------------------------ |
| `zclaude.path`      | `""`    | Where the `zclaude` command is. Empty means search `PATH` and the usual install locations. |
| `zclaude.showUsage` | `true`  | Fetch each account's usage for the hover. Off makes it instant and offline.                |

## Notes

- Local model servers (`zclaude account add <name> --provider vllm`) are listed as "load balancing"
  with "no limits: your own machine": they take subagent work through the router and are never offered
  as an account to use or pin.
- Two profiles signed in to one account report one quota, so their rows show the same numbers. The hover
  says so above the table.
- Routing a single session across several accounts is done in the terminal, described under
  [routing](https://github.com/gramini-tech/zclaude#routing-one-session-across-accounts-and-providers)
  in the main README; the status bar does not drive it.
- Installing or updating the extension needs a window reload; VS Code offers it.

## Licence

MIT, © 2026 Gramini Labs. Part of [zclaude](https://github.com/gramini-tech/zclaude), built by
[Gramini Labs](https://gramini.com).
