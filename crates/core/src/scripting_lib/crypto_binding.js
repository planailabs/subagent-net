// The scripts' `internalBinding('crypto')` (the prelude's own JavaScript, for
// node 22's lib/internal/crypto/*.js, which run on it as on node's C++): its
// classes and jobs on the interpreter's `__crypto` (RustCrypto's ciphers,
// signatures, key pairs, key encodings, key agreement, derivations and
// certificates) and `__digest`; what needs randomness draws a seed from the
// run's logged randomness (`crypto.getRandomValues`). A job run async ends in
// node's poll phase (`__poll`), as one of its thread pool's does.
const { codes: { ERR_CRYPTO_ECDH_INVALID_PUBLIC_KEY, ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE } } = __internalErrors;
// node's C++ errors: of their class, `code` their own property.
function cerr(Base, code, message) { const e = new Base(message); e.code = code; return e; }
const ERR_CRYPTO_INVALID_DIGEST = function (name) { return cerr(TypeError, "ERR_CRYPTO_INVALID_DIGEST", name === undefined ? "Invalid digest" : `Invalid digest: ${name}`); };
const ERR_CRYPTO_UNKNOWN_CIPHER = function () { return cerr(Error, "ERR_CRYPTO_UNKNOWN_CIPHER", "Unknown cipher"); };
const ERR_CRYPTO_INVALID_KEYLEN = function () { return cerr(RangeError, "ERR_CRYPTO_INVALID_KEYLEN", "Invalid key length"); };
const ERR_CRYPTO_INVALID_IV = function () { return cerr(TypeError, "ERR_CRYPTO_INVALID_IV", "Invalid initialization vector"); };
const ERR_CRYPTO_INVALID_STATE = function () { return cerr(Error, "ERR_CRYPTO_INVALID_STATE", "Invalid state"); };
const ERR_CRYPTO_INVALID_CURVE = function () { return cerr(TypeError, "ERR_CRYPTO_INVALID_CURVE", "Invalid EC curve name"); };
const ERR_CRYPTO_INVALID_SCRYPT_PARAMS = function () { return cerr(RangeError, "ERR_CRYPTO_INVALID_SCRYPT_PARAMS", "Invalid scrypt params"); };
const ERR_MISSING_PASSPHRASE = function (m) { return cerr(TypeError, "ERR_MISSING_PASSPHRASE", m); };

const kCryptoJobAsync = 0, kCryptoJobSync = 1;
const kKeyTypeSecret = 0, kKeyTypePublic = 1, kKeyTypePrivate = 2;
const kKeyFormatDER = 0, kKeyFormatPEM = 1, kKeyFormatJWK = 2;
const kKeyEncodingPKCS1 = 0, kKeyEncodingPKCS8 = 1, kKeyEncodingSPKI = 2, kKeyEncodingSEC1 = 3;
const kSigEncDER = 0, kSigEncP1363 = 1;
const kSignJobModeSign = 0, kSignJobModeVerify = 1;
const kWebCryptoKeyFormatRaw = 0, kWebCryptoKeyFormatPKCS8 = 1, kWebCryptoKeyFormatSPKI = 2, kWebCryptoKeyFormatJWK = 3;
const kWebCryptoCipherEncrypt = 0, kWebCryptoCipherDecrypt = 1;
const kKeyVariantRSA_SSA_PKCS1_v1_5 = 0, kKeyVariantRSA_PSS = 1, kKeyVariantRSA_OAEP = 2;
const AES = ["CTR", "CBC", "GCM", "KW"];
const variants = {};
AES.forEach((m, i) => { for (const [j, n] of [[0, 128], [1, 192], [2, 256]]) { variants[`kKeyVariantAES_${m}_${n}`] = i * 3 + j; } });
const variantMode = (v) => AES[Math.floor(v / 3)];
const encodings = ["pkcs1", "pkcs8", "spki", "sec1"];

// What the interpreter's crypto says failed, as OpenSSL's error says it.
function ossl(code, hex, library, reason, stack) {
  const e = new Error(`error:${hex}:${library}::${reason}`);
  if (stack !== undefined) { e.opensslErrorStack = stack; }
  e.library = library;
  e.reason = reason;
  e.code = code;
  return e;
}
const osslErrors = {
  "bad decrypt": () => ossl("ERR_OSSL_BAD_DECRYPT", "1C800064", "Provider routines", "bad decrypt"),
  "wrong final block length": () => ossl("ERR_OSSL_WRONG_FINAL_BLOCK_LENGTH", "1C80006B", "Provider routines", "wrong final block length"),
  pem: () => ossl("ERR_OSSL_UNSUPPORTED", "1E08010C", "DECODER routines", "unsupported", ["error:1E08010C:DECODER routines::unsupported"]),
  "no start line": () => ossl("ERR_OSSL_PEM_NO_START_LINE", "0480006C", "PEM routines", "no start line"),
  "padding check failed": () => ossl("ERR_OSSL_RSA_BLOCK_TYPE_IS_NOT_01", "0200006A", "rsa routines", "block type is not 01", ["error:030000EA:digital envelope routines::provider signature failure", "error:1C880004:Provider routines::RSA lib", "error:02000072:rsa routines::padding check failed"]),
  "oaep decoding error": () => ossl("ERR_OSSL_RSA_OAEP_DECODING_ERROR", "02000079", "rsa routines", "oaep decoding error"),
  "decryption failed": () => ossl("ERR_OSSL_RSA_PKCS_DECODING_ERROR", "02000072", "rsa routines", "padding check failed"),
  "data too large for key size": () => ossl("ERR_OSSL_RSA_DATA_TOO_LARGE_FOR_KEY_SIZE", "0200006E", "rsa routines", "data too large for key size"),
  "operation not supported for this keytype": () => ossl("ERR_OSSL_EVP_OPERATION_NOT_SUPPORTED_FOR_THIS_KEYTYPE", "03000096", "digital envelope routines", "operation not supported for this keytype"),
  // (0034) An rsa-pss key's refusals.
  "rsa-pss operation not supported": () => ossl("ERR_OSSL_OPERATION_NOT_SUPPORTED_FOR_THIS_KEYTYPE", "1C8000B2", "Provider routines", "operation not supported for this keytype"),
  "salt too large": () => ossl("ERR_OSSL_RSA_DATA_TOO_LARGE_FOR_KEY_SIZE", "0200006E", "rsa routines", "data too large for key size", ["error:1C880004:Provider routines::RSA lib"]),
  "digest not allowed": () => ossl("ERR_OSSL_DIGEST_NOT_ALLOWED", "1C8000AE", "Provider routines", "digest not allowed"),
  "pss saltlen too small": () => ossl("ERR_OSSL_PSS_SALTLEN_TOO_SMALL", "1C8000AC", "Provider routines", "pss saltlen too small"),
  "illegal or unsupported padding mode": () => ossl("ERR_OSSL_ILLEGAL_OR_UNSUPPORTED_PADDING_MODE", "1C8000A5", "Provider routines", "illegal or unsupported padding mode"),
  "invalid digest": () => ossl("ERR_OSSL_INVALID_DIGEST", "1C80007A", "Provider routines", "invalid digest"),
  "mismatching domain parameters": () => ossl("ERR_OSSL_MISMATCHING_DOMAIN_PARAMETERS", "1C8000CB", "Provider routines", "mismatching domain parameters"),
  "modulus too small": () => ossl("ERR_OSSL_DH_MODULUS_TOO_SMALL", "0280007E", "Diffie-Hellman routines", "modulus too small", ["error:0280007E:Diffie-Hellman routines::modulus too small"]),
  "bad generator": () => ossl("ERR_OSSL_DH_BAD_GENERATOR", "02800065", "Diffie-Hellman routines", "bad generator"),
};
// (0034) What a key pair's generation fails with: OpenSSL's text alone, as node's.
const keygenErrors = {
  "key size too small": "error:1C8000AB:Provider routines::key size too small",
  "bad ffc parameters": "error:05000072:dsa routines::bad ffc parameters",
  "keygen failed": "error:030000E9:digital envelope routines::provider keymgmt failure",
  "modulus too small": "error:0280007E:Diffie-Hellman routines::modulus too small",
};
function failed(r, otherwise) {
  const f = osslErrors[r.err];
  if (f !== undefined) { return f(); }
  return otherwise !== undefined ? otherwise(r.err) : new Error(r.err);
}
const ok = (r) => !(r !== null && typeof r === "object" && !ArrayBuffer.isView(r) && !Array.isArray(r) && typeof r.err === "string");

