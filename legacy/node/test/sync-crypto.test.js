// The vault's encryption: what a sealed message survives, what it refuses, and
// what a passphrase has to do with the key that opens everything.

import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { describe, it } from "node:test";

import {
  BadCiphertext,
  BadPassphrase,
  KDF,
  MIN_PASSPHRASE,
  createKeyring,
  decodeKey,
  deriveKey,
  encodeKey,
  open,
  seal,
  unlockKeyring,
} from "../src/sync/crypto.js";

/** The keyring's additional data, private to crypto.js: a test builds keyrings by hand with it. */
const KEYRING_AAD = "zclaude-keyring-v1";
/** Fast parameters for the tests that only exercise the wrapping, not the cost. */
const SMALL = { N: 1024, r: 8, p: 1 };
const b64 = (buffer) => Buffer.from(buffer).toString("base64");
const PASSPHRASE = "correct horse battery staple";

/** A keyring in the stored shape, under parameters that cost nothing. */
async function smallKeyring(passphrase = PASSPHRASE) {
  const vaultKey = randomBytes(32);
  const salt = randomBytes(16);
  const wrappingKey = await deriveKey(passphrase, salt, SMALL);
  return {
    keyring: {
      v: 1,
      kdf: { name: "scrypt", ...SMALL, salt: b64(salt) },
      wrap: seal(wrappingKey, vaultKey, KEYRING_AAD),
    },
    vaultKey,
  };
}

/** The same base64 text with its first byte changed, so no decoding leniency hides the change. */
function corrupt(text) {
  const bytes = Buffer.from(text, "base64");
  bytes[0] ^= 1;
  return b64(bytes);
}

describe("seal and open", () => {
  const key = randomBytes(32);

  it("round-trips text and bytes under the key and the file's name", () => {
    const sealed = seal(key, "journal of machine a", "journal-a.json");
    assert.equal(open(key, sealed, "journal-a.json").toString(), "journal of machine a");
    const bytes = randomBytes(64);
    assert.deepEqual(open(key, seal(key, bytes, "keyring.json"), "keyring.json"), bytes);
  });

  it("uses a fresh IV for every message, so two seals of one text differ", () => {
    const first = seal(key, "same", "a");
    const second = seal(key, "same", "a");
    assert.notEqual(first.iv, second.iv);
    assert.notEqual(first.ct, second.ct);
    assert.equal(seal(key, "same", "a").ct.length, first.ct.length);
  });

  it("refuses a ciphertext whose ct, tag or iv was altered, and one under another name", () => {
    const sealed = seal(key, "a profile's key", "journal-a.json");
    for (const field of ["ct", "tag", "iv"]) {
      assert.throws(() => open(key, { ...sealed, [field]: corrupt(sealed[field]) }, "journal-a.json"), BadCiphertext);
    }
    assert.throws(() => open(key, sealed, "journal-b.json"), BadCiphertext, "a file swapped for another's name");
    assert.throws(() => open(key, { ...sealed, ct: sealed.ct.slice(0, -4) }, "journal-a.json"), BadCiphertext);
    assert.throws(() => open(key, { ...sealed, tag: "AAAA" }, "journal-a.json"), BadCiphertext, "a short tag");
  });

  it("refuses it under another vault's key, and names the file it could not open", () => {
    const sealed = seal(key, "a profile's key", "journal-a.json");
    assert.throws(
      () => open(randomBytes(32), sealed, "journal-a.json"),
      (error) => error instanceof BadCiphertext && /journal-a\.json/u.test(error.message),
    );
  });
});

describe("the key derivation", () => {
  it("derives the same key from the same passphrase and salt, and another from another salt", async () => {
    const salt = randomBytes(16);
    const first = await deriveKey(PASSPHRASE, salt, SMALL);
    assert.equal(first.length, 32);
    assert.deepEqual(await deriveKey(PASSPHRASE, salt, SMALL), first);
    assert.notDeepEqual(await deriveKey(PASSPHRASE, randomBytes(16), SMALL), first);
    assert.notDeepEqual(await deriveKey("another passphrase", salt, SMALL), first);
  });

  it("normalises the passphrase to NFKC, so a key typed either way is one key", async () => {
    const composed = "café clutter";
    const decomposed = composed.normalize("NFD");
    assert.notEqual(composed, decomposed);
    const salt = randomBytes(16);
    assert.deepEqual(await deriveKey(composed, salt, SMALL), await deriveKey(decomposed, salt, SMALL));
  });
});

