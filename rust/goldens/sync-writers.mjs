// Sync goldens, written by the Node version's own code (never assembled by hand), into
// rust/goldens/sync/, and the reader that opens what the Rust crate wrote.
//
//   node rust/goldens/sync-writers.mjs                 write the goldens
//   node rust/goldens/sync-writers.mjs --verify <dir>  open a vault the Rust crate wrote (see zclaude-sync's tests)
//
// Everything here runs on scratch homes under the OS temp directory with a throwaway vault and
// made-up tokens; it never touches ~/.zclaude, the Keychain or the network.

// eslint-disable-next-line n/no-unsupported-features/node-builtins -- a developer script on whatever Node runs it (never shipped); `cp` is Node 22.3
import { cp, mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";

// A fixed clock, so a rerun writes the same stamps.
const FIXED_NOW = Date.parse("2026-12-20T09:00:00.000Z");
const RealDate = Date;
// eslint-disable-next-line unicorn/no-global-object-property-assignment -- the goldens need Node's writers on a fixed clock
globalThis.Date = class extends RealDate {
  static now() {
    return FIXED_NOW;
  }
  constructor(...parts) {
    super(...(parts.length > 0 ? parts : [FIXED_NOW]));
  }
};

const made = await mkdtemp(path.join(tmpdir(), "zclaude-sync-goldens-"));
// The real path: a pinned folder is stored through its symlinks, and `~/` only matches when the home is one too.
const base = await realpath(made);
// Nothing resolves from the real home, even before a scratch machine is chosen.
process.env.HOME = base;
process.env.ZCLAUDE_HOME = path.join(base, ".zclaude");
process.env.ZCLAUDE_LOG_DIR = path.join(base, "logs");
process.env.ZCLAUDE_NO_KEYCHAIN = "1";

const sync = {
  crypto: await import("../../legacy/node/src/sync/crypto.js"),
  journal: await import("../../legacy/node/src/sync/journal.js"),
  devices: await import("../../legacy/node/src/sync/devices.js"),
  engine: await import("../../legacy/node/src/sync/engine.js"),
  login: await import("../../legacy/node/src/sync/remote-login.js"),
  vault: await import("../../legacy/node/src/sync/vault.js"),
};

/**
A folder in memory with Drive's behaviour that sync depends on.
*/
function fakeDrive(initial = {}) {
  const files = new Map();
  let counter = 0;
  const add = (name, text) => {
    counter += 1;
    const id = `id${counter}`;
    files.set(id, { id, name, text, createdTime: new RealDate(FIXED_NOW + counter * 1000).toISOString() });
    return id;
  };
  for (const [name, text] of Object.entries(initial)) add(name, text);
  return {
    files,
    list: async () => Array.from(files.values(), ({ id, name, createdTime }) => ({ id, name, createdTime })),
    read: async (id) => files.get(id).text,
    create: async (name, text) => add(name, text),
    update: async (id, text) => {
      files.get(id).text = text;
    },
    remove: async (id) => {
      files.delete(id);
    },
    dump: () => Object.fromEntries(Array.from(files.values(), (file) => [file.name, file.text])),
  };
}

function homes(name) {
  const root = path.join(base, name);
  const environment = {
    ...process.env,
    HOME: root,
    ZCLAUDE_HOME: path.join(root, ".zclaude"),
    ZCLAUDE_NO_KEYCHAIN: "1",
  };
  return {
    root,
    env: environment,
    use: () => Object.assign(process.env, { HOME: root, ZCLAUDE_HOME: environment.ZCLAUDE_HOME }),
  };
}

const platform = "linux";

// ---------------------------------------------------------------- verify mode

async function filesOf(directory) {
  const out = {};
  const names = await readdir(directory);
  for (const name of names) out[name] = await readFile(path.join(directory, name), "utf8");
  return out;
}

/**
Every check on a vault, in order; each failing one lands in `problems`.
*/
function checker() {
  const problems = [];
  const check = (ok, what) => {
    if (!ok) problems.push(what);
  };
  return { problems, check };
}

async function verifyKeyring({ meta, vaultKey, text, check }) {
  if (!meta.passphrase) return;
  const keyring = JSON.parse(text("keyring.json"));
  let opened;
  try {
    opened = await sync.crypto.unlockKeyring(keyring, meta.passphrase);
  } catch {
    // A keyring that does not open is the problem `check` reports below.
  }
  check(opened && Buffer.compare(opened, vaultKey) === 0, "keyring.json opens with the passphrase");
  check(sync.crypto.keyringOpens(keyring, vaultKey), "keyring check opens with the key");
}

function verifyJournals({ meta, vaultKey, text, check }) {
  const journals = Object.entries(meta.journals ?? {});
  for (const [machine, hashes] of journals) {
    const journal = sync.journal.openJournal(text(`journal-${machine}.json`), vaultKey);
    check(journal.machine === machine, `journal ${machine} names its machine`);
    for (const [key, hash] of Object.entries(hashes)) {
      check(sync.engine.hashOf(journal.entries[key]?.value) === hash, `journal ${machine}: hash of ${key}`);
    }
  }
}

function verifyGrant({ meta, vaultKey, text, check }) {
  if (!meta.grant) return;
  const { machine, device, requestId } = meta.grant;
  const body = JSON.parse(text(`grant-${machine}.json`));
  check(body.v === 1 && body.requestId === requestId, "the grant answers the request");
  const key = sync.crypto.openFromDevice(body, device.privateKey, device.publicKey, `grant-${machine}.json`);
  check(Buffer.compare(key, vaultKey) === 0, "the grant opens with the joiner's device key");
}

function verifyLogin({ meta, text, check }) {
  if (!meta.login) return;
  const { machine, profile, device, accessToken } = meta.login;
  const name = `login-${machine}-${profile}.json`;
  const opened = sync.login.openLogin(name, JSON.parse(text(name)), device);
  check(opened.blob.claudeAiOauth.accessToken === accessToken, "the login opens with the target's device key");
  check(opened.owner.accountUuid === meta.login.accountUuid, "the login carries its owner");
}

function verifyDevices({ names, text, check }) {
  const announcements = names.filter((one) => one.startsWith("device-") || one.startsWith("request-"));
  for (const name of announcements) {
    const body = JSON.parse(text(name));
    check(
      body.v === 1 && typeof body.machine === "string" && typeof body.publicKey === "string",
      `${name} has its fields`,
    );
  }
}

async function verifyRound({ meta, drive, vaultKey, names, check }) {
  const node = homes("verify");
  node.use();
  await mkdir(path.join(node.root, "proj"), { recursive: true });
  // What the newer zclaude keeps beside the journals (the configuration sync's manifests and
  // contents), as it stands before Node's round: it must stand the same after it.
  const later = () =>
    Object.fromEntries(Object.entries(drive.dump()).filter(([name]) => /^(config|blob)-/u.test(name)));
  const before = JSON.stringify(later());
  const result = await sync.engine.syncRound({
    drive,
    env: node.env,
    platform,
    vaultKey,
    now: () => FIXED_NOW + 5000,
  });
  const { getRegistered } = await import("../../legacy/node/src/profiles/registry.js");
  for (const name of meta.round.profiles) {
    const record = await getRegistered(name, node.env);
    check(record, `Node applied profile ${name}`);
  }
  const reported = meta.round.applied ?? [];
  for (const line of reported) {
    check(
      result.applied.some((one) => one.startsWith(line)),
      `Node reported "${line}" (got ${JSON.stringify(result.applied)})`,
    );
  }
  // Files of a kind this Node does not know (the config sync's `config-*` manifests and `blob-*` contents
  // live beside the journals) are neither read nor deleted by a round.
  const laterKinds = names.filter((one) => /^(config|blob)-/u.test(one));
  for (const name of laterKinds) check(drive.dump()[name] !== undefined, `Node left ${name} alone`);
  check(JSON.stringify(later()) === before, "Node changed none of the config or blob files");
  check(result.pushed.length === 0, `Node had nothing of its own to push (pushed ${JSON.stringify(result.pushed)})`);
}

async function verifyState({ meta, directory, check }) {
  const node = homes("state");
  const stateFile = path.join(node.env.ZCLAUDE_HOME, "sync", "state.json");
  await mkdir(path.dirname(stateFile), { recursive: true });
  await writeFile(stateFile, await readFile(path.join(directory, "state.json")));
  const state = await sync.engine.readSyncState(node.env);
  for (const [field, want] of Object.entries(meta.state)) {
    check(JSON.stringify(state[field]) === JSON.stringify(want), `state.${field} reads as ${JSON.stringify(want)}`);
  }
}

async function verify(directory) {
  const meta = JSON.parse(await readFile(path.join(directory, "meta.json"), "utf8"));
  const { problems, check } = checker();
  const drive = fakeDrive(await filesOf(path.join(directory, "drive")));
  const vaultKey = sync.crypto.decodeKey(meta.vaultKey);
  const names = Array.from(drive.files.values(), (file) => file.name);
  const text = (name) => drive.dump()[name];
  const vault = { meta, directory, drive, vaultKey, names, text, check };

  await verifyKeyring(vault);
  verifyJournals(vault);
  verifyGrant(vault);
  verifyLogin(vault);
  verifyDevices(vault);
  if (meta.round) await verifyRound(vault);
  if (meta.state) await verifyState(vault);

  if (problems.length > 0) {
    console.error(JSON.stringify({ ok: false, problems }, undefined, 2));
    return false;
  }
  console.log(JSON.stringify({ ok: true }));
  return true;
}

if (process.argv[2] === "--verify") {
  let isVerified;
  try {
    isVerified = await verify(process.argv[3]);
  } finally {
    await rm(base, { recursive: true, force: true });
  }
  // eslint-disable-next-line n/no-process-exit, unicorn/no-process-exit -- the exit code is the verdict the Rust interop test reads; ending here keeps a verify run from rewriting the goldens below
  process.exit(isVerified ? 0 : 1);
}

const passphrase = "correct horse battery staple";
// ---------------------------------------------------------------- goldens

const out = new URL("sync/", import.meta.url).pathname;
await rm(out, { recursive: true, force: true });
await mkdir(path.join(out, "drive"), { recursive: true });

const { putRegistered, getRegistered } = await import("../../legacy/node/src/profiles/registry.js");
const { saveCredential } = await import("../../legacy/node/src/store.js");
const { setActive, setPin } = await import("../../legacy/node/src/active.js");
const { writeRouterConfig } = await import("../../legacy/node/src/router/config.js");

const { keyring, vaultKey } = await sync.crypto.createKeyring(passphrase);
const drive = fakeDrive({ "keyring.json": JSON.stringify(keyring) });

// Machine one: three kinds of profile, a route table whose keys sort differently in ICU and byte
// order, the active account and a pinned folder.
const n1 = homes("n1");
n1.use();
await mkdir(path.join(n1.root, "proj"), { recursive: true });
await putRegistered(
  {
    name: "work",
    provider: "anthropic",
    share: { config: true, history: false },
    label: "Work",
    account: {
      accountUuid: "a-1",
      organizationUuid: "o-1",
      email: "me@example.com",
      organization: "Example Inc",
      boundAt: "2026-12-01T00:00:00.000Z",
    },
  },
  n1.env,
);
await putRegistered({ name: "glm", provider: "zai", label: "GLM" }, n1.env);
await saveCredential(
  { apiKey: "zai-test-key-not-real", email: "zai@example.com", source: "oauth" },
  { env: n1.env, platform, profile: "glm" },
);
await putRegistered(
  {
    name: "ml",
    provider: "vllm",
    url: "http://ml.example.lan:8003/", // eslint-disable-line sonarjs/no-clear-text-protocols, unicorn/prefer-https -- a LAN model server
    network: "vpn",
    model: { id: "qwen-local", contextWindow: 131_072, tools: true },
    equivalent: "haiku",
  },
  n1.env,
);
await writeRouterConfig(
  {
    version: 2,
    burst: { maxWaitMs: 5000, maxAttempts: 4, Zed: 1, alpha: 2, _x: 3, 10: "ten", 9: "nine" },
    Mixed: { b: 1, B: 2, a: 3, A: 4, "a-b": 5, a_b: 6, a1: 7 },
  },
  { env: n1.env },
);
await setActive("work", n1.env);
await setPin(path.join(n1.root, "proj"), "glm", n1.env);

const round = { drive, platform, vaultKey, now: () => FIXED_NOW };
const first = await sync.engine.syncRound({ ...round, env: n1.env });
const state1 = await sync.engine.readSyncState(n1.env);

// Machine two starts empty and joins what machine one pushed.
const n2 = homes("n2");
n2.use();
await mkdir(path.join(n2.root, "proj"), { recursive: true });
const second = await sync.engine.syncRound({ ...round, env: n2.env, now: () => FIXED_NOW + 1000 });
const state2 = await sync.engine.readSyncState(n2.env);

// A third machine asks to join; machine one approves; a login is sealed to it.
const joiner = { machine: "11111111-2222-4333-8444-555555555555", label: "b-laptop", ...sync.crypto.createDeviceKey() };
await sync.devices.requestJoin(drive, {
  machine: joiner.machine,
  label: joiner.label,
  publicKey: joiner.publicKey,
  now: FIXED_NOW + 2000,
});
const [request] = await sync.devices.pendingRequests(drive, { self: state1.machine, now: FIXED_NOW + 2500 });
const approved = await sync.devices.approve(drive, request, vaultKey, { now: FIXED_NOW + 3000 });
const login = sync.login.sealLogin({
  blob: {
    claudeAiOauth: {
      accessToken: "test-access-not-real",
      refreshToken: "test-refresh-not-real",
      expiresAt: FIXED_NOW + 3_600_000,
      scopes: ["user:profile", "user:inference"],
      subscriptionType: "max",
      // eslint-disable-next-line unicorn/no-null -- the sealed login carries `rateLimitTier: null` as Claude Code's credentials do; undefined would drop the field from the sealed blob
      rateLimitTier: null,
    },
  },
  owner: { accountUuid: "a-1", organizationUuid: "o-1" },
  machine: joiner.machine,
  publicKey: joiner.publicKey,
  profile: "work",
  from: state1.machine,
  now: FIXED_NOW + 4000,
});
await sync.login.sendLogin(drive, login);

for (const [name, content] of Object.entries(drive.dump())) await writeFile(path.join(out, "drive", name), content);
const copyHome = async (node, name, files) => {
  for (const file of files) {
    const target = path.join(out, name, file);
    await mkdir(path.dirname(target), { recursive: true });
    try {
      await cp(path.join(node.env.ZCLAUDE_HOME, file), target);
    } catch {
      // A home that never got that file has nothing to copy.
    }
  }
};
await copyHome(n1, "n1", [
  "profiles.json",
  "accounts.json",
  "router.json",
  "sync/state.json",
  "sync/journal.json",
  "sync/secrets.json",
  "profiles/glm/zai-credentials.json",
  "profiles/glm/zai-profile.json",
]);
await copyHome(n2, "n2", ["profiles.json", "accounts.json", "router.json", "sync/state.json", "sync/journal.json"]);

// Primitives on fixed inputs: what Rust must reproduce or open.
const salt = Buffer.from("0123456789abcdef");
const derived = await sync.crypto.deriveKey("pässwörd ﬁnal 12345", salt, sync.crypto.KDF);
const sealKey = Buffer.alloc(32, 7);
const sealed = sync.crypto.seal(sealKey, "plaintext ✓", "journal-x.json");
const forGrant = sync.crypto.sealToDevice(vaultKey, joiner.publicKey, "grant-vector.json");
const jsonValues = [
  // eslint-disable-next-line unicorn/no-null -- JSON null is one of the values Rust must hash like Node does
  null,
  "text",
  [1, { b: 1, a: 2 }],
  { burst: { maxWaitMs: 1, maxAttempts: 2 } },
  // eslint-disable-next-line unicorn/no-null -- a null nested inside a collation sample
  { Mixed: { b: 1, B: 2, a: 3, A: 4, "a-b": 5, a_b: 6, a1: 7 }, _readme: ["x"], 10: 1, 9: 2, z: [null] },
  // eslint-disable-next-line unicorn/no-null -- the shape a profile without an account is stored in
  { provider: "anthropic", share: { config: true, history: false }, account: null },
];
const sortable = [];
for (let index = 32; index < 127; index += 1) sortable.push(String.fromCodePoint(index));
const words = [
  "maxAttempts",
  "maxWaitMs",
  "_readme",
  "a",
  "A",
  "ab",
  "aB",
  "Ab",
  "AB",
  "a-b",
  "a_b",
  "a b",
  "a1",
  "1a",
  "10",
  "9",
  "Zed",
  "alpha",
  "beta",
  "Beta",
  "x.y",
  "x_y",
  "x-y",
  "version",
  "burst",
  "routes",
];
function seededRandom(first) {
  let seed = first;
  return () => {
    seed = (seed * 1_103_515_245 + 12_345) % 2_147_483_648;
    return seed / 2_147_483_648;
  };
}
const random = seededRandom(12_345);
const alphabet = "abAB09_-. ,:/@#~$xyXY";
for (let index = 0; index < 400; index += 1) {
  const length = 1 + Math.floor(random() * 6);
  words.push(Array.from({ length }, () => alphabet[Math.floor(random() * alphabet.length)]).join(""));
}
const ordered = (list) => [...list].toSorted((a, b) => a.localeCompare(b, "en"));
const vectors = {
  scrypt: {
    passphrase: "pässwörd ﬁnal 12345",
    salt: salt.toString("base64"),
    N: sync.crypto.KDF.N,
    r: sync.crypto.KDF.r,
    p: sync.crypto.KDF.p,
    keyHex: derived.toString("hex"),
  },
  seal: { keyHex: sealKey.toString("hex"), aad: "journal-x.json", plaintext: "plaintext ✓", sealed },
  grant: {
    aad: "grant-vector.json",
    device: { publicKey: joiner.publicKey, privateKey: joiner.privateKey },
    grant: forGrant,
    vaultKeyHex: vaultKey.toString("hex"),
  },
  deviceCode: { publicKey: joiner.publicKey, code: sync.crypto.deviceCode(joiner.publicKey) },
  // eslint-disable-next-line unicorn/no-null -- each hash row names its JSON value, and JSON has no undefined: an absent value is written as null
  hashes: jsonValues.map((value) => ({ value: value ?? null, hash: sync.engine.hashOf(value) })),
  collation: { chars: ordered(sortable), words: ordered(words), unsorted: words },
};
await writeFile(path.join(out, "vectors.json"), `${JSON.stringify(vectors, undefined, 2)}\n`);

const meta = {
  fixedNow: FIXED_NOW,
  passphrase,
  vaultKey: sync.crypto.encodeKey(vaultKey),
  n1: { home: n1.env.ZCLAUDE_HOME, userHome: n1.root, machine: state1.machine, label: state1.label, round: first },
  n2: { home: n2.env.ZCLAUDE_HOME, userHome: n2.root, machine: state2.machine, label: state2.label, round: second },
  joiner: {
    machine: joiner.machine,
    label: joiner.label,
    device: { publicKey: joiner.publicKey, privateKey: joiner.privateKey },
    requestId: request.requestId,
    approved,
  },
  login: { machine: joiner.machine, profile: "work", accessToken: "test-access-not-real", accountUuid: "a-1" },
  registryWork: await getRegistered("work", n1.env),
};
await writeFile(path.join(out, "meta.json"), `${JSON.stringify(meta, undefined, 2)}\n`);
console.log(`wrote ${out}`);
await rm(base, { recursive: true, force: true });
