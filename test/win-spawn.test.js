// A Windows batch file started with its arguments intact (src/win-spawn.js).

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { escapeArgument, escapeCommand, spawnable } from "../src/win-spawn.js";

describe("an argument as cmd.exe must see it", () => {
  it("quotes it and caret-escapes every cmd.exe metacharacter, so spaces, & and % stay inside it", () => {
    assert.equal(escapeArgument("hello world"), '^"hello^ world^"');
    assert.equal(escapeArgument("x & y"), '^"x^ ^&^ y^"');
    assert.equal(escapeArgument("50%"), '^"50^%^"');
    assert.equal(escapeArgument("plain"), '^"plain^"');
  });

  it("escapes a quote for the program's parser, doubling the backslashes before it", () => {
    assert.equal(escapeArgument('a"b'), '^"a\\^"b^"');
    assert.equal(escapeArgument('a\\"b'), '^"a\\\\\\^"b^"');
  });

  it("doubles trailing backslashes, which the closing quote would otherwise escape", () => {
    assert.equal(escapeArgument("c:\\dir\\"), '^"c:\\dir\\\\^"');
  });

  it("escapes twice for an npm shim, which passes its arguments through a second cmd.exe", () => {
    assert.equal(escapeArgument("a b", { shim: true }), '^^^"a^^^ b^^^"');
  });

  it("escapes the program's path", () => {
    assert.equal(escapeCommand("C:\\Program Files\\code.cmd"), "C:\\Program^ Files\\code.cmd");
  });
});

describe("how a program is started", () => {
  it("starts a Windows batch file through cmd.exe with a verbatim command line", () => {
    const start = spawnable("C:\\Program Files\\code.cmd", ["--install-extension", "C:\\a b\\z.vsix"], {
      platform: "win32",
      comspec: "cmd.exe",
    });
    assert.deepEqual(start, {
      command: "cmd.exe",
      args: ["/d", "/s", "/c", '"C:\\Program^ Files\\code.cmd ^"--install-extension^" ^"C:\\a^ b\\z.vsix^""'],
      windowsVerbatimArguments: true,
    });
  });

  it("double-escapes the arguments of an npm .cmd shim", () => {
    const start = spawnable("C:\\Users\\v\\node_modules\\.bin\\claude.cmd", ["-p", "hi there"], {
      platform: "win32",
      comspec: "cmd.exe",
    });
    assert.match(start.args[3], /\^\^\^"hi\^\^\^ there\^\^\^"/u);
  });

  it("leaves an .exe on Windows, and everything elsewhere, exactly as given", () => {
    assert.deepEqual(spawnable("C:\\bin\\claude.exe", ["-p", "a b"], { platform: "win32" }), {
      command: "C:\\bin\\claude.exe",
      args: ["-p", "a b"],
      windowsVerbatimArguments: false,
    });
    assert.deepEqual(spawnable("/usr/bin/code", ["--x"], { platform: "darwin" }), {
      command: "/usr/bin/code",
      args: ["--x"],
      windowsVerbatimArguments: false,
    });
  });
});
