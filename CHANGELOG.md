# Changelog

## Next

- `cdeck self doctor` names one version when yours is the newest. Right after an update it had said "0.8.1 is the newest (0.8.0)", with the number of the last lookup in brackets.

## 0.8.1

- The look "Ask cdeck what is wrong" of a machine types `cdeck self doctor`. It had typed `cdeck doctor`, which Claude Code answers for itself.
- A session that a machine has no record of is named in words, where the system's own error had come through.
- A browser at the browser deck can ring while its page is closed: for questions, papers and failures, and if you want for teams that have finished. Whichever machine leads the fleet tells it.
- When the relay of the browser deck does not answer, a browser on a machine of the fleet that was let in before leads the fleet from that machine itself (Chrome and Firefox).
- Whoever opens a terminal may choose its id (16 hex digits). Asking twice opens one terminal, and it can be looked at before the answer is there, so it stands on the screen at once.
- The work of a long session opens at once. Whoever looked at one that runs in Claude Code for weeks had waited up to 20 seconds and was sent megabytes, because all of its record was read; now only
  the part that is shown is (15 ms for a session of 100,000 events), and a browser brings what came before as you go up.
- The search over everything that was ever said answers ten times as fast: 20 to 30 ms for 150,000 posts.
- A program that reads sessions over AG-UI no longer gets "something this version cannot show" for what cdeck writes down for itself.

## 0.8.0: zclaude is now cdeck

The program, its folder, its variables, its services and its extension are called cdeck. So is the repository, now
`gramini-tech/cdeck`; the old address of it leads there.

- **Fleets.** Your machines form a fleet with a name: `cdeck fleet home` on each, one yes on a machine that is in it, and six digits that both show. `cdeck fleet add <host>`
  does it over ssh. The deck over all machines rests on that now and needs no sync vault: machines that shared one have to join a fleet once. `cdeck fleet note` tells
  every main agent what it has to know about a machine. `cdeck machines remove` takes a machine out of the fleet.
- **A sealed copy of the fleet lies in your Google Drive, if you want one**: `cdeck fleet drive`. With it any machine can renew a sign-in while the others are off, and `cdeck fleet pick` brings a new machine into
  the fleet when none of the others is left. cdeck sees a folder of its own there and nothing else of your Drive. When Drive is full or refuses, the machine that leads goes on renewing by itself.
- **A fleet can be reached from a browser away from home**, through the browser deck, a hosted page that is in development and not part of this repository. What goes through it is sealed between
  the browser and your machine, and a browser that was never there gives the six digits of your authenticator app once (`cdeck fleet code`); `cdeck fleet browsers` lists those that were let in and
  puts one out. Machines that cannot reach each other use the same way.
- **`cdeck resume` goes into any session of any machine.** It lists them all, this folder's first, and narrows the list as you type; `cdeck resume parser` goes
  straight to the one that works on that. `/resume` inside a session does the same, where it had known the sessions of its own machine only. It takes the place of `cdeck attach`.
- **A terminal on any machine, and a way for agents to get `sudo` done.** The browser deck opens [your own shell](docs/terminals.md) on every machine of the fleet, and it goes on when you close the page or cdeck
  is updated. When an agent of Native wants to run something with `sudo`, you get a question with the whole command and the files that it names; you run it with your password, change it or refuse, and
  the agent hears how it ended. In a terminal the same question hands your window to the command. `!sudo …` works there now, and `/terminal` opens a shell on the session's machine.
- **A session can begin anywhere.** It can work in a project that you have, in one that is fetched by its address, in a new folder that the machine makes and puts under git, with a new repository on GitHub if you
  want one, or in no project at all: for a question, a plan, a text or something to do on a machine it gets a folder of its own. What looks like a key stays out of the first check-in, and you are
  told what did. `GET folder?at=` says what a folder is before anything is made; `POST sessions` and `POST start` take `ground` in place of `cwd` and `from`.
- **A session moves to another machine**, in the middle of its work: `cdeck move 3f2a --to lab`. The commits that are not pushed and everything that is not committed go along and lie there as they did here,
  new and deleted files too; what git ignores stays, and is named. A folder there that has work of its own is left alone, and the session gets one beside it. When the other machine does not take it, the session goes on
  where it was.
- **Programs that speak AG-UI see more of a session**: a call while it is written, the step that is worked on, children with their results and failures, and the tokens of each run by model. A program
  can send the list back with other words, another order, new or dropped items, and the session takes that over; what it could not use, it names in `cdeck.left_out`.
