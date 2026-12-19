// `zclaude account shell` and `account env`: a shell pinned to a profile.

import { EXIT, usageError } from "../../errors.js";
import { log } from "../../logger.js";
import { info, warn } from "../../ui/log.js";
import { buildProfileEnv } from "../../claude.js";
import { prepareLaunch } from "../launch.js";
import { spawn } from "node:child_process";
import { reportPreparation } from "./launch.js";
import { requireProfile } from "./shared.js";

// -------------------------------------------------------------- shell / env

const SHELL_WARNING = [
  "Everything started from this shell inherits the profile, including editors.",
  "Launching `code .` here would move the VS Code extension onto this profile's login.",
].join("\n");

export async function cmdShell({ args, env, interactive }) {
  const record = await requireProfile(args[0], env, "run a session");
  if (!interactive) throw usageError("`zclaude account shell` needs an interactive terminal.");
  const prepared = await prepareLaunch(record, env);
  reportPreparation(prepared, record);
  const shell = env.SHELL || (process.platform === "win32" ? "powershell.exe" : "/bin/sh");
  const childEnv = buildProfileEnv({
    baseEnv: env,
    configDir: prepared.configDir,
    extra: { ZCLAUDE_PROFILE: record.name },
  });
  info(`Starting ${shell} pinned to "${record.name}". Type exit to come back.`);
  warn(SHELL_WARNING);
  log.info("profile", "profile shell", { name: record.name, shell });
  return new Promise((resolve, reject) => {
    const child = spawn(shell, [], { stdio: "inherit", env: childEnv });
    child.on("error", (error) => reject(usageError(`Could not start ${shell}: ${error.message}`)));
    child.on("exit", (code) => {
      info(`Left the "${record.name}" shell.`);
      resolve(code ?? EXIT.OK);
    });
  });
}

/**
 * The lines a shell would evaluate. PowerShell is the one that matters: `export`
 * is a syntax error there, so a Windows user would get a broken shell rather
 * than a pinned one.
 * @param {Record<string, string>} values
 */
export function exportLines(values, { platform = process.platform, shell = "" } = {}) {
  const powershell = platform === "win32" && !/(?:bash|zsh|sh|fish)(?:\.exe)?$/iu.test(shell);
  return Object.entries(values).map(([key, value]) =>
    powershell ? `$env:${key} = ${JSON.stringify(value)}` : `export ${key}=${JSON.stringify(value)}`,
  );
}

export async function cmdEnv({ args, env, platform = process.platform }) {
  const record = await requireProfile(args[0], env, "run a session");
  const prepared = await prepareLaunch(record, env);
  reportPreparation(prepared, record);
  process.stderr.write(`# ${SHELL_WARNING.replaceAll("\n", "\n# ")}\n# Prefer: zclaude account shell ${record.name}\n`);
  const lines = exportLines(
    { CLAUDE_CONFIG_DIR: prepared.configDir, ZCLAUDE_PROFILE: record.name },
    { platform, shell: env.SHELL ?? "" },
  );
  for (const line of lines) process.stdout.write(`${line}\n`);
  return EXIT.OK;
}
