// The files that go with what is said: images and PDFs, chosen, pasted or
// dropped on the box. Each goes up as soon as it is chosen, so that sending
// has only its name to carry.

import { ApiError, enc } from "../api.js";
import { button, el } from "../dom.js";

/** What a model takes as it is; another kind of image is drawn anew first. */
const TAKEN = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);
/** An image over this many bytes is made smaller: it stays in the talk and goes along with every request. */
const LARGE = 1_000_000;
/** The longer side of an image that was made smaller: models look at no more. */
const SIDE = 2000;
const QUALITY = 0.85;

/** The image as a JPEG that is no longer than `SIDE`; as it was where this browser cannot draw it. */
async function smaller(file) {
  try {
    const drawn = await createImageBitmap(file);
    const scale = Math.min(1, SIDE / Math.max(drawn.width, drawn.height));
    const canvas = document.createElement("canvas");
    canvas.width = Math.round(drawn.width * scale);
    canvas.height = Math.round(drawn.height * scale);
    canvas.getContext("2d").drawImage(drawn, 0, 0, canvas.width, canvas.height);
    return await new Promise((resolve) => {
      canvas.toBlob((made) => resolve(made ?? file), "image/jpeg", QUALITY);
    });
  } catch {
    return file;
  }
}

/** What goes up for a file. */
export function readied(file, shrink = smaller) {
  const isImage = file.type.startsWith("image/");
  return isImage && (file.size > LARGE || !TAKEN.has(file.type)) ? shrink(file) : file;
}

/**
 * The files of a message being written. `draft.files` outlives the page:
 * `{name, coming, pile}`, without a `pile` while `coming`, its way up, is not over.
 */
export function createFiles({ api, session, draft, say }) {
  const node = el("div", { class: "attached" });
  const chooser = el("input", { type: "file", accept: "image/*,application/pdf", multiple: true, hidden: true });
  const choose = button("＋ File", () => chooser.click());
  choose.setAttribute("title", "An image or a PDF; pasting or dropping one works too");

  function draw() {
    node.replaceChildren(
      ...draft.files.map((file) => {
        const off = button("✕", () => leave(file), "link");
        off.setAttribute("aria-label", `Leave ${file.name} out`);
        return el("span", { class: "chip" }, `${file.name}${file.pile ? "" : " …"} `, off);
      }),
    );
  }

  function leave(file) {
    draft.files = draft.files.filter((one) => one !== file);
    draw();
  }

  async function rise(file, chosen) {
    try {
      const { pile } = await api.upload(`/sessions/${enc(session)}/piles`, await readied(chosen));
      file.pile = pile;
      draw();
    } catch (error) {
      leave(file);
      const why = error instanceof ApiError ? [error.message, error.hint].filter(Boolean).join(" ") : "It cannot be read.";
      say(`${file.name}: ${why}`, true);
    }
  }

  /** Whether there were files among what was given. */
  function take(list) {
    const chosen = [...(list ?? [])];
    for (const one of chosen) {
      const file = { name: one.name || "pasted" };
      draft.files.push(file);
      file.coming = rise(file, one);
    }
    draw();
    return chosen.length > 0;
  }

  chooser.addEventListener("change", () => {
    take(chooser.files);
    // The same file can be chosen again.
    chooser.value = "";
  });
  draw();
  // Chosen before the page was left, and still on their way.
  for (const { coming } of draft.files) coming?.then(draw);

  return {
    node,
    chooser,
    choose,
    /** What is pasted or dropped: files are taken, words go into the box as ever. */
    given(event) {
      if (take((event.clipboardData ?? event.dataTransfer)?.files)) event.preventDefault();
    },
    /** Resolves when nothing is on its way up any more. */
    settled: () => Promise.all(draft.files.map((file) => file.coming)),
    /** The files to send, as blocks; they are no longer part of what is written. */
    taken() {
      const blocks = draft.files.map(({ name, pile }) => ({ kind: "image", pile, alt: name }));
      draft.files = [];
      draw();
      return blocks;
    },
    /** Files that were refused with their message come back to be written about anew. */
    back(blocks) {
      draft.files.unshift(...blocks.map(({ alt, pile }) => ({ name: alt, pile })));
      draw();
    },
  };
}
