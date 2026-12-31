//! The help pages (Node's help.js, rewritten where a command changed in Rust):
//! one overview and a page per journey.

const OVERVIEW: &str = r#"cdeck {version}: several Claude Code accounts on one machine, one router across them

Start Claude Code                                                  cdeck help start
  cdeck                         choose an account from a menu, then start claude
  cdeck <account> [args]        start claude on that account (a profile, auto, or claude)
  cdeck <account> --on native   start a session on cdeck's own harness instead
  claude                          with the shims: the same account, started directly

Give a prompt to a session of its own                              cdeck help run
  cdeck run "<prompt>"          the answer on standard output; the session can be gone on with
  cdeck attach <session>        see it and talk to it in this terminal
  cdeck move <session>          its work goes on, on another harness or account
  cdeck remember|rules|house    what this project has taught, kept for the next session
  cdeck slop [<commit>]         what is not clean in a change: code, comments, tests and texts

Switch accounts for every session                                  cdeck help switch
  cdeck use [account]           show or set the account new sessions start on, everywhere
  cdeck pin [account]           give this folder an account of its own

Manage accounts                                                    cdeck help account
  cdeck account add|list|show|login|logout|rename|remove|lock|unlock|check|shell|env|roles

See usage and what is running                                      cdeck help usage
  cdeck usage                   each account's five-hour and weekly windows, and when they reset
  cdeck sessions                what is running, on which account, on every machine
  cdeck machines                your machines, whether each is reached, and what waits there

Route requests across accounts and models                          cdeck help router
  cdeck router on|off|status|log ...
  cdeck open [--print|--lan]    the management console in a browser

Sync your profiles to your other machines                          cdeck help sync
  cdeck sync on|status|now|approve|deny|add|login|off ...

Connect cdeck to this machine                                    cdeck help setup
  cdeck setup [shims|editor|services|renewal|mcp|wsl] [--remove]

cdeck itself                                                     cdeck help self
  cdeck self info|log|doctor|update|uninstall|install
  cdeck mode [claude|auto|edits|bypass|next]
                                  the permission mode new sessions start in; bypass (also by
                                  `next`) asks first, or needs --yes without a terminal
  cdeck off                     the kill switch: every claude on your default login, no override
  cdeck on                      put back what `cdeck off` turned off

