// The accounts whose login only the person can repair: said at the top of the overview and the
// profiles, with the account to sign in as, since a dead login otherwise shows only as an account
// that gets no work. The daemon decides which (`signIn` on each account or profile row).

import { button, el } from "../dom.js";

const WHY = {
  expired: "login expired",
  signedOut: "signed out",
  wrongAccount: "signed in to another account",
};

/** "login expired: sign in as me@example.com · Example", or "" for a login that needs nothing. */
export function signInText(profile) {
  const need = profile.signIn;
  if (!need) return "";
  return `${WHY[need.why] ?? WHY.expired}: ${need.as ? `sign in as ${need.as}` : "sign in"}`;
}

/** The banner, or null when every login works. One that never had an account is no alarm: its row says so. */
export function signInBanner(profiles, actions) {
  const rows = (profiles ?? [])
    .filter((profile) => profile.signIn?.as)
    .map((profile) =>
      el(
        "li",
        {},
        el("b", { text: profile.builtin ? "The default login" : profile.name }),
        el("span", { text: ` ${signInText(profile)} ` }),
        !actions || profile.builtin ? null : button("Sign in", () => actions.open("profile", profile.name), "primary"),
      ),
    );
  if (rows.length === 0) return null;
  return el("div", { class: "notice error", role: "alert" }, el("ul", { class: "rows" }, ...rows));
}