// Bytes of what node's code gives the binding (a string in an encoding, a
// view, a buffer).
function bytes(v, enc) {
  if (v === undefined || v === null) { return new Uint8Array(0); }
  if (typeof v === "string") { return Buffer.from(v, enc === undefined || enc === "buffer" ? "utf8" : enc); }
  if (v instanceof ArrayBuffer || v instanceof SharedArrayBuffer) { return new Uint8Array(v); }
  if (ArrayBuffer.isView(v)) { return new Uint8Array(v.buffer, v.byteOffset, v.byteLength); }
  return new Uint8Array(0);
}
// A KeyObject's handle (what node's C++ unwraps).
// (0036) A native key object's handle, where no listing sees it (node's
// C++ object's own field).
const nativeHandles = new WeakMap();
function handleIn(x) { return x !== null && typeof x === "object" && nativeHandles.get(x) instanceof KeyObjectHandle ? nativeHandles.get(x) : x; }
function secretBytes(x) { x = handleIn(x); return x instanceof KeyObjectHandle ? x.k.bytes : bytes(x); }
// (0034) The engine's own (`crypto` becomes node's `Crypto`, whose
// `getRandomValues` is node's code on this binding).
function seed() { return __cryptoRandom(new Uint8Array(32)); }
// A Buffer of its own memory (node's C++ makes them so: none of the pool).
function own(u8) { return Buffer.from(toAB(u8)); }
function toAB(u8) { const out = new ArrayBuffer(u8.byteLength); new Uint8Array(out).set(u8); return out; }

const digestNames = { md5: "md5", "rsa-md5": "md5", md5withrsaencryption: "md5", sha1: "sha1", "sha-1": "sha1", "rsa-sha1": "sha1", "rsa-sha1-2": "sha1", sha1withrsaencryption: "sha1", sha224: "sha224", "sha-224": "sha224", "rsa-sha224": "sha224", sha224withrsaencryption: "sha224", sha256: "sha256", "sha-256": "sha256", "rsa-sha256": "sha256", sha256withrsaencryption: "sha256", sha384: "sha384", "sha-384": "sha384", "rsa-sha384": "sha384", sha384withrsaencryption: "sha384", sha512: "sha512", "sha-512": "sha512", "rsa-sha512": "sha512", sha512withrsaencryption: "sha512", "sha512-224": "sha512_224", "rsa-sha512/224": "sha512_224", "sha512-224withrsaencryption": "sha512_224", "sha512-256": "sha512_256", "rsa-sha512/256": "sha512_256", "sha512-256withrsaencryption": "sha512_256" };
const blockSizes = { md5: 64, sha1: 64, sha224: 64, sha256: 64, sha384: 128, sha512: 128, sha512_224: 128, sha512_256: 128 };
function digestName(name) { return typeof name === "string" ? digestNames[name.toLowerCase()] : undefined; }
const signDigest = (d) => d;

// ── Hash, Hmac ──
class Hash {
  constructor(algorithm, xofLen, algorithmId, cache) {
    if (algorithm instanceof Hash) { this.alg = algorithm.alg; this.chunks = algorithm.chunks.slice(); return; }
    this.alg = digestName(algorithm);
    if (this.alg === undefined) { throw new Error("Digest method not supported"); }
    if (xofLen !== undefined) { throw new Error(`Unsupported XOF length ${xofLen}`); }
    this.chunks = [];
  }
  update(data, enc) { this.chunks.push(Uint8Array.from(bytes(data, enc))); return true; }
  digest(enc) { const out = own(__digest(this.alg, Buffer.concat(this.chunks))); return enc === undefined || enc === "buffer" ? out : out.toString(enc); }
}
function hmacBytes(alg, key, data) {
  const block = blockSizes[alg];
  let k = Uint8Array.from(key);
  if (k.length > block) { k = __digest(alg, k); }
  const pad = (x) => { const p = new Uint8Array(block); for (let i = 0; i < block; i++) { p[i] = (k[i] || 0) ^ x; } return p; };
  const inner = __digest(alg, Buffer.concat([pad(0x36), data]));
  return __digest(alg, Buffer.concat([pad(0x5c), inner]));
}
class Hmac {
  init(alg, key) {
    this.alg = digestName(alg);
    if (this.alg === undefined) { throw ERR_CRYPTO_INVALID_DIGEST(alg); }
    this.key = Uint8Array.from(secretBytes(key));
    this.chunks = [];
    this.done = false;
  }
  update(data, enc) { this.chunks.push(Uint8Array.from(bytes(data, enc))); return true; }
  digest(enc) {
    const out = own(this.done ? new Uint8Array(0) : hmacBytes(this.alg, this.key, Buffer.concat(this.chunks)));
    this.done = true;
    return enc === undefined || enc === "buffer" ? out : out.toString(enc);
  }
}
function oneShotDigest(algorithm, algorithmId, cache, input, outputEncoding) {
  const alg = digestName(algorithm);
  if (alg === undefined) { throw new Error("Digest method not supported"); }
  const out = own(__digest(alg, bytes(input)));
  return outputEncoding === "buffer" ? out : out.toString(outputEncoding);
}

