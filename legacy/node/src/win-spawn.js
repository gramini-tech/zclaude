// Starting a .cmd or .bat file on Windows, with its arguments intact.
//
// Node refuses to spawn a batch file without a shell (CVE-2024-27980, Node
// 18.20 / 20.12 and later: `spawn EINVAL`), and a shell joins the arguments
// unquoted, so `claude -p "hello world"` arrives as two words and a `&` in a
// prompt runs as a command. Both `claude.cmd` and VS Code's `code.cmd` are batch
// files. This builds the one command line cmd.exe parses back into the same
// arguments, by the rules cross-spawn uses (moxystudio/node-cross-spawn,
// lib/util/escape.js): each argument quoted for the program's own parser, then
// every cmd.exe metacharacter caret-escaped, twice for an npm shim, which hands
// its arguments through a second cmd.exe.

const META = /([()\][%!^"`<>&|;, *?])/gu;

/**
 * An argument quoted for the program's own parser (the Windows C runtime's
 * rules): backslashes before a quote double and the quote is escaped; trailing
 * backslashes double, since the closing quote follows them. One pass, no regex.
 */
function quoteForProgram(arg) {
  let out = "";
  let slashes = 0;
  for (const char of String(arg)) {
    if (char === "\\") {
      slashes += 1;
      continue;
    }
    out += char === '"' ? `${"\\".repeat(slashes * 2)}\\"` : `${"\\".repeat(slashes)}${char}`;
    slashes = 0;
  }
  return `"${out}${"\\".repeat(slashes * 2)}"`;
}

/** One argument as cmd.exe must see it to hand the program exactly `arg`. */
export function escapeArgument(arg, { shim = false } = {}) {
  const once = quoteForProgram(arg).replaceAll(META, "^$1");
  return shim ? once.replaceAll(META, "^$1") : once;
}

/** The program's path as cmd.exe must see it. */
export function escapeCommand(command) {
  return String(command).replaceAll(META, "^$1");
}

/**
 * How to start `bin` with `args`: unchanged everywhere but a Windows batch file,
 * which goes through cmd.exe with a command line built here and passed verbatim.
 * @param {string} bin
 * @param {readonly string[]} args
 * @param {{platform?: string, comspec?: string}} [options]
 * @returns {{command: string, args: string[], windowsVerbatimArguments: boolean}}
 */
export function spawnable(bin, args, { platform = process.platform, comspec = process.env.ComSpec || "cmd.exe" } = {}) {
  if (platform !== "win32" || !/\.(cmd|bat)$/iu.test(bin)) {
    return { command: bin, args: [...args], windowsVerbatimArguments: false };
  }
  const shim = /node_modules[\\/]\.bin[\\/][^\\/]+\.cmd$/iu.test(bin);
  const line = [escapeCommand(bin), ...args.map((arg) => escapeArgument(arg, { shim }))].join(" ");
  return { command: comspec, args: ["/d", "/s", "/c", `"${line}"`], windowsVerbatimArguments: true };
}