describe("createKeyring", () => {
  it(`refuses a passphrase under ${MIN_PASSPHRASE} characters, before doing any work`, async () => {
    await assert.rejects(createKeyring("x".repeat(MIN_PASSPHRASE - 1)), new RegExp(`at least ${MIN_PASSPHRASE}`, "u"));
  });

  it(`accepts one of exactly ${MIN_PASSPHRASE}, at the parameters it stores`, async () => {
    const { keyring, vaultKey } = await createKeyring("x".repeat(MIN_PASSPHRASE));
    assert.equal(vaultKey.length, 32);
    assert.deepEqual(
      { ...keyring.kdf, salt: undefined },
      { ...KDF, salt: undefined },
      "the KDF's parameters travel with the keyring",
    );
    assert.equal(keyring.v, 1);
    assert.ok(keyring.createdAt);
  });

  it("stores the vault key wrapped, never as itself", async () => {
    const { keyring, vaultKey } = await createKeyring(PASSPHRASE);
    const stored = JSON.stringify(keyring);
    assert.equal(stored.includes(vaultKey.toString("base64")), false);
    assert.equal(stored.includes(vaultKey.toString("hex")), false);
    assert.equal(stored.includes(PASSPHRASE), false);
  });
});

describe("unlockKeyring", () => {
  it("returns the same key for the right passphrase, and BadPassphrase for a wrong one", async () => {
    const { keyring, vaultKey } = await smallKeyring();
    assert.deepEqual(await unlockKeyring(keyring, PASSPHRASE), vaultKey);
    await assert.rejects(unlockKeyring(keyring, `${PASSPHRASE}!`), BadPassphrase);
  });

  it("opens a keyring made with a composed passphrase with the same words typed decomposed", async () => {
    const composed = "café clutter"; // U+00E9
    const decomposed = composed.normalize("NFD"); // e + U+0301
    const { keyring, vaultKey } = await smallKeyring(composed);
    assert.deepEqual(await unlockKeyring(keyring, decomposed), vaultKey);
    assert.deepEqual(await unlockKeyring(keyring, composed.normalize("NFC")), vaultKey);
  });

  it("refuses a keyring that is not version 1 or not scrypt", async () => {
    const { keyring } = await smallKeyring();
    await assert.rejects(unlockKeyring({ ...keyring, v: 2 }, PASSPHRASE), /sync off --erase/u);
    await assert.rejects(
      unlockKeyring({ ...keyring, kdf: { ...keyring.kdf, name: "argon2" } }, PASSPHRASE),
      /sync off --erase/u,
    );
    await assert.rejects(unlockKeyring(null, PASSPHRASE), /sync off --erase/u);
  });

  it("says BadPassphrase, not an error about the file, when the wrapped key was altered", async () => {
    const { keyring } = await smallKeyring();
    await assert.rejects(
      unlockKeyring({ ...keyring, wrap: { ...keyring.wrap, ct: corrupt(keyring.wrap.ct) } }, PASSPHRASE),
      BadPassphrase,
    );
  });

  it("opens what createKeyring wrote, at the real KDF, typed composed and decomposed", async () => {
    const composed = "vault passphrase café"; // U+00E9
    const { keyring, vaultKey } = await createKeyring(composed);
    assert.deepEqual(keyring.kdf, { ...KDF, salt: keyring.kdf.salt }, "the keyring carries the real parameters");
    assert.deepEqual(await unlockKeyring(keyring, composed.normalize("NFD")), vaultKey);
    assert.deepEqual(await unlockKeyring(keyring, composed), vaultKey);
  });
});

describe("encodeKey and decodeKey", () => {
  it("round-trip a vault key, and refuse text that is not 32 bytes", () => {
    const key = randomBytes(32);
    assert.deepEqual(decodeKey(encodeKey(key)), key);
    assert.throws(() => decodeKey(""), /not 32 bytes/u);
    assert.throws(() => decodeKey(b64(randomBytes(16))), /not 32 bytes/u);
  });
});
