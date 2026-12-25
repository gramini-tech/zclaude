# Translator fixtures

Every file here but the `interactions_*` ones is synthetic, from Google's and OpenAI's documented shapes. None of those is a capture of a real reply: `anthropic_request.json` is a research subagent's exchange written by hand against Claude Code's tool names (Read, Grep, Glob, Bash) and an MCP tool schema, and each provider reply follows the reference documentation's field names and the failure cases the issue trackers describe (`gemini_failures.json`, `openai_failures.json`).

Real captures replace them once a Google API key and a local server are on the bench, and the tests then read the captures instead.

| File | What it plants |
|---|---|
| `anthropic_request.json` | billing block first in `system`, parallel tool calls, a tool result with `is_error`, a result with text and an image, a thinking block, `cache_control`, a schema with `$ref`, `$defs`, `oneOf`, `allOf`, `additionalProperties`, type arrays, `const`, `format: uri`, `readOnly`, `if`/`then`, `not`, `$comment` |
| `gemini_expected_request.json` | what the Gemini translator makes of it |
| `gemini_*.json` | plain, a thought part (no block for the client) and parallel-call replies; every failure finish reason, empty candidates, a blocked prompt; the error bodies (400 `API_KEY_INVALID`, 403, 429 with `QuotaFailure` and `RetryInfo`, 500, 503) |
| `gemini_stream_*.sse` | text, a thought part and a signature part on their own (neither reaches the client; the signature is stored for its call), calls split by usage-only chunks, a stream that ends without `finishReason`, a blocked prompt |
| `openai_*.json` | plain, `reasoning_content` (dropped), tool calls; `content_filter`, missing choice, missing finish reason, truncated and non-object arguments, `length`; the error bodies |
| `openai_stream_*.sse` | text with the usage chunk after the finish reason, calls accumulated across fragments with a usage-only chunk mid call, truncated tool JSON, an EOF without a finish reason |
| `interactions_*.sse`, `interactions_requests.json` | real exchanges with Google's Interactions API, recorded on 3 Oct 2026 by `anomalyco/opencode` (MIT, see THIRD_PARTY.md) in `packages/ai/test/fixtures/recordings/google-interactions/`: a call with its signatures, the answer after its result (the two requests are kept), and a long thought with summaries |
