// Tells the daemon that somebody is at this page: a phone does not ring for
// what they see here, and an agent can say whether they are there.

/** The daemon takes a person to be at a screen for a minute after a sign (phone/notices.rs `AT_A_SCREEN_MS`). */
const EVERY_MS = 30_000;

/** `page` is what hears keys and clicks; a test gives its own. */
export function tellSigns(api, page = globalThis, now = () => performance.now()) {
  let told = -EVERY_MS;
  const sign = () => {
    if (now() - told < EVERY_MS) return;
    told = now();
    api.post("/inbox/here", { at: "console" }).catch(() => {
      // The next sign tells it again, and nothing on the page rests on it.
    });
  };
  for (const kind of ["pointerdown", "keydown", "wheel"]) {
    page.addEventListener(kind, sign, { capture: true, passive: true });
  }
}
