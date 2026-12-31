// The management app, served by the daemon at /__cdeck/app. This module
// only starts the shell: the pages, the store and the writes live in shell.js.

import { followEvents, createApi } from "./api.js";
import { sure } from "./dialog.js";
import { tellSigns } from "./here.js";
import { askToOpenAgain, handOverLinks, hearHolder, standAlone, tellHolder } from "./holder.js";
import { keepUp } from "./notices.js";
import { createApp } from "./shell.js";

const TICK_MS = 30_000;

standAlone();
const api = createApi();
const app = createApp({ api, confirm: sure });
handOverLinks();
tellSigns(api);
app.mount({
  main: document.getElementById("main"),
  nav: document.getElementById("nav"),
});
// Times on the page count down ("in 12m"). This redraws from what is held (it
// reads nothing), and never while a field is being typed in.
const editing = () => ["INPUT", "SELECT", "TEXTAREA"].includes(document.activeElement?.tagName);
setInterval(() => {
  if (!editing()) app.render();
}, TICK_MS);
/** Show what the hash names; an editor learns where the page is once it is there. */
const follow = async () => {
  await app.followHash(location.hash);
  tellHolder({ cdeck: "at", hash: location.hash });
};
addEventListener("hashchange", follow);
hearHolder((said) => {
  if (said.cdeck === "go") location.hash = said.hash;
  if (said.cdeck === "put") app.put(said);
});
await follow();
keepUp(api, (hash) => {
  location.hash = hash;
});

// Every write the daemon makes is announced here; the open page re-reads its
// own data on each one, and again whenever the feed reconnects.
const feed = followEvents({
  onEvent: (event) => app.store.handle(event),
  onOpen: () => {
    app.store.lost(0);
    app.store.reload();
  },
  onRetry: (wait) => app.store.lost(wait),
});
let isOver = false;
app.store.subscribe(() => {
  if (!app.store.current.ended || isOver) return;
  isOver = true;
  feed.stop();
  askToOpenAgain();
});
