//! The help pages (Node's help.js, rewritten where a command changed in Rust):
//! one overview and a page per journey.

const OVERVIEW: &str = r"zclaude {version}: several Claude Code accounts on one machine, one router across them

Start Claude Code                                                  zclaude help start
  zclaude                         choose an account from a menu, then start claude
  zclaude <account> [args]        start claude on that account (a profile, auto, or claude)
  claude                          with the shims: the same account, started directly

Switch accounts for every session                                  zclaude help switch
  zclaude use [account]           show or set the account new sessions start on, everywhere
  zclaude pin [account]           give this folder an account of its own

Manage accounts                                                    zclaude help account
  zclaude account add|list|show|login|logout|rename|remove|lock|unlock|check|shell|env|roles

See usage and what is running                                      zclaude help usage
  zclaude usage                   each account's five-hour and weekly windows, and when they reset
  zclaude sessions                what is running, on which account

Route requests across accounts and models                          zclaude help router
  zclaude router on|off|status|log ...
  zclaude open [--print|--lan]    the management console in a browser

Sync your profiles to your other machines                          zclaude help sync
  zclaude sync on|status|now|approve|deny|add|login|off ...

Connect zclaude to this machine                                    zclaude help setup
  zclaude setup [shims|editor|services|renewal] [--remove]

zclaude itself                                                     zclaude help self
  zclaude self info|log|doctor|update|uninstall|install
  zclaude mode [claude|auto|edits|bypass|next]
                                  the permission mode new sessions start in; bypass (also by
                                  `next`) asks first, or needs --yes without a terminal
  zclaude off                     the kill switch: every claude on your default login, no override
  zclaude on                      put back what `zclaude off` turned off

