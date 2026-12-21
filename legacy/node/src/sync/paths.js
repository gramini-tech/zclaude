// Where sync keeps its machine-local state: ~/.zclaude/sync.

import { join } from "node:path";

import { zclaudeHome } from "../config.js";

/** The directory of sync's own files on this machine. */
export const syncDir = (env = process.env) => join(zclaudeHome(env), "sync");

/** This machine's sync record: its id, the signed-in Google account, the Drive change token, what was applied. */
export const syncStatePath = (env = process.env) => join(syncDir(env), "state.json");

/** The cached Google OAuth client, as served at CLIENT_CONFIG_URL. */
export const clientCachePath = (env = process.env) => join(syncDir(env), "google-oauth.json");