// ── Keys ──
// A key: `{ kind: "secret", bytes }`, or `{ kind: "public" | "private",
// asym, curve, der }` (SPKI, PKCS#8).
function parse(kind, data, format, type, passphrase) {
  data = handleIn(data);
  if (data instanceof KeyObjectHandle) {
    if (kind === "public" && data.k.kind === "private") { return { kind: "public", asym: data.k.asym, curve: data.k.curve, der: __crypto("key_public", data.k.der) }; }
    return data.k;
  }
  if (format === kKeyFormatJWK) { return parseJwk(kind === "private", data); }
  const pem = format === kKeyFormatPEM || format === undefined;
  const b = bytes(data);
  const r = __crypto("key_parse", kind, pem ? "pem" : "der", type === undefined ? "" : encodings[type], b, passphrase === undefined || passphrase === null ? undefined : bytes(passphrase));
  if (!ok(r)) {
    if (r.err === "passphrase") { throw ERR_MISSING_PASSPHRASE("Passphrase required for encrypted key"); }
    if (r.err === "bad decrypt") { throw osslErrors["bad decrypt"](); }
    if (pem) { throw osslErrors.pem(); }
    const e = new Error("Failed to read asymmetric key");
    e.opensslErrorStack = ["error:1E08010C:DECODER routines::unsupported"];
    throw e;
  }
  return { kind: r.private ? "private" : "public", asym: r.asym, curve: r.curve, der: r.der };
}
function parseJwk(priv, jwk) {
  const r = __crypto("key_parse", priv ? "private" : "public", "jwk", "", JSON.stringify(jwk), undefined);
  return ok(r) ? { kind: r.private ? "private" : "public", asym: r.asym, curve: r.curve, der: r.der } : undefined;
}
const curveOfJwk = { "P-256": "prime256v1", "P-384": "secp384r1" };
class KeyObjectHandle {
  init(type, data, format, keyType, passphrase) {
    if (type === kKeyTypeSecret) { this.k = { kind: "secret", bytes: Uint8Array.from(bytes(data)) }; return; }
    this.k = parse(type === kKeyTypePrivate ? "private" : "public", data, format, keyType, passphrase);
  }
  initJwk(jwk, namedCurve) {
    if (jwk.kty === "oct") { this.k = { kind: "secret", bytes: Uint8Array.from(Buffer.from(jwk.k, "base64url")) }; return kKeyTypeSecret; }
    const k = parseJwk(jwk.d !== undefined, jwk);
    if (k === undefined) { return undefined; }
    this.k = k;
    return k.kind === "private" ? kKeyTypePrivate : kKeyTypePublic;
  }
  initEDRaw(crv, data, type) {
    const asym = crv.toLowerCase();
    const r = __crypto("key_from_raw", asym, "", bytes(data), type === kKeyTypePrivate);
    if (!ok(r)) { return false; }
    this.k = { kind: type === kKeyTypePrivate ? "private" : "public", asym, curve: undefined, der: r };
    return true;
  }
  initECRaw(curve, data) {
    const c = curveOfJwk[curve] ?? curve;
    const r = __crypto("key_from_raw", "ec", c, bytes(data), false);
    if (!ok(r)) { return false; }
    this.k = { kind: "public", asym: "ec", curve: c, der: r };
    return true;
  }
  getAsymmetricKeyType() { return this.k.asym; }
  getSymmetricKeySize() { return this.k.bytes.length; }
  keyDetail(out) {
    if (this.k.kind === "secret") { out.length = this.k.bytes.length * 8; return out; }
    const d = __crypto("key_details", this.k.der, this.k.kind === "private");
    if (d.publicExponent !== undefined) { d.publicExponent = toAB(d.publicExponent); }
    return Object.assign(out, d);
  }
  equals(other) {
    const a = this.k, b = other.k;
    if (a.kind !== b.kind) { return false; }
    const x = a.kind === "secret" ? a.bytes : a.der, y = b.kind === "secret" ? b.bytes : b.der;
    return x.length === y.length && x.every((v, i) => v === y[i]);
  }
  export(format, type, cipher, passphrase) {
    if (this.k.kind === "secret") { return own(this.k.bytes); }
    const r = __crypto("key_export", this.k.der, this.k.kind === "private", encodings[type] ?? (this.k.kind === "private" ? "pkcs8" : "spki"), format === kKeyFormatPEM ? "pem" : "der", cipher === undefined || cipher === null ? undefined : String(cipher), passphrase === undefined || passphrase === null ? undefined : bytes(passphrase), seed());
    if (!ok(r)) { throw new Error("Failed to encode key"); }
    return typeof r === "string" ? r : own(r);
  }
  exportJwk(out, handleRsaPss) {
    if (this.k.kind === "secret") { out.kty = "oct"; out.k = Buffer.from(this.k.bytes).toString("base64url"); return out; }
    const r = __crypto("key_jwk", this.k.der, this.k.kind === "private");
    if (!ok(r)) { throw new (__codes.ERR_CRYPTO_JWK_UNSUPPORTED_KEY_TYPE)(); }
    return Object.assign(out, JSON.parse(r));
  }
}
let nativeKeyObject;
function createNativeKeyObjectClass(callback) {
  // (0034) node's: of no name, no parameters.
  const NativeKeyObject = [class {
    constructor() { nativeHandles.set(this, arguments[0]); }
  }][0];
  // (0035) node's C++ function (its own `arguments` and `caller`).
  __native(NativeKeyObject, "function");
  __sloppy(NativeKeyObject);
  nativeKeyObject = NativeKeyObject;
  const classes = callback(NativeKeyObject);
  return classes;
}
function keyOf(handle, kind) {
  if (!(handle instanceof KeyObjectHandle)) { return undefined; }
  if (kind === "public" && handle.k.kind === "private") { return { kind: "public", asym: handle.k.asym, curve: handle.k.curve, der: __crypto("key_public", handle.k.der) }; }
  return handle.k;
}
function handleOf(k) { const h = new KeyObjectHandle(); h.k = k; return h; }