Any other word goes to claude unchanged: `cdeck mcp list` is `claude mcp list`, and
`cdeck -- --help` is claude's own help. `cdeck help <topic>` explains a journey in full.
-h, --help prints this (or a command's page); -V, --version prints cdeck's and claude's versions.
"#;

const START: &str = r#"Start Claude Code

  cdeck                         a menu of your accounts with what each has left; pick one
  cdeck <account> [args...]     start claude on that account; the rest goes to claude
  cdeck auto [args...]          the Anthropic account the router ranks first right now
  cdeck claude [args...]        your default login, exactly as plain `claude` would
  cdeck --account <name> ...    the same as naming it first, for scripts and aliases
  cdeck -- [args...]            everything after -- is claude's, even words cdeck knows

  An account is a profile you added (its own login and settings directory), `auto`, or
  `claude`, your default login, which cdeck never changes. Profiles share your settings,
  hooks, plugins and history unless you said otherwise, so a conversation continues on any of
  them: `cdeck work -c`.

  cdeck <account> --on <harness> ["<prompt>"]
                                what does the work: claude-code, your installed Claude Code in its
                                  own window, or native, cdeck's own, on the screen that
                                  `cdeck help run` describes. `cdeck use <account> --harness`
                                  sets it for an account. An account with a key, a subscription
                                  or a server of your own runs on native without being told, and
                                  so does every account where Claude Code is not installed

  With the shims in place (the installer puts them in; `cdeck setup shims` does it by hand) a plain `claude` starts the same way. The
  shim reads the account from a small table cdeck rewrites whenever the active account, a
  pin, a profile or the routing changes, and runs claude itself: cdeck starts only for a session
  an editor starts, the menu, and its own commands. On Windows there is no table: every claude
  starts through `cdeck exec`.

  Options cdeck takes before the account or --:
    --model <id>       the model for this session
    --tier T           on native: how strong a model it works with (T1 to T5; default T2)
    --no-banner        skip the splash
    --verbose, --quiet more, or only warnings and errors, on the terminal

  For a Z.ai account, which runs GLM models in Claude Code:
    --model <id>, --subagent-model <id>, --fast-model <id>
                       the GLM model for the main agent, for subagents, and for quick helpers
    --reconfigure      choose those models again
"#;

const RUN: &str = r#"Give a prompt to a session of its own

  cdeck run "<prompt>"          open a session here, give it the prompt and print its answer.
                                  What is piped in is added to the prompt, or is the prompt (`-` or
                                  no prompt waits for it). What it does is said on
                                  standard error where that is a terminal
      --resume [<machine>/]<session>
                                go on with a session instead of opening one; the start of its id
                                  will do, as `cdeck sessions` shows it
      --at <machine>            open it on another machine of yours, or on `any`: the one with the
                                  most room. The project is cloned there from its remote where it
                                  is missing; what you have not pushed stays here, and is named
      --on <harness>            what does the work: native, cdeck's own, or claude-code
      --in <image>              work in a container of this image, which podman has; `none` is this
                                  machine itself. Without it, the project's box where it has one
      --profile <name>          the account it is to use first
      --tier T                  how strong a model it works with (T1 to T5; default T2)
      --effort E                how hard it thinks: low, medium, high, xhigh or max. Without it, the
                                  `effortLevel` of your Claude Code settings; without that, native
                                  thinks high at T1 and T2
      --mode M                  how much it may do unasked: plan, ask, edits, auto or bypass
      --within T                how long it may take: 90m, 8h. It is told how much is left, and
                                  leaves what works before the end
      --add-dir <folder>        another folder that it may work in; may be given again
      --continue                go on with the session of this folder in which something happened last
      --role <name>             work as one of your roles (.claude/agents)
      --say "<text>"            told to it before everything else; may be given again
      --allow <rule>, --deny <rule>
                                what it may do without asking, or not at all, written as in
                                  `permissions` of a settings file: "Bash(git *)"; may be given again
      --trust                   let the hooks, leaves, servers and notes that the project brings
                                  along work in this session; without it they wait for your yes
      --settings <file or JSON> settings for this session alone, over those of your files
      --mcp <file or JSON>      servers of tools for this session: { "mcpServers": { ... } }
      --turns N                 how many replies it may take; the last one is for its answer
      --result                  one JSON object at the end in place of the words: session, end,
                                  answer, seconds, and value with --schema
      --schema <file or JSON>   the answer is JSON that fits this JSON Schema; one that does not is
                                  asked for again, twice
      --json                    every event of the session as a line of JSON

  cdeck box                     what the sessions of the project here work in, and whether it starts
  cdeck box sh [-- <command>]   a shell in it, or one command
                                  A project has a box when .cdeck/project.toml has a [box]. It can hold
                                  image = "..." or file = "<Containerfile>", gpu, usb and network (true
                                  or false), devices = ["/dev/..."], memory = "32g" and cpus = 8

  cdeck attach [<machine>/]<session> [--plain]
                                the session on this terminal, also one of another machine: all
                                  that was said and done, and what it does now. Enter says something, also in the middle of a turn;
                                  Esc twice stops it; 1 to 9 answer a question; Ctrl-] is the
                                  account menu. /show 12 prints the whole of output #12, and
                                  /help lists the rest. Leaving it with Ctrl-C twice leaves the
                                  session at work. --plain writes lines only, for a screen reader

  cdeck acp [--on <harness>] [--account <name>] [--tier T]
                                sessions inside an editor that speaks the Agent Client Protocol,
                                  such as Zed or a JetBrains IDE, which starts this itself:
                                  `cdeck setup editor --acp` puts it there

  cdeck move <session> [--on <harness>] [--as <account>] [--tier T]
                                a new session goes on with its work: with all you said, the open
                                  list and how it went last. The old one is stopped if it was at
                                  work, and stays readable. For an account that is full, a
                                  provider that is down or a model that will not do it

  cdeck slop [staged | <commit> | <from>..<to>] [--for "<request>"] [--json]
                                what a change holds that nobody asked for or would write: comments
                                  that tell of the change or say the code again, copied blocks,
                                  values without a name, settings and names that nothing uses,
                                  dropped errors, tests that differ only in their values, leftovers,
                                  keys, files that became too large, and prose that sounds like a
                                  model. Without a commit it is what git has not taken in yet. It
                                  ends with 1 when something has to go, so a commit hook can ask it;
                                  what may have its reason is said and holds nothing back. Native
                                  asks it before each commit and at the end of a turn
  cdeck slop message <file>     the same of a commit's message or a text

  What a project teaches is kept in its .cdeck/ folder, or in cdeck's own where you have never
  committed to it. Once its sessions have been quiet for ten minutes, the house goes over them:
  what you said is standing, what you corrected twice and what failed twice become short rules,
  and rules that no longer hold go. A session has the same words with a / in front.
  cdeck remember <text>         keep it now; "always" and "never" make a rule, the rest a fact
  cdeck rules                   the project's rules, and how often each rule of cdeck's own fired
  cdeck house                   what the house changed and what that cost
  cdeck house undo <id>         take a change back; it is not learned again
  cdeck house sort              go over the project's whole memory folder once; it says first what
                                  that may cost
                                  `house = false` in .cdeck/project.toml switches it off; a number
                                  is the percent of the project's tokens it may use (1)

  The session runs in the background service: closing this terminal does not end it, and it can
  be watched and answered elsewhere. Ctrl-C stops the turn; a second one only leaves.

  It exits with 0 when the turn is done, 1 when it failed, 3 when it waits for an answer, and 130
  when it was stopped.
