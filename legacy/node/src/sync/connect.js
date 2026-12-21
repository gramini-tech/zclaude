// This machine's connection to its vault: the stored Google sign-in made into
// an authorised Drive client, or null when the machine is not signed in.

import { createAuth, createDrive } from "./google.js";
import { readSecret } from "./secrets.js";

/**
 * @param {NodeJS.ProcessEnv} [env]
 * @returns {Promise<{auth: ReturnType<typeof createAuth>, drive: ReturnType<typeof createDrive>, email: string | null} | null>}
 */
export async function connect(env = process.env) {
  const stored = await readSecret("google", { env }).catch(() => null);
  if (!stored) return null;
  const { refreshToken, email = null } = JSON.parse(stored);
  const auth = createAuth(refreshToken, { env });
  return { auth, drive: createDrive(auth), email };
}