// ── Ciphers ──
const ciphers = {
  "aes-128-cbc": ["cbc", 16, 16], "aes-192-cbc": ["cbc", 24, 16], "aes-256-cbc": ["cbc", 32, 16],
  aes128: ["cbc", 16, 16], aes192: ["cbc", 24, 16], aes256: ["cbc", 32, 16],
  "aes-128-ecb": ["ecb", 16, 0], "aes-192-ecb": ["ecb", 24, 0], "aes-256-ecb": ["ecb", 32, 0],
  "aes-128-ctr": ["ctr", 16, 16], "aes-192-ctr": ["ctr", 24, 16], "aes-256-ctr": ["ctr", 32, 16],
  "aes-128-gcm": ["gcm", 16, 12], "aes-192-gcm": ["gcm", 24, 12], "aes-256-gcm": ["gcm", 32, 12],
  "id-aes128-gcm": ["gcm", 16, 12], "id-aes192-gcm": ["gcm", 24, 12], "id-aes256-gcm": ["gcm", 32, 12],
  "chacha20-poly1305": ["chacha", 32, 12],
  // (0034) AES key wrap (RFC 3394, and RFC 5649's with padding).
  "id-aes128-wrap": ["wrap", 16, 8], "id-aes192-wrap": ["wrap", 24, 8], "id-aes256-wrap": ["wrap", 32, 8],
  "aes128-wrap": ["wrap", 16, 8], "aes192-wrap": ["wrap", 24, 8], "aes256-wrap": ["wrap", 32, 8],
  "id-aes128-wrap-pad": ["wrappad", 16, 4], "id-aes192-wrap-pad": ["wrappad", 24, 4], "id-aes256-wrap-pad": ["wrappad", 32, 4],
  "aes128-wrap-pad": ["wrappad", 16, 4], "aes192-wrap-pad": ["wrappad", 24, 4], "aes256-wrap-pad": ["wrappad", 32, 4],
};
class CipherBase {
  constructor(encrypt) { this.enc = Boolean(encrypt); }
  init(cipher, credential, authTagLength) { throw new (__codes.ERR_FEATURE_UNAVAILABLE_ON_PLATFORM)("crypto.createCipher is not available in scripts (it was removed from node: use createCipheriv)"); }
  initiv(cipher, credential, iv, authTagLength) {
    const info = ciphers[String(cipher).toLowerCase()];
    if (info === undefined) { throw ERR_CRYPTO_UNKNOWN_CIPHER(); }
    const [mode, keyLen, ivLen] = info;
    const key = secretBytes(credential);
    if (key.length !== keyLen) { throw ERR_CRYPTO_INVALID_KEYLEN(); }
    const ivb = iv === null || iv === undefined ? new Uint8Array(0) : bytes(iv);
    if ((mode === "cbc" || mode === "ctr") && ivb.length !== 16) { throw ERR_CRYPTO_INVALID_IV(); }
    if (mode === "ecb" && ivb.length !== 0 && iv !== null) { throw ERR_CRYPTO_INVALID_IV(); }
    if (mode === "gcm" && ivb.length === 0) { throw ERR_CRYPTO_INVALID_IV(); }
    if (mode === "chacha" && (ivb.length < 1 || ivb.length > 12)) { throw ERR_CRYPTO_INVALID_IV(); }
    if ((mode === "wrap" || mode === "wrappad") && (iv === null || ivb.length !== ivLen)) { throw ERR_CRYPTO_INVALID_IV(); }
    if (mode === "chacha" && authTagLength !== -1 && authTagLength !== 16) { throw new Error(`Invalid authentication tag length: ${authTagLength}`); }
    if (mode === "gcm" && authTagLength !== -1 && ![4, 8, 12, 13, 14, 15, 16].includes(authTagLength)) { throw new Error(`Invalid authentication tag length: ${authTagLength}`); }
    let nonce = Uint8Array.from(ivb);
    if (mode === "chacha" && nonce.length < 12) { const n = new Uint8Array(12); n.set(nonce, 12 - nonce.length); nonce = n; }
    this.s = { mode, key: Uint8Array.from(key), iv: Uint8Array.from(nonce), chain: Uint8Array.from(nonce), pending: new Uint8Array(0), offset: 0, padding: true, aad: new Uint8Array(0), all: [], tag: undefined, tagLen: authTagLength === -1 ? 16 : authTagLength, finished: false, updated: false };
  }
  update(data, enc) {
    const s = this.s;
    if (s.finished) { throw new Error("Trying to add data in unsupported state"); }
    s.updated = true;
    const input = Uint8Array.from(bytes(data, enc));
    let out;
    switch (s.mode) {
      // (0034) Each update wraps (or unwraps) what it is given, as OpenSSL's.
      case "wrap": case "wrappad": {
        out = __crypto("aes_kw", s.key, s.iv, input, this.enc, s.mode === "wrappad");
        if (!ok(out)) { throw new Error("Trying to add data in unsupported state"); }
        break;
      }
      case "ctr": out = __crypto("aes_ctr", s.key, s.iv, s.offset, input); s.offset += input.length; break;
      case "gcm": out = __crypto("gcm_ctr", s.key, s.iv, s.offset, input); s.offset += input.length; s.all.push(this.enc ? out : input); break;
      case "chacha": out = __crypto("chacha_xor", s.key, s.iv, s.offset, input); s.offset += input.length; s.all.push(this.enc ? input : input); s.plain = s.plain ?? []; s.plain.push(this.enc ? input : out); break;
      default: {
        // Whole blocks (a decipher keeps the last back, for its padding).
        const buf = Buffer.concat([s.pending, input]);
        let n = buf.length - (buf.length % 16);
        if (!this.enc && s.padding && n === buf.length && n > 0) { n -= 16; }
        const blocks = buf.subarray(0, n);
        s.pending = Uint8Array.from(buf.subarray(n));
        out = n === 0 ? new Uint8Array(0) : (s.mode === "cbc" ? __crypto("aes_cbc", s.key, s.chain, blocks, this.enc) : __crypto("aes_ecb", s.key, blocks, this.enc));
        if (n > 0 && s.mode === "cbc") { s.chain = Uint8Array.from((this.enc ? out : blocks).subarray(n - 16)); }
      }
    }
    return own(out);
  }
  final() {
    const s = this.s;
    if (s.finished) { throw ERR_CRYPTO_INVALID_STATE(); }
    s.finished = true;
    switch (s.mode) {
      case "ctr": case "wrap": case "wrappad": return Buffer.alloc(0);
      case "gcm": {
        const ct = Buffer.concat(s.all);
        if (this.enc) { s.tag = Buffer.from(__crypto("gcm_tag", s.key, s.iv, s.aad, ct, s.tagLen)); return Buffer.alloc(0); }
        const want = s.tag === undefined ? undefined : Buffer.from(__crypto("gcm_tag", s.key, s.iv, s.aad, ct, s.tag.length));
        if (want === undefined || !want.equals(s.tag)) { throw new Error("Unsupported state or unable to authenticate data"); }
        return Buffer.alloc(0);
      }
      case "chacha": {
        const plain = Buffer.concat(s.plain ?? []);
        if (this.enc) { s.tag = Buffer.from(__crypto("chacha_seal", s.key, s.iv, s.aad, plain)); return Buffer.alloc(0); }
        const ct = Buffer.concat(s.all);
        if (s.tag === undefined || !__crypto("chacha_open", s.key, s.iv, s.aad, ct, s.tag)) { throw new Error("Unsupported state or unable to authenticate data"); }
        return Buffer.alloc(0);
      }
      default: {
        if (this.enc) {
          let last = s.pending;
          if (s.padding) { const p = 16 - (last.length % 16); last = Buffer.concat([last, Buffer.alloc(p, p)]); }
          else if (last.length % 16 !== 0) { throw osslErrors["wrong final block length"](); }
          if (last.length === 0) { return Buffer.alloc(0); }
          return Buffer.from(s.mode === "cbc" ? __crypto("aes_cbc", s.key, s.chain, last, true) : __crypto("aes_ecb", s.key, last, true));
        }
        const last = s.pending;
        if (last.length % 16 !== 0 || (s.padding && last.length === 0)) { throw osslErrors["wrong final block length"](); }
        if (last.length === 0) { return Buffer.alloc(0); }
        const plain = Buffer.from(s.mode === "cbc" ? __crypto("aes_cbc", s.key, s.chain, last, false) : __crypto("aes_ecb", s.key, last, false));
        if (!s.padding) { return plain; }
        const p = plain[plain.length - 1];
        if (p < 1 || p > 16 || !plain.subarray(16 - p).every((x) => x === p)) { throw osslErrors["bad decrypt"](); }
        return plain.subarray(0, 16 - p);
      }
    }
  }
  setAutoPadding(on) { if (this.s.finished) { return false; } this.s.padding = on; return true; }
  getAuthTag() {
    const s = this.s;
    if (!this.enc || s.tag === undefined || (s.mode !== "gcm" && s.mode !== "chacha")) { return undefined; }
    return s.tag;
  }
  setAuthTag(tag) {
    const s = this.s;
    if (this.enc || (s.mode !== "gcm" && s.mode !== "chacha") || s.tag !== undefined || s.finished) { return false; }
    if (s.mode === "gcm" && ![4, 8, 12, 13, 14, 15, 16].includes(tag.length)) { throw new TypeError(`Invalid authentication tag length: ${tag.length}`); }
    s.tag = Buffer.from(tag);
    return true;
  }
  setAAD(aad, plaintextLength) {
    const s = this.s;
    if ((s.mode !== "gcm" && s.mode !== "chacha") || s.updated || s.finished) { return false; }
    s.aad = Uint8Array.from(bytes(aad));
    return true;
  }
}
// OpenSSL's facts of the ciphers there are (name, mode, key, iv, block, nid).
const cipherInfo = { "aes-128-cbc": ["cbc", 16, 16, 16, 419], "aes-192-cbc": ["cbc", 24, 16, 16, 423], "aes-256-cbc": ["cbc", 32, 16, 16, 427], "aes-128-ecb": ["ecb", 16, 0, 16, 418], "aes-192-ecb": ["ecb", 24, 0, 16, 422], "aes-256-ecb": ["ecb", 32, 0, 16, 426], "aes-128-ctr": ["ctr", 16, 16, 1, 904], "aes-192-ctr": ["ctr", 24, 16, 1, 905], "aes-256-ctr": ["ctr", 32, 16, 1, 906], "id-aes128-gcm": ["gcm", 16, 12, 1, 895], "id-aes192-gcm": ["gcm", 24, 12, 1, 898], "id-aes256-gcm": ["gcm", 32, 12, 1, 901], "chacha20-poly1305": ["stream", 32, 12, 0, 1018], "id-aes128-wrap": ["wrap", 16, 8, 8, 788], "id-aes192-wrap": ["wrap", 24, 8, 8, 789], "id-aes256-wrap": ["wrap", 32, 8, 8, 790], "id-aes128-wrap-pad": ["wrap", 16, 4, 8, 897], "id-aes192-wrap-pad": ["wrap", 24, 4, 8, 900], "id-aes256-wrap-pad": ["wrap", 32, 4, 8, 903] };
const cipherAlias = { aes128: "aes-128-cbc", aes192: "aes-192-cbc", aes256: "aes-256-cbc", "aes-128-gcm": "id-aes128-gcm", "aes-192-gcm": "id-aes192-gcm", "aes-256-gcm": "id-aes256-gcm", "aes128-wrap": "id-aes128-wrap", "aes192-wrap": "id-aes192-wrap", "aes256-wrap": "id-aes256-wrap", "aes128-wrap-pad": "id-aes128-wrap-pad", "aes192-wrap-pad": "id-aes192-wrap-pad", "aes256-wrap-pad": "id-aes256-wrap-pad" };
function getCipherInfo(out, nameOrNid, keyLength, ivLength) {
  const name = typeof nameOrNid === "number" ? Object.keys(cipherInfo).find((n) => cipherInfo[n][4] === nameOrNid) : cipherAlias[String(nameOrNid).toLowerCase()] ?? String(nameOrNid).toLowerCase();
  const row = cipherInfo[name];
  if (row === undefined) { return undefined; }
  const [mode, key, iv, block, nid] = row;
  if (keyLength !== undefined && keyLength !== key) { return undefined; }
  if (ivLength !== undefined && ivLength !== iv && !(mode === "gcm" && ivLength > 0) && !(mode === "stream" && ivLength >= 1 && ivLength <= 12)) { return undefined; }
  out.mode = mode;
  out.name = name;
  out.nid = nid;
  if (block !== 0) { out.blockSize = block; }
  if (iv !== 0) { out.ivLength = ivLength ?? iv; }
  out.keyLength = key;
  return out;
}

