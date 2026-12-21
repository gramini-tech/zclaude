// The encryption behind sync: what is stored in a user's Drive is ciphertext
// only, and the key that opens it never leaves the user's machines.
//
// A random 256-bit vault key encrypts everything (AES-256-GCM, a fresh 96-bit
// IV per message, the file's name as additional data so a file cannot be
// swapped for another). The keyring in Drive holds that vault key wrapped under
// a key derived from the recovery passphrase with scrypt, and a check value
// sealed under the vault key, so a machine can tell whether the key it holds
// opens this vault. The passphrase is set once, on the first machine, and is
// used only when no machine is left to approve a new one; day to day a new
// machine is given the key by a machine already in the vault (devices.js).
// Google, Gramini and anyone who reads the Drive folder see the KDF's
// parameters and ciphertext.
//
// scrypt rather than Argon2 because it is in Node's own crypto, so nothing is
// added to the supply chain for the one primitive that guards everything.
// N = 2^17, r = 8, p = 1 is the OWASP figure for scrypt: 128 MiB and about a
// third of a second per derivation, paid when the keyring is made or opened
// with the passphrase.

import {
  createCipheriv,
  createDecipheriv,
  createHash,
  createPrivateKey,
  createPublicKey,
  diffieHellman,
  generateKeyPairSync,
  hkdfSync,
  randomBytes,
  scrypt as scryptCallback,
} from "node:crypto";

/** The KDF's parameters for a new keyring. Stored with it, so a vault is read with the parameters it was made with. */
export const KDF = Object.freeze({ name: "scrypt", N: 131_072, r: 8, p: 1 });
/** A passphrase shorter than this is refused: scrypt slows a guess, it cannot make a short secret long. */
export const MIN_PASSPHRASE = 12;
/** Additional data binding a wrapped key to its purpose, so a journal's ciphertext can never pass as a keyring. */
const KEYRING_AAD = "zclaude-keyring-v1";
const KEYRING_CHECK_AAD = "zclaude-keyring-check-v1";
const KEYRING_CHECK_TEXT = "the key of this zclaude vault";
const KEY_BYTES = 32;
const IV_BYTES = 12;

/** A wrong passphrase, or a keyring that was tampered with: GCM cannot tell the two apart, and neither can we. */
export class BadPassphrase extends Error {
  constructor() {
    super("That passphrase does not open this vault.");
    this.name = "BadPassphrase";
  }
}

/** A message that does not decrypt under the vault key: altered, truncated, or written under another vault. */
export class BadCiphertext extends Error {
  constructor(what) {
    super(`${what} could not be decrypted with this vault's key.`);
    this.name = "BadCiphertext";
  }
}

const b64 = (buffer) => Buffer.from(buffer).toString("base64");
const unb64 = (text) => Buffer.from(String(text ?? ""), "base64");

/** The passphrase as bytes, NFKC-normalised so the same words typed on two keyboards derive the same key. */
function passphraseBytes(passphrase) {
  return Buffer.from(String(passphrase).normalize("NFKC"), "utf8");
}

/**
 * The key a passphrase derives under these parameters and salt.
 * @param {string} passphrase
 * @param {Buffer} salt
 * @param {{N: number, r: number, p: number}} params
 * @returns {Promise<Buffer>}
 */
export function deriveKey(passphrase, salt, { N, r, p }) {
  // 128 * N * r bytes, with headroom: Node refuses by default above 32 MiB.
  const maxmem = 256 * N * r;
  return new Promise((resolve, reject) => {
    scryptCallback(passphraseBytes(passphrase), salt, KEY_BYTES, { N, r, p, maxmem }, (error, key) =>
      error ? reject(error) : resolve(key),
    );
  });
}

/**
 * Encrypt `plaintext` under `key`, bound to `aad`.
 * @param {Buffer} key 32 bytes
 * @param {Buffer | string} plaintext
 * @param {string} aad what this message is (a file name), checked at decryption
 * @returns {{iv: string, ct: string, tag: string}}
 */
export function seal(key, plaintext, aad) {
  const iv = randomBytes(IV_BYTES);
  const cipher = createCipheriv("aes-256-gcm", key, iv);
  cipher.setAAD(Buffer.from(aad, "utf8"));
  const ct = Buffer.concat([cipher.update(plaintext), cipher.final()]);
  return { iv: b64(iv), ct: b64(ct), tag: b64(cipher.getAuthTag()) };
}

/**
 * Decrypt what `seal` produced. Throws BadCiphertext on any mismatch.
 * @param {Buffer} key
 * @param {{iv: string, ct: string, tag: string}} sealed
 * @param {string} aad
 * @returns {Buffer}
 */
export function open(key, sealed, aad) {
  try {
    const decipher = createDecipheriv("aes-256-gcm", key, unb64(sealed?.iv));
    decipher.setAAD(Buffer.from(aad, "utf8"));
    decipher.setAuthTag(unb64(sealed?.tag));
    return Buffer.concat([decipher.update(unb64(sealed?.ct)), decipher.final()]);
  } catch {
    throw new BadCiphertext(aad);
  }
}

/**
 * A new vault: a random vault key and the keyring that stores it under the passphrase.
 * @param {string} passphrase
 * @returns {Promise<{keyring: object, vaultKey: Buffer}>}
 */