Any other word goes to claude unchanged: `zclaude mcp list` is `claude mcp list`, and
`zclaude -- --help` is claude's own help. `zclaude help <topic>` explains a journey in full.
-h, --help prints this (or a command's page); -V, --version prints zclaude's and claude's versions.
";

const START: &str = r"Start Claude Code

  zclaude                         a menu of your accounts with what each has left; pick one
  zclaude <account> [args...]     start claude on that account; the rest goes to claude
  zclaude auto [args...]          the Anthropic account the router ranks first right now
  zclaude claude [args...]        your default login, exactly as plain `claude` would
  zclaude --account <name> ...    the same as naming it first, for scripts and aliases
  zclaude -- [args...]            everything after -- is claude's, even words zclaude knows

  An account is a profile you added (its own login and settings directory), `auto`, or
  `claude`, your default login, which zclaude never changes. Profiles share your settings,
  hooks, plugins and history unless you said otherwise, so a conversation continues on any of
  them: `zclaude work -c`.

  With the shims in place (the installer puts them in; `zclaude setup shims` does it by hand) a plain `claude` starts the same way. The
  shim reads the account from a small table zclaude rewrites whenever the active account, a
  pin, a profile or the routing changes, and runs claude itself: zclaude starts only for a session
  an editor starts, the menu, and its own commands. On Windows there is no table: every claude
  starts through `zclaude exec`.

  Options zclaude takes before the account or --:
    --model <id>       the model for this session
    --no-banner        skip the splash
    --verbose, --quiet more, or only warnings and errors, on the terminal

  For a Z.ai account, which runs GLM models in Claude Code:
    --model <id>, --subagent-model <id>, --fast-model <id>
                       the GLM model for the main agent, for subagents, and for quick helpers
    --reconfigure      choose those models again
";

const SWITCH: &str = r"Switch accounts for every session

  zclaude use                     which account new sessions start on, which folders are pinned,
                                  and whether every claude on this machine follows it
  zclaude use <account>           new sessions start on it: plain `claude` in any terminal, every
                                  Claude Code panel in your editors. Open editor sessions move at
                                  their next turn boundary, with no reload; a terminal session
                                  continues with `claude -c`
  zclaude use auto                each new session on the Anthropic account the router ranks first
  zclaude use claude              back to your default login

  zclaude pin <account> [--dir d] sessions started in this folder (or --dir) use this account
  zclaude pin --clear [--dir d]   the folder follows `zclaude use` again
  zclaude pin                     list the pinned folders

  Every claude follows it through the shims, which the installer puts in (`zclaude setup shims` does it by hand).
";

const ACCOUNT: &str = r"Manage accounts

  zclaude account add [name]      a new profile and its sign-in, in your browser (a wizard when
                                  no name is given). --provider anthropic|zai, --share
                                  all|config|history|none, --no-login to sign in later,
                                  --sso, --console, --email <address> for Claude's sign-in,
                                  --api-key, --no-browser, --paste for a Z.ai key.
                                  --provider local --url <base> [--model id] [--stand-in T]: a model
                                  server of your own (vLLM, a DGX Spark) that answers tier T
                                  (T4 haiku, T3 sonnet, T2 opus, T1 fable) and below through the router;
                                  never a session's account, and no usage limits
  zclaude account list [--usage]  your default login, then every profile, with the account each
                                  holds; --usage adds what each has left
  zclaude account best [--tier T] which account `auto` would start a session on now, and why
                                  (T is T1 to T5, T1 fable to T4 haiku; default T2)
  zclaude account share <name> <all|config|history|none>
                                  what the profile borrows from your main Claude Code setup
  zclaude account show <name>     everything about one profile: directory, login, shares
  zclaude account login <name>    sign it in again, as the account it is for; another account
                                  is refused and gets a profile of its own
  zclaude account logout <name>   sign it out
  zclaude account rename <a> <b>  a new name; the login and directory stay
  zclaude account remove <name>   the profile, its login and its directory; --yes skips the
                                  question, --force removes one that is running
  zclaude account lock <name>     take it out of the router's choice while you use it elsewhere
      [--for 2h] [--why text]     (web, Claude desktop): for a length like 30m, 2h, 1d, else until
                                  unlocked; its usage is left alone. Any account can be locked
                                  while its login has expired or the service is failing
  zclaude account unlock <name>   give it back to the router
  zclaude account check [--fix]   check every profile and this shell; --fix relinks shares
  zclaude account shell <name>    a terminal where plain `claude` is that account, until you exit
  zclaude account env <name>      the same variables, printed for a script to evaluate
  zclaude account roles           each profile's roles, the routing mode and the subagent map
  zclaude account roles <name> <role>[,<role>...]
                                  what the router may give it: master (a main session and any
                                  work), researcher, coding, documentation; `none` clears them.
                                  A profile without roles works as it did before roles
  zclaude account roles mode failover|balance
                                  failover: one master does all of a session's work, and the
                                  session moves to the next most urgent master when it is spent;
                                  balance (the default): the main agent stays on masters and each
                                  subagent goes to the most urgent profile holding its role, a
                                  master only when none of those can take it
  zclaude account roles agent <type> <role>|none
                                  the role a subagent type works in (Explore and Plan:
                                  researcher; general-purpose and any other type: coding)
  zclaude account roles chain <name>...
                                  the order masters with nothing running are taken in; urgency
                                  decides before it

  Most commands take --json for scripts.
";

const USAGE: &str = r"See usage and what is running

  zclaude usage [--force]         each account's five-hour window, its week, any per-model weekly
                                  limit, and how long until each resets; --force skips the
                                  one-minute cache
  zclaude sessions [--json]       every Claude Code running here, which account it is on, and
                                  whether it is working or idle
  zclaude router log --summary    where routed requests went, by tier, account and model

  Numbers are filed by account, never by profile name: if your default login is signed in to
  another account outside zclaude, the new account starts from its own numbers.
";

const ROUTER: &str = r#"Route requests across accounts and models

  zclaude router on               one router for every session on this machine, kept running by
                                  the system. Sticky: each session stays on its own account until
                                  it is full or another account's room would lapse unused much
                                  sooner, and T3 and T4 (sonnet- and haiku-class) work (subagents, helpers)
                                  goes to your alternates first. Asks you to accept the risk
                                  first (--yes)
  zclaude router on --balanced    the main agent goes to the account whose room runs out first,
                                  so no window's room lapses unused while another is spent
  zclaude router off              sessions go straight to Anthropic from their next turn, on the
                                  account in use (`auto` is settled to the account it last ran
                                  on); the daemon keeps running, since it serves this command line,
                                  the editor item and the console. `zclaude off` is the switch back
                                  to the default login
  zclaude router status [--json]  the mode, the alternates and whether each answers
  zclaude router open [--print]   the same link as `zclaude open`
  zclaude router log [-n 50]      every routed request: tier, who answered, model, tokens;
                                  --summary adds them up
  zclaude router models [--force] what each provider publishes now
  zclaude router route <tier> [target...]   change where a tier goes (T1 to T5; the table is
                                  ~/.zclaude/router.json; `router config` prints it)
  zclaude router config [--init]  the route table and its file; --init writes the defaults there
  zclaude open [--print|--lan]    the management console served by the router: accounts, usage,
                                  the route table and a live log; --print only prints the link,
                                  --lan prints one link per network address

  A conversation stays on the account or model that holds its prompt cache for as long as the
  cache lives. Claude Code's permission checks always go to Anthropic. The router keeps no
  prompts and no responses. See the README's "Before you turn it on" for the account risk.
"#;

const SYNC: &str = r"Sync your profiles to your other machines

  zclaude sync on [--no-browser]  sign in with Google; the first machine sets a recovery passphrase,
                                  and every other one is approved by a machine already syncing
                                  (or takes that passphrase). --no-browser over SSH: paste back the
                                  address the browser lands on; --callback-port <p> listens on p,
                                  for an SSH tunnel; --editor says each step as a JSON line and
                                  reads the passphrase on stdin (what `sync add` and VS Code use)
  zclaude sync approve [machine]  let a machine that asked to join have your profiles; compare the
                                  code it shows with the one here
  zclaude sync deny <machine>     refuse a machine's request
  zclaude sync status [--json]    on or off, as which Google account, and the last round
  zclaude sync now                one round now; a background service runs one every 30 seconds
  zclaude sync add <host> [--no-login]
                                  join a machine you reach over SSH and sign its Claude accounts
                                  in, all from here: its Google sign-in opens in this browser
                                  through an SSH tunnel, its join is approved when its code matches,
                                  then its accounts are signed in here as with `sync login`
  zclaude sync login <machine> [account...] [--replace]
                                  sign another machine's Claude accounts in from here: one page
                                  lists each account with its own link to paste into the browser
                                  profile where that account is signed in to claude.ai; each login
                                  reaches that machine sealed to it; <machine> may be any part of
                                  its name only it has; --replace replaces a login it already has.
                                  The page is on your network too (its VPN name first): opened on
                                  another device, Claude shows a code to paste into the row
  zclaude sync off                stop syncing on this machine; profiles stay as they are
  zclaude sync off --forget       also delete this machine's journal from the vault
  zclaude sync off --erase [--yes] delete the whole vault from Drive, for every machine

  What syncs: profiles, Z.ai keys, local model servers, the router table, the active account and
  folder pins (a pin applies where its folder exists); and Claude Code's own setup: settings.json
  key by key (credentials and endpoints stay on each machine), CLAUDE.md, agents, commands, rules,
  output styles, workflows, themes, hooks, skills and each project's auto-memory. A file changed
  on two machines keeps the newer one and a `.conflict-<machine>-<time>` copy of the other
  (MEMORY.md merges line by line); `sync status` lists the copies.
  Never: your default login, transcripts and history, usage, sessions, logs, the Google sign-in
  and the vault key.

  Everything is encrypted on this machine (AES-256-GCM under a vault key that only your machines
  hold: a joining machine receives it sealed to its own device key, and the recovery passphrase
  opens a copy wrapped with scrypt) and kept in a private zclaude folder in your own Google Drive. Gramini runs no server
  for it and never receives it: https://gramini.com/privacy/zclaude
  Environment: ZCLAUDE_GOOGLE_CLIENT_ID and ZCLAUDE_GOOGLE_CLIENT_SECRET use an OAuth client of
  your own.
";

const SETUP: &str = r"Connect zclaude to this machine

  zclaude setup                   what is in place
  zclaude setup shims             a `claude` first on PATH and your editors' Claude Code process
                                  wrapper, so every claude follows `zclaude use` and the router;
                                  takes effect in new terminals, and in editors at once. The
                                  installer puts them in (`self install` alone does not);
                                  --remove takes them out for good
  zclaude setup editor            the zclaude item in VS Code, VS Code Insiders, Cursor,
                                  Windsurf and VSCodium; `setup editor status [--json]` says
                                  which have it and at what version; --remove takes it out
  zclaude setup services [name|all]
                                  the daemon (and sync, keys) kept running by launchd or systemd;
                                  installing again rewrites a unit that is out of date;
                                  --restart also restarts a running service onto the binary
                                  installed now (after `self install` from a new binary)
  zclaude setup renewal           a job that keeps rarely used logins from expiring
  zclaude setup <part> --remove   take that part out again
";

const SELF: &str = r"zclaude itself

  zclaude self info [--json]      versions, paths, the log file and every account
  zclaude self log [--path]       the last run's log, for working out what happened
  zclaude self doctor [--json]    check the installation: binary, PATH, the daemon and its version,
                                  services, shims and the editors' wrapper setting, the editor item,
                                  the kill switch, claude, where secrets are kept
  zclaude self update [--force]   replace this binary with the latest GitHub release for this
                                  platform, after checking its SHA-256; the daemon restarts onto it.
                                  A private repository needs `gh` signed in, or GH_TOKEN
  zclaude self uninstall          remove zclaude, its profiles, their logins and everything it put
                                  on the machine: services, shims and the editors' wrapper setting,
                                  the editor item, the PATH line and the binary. It asks first, or
                                  needs --yes without a terminal. --keep-config keeps the profiles
                                  and settings in ~/.zclaude; --force goes on while profiles have
                                  sessions running, or while the daemon is down (its profiles stay
                                  signed in). It refuses a ZCLAUDE_HOME zclaude did not create
  zclaude self install            put this binary in ~/.zclaude/bin and on PATH
  zclaude mode [claude|auto|edits|bypass|next]
                                  show or set the permission mode new sessions start in (claude
                                  asks as usual; auto and bypass are for sessions you trust)
  zclaude off                     the kill switch: every new claude, in a terminal or an editor,
                                  starts on your default login as if zclaude were not installed.
                                  Routing goes off (the router finishes its open sessions first),
                                  and the shims, their PATH line and the editor setting go. Open
                                  editor sessions move at their next turn boundary. Profiles, the
                                  renewal and sync stay. If zclaude itself cannot run, creating
                                  the file ~/.zclaude/off has the same effect on every shim
  zclaude on                      put back what `zclaude off` turned off: the shims, and routing
                                  in the mode it was in

  The `claude` shim starts claude itself. `zclaude exec` is what an editor's wrapper runs (with
  --wrapper), and what a terminal falls back to when the shim's table is missing or stale;
  `zclaude sync watch` and `sync keys` are what the sync and keys services run, and `zclaude
  self renew` is the renewal job. None of them is for people.

  Run-log options on any command: --log-level <level>, --log-file <path>, --no-log.
  Environment: ZCLAUDE_HOME (default ~/.zclaude), ZCLAUDE_CLAUDE_BIN, ZCLAUDE_PROFILE (the
  account a plain `zclaude` starts), ZAI_API_KEY (adding a Z.ai account without a terminal),
  ZCLAUDE_NO_SESSIONS, ZCLAUDE_NO_BANNER, ZCLAUDE_NO_UPDATE_CHECK,
  ZCLAUDE_NO_KEYCHAIN, ZCLAUDE_NO_NATIVE_CALLBACK, ZCLAUDE_LOGIN_TIMEOUT, ZCLAUDE_EXEC_DEPTH,
  ZCLAUDE_LOG_LEVEL, ZCLAUDE_LOG_CATEGORIES, ZCLAUDE_LOG, ZCLAUDE_LOG_DIR, ZCLAUDE_LOG_KEEP,
  ZCLAUDE_RELEASES_URL (where `self update` looks for releases).