// ── RSA's encryption ──
function rsaCrypt(encrypt, privateOp) {
  return function (data, format, type, passphrase, buffer, padding, oaepHash, oaepLabel) {
    const k = parse(privateOp ? "private" : "public", data, format, type, passphrase);
    const alg = oaepHash === undefined ? "sha1" : digestName(oaepHash);
    if (alg === undefined) { throw ERR_CRYPTO_INVALID_DIGEST(oaepHash); }
    const r = __crypto("rsa", k.kind === "private" ? k.der : k.der, k.kind === "private", encrypt, bytes(buffer), padding, alg, oaepLabel === undefined ? undefined : bytes(oaepLabel), seed());
    if (!ok(r)) { throw failed(r); }
    return own(r);
  };
}

// ── Signatures ──
function signWith(k, alg, data, padding, saltLength, dsaSigEnc) {
  if (k.kind !== "private") { throw new ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE(k.kind, "private"); }
  const salt = saltLength === undefined || saltLength === null ? undefined : saltLength;
  const r = __crypto("sign", k.der, alg === undefined || alg === null ? "" : alg, bytes(data), padding ?? -1, salt, dsaSigEnc === kSigEncP1363, seed());
  if (!ok(r)) { throw failed(r); }
  return own(r);
}
function verifyWith(k, alg, data, sig, padding, saltLength, dsaSigEnc) {
  const salt = saltLength === undefined || saltLength === null ? undefined : saltLength;
  const r = __crypto("verify", k.der, k.kind === "private", alg === undefined || alg === null ? "" : alg, bytes(data), bytes(sig), padding ?? -1, salt, dsaSigEnc === kSigEncP1363);
  if (!ok(r)) { throw failed(r); }
  return r;
}
class Sign {
  init(algorithm) { this.alg = signDigest(digestName(algorithm)); if (this.alg === undefined) { throw ERR_CRYPTO_INVALID_DIGEST(); } this.chunks = []; }
  update(data, enc) { this.chunks.push(Uint8Array.from(bytes(data, enc))); }
  sign(data, format, type, passphrase, rsaPadding, pssSaltLength, dsaSigEnc) {
    const k = parse("private", data, format, type, passphrase);
    // (0034) node's `Sign` of an Ed25519/Ed448 key (they sign no digest).
    if (k.asym === "ed25519" || k.asym === "ed448") { throw cerr(Error, "ERR_CRYPTO_UNSUPPORTED_OPERATION", "Unsupported crypto operation"); }
    return signWith(k, this.alg, Buffer.concat(this.chunks), rsaPadding, pssSaltLength, dsaSigEnc);
  }
}
class Verify {
  init(algorithm) { this.alg = signDigest(digestName(algorithm)); if (this.alg === undefined) { throw ERR_CRYPTO_INVALID_DIGEST(); } this.chunks = []; }
  update(data, enc) { this.chunks.push(Uint8Array.from(bytes(data, enc))); }
  verify(data, format, type, passphrase, signature, rsaPadding, pssSaltLength, dsaSigEnc) {
    const k = parse("public", data, format, type, passphrase);
    if (k.asym === "ed25519" || k.asym === "ed448") { throw cerr(Error, "ERR_CRYPTO_UNSUPPORTED_OPERATION", "Unsupported crypto operation"); }
    return verifyWith(k, this.alg, Buffer.concat(this.chunks), signature, rsaPadding, pssSaltLength, dsaSigEnc);
  }
}