"#;

const SWITCH: &str = r"Switch accounts for every session

  cdeck use                     which account new sessions start on, which folders are pinned,
                                  and whether every claude on this machine follows it
  cdeck use <account>           new sessions start on it: plain `claude` in any terminal, every
                                  Claude Code panel in your editors. Open editor sessions move at
                                  their next turn boundary, with no reload; a terminal session
                                  continues with `claude -c`
  cdeck use auto                each new session on the Anthropic account the router ranks first
  cdeck use claude              back to your default login
  cdeck use [account] --harness <name>
                                what the sessions that cdeck starts on it run on: claude-code or
                                  native; `usual` takes the setting back. Plain `claude` is
                                  always Claude Code

  cdeck pin <account> [--dir d] sessions started in this folder (or --dir) use this account
  cdeck pin --clear [--dir d]   the folder follows `cdeck use` again
  cdeck pin                     list the pinned folders

  Every claude follows it through the shims, which the installer puts in (`cdeck setup shims` does it by hand).
";

const ACCOUNT: &str = r#"Manage accounts

  cdeck account add [name]      a new profile and its sign-in, in your browser (a wizard when
                                  no name is given). --provider <name> (anthropic when you do
                                  not say; `cdeck account providers` lists them), --share
                                  all|config|history|none, --no-login to sign in later,
                                  --sso, --console, --email <address> for Claude's sign-in,
                                  --api-key, --no-browser, --paste for a Z.ai key.
                                  --provider local --url <base> [--model id] [--stand-in T]: a model
                                  server of your own (vLLM, a DGX Spark) that answers tier T
                                  (T4 haiku, T3 sonnet, T2 opus, T1 fable) and below through the router;
                                  native's sessions run on it too. It has no usage limits.
                                  Any other provider serves models through the router: --way
                                  key|subscription|command where it has several, --set
                                  region=eu-west-1,... for what it asks, --limits <json> for how it
                                  is paid ({"plan":"metered","dailyBudgetUsd":5}, credits,
                                  subscription or free), --client-id <id> to sign in as your own app
                                  (and --client-secret <secret> where it has one), --yes to agree
                                  beforehand to what a sign-in says first
  cdeck account providers [text]
                                  every provider an account can have, and how it is let in
  cdeck account list [--usage]  your default login, then every profile, with the account each
                                  holds; --usage adds what each has left
  cdeck account best [--tier T] which account `auto` would start a session on now, and why
                                  (T is T1 to T5, T1 fable to T4 haiku; default T2)
  cdeck account share <name> <all|config|history|none>
                                  what the profile borrows from your main Claude Code setup
  cdeck account show <name>     everything about one profile: directory, login, shares
  cdeck account login <name>    sign it in again, as the account it is for; another account
                                  is refused and gets a profile of its own
  cdeck account logout <name>   sign it out
  cdeck account rename <a> <b>  a new name; the login and directory stay
  cdeck account remove <name>   the profile, its login and its directory; --yes skips the
                                  question, --force removes one that is running
  cdeck account lock <name>     take it out of the router's choice while you use it elsewhere
      [--for 2h] [--why text]     (web, Claude desktop): for a length like 30m, 2h, 1d, else until
                                  unlocked; its usage is left alone. Any account can be locked
                                  while its login has expired or the service is failing
  cdeck account unlock <name>   give it back to the router
  cdeck account check [--fix]   check every profile and this shell; --fix relinks shares
  cdeck account agent [<agent> <name> [--remove]]
                                  the agents that work here with a program of their own, and a
                                  login of one beside its own: its program signs in, in a folder
                                  that only this login uses. Research that the router gives to
                                  an agent goes to these logins
  cdeck account shell <name>    a terminal where plain `claude` is that account, until you exit
  cdeck account env <name>      the same variables, printed for a script to evaluate
  cdeck account roles           each profile's roles, the routing mode and the subagent map
  cdeck account roles <name> <role>[,<role>...]
                                  what the router may give it: master (a main session and any
                                  work), researcher, coding, documentation; `none` clears them.
                                  A profile without roles works as it did before roles
  cdeck account roles mode failover|balance
                                  failover: one master does all of a session's work, and the
                                  session moves to the next most urgent master when it is spent;
                                  balance (the default): the main agent stays on masters and each
                                  subagent goes to the most urgent profile holding its role, a
                                  master only when none of those can take it
  cdeck account roles agent <type> <role>|none
                                  the role a subagent type works in (Explore and Plan:
                                  researcher; general-purpose and any other type: coding)
  cdeck account roles chain <name>...
                                  the order masters with nothing running are taken in; urgency
                                  decides before it

  Most commands take --json for scripts.
