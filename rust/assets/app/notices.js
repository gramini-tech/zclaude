// Being told while the page is closed: the browser's side of phone/ in the
// daemon. The browser asks for the permission, gives an address where its
// maker takes notices for it, and the daemon writes there.

const WORKER = "/__cdeck/app/worker.js";
const SCOPE = "/__cdeck/app";

/** Why this browser cannot be told, in words that say what to do; empty when it can. */
export function whyNot(browser = globalThis) {
  const { isSecureContext, navigator: device = {}, Notification: Notices, PushManager: Push } = browser;
  if (!isSecureContext) {
    return "A browser takes notices only from a page with an https address. Run `cdeck setup phone` on the machine and open the address that it shows.";
  }
  if (!Push || !Notices || !device.serviceWorker) {
    const isIos = /iPhone|iPad/u.test(device.userAgent ?? "") || (device.maxTouchPoints ?? 0) > 1;
    return isIos
      ? "On an iPhone or iPad, add this page to the Home Screen (Share, then Add to Home Screen) and open it from there."
      : "This browser takes no notices.";
  }
  if (Notices.permission === "denied") {
    return "This browser was told to refuse notices from this page. Allow them in its settings for this site.";
  }
  return "";
}

/** The daemon's key as the browser wants it. */
export function keyBytes(text) {
  const plain = atob(text.replaceAll("-", "+").replaceAll("_", "/"));
  return Uint8Array.from(plain, (letter) => letter.codePointAt(0));
}

const isSame = (a, b) => a.length === b.length && a.every((byte, at) => byte === b[at]);

async function worker(browser) {
  await browser.navigator.serviceWorker.register(WORKER, { scope: SCOPE });
  return browser.navigator.serviceWorker.ready;
}

/** The address of this browser for the daemon with `key`, a new one where it had none or one for another key. */
async function subscribe(key, browser) {
  const { pushManager } = await worker(browser);
  const wanted = keyBytes(key);
  const held = await pushManager.getSubscription();
  if (held) {
    const its = held.options?.applicationServerKey;
    if (its && isSame(new Uint8Array(its), wanted)) return held;
    await held.unsubscribe();
  }
  return pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: wanted });
}

/** How many minutes this browser's clock is before UTC. */
export const clockOffset = () => -new Date().getTimezoneOffset();

/** Ask the person, and have the daemon tell this browser from now on. Throws with what stands in the way. */
export async function turnOn(api, { key, finished, quiet }, browser = globalThis) {
  // Asked first: a browser lets a page ask only while the click is fresh.
  const answer = await browser.Notification.requestPermission();
  if (answer !== "granted") throw new Error("The browser was not allowed to show notices.");
  const { endpoint, keys } = (await subscribe(key, browser)).toJSON();
  await api.put("/devices/notices", { endpoint, keys, finished, quiet: quiet ?? undefined });
}

export async function turnOff(api, browser = globalThis) {
  await api.remove("/devices/notices");
  const { pushManager } = await worker(browser);
  const held = await pushManager.getSubscription();
  await held?.unsubscribe();
}

/**
 * When the app opens: a browser may have given its address up since (they do
 * so by themselves), and then the daemon gets the new one. Also follows a
 * notice that was tapped while the page is open.
 */
export async function keepUp(api, open, browser = globalThis) {
  if (whyNot(browser) || browser.Notification.permission !== "granted") return;
  browser.navigator.serviceWorker.addEventListener("message", ({ data }) => {
    if (typeof data?.to === "string" && data.to.startsWith("#")) open(data.to);
  });
  try {
    const { key, devices } = await api.get("/devices");
    const me = devices.find((one) => one.me);
    if (!me) return;
    const { pushManager } = await worker(browser);
    const held = await pushManager.getSubscription();
    // Turned on here once, and either side has lost it: both are made one again.
    // Its quiet hours go by the clock here, which moves with summer time and on a journey.
    const isElsewhere = me.quiet && me.quiet.offset !== clockOffset();
    if (me.notices && (!held || isElsewhere)) {
      const quiet = me.quiet && { ...me.quiet, offset: clockOffset() };
      await turnOn(api, { key, finished: me.finished, quiet }, browser);
    }
    if (held && !me.notices) await held.unsubscribe();
  } catch {
    // The settings say how it stands.
  }
}