- **Each machine says what is wrong with it**: memory or disk nearly used up (also a disk that will be full within three days at yesterday's pace), programs that agents
  looked for and did not find, an older cdeck than the others have, and what it could not bring in step with the fleet. Every session shows what it has cost at list price,
  its children counted in; for that each daemon fetches the public price list of models.dev once a day.
- The items of a session's list can be said in other words and put in another order, by you and by whoever leads, until somebody works on them.
- On macOS the commands of agents can no longer open the terminal windows that you have open.
- **You are told before a sign-in ends.** Anthropic ends one about four weeks after you made it, and nothing that renews its token puts that off. VS Code says so four days ahead,
  `cdeck fleet` shows how long each has left, and `cdeck fleet sign-in` goes through those that are about to end as well. A code from Anthropic's page that it does not know in the
  first moment is given twice more; the sign-in had ended there.
- **API keys and cdeck's own sign-ins are given once for the whole fleet.** They are in the fleet's sealed store, no longer in the Keychain or in files of each
  profile, and `cdeck account logout` ends one on every machine. What you have is taken over at the first start; the old items stay where they are. Any machine can
  renew a sign-in, and never two with the same token.
- **Your accounts are the same on every machine of the fleet**, with their names, the routes, the account that sessions start on and those of folders, without a sync to
  turn on or a round to wait for. An account that gets another name keeps its folder on each machine, and a pin follows the new name.
- **So is what you give Claude Code**: settings, `CLAUDE.md`, skills, agents, hooks, commands and the memory of your projects go straight from machine to machine, seconds after
  an edit, and a deletion stays one. Two machines that changed one file before they heard of each other keep both versions. A machine that lost its files gets them back.
- **You sign in to Claude once for all your machines.** `cdeck fleet sign-in` goes through the accounts that need it, on Claude's own page. The daemon renews each login on
  every system, whichever machine is up, so the renewal schedule and the services for sync and keys are gone; they are taken off at the first start. The logins that your
  accounts have now are taken over, each once no window is open on it; until then the router leaves that account out if the fleet has no login for it.
- Claude Code finds the token of the moment in a profile and nothing that renews it. A window takes a renewed one with its next message, and works with the router off too.
- **Keys for commands and MCP servers are given once for the fleet.** `cdeck fleet key set GH_TOKEN`, or the Fleet page, gives every session's commands a variable on every
  machine, and git signs in to GitHub with that one. An MCP server that you add is on every machine, for Native, for Claude Code windows and for other agents. What Claude Code has
  for every project is put on the list once.
- An account's usage is asked for by one machine and told to the others, where each machine had asked by itself. A plan that you change is noticed with the next renewal.
- On a Mac, starting a session no longer signs out a window that is open on the same account. Claude Code deletes the file with the login when it notes the sign-in of an MCP server,
  so the login now lies in that profile's Keychain item too, and the MCP sign-ins made in a window are no longer lost when a login is renewed.
- The answer of a Claude Code session to the agent that gave it work arrives with its words. It had come back empty.
- `cdeck run --resume` shows an answer that the agent gives beside its work when it comes; it had waited for the end of the work.
- A long session opens in half the time: what did not change in its state is no longer worked out again after every event.
- The questions of a session that has ended are off every list: nobody could answer them any more, and they had stood there as waiting for you.
- **`cdeck sync` is gone**; `cdeck fleet` does its work, and the console and VS Code have the fleet in its place, with who asks to join, what each machine is for, and
  its sign-in to Google Drive. `--sso` and `--console` of `cdeck account login` are gone with Claude Code's own sign-in.
- `cdeck fleet` names who renewed each login, when, and for how long it is good, and which machine has another cdeck. `cdeck self doctor` says whether the disk under those logins is
  encrypted, whether each account's folder goes by the fleet's login, and whether the other machines are in reach.
- `cdeck stats` counts what your main agents wrote to each other and how the work ended that they handed over; for one session it adds what that one started here.
- `cdeck auto` starts on the account that the router ranks first. It had fallen back to the first one with a login, since it read a field that is no longer there.
- Linux's Secret Service and the Windows Credential Manager are no longer asked for anything, and `cdeck self doctor` says whether the fleet's store opens. Update a
  machine that has keys there with the release before this one first, or give those keys again.
- A Claude Code window that was opened before the update works on and is shown, and takes orders from the deck again once you open it anew.
- Native goes on with another account where a Claude plan cannot be used, for example on a machine without Claude Code. The turn had ended there with an error.
- CUDA works in Native's commands on Linux. The write fence had kept it from naming its threads, so no program could use a graphics card.
- A key in the variables of your shell or of Claude Code's settings (`..._KEY`, `..._TOKEN`, `..._SECRET`, `..._PASSWORD`) is masked in what a model of Native reads, as the fleet's keys were. A command
  such as `env` had shown it.
- A sign-in that is refused says why in the company's own words, and the log of the daemon keeps the reason; it named every refusal an old code.
- On Windows the folders of the fleet's keys and logins are closed to everybody but you and the system, also where cdeck is started over ssh, which had failed; folders that an
  earlier cdeck left open are closed with the next write. Work in a transcript no longer counts as an edit of a shared file there.
- `CDECK_LOG_CATEGORIES` knows every part of cdeck: what Native, the inbox and eleven others log was filed under `cli`.
- A sign-in on a Mac no longer loses the browser's answer where that came a moment after its connection.
- On Windows the browser shows how a sign-in ended, where its connection could be cut before the page was there.
- What a session on Gemini Flash costs is worked out at Google's prices of today.
- A command that you ran with `!` and a file that you attached always reach the model. What came in the instant in which Native was putting a request together went along without its output or the file.
- What another program changes in an account while the daemon takes over the fleet's news reaches the other machines too. Before, such a change or
  removal could stay on that one machine for good.
- Every machine and the doctor say when nothing new is kept at Google, and how to cure it. Before, only the machine that leads did.
- **A lead of Native can command its children, without asking their model**: run a shell command there, set tier, effort or mode, fold the
  window with a summary of the lead's, rewind, end. The command passes the child's own checks, and what came of it is the answer.
- **Main agents of your machines work together.** One of Native sees the others of the fleet and what each machine has free, writes to them, and starts a new
  one where the work fits, such as training a model on the machine with a free graphics card. Files of yours go along with the work. The deck, the Fleet page and VS Code show each card and what is free on it. It knows your machines from its first request on. A message to a machine that is asleep arrives when it is back, and
  the answer comes to whoever asked by itself. Claude Code's windows and agents over ACP can do all of it too, once they are started anew. Agents can send each other files. When a
  session that an agent started has a question, that agent has it as well as you, and the first answer counts; it can allow what it may do itself.
- Native's agents and their commands can no longer read this machine's private key or the fleet's store. The logins were hidden from them already.
- A rule such as `Read(secret.txt)` in your settings also holds for files that an agent sends along by a relative path. It had not.
- **The inbox: one live chat with all your main agents.** Everything that you and a main agent say to each other, its questions and your answers are kept there, one conversation for each
  session, on every machine of the fleet, with what is unread and what waits for you. Write to Native during a long build and it answers at once, beside the build, with how far that is. A status that you asked for stands under your question, however much the agent has
  done since. What you write or answer for a session on a machine that is off arrives once that is back, from the terminal, the console, a phone or VS Code. Nothing of it leaves the fleet. An agent can show you pictures and
  files there, keep a card up to date, and put a plan before you: you comment on passages and send it back with all of them at once, and each comment shows what became of it. A question
  names the reason for its recommendation, and an agent takes one back that has settled itself. With `cdeck fleet drive` all of
  it lies sealed in your Google Drive too, and a new machine that picks the fleet up has the whole chat. The screens for it come later;
  [docs/inbox.md](docs/inbox.md) has the calls.
- The daemon reads the daily list of models and prices as it comes in. It had held all of it at once, and then kept 52 MB; now it is 27.
- **Channels in the inbox, for what belongs to no single session.** What you say in `#all` reaches every main agent with its next request. Agents write what others need to know into `#memory`, and each new
  one begins with its titles; what you should look at when you have time goes to `#user-notes`. `#decisions`, `#papers` and `#trouble` gather your answers, the documents for your review and what stands
  still from all conversations. An agent searches the notes and decisions before it asks you again. [docs/inbox.md](docs/inbox.md#channels) says who writes and who is told.
- An agent can put a report, a document or a text before you for review as it does a plan. Work that is writing, such as a book or a speech, is a kind of its own.
- A message of yours in a group shows that it was read. It had stood there as unread for good.
- **A phone rings only when you are not at a screen.** While you type or click in cdeck on any machine, and for a minute after, nothing rings; a question that still waits then does. Each phone can
  have quiet hours, under Settings, "Phones and notices". What you have seen in the inbox since rings no more. An agent that looks at the fleet sees whether you are there.
- A session of another machine shows every event on your terminal. It had lost some where the answer came in pieces.
- A session's worker and the daemon speak over one gRPC stream, where the worker had asked again and again. After a break
  both go on where they were. Sessions that run during the update end after their step and go on from their log.
- After an update, running sessions go on with the new program by themselves, between two steps and with none done twice. They had kept the old one until they were idle.
- `cdeck machines` breaks its lines between two facts, never inside a word. Native no longer asks whether a project may work here where all it sets is how long a window gets.
- A session can be read in AG-UI 1.0, the open protocol between an agent and its front end: `GET sessions/{id}/ui`. The terminal, the console and the phone draw
  that stream, so a session reads the same on each. The terminal opens a long session at its last 5,000 events, where it had read all of it first.
- **Any program that speaks AG-UI can lead a session**: `POST sessions/{id}/ag-ui` is the standard's own call. Its messages and answers reach the session like yours from any other place,
  and a question comes with the form of its answer.
- Your machines tell each other what is new as it happens, where each had asked every other one again and again. `GET machines` also names the
  graphics cards with their free memory, the free disk, the programs that are there, and which machine leads. All machines need this version to see each other.
- Native signs in to MCP servers. `/mcp login <name>` in a session, or `cdeck setup mcp login <name>`, shows the page; the daemon keeps the login and
  renews it for every session. Until now each hosted server that wants a sign-in was closed to Native. Claude Code's own logins are not read.
- MCP servers in Native can ask you something, as a form or an address; keep prompts ready (`/mcp__server__prompt`); show things that you
  point at (`@server:address`); and give back sounds and files. `headersHelper`, `oauth`, `timeout` and servers of the `sse` kind work, and one whose
  list changes, or whose session ended, is taken up again.
- Native can ask agents that run elsewhere and speak A2A, versions 1.0 and 0.3: `/mcp add <name> <address of its card>`. Such an agent is a tool like those of
  a server; its questions reach the model or you, and a task that takes long goes on.
- `/mcp add` lists the servers that cdeck knows by name. New among them are the documentation of AWS, Cloudflare, Microsoft and OpenAI, DeepWiki, Linear, Sentry,
  Atlassian and Notion. For GitHub and GitLab it names the commands that need no server, `gh` and `glab`.
- `/mcp add devtools` gives Native Chrome's own DevTools: performance traces, heap snapshots, Lighthouse, CSS rules and log points. It runs on the JavaScript
  that VS Code carries; no Node is installed.
- The checks of commands in Native's `auto` mode go to a Claude plan with room first, as Claude Code's own always have; a helper judges only where there is none.
- Native searches the web on a Claude plan too: the plan's own program makes the search. Until now a search failed where no other account could make it.
- Where Anthropic's safeguards flag a request in Native on a Claude plan, the model that Anthropic names for it goes on, as in Claude Code, and the session says so.
  Until now the turn ended there. `switchModelsOnFlag: false` in your settings keeps it so.
- What `permissions.deny` keeps from being read is now also passed over by Native's searches, and a command that prints such a file (`cat`, `head`, `grep` and
  others) is refused. Until now only reading it was. `--deny`, `--settings` and `--mcp` of a `cdeck run` hold for the children of that session as well.
- A login that cannot be read for a moment, such as from a busy Keychain, stands as it was last read. Until now every plan counted as signed out until the next
  look, and requests failed with "no account has room for it".
- `cdeck run --on claude-code` waits for the subagents that Claude Code has at work in the background, and prints their answer. It had ended with the first turn.
- What is wanted, once Native has settled it, waits for nobody to confirm it. Where the model had named you as its judge, every change was refused until you
  answered, and a `cdeck run` ended without its work.
- cdeck reaches the web on a Linux system that has no root certificates, such as a slim container: it carries Mozilla's for that. A system that has
  its own is left with those, and so is one where `SSL_CERT_FILE` or `SSL_CERT_DIR` names them. Until now nothing could be downloaded or fetched there.
- Native moves a file without asking whether it may be deleted, where the call says both; and what a build wrote about a file (a folder with a
  `CACHEDIR.TAG`, such as Cargo's `target`) is no longer taken for a use of it.
- A check that a child of Native set for itself can be mended by it, such as one that is no command; one that it was given stays. A child
  with a role of yours keeps to that where its brief asks for something else, and whoever started it hears which role answered.
- A Claude Code session is no longer shown as at work for ever once something in its background has ended: the notice of that counted as a prompt without an answer.
- `cdeck run --result` gives Native's whole account of its work, where it had given only what was added to it after a check.
- `wait` for a command whose lines Native follows is over with the next line, such as `ready`; it had lasted as long as was asked for.
- Native spends fewer replies on its list. What is wanted may come with the work itself; a check that is a sentence is left out and named; a child that only
  answers is verified in the reply that goes on; and moving or counting data needs no paths.
- The check of Native's final message sees which files were read and what searches found, so it sends nobody back to prove what was looked up. Caches
  that a run leaves behind (`__pycache__` and the like) are no changed files.
- A child that Native cannot start is refused before your hooks hear of it: a hook that counts agents had counted those too.
- `cdeck run --trust` lets the hooks, leaves, servers and notes that a project brings along work in that session. Without it, a run in a project that you have
  not agreed to says that it goes without them; it had said nothing.
- Say "remember that ..." in Native and it is kept at once. It had taken until ten minutes after the last word.
- Many sessions opened together start within a second or two: half as many at a time as the machine has processors, where it had been two every five seconds.
- A PDF reaches a Claude model on a plan whole, also where the machine has no `pdftotext`.
- Native looks packages up in one short call (`web` with `packages`): the newest version, its licence and known faults, for npm, PyPI, crates.io, Go, Maven,
  NuGet and RubyGems. A dependency that it writes down from memory is held up with that call.
- The checks that Native makes with a small model (of commands in `auto` mode, of claims, of a goal in words, and questions of your hooks) got no answer from GLM, from
  accounts with a key and from local models: each was asked three times in vain, and a command waited some 25 seconds. They answer now, at the first try.
- A project is asked whether you trust it also when all that a plugin would start there is its language server. Until now the server just did not start.
- `/plugin add rust-analyzer-lsp` names the command that installs what rust-analyzer needs. Without the sources of the standard library it overlooked errors.
- Of long output, the lines in the middle that name an error or a failed test are now shown too.
- Native can use a browser of its own, the Chrome that you have open, and the windows of the desktop: `/mcp add browser`, `chrome` or `desktop`
  fetches a program with a fixed checksum. Nothing is fetched until a person asks. `/ios` and `/android` drive simulators and phones.
- Native can work with programs that draw a screen, such as an editor, a debugger or an installer: it reads the screen as text and types keys.
- `!command` in Native runs a command of yours, and the model hears what it printed. `@` offers the files of the project while you type, and `@file#5-10` takes some
  lines along; `/` offers the commands. New are `/recap`, `/copy`, `/init`, `/simplify`, `/security-review` and `/code-review`, and `/compact` takes what to keep.
- `cdeck run` goes on with the last session of a folder (`--continue`), gives an answer that a program can read (`--schema`, `--result`), and takes for one
  session a role, words of yours, leaves and refusals, settings, servers and a number of replies.
- `language`, `outputStyle` and your own styles, `claudeMdExcludes`, `skillOverrides`, `allowedMcpServers`, `deniedMcpServers`, the time limits of commands and
  servers, `askUserQuestionTimeout` and the settings files of whoever manages a machine count in Native.
- `look` reads PDFs by their pages and notebooks by their cells, and `edit` changes a notebook's cells.
- Plugins with a language server, such as `rust-analyzer-lsp` and `gopls-lsp`, work in Native. A search says which function or type its lines are in, and an edit
  which new errors the file has. One server serves all sessions of a project on a machine.
- Native wakes itself in a rhythm: every five minutes, or by a crontab line in your local time, for a month and also after a restart. `/loop` is
  built on it. It can follow a command and hear each line that it prints, and send a line to your phone. A prompt may call up several skills at once.
- Skills and roles have in Native all that their heads ask for: tools that need no leave or are refused, model and effort, named arguments, hooks, a
  child that does the work, commands whose output goes into the text; for a role also skills to begin with, servers, a number of replies and notes that it keeps.
  Until now Native read the text and passed over the rest. `$0` is the first argument, as in Claude Code; it had been `$1`.
- `/add-dir` and `cdeck run --add-dir` give a session another folder with its skills and roles; `/cd` goes on with a conversation elsewhere. `agent`,
  `autoMode`, `attribution`, `disableSkillShellExecution` and `maxTurns` count in Native.
- Hooks in Native can be an address, a tool of a server, or a question to a small model or agent, beside a command. They hear of fifteen more
  moments, among them a refused call, a folded conversation, a changed file or setting, an item of the list, a server's question and a change of model. `async`,
  `asyncRewake`, `once`, `onFailure`, `updatedToolOutput` and `CLAUDE_ENV_FILE` count. One may take ten minutes unless it says otherwise; it was one.
- The page takes images and PDFs along with what you say, also from a phone: choose, paste or drop them. Until now only editors could. A PDF
  reaches Claude Code sessions and ACP agents as a PDF; an ACP agent gets the kinds of file that it says it takes when it starts.
- An agent can hand you files: a report, a picture, or a page with everything in it, which opens on every device that is signed in to the deck. A page of
  that kind is locked in: it reaches no network and nothing of the deck.
- Native fetches, updates, switches and sets up plugins without Claude Code: `/plugin` in a session, `cdeck setup plugin` in a terminal. They come from a
  marketplace, a repository, npm, a zip or a folder, and you see what one runs before it does. Servers of a plugin whose `.mcp.json` has no
  `mcpServers` around them had been passed over without a word; they count now, and so do parts that a manifest names elsewhere.
- `cdeck setup mcp list|add|remove|login|logout` and `/mcp login|logout|reconnect|enable|disable` manage them, without Claude Code.
- Plan mode in Native is the plan skill: it begins by itself and holds the agent to its phases. Each plan needs a thesis on why it
  works, with the most that it can bring worked out from real figures, and a fresh reader who tries to bring the whole plan down. One that falls is
  not built; it comes back with other ways to the same goal.
- Plans are files in the project's `plans/` and part of the repository, unless it ignores that folder. Each has a record of what you said and what it
  changed; code compares it with the log. Native commits a plan when you agree to it, and no agent deletes one without your yes.
- Native keeps one list for each session, and the lead's holds those of its children too. An item has a priority from 0 to 9, one
  of sixteen kinds of work, the words of yours that it answers, a check, a time and the items it needs. It is new, in progress, blocked, idle, timed
  out, errored, orphaned, complete, verified, cancelled or reassigned; code allows only the changes in the table of `docs/tasks.md`, and each is
  in the log with its time, author and reason. 0 stops everything else, also at the children, without a request. What
  waits rises with time, unless it is blocked.
- An item begins with the first call that works on it and is verified by its check; the model says neither. A later edit runs the checks beside it
  again before the turn ends, and a turn does not end while something is ready. Of 88 failed runs of seven harnesses that we read, all 88 had
  said that they were done, and 47 had missed something that the request states: the points of a request that no item quotes are now named.
- Native can put a question about the code to a small model: `ask` in `look`. The small model searches in a conversation of its own and names
  places; code shows their lines with the imports and 15 lines around. In a trial on 24 public tasks it named 78% of the places that the
  published solution changes, for 1.6 cents and in 42 seconds each. What it misses, Native still has to search for.
- A wake whose turn only looked is asked once for a command that can look in its place, at the same interval and without a model.
- A usage window that has reset since it was last read shows as empty in the terminal, the console and VS Code. An account whose week is used up
  is not asked again before the week ends, and went on showing the last five-hour figure of days ago. The ranking had this right.
- A window that you set for a model in `modelSettings` holds for that model and its dated ids only. That of `claude-opus-5` was taken for
  every later version too, and stood above the window that a project asked for.
- The check of a final message's claims is asked of a model only where something in the turn was not shown by a command.
- A child whose worker hangs is idle after 10 minutes also where it had not begun yet, or hangs with a command open; its worker says every
  20 seconds that a command runs, so a long build is not taken for that. One that waits for what nobody works at is idle too, and its lead is told once.
- Native tells a strong model less. A session at T1 or T2 gets the tools, the user's rules and what to do where a request can be read in two ways; how to
  go about the work, the demand to list every point and the reminders are for T3 and below. On six benchmark tasks with one strong model, Native had
  written 91,000 characters a run where a plain loop wrote 41,000: three times the tests, a list of what it did, and more prose.
- The text for a strong model is cut to about 260 words, a little over half of what it was. Four versions of it, run on six benchmark tasks up to the first change,
  cost 11,200 tokens of thinking a run with two lines, 12,300 and 12,900 with either half of the earlier text, and 16,800 with all of it.
- What a rule holds until you allow it is told to the model first, with the reason, and you are asked only when it makes the same call again. Two unattended
  benchmark runs had stopped with a question about build output that they were tidying away.
- Text that a command only writes to a file is no longer taken for a command that deletes a data store or reads a login. A script that imports
  `sqlite3` and holds a test for `drop table` had stopped an unattended run with a question. What `redis-cli` is given in a heredoc is now read.
- `opus`, `sonnet`, `haiku` and `fable` mean the newest model of that name in cdeck's catalogue, in every session on a Claude plan. Claude Code
  takes the word for the newest one that its own version knows, so a machine with an older program worked with an older model and nobody was told.
  A model that you name in `ANTHROPIC_DEFAULT_OPUS_MODEL` or its like stays.
- The tag behind a field of a Go struct is no longer called a value that wants a name. The language allows none there, and a benchmark run that did as
  it was told moved the field into a type of its own, which broke whoever builds the struct.
- Fewer refusals, which cost a reply each and 7% of the price of eleven benchmark runs. The check of an item may be the whole suite, since it runs
  when the item is done. A suite whose last run took under a minute may run again. A named package of a Go module is not every test there is. A commit
  that was held for something that may have its reason goes through when it is made again, as the message had always said.
- Native thinks at high effort at T1 and T2 where neither you nor your settings say how hard. It had been the provider's default, which is medium for the newest
  Opus. A child that plans, reviews, analyses or settles what is wanted thinks at high where its lead names no effort.
- A child that codes starts on the same class of model as its lead (T2) at medium effort. It had started at T3, which at the effort that it needs costs, by
  published figures, as much as the stronger one at low and does no better. A starting model that you set for a kind stays.
- Native puts new behaviour where today's callers already call it, and its tests into the project's test file for that code. Two benchmark runs had failed
  only because a new test file of theirs used the same names as the grader's, and others because they wrote a new class beside the one in use.
- Two scripts of the same name in two folders are two checks. `b/test.sh` was not run where `a/test.sh` had just passed.
- A turn of Native ends sooner. Two questions at its end are gone: which points of the request no item quotes, and which cases no check has
  tried. In twelve benchmark runs, graded as their code stood at the first "done" and again at the end, neither turned a failure into a pass.
- A check that still fails when the turn would end is no longer put on the list. A small model looks whether the last message says that it fails,
  and Native is sent back only where it does not. The item was mostly about a command that could not pass on that machine.
- The check of an item is run again as it was written. Runs of spaces in it were squeezed into one, so a check with a pattern in it failed at the
  end of a turn, and finished items were called undone.
- A check that Native ran into `| tail` or `| grep` and that passed is not run again before the turn ends. One that takes 18 minutes had been.
- A check that is stopped at its 15 minutes is no longer called failed: Native is told that nobody knows whether it passes, and to make it faster.
- `check; echo done` no longer shows that an item is done, and neither does a search as the check that finds nothing.
- `cdeck self install` adds no second PATH line to a shell profile that has the one of the shims.
- A link or a path under your home directory that was synced from Windows points to the same place on the other machines. It had arrived there
  as `C:\Users\…`, so a skill that is linked from another folder was gone on every one of them.
- Research, exploration, planning and review are done with what was read and where, in words; they no longer need a command as evidence.
- What waits for another item can no longer be put on hold for the same reason. The hold did not end with the wait, and a child gave its item back.
- What a lead says of a child's item is answered with how the item stands after it, no longer as it stood before. The item of a stopped child that
  cannot answer comes off the list at once; before, `cancel` was answered with "ok" and changed nothing.
- An item that only you can release ("once I say go") is done with your words as evidence, looked up in the log.
- A child is held to what it changed itself: files that a sibling wrote while its command ran are no longer put down to it.
- A Z.ai account whose window is used up is no longer offered small work, which it refused once a minute until its reset; and the check
  of an answer's claims goes to the next account at once instead of waiting for a throttled one. Both together had cost 20 seconds at
  the end of every third turn.
- A child's changes reach its lead by themselves, and the lead gives it items, takes them back and hands them to another. The kind chooses account and
  model; the Roles page and `roles.json` set both for each kind. `task` takes `kind`, `item` and `within`; `coding`, `researcher`, `documentation` and `reader` are
  no longer names for a `role` there.
- What was said to be done and is found wanting is begun anew. A child does that in a clean window, thinks harder, and is told to doubt first how it
  read the request; the next attempt goes to a stronger model where it may have one. After the third, or the last model, the lead decides.
- A lead can say how hard a child is to think about an item (`effort`), beside its time. A child that finds more in it than its brief says gets
  one level more and twice the time by itself, once (`more` in `set`), if it names the file or the output that shows it; so does one whose check has failed three times.
- Each of the sixteen kinds of work has a short text on how it is done well, told in front of the work: a debugger sees the fault first and
  changes nothing where it finds none, a reviewer reports only what has an input that shows it.
- Three kinds are for work around the code. `product` settles what is wanted, `analysis` reads figures of use, quality and speed for a decision, and
  `marketing` has everything that customers read, in any language, with how it looks. `data` is moving or changing it.
- A file that a program writes is known by its own first lines too (`Code generated … DO NOT EDIT`, `@generated`), and no rule on writing holds it
  up. In a benchmark a commit had waited for a person because a parser generator repeats its numbers.
- Stopping a session whose lead waits for its children is recorded as a stop also where the stop comes while it reads its log. It could be
  recorded as done.
- Product goes first. Before Native changes code for a new request, its first item settles the outcome, the scope, what counts as success, the user stories, the
  journeys and the approach; for a small request that is one short text in the same reply. What builds waits for it by the same rules as for any other
  item, children are told what was settled, and a verdict against it holds the rest again. A question that changes nothing needs none of it.
  `disable = ["product"]` in `.cdeck/guard.toml` turns it off for a project.
- A change of files that was refused is not written a second time: `edit` with only `again: true` makes it as it stood. Up to the first change,
  Native had written between a fifth and two fifths of its text twice or three times, each time because product came after the change.
  Product can now be put on the list and settled in one step, and counts first in its reply.
- cdeck records the right time also where the machine's clock is wrong. When the daemon or a session starts, every hour, and after a sleep or a change of
  the clock, it asks public time servers how far the clock is off, and adds that to whatever it records, sends or compares. It never sets the clock. Two servers
  have to agree. Everything is kept in UTC; your own time zone is only for what you see. `cdeck router status` and the overview say how the clock
  stands; `CDECK_TIME_SERVERS` names other servers, or `off`.
- An edit of a synced file on a machine whose clock is behind reaches the others. It had been taken for older than what it changed, and was dropped.
- What you say to a session that waits for its children is answered at once. When it came in the moment in which the session looked at its log, it stayed there until
  a child answered, and could be put down as answered by the end of the turn.
- On Windows a synced link to a folder that came after the link opens now. It had been made as a link to a file.
- An item has a latest status: a few words by whoever works on it, shown with its age on the deck, in the panel and to its lead. No child
  gives an item back without one, a turn that ends with work in hand leaves one, and whoever goes on with the item starts from it.
- The list lies on the disk beside the log. Every 5 minutes the daemon looks round once, asks no model, and starts a lead again whose process ended in the middle of
  its work.
- `/list` shows it on every surface, `/list a/i3` the history of an item, the console has it on the session's page, and
  `cdeck run --within 8h` gives a request a time. `cdeck stats` counts passed checks by kind of work, with the usual time of each.
- `cdeck self install` moves a machine from 0.7.0: `~/.zclaude` becomes `~/.cdeck` by one rename and stays as a link, so
  every profile keeps its login and an open session goes on. Services, the renewal schedule, shims, secrets, the MCP
  entry and the VS Code item move to the new name. Over SSH, where the Keychain is shut, the services move the secrets
  when they start. An interrupted move is finished by running it again. An open editor
  window gets the new item at once and its Claude Code sessions go on; the old item leaves at the window's next reload.
- On Windows, where a folder in use cannot be renamed, `~/.zclaude` keeps its place and `~/.cdeck` is the link. `cdeck self
  uninstall` removes both names.
- Nothing needs Node any more, neither the program nor its development. The Node version that stood in `legacy/` is gone
  from the tree (tag `node-0.6.7` has it), and with it the `cdeck api` verbs that its extension spoke. A machine that
  still runs it moves with the installer, which removes the old command and its app.
- `cdeck sync add <host>` joins a machine that you reach over SSH, from here: its Google sign-in opens in this browser, its
  request is approved when its code matches, and its Claude accounts are signed in next. A machine that syncs already
  goes straight to its accounts.
- A machine that joins takes over the vault's profiles whole: name, limits, lock, and what each shares. Up to now the
  first one stopped the round with "Rename needs the current name and the new one", and a field taken away on one
  machine stayed on the others. A model server that is out of reach at that moment no longer stops it either. A profile
  that has to make room for one of the vault's is renamed as announced.
- A machine that joins reads its skills, rules and hooks from the vault eight files at a time; one by one, a few hundred
  took many minutes, and every other round waited.
- The daemon renews your Claude logins every hour by itself. Up to now only a job of the system's did, which nothing
  installed on a machine that had joined, so its logins ran out after eight hours without a session. A run missed in
  sleep or without a network is made up for within five minutes.
- The tools of a request are written for OpenAI, Gemini and compatible servers by one translator. An empty list of tools
  is left out, and a tool that a provider cannot run is refused in the same words everywhere.
- Native no longer asks before `pkill` where nothing foreign can be hit: a process that has already ended, and the
  children of what the same command started. With nobody there to answer, such a question ended the work.
- `cdeck setup wsl` needs nothing typed into Linux first: it installs Debian where no distribution is there, makes your
  account in one that only root has opened, and leaves Windows an eighth of the processors, a quarter of the memory and
  a share of the drive. WSL gives each distribution a disk of a terabyte whatever the drive holds, and Windows stops
  when its drive is full. The daemon in there listens on port 34318: Windows passes 34317 on to Linux, and the one in
  Linux answered in place of Windows' own. An installer that leaves no cdeck there is an error with its reason.
- A session in a container gets the programs that your hooks name elsewhere in your home. Up to now such a hook failed in
  there, and as a guard it refused every call. A hook whose program is not on the machine at all is named once at the
  start and left out; one that goes away later still refuses.
- Native calls a new name unused only where git could count its uses. In a folder without git every new name was called
  so. From a folder below the top of a repository, uses anywhere in it count.
- The check of a turn's last message is told that a command still runs in the background, which it took for a success, and
  which pages were opened and what was asked.
- `cdeck run` returns when the work is over. It came back at the end of the first turn, even where that turn had only
  handed work to members or set a wake, and in a container that end took them with it.
- Native reads a list that a model sent as text also where the text was not closed or its line breaks were not escaped, and
  says so. In 72 recorded runs 38 calls came like that, most of them edits whose whole text was then written a second time.
  An `edit` takes `seconds` for the command that checks it, a command that took ten seconds or more says how long, and an
  image is sent with its name.
- Native waits for nothing on a thread. A command, a hook, an MCP server, a web page, a question and a member's answer are
  awaited side by side, and a stop reaches each of them at once, also one that comes before the command has begun. The
  sessions' processes, the daemon that looks after them and the other harnesses that it speaks to work the same way.
  The log is no exception: a line is written at once, and the disk is waited for, off the threads that serve, before
  anything follows from what the line says. The compiler holds that order, a lint in the commit hook finds a wait that
  would hold a thread, and a build for tests stops at a long read or a program run where others need the thread.
- Native's own text holds the rules of good work in a few lines: the request's exact words, which reading counts where
  there are two, neighbours read first, public names kept, a few short tests in the request's words. They were told in up to ten pieces of 2,000 tokens each when their subject came up;
  now only those of special subjects (data, security, hardware and the like) are.
- Native reads its own change before a commit and at the end of a turn, for what an agent leaves behind: a comment that
  tells the change or says the code again, a value written several times, a machine's own path, an option or a document
  that nobody asked for, code copied or used by nothing, an error dropped, a check switched off, a debugging line, tests
  that differ only in their values, a secret, and wording that no person would write. What is certain has to be put right.
  What may be meant is said once, and what stays is on the list for you. Of 6,698 commits by people to well-known projects
  before 2021, 4.7% have anything against them.
- `cdeck slop` shows the same for any repository: `cdeck slop` for what is not committed, `staged`, a commit or a range,
  `--for "<request>"` for what was asked, `--json`, and `cdeck slop message <file>` for a commit message. It ends with 1
  only for what has to go. This repository's own commit hook asks it.
- A file that a change makes larger than 1 MiB or longer than 1,600 lines is told of once;
  `.cdeck/staged_check.toml` sets other limits.
- A project can say how a turn ends: `at_turn_end = "commit"` or `"push"` below `[git]` in `.cdeck/project.toml` sends
  Native back once for its own changes that git does not have, and `"report"` tells you what is left. Unset, nothing is
  asked.
- A session starts with `tmp/HANDOVER.md`, where a project keeps one, as claims that it has to check, and with what was
  over its ceiling when the disk was measured last.
- The rules that hold in every project are part of the program and need no Python: no force push, no branch, history or
  work thrown away without your word, no hosted build service, no second build folder and no build on a full disk, nothing
  from a confidential folder sent out, no guard lifted by the agent, a whole suite only at its time. They hold with
  `CDECK_OPINIONS=off` too. No Python ships as a hook any more, and none is looked for when a session starts.
  `.cdeck/guard.toml`, `space.toml` and `test_scope.toml` set them for a project, and your own hooks
  in any language run beside them as before.
- Native runs every test there is once, when what was asked is built, and knows that by its log. A model had to put down a
  marker file and a list of its own for it, which cost six and more requests in a job. A line that was held back and is sent
  again runs. With `.cdeck/test_scope.toml`, or with that guard in your own settings, the guard decides as before.
- A test that was there before the work began is compared with what is left of it by its name. Up to now another test of the
  file that asserted something alike hid the change, and a new name was no change at all.
- Checks that a turn leaves failing are one item on the list, with the last line of each tool, where each spelling of the
  same check was an item of its own.
- A goal set in words is looked at by a stronger model when the smallest does not answer in time.
- Native is told that its background commands end with the session, and how a server stays up afterwards.
- Native is told when an edit takes away a public name of a Python, JavaScript, TypeScript, Go or Rust file that the
  request does not mention, and once more at the end where its message has no word of it.
- What you ask for opens the guard that waits for your word: with "work in a new branch" Native makes one. Your hooks get
  `owner_asked` with a command that is about branches. Native can no longer lift a guard in `.cdeck/guard.toml` itself.
- Native's `list` closes several items in one call, knows a command by its beginning, and lowers a claim that goes beyond
  what ran. A list that a model sends as its text is read as the list.
- A project without a remote no longer sends a session back to push.
- A session finds the programs that the terminal it was started in finds. A login shell that sets its own search path, as
  in many containers, hid them, and `claude` was "not found" there.
- What is typed or sent to a command before it is up reaches it. On a busy machine Native's first words to `claude` were
  lost, and it waited five minutes for an answer.
- `rust/bench/swe/` runs Native on the tasks of public benchmarks through Harbor. The container holds no credential and
  has no network: its model requests leave through a socket of the host's daemon.
- On Windows the daemon knows its user's home folder. Windows starts it without `HOME`, so a new profile was refused with
  "Access is denied". A profile that could not be made leaves no folder behind.
- On Windows the background sync that a join starts is registered without administrator's rights, and a background job
  that the system refuses is reported with its reason. It was said to run.
- An account that two logins share is read by the one that still serves. A default login that had run out hid the
  usage of the profile signed in to the same account.
- A Windows machine can join over SSH. Windows opens its Credential Manager to nobody signed in that way, so sync then
  keeps its sign-in and its keys in `~/.cdeck/sync/secrets.json`, a file in the user's own folder.
- A question to you stands at the end of the conversation on the team's page, at its full height, with what led to it
  above. Each option is a card, several questions are numbered, and the button that sends them stays in sight and counts
  what is still open. What you filled in survives a page that is loaded again. The log then tells what was chosen in one
  line a question.
- A question, its options and a plan are drawn as they were written: bold, code, lists and tables, with an option's
  preview under it. A paragraph that was wrapped by hand flows, and a line that was ended on purpose stays one. VS Code's
  message says only the sentence that asks.
- Native repeats fewer checks. Linters and type checkers of one reply run at the same time. A check that passed is
  answered from the log while nothing has changed since; asked for once more, it runs. When checks ran again though no
  file in their folder had changed, the result says so.
- Native does not send the same lines of a file twice into one conversation: a read of what stands there already, and is
  the same, says where it is. Asked for once more, it is sent.
- On Windows, Native told every session in a folder under your home folder your own instructions twice, and never read an
  `AGENTS.md` there: the setup in `~/.claude` counted as a project's. It no longer does, on any system.
- When a Native conversation is folded up, the model's own words stay as it wrote them, in order, with a line for each
  command, edit and child and the number that opens its output. Up to now a summary stood for all of that, and what had
  been tried and ruled out was the first thing to get lost.
- A child of a Native session can be given a `check`, a command that has to succeed. The harness runs it when the child
  says that it is done, sends the child back up to two times when it fails, and tells the parent how it ended.
- The router chooses the model of a Native session's child. With a `check` it starts where such work has passed its check
  at the least cost on this machine; without one, at its role's own strength; never above its parent. A child whose check
  fails twice goes on in the same session with the next stronger model. `cdeck stats` shows how the checks have ended.
- When several children have changed files, their parent runs something on the whole before it ends its turn.
- Native looks things up before it goes by memory: versions, flags, limits, prices and errors of what lies outside the
  project. A second call that a tool does not know, a dependency at a remembered version and an address that stands
  nowhere in the session are sent back to be looked up. A search that could not be made says so; it read like one that
  found nothing.
- Native has the commands you know from Claude Code, answered at once and without a model, in the terminal, the console,
  VS Code and editors alike: `/help` lists them. New are `/btw`, `/goal`, `/context`, `/usage`, `/status`, `/agents`,
  `/tasks`, `/diff`, `/fork`, `/rename`, `/export`, `/permissions`, `/hooks`, `/memory`, `/skills` and `/mcp`.
- `/goal <what is to be so>` keeps a session at work until it is so. What was run decides that; the model's own word does
  not. `/goal check <command>` leaves it to a command.
- Two children never work on the same path at one time, and their parent leaves those files alone until they have
  answered. A child that changes files gets your own words along with its brief, so a limit that the brief left out
  holds for it too. When you say something while children are at work, their parent is told which of them have not
  heard it.
- A `grep -r` that Native runs leaves out `.git`, `.venv` and `node_modules` unless it names them: in a project with its
  packages installed one such search took two minutes.
- An agent that answers and ends at once is no longer told as broken off in the middle of its turn.
- What a child of a Native session cannot decide reaches the session that started it as well as you, and either may answer;
  a permission and a secret stay yours. Its answer ends with what it chose alone and what it still asks.
- A child of a Native session works on an account that holds its role, once roles are given out and the mode is balance;
  it always used its parent's. A team's card and page name the account that answered last.
- An answer from an open page reaches the team also after the daemon has restarted, as it does at every update. The
  page's sign-in used to end with the daemon, so the click sent nothing and said so in small print.
- What you allow from the deck, the phone or VS Code also goes through where Claude Code takes no answer but the one in
  its own window: changes under `.git` and `.claude`, and the file of a plan, which made plan mode stand still. cdeck
  presses "Yes" there on the question that names that file or command. A question that Claude Code tells nobody of comes
  to the deck in the window's own words.
- A permission to change a file shows the file's new text or the lines that change, with its path from the project's
  folder; a plan starts on "Go ahead".
- Claude Code no longer says that a cdeck hook did not answer in time after a window with a very long session is loaded
  again. Hooks are answered at once, however long the history is that cdeck is still reading.
- A team is named by what you wrote; the file that was open or the lines that were marked in the editor used to come first.
- A turn of Claude Code without a window ends when it ends; it could be shown as working for four more seconds.
- A team's page opens at the end of its history and reads what came before as you scroll up. A session of 100,000 events
  used to take seconds and hundreds of thousands of page elements.
- A permission that Claude Code asks for shows its command once, and a grant that lasts names the folder or rule that it is
  for.
- On Windows a sign-in page opens with its whole address; the terminal used to cut it at the first `&`. A machine that
  waits to join goes on as soon as it is approved, and the recovery passphrase is no longer shown as it is typed.
- A `cdeck` started inside a session of a profile from before the move no longer takes that profile's folder for
  `~/.claude`, whose files the profiles share.
- Native stops its own programs by a pattern that ends in `$` without asking you first.
- Native deletes a tool's own cache, such as `tsconfig.tsbuildinfo`, without asking because a document names it.
- The check of Native's last message against its commands answers in seconds: it asks for little thought, has room to
  finish, and passes over a claim whose proof was only cut from what the check is shown.
- After a hook or a check sends Native back, its account of the work is kept, and what it says next is added to it. It
  no longer writes the whole account a second and a third time.
- Native is told when an edit takes out or rewrites what a test asserted before the work began, also where no test was
  red; assertions of Python's `unittest` count now.
- `cdeck self restore-home` gives the machine back to 0.7.0. Accounts of a kind that 0.7.0 does not know, which it would
  delete, are set aside and come back with the next move.
- For this one release the daemon also reads the variables, headers and paths that a session opened by 0.7.0 sends.
- 0.7.0's `self update` refuses this version, because the binary answers with another name. Use the installer once.
- `cdeck run "<prompt>"` does a piece of work without a screen, with Native, cdeck's own harness. The session belongs to
  the daemon and has its own process: it goes on when the terminal closes or the daemon restarts, and
  `cdeck run --resume <id>` goes on with it. `--json` prints its events. The exit code is 0 when done, 1 when failed, 3
  when a question waits for an answer and 130 when stopped.
- `cdeck run --on claude-code` gives the prompt to your own Claude Code instead, as it is installed, with your settings
  and hooks. Its permission requests, questions and plans arrive in the session like Native's and can be answered from
  anywhere; a turn whose process died goes on in the same Claude Code session.
- `cdeck run --effort low|medium|high|xhigh|max` and `--mode plan|ask|edits|auto|bypass` set how hard the model thinks and
  what it may do unasked. With `--resume`, they and `--tier` change a session that is open, on Native as on Claude Code,
  from its next request on. A session that moves to another harness keeps all three.
- **One deck over all your machines.** Those that share a sync vault find each other on any network that connects them.
  Each shows the sessions and open questions of all, in the console, the terminal and VS Code, and a session of another
  machine is read, answered, steered, started and stopped from here. The lines are encrypted and each end knows the
  other's key; a machine that cannot be dialled dials out itself. What cannot be reached is shown with its age.
- A sync round reads the vault's list of files in a tenth of the requests: a round with nothing to do took 27 s with 2,000
  files. `cdeck sync now` waits for a round that is running and names the machines it is in step with; it counted itself. A
  slow answer is no longer called a missing daemon.
- `cdeck machines` lists them with their load, free memory and what waits there, `cdeck attach <machine>/<session>` opens
  one of their sessions, and `cdeck machines remove` takes a lost machine out for good.
- **A new team on any machine.** The deck, the VS Code list and `cdeck run --at <machine>|any` start one where you choose
  or where there is the most room. A missing project is cloned from its remote, and what was not pushed is named. A
  machine takes one team for every 4 GB of memory and starts two at a time; the rest are queued and keep what they were
  told. `cdeck run --resume <machine>/<session>` goes on with one from here.
- **The deck on a phone.** `cdeck setup phone` gives it an address with `https`, through Tailscale or a proxy of yours,
  and shows a code that signs one device in. It installs like an app and tells you, also while it is closed, when a
  question waits, a team failed or, if you want, one has finished. Notices are encrypted for that one browser. Settings
  lists the devices and signs them out.
- Whole test suites and full builds of Native sessions run one at a time on a machine; `heavy = ["..."]` in
  `.cdeck/project.toml` adds commands.
- A project's sessions work in a podman container when its `.cdeck/project.toml` has a `[box]`: built from the project's
  own recipe, with the machine's GPU, USB and other devices, all of its memory and processors or a part of them, and a
  home folder that stays. A machine adds to it in a file of its own. `cdeck box` says what a project's sessions get and
  tries it out, `cdeck box sh` opens it, and `--in none` works without it. No login or token goes in; a Claude plan is
  used through Anthropic's program outside.
- `cdeck run --in <image>` works in a container of that image, which is fetched when it is not here and its name says
  from where. One without certificates is lent the machine's. On Linux it has no network and reaches models through the
  daemon; on macOS the network stays open. `containers/Containerfile` makes an image that also runs on its own, and a
  second one with Claude Code in it. Neither holds a login.
- An account of any of 322 providers: the table is made from models.dev, and where a gateway has its models on different
  APIs each goes to its own. An address that is pasted finds the provider it names, and a pasted key is never said back.
- A Google AI Ultra plan serves native sessions, under a client id of your own (`CDECK_GOOGLE_AI_CLIENT_ID`). Google reads
  what it is sent there, so the first sign-in asks for a yes, and another account's sessions never send it code. Signing
  out tells Google too.
- `/plan`, `/review`, `/finish`, `/incident`, `/retro`, `/handover`, `/patent` and `/where` are built in, with 342 working
  rules, four rule packs and the guards that hold them. A rule is told when its subject comes up. A skill of the same
  name in your folder or the project takes its place, and a guard that your settings already run is not run twice.
- A search that finds nothing at the end of a command is an answer: `grep "^not ok" log` ends with 1 when all is well, and
  no longer counts as a failure that has to be repaired. The code is still shown.
- A reply may take as long as it takes: the router's limit of ten minutes is now for a provider that sends nothing
  (`limits.upstreamTimeoutMs`). Until now it ended every reply after ten minutes, also one that was still arriving. A reply
  that breaks off is counted by its text, where it was written down as nothing.
- A model reads code as it is: names such as `applicationContext.getBeanFactory` and the `Bearer first-account` of a test
  were taken for tokens and shown as stars, which it then wrote back. Real tokens stay hidden, and stars that stand for one
  are never written into its file.
- A model that runs off into blanks in the middle of a call is stopped after a thousand of them, and arguments that cannot
  be read are not carried along whole.
- Native reads what Claude Code reads: `CLAUDE.md` files with their imports, rules, memory index, skills, commands,
  plugins, settings and MCP servers, plus `AGENTS.md` and a project's own `.cdeck/rules` and `.cdeck/memory`. What
  changes while a session is open is told to the model once and never rewrites what is cached.
- Native's replies may be as long as `CLAUDE_CODE_MAX_OUTPUT_TOKENS` in your settings says, within what the model and the
  window allow.
- A question that Native waits on outlives its process: after a crash or a restart it is still on the deck, and its
  answer goes to the call that asked. A stop counts from the moment something was asked for, also when the process has
  only just started.
- An account that was just added takes the next prompt, with its real context window. Its models used to be read when the
  daemon started and every six hours, so a new account could be refused until then.
- The router never sends another company's key to Anthropic. A session on such an account that the router had not heard of
  yet had its key passed on as if it were a Claude login.
- Native has nine tools: `look` (many reads and searches in one call), `edit` (many changes, all or none, and a check to
  run after them), `shell`, `web`, `list` (what you asked for, closed with the call that proves it), `more` (MCP tools
  and skills by search), `ask`, `task` and `later`. Long output is kept under a number such as #12, which can be read in
  parts or given to a command as its input. Scripts call the tools as `z <tool>`.
- `task` starts a child: a session of its own with an outcome, the evidence wanted back, a tier and the paths that it may
  change. Up to eight work at once, and the first on a model goes ahead so that the others find its prefix cached. Its
  answer begins with what its log shows that it did. A child cannot commit, and an eleventh for one thing you asked waits
  for your word. Roles are read from `agents/*.md`; `reader` is built in and is heard only for what it can quote.
- `later` wakes a session at a time, or when a command that it names succeeds; until then no model is asked. `/loop` runs
  on it. What was missed while the machine slept comes once. Stop calls wakes off and stops the children.
- Room that comes back within two minutes is waited for inside the request, so that a team or a child that met a full
  account goes on where it was. For later room the turn ends and says when it goes on.
- Work that no account has room for goes on by itself when one may have it again. The session says at what time, and Stop
  calls it off.
- A session can go back to an earlier prompt. The files that edits and commands changed since then go back with it,
  except where somebody else changed them; those are named.
- A conversation is folded up only when the next request would not fit, at the window of the model or the
  `autoCompactWindow` of your settings. What you said stays word for word.
- A conversation that moves from GLM or Gemini to Claude goes on: thinking and MCP calls that Anthropic did not write are
  taken out of the request, where it used to answer every later turn with "Invalid `signature` in `thinking` block".
- Native asks before what needs your word. The modes are those of Claude Code (plan, ask, edits, auto, bypass); your
  `allow`, `ask` and `deny` rules and your hooks are read from the same settings and count the same way. What a project
  brings along (hooks, MCP servers, rules that loosen) waits until you have said yes to it once.
- On macOS and Linux a command can write only in the project, in folders you declared, in temporary folders and in the
  caches of tools, and cannot read where logins are kept. The system enforces it, for every program the command starts;
  the network stays open. The folders that `ai-rules/hooks/write_fence.py` leaves open are open here too.
- `cdeck setup wsl` makes a Windows machine a full member of the deck: its sessions work in its Linux subsystem, fenced,
  in boxes, with its GPU, and with the USB ports that `cdeck setup wsl usb <port>` gives them. It fits out the
  distribution, installs cdeck in it and keeps it awake from your sign-in on.
- On Linux the services go on when you sign out. systemd ended them with the last sign-in, so a machine without a screen
  fell silent; installing or updating them now asks it not to (`loginctl enable-linger`).
- Windows itself has no such fence, because bash and Node cannot run in the only one that needs no administrator. Native asks
  there before each command that does more than read. It uses the bash that comes with Git for Windows.
- On Windows, Sync says when it cannot make a link; it used to delete the file and report "linked".
- On Windows a lock that was held for long could be taken by a second process, because its age was never renewed; locks
  guard, among others, the renewal of a login. Rules such as `Bash(git push *)` and `//c/Users/**` apply there too now.
- cdeck's services on Windows have no window. Each opened a console on the desktop, and closing it ended the service.
- On Windows a command or hook with a doubled backslash reached Git's bash with a single one. It arrives as written now.
- A session on a model server of your own that you name is served by it whatever tier it asks for, and
  `cdeck account add` no longer warns that such a server takes no tools when it does.
- A session waits up to ten minutes for a daemon that went away in the middle of a reply, where it gave up after five
  seconds. `cdeck run` returns, with exit code 130, when its session is ended from elsewhere.
- Native works on a Claude plan. The plan is spent by the Claude Code that you installed, which gets Native's own text and
  tools, passes the requests on and runs nothing itself. A session that you start on a Claude account asks it first; any
  other session asks it when no other account can take the request. A plan that is used up gives way to the next account
  in the middle of a session, and the conversation goes with it.
- Claude Code in your terminal or editor is a session on the deck like any other. What happens there is read as it
  happens; what is said on the deck is typed into its empty input box; permissions, questions and plans can be answered in
  either place and the first answer counts. Close the window and the session goes on from the deck, open it again and it
  is back. Your settings files stay as they are.
- `cdeck move <session> --on <harness> --as <account>` lets the work go on elsewhere when an account is full, a provider
  is down or a model will not do it. The new session starts with every word you said, the open list and how it went last;
  no model is asked for that. `cdeck sessions` lists the daemon's sessions too, and the start of an id names one.
- `cdeck <account> --on native` opens a session of cdeck's own harness on this terminal, and `cdeck attach <session>`
  shows one that is open: what was said and done, in the terminal's own history, with the question, the running work and
  the line you type in under it. Leaving it leaves the session at work. `--plain` writes lines only.
- `cdeck sessions stop <id>` ends a session (`stop --all` every one), `rm <id>` removes it with its children and what it
  kept, and `export <id>` writes its record as JSON lines. A session goes by itself 90 days after its last event, and the
  full output of a command after 7 days; `cdeck self doctor` says how much room they take.
- `cdeck stats` says what was used by account, model, session and purpose, how often a conversation was read again although
  it had been in the cache and why, how long things waited for you, and which rules spoke up. It replaces
  `cdeck router log --summary`. The ledger is now one file a day, kept for 90 days (before, the last 18 MB), and a line
  names the session that asked. A monthly credit is counted over the whole month.
- `cdeck use <account> --harness native` sets what the sessions that cdeck starts on an account run on; the console and
  the bar's menu set it too. Plain `claude` stays Claude Code. An account with a key, a subscription or a server of your
  own can now be started like any other, and a machine without Claude Code runs all of them on native.
- An account can be of nearly any provider: ChatGPT, GitHub Copilot, SuperGrok and GitLab Duo by their subscriptions,
  and OpenAI, the Claude API, Bedrock, Vertex, Azure, Databricks and others by a key or their own command. They serve
  models through the router; a key says what may be spent on it. `cdeck account providers` lists them, and the wizard and
  the console find one by its name, its address or a key of yours.
- A profile's name is written in small letters on Linux too, as it was on macOS and Windows, because machines share it. A
  name that already has capitals stays, and any spelling of it finds the profile.
- Renaming a Gemini profile keeps its key, which it used to lose; signing a Z.ai profile out in the console removes its
  key, which it used to leave.
- Any agent that speaks the Agent Client Protocol is a harness of its own: a row in `rust/assets/agents.json`.
  Antigravity is offered; nine others have their row and are offered once they have been run here. What the agent asks
  leave for goes through Native's gate, with your rules, hooks and modes, and is granted for that one call only.
- `cdeck account agent <agent> <name>` adds another login of such an agent. Its own program signs in, in a folder that only
  this login uses; `--remove` takes it away again.
- A research subagent that Antigravity takes, and the `antigravity_task` tool, are sessions now: you can read them, stop
  them and go on with them like any other, and they may only read. `harness-sessions.json` and the folder of transcripts
  are gone; the session's log has both.
- Native works by engineering rules, and what a program can hold is held by one. A second fix that failed, a test that
  never failed, a loosened test, a raised timeout or a whole suite run again after one failure puts one line into the
  result of the call. Deleting a file that others use, changing a migration that was pushed or ending somebody else's
  process waits for your word. An item of the list closes only with a call that ran after the last edit.
- A turn that changed files ends with one small question to a cheap model: does the final message claim more than its
  commands showed? If it does, the session gets that as a note before the turn ends.
- A long skill can be shown one phase at a time, and the next phase opens when what the last one had to leave is there.
- The first session that is about to change a git project asks whether the tree is production. It goes on as "no"
  until you answer, and your answer stays in `.cdeck/project.toml`.
- A project keeps what it taught in `.cdeck/`, one small file for each rule and fact. The house, which the daemon runs once
  the project has been quiet for ten minutes, writes them from what you said is standing, what you corrected twice and
  what failed twice; it takes out what no longer holds, and commits `.cdeck/` alone. It uses at most 1% of the project's
  tokens. Text with a secret, a name, a mail address or a path of yours stays out of the repository.
- `cdeck remember <text>`, `cdeck rules` and `cdeck house` (what changed, what it cost, `undo <id>`, `sort`), and the same
  words with a `/` in a session.
- A rule of a project that is broken although it was told gets a `sign`, the text that a breach holds, and from then on
  code looks for it after each call. You can add `refuse: yes`, which stops it beforehand. A rule that came from failures
  is left out of one window in four; after ten of those without a breach its text is told no more and the sign stays.
- A project with more than 50 notes in Claude Code's memory folder is asked about once. `cdeck house sort` goes over all
  of them, for the number of tokens it names first: a note that says what another says, or that is over and names things
  the project no longer has, loses its line in the index. The file stays where it is.
- Claude Code itself gets a project's rules as well: the ones that always hold when a session starts, each other one when
  its subject comes up, by hooks that cdeck adds at launch and only in a project you have agreed to. The house learns
  from those sessions too.
- Dropping a data store, reading another program's stored login and starting a heavy build on a machine the project does
  not name for it wait for your word.
- `cdeck acp` leads a session from inside Zed, a JetBrains IDE or any editor that speaks the Agent Client Protocol, with
  the editor's own dialogs for permissions and questions, images, `/` commands and the list of sessions. `cdeck setup
  editor --acp` writes it into the editors, in place of the `agy acp` entry that it used to write.
- The console's Sessions page is the deck of this machine: every open question at the top, the longest wait first, then a
  card for each team, of Claude Code as of Native. A team opens on a page with its whole history and its live turn, where
  you type, steer, answer, stop, rewind, fold up and set model, effort and mode. A Usage page shows `cdeck stats`. All of
  it works at phone width, with the keyboard alone and in both themes.
- While a conversation is being folded up, every surface shows it as work. It used to look idle, for minutes with a slow
  model.
- The console's Overview lists every ranked account under Accounts, whoever its provider is.
- [docs/harness.md](docs/harness.md) says what is in a session's log and what the daemon's session API takes.
- A check that failed counts as passed once the same tool passes in the same folder on no less, however the command is
  written. It used to need the same words, so work that was finished got `still fails` items on its list. Asking a tool for
  its version is no check.
- `pkill`, `killall` and `kill` stop what the session itself started without asking you. The question remains for a
  process that something else started, and names it.
- A model that writes its tool calls out as text is asked to make them. Such a reply used to count as the final answer,
  and the work ended with nothing done.
- Inside the write fence, tools reach the caches that your environment names (`UV_CACHE_DIR`, `npm_config_cache`,
  `CARGO_TARGET_DIR` and others), and on Linux `npm`, `cargo`, `go` and `uv` work on a machine where they never ran before.
- A second daemon no longer takes the port of one that runs: macOS lets it listen on this machine's own address beside one
  that listens on all, and the running one then got no more calls from here.
- A routed session no longer sends its requests for this machine's daemon through your proxy: with `HTTPS_PROXY` or its
  like set, in the environment or in Claude Code's settings, the daemon's address is excepted.
- The check at the end of a turn asks your own model server last: nobody knows how fast it answers, and the turn waits. A
  slow one cost each turn 30 seconds and gave nothing. A session started on that server still asks it first.
- What a project brings along is asked about once: a child no longer repeats the question that its session has asked.
- On Windows the Claude logins of idle profiles are renewed. Windows has no `ps`, so whether a session was running was
  unknown, and an unknown one is never renewed under: each login ran out within hours.
- A session started by hand as `claude -p "... auth ..."` keeps its profile's login from being renewed under it. The word in
  its prompt was taken for a `claude auth` command, which is no session.
- The log hides every key and token that is read from a credential store, a plain key too. It knew them by their shape
  alone, so a key without a known one would have been written out if an error text had named it.
- A provider's reset time with an impossible year or a negative hour is no time. It overflowed.
- Development: complexity, size and structure are judged at every commit, and Kani and Miri before a push that touches what
  they prove ([docs/performance.md](docs/performance.md)).
- Subagents of Claude Code keep what they have read in the provider's cache for an hour, as the main conversation does. It had been five minutes,
  so one that waited for a long build paid for its whole conversation again. A time that you set yourself stays.
- `cdeck stats` weighs what is kept in the cache for an hour at 2, its price, where it counted 1.25 for all. Days recorded before
  this do not say how long anything was kept and go on counting 1.25.
- No session stays on an account that can wait while a plan's quota runs out, whoever the provider is. This held between Claude
  logins only. An account paid per token had a deadline at midnight, by its spending limit; it has none now, draws no session, and
  gives a session back once a plan has room. `cdeck router status` and the console name such an account "paid per token".
- A Z.ai account that was just added, or whose models were not read yet, takes work again. It had been taken for one whose window is
  used up.

## 0.7.0: zclaude in Rust

zclaude is one Rust binary of about 7 MB with a daemon of its own; the Node.js version ends at 0.6.7 (tagged
`node-0.6.7`). It reads every file 0.6.7 wrote, so a machine moves to it and back without losing a profile, a
setting or a login.

- One daemon serves one HTTP API (`/__zclaude/api`) to the command line, the VS Code item and a web console
  (`zclaude open`), with a server-sent event stream (`api/events`) instead of polling.
- Accounts are ordered to waste the least weekly room first and stall the least second. When some account's room is
  due within a day, earliest deadline first; otherwise the least-used five-hour window goes first, so every five-hour
  clock keeps turning. Each account's windows per week, its weekly cost per minute of work and the share of the week
  you work are learned from the daemon's own traffic. On 120 simulated weeks it lapses less than earliest deadline
  alone, most room first (0.6.7), round robin and least loaded, and stalls least in two of three sets
  ([docs/ranking.md](docs/ranking.md)). The order is recomputed when something changes (a reset, a quota reading, a
  login, a penalty, a wake from sleep), never on a timer, and a cached conversation moves only when another account's
  room is urgent.
- Roles: a profile can be master, researcher, coding or documentation. Subagents are recognised as they start and go
  to the most urgent profile holding their role; two modes, balance and failover (`zclaude account roles`, the
  console's Roles page).
- Locks: `zclaude account lock <name> [--for 2h] [--why ...]` takes an account out of contention while you use it
  elsewhere; the toolbar, the console and the VS Code item lock and unlock too. An account the router cannot use (a
  login that is signed out or expired, a quarantine, a sit-out after errors) shows the same way, with its reason.
- A login renewed while requests are under way costs a retry, never the account: a refused token is read again (waiting
  for a renewal that is still storing the new one), and an account sits out only when there is no newer token, for 30
  seconds at a time. A request with no account to go to waits when one is back within four minutes, and otherwise fails
  at once with who sits out, for how long and why.
- The toolbar: `zclaude <profile>` runs Claude Code under a status row with the account, its plan, the five-hour and
  weekly use with their resets, the router's mode and the next account, live from the daemon. Ctrl-] or Alt-Z opens a
  menu (routing, mode, the account new sessions start on, the kill switch, the console, locks). Ctrl-Z suspends the
  whole session.
- The command line looks as 0.6.7 did: the splash, the profile menu with live usage and hotkeys, and the wizards, drawn
  byte for byte like Node's.
- Auto mode's check of a helper's tool calls (a Z.ai or local model answering for Claude) goes with the session's own
  Claude Code identity and login, tries the next account when one is rate-limited, and logs why when it cannot judge.
- The renewal job runs at install and hourly, refreshing each login once as it nears its end; an account whose access
  token has lapsed leaves the order until it is renewed. Each machine renews only its own logins: `zclaude sync login`
  signs a machine in with its own token, and sync never copies one.
- Sync collects blobs no machine names after 30 days and merges `settings.json` below the top level (permission lists
  as sets), keeping a conflict copy only where both machines changed the same key.
- Sync retries by itself when Google Drive cannot be reached, says so only from the third failure in a row, and connects
  later when it was started offline. The state Claude Code hooks keep per session stays on its machine.
- A sign-in is never replaced by an older saved copy of the login, and one dead login no longer stops the renewal of the
  others.
- Settings and history are shared by every profile unless a profile is made private; Claude Code's settings, rules,
  instructions, skills and auto-memory sync to every machine (transcripts never).
- Z.ai context windows come from Z.ai's published model table and can be set per model in the console.
- Measured on an Apple-silicon MacBook Pro: +0.038 ms to the first byte (median), 8.8 MB resident idle, 6.6 ms to
  start ([docs/performance.md](docs/performance.md)).
- The installer downloads the release binary and checks it against `SHA256SUMS`; Node is no longer needed.

## VS Code extension 0.22.1

- It says four days ahead that an account's sign-in ends, with the button that makes a new one.

## VS Code extension 0.22.0

- **A chat with every session, in the side bar and in tabs.** The cdeck icon holds the sessions of all your machines and the chat with each: the same page as in the
  console and on a phone. It opens where it was, and closing it leaves the session at work.
- A change opens as VS Code's own diff, also one of another machine. A path in a reply or a call opens the file at its line.
- **cdeck: Put the marked text into the message** names the file and the lines in the message box, or puts the text itself in where the session cannot read the file.
- Sessions, and the question of a session, open in the chat, where they had opened the console.

## VS Code extension 0.21.0

- A question is one line that holds nothing up, in place of a dialog over your code with the question's whole text in it.
  **Answer** opens the team's page at the question. A permission is given from the message only when the message shows
  all of it.
- The console tab is light or dark as the editor is, has the room of its menu when it is narrow, and opens itself again
  where it was when its sign-in has ended.

## VS Code extension 0.20.0

- A third status bar item counts the teams that wait for an answer (`$(question) 2`, in red) or work
  (`$(sync~spin) 2`), and is hidden while none does. Its hover lists them by title and project; one click opens
  the team that has waited longest, else the list.
- `cdeck.sessions` (Sessions) lists the teams, waiting first, and opens one in the console on its page;
  **New session in this folder** starts one there and opens it.
- Each question a team asks is asked once in the focused window: a permission as a dialog with one button per
  grant, Deny and Open; a choice of up to three options as buttons, the recommended one marked. An answer given
  elsewhere first is said quietly. `cdeck.askInEditor` turns the messages off; the item stays.
- The console tab works: VS Code had refused the page's scripts, so it showed the header alone. Questions are asked by
  the page itself, where the editor answered every one with "no" unseen, and a link opens in your browser.
- The item reads `cdeck work`, not `zc work`. A daemon that restarts is no longer announced as gone; a notice comes when
  it stays away for 15 seconds or a command needed it.

## VS Code extension 0.19.0

- A login that has expired, is signed out or belongs to another account turns the status bar item red and is named
  there, in the hover, in the menu and in one notice, each with the account to sign in as. The console shows the same
  in a banner, and `zclaude usage` prints the account and the command.

## VS Code extension 0.18.0

- The hover is one row per account and one equal column per window (five hours, week, T1), each with the percentage,
  a bar and the time to its reset. Use, Lock, Turn off and Sync now are icons with tooltips.
- Only what an announcement can have changed is read again, and focusing a window redraws from memory.

## VS Code extension 0.17.0

- Lock and unlock an account from the hover, the menu or two commands; a locked account shows a padlock and why.
- Each profile's roles show in the hover and the menu; set a profile's roles and the routing mode from quick picks.
- `zclaude.openConsole` opens the web console in an editor tab.
- The status bar redraws only when what it shows changes. It no longer refreshes on every routed request, which made it
  flicker about once a second while work was flowing.

- The extension talks to the Rust daemon's HTTP API (`/__zclaude/api`) and follows its change feed
  (`api/events`). It spawns no `zclaude` command to read or change anything: the bar, its hover and
  the mode item refresh when the daemon announces a change, and again when the window is focused. A
  daemon without the API (a zclaude older than the Rust one) is shown as needing an update. Only the
  terminal flows (`sync on`, `sync login`, signing in, adding an account, updating) run the binary.
- The hover shows the live order: for each class of work (fable, opus, sonnet, haiku) the account it
  goes to next, then the accounts after it, each with the time its remaining room must start being
  spent (`spend by 14:20`, or `Sat 14:20` beyond a day). It is the daemon's ranking
  ([docs/ranking.md](docs/ranking.md)), read from `api/state` and re-read whenever the daemon
  announces a new one. Against a scratch daemon a new order is on screen about 230 ms after the
  announcement.
- The binary is looked for where the Rust installer and `zclaude self install` put it (`~/.zclaude/bin`),
  after the setting and `PATH` and before `~/.local/bin`, `~/bin` and Homebrew. The Node locations
  (`~/.zclaude/app`, `~/.zclaude/node`, the npm global bin) and the PATH the extension added for a Node
  one are gone.
- `extension/src` is split into 18 files of at most 375 lines (extension.js was 1064 and items.js
  942), with no change in behaviour. `test/extension-activate.test.js` activates the real extension
  in a hand-written `vscode` against a scratch Rust daemon under `tmp/`.

## 0.6.3

- A watch on moves across organizations (0.6.2 drops foreign thinking on them): the first request a session sends to an account in another organization is
  marked in the ledger (`moved`, and `crossOrg` on every request there, with how many thinking blocks
  Anthropic dropped), logged as worked or failed, counted on a `cross-org` line in `zclaude router
  status`, and announced by the VS Code extension (0.15.2) once per move. The router itself starts no
  process, so it never notifies on its own.

## 0.6.2

- A request the router sends with another account's login asks Anthropic to drop signed thinking from
  another organization rather than refuse it (`thinking.block_binding.prefix_mismatch_behavior:
  "drop_block"` with the `thinking-binding-controls-2026-08-01` beta). Without it, a session rotated
  from an account in one organization to one in another can fail with HTTP 400 "Invalid signature in
  thinking block". Checked against the API with a subscription login: accepted, and a replayed block
  came back listed as dropped. A session on its own login is sent exactly as Claude Code sent it.
- The router's ledger keeps what an error reply said (Anthropic's error type and message, at most 300
  characters), so a failure like the unexplained 400s of 19 Dec can be read afterwards.

## 0.6.1

- **Sync gave a machine two ids.** The sync record invented a new machine id on every read until one
  was saved, so `sync on` published its device under one id and saved another; every other machine
  then addressed it by an id it did not answer to (this machine and the mini both had it, and the
  mini's five `sync login` logins went to its old id). The id is now made once and kept. Every round
  puts this machine's own device record right, takes logins sent to an id it once had under the same
  device key, and removes those old records.
- An update restarts the sync watch and the keys agent onto the new code (the mini's watch ran 0.5.12
  code after an update to 0.6.0); the router, which would cut open replies, is still left to you.
- The sign-in page is always served on the network, its VPN name first (`desk.example.net`), and the
  terminal prints it first. Whether Claude returns to this machine or shows a code to paste is decided
  by where the browser is, so the VPN address works on this machine too; every row takes a pasted code.
  `--lan` is gone. Every link opens a new tab, and a row whose address has more than one organisation
  says which organisation to set claude.ai to first (Claude's consent offers no choice).
- zclaude's "Z" is the icon of every page it serves (sign-in, Google sign-in, the router page), each
  titled "zclaude · …", and of the VS Code extension (0.15.1); src/ui/logo.js draws it, PNG included.

## 0.6.0

- **Routing follows the model's own limits.** A quota 429 whose headers show the 5-hour and weekly
  windows still open is the model's own limit (Fable has a weekly one): the account sits out for that
  class only, until that window resets, and keeps answering every other class. Sticky rotation already
  ranked by the session's class; a Fable session now moves only between accounts whose Fable window
  has room. The router page names the class an account sits out for.
- **The claude shims are on by default.** Every install, `self install` and `self update` puts them in
  (or rewrites them for the new copy) through `self services`, unless the kill switch is off or they
  were removed with `setup shims --remove`, which is remembered.
- **`sync login` is one page.** Every account being signed in for the machine is listed with its
  address, organisation, its own link and a Copy button, to paste into the browser profile where that
  account lives (Claude keeps one account per browser profile). A consent made as another account is
  answered with who it was, who it should be and the same link to try again, while the rest of the
  batch goes on; each login is sealed and sent as it passes, the page shows each status live and says
  Done when all are in, and **Finish now** ends early. `--lan` (on by itself over SSH) also serves the
  page on the network, where Claude shows a code to paste into the row. A machine is found by any part
  of its name only it has (`mini` for `vrmacmini.local`).
- **A profile is one account for its whole life.** `zclaude account rebind` and `account login --rebind`
  are deleted. A sign-in that lands on another account, or names none, is undone, and a failed undo
  signs the profile out rather than leaving the wrong account. A shadow copy of each profile's own
  login is kept while it matches and put back at the next launch over a `/login` as another account
  made inside a session; with no shadow, the launch is refused. The router skips a profile holding
  another account's login. `sync login` refuses a profile not bound to an account, and the receiving
  machine checks the account sealed with each login against its own record before installing it.

## 0.5.14

- After an npm update on Windows, `self update` reads the installed version from `<prefix>\node_modules`
  (it looked under `lib`, which only POSIX has). A forced update while GitHub's version lookup still
  lags says it reinstalls from main instead of announcing a downgrade.

## 0.5.13

- Windows: `zclaude self update` failed with `spawn EINVAL`, since npm is a batch file (`npm.cmd`) and
  Node refuses to start one without a shell. Every start of npm or of an installed zclaude now goes
  through `runProgram`/`programOutput` in update.js, which use win-spawn.js's command line for cmd.exe;
  the three other copies (`runShell`, `runNpm`, `npmOutput`, some with a bare `shell: true` that joined
  arguments unquoted) are deleted.

## 0.5.12

- `sync on` installs the watch service even when its first round fails, and `sync now` puts back a
  watch service that is missing or down. A machine joined over SSH by 0.5.6 had sync on and no
  service: its first round threw writing a Z.ai key, before the service went in, and nothing kept it
  in step afterwards.

## 0.5.11

- `zclaude setup` sizes the renewal's name column to the longest profile name; `studio-alternate` ran into
  its state.

## 0.5.10

- The renewal schedule had not run since 21 Sep: its LaunchAgent started `zclaude.js` through the
  file's `#!/usr/bin/env node` line, and launchd's PATH has no `/opt/homebrew/bin`, so every run died
  with `env: node: No such file or directory`. The schedule now names Node and the entry in full,
  built by the same `serviceCommand` the router, sync and keys services use; systemd and cron get the
  same command, quoted for each. `ZCLAUDE_BIN`, the override that let the schedule lean on PATH, is
  gone.
- `zclaude setup` warns when the schedule runs a command this installation would not write, or has
  not run for two intervals (a never-run schedule is timed from when it was written), and names the
  log.
- Every install and `zclaude self update` runs `zclaude self services`, which rewrites any service or
  schedule already on the machine (router, sync, keys agent, renewal) whose file an older zclaude
  wrote, and leaves a current one untouched, running or stopped. Before, a unit kept whatever command
  first wrote it: here the sync unit pinned a Homebrew Cellar path and the keys unit pointed at a git
  checkout.
- The Node a service runs is found by its stable link even when the installing process has no
  Homebrew on PATH (`/opt/homebrew/bin`, `/usr/local/bin` and the `opt/node` links are tried after
  PATH), so a unit never names a version directory the next `brew upgrade node` deletes.

## 0.5.9

- `zclaude sync token` is gone. `zclaude sync login <machine>` (or "Sign in another machine…" in the
  editor's menu) is the one way to put Claude accounts on another machine: it mints a new login for
  that machine in your browser here, for every account in one pass. A Claude login never syncs, so
  `sync status` no longer lists accounts "with no synced token", and a `claude-token` credential
  from an older zclaude's vault is ignored. Removed with it: sync/tokens.js (the setup-token login
  installer and its expiry warnings) and the change mark file the sync watcher read for Keychain
  token writes. `writeProfileLogin`, the one writer of a received login, moved to remote-login.js.

## 0.5.8

- Windows: the shims are batch files (`claude.cmd`), and `setup`, `use` and the kill switch looked for
  the POSIX names, so installed shims read as missing: `zclaude off` recorded none and `zclaude on`
  put none back. Found by the unattended check on a Windows machine; `setup editor` there now
  installs the VS Code item without the `spawn EINVAL` it used to hit.

## 0.5.7

- Every zclaude Keychain item reaches the keys agent from an SSH session, not only sync's: the
  fallback moved into the Keychain module itself, so a Z.ai key and a profile's Claude login can be
  read and written over SSH too (the first sync round on a machine joined over SSH failed writing a
  Z.ai key). The agent serves zclaude's own items only, never the default login's
  `Claude Code-credentials`. A write that `security -i` reports refused with exit 0 now counts as
  refused.
- The join code `sync approve`, `sync status` and `sync add` print is the code itself; it was the code
  of the code, a number the other machine never showed. The approval check itself compared the
  right codes.
- The sign-in pages carry an inline icon, so the browser asks a closed one-shot listener for no
  favicon (through an SSH tunnel that read as "channel open failed: Connection refused").
- `sync on` accepted `--editor` only from the editor's api verb; it is a flag now (0.5.6), and a
  Keychain read refused over SSH is recognised by its bare exit status 36 (0.5.5).

## 0.5.4

### Join a machine you reach over SSH, from here

`zclaude sync add mini` runs `zclaude sync on` on the mini over SSH with a tunnel for the sign-in's
callback, so Google's page opens in the browser here and its return reaches the mini: the page
loads, and there is no address to paste. It reads the mini's join code over that SSH session and
approves the request only if the vault holds the same code, then signs the mini's Claude accounts
in from this browser as `sync login` does (`--no-login` stops after the join). It refuses a mini
that signed in to a different Google account, which would have made a vault of its own.

### The Keychain over SSH: a keys agent

A process in an SSH session cannot read or write the macOS Keychain, which is where sync's secrets
live, so `sync on` over SSH failed to store its Google sign-in. Commands the Keychain shuts out now
ask the keys agent, `com.zclaude.keys`: a LaunchAgent in the logged-in desktop session, started on
demand through launchd and gone after a minute idle, answering over a socket only your user can open.
The secrets stay in the Keychain, as ssh-agent keeps keys. `sync off` and `self uninstall` remove it.

## 0.5.3

### Sign another machine's Claude accounts in from this browser

`zclaude sync login <machine> [account...]` (and **Sign in another machine…** in the VS Code menu)
walks every Claude profile in turn and opens its sign-in in the browser here, where your accounts are
signed in, with the account's address filled in. Each consent mints a new login for that machine
alone (Claude Code's own OAuth client, PKCE, a localhost callback here), checked with Anthropic to be
the profile's account and organisation before it goes, sealed to the machine's device key and left
in the vault; nothing of it stays here. The machine's sync service installs it as the profile's own
login at its next round, after which only that machine refreshes it, so no two machines ever share a
refresh token. A working login there is kept unless `--replace`; a login not picked up in 24 hours
is deleted; a login minted as the wrong account is refused before it is sent, naming both. The
command waits for the machine to pick the logins up and says which are done, waiting or failed, with
the command that retries each. Logins themselves still never sync, and `sync token` stays for a
machine nobody can sign in for.

## 0.5.2

### Setting up sync from VS Code asks for the passphrase in VS Code

"Set up with Google" no longer opens a terminal. zclaude runs as `api sync-on` and says each step;
the editor opens Google's page in the browser, asks for the recovery passphrase in its own masked
input box (twice, with the length checked as you type), shows a joining machine's code with the
passphrase as the other way in, and says sync is on only once the vault is open. The browser page
after signing in says one step is left and where (VS Code or the terminal), not that it is done, and
the terminal's passphrase prompt is two short lines.

### Fixes

- The sync service exited after every round (exit 13, "unsettled top-level await") because its only
  timer was unref'd, and launchd restarted it in a loop; it now stays up between rounds.

## 0.5.1

### A calmer hover, a menu in sections, and status views in the CLI

- The VS Code hover (0.13.0) leads with the account new sessions start on and one **Switch** link, then
  one line each for the router and sync with their next step, then a compact table: `5h`, `Week` and
  each model's week as bars, a dot and count for sessions, and one **Use** link a row. Pinning moved
  to the menu, the twin-account and changed-login notes moved under the table, and the footer is
  Refresh, Add account and Menu. Credits show only on an account that has them switched on.
- The menu is in sections (where new sessions start, this folder, the router, more), one line a row,
  each account with its usage; it gained sync and the kill switch, and lost the detail lines.
- Signing in, adding an account and setting up sync open a terminal that runs zclaude itself, in the
  editor area, instead of typing the command into a new shell; "Set up with Google" could do nothing
  when the shell's start-up swallowed the typed line.
- `zclaude use`, `zclaude usage`, `router status`, `sync status` and `sessions` print one shape: a
  bold title, aligned rows each with the command that changes it, notes, and one hint. `zclaude usage`
  is a table of coloured gauges with the account in use ticked and a twin saying whose numbers it
  shares; router status groups the classes that go the same way and shows what answered lately even
  with routing off.

### Fixes

- The default login read as signed out: its Keychain item was looked for under a name derived from
  `~/.claude` instead of `Claude Code-credentials`, so the hover offered a sign-in and the status bar
  a warning while its numbers loaded.
- Choosing a menu row with no action (a section heading) fell through to switching account and
  reopened the menu.

## 0.5.0

### Sync your profiles to every machine

`zclaude sync on` signs in with Google (on this machine, PKCE; Gramini runs no server in the path).
The first machine sets a recovery passphrase once, typed twice. Every other machine joins when a
machine already syncing approves it: it publishes a request with its label and public key and shows
a six-digit code, and `zclaude sync approve` (or the VS Code item's notification) shows the same
label and code on the other screen to compare before allowing. The vault key then reaches the
joining machine sealed to its own device key, used once and deleted; a request expires after fifteen
minutes and `zclaude sync deny` refuses one sooner. The recovery passphrase joins a machine when no
machine that syncs is at hand.

From then on every profile, Z.ai key, Claude account's one-year token, local model server, the router
table, the active account and folder pins are the same on every machine, kept in step by a background
service (launchd or systemd) that checks Drive's change feed every 30 seconds. Everything is encrypted
on the machine (AES-256-GCM under a random vault key; a copy wrapped with scrypt under the recovery
passphrase) and stored in Drive's app data folder (`drive.appdata`). Machine labels, public keys and
join requests sit there in the clear and open nothing. Each machine writes only its own journal, and
merging by hybrid logical clock gives every machine the same state with no server and no locks.
`zclaude sync token <account>` runs `claude setup-token` for a Claude account; on a machine where
that profile has no login of its own, the token is installed as its login (its own credential item,
never `CLAUDE_CODE_OAUTH_TOKEN`), and a real login is never replaced. `sync status`, `sync now`,
`sync off`, with `--forget` to also remove this machine's journal and `--erase` the whole vault;
`zclaude help sync` has all of it. The VS Code item (0.12.0) shows sync's state, offers each join
request with its code, and starts, runs and stops sync.

### A plain `claude` starts without Node

The `claude` shim resolves the account itself from a small table (`~/.zclaude/launch.env`, a batch
file on Windows) that zclaude rewrites whenever the active account, a pin, a profile or the routing
changes. It walks up from the folder to the deepest pin, exports the profile's config directory
(never for the default login) and the router's variables, and runs claude directly: a `claude`
through the shim starts about as fast as the plain one, where Node cost about 55 ms before zclaude
ran a line. Node runs for a session an editor starts (the wrapper, which hands a session over at a
turn boundary), the menu, zclaude's own commands, and the cases the table cannot answer (a Z.ai
profile, a stale `auto` pick, routing on with the router not running, a missing table, which the
next `zclaude exec` rewrites). Every write that would change an answer removes the table.

### A kill switch

`zclaude off` puts every claude on the machine back on Claude Code's own default login, as if zclaude
were not installed: it turns routing off (the router finishes the sessions still on it, so nothing
open is cut) and removes the shims, their PATH line and the editors' process wrapper setting. Open
editor sessions move at their next turn boundary. `zclaude on` puts back what it turned off,
routing in the mode it was in. Both shims honour the marker file `~/.zclaude/off` without starting
Node, so `touch ~/.zclaude/off` switches off a zclaude that cannot run at all. The VS Code item has
"zclaude: Turn zclaude off" and "Turn zclaude back on", and a row in its menu.

### Routing off keeps your account; a lost router heals

- `router off` leaves sessions on the account in use, without the router. `auto`, which chooses per
  session by the room each account has, is settled to the account the newest session started on.
  Only the kill switch goes back to the default login.
- An editor session whose router has gone away (a crash, an unloaded service) moves at its next turn
  boundary and starts again unrouted on the same account, where it used to fail every request until
  it was restarted. A launch that finds the router down loads its service again, which a plain
  start cannot do for a service that was unloaded, before it starts unrouted.
- Loading a service retries while launchd is still taking the old job down (`Bootstrap failed: 5`),
  which left the router down after a restart.
- The router's old-generation heap cap (48 MB) is gone: the router takes request bodies up to
  64 MB, and one of them would have ended the process and every session's stream with it.

### Nothing zclaude runs under another home reaches this machine's services

launchd labels, systemd units, the crontab and the Keychain belong to the user, not to `HOME`. A
zclaude run under any home other than the account's own `~/.zclaude` (a test, an installer check)
now names its services `com.zclaude.router.<8 hex>`, `zclaude-router-<8 hex>.service` and so on, so
it can only reach its own; on 19 Dec 2026 an installer test's uninstall booted out the live router
and cut every routed session. Removing a profile's Claude Code login honours `ZCLAUDE_NO_KEYCHAIN`
like every other Keychain call, and the installer tests stub every service manager and editor.

### A smaller command line

- `router routes` is gone (`router status` says the same) and `router stop` is gone: after
  `router off` the router serves the sessions still pointed at it and stops by itself ten minutes
  after the last one, and `router off` says so.
- `router config show|path|init` is `router config [--init]`: it prints where the table lives and
  the table in effect; `--init` writes the defaults there.
- `--customize` is gone (`--reconfigure` was always the word). The hidden `router serve` takes no
  `--port` any more; the service runs it as installed.
- `router serve`, `sync watch` and `self renew` are what the services run. They work and are in no
  help page, no README and no "One of:" list. `account best` is the editor's `api best` and is
  unlisted in the same way.
- Every command but `help`, `version` and `self` refuses, with the install command to run, while
  Claude Code is missing (exit 3), instead of failing later.
- On Windows, a `claude.cmd` is started through the shell with its arguments escaped.

### Docs

The README is about 460 lines shorter: the command reference is a pointer to `zclaude help`, the
migration notes from 0.3.0, the Auto ranking rules and the model table are gone, and what remains
describes sync by approval, the launch table and one router for the machine. The broken routing
anchor is fixed in the README and the extension's README; the website gained a sync section and
lost the "Use here" pinning that 0.4.0 replaced.

### Also

- The router service and the sync service are one service definition (`src/daemon.js`), and the
  router's log directory now honours `ZCLAUDE_LOG_DIR`, as every other log does.
- `sync` is a reserved name, so no profile can shadow the command.
- The install one-liner is also served at `https://gramini.com/zclaude/install`.
- Run logs from the last day are all kept (up to 1000), past `ZCLAUDE_LOG_KEEP`: the editor's
  status calls once pushed the minutes before an incident out within minutes. Those polling `api`
  calls write no run log; an `api` call that changes something does.
- `self uninstall --keep-config` keeps the profiles' logins along with the profiles.
- An install from a local checkout leaves its gitignored `tmp/` behind, and an installer copy under
  a home reached through a symlink is recognised as one.

## 0.4.1

### Local model servers are profiles

`zclaude account add <name> --provider vllm --url <base>` adds one model on a server of your own (vLLM
on your LAN or VPN, a DGX Spark): it lists the hosted models and asks which (`--model`), probes tool
calls, and asks which Claude class the model is equivalent to, haiku to fable (`--class`, default
sonnet). It answers that class and every lower one through the router, lowest class first. It is
marked local on this machine, a LAN or a VPN (`100.64.0.0/10`, Tailscale's IPv6), shows "no limits",
and is never an account: launch, `use`, `pin`, sign-in and shells refuse it, menus omit it, and the
default routes keep opus and fable on Claude. This replaces 0.4.0's `router endpoint` and the
`endpoint` route-table kind (a router.json endpoint is dropped with the command that adds it as a
profile).

### Router restarts no longer sign sessions out

Each router start minted a new admission token, so every open routed session got a 401, which Claude
Code shows as a lost sign-in. The token is now kept in `~/.zclaude/router/token` and reused (the first
start after upgrading adopts the running router's), a session without it is passed to Anthropic on its
own login instead of refused, `router on` leaves a running unchanged service alone, and the router
re-reads its table when the file changes, so a mode switch needs no restart.

### Sticky sessions rotate off a full account

In sticky mode a session stays on its own login while its account has room. Once that account
reaches 95% of its tightest window, or Anthropic answers its request with a quota 429, the account
sits out until its window resets and the session's requests go to the account with the most room,
the same choice balanced mode makes; a full account is never in that list. Before, the 429 went
back to the session and nothing rotated. A paced 429 is still retried on the same login. Each
response's quota headers reach the router's account list at once, so the request after the one that
crossed the ceiling already goes elsewhere; it used to wait for the 30-second account refresh, and a
live run saw an account serve for seconds past 95%.

### "In use" follows the router

Each ledger row now records the profile its session started on and the Anthropic account that
answered. `router status` prints which account each session's requests are on and which alternate
answered each class in the last five minutes (a default prompt cache's life), and its JSON carries the
same as `serving`. The editor extension (0.11.0) reads it: the account answering is the one marked "in
use" (with "for <account>" when it stands in for another), the starting account shows "now on
<account>" once its sessions have moved, and the status bar reads `zc work → studio-alternate`.

### Usage lookups stay inside the endpoint's limits

Every zclaude process reads usage: the router every 30 seconds, the editor on each focus, `account
list --usage`, the menu. Each re-fetched any account whose numbers were a minute old, and two looking
at once both fetched, so Anthropic's usage endpoint answered 429 to 50 of 69 requests on 19 Dec. Now,
machine-wide through the shared cache (`usage/pace.js`): one lookup per account at a time (claimed
under the cache lock, the others served the cache), an account polled at most every five minutes
(accounts the router serves stay fresher from their response headers, at no cost), a failed lookup not
retried for a minute, the endpoint's Retry-After held as before, and one token bucket per endpoint
(eight, refilled one every 20 seconds) that a burst or `--force` cannot exceed. A fan-out claims all
its accounts under one take of the lock.

### Router fixes found by live runs

- A session's own login answering 401, 403 or 429 goes back to that session as Anthropic gave it,
  without benching the shared session target for every other session.
- `HEAD /api/hello` (Claude Code's first request) is forwarded without a body; it got a 503 before.
- Z.ai turns were recorded as zero tokens: the usage reader only knew Anthropic's exact line format.
  It now reads any spacing and key order, and a stream that reports no usage is recorded as unknown
  (null) with a warning carrying its first line, never as a free turn.
- A request is sized for a local server by the body that server would receive, at 3.7 bytes per
  token (measured with the server's own tokenizer). Bytes over three, on the whole Anthropic body,
  guessed 30% high and turned away haiku work that fitted `ml`'s 131k context.
- A route change from the local page and one from editing `router.json` now reach the same table,
  and a change to the affinity settings applies without a restart.
- A local server's URL with a trailing slash is trimmed when the registry is read, so its probe is
  never `<url>//v1/models`; `router status` probes all servers at once; `router route <class>`
  describes targets in the current mode.

## 0.4.0

**Switch accounts for the whole machine, and carry a session on to the next account.**
`zclaude use <account>` picks the account every new Claude Code session starts on: plain `claude` in
any terminal, every panel and tab in every editor window, and claudes that other claudes start.
`zclaude pin <account>` gives one folder an account of its own. Nothing moves a login to do it; each
new claude process is started in the chosen profile's directory, so 0.3.0's rule holds: one login, one
store, one refresher.

How it reaches every claude: `zclaude use --install` writes two shims into `~/.zclaude/bin`. `claude`
goes first on PATH (a marked line in `~/.zshrc` and `~/.bashrc`); `claude-vscode-wrapper` becomes
Claude Code's `claudeCode.claudeProcessWrapper` user setting, which the same command writes into
every installed editor's user settings (edited in place with `jsonc-parser`, comments kept; one new
dependency). Claude Code reads it for every session it starts, so no editor needs a reload. Both
hand over to `zclaude exec`, which takes an inherited `CLAUDE_CONFIG_DIR` as it is (a pinned shell, or
a claude started by another), else the folder's pin, else the active account, and starts the real
claude on it. `auto` as the active account puts each new session on whichever Anthropic profile has
the most room.

To carry a session on: switch, then `claude -c` (or the session list). In an editor, the extension
offers to restart the open sessions after a switch; Claude Code's `continueAfterReload` picks each one
up where it was, on the new account.

### Editor sessions move with no reload

The wrapper relays each panel's claude and knows, from the type at the start of each line, when a turn
has ended. After a `zclaude use` or `pin` that changes a session's account, it waits for the turn
boundary and a quiet moment, then closes claude's input: claude ends cleanly, as Claude Code's own
restart after a sign-in does, and the panel's next message resumes the session through the wrapper on
the new account. A turn in progress is never cut. No window reload, no extension-host restart.

### Numbers follow the account, not the slot

The default login can be signed in to another account by anything on the machine, and 0.3 filed usage
by profile name, so a re-signed default login showed the old account's numbers. Usage readings,
router header readings and running sessions are now filed under the account's identity (account and
organisation uuids, `accountKey` in `credentials/identity.js`), read when each is recorded; profile
names and `claude` are views. The usage cache moves to version 2 (`accounts` instead of `profiles`); a
version-1 file is dropped, being a cache. Two names on one account share one lookup and say so,
the default login included. `zclaude list` and the VS Code hover say when the default login changed
outside zclaude and what it held before. `zclaude sessions --json` adds `byAccount`.

### One router for the machine, sticky or balanced, with your own models as alternates

- **One global router**, a LaunchAgent or systemd user service started by `zclaude router on` and kept
  running by the OS. Every session started through zclaude uses it: `zclaude <profile>`, a plain
  `claude` through the shim, every editor panel through the wrapper. A router that is not answering
  leaves a launch unrouted instead of starting a private one; `router serve` exits cleanly once
  routing is off and nothing has been served for ten minutes. The per-session routers are gone.
- **Sticky** (default): each session's Anthropic requests go out with its own login, passed through
  untouched; zclaude reads no Anthropic credential. Sessions are admitted by `x-zclaude-token` and
  name their profile in `x-zclaude-profile`, both through `ANTHROPIC_CUSTOM_HEADERS` (merged with any
  the user set), instead of an `ANTHROPIC_AUTH_TOKEN` that replaced the login. **Balanced**
  (`--balanced`): the main agent spread across all accounts by the existing room ranking.
- **Alternates** for sonnet- and haiku-class work: your own endpoints (`zclaude router endpoint add`,
  any Anthropic-Messages server such as vLLM; the add measures model, context window and tool-call
  support), then each Z.ai profile's GLM (latest, latest:fast for haiku), then Anthropic. An endpoint
  is offered only requests that fit (tools, context); health is checked at most every 30 s with a
  2.5 s budget; a refusal moves the request on in the same request.
- **Cache affinity, fixed.** 0.3.1 read conversation bindings but never wrote one, so a balanced
  session moved between accounts freely and threw its prompt cache away. Conversations now bind to
  whoever answered (account, endpoint or GLM model) for as long as their cache lives (1 h when the
  request asks for the one-hour cache, 5 min otherwise, renewed on each answer), and the bindings
  survive a router restart. The Z.ai profile list moved off the request path into the 30 s snapshot.
- **One log**: every router appends to `~/.zclaude/router/ledger.jsonl` (rotated at 2 MB);
  `zclaude router log --summary` adds it up by class, account and model.
- **The VS Code item** shows the router's state and turns it on (sticky or balanced, after a consent
  dialog with the CLI's own wording) or off. Toggling reaches open sessions at their next turn
  boundary, through the hand-over, with no reload.
- Router table version 2: a version-1 table keeps its targets and takes the new default routes.
  `--session-only` and `--machine-wide` are gone with the mode they described. `zclaude trial`, built
  earlier in this release, is replaced by all of the above. `run`, the plist DTD and the systemd check
  moved from the renewal scheduler into `src/os-service.js`, shared with the router service.

### The command line, by journey

The commands had grown into four overlapping layers (top-level shortcuts, a `profile` group, `self-*`
words, `vscode`, `renew`, `status`, `log`, `models`). They are now one group per thing a person does,
and `zclaude help` is an overview by journey with a page each (`zclaude help router`, or `--help`
after any command), every option explained beside the command that takes it.

| Was                                                                   | Now                                         |
| --------------------------------------------------------------------- | ------------------------------------------- |
| `profile add/list/show/login/logout/rename/remove/rebind/shell/env`   | `account ...` (same subcommands)            |
| `add`, `list`, `remove`, `rename`                                     | `account add/list/remove/rename`            |
| `profile doctor`                                                      | `account check`                             |
| `pick`                                                                | `account best`                              |
| `list --usage`                                                        | `usage`                                     |
| `use --install` / `--uninstall`                                       | `setup shims` / `setup shims --remove`      |
| `vscode install` / `uninstall` / `status`                             | `setup editor` / `--remove` / `setup`       |
| `renew install` / `uninstall` / `status` / `run`                      | `setup renewal` / `--remove` / `setup` / `self renew` (what the schedule runs) |
| `self-update`, `self-uninstall`, `self-install`                       | `self update`, `self uninstall`, `self install` |
| `status`, `log`                                                       | `self info`, `self log`                     |
| `models`                                                              | `router models` (it was the same list twice) |
| `--profile <name>`                                                    | `--account <name>`                          |

`zclaude self uninstall` now also removes the router service and the claude shims. A renewal
schedule written by 0.3 runs `renew run`; `zclaude setup renewal` rewrites it.

### The test script runs on every supported Node

`node --test test/` hands Node a directory, which Node 26 accepts and Node 22 and 24 refuse, though the
package supports Node 20.17 and up. The scripts now name `test/*.test.js`, which the shell expands.

### Defects this fixes

- **A profile entered any way but `zclaude <name>` had none of your settings.** The shared settings
  reached claude only through `--settings`, which `zclaude profile shell`, `profile env` and the
  editor never passed, so hooks, permissions, the env block and the status line were silently gone.
  A profile's `settings.json` is now a managed copy of `~/.claude/settings.json`, refreshed on every
  start. A change Claude Code makes inside a profile (`/model`, `/permissions`) is folded back into
  `~/.claude/settings.json` by comparing against the copy zclaude last wrote, so the one file stays
  the home of your settings. Authentication keys, and for a Z.ai profile its model keys, are neither
  copied in nor folded back. `--settings` now carries only the router's endpoint and token.
- **"Use here" could not take effect.** It wrote `CLAUDE_CONFIG_DIR` into the workspace's
  `claudeCode.environmentVariables`, and current Claude Code declares that setting machine-scoped,
  which VS Code reads from user settings only. Folder pins replace it; the extension moves an old
  entry to a pin and removes it.
- **A resumed session lost what its transcript refers to.** Shared history now also shares
  `file-history` (rewind checkpoints), `paste-cache` (pasted text), `plans`, `tasks`, `todos` and
  `session-env`. Shared config also shares `plugins`, so `enabledPlugins` is kept, and `ide`, so a
  terminal session finds the editor. A profile that already had its own copy has it merged in;
  anything that would overwrite a different file is kept beside it as `<item>.unmerged-<time>`.
- **A launch from a shell pinned to one profile treated that profile as the shared setup.**
  `CLAUDE_CONFIG_DIR` naming a profile is now passed over when finding what profiles borrow from.
- Z.ai profiles can be chosen in the editor: `exec` puts the key in the process environment, so
  nothing is written into settings.

### The boundary, restated

zclaude still never writes a credential or `~/.claude.json`. It now writes two things under
`~/.claude`: your `settings.json`, only with changes you made inside a profile, and the shared
directories above, only by moving a profile's own entries into them. The contract test names both
writers.

## 0.3.1

**The router now says what it risks before it routes an Anthropic account.** It sends your
subscription logins through a local proxy, so requests reach Anthropic from zclaude's process rather
than from Claude Code, and Anthropic's
[legal and compliance page](https://code.claude.com/docs/en/legal-and-compliance) restricts third
parties intermediating Claude.ai credentials or routing requests through Pro and Max plan
credentials. Users of a similar proxy, better-ccflare, report accounts banned for it.

- `zclaude router on` prints the warning with that link and asks you to accept it, defaulting to no.
  Without a terminal it refuses unless `--yes` is passed.
- `zclaude router status` shows a `risk` line, and `--json` a `routesAnthropic` field, while any
  class routes to an Anthropic target.
- A table that only routes to Z.ai is turned on without the question: it uses a Z.ai key and no
  Anthropic login.
- The README and the website have a "Before you turn it on" section, which also names the two
  smaller things zclaude does with a subscription login outside Claude Code (usage lookups and the
  renewal job) and how to turn each off.

## 0.3.0

**zclaude no longer writes your default Claude Code login, and no longer copies a credential between
stores.** Each profile is its own `CLAUDE_CONFIG_DIR` with its own login lineage, and zclaude's job is
to start `claude` inside one. This removes the machinery that moved logins around, because that
machinery was the source of the bugs it was written to manage.

Anthropic refresh tokens are single-use and rotate. A login copied into two Keychain items has two
refreshers, and one of them gets `invalid_grant` and signs out (the same race behind
[anthropics/claude-code#61923](https://github.com/anthropics/claude-code/issues/61923)). `switch` and
`auto` put one login in two places by design. They also assumed zclaude was the only writer of the
global slot: any login made outside it, `claude /login` included, changed the slot under zclaude and
left its records wrong. On the owner's machine the slot held one account while zclaude believed another
was in it, and the background watcher made 622,000 polls and 238 "captures" over the mismatch. With
nothing global written there is no state to fall out of step.

### What went, and what replaced it

| Removed                                                                                    | Replacement                                                                           |
| ------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------- |
| the switch command, with status, restore, capture, dry-run and the backups it kept         | `zclaude profile shell <name>` or `eval "$(zclaude profile env <name>)"` for a terminal; "use here" in the VS Code item for an editor |
| the --switch flag                                                                          | the same                                                                              |
| the auto subcommands status, pick, config, edit, run, off, attach and detach; the --auto flag; the watcher, its leases and `~/.zclaude/auto.json` | `zclaude pick` says what Auto would launch; `zclaude auto` launches it; the router fails over mid-session |
| the built-in `zai` profile                                                                 | `zclaude add glm --provider zai`; a Z.ai plan is a named profile like any other       |
| the top-level login and logout commands, and the --login and --no-store flags              | `zclaude profile login <name>` and `zclaude profile logout <name>`                    |
| hand-written `~/.zclaude/profiles/*.env` profiles                                          | `zclaude add`; project values go in `./.zclaude/env`                                  |
| `ZAI_API_KEY` read at launch                                                               | read only by `zclaude add <name> --provider zai` where there is no terminal           |
| the renewal job's capture-back step                                                        | nothing: one login now lives in one place, so there is nothing to take back           |
| `ZCLAUDE_AUTO_DAEMON`, `ZCLAUDE_NO_STORE`, the auto watcher's flags (`--daemon`, `--self-lease`, `--pid`) | nothing                                                         |

### New commands

- `zclaude add [name]` creates a profile and signs it in as part of adding it. A sign-in that does not
  finish removes the half-made profile; `--no-login` skips the sign-in. Trusted folders come along
  when settings are shared, and MCP servers are asked about only when there are some.
- `zclaude remove [name]` shows a picker when no name is given. It refuses a profile with a running
  session unless `--force`, and needs `--yes` without a terminal. It deletes the profile's login and
  directory.
- `zclaude list` shows your default login first, as a read-only row of its own, then each profile.
- `zclaude rename <old> <new>` changes the name only. The directory and the login stay, because Claude
  Code names the Keychain item after the directory path.
- `zclaude pick [--class <c>] [--json]` prints which profile Auto would launch, and why.
- `zclaude auto` and the Auto row in the menu launch the Anthropic profile with the most room, ranked
  by plan size times headroom, with the tightest window binding and a 95% ceiling. The router's
  `"profile": "auto"` target uses the same ranking from `src/accounts/rank.js`.
- `a` in the launch menu adds a profile.
- Z.ai is only ever a named profile: `zclaude add glm --provider zai`, with `--api-key` to paste a key.
  Router `zai` targets use `zaiProfile`, or the first Z.ai profile when none is named.
- `zclaude sessions` now attributes sessions zclaude did not start by reading each claude process's
  `CLAUDE_CONFIG_DIR` (`ps -wwE` on macOS, `/proc/<pid>/environ` on Linux), where before they were all
  assumed to be on the global login.
- VS Code extension 0.7.0 shows every account and its usage. "Use here" pins a workspace's Claude Code
  to a profile by writing `CLAUDE_CONFIG_DIR` (absolute path) into Claude Code's own
  `claudeCode.environmentVariables` workspace setting, which needs Claude Code 2.1.284 or newer; "use
  default" removes it. It never moves the global login.

### Fixes

- A login made outside zclaude no longer confuses it, because it keeps no record of the global slot.
- The runaway watcher is gone with the watcher (622,000 polls on one machine).
- A Z.ai profile was reported as an Anthropic account in `list` and in the usage table; it now reads
  `z.ai coding plan` and never takes part in Auto.
- `--console` was parsed under the wrong key and never reached `claude auth login`. It does now.
- The usage parser reads the newer `limits[]` payload (`session`, `weekly_all`, `weekly_scoped`) when
  the flat `five_hour` and `seven_day` fields are absent, so per-model weekly caps show up on accounts
  Anthropic has moved to it.

### Breaking changes

- Scripts that call the switch command, the auto subcommands or the top-level login and logout fail.
  Use the replacements in the table above.
- A profile is no longer a thing you can hold in `~/.zclaude/profiles/<name>.env`; run `zclaude add`.
- A Z.ai key in `ZAI_API_KEY` no longer starts a session by itself; add a Z.ai profile first.
- Plain `claude` and the editor stay on whatever login `claude /login` last made. To use another
  account, start a shell with `zclaude profile shell`, or use "use here" in the editor.
- The VS Code extension 0.7.0 needs zclaude 0.3.0 and the reverse; update both.
- A profile that an older version filled by copying the global login shares its refresh token with it.
  zclaude will not refresh that copy; run `zclaude profile login <name>` to give it a login of its own.

The entries below were written before the 0.3.0 release and ship in it.


**glm-5.4 is the default primary model, with Z.ai's own auto-compact cap for it.**
Z.ai's coding plan now serves glm-5.4 with a 1M context window, so it joins
`MODEL_CONTEXT_WINDOWS` — the one table behind the `[1m]` suffix, the wizard's listing and
`CLAUDE_CODE_AUTO_COMPACT_WINDOW` — and becomes the primary model a fresh setup lands on.
Subagents and the fast helper stay on glm-5.3-flash, which Z.ai has not refreshed. Their own
`@z_ai/coding-helper` registry caps glm-5.4's auto-compact window at 512,000 rather than its
full context, and zclaude applies that override too (`AUTO_COMPACT_WINDOWS`), so a 5.4
session compacts where Z.ai expects it to instead of at 1M.

**The README opens the way the site does: the limit first, the tool second.**
It led with an abstract table describing how zclaude narrows the choice of
account, which only reads as interesting once you already know why you would
want that. It now opens with `claude` stopping at a five-hour window and the same
work continuing on a second account, then the four things people use it for, then
a "What it does not do" list that says plainly it gets you no extra quota. Quick
start went with it, having become a duplicate of the opening; its one unique
point, that anything zclaude does not recognise is passed straight to `claude`,
moved under Install where somebody has just finished installing.

The auto section bolded a lead-in on seven consecutive paragraphs and outweighed
the router it is a smaller feature than. Rewritten without the tic, 692 words to
about 450, losing no facts.

Sample output across the whole README used real addresses and organization names.
It now uses the same `work` / `personal` / `client` / `glm` cast as the website,
with `work` and `personal` sharing one address to keep the example that explains
why a company seat and a personal subscription need separate profiles.

The VS Code extension README told you to run `npm install -g zclaude`. That
package is not on the registry, so the command either failed or installed
somebody else's; it now matches the install commands the rest of the project
documents, and says that the status bar moves the machine's login while routing
is a separate thing that lives in the terminal.

**The website is rewritten around the problem instead of the feature list.**
It opened by describing what zclaude is; it now opens with what stops you: one
login per machine, and a five-hour window that ends your afternoon. A
side-by-side of `claude` hitting the limit and the same work continuing on a
second account says more in three seconds than the old page said in a screen and
a half. Then four things people actually do with it, each with the commands. The
page went from 5,730 words to 2,230, the feature grid from twelve cards to six,
and the FAQ from thirty-one entries to thirteen, all shorter. A new section says
what zclaude does not do, including that it gets you no extra quota, because a
page that only lists strengths is not useful to someone deciding.

The router log now records how many targets a request took, so a rotation leaves
a trace. Before this a request that failed on one account and succeeded on the
next logged one clean 200, and there was no way to see afterwards that anything
had happened. `zclaude router log` prints `2 tries` when it was more than one and
says nothing when it was one.

**The README is reframed around the router rather than
carrying a section about it.** zclaude was described as an account manager; it
now makes the account a steadily finer choice — once per machine with `switch`,
once per terminal with a profile, once per request with the router — and the
docs lead with that. The tagline, the package description, the `--help` line and
the banner follow. The site gains a router section with a real log, five FAQ
entries answering what it does, how it differs from a switch, what happens when
an account runs out, whether model versions get pinned and whether prompts are
recorded, and three cards at the top of the feature grid.

**The router: one Claude Code session, several providers and accounts.** `zclaude router serve`
runs a proxy on `127.0.0.1` that a launched session points at, and each request goes wherever the
route table says for its class of model. Sonnet-class work can be answered by a GLM model while opus
work rotates across Anthropic accounts, in one session, with nothing changed in Claude Code.

Session mode only. Machine-wide interception writes into Claude Code's own user settings and makes a
local process a dependency of every client on the machine; it is designed, not built, and
`router status` reports `session` rather than pretending.

- **No model version is written down anywhere.** Routes key on class, and a Z.ai target names a
  selector (`latest`, `latest:fast`) resolved against the live catalogue at request time. An exact id
  the provider has retired falls forward with a warning rather than failing an hour later with a 404.
- **Two kinds of 429, handled differently.** A quota 429 moves to the next target; a burst 429 waits
  out its `retry-after` and asks the same account again, because rotating throws away a warm prompt
  cache worth most of an agentic turn's input tokens.
- **One decision point.** Nothing reaches the response until an upstream has answered, so a failover
  is always possible before the first byte and never after it. The request body is held until then
  for exactly that reason.
- **Conversations stay where their cache is**, keyed on the system prompt, tool names and first user
  turn, for five minutes. A compaction changes that key, which releases the binding at the moment the
  cache it protected stopped existing.
- **The response body is never rewritten.** `message_start` keeps the upstream's model id, so a
  Z.ai-routed turn contributes nothing to the Anthropic burn estimator and an Anthropic turn still
  does, without anything special being written.
- **The local page** (`zclaude router open`) is loopback-only with a `Host` check, reached through a
  single-use sixty-second link traded for a cookie, and its request log is metadata only: no prompts,
  no responses, not behind a flag.
- `zclaude router on` / `off` turn it on for launches rather than making you
  edit `enabled` by hand. `--session-only` is accepted and is the only mode;
  `--machine-wide` is refused with the reason rather than quietly ignored.
- **The unified quota headers are a fraction, not a percentage, and reading
  them raw broke the thing they were added for.** Measured against a live
  account on 2026-09-23: `anthropic-ratelimit-unified-5h-utilization: "0.03"`
  on an account the usage endpoint reported at 3%. Every other number in this
  project is out of a hundred, so a spent window read as 1% used, the `>= 100`
  checks in `classifyThrottle` could never fire, and every quota 429 was
  classified as a burst. The router would then have paced a spent account
  instead of rotating off it, which is the exact mistake the two-kinds-of-429
  distinction exists to prevent. A value above one is still taken as a
  percentage, so this survives the scale changing.
- The weekly window has a reset header of its own
  (`anthropic-ratelimit-unified-7d-reset`), which an earlier reading assumed it
  did not; it is read now, and it is fresher than whatever the endpoint last
  said. Each window also reports its own status, which says *which* window
  finished, and that is the difference between sitting an account out for
  twenty minutes and for four days.
- **`observeUsage` folds the quota headers a routed response already carries
  into the usage cache.** `anthropic-ratelimit-unified-*` arrive on every Max
  response, so a routed session produces a fresh reading of its own account for
  free, and the picker, the watcher and the VS Code status bar all get better
  numbers with no extra requests. It is a merge and never a replacement: the
  headers know two percentages and nothing else, so the scoped per-model limits,
  the credit balance and the weekly reset time that only the endpoint reports
  survive it. A reading older than what is cached is discarded, because
  responses land out of order, and it is throttled to a percentage point or
  thirty seconds per account, because an agentic session produces several
  responses a second and each write is a lock acquire on a file the menu, the
  watcher and the editor extension all share.
- `zclaude sessions` marks a routed session. Its profile name is where it
  started, not where it is, and reading that column to decide where to launch
  the next one would be wrong.
- Four structural rules the router had in comments are now contract tests: it
  spawns nothing (a forked child inherits the listening descriptor, which is the
  one real way to strand a port), it imports statically (install.sh does
  `rm -rf "$APP_DIR"` under a running process), it names no bind address but
  loopback, and it commits a response in exactly one place.
- `busyProfiles` now filters out routed sessions. A routed session authenticates with a local token
  and never reads its profile's OAuth credential, so counting it as a refresher would leave that
  account's token to expire while the renewal job stood politely aside. The null-means-everything-is-
  busy contract is unchanged.
- The shared-settings copy now strips **and injects**. Stripping alone left the user's own settings
  tier supplying `ANTHROPIC_BASE_URL`, and that tier beats the child environment, so a Z.ai profile
  on a machine with a proxy configured would have been routed somewhere nobody asked for.
- `conflictsIn` takes an `outranked` set, so a key zclaude writes into the `--settings` tier is not
  reported as a conflict against a lower tier. Managed settings are never suppressed. Without this,
  turning the router on would nag on every launch, and people would set
  `ZCLAUDE_ALLOW_SETTINGS_OVERRIDE` permanently and lose the check that matters.

**`zclaude models` asks each provider what it has, instead of printing a list compiled when the
tool was written.** The old command filtered a hardcoded table by a Z.ai key, so a model released
last week was invisible and a machine with no Z.ai plan got an error rather than an answer. Measured
while building this: `claude-opus-5-5` had been out for two days and appeared in no table in this
repository.

`src/router/catalogue.js` is the first piece of the routing work and stands on its own. Anthropic
publishes `GET /v1/models`, which accepts the OAuth token a subscription login already carries and
reports each model's release date and context window, so the window no longer has to come from
`MODEL_CONTEXT_WINDOWS`. Z.ai publishes ids only.

- Newest first. Z.ai gives no dates and answers alphabetically, which put its oldest model first, so
  the version numbers in the id are the fallback ordering and a plain id sorts ahead of its flash
  variant. Without that, "the latest model" would have meant `glm-4.5`.
- Cached for six hours in `~/.zclaude/models.json`; `--force` asks again. A stale live answer beats
  the built-in table, because ids that were real an hour ago are worth more than ids from a table
  that never knew them. Every block says which it is showing.
- Listing models never mints a token. An account whose access token has lapsed is skipped rather
  than refreshed: a model list is not worth spending a rotation, and `src/swap/lineage.js` explains
  at length what a second refresher costs.
- `zclaude models` gained `--json` and `--force`, answers for every provider, and exits 0 when a
  provider cannot be reached rather than failing the whole command.

`ZAI_API_KEY` is now read in one place (`explicitZaiKey` in `src/store.js`) rather than twice, so the
catalogue and the rest of the CLI cannot disagree about which key applies.

**Four log categories that were being dropped.** `src/logger.js` keeps a fixed list of category
names and silently ignores anything else, while the source has been logging to `auto`, `sessions`
and `vscode` for releases. `ZCLAUDE_LOG_CATEGORIES=auto` returned an empty log rather than saying it
did not know the name. All four are now listed, `router` included.

**A profile is an account now, and a sign-in that lands on a different one is
undone.** One email holds two accounts: a company seat and a personal
subscription share an address and an `accountUuid`, sit in different
organisations, and are metered apart. Claude Code's consent screen offers both,
one click apart. Pick the wrong one and nothing afterwards looks wrong — the
address matches, only the organisation name differs, and the usage numbers are
simply the other plan's. On this machine it turned two profiles into two names
for one quota, and the only symptom was two rows of identical percentages.

The first sign-in records which account the profile is for, by both uuids, in
`~/.zclaude/profiles.json`. Every later one is checked against it:

- A sign-in onto a different account is refused and **rolled back**. The
  snapshot is taken before the browser opens, and the previous credential,
  the plaintext fallback and the identity block all go back. `--rebind` accepts
  the new account on purpose.
- A sign-in onto an account another profile already means is refused too, by
  binding or by the login that profile is holding. That is the pair that
  reports one quota under two names.
- A rollback is only promised when the snapshot could read the old login. A
  Keychain that would not answer says so and leaves the new account in place
  rather than half-restoring.
- An identity with no uuids cannot be judged, so the login stands and the
  profile stays unbound, with a line saying why. Refusing there would be a dead
  end over a file nobody can edit.

The account can still change from outside zclaude, through `/logout` in a
session or a plain `claude` run in that config directory. `zclaude <profile>`
warns and starts anyway; refusing would leave you mid-task with nothing to run,
and what is wrong is the reporting rather than the session. `profile list`,
`profile show`, `profile doctor`, the editor's hover and its click list all say
which account the profile is for and which one it is holding.

- `zclaude profile rebind <name>` ties a profile to the account it holds now.
  It is also how a profile made before this existed gets a binding, though a
  first launch does that on its own when the account is not already spoken for.
- `profile list --json` and `profile show --json` carry `binding`:
  `state` (`unbound`, `matches`, `drifted`, `unknown`), `boundTo`, `signedInAs`.
- Whether a rollback is possible is judged by where the login actually lives.
  A machine with no Keychain keeps it in `.credentials.json`, which restores
  perfectly well; asking `security` there fails and means nothing, and judging
  by that alone declined every rollback on Linux.

**Two profiles signed in to one account now say so, in the editor and in the
terminal.** One address can hold two accounts: a company seat and a personal
subscription are separate organisations with separate quotas, and zclaude has
always kept those apart by both uuids rather than by the address. Two profiles
signed in to the *same* account are a different thing. They share one quota, so
every window matches to the percentage point, the organisation under each name
is identical, and nothing on screen says why. It reads as the numbers being
broken.

`zclaude auto status` had the only check, which is the one surface nobody was
looking at. Now:

- `profile list --json` carries `sameAccountAs` on every row, and
  `profile list` prints it under the name.
- `profile doctor` reports the pair and names the likely cause, which is a
  sign-in that picked the wrong organisation on the consent screen.
- The editor's hover puts a line above the table, once per pair, and the cell
  that normally carries the organisation says `same as <other>` instead. That
  cell exists to tell two profiles on one address apart, and when the account
  is the same the organisation no longer does.
- The click list says it before you pick, beside any reason the row cannot be
  switched to.

`profile list --json` identities gained `accountUuid` and `organizationUuid`,
because the email and the organisation name cannot answer this and the
extension had nothing else to go on. The grouping moved to `sameAccountGroups`
in `src/swap/identity.js`, beside `sameAccount`, which decides the same
question one pair at a time.

**`CLAUDE_CONFIG_DIR` no longer moves the global slot's config file while
leaving its Keychain item behind.** Found by running `zclaude renew run` inside
a `zclaude work` session, which is a shell where that variable is set: the
capture step read the identity out of `$CLAUDE_CONFIG_DIR/.claude.json` and the
credential out of `Claude Code-credentials`, decided the pinned profile owned
the global login, and wrote the global account's credential over that profile's
own. One command, one login destroyed, no race involved. It has been that way
since `switch capture` existed, and it is the likelier cause of a profile that
reads as signed out for no reason.

The global slot is the default installation's login by definition. Its Keychain
item carries no directory hash and that variable does not move it, so
`configFilePath()` now always answers `~/.claude.json` and never follows the
variable either. `swapStatus`, `captureBack`, `switchTo` and `restore` all go
through it, and the built-in `claude` row is labelled from it, so all five now
name the account whose credential they are actually holding. `zclaude switch`
from inside a pinned shell moves the default login, which is what it always
claimed to do.

A profile this already overwrote holds another account's token and reads as
that account. Launch it: Claude Code refreshes its own login and writes the
right credential back. If its refresh token was spent in the meantime,
`zclaude profile login <name>` is the repair.

**zclaude no longer refreshes a login that something else is holding.** A
profile whose account also holds the global login is one refresh token living in
two Keychain items. Usage polling and the renewal job refreshed the profile's
copy; Anthropic rotates the refresh token on every use and retires the old one
at once, which left the global item holding a token the server rejects. Claude
Code reads that item, and it answers `invalid_grant` by signing out, so an
editor that had been working all morning suddenly asked for a login. The same
thing killed a profile outright when it was the second copy that got spent.

The new rule lives in `src/swap/lineage.js`. A login is a *lineage*, named by a
fingerprint of its refresh token, and zclaude mints the next token in one only
when nothing else can be holding it:

- The global slot is Claude Code's. The CLI, the VS Code extension and the
  desktop app all read it, and the extension keeps what it read in memory and
  refreshes on its own clock without taking any lock
  ([claude-code#61923](https://github.com/anthropics/claude-code/issues/61923)),
  so there is no lock that would have made this safe. That account is read-only
  to zclaude now, however close to expiry it is.
- A profile with a session running is that session's, for the same reason.
- When it cannot tell what is running, it declines. Not knowing has to read as
  "something is", or the one case this exists to prevent is the case it misses.

When zclaude does refresh, the new credential goes into every store that held
the old one in a single pass, including the plaintext `.credentials.json`
fallback wherever one already exists. Claude Code reads both stores and prefers
whichever is unexpired, so updating the Keychain alone lets a stale file win
([#98334](https://github.com/NousResearch/hermes-agent/issues/98334) has the
read order). A store that could not be written is named in the result rather
than logged and forgotten; it is a login that will stop working.

Around that:

- `zclaude renew` reports these as `left alone`, with the reason, instead of
  silently doing nothing.
- Two profiles registered on one account are renewed once. The fan-out has
  already written the second, and refreshing it again would rotate a token that
  is current.
- Reading usage no longer replaces a token that is merely due for a refresh.
  The five-minute buffer exists so a token cannot die mid-request; there are
  still five minutes of it left, and spending them costs nothing.
- The usage poller takes zclaude's credentials lock around a refresh. It had
  been writing a credential with no lock at all, which could hand a switch the
  token the server had just rotated away.

An account already signed out by the old behaviour needs signing in again:
`zclaude profile login <name>`. Nothing can revive a retired refresh token.

**The extension's minimum zclaude is 0.2.56**, the first version with that rule.
An older CLI behind a newer extension is how the sign-outs happened, so the
editor says which one to update.

**The extension's minimum zclaude is 0.2.53**, the version that first had
`auto pick`. It had been left at the one that first had `switch`, so an older
install answered that one call with "`zclaude auto pick` is not a command" and
the editor reported "No account could be chosen" — blaming the accounts for a
version mismatch. The gate for that already existed and simply had not been
moved. When a lookup does fail, the reason zclaude gave is now what you see.


**Auto is a row in the hover's table**, alongside the accounts, saying which one
it would use and why, with a `use` link. It was only in the click list before,
which is the less-visited of the two surfaces and the reason it still looked
absent: the hover is where the accounts are, so that is where a profile you can
pick belongs.

The row asks a different question from the watcher status line below it.
`auto status` says whether to move the session that is running; `auto pick` says
where a new one would begin. The row is about starting, so it shows the second.
When the answer is the account already in use it says so and offers no link, and
a link that changes nothing is worse than no link.


**Auto is a profile you pick**, not a mode you switch on. It is the first row in
the launch menu and an entry in the editor's list, and choosing it is the same
kind of choice as choosing a profile: "whichever account has the most room"
instead of naming one.

The previous shape was a footer toggle in the terminal and nothing at all in the
editor, which is why auto appeared not to work there. That was the wrong read of
what it is. It resolves at launch, says which account it picked and why, and
turns rotation on for that session — picking Auto is saying you do not want to
think about which account this runs on, including later when the one it picked
fills up.

- `zclaude auto pick` prints the answer without launching anything. Both the
  menu and the editor's list go through it, so they cannot disagree.
- Least-used is measured in work rather than percentage: 3% of a Max 20x seat is
  nine times the room left in 55% of a 5x seat.
- It never refuses. With nothing free it still names the account that comes back
  first, and if no account can be read at all it falls back to the global login
  rather than standing between you and Claude Code.


**`a` in the launch menu toggles auto**, and Enter launches the highlighted
profile in that mode. A toggle rather than a row of its own, because auto is a
mode: a row labelled "Auto" meaning "any of the above" is the kind of thing
nobody can explain afterwards.


- **`zclaude auto edit`** opens the inventory in `$VISUAL` or `$EDITOR`, creating
  it first so you never get an empty buffer with no schema in it, and re-reading
  it afterwards so an edit that does not parse is said out loud rather than
  discovered later by a watcher quietly falling back to its defaults. The editor
  value is tokenized rather than handed to a shell: it comes from the
  environment and can contain a semicolon.
- **The status bar marks a rotation while one is happening** and at no other
  time. A watcher that is only watching gets no extra glyph — a permanent one is
  noise, and one that spins for ever is the most irritating thing an extension
  can do.
- **What this is, said plainly**, in the README. Holding several accounts is not
  a ToS violation; zclaude's own process does call the usage endpoint with your
  token, auto mode multiplies how often; and rotating to keep working past a cap
  sits closer to "limit evasion" than switching by hand. That is a judgement you
  are making, which is why nothing rotates without a session that asked for it.


A real rotation, watched end to end: `work → max`, waiting ninety seconds for
a quiet moment first, then settling on the new account instead of hopping back.
The slot was put back afterwards with `zclaude switch`.

**The inventory's `ladder` was read, validated, clamped and then ignored.** The
policy used its own constant, so editing the file did nothing — in `auto status`
and, separately, in the watcher, which never loaded the inventory at all and so
disagreed with `auto status` about the same accounts. Both now take the ladder
from the file, and the watcher re-reads it every cycle so an edit applies without
a restart.


`zclaude --auto <profile>` launches a session that has asked to be rotated, and
`zclaude auto run --dry-run` proves the policy on real accounts without moving
anything.

- **The session's lease is the session's process.** It lives exactly as long as
  Claude Code does, so nothing has to remember to clean up: when the session
  ends the pid goes and the lease with it. Auto mode never blocks a launch
  either — a watcher that cannot start is a reason to say so and carry on.
- **`--auto` is a flag, not a subcommand.** After a command group the parser
  rejects any unknown `-` argument, so `zclaude auto --resume <id>` would die on
  the flag somebody starting a long session is most likely to type.
- **The dry run does everything up to the write, and then nothing.** It spends
  no quota and moves no login, and its decisions are recorded as neither a
  success nor a failure, because they did not happen.

Run against real accounts, the watcher repaired a login on its first cycle.
`work` had been reading `login expired` for two days: Claude Code had rotated
the token in the slot and the profile's own copy was a generation behind. One
`captureBack` took the live credential back, and the account went from `dead` to
5h 27% / week 50% / Fable 73%. That is the rot the plan put a capture in *every*
cycle for, rather than trusting a six-hourly job that was never installed.


The editor holds a lease, so the watcher stays up while a window is open, and
the hover says what it is doing. A window can only ever ask it to **watch**: an
open editor is not consent to move the global login.

- **One predicate decides what can hold the global login**, shared by the
  hover's action column, the click list and the scheduler. They used to
  disagree: the list offered `switch` on a Z.ai row and three layers below it
  refused. Safe, and still wrong — a list should not offer what it knows will be
  turned down. Such a row now says why before you pick it, and picking it
  explains rather than tries.
- `zclaude auto attach [kind] [id] --pid <n>` holds or renews a lease, and
  `auto detach <id>` gives one up. The pid matters: the lease belongs to the
  process that wants the watcher, not to the short-lived `zclaude` that records
  it, which would otherwise be reaped on the next read.

One guardrail failure found by running it: **an editor attaching started a
watcher that granted rotation.** The daemon always took a `manual` self-lease,
whoever started it, so an open window silently became permission to move the
login — the exact thing the two lease kinds exist to prevent. The self-lease is
now only taken when somebody asked for a watcher by name.


The watcher runs. `zclaude auto run` starts it in the background, `auto off`
stops it, and `auto status` says what it is doing. It still only rotates when
something holds a lease that grants it: an editor window watching is not consent
to move the global login.

```sh
zclaude auto run     # start it; it exits when nothing holds a lease
zclaude auto status  # what it is doing, and what it would do next
zclaude auto off     # stop it, leaving the login where it is
```

- **The cycle is separate from the process that runs it.** Every call that
  touches the world is injected, so the decisions are tested without a timer, a
  signal or a Keychain anywhere near them.
- **Detaching is a safety requirement.** Every output path here writes to
  stderr, which for a launcher is Claude Code's own terminal, so a rotation
  warning would scribble over a full-screen TUI. And a `^C` reaches the whole
  process group: that signal landing between writing a credential and splicing
  an identity would leave the slot holding one account's token under another's
  name, because a signal is not an exception and nothing rolls back.
- **A switch is verified after the fact.** `switchTo` rolls back a failed write
  and swallows a failed rollback, so the slot is re-read afterwards; a mismatch
  stops the watcher and points at `switch --restore` rather than attempting an
  unattended repair on a state nobody understands.

Three bugs a first live run found, none of which the tests could have:

- **`decide` was the one dependency the cycle never awaited.** The live wiring
  imports the policy lazily, so it returns a promise; unawaited, `.action` is
  undefined, every branch falls through, and the watcher reports that it is
  rotating while deciding nothing for ever.
- **The lease died with the launcher.** `auto run` took a lease for the shell
  that started the watcher, and that shell exits immediately, so the watcher
  found nothing wanting it and began counting down. It holds its own now.
- **A leaked file descriptor.** The log handle passed to the detached child was
  never closed, and Node treats a garbage-collected `FileHandle` as an error.


`zclaude auto status` shows which account rotation would use, and why. It reads
only: the decision is built and tested, the daemon that would act on it is not,
and the first line of the output says so.

```
rotating    no — not built yet. This is what it would do.
holding     work
leave at    95%

  profile   plan                     tightest       capacity
  work      default_claude_max_5x    dead
  studio    default_claude_max_5x     55% weekly    2.00 left
  max       default_claude_max_20x     3% weekly    18.40 left

would       switch to max: work cannot be used: its login expired
```

- **Capacity, not percentage.** The plan size comes off the credential, so 3% of
  a Max 20x seat reads as nine times the work left in 55% of a 5x seat. An
  unrecognised plan weighs 1, the smallest there is.
- **`--class fable`** asks the same question for a different model class. An
  account with Fable spent and Opus untouched reports no room for one and plenty
  for the other.
- **`zclaude auto config`** reads the inventory at `~/.zclaude/auto.json`, and
  `auto config init` writes the defaults out with a `_readme` explaining each
  key. Unknown keys are named rather than swallowed, clamped values say which
  key changed, and a malformed file is one warning plus the built-in defaults.

Two bugs that only showed up once it ran against real accounts:

- **A dead login was reported as 0% and the answer was "stay".** Nothing checked
  whether the account currently holding the slot could serve at all, so the
  worst possible account looked like the emptiest. It is now left immediately,
  with no wait for a quiet moment, since the session on it is about to fail.
- **Two profiles sharing an account uuid were called the same account.** A
  company seat and a personal subscription on one login share that uuid and
  differ only by organisation, and they are metered entirely apart. The check
  now keys on both, matching what `sameAccount` has always compared.


Moved to the Gramini Labs organisation: `gramini-tech/zclaude`, published at
`gramini-tech.github.io/zclaude`, with the VS Code extension now
`gramini-labs.zclaude`.

**The install URL has changed.** GitHub redirects the git URLs after a transfer
but not the Pages ones, so `https://vipincr.github.io/zclaude/install` stops
answering and an already-installed copy cannot `self-update` its way across —
the old URL is baked into it. Run the new one once on each machine:

```sh
curl -fsSL https://gramini-tech.github.io/zclaude/install | bash
```

`github.com/vipincr/zclaude` and `npx github:vipincr/zclaude` keep working
through GitHub's own redirect.

**The extension id has changed**, so an installed `vipincr.zclaude` is not
replaced by the new one and would sit beside it as a second status bar item.
Remove it first if you have it: `code --uninstall-extension vipincr.zclaude`,
then `zclaude vscode install`.


An expired login is now something you can act on where you find it, rather than
a row that reports a problem and stops.

- **`s` in the launch menu signs the highlighted profile in**, then carries on
  into it. The key appears only on a row that needs it, and the detail line
  under the cursor names the command either way.
- **The editor hover shows `sign in` in place of `switch`** on a row whose
  login has expired, and it opens a terminal with the command typed. Switching
  is deliberately not offered: it would put a login in the global slot that
  cannot answer.
- `profile list --usage` prints the fix under the state.
- The two built-in rows are treated as what they are. `zai` goes through
  `zclaude login`; the plain `Claude Code` row is the default installation's own
  login, which Claude Code asks for itself, so nothing is offered for it.

Underneath, work towards rotating accounts by usage, all of it invisible so far:

- **`captureBack` takes the locks it always needed.** The renewal job called it
  unlocked, so a switch landing between its identity read and its credential
  read could file one account's token under another profile. It now also
  re-reads the identity and refuses if the slot changed hands.
- **The usage cache is written once per lookup round, under a lock.** It was one
  unsynchronised read-modify-write per profile, so the slowest to finish
  reverted the others — including a `Retry-After` another had just recorded.
- **A 429 now holds back the account that earned it**, not the whole machine.
  The machine-wide backoff is kept for a limit that catches two accounts at
  once, which is the case that says it is not per-account.
- **Backups can be pinned and are never pruned.** The ring keeps ten, so
  anything switching on a timer would push the login you started with out of
  reach of `switch --restore`.
- `rateLimitTier` is read off the credential and the plan tier off the identity,
  which is the only machine-readable statement of how large a plan is:
  `subscriptionType` says `team` for a 5x seat and a 20x seat alike.

## 0.2.37

The popup is a hover, because that is the only anchored surface an extension
has. Established rather than assumed: VS Code renders Copilot's version of this
panel with an internal `DomWidget` that extensions cannot reach, and there is no
API to open a hover on command.

- **The status bar hover is the panel now.** A table with a coloured bar per
  window, the percentage, when it comes back, the sessions on each account, and
  `switch` as a link on every row that can take one — plus Refresh, Add, Remove
  and Restore. The bars are two coloured `span`s filled with figure spaces,
  which is what VS Code's hover sanitiser allows; `var(--vscode-…)` colours are
  stripped by it, so the chart colours are written out.
- **Clicking opens a plain list of accounts.** Names and who they are, nothing
  else. That is the one thing a QuickPick is good at, and everything that could
  not render in it has moved to the hover.
- The editor tab is gone. A webview panel could draw the UI but not sit where
  it belonged.
- Fixed: a window 59 minutes from resetting said "60m".
- Every cell in the hover's table is two lines, and exactly two. A hover cell
  cannot be told how to align vertically — no `valign`, and `style` reaches a
  `span` but never a `td` — so cells of different heights settled at different
  baselines and the rows looked broken. The clock sits on the second line in
  `<small>`, with hard spaces so it cannot break in the middle, and the
  organisation fills the second line under each name, which is what tells two
  profiles on one address apart. Bars are five cells.

Extension 0.6.0.

## 0.2.35

Clicking the status bar item opens a panel now, and the terminal menu draws the
same table.

- **A webview panel replaces the QuickPick.** Clicking `zc` used to drop a list
  from the top of the window that could not show what it was there to show: it
  renders in the proportional UI font, gives each row one clipped line and takes
  no styling, so a gauge drawn in it said nothing about its value. The panel has
  a real bar per window, coloured by how close it is to stopping you, the reset
  time beside each one, the sessions on each account, and a Switch button per
  row. Refresh, Add, Remove and Restore are along the bottom.
- **The 5-hour and the week each carry their own reset.** They run out on
  different clocks, so one shared "resets" column could only ever answer half
  the question. A per-model window resets with the week it belongs to, so it
  does not repeat that time.
- **The terminal menu draws the table too.** A terminal is monospace, so the
  columns are simply columns. It gives up columns rather than wrapping when the
  window is narrow, because a wrapped row would put the cursor on the wrong
  line: the session count first, then the per-model windows, then the clocks,
  then the gauges themselves. Below about 45 columns there is no room to draw,
  and the numbers alone are still the answer. A long
  name is cut in the table and spelled out on the detail line under the cursor.
- The hover on the status bar item keeps the same table in a fenced block, for
  a look without a click.

Extension 0.5.0.

## 0.2.33

The VS Code list was, as reported, "a bit haphazardly organized" — and the first
attempt at fixing it was worse, so this is the second.

- **The gauges live in the status bar hover, and they are real gauges.** A
  fenced block renders monospace, so a run of blocks is a bar, a space is a
  space and columns are columns: a row per account, a column per window with its
  percentage, the reset of whichever window is closest to stopping you, and how
  many sessions are on it. Switch and Refresh are links in the same panel.

  ```
     profile    5-hour           week             Fable            resets  sessions
     chinese    ██░░░░░░░░  16%  ███████░░░  71%         –         5d 14h
   › work       █████░░░░░  50%  ███░░░░░░░  31%  █████░░░░░  50%  1h 36m  3 open
     studio     ░░░░░░░░░░   0%  ██████░░░░  55%  ██████████ 100%  5d 5h
  ```

- **The list keeps the numbers alone.** It is drawn in the editor's UI font,
  which is proportional and has no styling hook, so nothing there can be lined
  up or drawn: an attempt with heavy and light rules rendered as one unbroken
  line whatever the value, and a reset clock after each window pushed rows off
  the end where they were clipped.
- The terminal menu, which *is* monospace, pads its percentages into real
  columns and puts one reset clock at the end of the row rather than one after
  each window, where it shifted every later column on every row.
- Credit that nobody has stopped being repeated on every row. `credits spent` on
  four rows of an account that never enabled it says nothing and costs the width
  the numbers need; `profile list --usage` still spells it out.

Extension 0.4.0.

## 0.2.28

Two fixes for a status bar item that was installed, active, and useless.

- **The extension could not run zclaude at all when VS Code was started from
  the dock.** zclaude is a Node script beginning `#!/usr/bin/env node`, and a
  GUI-launched editor on macOS has `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, which
  has no node on any machine using Homebrew, nvm, volta or fnm. Every call came
  back "env: node: No such file or directory". The extension now runs zclaude
  with the binary's own directory on PATH — npm installs a tool beside the node
  that installed it — plus the usual places a node ends up.
- **The item appeared only after two subprocess calls had succeeded**, and was
  never shown at all if either failed, with the error swallowed. It is now on
  screen synchronously when the extension activates, and stays there saying
  something is wrong rather than vanishing, with the reason in the zclaude
  output channel.

- The status bar item leads with `zc` instead of a generic person icon. It read
  as `$(account) vipinr`, which in a row of other extensions' icons looks like
  somebody's username and says nothing about what put it there.

- **"Switching Claude Code to …" stayed on screen after the switch had
  finished.** The success notification was awaited inside the progress scope,
  and `showInformationMessage` resolves when the notification is *dismissed*,
  not when it appears — so the progress sat there until you clicked the message
  away. Messages now come after the progress closes, and nothing that waits on a
  person happens inside it. The switch itself takes about a fifth of a second,
  so it reports progress in the status bar rather than in a popup.

Extension 0.3.3.

- **A profile whose account also holds the global login went stale on its own.**
  Claude Code refreshes the token in the slot as it works and the server rotates
  the refresh token into the global Keychain item; the profile's own copy is
  then a generation behind and the server rejects it, which reads as "login
  expired" and is nothing of the sort. Found on a live machine, where `work`
  held a superseded token while the slot's was good for another eight hours. The
  renewal job now takes the live credential back into the profile that owns the
  account before it judges anything, `profile doctor` reports when that is
  needed, and the capture only ever moves forwards so a profile holding the
  newer token keeps it.

## 0.2.26

Knowing which accounts are already in use.

- `zclaude sessions` lists what is running, on which account, and whether it is
  working or idle. The menu marks a busy profile before you pick it, and
  launching one that is already in use says so and carries on — information
  rather than a gate, since two sessions on one account is a reasonable thing to
  do as long as it is a decision.
- Each launch writes one file under `~/.zclaude/sessions/`, not a shared list:
  two terminals starting at once cannot race for it, and a crash leaves one
  orphan rather than a corrupt file. A session counts as live only when its
  process id exists *and* that process still started when the record says it
  did, because a recycled id would otherwise leave an account looking busy for
  ever. Dead records are cleared away by whatever reads the list next.
- Busy and merely open are different questions. Claude Code appends to its
  transcript as a conversation goes, so the newest transcript under that
  session's own project directory is when the account last did work; five
  minutes of quiet reads as idle.
- Sessions zclaude did not start are counted too. They cannot have a config
  directory of their own, so they are all on the global login and are attributed
  to whichever profile holds it.
- Limits, stated rather than discovered: this is one machine, and tracking never
  gates a launch — a session that cannot be recorded still runs. Turn the whole
  thing off with `ZCLAUDE_NO_SESSIONS=1`.
- The installer copies a local checkout through an archive file instead of
  `tar | tar`. A read that stumbled killed the writer with EPIPE and reported
  only "tar: Write error", which named neither end; it now retries once and, if
  it still fails, says what tar actually said. Twice on CI runners was enough.

## 0.2.25

Usage now says when, not just how much.

- Every window carries its reset time: the rolling 5 hours, the week, and each
  separately metered model week. Shown as a countdown and as a wall-clock time
  in your own zone, converted from the UTC the endpoint answers in. A clock
  appears on a row only when that window is at half its limit or more, because
  one on every window buries the numbers it sits beside.
- Pay-as-you-go credit, which the API calls extra usage, is read and shown:
  what is left when it is switched on, `credits spent` when the account has run
  out, `credit limit reached` when a spend limit stopped it. An account that
  never turned it on says nothing, since that is a choice rather than news.
- `zclaude profile list --usage` spells each window out on its own line with
  the exact local reset time; the menu does the same under the highlighted row,
  and the VS Code hover in its tooltip. The name column in the menu is now
  sized from the numbers actually being shown rather than a fixed reserve, so a
  quiet day gives names their full width.
- No timeago dependency: `Intl.DateTimeFormat` handles the zone and the locale,
  and the countdown is a dozen lines. The VS Code extension ships no
  dependencies at all and would have had to bundle one.
- A reset time already in the past is left off rather than counted down to, and
  a null amount from the endpoint stays null instead of becoming a confident
  zero balance.

## 0.2.23

- **Fixed: the built-in Z.ai entry could adopt a profile's key.** With no key of
  its own it fell back to a lookup that searched the Keychain by service alone,
  and `security` answers that with whichever item carries the service — since
  profiles, somebody else's. The menu then showed one plan's usage twice, under
  the built-in row and under the profile that actually owns the key. The legacy
  lookup now searches only the two account names a pre-profiles key could sit
  under, and `profile doctor` reports a copy an earlier version already made,
  along with the `zclaude logout` that removes it.
- The menu's built-in `Claude Code` row names the account the global login
  currently holds, so a profile for that same account no longer reads as a
  duplicate of it.
- The usage cache no longer outlives the login it belongs to. Old numbers are
  worth keeping when a lookup merely fails, and not when it comes back with a
  definite "signed out" or "login expired" — a cache that kept them would have
  gone on reporting the borrowed plan above long after its key was removed.
  Backoff also stops relabelling a row that has a reason rather than numbers,
  which used to render as a blank line.

## 0.2.18

Switching the global login, and three things that make that useful.

- `zclaude switch <profile>` moves the login that plain `claude`, your editor's Claude Code
  extension and every other tool that shells out to Claude Code uses. Two things move and nothing
  else: the credential in Claude Code's Keychain item and the `oauthAccount` block of
  `~/.claude.json`. Both are backed up and read back before anything is overwritten, the login being
  replaced is captured back into the profile that owns it so a token Claude Code rotated is not
  stranded, and Claude Code's own refresh locks are held throughout. `switch --status`,
  `switch --restore`, `switch capture` and `switch <name> --dry-run` round it out; `--switch <name>`
  is the flag spelling.
- Plan usage where the decision is made. The menu you get from bare `zclaude` now shows each
  account's 5-hour, weekly and per-model percentages, fetched in the background behind a spinner and
  filled in per row as they land, with `r` to re-fetch. `zclaude profile list --usage` prints the
  same numbers, and `--force` skips the cache. One cache and one `Retry-After` backoff are shared
  across every surface, so the CLI and the extension cannot saturate the endpoint between them.
- `zclaude renew install` schedules a job — a LaunchAgent, a systemd user timer or a crontab line —
  that refreshes only the profiles within two hours of expiring. It works one at a time, never
  touches the global login, and quarantines a profile at the first refresh token the server rejects
  rather than retrying it every six hours. Deleting the last Anthropic profile removes the schedule,
  and so does every uninstall path.
- A VS Code extension: `zc` in the status bar with the signed-in account, and one click for the list
  of profiles with their usage, plus add, remove, restore and refresh. It works in VS Code,
  Insiders, Cursor, Windsurf and VSCodium, and holds no credential logic — it asks `zclaude` for
  `--json` and renders the answer. `zclaude vscode install|uninstall|status` manages it, the
  installer offers it when it finds an editor (`ZCLAUDE_INSTALL_NO_VSIX=1` to skip), and the
  packaged vsix is committed and ships in the npm package rather than coming from the Marketplace.
- The "zclaude never writes under `~/.claude`" claim is now the precise one everywhere it appeared:
  never, except the switch you ask for by name. The contract test that enforced it names the single
  file allowed to write there instead, and `test/swap.test.js` proves a switch changes no other key
  of `~/.claude.json` and no file under `~/.claude`.

## 0.2.10

- `zclaude <profile>` starts a profile: `zclaude work -p "..."` is `zclaude --profile work -p "..."`.
  The first word is taken as a profile only when one by that name exists, so claude's own arguments
  still pass through, and a name that matches nothing brings up the menu with the arguments intact.
  Claude Code's command names are reserved, so a profile can never shadow `zclaude mcp list`.
- The menu and `profile list` show which account each profile is signed in as, including the
  organization. Two profiles can hold one login and still be two accounts to bill, which is what a
  company seat and a personal subscription on the same address are; a personal organization reads as
  `personal`. The identity comes from each profile's own config file, so picking from the menu never
  waits on the Keychain.
- `zclaude profile env` prints PowerShell syntax on Windows, and the installer's uninstall signs
  every profile out of Claude Code.
- Documented how arguments reach Claude Code: a profile name, like `--`, ends zclaude's own options,
  so `zclaude work --resume <session-id>` and `zclaude work --verbose` are claude's while
  `zclaude --verbose work` is zclaude's. Session ids belong to a config directory and follow the
  profile, and a profile that shares config already passes `--settings`, which a file of your own
  overrides because claude reads the last one.

## 0.2.0

Profiles: several Claude Code accounts on one machine, each scoped to the terminal it runs in.

- `zclaude profile add|list|show|login|logout|shell|env|remove|doctor`. A profile is a name, a
  provider (`anthropic` or `zai`), its own config directory under `~/.zclaude/profiles/<name>/home`,
  and its own credentials. `--profile <name>` launches one; the menu lists them alongside the
  built-in `claude` and `zai` entries.
- The default profile never sets `CLAUDE_CONFIG_DIR`, so your existing login and the VS Code
  extension are untouched. An inherited value is reported by `status` and `profile doctor` instead of
  being overwritten.
- Sharing, chosen per profile and defaulting to both: settings (agents, commands, skills, rules,
  output styles, workflows, themes and `CLAUDE.md` as symlinks, plus a filtered `settings.json`
  passed with `--settings`) and history (`projects/`, `history.jsonl`). The filter drops
  authentication keys always, and the model keys for a Z.ai profile, so a shared `env` block cannot
  override the GLM models zclaude selects.
- New profiles are seeded from an allowlist of `.claude.json`; identity, entitlement caches, the
  projects map and tool permissions are never copied. MCP servers and trusted folders are opt-in, and
  servers carrying secrets are named before the question is asked.
- Z.ai keys are per profile, one Keychain item each, with the existing single key migrated on first
  run. `ZAI_API_KEY` applies to the built-in `zai` profile only.
- Settings-conflict detection now reads all four tiers Claude Code applies: user, project,
  project-local and machine-wide managed policy.
- `self-uninstall` signs every profile out and names the Keychain items it removes.
- README and website rewritten around profiles, including what profiles do not isolate: managed
  policy, `~/.claude/.device-keys.json`, and anything you chose to share.
- Uninstalling signs every profile out of Claude Code. Each profile's credential item lives outside
  `~/.zclaude`, so both `zclaude self-uninstall` and `install.sh --uninstall` remove it by name;
  `--keep-config` keeps the profiles and their logins.
- A profile named by a committed `.zclaude/env` that does not exist on this machine falls back to the
  menu with a warning. A wrong `--profile` is still an error. A launch that has to recreate a missing
  profile directory says so, because the credential item is keyed by that path.
- Guardrails: the profile command group is covered in process for its error and cancellation paths,
  the pseudo-terminal suite drives the add wizard, a Ctrl-C part way through it, a cancelled removal
  and both answers to the settings-conflict prompt, and the documentation contract now fails if the
  README or the website shows a command that does not exist.

## 0.1.0

First release.

- Profile menu: Claude Code on your Anthropic account, or Claude Code on the Z.ai GLM Coding Plan,
  plus user-defined profiles from `~/.zclaude/profiles/*.env`.
- Z.ai browser sign-in (OAuth authorization code, `zcode://` redirect) with automatic capture on macOS
  and paste fallback elsewhere; mints a durable coding-plan key named `zclaude`.
- Keychain storage on macOS, 0600 file elsewhere; `login`, `logout`, `status`, `models` commands.
- Model wizard fed by the live model list; project `.zclaude/env` over `~/.zclaude/settings`.
- Bash runner for git-clone installs.
- `zclaude login` continues into the model wizard and offers to launch; quota line names the
  5-hour and weekly windows and when a nearly used-up window resets.
- A settings.json env block that would override the session is a prompt (quit to edit, or launch
  anyway), never a silent warning; zclaude never writes Claude Code files.
- Website at https://gramini-tech.github.io/zclaude/ with install tabs, a first-run walkthrough, usage and
  FAQ. Higher-resolution wordmark (half-block pixels, gradient, shadow) shared by the terminal banner,
  the site logo and the favicon.
- `install.sh` for bare machines (downloads Node if needed, installs Claude Code), `self-install`
  and `self-update` commands, daily update notice, patch version bumped on every commit.
- Structured per-run log under `~/.zclaude/logs` with level and category filters, `zclaude log`
  to read it back, secrets redacted.
- Quality gate: strict ESLint, Prettier, knip, TypeScript checkJs, shellcheck, coverage thresholds,
  pre-commit hook, contract and end-to-end test suites.