// ── Jobs: `run()` gives `[error, result]` (sync), or ends with `ondone` ──
function job(name, compute) {
  const C = class {
    constructor(mode, ...args) { this.mode = mode; this.args = args; this.ondone = undefined; this.prepared = compute.prepare ? compute.prepare(...args) : args; }
    run() {
      let out;
      try { out = [undefined, compute.run(this.prepared)]; } catch (e) { out = [e, undefined]; }
      if (this.mode === kCryptoJobSync) { return out; }
      __poll(() => { this.ondone?.(out[0], out[1]); });
    }
  };
  Object.defineProperty(C, "name", { value: name });
  return C;
}
const domFailure = (msg = "The operation failed for an operation-specific reason") => new DOMException(msg, "OperationError");
const PBKDF2Job = job("PBKDF2Job", {
  prepare(password, salt, iterations, keylen, digest) {
    const alg = digestName(digest);
    if (alg === undefined || alg.startsWith("sha512_")) { throw ERR_CRYPTO_INVALID_DIGEST(digest); }
    return [alg, password, salt, iterations, keylen];
  },
  run([alg, password, salt, iterations, keylen]) { return toAB(__crypto("pbkdf2", alg, bytes(password), bytes(salt), iterations, keylen)); },
});
const HKDFJob = job("HKDFJob", {
  prepare(hash, key, salt, info, length) {
    const alg = digestName(hash);
    if (alg === undefined) { throw ERR_CRYPTO_INVALID_DIGEST(hash); }
    const n = { sha1: 20, sha224: 28, sha256: 32, sha384: 48, sha512: 64 }[alg] ?? 32;
    if (length > 255 * n) { throw ERR_CRYPTO_INVALID_KEYLEN(); }
    return [alg, key, salt, info, length];
  },
  run([alg, key, salt, info, length]) {
    const ikm = secretBytes(key);
    const r = __crypto("hkdf", alg, ikm, bytes(salt), bytes(info), length);
    if (!ok(r)) { throw domFailure(); }
    return toAB(r);
  },
});
const ScryptJob = job("ScryptJob", {
  prepare(password, salt, N, r, p, maxmem, keylen) {
    if (N < 2 || (N & (N - 1)) !== 0 || 128 * N * r > maxmem) { throw ERR_CRYPTO_INVALID_SCRYPT_PARAMS(); }
    return [password, salt, N, r, p, keylen];
  },
  run([password, salt, N, r, p, keylen]) { const out = __crypto("scrypt", bytes(password), bytes(salt), N, r, p, keylen); if (!ok(out)) { throw ERR_CRYPTO_INVALID_SCRYPT_PARAMS(); } return toAB(out); },
});
const RandomBytesJob = job("RandomBytesJob", {
  run([buf, offset, size]) { const b = bytes(buf); for (let i = offset; i < offset + size; i += 65536) { __cryptoRandom(b.subarray(i, Math.min(offset + size, i + 65536))); } return undefined; },
});
const HashJob = job("HashJob", {
  prepare(alg, data, length) { const a = digestName(alg); if (a === undefined) { throw new Error("Digest method not supported"); } return [a, data]; },
  run([alg, data]) { return toAB(__digest(alg, bytes(data))); },
});
const HmacJob = job("HmacJob", {
  run([mode, hash, key, data, signature]) {
    const mac = hmacBytes(digestName(hash), secretBytes(key), bytes(data));
    if (mode === kSignJobModeSign) { return toAB(mac); }
    const s = bytes(signature);
    return s.length === mac.length && s.every((x, i) => x === mac[i]);
  },
});
const SignJob = job("SignJob", {
  run([mode, keyData, format, type, passphrase, data, algorithm, saltLength, padding, dsaSigEnc, signature]) {
    const k = keyData instanceof KeyObjectHandle ? keyData.k : parse(mode === kSignJobModeSign ? "private" : "public", keyData, format, type, passphrase);
    const alg = algorithm === undefined || algorithm === null ? undefined : signDigest(digestName(algorithm));
    if (algorithm !== undefined && algorithm !== null && alg === undefined) { throw ERR_CRYPTO_INVALID_DIGEST(algorithm); }
    if (mode === kSignJobModeSign) { return toAB(signWith(k, alg, data, padding, saltLength, dsaSigEnc)); }
    return verifyWith(k, alg, data, signature, padding, saltLength, dsaSigEnc);
  },
});
const AESCipherJob = job("AESCipherJob", {
  run([mode, key, data, variant, ivOrCounter, lengthOrTagLength, aad]) {
    const k = key.k.bytes, input = Uint8Array.from(bytes(data));
    switch (variantMode(variant)) {
      case "CTR": return toAB(__crypto("aes_ctr", k, bytes(ivOrCounter), 0, input));
      case "CBC": {
        const c = new CipherBase(mode === kWebCryptoCipherEncrypt);
        c.initiv(`aes-${k.length * 8}-cbc`, k, bytes(ivOrCounter), -1);
        try { return toAB(Buffer.concat([c.update(input), c.final()])); } catch { throw domFailure(); }
      }
      case "GCM": {
        // Encrypting: the tag's length (bytes); decrypting: the tag.
        const iv = bytes(ivOrCounter), a = bytes(aad);
        if (mode === kWebCryptoCipherEncrypt) {
          const ct = __crypto("gcm_ctr", k, iv, 0, input);
          return toAB(Buffer.concat([ct, __crypto("gcm_tag", k, iv, a, ct, lengthOrTagLength)]));
        }
        const tag = Buffer.from(bytes(lengthOrTagLength));
        if (!Buffer.from(__crypto("gcm_tag", k, iv, a, input, tag.length)).equals(tag)) { throw domFailure(); }
        return toAB(__crypto("gcm_ctr", k, iv, 0, input));
      }
      // (0034) AES-KW: RFC 3394's wrap with its default value.
      default: {
        const r = __crypto("aes_kw", k, new Uint8Array([0xa6, 0xa6, 0xa6, 0xa6, 0xa6, 0xa6, 0xa6, 0xa6]), input, mode === kWebCryptoCipherEncrypt, false);
        if (!ok(r)) { throw domFailure(); }
        return toAB(r);
      }
    }
  },
});
const RSACipherJob = job("RSACipherJob", {
  run([mode, key, data, variant, hash, label]) {
    const k = key.k, enc = mode === kWebCryptoCipherEncrypt;
    const r = __crypto("rsa", k.der, k.kind === "private", enc, bytes(data), 4, digestName(hash), label === undefined ? undefined : bytes(label), seed());
    if (!ok(r)) { throw domFailure(); }
    return toAB(r);
  },
});
const ECKeyExportJob = job("ECKeyExportJob", {
  run([format, key]) {
    const k = key.k;
    if (format === kWebCryptoKeyFormatRaw) { return toAB(__crypto("key_raw", k.der, k.kind === "private", false)); }
    return toAB(__crypto("key_export", k.der, k.kind === "private", format === kWebCryptoKeyFormatPKCS8 ? "pkcs8" : "spki", "der", undefined, undefined, seed()));
  },
});
const RSAKeyExportJob = job("RSAKeyExportJob", {
  run([format, key, variant]) { const k = key.k; return toAB(__crypto("key_export", k.der, k.kind === "private", format === kWebCryptoKeyFormatPKCS8 ? "pkcs8" : "spki", "der", undefined, undefined, seed())); },
});
const ECDHBitsJob = job("ECDHBitsJob", {
  run([pub, priv]) { const r = __crypto("dh", priv.k.der, pub.k.der); if (!ok(r)) { throw domFailure(); } return toAB(r); },
});
// Key pairs: `[publicKey, privateKey]`, each a handle or encoded as asked
// (format, type, cipher, passphrase).
function pairOf(der, spki, asym, curve, enc) {
  const [pubFormat, pubType, privFormat, privType, cipher, passphrase] = enc;
  const pub = handleOf({ kind: "public", asym, curve, der: spki }), priv = handleOf({ kind: "private", asym, curve, der });
  return [pubFormat === undefined ? pub : pub.export(pubFormat, pubType), privFormat === undefined ? priv : priv.export(privFormat, privType, cipher, passphrase)];
}
function keypair(asym, opts, curve, enc) {
  const r = __crypto("keygen", asym, opts, seed());
  if (!ok(r)) { throw new Error(keygenErrors[r.err] ?? "Key generation failed"); }
  return pairOf(r[0], r[1], asym, curve, enc);
}
const RsaKeyPairGenJob = job("RsaKeyPairGenJob", {
  // (0034) rsa-pss keys too (their restrictions, if any asked for).
  prepare(variant, modulusLength, publicExponent, ...rest) {
    if (variant === kKeyVariantRSA_PSS) {
      const [hashAlgorithm, mgf1HashAlgorithm, saltLength, ...enc] = rest;
      return ["rsa-pss", { modulusLength, publicExponent, hashAlgorithm, mgf1HashAlgorithm, saltLength }, enc];
    }
    return ["rsa", { modulusLength, publicExponent }, rest];
  },
  run([asym, opts, enc]) { return keypair(asym, opts, undefined, enc); },
});
const EcKeyPairGenJob = job("EcKeyPairGenJob", {
  prepare(namedCurve, paramEncoding, ...enc) {
    const c = { "P-256": "prime256v1", prime256v1: "prime256v1", "P-384": "secp384r1", secp384r1: "secp384r1" }[namedCurve];
    if (c === undefined) { throw ERR_CRYPTO_INVALID_CURVE(); }
    return [c, enc];
  },
  run([c, enc]) { return keypair("ec", { namedCurve: c }, c, enc); },
});
const EVP_PKEY_ED25519 = 1087, EVP_PKEY_ED448 = 1088, EVP_PKEY_X25519 = 1034, EVP_PKEY_X448 = 1035;
const NidKeyPairGenJob = job("NidKeyPairGenJob", {
  prepare(id, ...enc) { return [{ [EVP_PKEY_ED25519]: "ed25519", [EVP_PKEY_X25519]: "x25519", [EVP_PKEY_ED448]: "ed448", [EVP_PKEY_X448]: "x448" }[id], enc]; },
  run([asym, enc]) { return keypair(asym, {}, undefined, enc); },
});
// (0034) Finite-field Diffie-Hellman's (of a group, a prime and generator,
// or a prime's length) and DSA's key pairs.
const DhKeyPairGenJob = job("DhKeyPairGenJob", {
  prepare(groupOrPrime, ...rest) {
    if (typeof groupOrPrime === "string") {
      if (!ok(__crypto("dh_group", groupOrPrime))) { throw cerr(Error, "ERR_CRYPTO_UNKNOWN_DH_GROUP", "Unknown DH group"); }
      return [{ group: groupOrPrime }, rest];
    }
    const [generator, ...enc] = rest;
    return [typeof groupOrPrime === "number" ? { primeLength: groupOrPrime, generator } : { prime: Uint8Array.from(bytes(groupOrPrime)), generator }, enc];
  },
  run([opts, enc]) { return keypair("dh", opts, undefined, enc); },
});
const DsaKeyPairGenJob = job("DsaKeyPairGenJob", {
  prepare(modulusLength, divisorLength, ...enc) { return [{ modulusLength, divisorLength: divisorLength < 0 ? undefined : divisorLength }, enc]; },
  run([opts, enc]) { return keypair("dsa", opts, undefined, enc); },
});
const SecretKeyGenJob = job("SecretKeyGenJob", {
  run([length]) { const h = new KeyObjectHandle(); h.init(kKeyTypeSecret, __cryptoRandom(new Uint8Array(length / 8))); return h; },
});
// Primes: on the logged randomness (Miller-Rabin of BigInts).
function bigOf(b) { let x = 0n; for (const v of b) { x = (x << 8n) | BigInt(v); } return x; }
function modpow(b, e, m) { let r = 1n; b %= m; while (e > 0n) { if (e & 1n) { r = (r * b) % m; } e >>= 1n; b = (b * b) % m; } return r; }
function isPrime(n, rounds) {
  if (n < 2n) { return false; }
  for (const p of [2n, 3n, 5n, 7n, 11n, 13n, 17n, 19n, 23n, 29n, 31n, 37n]) { if (n === p) { return true; } if (n % p === 0n) { return false; } }
  let d = n - 1n, s = 0n;
  while ((d & 1n) === 0n) { d >>= 1n; s++; }
  const bits = n.toString(2).length;
  for (let i = 0; i < Math.max(rounds, 20); i++) {
    const a = 2n + (bigOf(__cryptoRandom(new Uint8Array(Math.ceil(bits / 8) + 1))) % (n - 3n));
    let x = modpow(a, d, n);
    if (x === 1n || x === n - 1n) { continue; }
    let comp = true;
    for (let r = 1n; r < s; r++) { x = (x * x) % n; if (x === n - 1n) { comp = false; break; } }
    if (comp) { return false; }
  }
  return true;
}
function toBytes(x) { let h = x.toString(16); if (h.length % 2) { h = "0" + h; } return Buffer.from(h, "hex"); }
const RandomPrimeJob = job("RandomPrimeJob", {
  run([size, safe, add, rem]) {
    const A = add === undefined ? undefined : bigOf(bytes(add)), R = rem === undefined ? undefined : bigOf(bytes(rem));
    for (;;) {
      const b = __cryptoRandom(new Uint8Array(Math.ceil(size / 8)));
      let x = bigOf(b) & ((1n << BigInt(size)) - 1n);
      x |= (1n << BigInt(size - 1)) | 1n;
      if (size > 1) { x |= 1n << BigInt(size - 2); }
      if (A !== undefined) { x = x - (x % A) + (R ?? (safe ? 3n : 1n)); if (x.toString(2).length !== size) { continue; } }
      if (isPrime(x, 0) && (!safe || isPrime((x - 1n) / 2n, 0))) { return toAB(toBytes(x)); }
    }
  },
});
const CheckPrimeJob = job("CheckPrimeJob", { run([candidate, checks]) { return isPrime(bigOf(bytes(candidate)), checks); } });