";

/// A group or command word, read as the topic it belongs to.
fn topic_of(word: &str) -> &str {
    match word {
        "use" | "pin" => "switch",
        "sessions" => "usage",
        "launch" => "start",
        "open" => "router",
        other => other,
    }
}

/// The help for a topic or command word, or the overview.
#[must_use]
pub fn help_text(topic: Option<&str>, version: &str) -> String {
    let page = match topic.map(topic_of) {
        Some("start") => START,
        Some("switch") => SWITCH,
        Some("account") => ACCOUNT,
        Some("usage") => USAGE,
        Some("router") => ROUTER,
        Some("sync") => SYNC,
        Some("setup") => SETUP,
        Some("self") => SELF,
        _ => return OVERVIEW.replace("{version}", version),
    };
    page.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_word_opens_its_journeys_page() {
        assert_eq!(help_text(Some("pin"), "1"), help_text(Some("switch"), "1"));
        assert_eq!(help_text(Some("open"), "1"), help_text(Some("router"), "1"));
        assert!(help_text(Some("self"), "1").starts_with("zclaude itself"));
    }

    #[test]
    fn an_unknown_topic_is_the_overview_with_the_version() {
        let overview = help_text(None, "9.9.9");
        assert!(overview.starts_with("zclaude 9.9.9: several Claude Code accounts"));
        assert_eq!(help_text(Some("nonsense"), "9.9.9"), overview);
    }

    #[test]
    fn every_command_the_parser_owns_is_named_in_the_help() {
        let all = [
            OVERVIEW, START, SWITCH, ACCOUNT, USAGE, ROUTER, SYNC, SETUP, SELF,
        ]
        .join("\n");
        for word in crate::model::paths::OWN_COMMANDS {
            if !["exec", "api", "help"].contains(word) {
                assert!(
                    all.contains(&format!("zclaude {word}")),
                    "{word} is not in the help"
                );
            }
        }
    }
}
