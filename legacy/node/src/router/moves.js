// A watch on sessions moved to an account in another organization.
//
// Rotation moves a session off a spent account, and when the next account sits
// in another organization the conversation's signed thinking belongs to the
// old one. The router asks Anthropic to drop such blocks rather than refuse
// the request (body.js boundThinking), which was checked within one
// organization but not yet across two. This watch marks, every time a session
// first lands in another organization, whether that request worked and how
// many thinking blocks were dropped: in the router's log and in the ledger
// (`crossOrg` on every such request, `moved` on the first). `router status`
// counts them and the VS Code extension announces each one. The router itself
// starts no process (contract.test.js), so it never notifies on its own.

import { log } from "../logger.js";

/**
 * @param {{orgOf: (profile: string | null) => {id: string, name: string | null} | null}} deps
 *   orgOf: the organization a profile's account belongs to, from the router's snapshot
 */
export function createMoveWatch({ orgOf }) {
  /** Per session, the organization its last answered request went to. */
  const last = new Map();
  return {
    /**
     * One answered request: whether it went to another organization than the
     * session's own (`crossOrg`), and whether it is the first since the move
     * (`moved`), for the ledger.
     * @param {{session: string | null, account: string | null, status: number, error?: string | null, dropped?: number}} row
     * @returns {{crossOrg: boolean, moved: boolean}}
     */
    note({ session, account, status, error = null, dropped = 0 }) {
      const none = { crossOrg: false, moved: false };
      if (!session || !account) return none;
      const own = orgOf(session);
      const here = orgOf(account);
      if (!own || !here) return none;
      const crossOrg = own.id !== here.id;
      const before = last.get(session);
      last.set(session, here.id);
      if (!crossOrg || before === here.id) return { crossOrg, moved: false };
      const ok = status >= 200 && status < 300;
      if (ok) log.info("router", "moved to another organization: it worked", { session, account, dropped });
      else log.warn("router", "moved to another organization: it failed", { session, account, status, error });
      return { crossOrg: true, moved: true };
    },
  };
}