"#;

const USAGE: &str = r"See usage and what is running

  cdeck usage [--force]         each account's five-hour window, its week, any per-model weekly
                                  limit, and how long until each resets; --force skips the
                                  one-minute cache
  cdeck sessions [--json]       the sessions of every machine, and every Claude Code running here:
                                  what each is on, and whether it is working or idle. One of
                                  another machine is named <machine>/<id>, here and in
                                  `cdeck attach`, `move`, `stats`, `sessions stop` and `rm`
  cdeck sessions stop <id>      end a session (--all: every one that runs); its history stays
  cdeck sessions rm <id>        remove a session's history and those of its children (--yes)
  cdeck sessions export <id>    its events as lines of JSON
  cdeck stats [<session>]       what was used and what it went on, by account, purpose and session;
                                  what was read again though it was cached; how long questions
                                  waited for you. --days <n> (7), at most 90; --json

  cdeck machines [--json]       your machines: whether each is reached, or since when it is not,
                                  its load and free memory, its teams and the questions that wait
                                  there. The machines of one fleet find each other over any
                                  network that connects them, encrypted
  cdeck machines remove <name>  no machine talks to it again and it leaves the fleet; its teams
                                  and files stay on it (--yes)

  cdeck fleet                   this machine's fleet: who leads, and which machine asks to join
  cdeck fleet <name>            join the fleet of that name on the local network or on Tailscale;
                                  if none answers, this machine's own takes the name. --at <host>
                                  asks that machine. Both sides show the same six digits: say yes
                                  there, and that they are the same here
  cdeck fleet add <ssh host>    bring in a machine that you reach over ssh; nothing to compare
  cdeck fleet accept|refuse     answer the machine that asks, or name one of several
  cdeck fleet note <machine> <words>
                                  what every main agent has to know before it uses the machine;
                                  --shared: other people use it too. No words: the note goes
  cdeck fleet drive             keep the fleet in your Google Drive, sealed: the machine that leads
                                  does it, and any machine can then renew a login. You sign in to
                                  Google and choose a passphrase
  cdeck fleet drive anew        end that sign-in everywhere and make another, with a new passphrase:
                                  after a machine was taken out that others could now use
  cdeck fleet drive out         sign the fleet out of it; --erase removes it from there too
  cdeck fleet pick [<name>]     take a fleet up from Google Drive, with its passphrase, when none of
                                  its machines is on
  cdeck fleet leave             out of the fleet, with a new key (--yes); the accounts that came
                                  from it go from this machine

  A session is kept for 90 days after its last event, and the whole of what its commands printed
  for 7. The files of your project are never part of it.

  Numbers are filed by account, never by profile name: if your default login is signed in to
  another account outside cdeck, the new account starts from its own numbers.
