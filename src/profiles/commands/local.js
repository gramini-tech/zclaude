// What the account commands do for a local model server (profiles/local.js),
// which has a URL and a model where an account has a login.

import { EXIT, usageError } from "../../errors.js";
import { info, paint, success, warn } from "../../ui/log.js";
import { askEquivalent, askServedModel, askServerUrl } from "../../ui/profile-wizard.js";
import { putRegistered } from "../registry.js";
import {
  DEFAULT_EQUIVALENT,
  chooseModel,
  describeModel,
  describeNetwork,
  inspectModel,
  listServerModels,
  locateServer,
  parseEquivalent,
  serverUrl,
} from "../local.js";

// ------------------------------------------------------------ local servers

/**
 * `account add <name> --provider vllm --url <base> [--model id] [--class c]`:
 * one model on a server of your own and the Claude class it stands in for. It
 * answers that class and every class below it through the router, and is never
 * an account (profiles/local.js). A server hosting several models asks which;
 * the class is asked too, sonnet suggested.
 */
export async function addLocalProfile({ name, options, env, interactive }) {
  const url = serverUrl(options.url ?? (interactive ? await askServerUrl() : null));
  info(`Asking ${url} what it serves…`);
  const where = await locateServer(url);
  const served = await listServerModels(url).catch((error) => {
    throw usageError(`Could not use ${url}: ${error.message}`);
  });
  if (served.length === 0) throw usageError(`${url} serves no model.`);
  let chosen = chooseModel(served, options.model ?? null);
  if (!chosen) {
    if (!interactive)
      throw usageError(
        `${url} serves ${served.map((one) => one.id).join(", ")}.`,
        "Name the one this profile is for with --model <id>.",
      );
    chosen = await askServedModel(served);
  }
  const equivalent =
    parseEquivalent(options.class) ?? (interactive ? await askEquivalent(chosen.id) : DEFAULT_EQUIVALENT);
  info(`Checking whether ${chosen.id} answers tool calls…`);
  const model = await inspectModel({ url, model: chosen });
  const record = await putRegistered({ name, provider: "vllm", url, network: where.network, model, equivalent }, env);
  success(`Added "${record.name}": a ${describeNetwork(record.network)} model server.`);
  info(`  ${describeModel(record.model, record.equivalent)}`);
  if (!model.tools)
    warn(`  It gets only requests without tools, which leaves out most subagent work: ${model.toolsDetail}`);
  if (record.network === "internet")
    warn("  It is not on this machine, your LAN or a VPN, so requests to it cross the internet.");
  if (record.equivalent === "opus" || record.equivalent === "fable")
    info(
      `  The main agent's ${record.equivalent}-class work stays on Claude: it reaches this server only where you route that class to the alternates.`,
    );
  info("  It takes work when the router is on (`zclaude router on`).");
  return record.name;
}

/** `account show` for a local server: where it is and what answers each class. */
export function showLocal(record, options) {
  const payload = {
    name: record.name,
    provider: record.provider,
    primary: false,
    url: record.url,
    network: record.network,
    local: record.network !== "internet",
    model: record.model,
    equivalent: record.equivalent,
    createdAt: record.createdAt ?? null,
  };
  if (options.json) {
    process.stdout.write(`${JSON.stringify(payload, null, 2)}\n`);
    return EXIT.OK;
  }
  const grey = (text) => paint(text, "grey", process.stdout);
  const label = (text) => grey(text.padEnd(16));
  const lines = [
    `${label("profile")}${record.name}`,
    `${label("provider")}local model server ${grey("(load balancing only: never a session's account)")}`,
    `${label("url")}${record.url}`,
    `${label("network")}${describeNetwork(record.network)}`,
    `${label("model")}${describeModel(record.model, record.equivalent)}`,
    `${label("answers")}${record.equivalent}-class requests and every class below, where the route table sends them`,
  ];
  process.stdout.write(`${lines.join("\n")}\n`);
  return EXIT.OK;
}

/** `account check` for a local server: it still answers, and still serves what it maps. */
export async function checkLocal(record) {
  const problems = [];
  const served = await listServerModels(record.url).catch((error) => {
    problems.push({
      what: `${record.name}: ${record.url} is not answering (${error.message})`,
      fix: record.network === "vpn" ? "Is the VPN up?" : "Is the server running?",
    });
    return null;
  });
  if (!served) return problems;
  if (served.every((one) => one.id !== record.model.id))
    problems.push({
      what: `${record.name}: ${record.url} no longer serves ${record.model.id}`,
      fix: `\`zclaude account remove ${record.name}\` and add it again for the model it serves now.`,
    });
  return problems;
}
