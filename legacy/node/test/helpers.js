import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

export function jsonResponse(body, { status = 200 } = {}) {
  return Response.json(body, { status, headers: { "Content-Type": "application/json" } });
}

export function envelope(data) {
  return jsonResponse({ code: 0, msg: "ok", data });
}

export function bizEnvelope(data) {
  return jsonResponse({ code: 200, msg: "Operation successful", success: true, data });
}

/** Build a fetch mock from a routing function; records every call. */
export function mockFetch(route) {
  const calls = [];
  const impl = async (url, init = {}) => {
    const method = init.method ?? "GET";
    const body = typeof init.body === "string" && init.body ? JSON.parse(init.body) : undefined;
    const headers = new Headers(init.headers ?? {});
    calls.push({ url: String(url), method, body, authorization: headers.get("authorization") });
    const result = await route({ url: String(url), method, body, headers });
    if (result === undefined || result === null) throw new Error(`unexpected fetch: ${method} ${url}`);
    return result;
  };
  impl.calls = calls;
  return impl;
}

export async function tempHome() {
  const dir = await mkdtemp(join(tmpdir(), "zclaude-test-"));
  return { dir, cleanup: () => rm(dir, { recursive: true, force: true }) };
}

export function isolatedEnv(home, extra = {}) {
  return { HOME: home, ZCLAUDE_HOME: join(home, ".zclaude"), ZCLAUDE_NO_KEYCHAIN: "1", PATH: "", ...extra };
}

/**
 * A reporter frame from `node --test`, which runs each file as a child that
 * reports to the parent over stdout, written as a Buffer (its v8-serialised
 * messages); the commands under test write text. A capture that swallowed a
 * frame would leave the parent waiting 120 s and then failing the file with
 * no test named. Text is never judged by its first bytes: coloured output
 * starts with an escape, which is a control byte too.
 */
function isFrame(chunk) {
  return typeof chunk !== "string";
}

/**
 * Run `run` with the terminal captured: everything written to stdout and
 * stderr as text, reporter frames passed through. Returns { out, err, value };
 * a throw carries `out` and `err` on the error.
 * @param {() => unknown} run
 */
export async function captureOutput(run) {
  const chunks = { out: "", err: "" };
  const original = { out: process.stdout.write, err: process.stderr.write };
  const tap = (key, stream) =>
    function (chunk, ...rest) {
      if (isFrame(chunk)) return original[key].call(stream, chunk, ...rest);
      chunks[key] += String(chunk);
      return true;
    };
  process.stdout.write = tap("out", process.stdout);
  process.stderr.write = tap("err", process.stderr);
  try {
    // Awaited first: in `{ ...chunks, value: await run() }` the spread is
    // taken before the command has printed anything.
    const value = await run();
    return { ...chunks, value };
  } catch (error) {
    if (error && typeof error === "object") Object.assign(error, chunks);
    throw error;
  } finally {
    process.stdout.write = original.out;
    process.stderr.write = original.err;
  }
}
