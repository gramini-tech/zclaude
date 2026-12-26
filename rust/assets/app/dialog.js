// What the page asks before it does something, and how a link leaves it. Both are the page's
// own because the console also runs framed in an editor tab, whose sandbox refuses the
// browser's `confirm` (it answers "no" without asking) and every new window.

import { button, el } from "./dom.js";
import { buttonRow } from "./ui.js";

/** Ask a yes-or-no question over the page: true for OK, false for Cancel or Escape. */
export function sure(question) {
  return new Promise((resolve) => {
    const words = el("p", { id: "question", text: question });
    const node = el("dialog", { class: "question", "aria-labelledby": "question" }, words);
    const answer = (yes) => {
      if (yes) node.returnValue = "yes";
      node.close();
    };
    node.append(
      buttonRow(
        button("OK", () => answer(true), "primary"),
        button("Cancel", () => answer(false)),
      ),
    );
    // Every way out ends here, Escape included.
    node.addEventListener("close", () => {
      node.remove();
      resolve(node.returnValue === "yes");
    });
    document.body.append(node);
    node.showModal();
  });
}

/** In a frame, a link that would open a window is handed to what holds the frame, which opens it. */
export function handOverLinks(page = globalThis) {
  if (page.parent === page) return;
  page.document.addEventListener("click", (event) => {
    const link = event.target.closest?.('a[target="_blank"]');
    if (!link) return;
    event.preventDefault();
    // Only an editor may frame the page (`frame-ancestors`), so any parent is one.
    page.parent.postMessage({ cdeck: "open", url: link.href }, "*");
  });
}