// ── Key agreement ──
const curves = ["prime256v1", "secp384r1"];
class ECDH {
  constructor(curve) {
    if (!curves.includes(curve)) { throw ERR_CRYPTO_INVALID_CURVE(); }
    this.curve = curve;
  }
  generateKeys() { const [d, p] = __crypto("ecdh_gen", this.curve, seed()); this.priv = d; this.pub = p; }
  computeSecret(key) {
    const r = __crypto("ecdh_secret", this.curve, this.priv ?? new Uint8Array(0), bytes(key));
    if (!ok(r)) { throw new ERR_CRYPTO_ECDH_INVALID_PUBLIC_KEY(); }
    return own(r);
  }
  getPublicKey(form) {
    if (this.pub === undefined) { throw new Error("Failed to get ECDH public key"); }
    return own(form === 2 ? __crypto("ecdh_convert", this.curve, this.pub, true) : this.pub);
  }
  getPrivateKey() { if (this.priv === undefined) { throw new Error("Failed to get ECDH private key"); } return own(this.priv); }
  setPrivateKey(key) {
    const p = __crypto("ecdh_public", this.curve, bytes(key), false);
    if (!ok(p)) { throw new Error("Private key is not valid for specified curve."); }
    this.priv = Uint8Array.from(bytes(key)); this.pub = p;
  }
  setPublicKey(key) {
    const p = __crypto("ecdh_convert", this.curve, bytes(key), false);
    if (!ok(p)) { throw new ERR_CRYPTO_ECDH_INVALID_PUBLIC_KEY(); }
    this.pub = p;
  }
}
function ECDHConvertKey(key, curve, format) {
  if (!curves.includes(curve)) { throw new TypeError("Invalid EC curve name"); }
  const r = __crypto("ecdh_convert", curve, bytes(key), format === 2);
  if (!ok(r)) { throw new Error("Failed to convert Buffer to EC_POINT"); }
  return own(r);
}
function statelessDH(priv, pub) {
  const r = __crypto("dh", priv.k.der, pub.k.der);
  if (!ok(r)) { throw failed(r, () => new Error("Failed to derive shared secret")); }
  return own(r);
}
// (0034) Finite-field Diffie-Hellman (`createDiffieHellman`, `getDiffieHellman`):
// its prime and generator, its values once made or set; `verifyError`
// OpenSSL's `DH_check`'s.
const dhInvalid = () => cerr(TypeError, "ERR_INVALID_ARG_VALUE", "Invalid DH parameters");
class DiffieHellman {
  constructor(sizeOrKey, generator, named) {
    const g = typeof generator === "number" ? generator : bigOf(bytes(generator));
    if (g < 2) { throw osslErrors["bad generator"](); }
    this.g = typeof generator === "number" ? toBytes(BigInt(generator)) : Uint8Array.from(bytes(generator));
    if (typeof sizeOrKey === "number") {
      if (sizeOrKey < 2) { throw osslErrors["modulus too small"](); }
      if (sizeOrKey < 512) { throw dhInvalid(); }
      this.p = __crypto("dh_prime", sizeOrKey, Number(g), seed());
      this.made = true;
    } else {
      this.p = Uint8Array.from(bytes(sizeOrKey));
      if (this.p.length === 0) { throw dhInvalid(); }
    }
    this.verifyError = named ? 0 : __crypto("dh_check", this.p, this.g, seed());
  }
  generateKeys() {
    const r = __crypto("dh_keys", this.p, this.g, this.priv, this.made ? "made" : "", seed());
    if (!ok(r)) { throw cerr(Error, "ERR_CRYPTO_OPERATION_FAILED", "Key generation failed"); }
    [this.priv, this.pub] = r;
    return own(this.pub);
  }
  computeSecret(key) {
    const r = __crypto("dh_compute", this.p, this.priv ?? new Uint8Array(0), bytes(key));
    if (!ok(r)) { throw r.err === "too small" ? cerr(RangeError, "ERR_CRYPTO_INVALID_KEYLEN", "Supplied key is too small") : cerr(RangeError, "ERR_CRYPTO_INVALID_KEYTYPE", "Unspecified validation error"); }
    return own(r);
  }
  getPrime() { return own(this.p); }
  getGenerator() { return own(this.g); }
  getPublicKey() { if (this.pub === undefined) { throw cerr(Error, "ERR_CRYPTO_INVALID_STATE", "No public key - did you forget to generate one?"); } return own(this.pub); }
  getPrivateKey() { if (this.priv === undefined) { throw cerr(Error, "ERR_CRYPTO_INVALID_STATE", "No private key - did you forget to generate one?"); } return own(this.priv); }
  setPublicKey(key) { this.pub = Uint8Array.from(bytes(key)); }
  setPrivateKey(key) { this.priv = Uint8Array.from(bytes(key)); }
}
class DiffieHellmanGroup extends DiffieHellman {
  constructor(name) {
    const p = __crypto("dh_group", String(name));
    if (!ok(p)) { throw cerr(Error, "ERR_CRYPTO_UNKNOWN_DH_GROUP", "Unknown DH group"); }
    super(p, 2, true);
  }
}