";

const ROUTER: &str = r#"Route requests across accounts and models

  cdeck router on               one router for every session on this machine, kept running by
                                  the system. Sticky: each session stays on its own account until
                                  it is full or another account's room would lapse unused much
                                  sooner, and T3 and T4 (sonnet- and haiku-class) work (subagents, helpers)
                                  goes to your alternates first. Asks you to accept the risk
                                  first (--yes)
  cdeck router on --balanced    the main agent goes to the account whose room runs out first,
                                  so no window's room lapses unused while another is spent
  cdeck router off              sessions go straight to Anthropic from their next turn, on the
                                  account in use (`auto` is settled to the account it last ran
                                  on); the daemon keeps running, since it serves this command line,
                                  the editor item and the console. `cdeck off` is the switch back
                                  to the default login
  cdeck router status [--json]  the mode, the alternates and whether each answers
  cdeck router open [--print]   the same link as `cdeck open`
  cdeck router log [-n 50]      every routed request: tier, who answered, model, tokens
  cdeck router models [--force] what each provider publishes now
  cdeck router route <tier> [target...]   change where a tier goes (T1 to T5; the table is
                                  ~/.cdeck/router.json; `router config` prints it)
  cdeck router config [--init]  the route table and its file; --init writes the defaults there
  cdeck open [--print|--lan]    the management console served by the router: accounts, usage,
                                  the route table and a live log; --print only prints the link,
                                  --lan prints one link per network address

  A conversation stays on the account or model that holds its prompt cache for as long as the
  cache lives. Claude Code's permission checks always go to Anthropic. The router keeps no
  prompts and no responses. See the README's "Before you turn it on" for the account risk.
"#;

const SYNC: &str = r"Sync your profiles to your other machines

  cdeck sync on [--no-browser]  sign in with Google; the first machine sets a recovery passphrase,
                                  and every other one is approved by a machine already syncing
                                  (or takes that passphrase). --no-browser over SSH: paste back the
                                  address the browser lands on; --callback-port <p> listens on p,
                                  for an SSH tunnel; --editor says each step as a JSON line and
                                  reads the passphrase on stdin (what `sync add` and VS Code use)
  cdeck sync approve [machine]  let a machine that asked to join have your profiles; compare the
                                  code it shows with the one here
  cdeck sync deny <machine>     refuse a machine's request
  cdeck sync status [--json]    on or off, as which Google account, and the last round
  cdeck sync now                one round now; a background service runs one every 30 seconds
  cdeck sync add <host> [--no-login]
                                  join a machine you reach over SSH and sign its Claude accounts
                                  in, all from here: its Google sign-in opens in this browser
                                  through an SSH tunnel, its join is approved when its code matches,
                                  then its accounts are signed in here as with `sync login`
  cdeck sync login <machine> [account...] [--replace]
                                  sign another machine's Claude accounts in from here: one page
                                  lists each account with its own link to paste into the browser
                                  profile where that account is signed in to claude.ai; each login
                                  reaches that machine sealed to it; <machine> may be any part of
                                  its name only it has; --replace replaces a login it already has.
                                  The page is on your network too (its VPN name first): opened on
                                  another device, Claude shows a code to paste into the row
  cdeck sync off                stop syncing on this machine; profiles stay as they are
  cdeck sync off --forget       also delete this machine's journal from the vault
  cdeck sync off --erase [--yes] delete the whole vault from Drive, for every machine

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
  opens a copy wrapped with scrypt) and kept in a private cdeck folder in your own Google Drive. Gramini runs no server
  for it and never receives it: https://gramini.com/privacy/zclaude
  Environment: CDECK_GOOGLE_CLIENT_ID and CDECK_GOOGLE_CLIENT_SECRET use an OAuth client of
  your own.
