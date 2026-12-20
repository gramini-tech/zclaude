# zclaude in Rust

One crate (`src/lib.rs` holds every module, `src/main.rs` is the binary): `model` (the machine's state as
files), `router` (the daemon: routing, the console, the API), and the command areas `ops`, `accounts`,
`launch`, `service`, `admin` (zclaude itself) and `sync`. One test binary, the library's
(`scripts/one-test-binary.sh` holds it).

`zclaude host` (module `host`) is a prototype of the session host: it runs a program (Claude Code by default)
in a pseudo-terminal one row shorter than the terminal, passes its output straight through, keeps a
shadow screen beside it, and draws a bar on the bottom row with a menu on a key.

```sh
cargo build --manifest-path rust/Cargo.toml
rust/target/debug/zclaude host                 # Claude Code under the bar
rust/target/debug/zclaude host -- bash         # any program
```

`ZCLAUDE_HOST_LOG=<file>` appends what the host saw of the terminal (its size and cursor at start,
every resize) to that file.

Ctrl-] or ⌥Z opens the menu (its items do nothing yet but show on the bar); q, Esc or Ctrl-] closes
it. Without a terminal on both ends the program runs directly, untouched.

How it works:

- The child's output goes to the terminal unchanged except for what would put the bar row inside its
  scrolling region or wipe it (`src/host/filter.rs`): scroll regions are clamped to the child's rows, the
  region is set again after a screen switch or a reset, and an erase of the display marks the bar for
  a redraw. Nothing in it knows about Claude Code, only terminal protocol, so Claude Code's releases
  do not move it.
- The bar is drawn only when the child's output is at rest (a whole character, no open escape
  sequence, no synchronized frame, 25 ms quiet), inside a synchronized frame of its own, and the
  cursor and drawing attributes are put back from the shadow screen, never with the terminal's one
  save-cursor slot (`src/host/bar.rs`).
- The menu opens on the alternate screen, which the terminal restores by itself; when the child is
  on the alternate screen already, the screen is painted back from the shadow instead
  (`src/host/session.rs`).

Checked in a scratch tmux (tmp/rust-spike/*.sh, 20 Dec 2026): the bar holds through 100 lines of
output with every line in scrollback, a resize, the menu over a shell, over `less` (painted back
exactly) and over Claude Code 2.1.353 (its screen back exactly), `clear`, and exit. Not yet checked:
the scrollback of terminals other than tmux (iTerm2, Terminal.app, VS Code's terminal, Ghostty),
Ctrl-Z, and Windows.
