// The page for a browser that is not signed in: it takes the code that
// `cdeck setup phone` shows and opens the app with it. The place that a notice
// led to stays in the address, so that it is what opens.

/** Whether this is an iPhone or iPad with the page in a tab: what is typed there stays in Safari. An iPad calls itself a Mac. */
export function isTabOnIos({ userAgent = "", maxTouchPoints = 0, standalone } = {}) {
  const isIos = /iPhone|iPad/u.test(userAgent) || (/Macintosh/u.test(userAgent) && maxTouchPoints > 1);
  return isIos && !standalone;
}

/** Send the code. Resolves to what went wrong, or to nothing. */
export async function enter(code, fetchFn = fetch) {
  let response;
  try {
    response = await fetchFn("/__cdeck/app/enter", {
      method: "POST",
      credentials: "same-origin",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ code }),
    });
  } catch {
    return "The cdeck daemon is not answering.";
  }
  if (response.ok) return "";
  const said = await response.json().catch(() => null);
  return said?.error ?? `It answered ${response.status}.`;
}

export function start({ document: page, navigator: device, location: place }) {
  const byId = (id) => page.getElementById(id);
  byId("first").hidden = !isTabOnIos(device);
  byId("form").addEventListener("submit", async (event) => {
    event.preventDefault();
    byId("note").textContent = "…";
    const wrong = await enter(byId("code").value);
    byId("note").textContent = wrong;
    if (!wrong) place.reload();
  });
}

if (globalThis.document?.getElementById?.("form")) start(globalThis);