";

const SETUP: &str = r"Connect cdeck to this machine

  cdeck setup                   what is in place
  cdeck setup shims             a `claude` first on PATH and your editors' Claude Code process
                                  wrapper, so every claude follows `cdeck use` and the router;
                                  takes effect in new terminals, and in editors at once. The
                                  installer puts them in (`self install` alone does not);
                                  --remove takes them out for good
  cdeck setup editor            the cdeck item in VS Code, VS Code Insiders, Cursor,
                                  Windsurf and VSCodium; `setup editor status [--json]` says
                                  which have it and at what version; --remove takes it out
  cdeck setup editor --acp      `cdeck acp` in the agent panel of Zed and the JetBrains IDEs, so
                                  that a session can be led from there; --remove takes it out
  cdeck setup services [name|all]
                                  the daemon (and sync, keys) kept running by launchd or systemd;
                                  installing again rewrites a unit that is out of date;
                                  --restart also restarts a running service onto the binary
                                  installed now (after `self install` from a new binary)
  cdeck setup renewal           a job that renews logins while the daemon is down
  cdeck setup mcp list          the MCP servers that Native has in this folder: Claude Code's, the
                                  project's (.mcp.json) and those on its own list
  cdeck setup mcp add           lists the servers that cdeck knows by name: a browser, the desktop,
                                  documentation (AWS, Cloudflare, Microsoft, OpenAI), trackers
                                  (Atlassian, GitLab, Linear, Sentry), Notion
  cdeck setup mcp add browser   fetches a browser for Native (agent-browser, an open program) and puts
                                  it on that list; `chrome` is your own Chrome with your sign-ins,
                                  `desktop` the programs on this screen (cua-driver). `remove` takes
                                  program and entry away. In a session: /mcp add browser
  cdeck setup mcp add <name> <address> | add <name> -- <command> [args...]
                                puts one on that list; --dir <project> puts it into the project's.
                                  --set name=value gives it headers, or a command variables;
                                  --client-id and --callback-port name a client that is registered
                                  with its service. `remove <name>` takes it off
  cdeck setup mcp login <name>  signs you in to a server at an address, in your browser. The daemon
                                  keeps and renews the login, for every session here; `logout`
                                  ends it. In a session: /mcp login <name>
  cdeck setup plugin            the plugins that Native has: Claude Code's, and those on its own
                                  list. --json for programs. In a session: /plugin
  cdeck setup plugin add <owner/repo | address | folder | npm:package | name@marketplace>
                                fetches a marketplace or a plugin, and shows what it runs. `find
                                  <words>` looks in the marketplaces, `about <name>` shows one,
                                  `update [name]` fetches it anew; `enable`, `disable`, `remove`
  cdeck setup plugin set <name> <setting> [value]
                                what a plugin asks for; without the value it asks for it
  cdeck setup mcp               registers cdeck's own server, which hands research to Antigravity,
                                  in Claude Code
  cdeck setup phone [<address>] the deck on a phone, over https: Tailscale passes it on, or a proxy
                                  of your own that you name. Shows the address and a code for one
                                  device; the page there can tell you when a team needs you.
                                  `cdeck setup phone <device> --remove` signs one out, without a
                                  name all of them
  cdeck setup wsl [<name>]      Windows: this machine's sessions work in its Linux subsystem, where
                                  they are kept inside their project and may have a box. Makes the
                                  distribution fit (systemd, podman, cdeck) and keeps it up from
                                  your sign-in on; --restart lets it restart WSL when it must
  cdeck setup wsl usb [<port>]  Windows: the USB ports, or one of them given to the distribution
                                  for good; --remove takes it back
  cdeck setup <part> --remove   take that part out again
";

