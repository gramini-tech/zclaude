// Prompts for creating a profile. Kept apart from the launcher so the
// decisions can be unit tested without a terminal.

import { input, select } from "@inquirer/prompts";

import { guard, withSignal } from "./prompt.js";

/**
 * The profile's name, checked as it is typed so a bad one is corrected in
 * place rather than ending the whole flow.
 * @param {(name: string) => string} check returns the name as stored, or throws why not
 * @returns {Promise<string>}
 */
export async function askProfileName(check, suggestion = "") {
  const typed = await guard(
    input(
      {
        message: "Name for this profile (you will run it as `zclaude <name>`):",
        default: suggestion,
        validate: (value) => {
          try {
            check(value);
            return true;
          } catch (error) {
            return error.message;
          }
        },
      },
      { signal: withSignal() },
    ),
  );
  return check(typed);
}

/** @returns {Promise<"anthropic" | "zai">} */
export function askProvider() {
  return guard(
    select(
      {
        message: "What does this profile sign in to?",
        choices: [
          {
            name: "An Anthropic account",
            value: "anthropic",
            description: "Claude subscription or Console billing, signed in through Claude Code",
          },
          {
            name: "A Z.ai GLM Coding Plan",
            value: "zai",
            description: "GLM models through api.z.ai, signed in through your browser",
          },
        ],
      },
      { signal: withSignal() },
    ),
  );
}

/** @returns {Promise<{config: boolean, history: boolean}>} */
export async function askSharing() {
  const choice = await guard(
    select(
      {
        message: "What should this profile share with your main Claude Code setup?",
        choices: [
          {
            name: "Settings and history",
            value: "all",
            description:
              "Ready to use at once: your settings, skills, commands and agents, plus /resume and prompt history",
          },
          {
            name: "Settings only",
            value: "config",
            description:
              "Your setup, but its own transcripts and prompt history. Sensible when one profile is work and another personal",
          },
          {
            name: "History only",
            value: "history",
            description: "Shared transcripts and prompt history, but its own settings",
          },
          { name: "Nothing", value: "none", description: "A clean Claude Code, configured from scratch" },
        ],
      },
      { signal: withSignal() },
    ),
  );
  return { config: choice === "all" || choice === "config", history: choice === "all" || choice === "history" };
}

/**
 * Copying MCP servers duplicates any secrets in their definitions, so the
 * ones carrying values are named before the question is asked.
 * @param {string[]} withSecrets
 */
export function askCopyMcp(names, withSecrets) {
  const secretNote = withSecrets.length > 0 ? ` ${withSecrets.join(", ")} carry values that are probably secrets.` : "";
  return guard(
    select(
      {
        message: `Copy your ${names.length} MCP server${names.length === 1 ? "" : "s"} into this profile?${secretNote}`,
        choices: [
          { name: "Yes, copy them", value: true, description: names.join(", ") },
          { name: "No, start without MCP servers", value: false },
        ],
      },
      { signal: withSignal() },
    ),
  );
}

/**
 * Which profile to remove, for `zclaude account remove` with no name.
 * @param {Array<{name: string, description: string}>} profiles
 * @returns {Promise<string>}
 */
export function askWhichToRemove(profiles) {
  return guard(
    select(
      {
        message: "Which profile do you want to remove?",
        choices: profiles.map((profile) => ({
          name: profile.name,
          value: profile.name,
          description: profile.description,
        })),
      },
      { signal: withSignal() },
    ),
  );
}
