// Joining a machine reached over SSH to the vault, from the machine with the
// browser (`zclaude sync add <host>`).
//
// The other machine runs `zclaude sync on --editor --callback-port <p>` over
// SSH with a tunnel for that port, so Google's sign-in opens in the browser
// here and its return reaches the other machine's listener through the tunnel:
// the page loads, nothing is pasted. Each step comes back as a JSON line
// (sync-commands.js editorChannel); its join code is read over this SSH
// session, which is what lets this machine approve it without asking.

import { spawn } from "node:child_process";
import { createServer } from "node:net";

/** Where the installer puts zclaude, run through the other machine's own shell. */
const REMOTE_ZCLAUDE = '"$HOME/.local/bin/zclaude"';

/** A port free on this machine now, for the tunnel. */
export function freePort() {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = /** @type {import("node:net").AddressInfo} */ (server.address());
      server.close(() => resolve(port));
    });
  });
}

/**
 * Run `sync on` on the other machine and answer its steps.
 * @param {{host: string, port: number, openUrl: (url: string) => unknown, onSignedIn?: (email: string | null) => void, onJoin: (event: {code: string, machine: string, label: string}) => Promise<void>, onPassphrase?: (event: object) => Promise<string | null>, spawnImpl?: typeof spawn}} options
 * @returns {Promise<{machine: string | null, label: string | null, how: string, email: string | null}>}
 */
export function sshJoin({ host, port, openUrl, onSignedIn = () => {}, onJoin, onPassphrase, spawnImpl = spawn }) {
  const command = `${REMOTE_ZCLAUDE} sync on --editor --callback-port ${port}`;
  const child = spawnImpl("ssh", ["-o", "ExitOnForwardFailure=yes", "-L", `${port}:127.0.0.1:${port}`, host, command], {
    // Its own messages (stderr) go to this terminal as they are; its steps (stdout) are read here.
    stdio: ["pipe", "pipe", "inherit"],
  });
  let joined = null;
  let done = null;
  let failure = null;
  const steps = {
    open: (event) => openUrl(event.url),
    "signed-in": (event) => onSignedIn(event.email ?? null),
    join: async (event) => {
      joined = event;
      await onJoin(event);
    },
    passphrase: async (event) => {
      const given = onPassphrase ? await onPassphrase(event) : null;
      if (given === null) child.kill();
      else child.stdin.write(`${given}\n`);
    },
    done: (event) => {
      done = event;
    },
  };
  const fail = (error) => {
    failure ??= error;
    child.kill();
  };
  const handle = (line) => {
    let event;
    try {
      event = JSON.parse(line);
    } catch {
      return;
    }
    const step = steps[event?.event];
    // Through a promise, so a step that throws at once stops the other machine like one that rejects.
    if (step) Promise.resolve(event).then(step).catch(fail);
  };
  let pending = "";
  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    pending += chunk;
    for (let at = pending.indexOf("\n"); at !== -1; at = pending.indexOf("\n")) {
      const line = pending.slice(0, at).trim();
      pending = pending.slice(at + 1);
      if (line) handle(line);
    }
  });
  return new Promise((resolve, reject) => {
    child.once("error", (error) => reject(new Error(`ssh could not start: ${error.message}`)));
    child.once("close", (code) => {
      if (failure) return reject(failure);
      if (done)
        return resolve({
          machine: done.machine ?? joined?.machine ?? null,
          label: done.label ?? joined?.label ?? null,
          how: done.how,
          email: done.email ?? null,
        });
      return reject(
        new Error(
          code === 127
            ? `zclaude is not installed on ${host}: run \`ssh ${host} 'curl -fsSL https://gramini.com/zclaude/install | bash'\` first`
            : `zclaude on ${host} stopped before it joined (exit ${code})`,
        ),
      );
    });
  });
}