const SELF: &str = r"cdeck itself

  cdeck self info [--json]      versions, paths, the log file and every account
  cdeck self log [--path]       the last run's log, for working out what happened
  cdeck self doctor [--json]    check the installation: binary, PATH, the daemon and its version,
                                  services, shims and the editors' wrapper setting, the editor item,
                                  the kill switch, claude, where secrets are kept
  cdeck self update [--force]   replace this binary with the latest GitHub release for this
                                  platform, after checking its SHA-256; the daemon restarts onto it.
                                  A private repository needs `gh` signed in, or GH_TOKEN
  cdeck self uninstall          remove cdeck, its profiles, their logins and everything it put
                                  on the machine: services, shims and the editors' wrapper setting,
                                  the editor item, the PATH line and the binary. It asks first, or
                                  needs --yes without a terminal. --keep-config keeps the profiles
                                  and settings in ~/.cdeck; --force goes on while profiles have
                                  sessions running, or while the daemon is down (its profiles stay
                                  signed in). It refuses a CDECK_HOME cdeck did not create
  cdeck self install            put this binary in ~/.cdeck/bin and on PATH,
                                  and move what zclaude 0.7.0 left on the machine to this name
  cdeck self restore-home       give the machine back to zclaude 0.7.0: its folder, settings and
                                  secrets (--yes to go without being asked)
  cdeck mode [claude|auto|edits|bypass|next]
                                  show or set the permission mode new sessions start in (claude
                                  asks as usual; auto and bypass are for sessions you trust)
  cdeck off                     the kill switch: every new claude, in a terminal or an editor,
                                  starts on your default login as if cdeck were not installed.
                                  Routing goes off (the router finishes its open sessions first),
                                  and the shims, their PATH line and the editor setting go. Open
                                  editor sessions move at their next turn boundary. Profiles, the
                                  renewal and sync stay. If cdeck itself cannot run, creating
                                  the file ~/.cdeck/off has the same effect on every shim
  cdeck on                      put back what `cdeck off` turned off: the shims, and routing
                                  in the mode it was in

  The `claude` shim starts claude itself. `cdeck exec` is what an editor's wrapper runs (with
  --wrapper), and what a terminal falls back to when the shim's table is missing or stale;
  `cdeck sync watch` and `sync keys` are what the sync and keys services run, and `cdeck
  self renew` is the renewal job. None of them is for people.

  Run-log options on any command: --log-level <level>, --log-file <path>, --no-log.
  Environment: CDECK_HOME (default ~/.cdeck), CDECK_CLAUDE_BIN, CDECK_PROFILE (the
  account a plain `cdeck` starts), ZAI_API_KEY (adding a Z.ai account without a terminal),
  CDECK_NO_SESSIONS, CDECK_NO_BANNER, CDECK_NO_UPDATE_CHECK,
  CDECK_NO_KEYCHAIN, CDECK_NO_NATIVE_CALLBACK, CDECK_LOGIN_TIMEOUT, CDECK_EXEC_DEPTH,
  CDECK_LOG_LEVEL, CDECK_LOG_CATEGORIES, CDECK_LOG, CDECK_LOG_DIR, CDECK_LOG_KEEP,
  CDECK_RELEASES_URL (where `self update` looks for releases).
";

/// A group or command word, read as the topic it belongs to.
fn topic_of(word: &str) -> &str {
    match word {
        "use" | "pin" => "switch",
        "sessions" | "machines" => "usage",
        "attach" | "acp" | "move" | "box" | "house" | "remember" | "rules" | "slop" => "run",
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
        Some("run") => RUN,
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
        assert!(help_text(Some("self"), "1").starts_with("cdeck itself"));
    }

    #[test]
    fn an_unknown_topic_is_the_overview_with_the_version() {
        let overview = help_text(None, "9.9.9");
        assert!(overview.starts_with("cdeck 9.9.9: several Claude Code accounts"));
        assert_eq!(help_text(Some("nonsense"), "9.9.9"), overview);
    }

    #[test]
    fn every_command_the_parser_owns_is_named_in_the_help() {
        let all = [
            OVERVIEW, START, RUN, SWITCH, ACCOUNT, USAGE, ROUTER, SYNC, SETUP, SELF,
        ]
        .join("\n");
        for word in crate::model::paths::OWN_COMMANDS {
            if !["exec", "help"].contains(word) {
                assert!(
                    all.contains(&format!("cdeck {word}")),
                    "{word} is not in the help"
                );
            }
        }
    }
}
