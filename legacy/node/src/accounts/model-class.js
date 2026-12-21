// Which class of model a request is for, and what that class costs.
//
// Routing and ranking key on the class, never on a version: a model released
// tomorrow is still an opus, a sonnet or a haiku, so nothing here has to change
// when Anthropic ships one.

/** Strongest first. */
const CLASSES = /** @type {const} */ (["fable", "opus", "sonnet", "haiku"]);

/**
 * Cost per class, relative to Opus. Fable = 2 × Opus is measured; the other two
 * follow published pricing. Used to turn "percent of a plan left" into "how
 * much of this class of work fits".
 */
export const CLASS_WEIGHT = Object.freeze({ fable: 2, opus: 1, sonnet: 0.2, haiku: 0.04 });

/**
 * The class a model id belongs to, or null for anything that is not a Claude
 * model (`<synthetic>`, GLM ids, anything a proxy made up).
 *
 * An unrecognised `claude-*` is treated as Opus rather than ignored: a new
 * model name should make the caller cautious, not blind.
 * @param {string | null | undefined} model
 * @returns {"fable" | "opus" | "sonnet" | "haiku" | null}
 */
export function classOf(model) {
  if (typeof model !== "string" || !model.startsWith("claude-")) return null;
  return CLASSES.find((name) => model.includes(name)) ?? "opus";
}