export async function createKeyring(passphrase) {
  if (String(passphrase).length < MIN_PASSPHRASE) {
    throw new Error(`A sync passphrase needs at least ${MIN_PASSPHRASE} characters.`);
  }
  const vaultKey = randomBytes(KEY_BYTES);
  const salt = randomBytes(16);
  const wrappingKey = await deriveKey(passphrase, salt, KDF);
  const keyring = {
    v: 1,
    kdf: { ...KDF, salt: b64(salt) },
    wrap: seal(wrappingKey, vaultKey, KEYRING_AAD),
    check: seal(vaultKey, KEYRING_CHECK_TEXT, KEYRING_CHECK_AAD),
    createdAt: new Date().toISOString(),
  };
  return { keyring, vaultKey };
}

/**
 * Whether a vault key opens the vault a keyring wraps: read without any
 * passphrase, from the keyring's check value.
 * @param {object} keyring as createKeyring wrote it
 * @param {Buffer} vaultKey
 * @returns {boolean}
 */
export function keyringOpens(keyring, vaultKey) {
  if (!keyring?.check) return false;
  try {
    return open(vaultKey, keyring.check, KEYRING_CHECK_AAD).toString("utf8") === KEYRING_CHECK_TEXT;
  } catch {
    return false;
  }
}

/**
 * The vault key a passphrase opens. Throws BadPassphrase when it does not.
 * @param {object} keyring as createKeyring wrote it
 * @param {string} passphrase
 * @returns {Promise<Buffer>}
 */
export async function unlockKeyring(keyring, passphrase) {
  const kdf = keyring?.kdf;
  if (keyring?.v !== 1 || kdf?.name !== "scrypt")
    throw new Error(
      "This vault is not in the format this zclaude reads. Run `zclaude sync off --erase`, then `zclaude sync on`.",
    );
  const wrappingKey = await deriveKey(passphrase, unb64(kdf.salt), kdf);
  try {
    return open(wrappingKey, keyring.wrap, KEYRING_AAD);
  } catch {
    throw new BadPassphrase();
  }
}

/** A vault key as text, for the machine's own secret store, and back. */
export const encodeKey = (key) => b64(key);
export function decodeKey(text) {
  const key = unb64(text);
  if (key.length !== KEY_BYTES) throw new Error("The stored vault key is not 32 bytes.");
  return key;
}

// ---------------------------------------------------------------- devices
//
// How a vault key reaches a new machine without a passphrase: the new machine
// makes an X25519 key pair and publishes the public half; a machine that holds
// the vault key seals it to that public key (an ephemeral X25519 key, HKDF-SHA256,
// AES-256-GCM) and leaves the sealed copy in the vault. Only the new machine's
// private key opens it, and the private key never leaves that machine. The
// person approving compares a short code derived from the public key on both
// screens, so a request planted by someone else in the folder shows a code that
// does not match.

const GRANT_INFO = "zclaude-grant-v1";

/** A new device key pair, as PEM text (private: PKCS#8, public: SPKI). */
export function createDeviceKey() {
  const { publicKey, privateKey } = generateKeyPairSync("x25519");
  return {
    publicKey: publicKey.export({ type: "spki", format: "pem" }).toString(),
    privateKey: privateKey.export({ type: "pkcs8", format: "pem" }).toString(),
  };
}

/** The six-digit code both screens show for a device's public key: 20 bits of its SHA-256, zero-padded. */
export function deviceCode(publicKeyPem) {
  const digest = createHash("sha256").update(String(publicKeyPem)).digest();
  const value = ((digest[0] << 12) | (digest[1] << 4) | (digest[2] >> 4)) % 1_000_000;
  return String(value).padStart(6, "0");
}

function grantKey(shared, ephemeralPem, recipientPem) {
  return Buffer.from(hkdfSync("sha256", shared, Buffer.from(`${ephemeralPem}${recipientPem}`), GRANT_INFO, KEY_BYTES));
}

/**
 * The vault key sealed to a device's public key.
 * @param {Buffer} vaultKey
 * @param {string} recipientPem the device's public key
 * @param {string} aad the grant's file name
 */
export function sealToDevice(vaultKey, recipientPem, aad) {
  const ephemeral = generateKeyPairSync("x25519");
  const ephemeralPem = ephemeral.publicKey.export({ type: "spki", format: "pem" }).toString();
  const shared = diffieHellman({ privateKey: ephemeral.privateKey, publicKey: createPublicKey(recipientPem) });
  return { ephemeral: ephemeralPem, sealed: seal(grantKey(shared, ephemeralPem, recipientPem), vaultKey, aad) };
}

/**
 * Open a grant with this device's private key. Throws BadCiphertext when it was not sealed to this device.
 * @param {{ephemeral: string, sealed: {iv: string, ct: string, tag: string}}} grant
 * @param {string} privateKeyPem
 * @param {string} publicKeyPem this device's public key, as the grant was sealed to it
 * @param {string} aad
 */
export function openFromDevice(grant, privateKeyPem, publicKeyPem, aad) {
  const shared = diffieHellman({
    privateKey: createPrivateKey(privateKeyPem),
    publicKey: createPublicKey(grant.ephemeral),
  });
  const key = open(grantKey(shared, grant.ephemeral, publicKeyPem), grant.sealed, aad);
  if (key.length !== KEY_BYTES) throw new BadCiphertext(aad);
  return key;
}
