// Moving zclaude 0.3's pin out of the editor's settings, once per refresh.

"use strict";

const vscode = require("vscode");
const { DEFAULT_LOGIN, configDirOf, profileForDir, withoutConfigDir } = require("./accounts.js");
const { change, readAccounts } = require("./calls.js");
const { folder, log } = require("./host.js");

const ENV_SETTING = "environmentVariables";
const WRAPPER_SETTING = "claudeProcessWrapper";
/**
 * zclaude 0.3 pinned a workspace by writing CLAUDE_CONFIG_DIR into
 * `claudeCode.environmentVariables`. Claude Code honours that setting only in
 * user settings, and a config directory there would also outrank every choice
 * zclaude makes now. So a workspace entry becomes a folder pin, a user entry
 * becomes the active account, and the entry goes. A directory zclaude does not
 * know is someone else's and stays.
 */
async function migrateVariables(accounts, entries) {
  let moved = false;
  const config = vscode.workspace.getConfiguration("claudeCode");
  const inspected = config.inspect(ENV_SETTING);
  const here = folder();
  const scopes = [
    { value: inspected?.workspaceValue, target: vscode.ConfigurationTarget.Workspace, local: true },
    { value: inspected?.globalValue, target: vscode.ConfigurationTarget.Global, local: false },
  ];
  for (const { value, target, local } of scopes) {
    const name = profileForDir(configDirOf(value), entries);
    if (!name) continue;
    if (local) {
      const pinned = here && (await change("POST", "pin", { name, dir: here }, `move this workspace's pin to ${name}`));
      if (!pinned) continue;
    } else if (
      accounts.active === DEFAULT_LOGIN &&
      !(await change("POST", "use", { name }, `make ${name} the active account`))
    ) {
      continue;
    }
    await config.update(ENV_SETTING, withoutConfigDir(value) ?? undefined, target);
    log(`moved CLAUDE_CONFIG_DIR for ${name} out of claudeCode.${ENV_SETTING}.`);
    moved = true;
  }
  return moved;
}

/**
 * Move a 0.3 pin out of the editor's settings, once per refresh. Returns the
 * accounts to show: read again when a migration moved a pin or the active
 * account, so the bar never shows the state before it.
 */
async function settle(accounts, entries) {
  try {
    if (await migrateVariables(accounts, entries)) return (await readAccounts()) ?? accounts;
  } catch (error) {
    if (error.kind === "notRunning") throw error;
    log(`could not update Claude Code's settings: ${error.message}`);
  }
  return accounts;
}

module.exports = { ENV_SETTING, WRAPPER_SETTING, settle };
