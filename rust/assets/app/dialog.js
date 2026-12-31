// What the page asks before it does something. The question is the page's own because the console also
// runs framed in an editor, whose sandbox refuses the browser's `confirm` (it answers "no" without asking).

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
