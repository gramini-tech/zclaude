# zclaude for VS Code

A `zc` item in the status bar that shows how much of each Claude Code account is left and picks which
account this workspace's Claude Code uses.

## What it does

The item reads `zc work` when the workspace is pinned to the profile `work`, and `zc <you>` (the local
part of the address) when it runs on your default login. Hovering it opens a table with one row per
account: your default login first, then every profile `zclaude` knows. Each row has the rolling 5-hour
window, the week and the separately metered weekly window for each model, with a bar and the time the
window resets, plus how many Claude Code sessions are open on that account.

Each Anthropic row has a `use here` link. It points this workspace at that profile. The pinned row
reads `in use here` and carries a `use default` link that undoes it. A row whose login has expired has
a `sign in` link that opens a terminal running `zclaude profile login <name>`; for the default login
Claude Code asks for its own sign-in, so there is no link.

Clicking the item opens a list: Auto (the profile `zclaude pick` would launch, which this pins), the
default login, and each profile. The list also carries:

- **Refresh usage** fetches past the cache. This is the retry when the usage API errored.
- **Add a profile…** opens a terminal running `zclaude add`, because signing in needs a browser.
- **Remove a profile…** runs `zclaude remove <name> --yes` behind a confirmation. A workspace pinned
  to the removed profile goes back to the default login.

## How a workspace is pinned

Every zclaude profile is its own `CLAUDE_CONFIG_DIR` with its own login. Claude Code's VS Code
extension (2.1.284 and newer) reads that variable from its `claudeCode.environmentVariables` setting,
so pinning a workspace writes one entry there, at workspace scope:

```json
"claudeCode.environmentVariables": [{ "name": "CLAUDE_CONFIG_DIR", "value": "/Users/you/.zclaude/profiles/work" }]
```

Every other entry in that array is kept as it was. `use default` removes only the `CLAUDE_CONFIG_DIR`
entry, and drops the setting when nothing else is in it. The path is absolute because Claude Code does
not expand `~` there. A new Claude Code tab picks the change up; a tab that is already open keeps the
account it started with.

With no folder open there is no workspace scope, so the entry goes into your user settings and the
extension says so.

This extension never moves your default login. It reads it (for the account name and its usage) and
`zclaude` does the same. Copying OAuth tokens between login stores gave one single-use refresh token
two owners and logged people out, which is why the old `switch` and `auto` commands are gone.

## What it needs

[zclaude](https://github.com/gramini-tech/zclaude) 0.3.0 or newer on the machine:

```sh
curl -fsSL https://gramini-tech.github.io/zclaude/install | bash
# or, if you already have Node.js 20.17 or newer
npm install -g github:gramini-tech/zclaude
```

When it finds an older one the item says so and offers `zclaude self-update`. The extension shells out
to `zclaude list --json`, `zclaude sessions --json` and `zclaude pick --json` and renders the answers.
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

- Z.ai profiles cannot be pinned. Their login is an endpoint plus a key, and pinning one would mean
  writing the key into settings as plain text. Run `zclaude <name>` in a terminal for those.
- Two profiles signed in to one account report one quota, so their rows show the same numbers. The hover
  says so above the table.
- Routing a single session across several accounts is done in the terminal, described under
  [routing](https://github.com/gramini-tech/zclaude#routing-one-session-across-accounts-and-providers)
  in the main README; the status bar does not drive it.
- Installing or updating the extension needs a window reload; VS Code offers it.

## Licence

MIT, © 2026 Gramini Labs. Part of [zclaude](https://github.com/gramini-tech/zclaude), built by
[Gramini Labs](https://gramini.com).
