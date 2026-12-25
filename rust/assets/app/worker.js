// What the browser wakes when a notice comes in while the page is closed. It
// shows the notice, and opens the place that it is about.

const APP = "/__cdeck/app";

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

self.addEventListener("push", (event) => {
  let notice = {};
  try {
    notice = event.data.json();
  } catch {
    // A browser takes the permission back from a page that was woken and shows nothing.
  }
  const { key = "cdeck", title = "cdeck", body = "A team needs you.", to = "#sessions" } = notice;
  const options = { body, tag: key, icon: `${APP}/icon-192.png`, data: { to } };
  event.waitUntil(self.registration.showNotification(title, options));
});

async function show(to) {
  const pages = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
  const page = pages.find((one) => new URL(one.url).pathname === APP);
  if (!page) return self.clients.openWindow(`${APP}${to}`);
  page.postMessage({ to });
  return page.focus();
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(show(event.notification.data?.to ?? "#sessions"));
});
