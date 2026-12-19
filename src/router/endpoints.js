// Your own model servers as router alternates: vLLM on the LAN, a DGX Spark.
//
// An endpoint is anything that answers Anthropic's Messages API at
// `<url>/v1/messages` (vLLM does from 0.10). Adding one asks it three
// questions, because the answers decide which requests it is offered: which
// model it serves, how long a context that model takes, and whether it parses
// tool calls (a subagent's turns are mostly tool calls, and vLLM refuses them
// unless started with --enable-auto-tool-choice and a --tool-call-parser).

/**
 * The model list, from the OpenAI-shaped `/v1/models` every vLLM serves.
 * @returns {Promise<Array<{id: string, contextWindow: number | null}>>}
 */
export async function listEndpointModels(url, { fetchImpl = fetch, timeoutMs = 10_000 } = {}) {
  const response = await fetchImpl(`${url}/v1/models`, { signal: AbortSignal.timeout(timeoutMs) });
  if (!response.ok) throw new Error(`${url}/v1/models answered ${response.status}`);
  const body = /** @type {any} */ (await response.json());
  const data = Array.isArray(body?.data) ? body.data : [];
  return data
    .filter((one) => typeof one?.id === "string")
    .map((one) => ({
      id: one.id,
      contextWindow: Number.isSafeInteger(one.max_model_len) ? one.max_model_len : null,
    }));
}

/**
 * Whether a tool call comes back as a tool call. One small request with one
 * tool: a `tool_use` block is yes, vLLM's "auto tool choice requires" is no,
 * and anything else is no with what it said.
 * @returns {Promise<{tools: boolean, detail: string | null}>}
 */
export async function probeToolUse(url, model, { fetchImpl = fetch, timeoutMs = 120_000 } = {}) {
  const response = await fetchImpl(`${url}/v1/messages`, {
    method: "POST",
    headers: { "content-type": "application/json", "anthropic-version": "2023-06-01" },
    body: JSON.stringify({
      model,
      max_tokens: 256,
      tools: [
        {
          name: "read_file",
          description: "Read a file from disk",
          input_schema: { type: "object", properties: { path: { type: "string" } }, required: ["path"] },
        },
      ],
      messages: [{ role: "user", content: "Call read_file on /etc/hostname. Reply only with the tool call." }],
    }),
    signal: AbortSignal.timeout(timeoutMs),
  });
  const text = await response.text();
  if (!response.ok) return { tools: false, detail: `answered ${response.status}: ${text.slice(0, 200)}` };
  let body;
  try {
    body = JSON.parse(text);
  } catch {
    return { tools: false, detail: "the reply was not JSON" };
  }
  const called = Array.isArray(body?.content) && body.content.some((block) => block?.type === "tool_use");
  return called ? { tools: true, detail: null } : { tools: false, detail: "the model answered in text instead" };
}

/**
 * Everything the router needs to know about an endpoint, asked of it now.
 * @param {{url: string, model?: string | null, fetchImpl?: typeof fetch}} args
 */
export async function probeEndpoint({ url, model = null, fetchImpl = fetch }) {
  const models = await listEndpointModels(url, { fetchImpl });
  if (models.length === 0) throw new Error(`${url} serves no model`);
  const chosen = model ? models.find((one) => one.id === model) : models.length === 1 ? models[0] : null;
  if (!chosen) {
    const ids = models.map((one) => one.id).join(", ");
    throw new Error(
      model ? `${url} does not serve "${model}"; it serves ${ids}` : `${url} serves ${ids}; name one with --model`,
    );
  }
  const tools = await probeToolUse(url, chosen.id, { fetchImpl });
  return { model: chosen.id, contextWindow: chosen.contextWindow, tools: tools.tools, toolsDetail: tools.detail };
}
