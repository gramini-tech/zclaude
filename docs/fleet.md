# The fleet: your machines as one

A fleet is the machines of one person. They share the accounts, logins, keys and settings, show each other's sessions, and hand work to each other.
How to use it is in the [README](../README.md#sessions-that-stay-native-and-the-deck); this page says how it works.

```
Google login   holds the sealed copies of one or more fleets
 └ fleet       one name, one store, one leader at a time
    └ machine  one daemon for each user of it, in exactly one fleet; without a name it is a fleet of its own
       └ session   one main agent and its conversation in the inbox, opened by you or by another main agent
          └ children   its subagents: same machine, same folder, led by it alone
```

A window, a tab or a phone that opens a session holds nothing of it, so several can show the same one.

Inside a fleet nothing waits for your approval because it comes from another machine: who is trusted is decided when a machine joins. What bounds the work is
what bounds it on one machine: its room, the quotas of the accounts, and the rules that hold for every session.

## Who a machine is

At its first start a machine makes one key pair in `~/.cdeck/keys`. `private` is an age identity that only its owner can read (0600); cdeck does not start on one
that others can read, and says how to repair that. `public` is what the others may know. The key for lines and signatures is made from it. The folder also names the computer: on a copy
of the disk the daemon makes a new key and joins as another machine.

## Joining

A machine without a key in the store may ask two things on a line, `Gate.Find` and `Gate.Knock`. The one that
knocks sends its keys and the hash of a random number; the one that is asked answers with a random number of its own, and
only then does the first name the number behind the hash. Both make six digits out of both keys and both numbers, so
somebody in between would have to find numbers that fit in one try. A person says yes on the one side and that the digits
are the same on the other. A question that nobody answers ends after 15 minutes, and eight machines at most may ask at once.

`cdeck fleet add <host>` goes over ssh, which knows the other side already, so there is nothing to compare. A machine that joins brings its accounts and settings
along (`fleet/bring.rs`): the same account, told by its ids at the provider, becomes one.

## The line between two machines

Machines of one fleet hold a line to each other: TLS 1.3 with raw public keys (RFC 7250), each end pinned to the key
that the fleet's store names for the other, and HTTP/2 inside, on the daemon's own port. Whoever dials says which
of the two will ask on that line, so a machine that nobody can dial is asked on a line of its own. A line that is silent
for 25 seconds is dead and is dialled again, after 1 s and up to a minute apart. A machine that slept hangs up all of its
lines when it wakes and dials anew. The one that is asked answers what
[the API](harness.md#the-api) lists for `at/{machine}/`, and 404 to everything else.

## News

What they tell each other themselves goes over gRPC on the same line, as `rust/proto/cdeck.proto` writes it down. A machine
says how it is and what each of its sessions does, in rows that it alone writes, numbered since its daemon started. On each
line it asks for the rows that it lacks: of the other machine, and of those that it has no line to. Nothing is sent
while nothing changes, and what changes within a second is one message. A figure that moves by less than a twentieth is
no change.

An account's usage is news too. Whichever machine finds a reading old asks the provider, and the others have the answer.

## The leader

One of the machines leads. Each works out which from the same rows, so there is no vote: whoever leads goes on; when it
says goodbye, or was not reached for 30 seconds, the next is a machine without a battery before one with it, then the
one that joined first. A network in two halves has two leaders until the halves meet. A machine that says goodbye while it leads is not waited for, though its lines may stand for a moment longer.

It does only what may be done twice: it writes the store's versions, keeps the copy at Google, and renews logins before anybody else would.

## The store

`~/.cdeck/fleet/store.age` holds what the machines share: which they are, the notes about them, API keys, and the logins that cdeck made. Every
member has the whole of it, as an age v1 file sealed to all of them, with a head beside it that the leader signed. Only the
leader makes a new version. What is changed elsewhere counts there at once, lies in `waiting.age`, is brought to the leader
and dropped once the leader has written it. Entries are merged by the time of their change, and what was deleted stays as
an entry that says so. A version is taken from whichever machine has it, if one that was in the fleet signed it. Two halves
that led themselves lose nothing when they meet.

It opens without cdeck: `age -d -i ~/.cdeck/keys/private ~/.cdeck/fleet/store.age`. No system store (Keychain, Credential Manager, Secret Service) holds
anything that renews a login, so a command over ssh finds what one at the screen does.

### What a machine makes of it

The code is in `rust/src/mirror/`. The accounts, `router.json` and `accounts.json` are files that each machine's programs read and
change. The daemon compares them with the store when one of either changed: what changed on one side since both last agreed (`fleet/agreed.json`) is
written to the other. Where both changed, what this machine has goes into the store, but an edit is kept over a deletion. What was never agreed on is taken from the store if it has it, or
had it, and given to it if not. The two sides of an agreement may differ, so a machine with an older cdeck does not take away what it cannot read. An account is told by who it is
(`fleet/who.rs`), so a new name in the store gives the one here that name. A file that is missing counts as lost, never as emptied, and one that is
damaged stops the comparison; `hindered` of `GET fleet` says so.

## Renewing a login

A refresh token works once, and a second use ends the login everywhere. So each login names the file
at Google that its next renewal has to make, by an id that is agreed on beforehand; Google lets exactly one machine make it. A machine first reads what is there (a
newer login ends the matter), makes the file, opens its connection to the company, and asks only if less than a
minute has gone since; the new login, with the id for the renewal after it, is sealed into that file and into the store. A machine that finds the file
made waits for its result, and goes on with a second id that stands in it only when a tenth of the token's life is left and the claim is
10 minutes old by Google's clock. `cdeck account logout` ends a login on every machine. A machine that was taken out makes every login it knew due at once.

The sign-in itself ends about four weeks after the person made it, whatever is renewed; the company says when. `cdeck fleet` shows it, and from four days before
(`ends_soon` in `rust/src/accounts/probe.rs`) VS Code asks for a new one and `cdeck fleet sign-in` counts the account among those that need it.

The leader asks at half of a token's life, any other machine when only a quarter is left. So none of them is needed for the others to go on. Without a copy there the leader alone renews; if
the network then falls in two halves and both renew, that account needs one new sign-in. `fleet/claim_tests.rs` plays five machines that sleep, crash, are cut off or copied, against a
company that signs everybody out at a second use.

Claude Code gets the token of the moment and nothing that renews it. A `/login` inside a window lasts as long as the window and never reaches the fleet.

On a Mac that token lies in two places for each profile: in the Keychain item that Claude Code would make for the folder, which it reads first, and in
the folder's `.credentials.json`, which it reads where the Keychain is shut, as over ssh. With the file alone, a Claude Code that had to note
the sign-in of an MCP server moved everything into the Keychain and deleted the file, and a window open on the same profile said "Not logged in" for half a minute. cdeck
changes the login in both and leaves what Claude Code keeps beside it, such as those sign-ins. The code is `rust/src/accounts/places.rs`.

## In Google Drive

`cdeck fleet drive` signs the fleet in to your Google Drive, once for all machines. From then on the leader keeps one copy of the store in a folder that only
cdeck sees (`drive.appdata`; it can reach no other file of yours), gathering changes for 30 seconds. It is also sealed to a key
that only the passphrase opens (scrypt), by which a machine that picks the fleet up lets itself in; it then replaces the copy with one that it can open.

The files there are `cdeck-fleet` (the store), `cdeck-claim` (a renewal), and for each fleet `cdeck-files-<id>`, `cdeck-pack-<id>` (the shared files), `cdeck-talk-<id>`
and `cdeck-told-<id>` (the chat). Drive gives their ids out beforehand and accepts each once. Google can read those names, and how large each file is and when it came, and nothing in them.

A fleet that is connected to a [browser deck](#a-browser) (`cdeck fleet cloud <address>`) is kept in the Firestore of that deck instead. It is kept in one place only, so the sign-in to Drive goes from
the store with the one that replaces it, and logins get an id for the new place.

```
people/{you}                                      since: older sign-ins are refused
people/{you}/fleets/{fleet}                       its name, readable, so that `cdeck fleet pick --at <address>` can list it
people/{you}/fleets/{fleet}/files/{id}            the store, claims, shared files, the chat: sealed
people/{you}/fleets/{fleet}/files/{id}/parts/{n}  pieces of 900 KB where one does not fit into a document
```

There Google can read the fleet's name too. Everything above these two places goes through `rust/src/fleet/depot.rs`; what is particular to one is in `fleet/drive` and `fleet/cloud`.

Only the leader writes there, so only it knows how the copy stands. It tells the others, and every machine shows the same: kept, or why not. What a fault means for the logins:

| Google | Who renews a login |
|---|---|
| is not reached | whoever can, later: another machine may have asked already |
| takes no more, because the Drive is full or the day's free amount is used up, or what lies there is not read | the leader alone, once a quarter of the token's life is left and no machine in reach has a newer one |
| refuses this machine, because somebody signed in after it to shut it out | the others; this one waits for the store from one of them |
| has ended the sign-in for all | the leader alone, until you sign in once more (`cdeck fleet drive`, or `cloud`) |

The shared files and the [inbox](inbox.md) lie there as well, sealed to a key that stands in the store; once a machine was taken out, what is new is sealed to another key.

## A browser

The browser deck reaches the fleet through a relay, a small program at Cloudflare to which every machine holds a socket, outwards, so none needs an open port. It passes packets between
the machines and browsers of one Google account, writes who each one is from, and can read none. Each socket ends after an hour and is dialled again, which also puts out whoever may not come in any more.

On it, a browser opens a line to one machine with Noise (`IK_25519_AESGCM_SHA256`), to the key that it knows for that machine and to no other. The line carries HTTP as it is, in pieces that
take turns: an answer that streams, a gRPC call and a large file go over it at once, and none holds the others up. What a browser may call is the table in `rust/src/link/page.rs`.

A browser makes its own key, which no script can read out, and the fleet's store names those that were let in. To be let in it shows that its person has the six digits of
the authenticator app (TOTP). It never says them: both sides prove that they know them with CPace, so a false machine, or somebody in between, learns nothing and has one guess each time
that they are typed. The machine that leads counts the tries for the whole fleet, and digits that were used once let nobody else in. The machine then gives the browser the keys of all
machines.

When the relay does not answer, a browser that was let in before and runs on a machine of the fleet goes to the daemon of that machine, at `ws://127.0.0.1:<port>/__cdeck/near`, with the same packets and the
same line inside. The browser has kept the page itself, so the deck goes on while Cloudflare is down. Nobody is let in there: digits are taken through the relay alone, and a key that the fleet does
not know is hung up on. Chrome asks once whether the page may reach apps on this device. Safari refuses it, so there the deck waits for the relay.

Two machines that cannot dial each other use the same relay, with their usual line inside. They go back to the direct way when that line ends.

| What | Where |
|---|---|
| the line and the relay's client in Rust | `rust/src/afar/` |
| the way to the machine that the browser runs on | `rust/src/afar/near.rs`, `rust/src/link/near.rs` |
| letting a browser in | `rust/src/link/enter.rs`, `rust/src/fleet/code.rs` |

## Taking a machine out

Its lines are cut and its key is refused for good. You sign in to Google anew. In Drive that ends the old sign-in first, wherever a copy of it is; at a browser deck the time of the new one becomes `since`, and Firestore and the relay refuse every older one. The logins that it knew are renewed at once, which ends its copies;
you choose another passphrase, and your authenticator gets another key. Browsers that were let in stay, after one more sign-in at Google. What it has read it still knows, so `cdeck fleet` names the API keys that you have to replace.

## What is on the disk

| Path below `~/.cdeck` | What |
|---|---|
| `keys/private`, `keys/public` | who this machine is |
| `fleet/store.age`, `fleet/store.sig` | what the fleet shares, and who wrote that version |
| `fleet/waiting.age` | what was changed here and the leader does not have yet |
| `fleet/agreed.json` | what the files of this machine and the store last agreed on |
| `fleet/letters/` | words of main agents here that have not arrived |
| `fleet/inbox/` | the chat, see [inbox.md](inbox.md#where-it-lies) |
| `before-fleet/` | the logins of profiles from before, sealed to this machine |

## When something is wrong

`cdeck fleet` names which machine leads, who renewed each login and when, what has not arrived yet and why, and the machines that run another cdeck. `cdeck self doctor` looks at what every machine of
a fleet needs: that the store opens, that the disk under it is encrypted, that Claude Code finds the fleet's login in each account's folder, and that the others are in reach. On a Mac it names the
setting that keeps a program from the local network.