// ── Certificates ──
class X509Handle {
  constructor(info) { this.i = info; }
  subject() { return this.i.subject; }
  issuer() { return this.i.issuer; }
  subjectAltName() { return this.i.subjectAltName; }
  infoAccess() { return this.i.infoAccess; }
  validFrom() { return this.i.validFrom; }
  validTo() { return this.i.validTo; }
  validFromDate() { return new Date(this.i.validFromMs); }
  validToDate() { return new Date(this.i.validToMs); }
  serialNumber() { return this.i.serialNumber; }
  fingerprint() { return this.i.fingerprint; }
  fingerprint256() { return this.i.fingerprint256; }
  fingerprint512() { return this.i.fingerprint512; }
  keyUsage() { return this.i.keyUsage; }
  raw() { return Buffer.from(this.i.raw); }
  pem() { return __crypto("pem", "CERTIFICATE", this.i.raw); }
  publicKey() { return handleOf(parse("public", this.i.spki, kKeyFormatDER, kKeyEncodingSPKI)); }
  checkCA() { return this.i.ca; }
  checkIssued(other) { return this.i.issuer === other.i.subject && __crypto("x509_verify", this.i.raw, other.i.spki); }
  checkPrivateKey(key) { const spki = __crypto("key_public", key.k.der); return Buffer.from(spki).equals(Buffer.from(this.i.spki)); }
  verify(key) { return __crypto("x509_verify", this.i.raw, key.k.der); }
  checkHost(name, flags) {
    const dns = (this.i.subjectAltName ?? "").split(", ").filter((x) => x.startsWith("DNS:")).map((x) => x.slice(4).toLowerCase());
    const cands = dns.length > 0 ? dns : (/(?:^|\n)CN=([^\n]*)/.exec(this.i.subject)?.slice(1) ?? []).map((x) => x.toLowerCase());
    const n = name.toLowerCase();
    for (const c of cands) { if (c === n || (c.startsWith("*.") && n.endsWith(c.slice(1)) && n.slice(0, n.length - c.length + 1).indexOf(".") === -1 && n.length > c.length - 1)) { return c; } }
    return undefined;
  }
  checkEmail(email) { return (this.i.subjectAltName ?? "").split(", ").includes(`email:${email}`) || new RegExp(`(?:^|\\n)emailAddress=${email.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?:\\n|$)`).test(this.i.subject) ? email : undefined; }
  checkIP(ip) { return (this.i.subjectAltName ?? "").split(", ").includes(`IP Address:${ip.toUpperCase()}`) ? ip : undefined; }
  getIssuerCert() { return undefined; }
  toLegacy() {
    const name = (t) => { const o = { __proto__: null }; for (const line of t.split("\n")) { const i = line.indexOf("="); if (i > 0) { const k = line.slice(0, i), v = line.slice(i + 1); o[k] = o[k] === undefined ? v : [].concat(o[k], v); } } return o; };
    const i = this.i, o = { subject: name(i.subject), issuer: name(i.issuer) };
    if (i.subjectAltName !== undefined) { o.subjectaltname = i.subjectAltName; }
    if (i.infoAccess !== undefined) { o.infoAccess = i.infoAccess; }
    o.ca = i.ca;
    const k = parse("public", i.spki, kKeyFormatDER, kKeyEncodingSPKI);
    if (k.asym === "rsa") {
      const jwk = JSON.parse(__crypto("key_jwk", k.der, false));
      const n = Buffer.from(jwk.n, "base64url");
      o.modulus = n.toString("hex").toUpperCase();
      o.bits = n.length * 8;
      o.exponent = "0x" + BigInt("0x" + Buffer.from(jwk.e, "base64url").toString("hex")).toString(16);
      o.pubkey = own(k.der);
    } else if (k.asym === "ec") {
      o.bits = k.curve === "prime256v1" ? 256 : 384;
      o.pubkey = own(__crypto("key_raw", k.der, false, false));
      o.asn1Curve = k.curve;
      o.nistCurve = k.curve === "prime256v1" ? "P-256" : "P-384";
    }
    Object.assign(o, { valid_from: i.validFrom, valid_to: i.validTo, fingerprint: i.fingerprint, fingerprint256: i.fingerprint256, fingerprint512: i.fingerprint512 });
    if (i.keyUsage !== undefined) { o.ext_key_usage = i.keyUsage; }
    o.serialNumber = i.serialNumber;
    o.raw = this.raw();
    return o;
  }
}
function parseX509(buffer) {
  const r = __crypto("x509", bytes(buffer));
  if (!ok(r)) { const b = bytes(buffer); throw (/-----BEGIN/.test(new TextDecoder().decode(b.subarray(0, 64))) ? ossl("ERR_OSSL_ASN1_WRONG_TAG", "0680008E", "asn1 encoding routines", "wrong tag") : osslErrors["no start line"]()); }
  return new X509Handle(r);
}

// ── What it lists (only what works) ──
const cipherNames = Object.keys(ciphers).sort();
const hashNames = ["RSA-MD5", "RSA-SHA1", "RSA-SHA1-2", "RSA-SHA224", "RSA-SHA256", "RSA-SHA384", "RSA-SHA512", "RSA-SHA512/224", "RSA-SHA512/256", "md5", "md5WithRSAEncryption", "sha1", "sha1WithRSAEncryption", "sha224", "sha224WithRSAEncryption", "sha256", "sha256WithRSAEncryption", "sha384", "sha384WithRSAEncryption", "sha512", "sha512-224", "sha512-224WithRSAEncryption", "sha512-256", "sha512-256WithRSAEncryption", "sha512WithRSAEncryption"];
function getCachedAliases() { const out = { __proto__: null }; hashNames.forEach((n, i) => { out[n] = i; out[n.toLowerCase()] = i; }); return out; }

// (0034) node's binding's: of no name or parameters.
const timingSafeEqual = [(...ab) => {
  const x = bytes(ab[0]), y = bytes(ab[1]);
  let d = 0;
  for (let i = 0; i < x.length; i++) { d |= x[i] ^ y[i]; }
  return d === 0;
}][0];
const unavailable = (name) => function () { throw new (__codes.ERR_FEATURE_UNAVAILABLE_ON_PLATFORM)(`crypto.${name} is not available in scripts`); };

module.exports = {
  kCryptoJobAsync, kCryptoJobSync, kKeyTypeSecret, kKeyTypePublic, kKeyTypePrivate, kKeyFormatDER, kKeyFormatPEM, kKeyFormatJWK,
  kKeyEncodingPKCS1, kKeyEncodingPKCS8, kKeyEncodingSPKI, kKeyEncodingSEC1, kSigEncDER, kSigEncP1363, kSignJobModeSign, kSignJobModeVerify,
  kWebCryptoKeyFormatRaw, kWebCryptoKeyFormatPKCS8, kWebCryptoKeyFormatSPKI, kWebCryptoKeyFormatJWK, kWebCryptoCipherEncrypt, kWebCryptoCipherDecrypt,
  kKeyVariantRSA_SSA_PKCS1_v1_5, kKeyVariantRSA_PSS, kKeyVariantRSA_OAEP, ...variants,
  EVP_PKEY_ED25519, EVP_PKEY_ED448, EVP_PKEY_X25519, EVP_PKEY_X448, OPENSSL_EC_NAMED_CURVE: 1, OPENSSL_EC_EXPLICIT_CURVE: 0, RSA_PKCS1_PSS_PADDING: 6,
  X509_CHECK_FLAG_ALWAYS_CHECK_SUBJECT: 1, X509_CHECK_FLAG_NO_WILDCARDS: 2, X509_CHECK_FLAG_NO_PARTIAL_WILDCARDS: 4, X509_CHECK_FLAG_MULTI_LABEL_WILDCARDS: 8, X509_CHECK_FLAG_SINGLE_LABEL_SUBDOMAINS: 16, X509_CHECK_FLAG_NEVER_CHECK_SUBJECT: 32,
  Hash, Hmac, oneShotDigest, HashJob, HmacJob, KeyObjectHandle, createNativeKeyObjectClass, CipherBase, getCipherInfo,
  publicEncrypt: rsaCrypt(true, false), privateDecrypt: rsaCrypt(false, true), privateEncrypt: rsaCrypt(true, true), publicDecrypt: rsaCrypt(false, false),
  Sign, Verify, SignJob, PBKDF2Job, HKDFJob, ScryptJob, RandomBytesJob, RandomPrimeJob, CheckPrimeJob, AESCipherJob, RSACipherJob, ECKeyExportJob, RSAKeyExportJob, ECDHBitsJob,
  RsaKeyPairGenJob, EcKeyPairGenJob, NidKeyPairGenJob, DhKeyPairGenJob, DsaKeyPairGenJob, SecretKeyGenJob,
  ECDH, ECDHConvertKey, statelessDH, DiffieHellman, DiffieHellmanGroup, parseX509,
  getCiphers: () => cipherNames.slice(), getHashes: () => hashNames.slice(), getCurves: () => curves.slice(), getCachedAliases,
  setEngine: unavailable("setEngine"), secureHeapUsed: () => ({ total: 0, min: 0, used: 0, utilization: 0 }), getOpenSSLSecLevelCrypto: () => 1,
  getFipsCrypto: () => 0, setFipsCrypto: unavailable("setFips"), timingSafeEqual, secureBuffer: (n) => new Uint8Array(n),
  // (0034) SPKAC: what isn't one is `false`, or `""`.
  certVerifySpkac: (b) => __crypto("spkac", "verify", bytes(b)) === true,
  certExportPublicKey: (b) => { const r = __crypto("spkac", "key", bytes(b)); return ok(r) ? Buffer.from(r) : ""; },
  certExportChallenge: (b) => { const r = __crypto("spkac", "challenge", bytes(b)); return ok(r) ? own(r) : ""; },
};
