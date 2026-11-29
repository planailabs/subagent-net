// The scripts' node:crypto (the prelude's own JavaScript, not node's), made when first required.
  // node's crypto: the hashes (`__digest`, the interpreter's md5, sha1 and
  // sha2), HMACs over them, and the logged randomness (`crypto.getRandomValues`).
  const { codes: { ERR_INVALID_ARG_TYPE, ERR_INVALID_ARG_VALUE, ERR_CRYPTO_HASH_FINALIZED, ERR_OUT_OF_RANGE } } = __internalErrors;
  const { validateString, validateFunction, validateNumber, validateInteger } = __nodeRequire("internal/validators");
  const algos = { md5: ["md5", 64], sha1: ["sha1", 64], "sha-1": ["sha1", 64], sha224: ["sha224", 64], "sha-224": ["sha224", 64], sha256: ["sha256", 64], "sha-256": ["sha256", 64], sha384: ["sha384", 128], "sha-384": ["sha384", 128], sha512: ["sha512", 128], "sha-512": ["sha512", 128], rsasha1: ["sha1", 64], "rsa-sha1": ["sha1", 64], "rsa-sha256": ["sha256", 64], "sha512-256": ["sha512_256", 128], "sha512-224": ["sha512_224", 128] };
  const kState = Symbol("kState"), kFinalized = Symbol("kFinalized");
  const toBytes = (data, encoding, name) => {
    if (typeof data === "string") { return Buffer.from(data, encoding || "utf8"); }
    if (ArrayBuffer.isView(data)) { return new Uint8Array(data.buffer, data.byteOffset, data.byteLength); }
    if (data instanceof ArrayBuffer) { return new Uint8Array(data); }
    throw new ERR_INVALID_ARG_TYPE(name, ["string", "Buffer", "TypedArray", "DataView"], data);
  };
  const out = (bytes, encoding) => { const b = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength); return encoding === undefined || encoding === "buffer" ? b : b.toString(encoding); };
  const algorithm = (name) => {
    const a = typeof name === "string" ? algos[name.toLowerCase()] : undefined;
    if (a === undefined) { const e = new Error("Digest method not supported"); e.code = "ERR_OSSL_EVP_UNSUPPORTED"; throw e; }
    return a;
  };
  class Hash {
    constructor(alg, options) { validateString(alg, "algorithm"); this[kState] = { alg: algorithm(alg)[0], chunks: [] }; this[kFinalized] = false; }
    copy() { if (this[kFinalized]) { throw new ERR_CRYPTO_HASH_FINALIZED(); } const h = Object.create(Hash.prototype); h[kState] = { alg: this[kState].alg, chunks: this[kState].chunks.slice() }; h[kFinalized] = false; return h; }
    update(data, encoding) { if (this[kFinalized]) { throw new ERR_CRYPTO_HASH_FINALIZED(); } this[kState].chunks.push(Uint8Array.from(toBytes(data, encoding, "data"))); return this; }
    digest(outputEncoding) {
      if (this[kFinalized]) { throw new ERR_CRYPTO_HASH_FINALIZED(); }
      this[kFinalized] = true;
      return out(__digest(this[kState].alg, Buffer.concat(this[kState].chunks)), outputEncoding);
    }
  }
  class Hmac {
    constructor(alg, key, options) {
      validateString(alg, "hmac");
      const [name, block] = algorithm(alg);
      let k = Uint8Array.from(toBytes(key, undefined, "key"));
      if (k.length > block) { k = __digest(name, k); }
      const pad = (x) => { const p = new Uint8Array(block); for (let i = 0; i < block; i++) { p[i] = (k[i] || 0) ^ x; } return p; };
      this[kState] = { alg: name, inner: pad(0x36), outer: pad(0x5c), chunks: [] };
      this[kFinalized] = false;
    }
    update(data, encoding) { if (this[kFinalized]) { throw new ERR_CRYPTO_HASH_FINALIZED(); } this[kState].chunks.push(Uint8Array.from(toBytes(data, encoding, "data"))); return this; }
    digest(outputEncoding) {
      const st = this[kState];
      if (this[kFinalized]) { return out(new Uint8Array(0), outputEncoding); }
      this[kFinalized] = true;
      const inner = __digest(st.alg, Buffer.concat([st.inner, ...st.chunks]));
      return out(__digest(st.alg, Buffer.concat([st.outer, inner])), outputEncoding);
    }
  }
  function randomBytes(size, callback) {
    validateNumber(size, "size", 0, 2 ** 31 - 1);
    if (callback !== undefined) { validateFunction(callback, "callback"); }
    const buf = Buffer.alloc(size);
    for (let i = 0; i < size; i += 65536) { crypto.getRandomValues(buf.subarray(i, Math.min(size, i + 65536))); }
    if (callback === undefined) { return buf; }
    process.nextTick(callback, null, buf);
  }
  function randomFillSync(buf, offset = 0, size) {
    const b = new Uint8Array(buf.buffer || buf, buf.byteOffset || 0, buf.byteLength);
    const end = size === undefined ? b.length : offset + size;
    for (let i = offset; i < end; i += 65536) { crypto.getRandomValues(b.subarray(i, Math.min(end, i + 65536))); }
    return buf;
  }
  function randomInt(min, max, callback) {
    if (typeof max === "undefined" || typeof max === "function") { callback = max; max = min; min = 0; }
    validateInteger(min, "min");
    validateInteger(max, "max");
    if (max <= min) { throw new ERR_OUT_OF_RANGE("max", `greater than the value of "min" (${min})`, max); }
    const range = max - min;
    const r = Math.floor(Number(randomBytes(6).readUIntBE(0, 6)) / 2 ** 48 * range) + min;
    if (callback === undefined) { return r; }
    validateFunction(callback, "callback");
    process.nextTick(callback, null, r);
  }
  function timingSafeEqual(a, b) {
    if (!ArrayBuffer.isView(a) && !(a instanceof ArrayBuffer)) { throw new ERR_INVALID_ARG_TYPE("buf1", ["ArrayBuffer", "Buffer", "TypedArray", "DataView"], a); }
    if (!ArrayBuffer.isView(b) && !(b instanceof ArrayBuffer)) { throw new ERR_INVALID_ARG_TYPE("buf2", ["ArrayBuffer", "Buffer", "TypedArray", "DataView"], b); }
    const x = toBytes(a), y = toBytes(b);
    if (x.length !== y.length) { throw __nodeError(RangeError, "ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH", "Input buffers must have the same byte length"); }
    let d = 0;
    for (let i = 0; i < x.length; i++) { d |= x[i] ^ y[i]; }
    return d === 0;
  }
  // What node's crypto has that needs OpenSSL's ciphers, key pairs,
  // signatures or certificates: a script has none (each an error saying
  // so, as an unavailable feature's).
  const unavailable = (name) => {
    const f = function () { throw __nodeError(Error, "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM", `crypto.${name} is not available in scripts (no ciphers, key pairs, signatures or certificates)`); };
    Object.defineProperty(f, "name", { value: name });
    return f;
  };
  const cipherTable = "aes-128-cbc|cbc|16|16|16|419|;aes-128-cbc-hmac-sha1|cbc|16|16|16|916|;aes-128-cbc-hmac-sha256|cbc|16|16|16|948|;aes-128-ccm|ccm|16|12|1|896|id-aes128-ccm;aes-128-cfb|cfb|16|16|1|421|;aes-128-cfb1|cfb|16|16|1|650|;aes-128-cfb8|cfb|16|16|1|653|;aes-128-ctr|ctr|16|16|1|904|;aes-128-ecb|ecb|16|0|16|418|;aes-128-gcm|gcm|16|12|1|895|id-aes128-gcm;aes-128-ocb|ocb|16|12|16|958|;aes-128-ofb|ofb|16|16|1|420|;aes-128-xts|xts|32|16|1|913|;aes-192-cbc|cbc|24|16|16|423|;aes-192-ccm|ccm|24|12|1|899|id-aes192-ccm;aes-192-cfb|cfb|24|16|1|425|;aes-192-cfb1|cfb|24|16|1|651|;aes-192-cfb8|cfb|24|16|1|654|;aes-192-ctr|ctr|24|16|1|905|;aes-192-ecb|ecb|24|0|16|422|;aes-192-gcm|gcm|24|12|1|898|id-aes192-gcm;aes-192-ocb|ocb|24|12|16|959|;aes-192-ofb|ofb|24|16|1|424|;aes-256-cbc|cbc|32|16|16|427|;aes-256-cbc-hmac-sha1|cbc|32|16|16|918|;aes-256-cbc-hmac-sha256|cbc|32|16|16|950|;aes-256-ccm|ccm|32|12|1|902|id-aes256-ccm;aes-256-cfb|cfb|32|16|1|429|;aes-256-cfb1|cfb|32|16|1|652|;aes-256-cfb8|cfb|32|16|1|655|;aes-256-ctr|ctr|32|16|1|906|;aes-256-ecb|ecb|32|0|16|426|;aes-256-gcm|gcm|32|12|1|901|id-aes256-gcm;aes-256-ocb|ocb|32|12|16|960|;aes-256-ofb|ofb|32|16|1|428|;aes-256-xts|xts|64|16|1|914|;aes128|cbc|16|16|16|419|aes-128-cbc;aes128-wrap|wrap|16|8|8|788|id-aes128-wrap;aes128-wrap-pad|wrap|16|4|8|897|id-aes128-wrap-pad;aes192|cbc|24|16|16|423|aes-192-cbc;aes192-wrap|wrap|24|8|8|789|id-aes192-wrap;aes192-wrap-pad|wrap|24|4|8|900|id-aes192-wrap-pad;aes256|cbc|32|16|16|427|aes-256-cbc;aes256-wrap|wrap|32|8|8|790|id-aes256-wrap;aes256-wrap-pad|wrap|32|4|8|903|id-aes256-wrap-pad;aria-128-cbc|cbc|16|16|16|1066|;aria-128-ccm|ccm|16|12|1|1120|;aria-128-cfb|cfb|16|16|1|1067|;aria-128-cfb1|cfb|16|16|1|1080|;aria-128-cfb8|cfb|16|16|1|1083|;aria-128-ctr|ctr|16|16|1|1069|;aria-128-ecb|ecb|16|0|16|1065|;aria-128-gcm|gcm|16|12|1|1123|;aria-128-ofb|ofb|16|16|1|1068|;aria-192-cbc|cbc|24|16|16|1071|;aria-192-ccm|ccm|24|12|1|1121|;aria-192-cfb|cfb|24|16|1|1072|;aria-192-cfb1|cfb|24|16|1|1081|;aria-192-cfb8|cfb|24|16|1|1084|;aria-192-ctr|ctr|24|16|1|1074|;aria-192-ecb|ecb|24|0|16|1070|;aria-192-gcm|gcm|24|12|1|1124|;aria-192-ofb|ofb|24|16|1|1073|;aria-256-cbc|cbc|32|16|16|1076|;aria-256-ccm|ccm|32|12|1|1122|;aria-256-cfb|cfb|32|16|1|1077|;aria-256-cfb1|cfb|32|16|1|1082|;aria-256-cfb8|cfb|32|16|1|1085|;aria-256-ctr|ctr|32|16|1|1079|;aria-256-ecb|ecb|32|0|16|1075|;aria-256-gcm|gcm|32|12|1|1125|;aria-256-ofb|ofb|32|16|1|1078|;aria128|cbc|16|16|16|1066|aria-128-cbc;aria192|cbc|24|16|16|1071|aria-192-cbc;aria256|cbc|32|16|16|1076|aria-256-cbc;camellia-128-cbc|cbc|16|16|16|751|;camellia-128-cfb|cfb|16|16|1|757|;camellia-128-cfb1|cfb|16|16|1|760|;camellia-128-cfb8|cfb|16|16|1|763|;camellia-128-ctr|ctr|16|16|1|963|;camellia-128-ecb|ecb|16|0|16|754|;camellia-128-ofb|ofb|16|16|1|766|;camellia-192-cbc|cbc|24|16|16|752|;camellia-192-cfb|cfb|24|16|1|758|;camellia-192-cfb1|cfb|24|16|1|761|;camellia-192-cfb8|cfb|24|16|1|764|;camellia-192-ctr|ctr|24|16|1|967|;camellia-192-ecb|ecb|24|0|16|755|;camellia-192-ofb|ofb|24|16|1|767|;camellia-256-cbc|cbc|32|16|16|753|;camellia-256-cfb|cfb|32|16|1|759|;camellia-256-cfb1|cfb|32|16|1|762|;camellia-256-cfb8|cfb|32|16|1|765|;camellia-256-ctr|ctr|32|16|1|971|;camellia-256-ecb|ecb|32|0|16|756|;camellia-256-ofb|ofb|32|16|1|768|;camellia128|cbc|16|16|16|751|camellia-128-cbc;camellia192|cbc|24|16|16|752|camellia-192-cbc;camellia256|cbc|32|16|16|753|camellia-256-cbc;chacha20|stream|32|16|0|1019|;chacha20-poly1305|stream|32|12|0|1018|;des-ede|ecb|16|0|8|32|;des-ede-cbc|cbc|16|8|8|43|;des-ede-cfb|cfb|16|8|1|60|;des-ede-ecb|ecb|16|0|8|32|des-ede;des-ede-ofb|ofb|16|8|1|62|;des-ede3|ecb|24|0|8|33|;des-ede3-cbc|cbc|24|8|8|44|;des-ede3-cfb|cfb|24|8|1|61|;des-ede3-cfb1|cfb|24|8|1|658|;des-ede3-cfb8|cfb|24|8|1|659|;des-ede3-ecb|ecb|24|0|8|33|des-ede3;des-ede3-ofb|ofb|24|8|1|63|;des3|cbc|24|8|8|44|des-ede3-cbc;des3-wrap|wrap|24|0|8|246|id-smime-alg-cms3deswrap;id-aes128-CCM|ccm|16|12|1|896|id-aes128-ccm;id-aes128-GCM|gcm|16|12|1|895|id-aes128-gcm;id-aes128-wrap|wrap|16|8|8|788|;id-aes128-wrap-pad|wrap|16|4|8|897|;id-aes192-CCM|ccm|24|12|1|899|id-aes192-ccm;id-aes192-GCM|gcm|24|12|1|898|id-aes192-gcm;id-aes192-wrap|wrap|24|8|8|789|;id-aes192-wrap-pad|wrap|24|4|8|900|;id-aes256-CCM|ccm|32|12|1|902|id-aes256-ccm;id-aes256-GCM|gcm|32|12|1|901|id-aes256-gcm;id-aes256-wrap|wrap|32|8|8|790|;id-aes256-wrap-pad|wrap|32|4|8|903|;id-smime-alg-CMS3DESwrap|wrap|24|0|8|246|id-smime-alg-cms3deswrap;sm4|cbc|16|16|16|1134|sm4-cbc;sm4-cbc|cbc|16|16|16|1134|;sm4-cfb|cfb|16|16|1|1137|;sm4-ctr|ctr|16|16|1|1139|;sm4-ecb|ecb|16|0|16|1133|;sm4-ofb|ofb|16|16|1|1135|".split(";").map((r) => r.split("|"));
  function getCipherInfo(nameOrNid, options) {
    if (typeof nameOrNid !== "string" && typeof nameOrNid !== "number") { throw new ERR_INVALID_ARG_TYPE("nameOrNid", ["string", "number"], nameOrNid); }
    const row = cipherTable.find((r) => (typeof nameOrNid === "number" ? Number(r[5]) === nameOrNid : r[0] === nameOrNid.toLowerCase()));
    if (row === undefined) { return undefined; }
    const [n, mode, key, iv, block, nid, canonical] = row;
    const out = { mode, name: canonical || n, nid: Number(nid) };
    if (Number(block) !== 0) { out.blockSize = Number(block); }
    if (Number(iv) !== 0) { out.ivLength = Number(iv); }
    out.keyLength = Number(key);
    if (options !== undefined && ((options.keyLength !== undefined && options.keyLength !== out.keyLength) || (options.ivLength !== undefined && options.ivLength !== out.ivLength))) { return undefined; }
    return out;
  }
  const kKey = Symbol("kKeyObject"), kKeyType = Symbol("kKeyType");
  const keyBytes = (key, name) => (key instanceof KeyObject ? key[kKey] : Uint8Array.from(toBytes(key, undefined, name)));
  function hmacOf(alg, key, data) { return Uint8Array.from(new Hmac(alg, Buffer.from(key)).update(Buffer.from(data)).digest()); }
  function pbkdf2Sync(password, salt, iterations, keylen, digest) {
    const p = keyBytes(password, "password"), s = keyBytes(salt, "salt");
    validateInteger(iterations, "iterations", 1);
    validateInteger(keylen, "keylen", 0);
    validateString(digest, "digest");
    const [alg] = algorithm(digest);
    const out = new Uint8Array(keylen);
    for (let block = 1, pos = 0; pos < keylen; block++) {
      const b = new Uint8Array(s.length + 4);
      b.set(s);
      new DataView(b.buffer).setUint32(s.length, block);
      let u = hmacOf(alg, p, b);
      const t = Uint8Array.from(u);
      for (let i = 1; i < iterations; i++) { u = hmacOf(alg, p, u); for (let j = 0; j < t.length; j++) { t[j] ^= u[j]; } }
      out.set(t.subarray(0, Math.min(t.length, keylen - pos)), pos);
      pos += t.length;
    }
    return Buffer.from(out.buffer);
  }
  function hkdfSync(digest, ikm, salt, info, keylen) {
    validateString(digest, "digest");
    const [alg] = algorithm(digest);
    const k = keyBytes(ikm, "ikm"), sl = keyBytes(salt, "salt"), inf = keyBytes(info, "info");
    validateInteger(keylen, "length", 0);
    const prk = hmacOf(alg, sl.length ? sl : new Uint8Array(__digest(alg, new Uint8Array(0)).length), k);
    const out = new Uint8Array(keylen);
    let prev = new Uint8Array(0);
    for (let i = 1, pos = 0; pos < keylen; i++) {
      const m = new Uint8Array(prev.length + inf.length + 1);
      m.set(prev); m.set(inf, prev.length); m[m.length - 1] = i;
      prev = hmacOf(alg, prk, m);
      out.set(prev.subarray(0, Math.min(prev.length, keylen - pos)), pos);
      pos += prev.length;
    }
    return out.buffer;
  }
  // scrypt (RFC 7914) over pbkdf2-sha256.
  function scryptSync(password, salt, keylen, options = {}) {
    const N = options.N ?? options.cost ?? 16384, r = options.r ?? options.blockSize ?? 8, pp = options.p ?? options.parallelization ?? 1;
    validateInteger(keylen, "keylen", 0);
    if (N < 2 || (N & (N - 1)) !== 0) { throw __nodeError(RangeError, "ERR_CRYPTO_INVALID_SCRYPT_PARAMS", "Invalid scrypt params: N must be a power of 2 greater than 1"); }
    const B = new Uint8Array(pbkdf2Sync(password, salt, 1, pp * 128 * r, "sha256"));
    const salsa = (x) => {
      const R = (a, b) => (a << b) | (a >>> (32 - b));
      const j = Uint32Array.from(x);
      for (let i = 0; i < 8; i += 2) {
        j[4] ^= R(j[0] + j[12], 7); j[8] ^= R(j[4] + j[0], 9); j[12] ^= R(j[8] + j[4], 13); j[0] ^= R(j[12] + j[8], 18);
        j[9] ^= R(j[5] + j[1], 7); j[13] ^= R(j[9] + j[5], 9); j[1] ^= R(j[13] + j[9], 13); j[5] ^= R(j[1] + j[13], 18);
        j[14] ^= R(j[10] + j[6], 7); j[2] ^= R(j[14] + j[10], 9); j[6] ^= R(j[2] + j[14], 13); j[10] ^= R(j[6] + j[2], 18);
        j[3] ^= R(j[15] + j[11], 7); j[7] ^= R(j[3] + j[15], 9); j[11] ^= R(j[7] + j[3], 13); j[15] ^= R(j[11] + j[7], 18);
        j[1] ^= R(j[0] + j[3], 7); j[2] ^= R(j[1] + j[0], 9); j[3] ^= R(j[2] + j[1], 13); j[0] ^= R(j[3] + j[2], 18);
        j[6] ^= R(j[5] + j[4], 7); j[7] ^= R(j[6] + j[5], 9); j[4] ^= R(j[7] + j[6], 13); j[5] ^= R(j[4] + j[7], 18);
        j[11] ^= R(j[10] + j[9], 7); j[8] ^= R(j[11] + j[10], 9); j[9] ^= R(j[8] + j[11], 13); j[10] ^= R(j[9] + j[8], 18);
        j[12] ^= R(j[15] + j[14], 7); j[13] ^= R(j[12] + j[15], 9); j[14] ^= R(j[13] + j[12], 13); j[15] ^= R(j[14] + j[13], 18);
      }
      for (let i = 0; i < 16; i++) { x[i] = (x[i] + j[i]) >>> 0; }
    };
    const blockMix = (b) => {
      const X = b.slice((2 * r - 1) * 16, 2 * r * 16), Y = new Uint32Array(b.length);
      for (let i = 0; i < 2 * r; i++) {
        for (let k = 0; k < 16; k++) { X[k] ^= b[i * 16 + k]; }
        salsa(X);
        Y.set(X, ((i & 1) * r + (i >> 1)) * 16);
      }
      b.set(Y);
    };
    for (let i = 0; i < pp; i++) {
      const view = new DataView(B.buffer, i * 128 * r, 128 * r);
      const X = new Uint32Array(32 * r);
      for (let k = 0; k < X.length; k++) { X[k] = view.getUint32(k * 4, true); }
      const V = new Uint32Array(32 * r * N);
      for (let k = 0; k < N; k++) { V.set(X, k * 32 * r); blockMix(X); }
      for (let k = 0; k < N; k++) {
        const jj = X[(2 * r - 1) * 16] & (N - 1);
        for (let m = 0; m < X.length; m++) { X[m] ^= V[jj * 32 * r + m]; }
        blockMix(X);
      }
      for (let k = 0; k < X.length; k++) { view.setUint32(k * 4, X[k], true); }
    }
    return pbkdf2Sync(password, B, 1, keylen, "sha256");
  }
  const later = (callback, f) => { validateFunction(callback, "callback"); let out, err = null; try { out = f(); } catch (e) { err = e; } setImmediate(() => (err ? callback(err) : callback(null, out))); };
  // Secret keys only.
  class KeyObject {
    constructor(type, handle) {
      if (type !== "secret" && type !== "public" && type !== "private") { throw new ERR_INVALID_ARG_VALUE("type", type); }
      this[kKeyType] = type;
      this[kKey] = handle;
    }
    get type() { return this[kKeyType]; }
    equals(otherKeyObject) {
      if (!(otherKeyObject instanceof KeyObject)) { throw new ERR_INVALID_ARG_TYPE("otherKeyObject", "KeyObject", otherKeyObject); }
      const a = this[kKey], b = otherKeyObject[kKey];
      return otherKeyObject.type === this.type && a.length === b.length && a.every((x, i) => x === b[i]);
    }
    static from(key) { throw __nodeError(Error, "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM", "KeyObject.from is not available in scripts (no CryptoKey)"); }
  }
  class SecretKeyObject extends KeyObject {
    constructor(handle) { super("secret", handle); }
    get symmetricKeySize() { return this[kKey].length; }
    export(options) {
      if (options !== undefined && options.format === "jwk") { return { kty: "oct", k: Buffer.from(this[kKey]).toString("base64url") }; }
      return Buffer.from(this[kKey]);
    }
    toCryptoKey() { throw __nodeError(Error, "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM", "toCryptoKey is not available in scripts (no CryptoKey)"); }
  }
  function createSecretKey(key, encoding) { return new SecretKeyObject(Uint8Array.from(toBytes(key, encoding, "key"))); }
  function generateKeySync(type, options) {
    validateString(type, "type");
    if (type !== "hmac" && type !== "aes") { throw new ERR_INVALID_ARG_VALUE("type", type, "must be a supported key type"); }
    const length = options?.length;
    validateInteger(length, "options.length", type === "aes" ? 128 : 8, type === "aes" ? 256 : 2 ** 31 - 1);
    return new SecretKeyObject(Uint8Array.from(randomBytes(length >>> 3)));
  }
  // Miller–Rabin, its bases from the logged randomness.
  const toBig = (c) => (typeof c === "bigint" ? c : BigInt("0x" + (Buffer.from(toBytes(c, undefined, "candidate")).toString("hex") || "0")));
  function checkPrimeSync(candidate, options = {}) {
    let n = toBig(candidate);
    if (n < 2n) { return false; }
    for (const p of [2n, 3n, 5n, 7n, 11n, 13n, 17n, 19n, 23n, 29n, 31n, 37n]) { if (n === p) { return true; } if (n % p === 0n) { return false; } }
    let d = n - 1n, s = 0;
    while ((d & 1n) === 0n) { d >>= 1n; s++; }
    const pow = (b, e, m) => { let r = 1n; b %= m; while (e > 0n) { if (e & 1n) { r = (r * b) % m; } b = (b * b) % m; e >>= 1n; } return r; };
    const checks = options.checks || 20;
    for (let i = 0; i < checks; i++) {
      const a = 2n + toBig(randomBytes(8)) % (n - 3n);
      let x = pow(a, d, n);
      if (x === 1n || x === n - 1n) { continue; }
      let ok = false;
      for (let k = 1; k < s; k++) { x = (x * x) % n; if (x === n - 1n) { ok = true; break; } }
      if (!ok) { return false; }
    }
    return true;
  }
  function generatePrimeSync(size, options = {}) {
    validateInteger(size, "size", 1);
    for (;;) {
      const bytes = randomBytes(Math.ceil(size / 8));
      let n = toBig(bytes) & ((1n << BigInt(size)) - 1n);
      n |= (1n << BigInt(size - 1)) | 1n;
      if (checkPrimeSync(n) && (!options.safe || checkPrimeSync((n - 1n) / 2n))) {
        if (options.bigint) { return n; }
        let hex = n.toString(16);
        if (hex.length % 2) { hex = "0" + hex; }
        return Uint8Array.from(Buffer.from(hex, "hex")).buffer;
      }
    }
  }
  const curves = "Oakley-EC2N-3 Oakley-EC2N-4 SM2 brainpoolP160r1 brainpoolP160t1 brainpoolP192r1 brainpoolP192t1 brainpoolP224r1 brainpoolP224t1 brainpoolP256r1 brainpoolP256t1 brainpoolP320r1 brainpoolP320t1 brainpoolP384r1 brainpoolP384t1 brainpoolP512r1 brainpoolP512t1 c2pnb163v1 c2pnb163v2 c2pnb163v3 c2pnb176v1 c2pnb208w1 c2pnb272w1 c2pnb304w1 c2pnb368w1 c2tnb191v1 c2tnb191v2 c2tnb191v3 c2tnb239v1 c2tnb239v2 c2tnb239v3 c2tnb359v1 c2tnb431r1 prime192v1 prime192v2 prime192v3 prime239v1 prime239v2 prime239v3 prime256v1 secp112r1 secp112r2 secp128r1 secp128r2 secp160k1 secp160r1 secp160r2 secp192k1 secp224k1 secp224r1 secp256k1 secp384r1 secp521r1 sect113r1 sect113r2 sect131r1 sect131r2 sect163k1 sect163r1 sect163r2 sect193r1 sect193r2 sect233k1 sect233r1 sect239k1 sect283k1 sect283r1 sect409k1 sect409r1 sect571k1 sect571r1 wap-wsg-idm-ecid-wtls1 wap-wsg-idm-ecid-wtls10 wap-wsg-idm-ecid-wtls11 wap-wsg-idm-ecid-wtls12 wap-wsg-idm-ecid-wtls3 wap-wsg-idm-ecid-wtls4 wap-wsg-idm-ecid-wtls5 wap-wsg-idm-ecid-wtls6 wap-wsg-idm-ecid-wtls7 wap-wsg-idm-ecid-wtls8 wap-wsg-idm-ecid-wtls9";
  const hashes = "RSA-MD5 RSA-RIPEMD160 RSA-SHA1 RSA-SHA1-2 RSA-SHA224 RSA-SHA256 RSA-SHA3-224 RSA-SHA3-256 RSA-SHA3-384 RSA-SHA3-512 RSA-SHA384 RSA-SHA512 RSA-SHA512/224 RSA-SHA512/256 RSA-SM3 blake2b512 blake2s256 id-rsassa-pkcs1-v1_5-with-sha3-224 id-rsassa-pkcs1-v1_5-with-sha3-256 id-rsassa-pkcs1-v1_5-with-sha3-384 id-rsassa-pkcs1-v1_5-with-sha3-512 md5 md5-sha1 md5WithRSAEncryption ripemd ripemd160 ripemd160WithRSA rmd160 sha1 sha1WithRSAEncryption sha224 sha224WithRSAEncryption sha256 sha256WithRSAEncryption sha3-224 sha3-256 sha3-384 sha3-512 sha384 sha384WithRSAEncryption sha512 sha512-224 sha512-224WithRSAEncryption sha512-256 sha512-256WithRSAEncryption sha512WithRSAEncryption shake128 shake256 sm3 sm3WithRSAEncryption ssl3-md5 ssl3-sha1";
  module.exports = {
    checkPrime(candidate, options, callback) { if (typeof options === "function") { callback = options; options = {}; } later(callback, () => checkPrimeSync(candidate, options)); },
    checkPrimeSync,
    createCipheriv: unavailable("createCipheriv"), createDecipheriv: unavailable("createDecipheriv"), createDiffieHellman: unavailable("createDiffieHellman"), createDiffieHellmanGroup: unavailable("createDiffieHellmanGroup"), createECDH: unavailable("createECDH"),
    createHash: function createHash(algorithm, options) { return new Hash(algorithm, options); },
    createHmac: function createHmac(hmac, key, options) { return new Hmac(hmac, key, options); },
    createPrivateKey: unavailable("createPrivateKey"), createPublicKey: unavailable("createPublicKey"),
    createSecretKey,
    createSign: unavailable("createSign"), createVerify: unavailable("createVerify"), diffieHellman: unavailable("diffieHellman"),
    generatePrime(size, options, callback) { if (typeof options === "function") { callback = options; options = {}; } later(callback, () => generatePrimeSync(size, options)); },
    generatePrimeSync,
    getCiphers() { return cipherTable.map((r) => r[0]); },
    getCipherInfo,
    getCurves() { return curves.split(" "); },
    getDiffieHellman: unavailable("getDiffieHellman"),
    getHashes() { return hashes.split(" "); },
    hkdf(digest, ikm, salt, info, keylen, callback) { later(callback, () => hkdfSync(digest, ikm, salt, info, keylen)); },
    hkdfSync,
    pbkdf2(password, salt, iterations, keylen, digest, callback) { later(callback, () => pbkdf2Sync(password, salt, iterations, keylen, digest)); },
    pbkdf2Sync,
    generateKeyPair: unavailable("generateKeyPair"), generateKeyPairSync: unavailable("generateKeyPairSync"),
    generateKey(type, options, callback) { later(callback, () => generateKeySync(type, options)); },
    generateKeySync,
    privateDecrypt: unavailable("privateDecrypt"), privateEncrypt: unavailable("privateEncrypt"), publicDecrypt: unavailable("publicDecrypt"), publicEncrypt: unavailable("publicEncrypt"),
    randomBytes,
    randomFill(buf, offset, size, callback) { if (typeof offset === "function") { callback = offset; offset = 0; } else if (typeof size === "function") { callback = size; size = undefined; } randomFillSync(buf, offset, size); process.nextTick(callback, null, buf); },
    randomFillSync, randomInt,
    randomUUID(options) { return crypto.randomUUID(); },
    scrypt(password, salt, keylen, options, callback) { if (typeof options === "function") { callback = options; options = undefined; } later(callback, () => scryptSync(password, salt, keylen, options)); },
    scryptSync,
    sign: unavailable("sign"),
    setEngine(id, flags) { validateString(id, "id"); throw __nodeError(Error, "ERR_CRYPTO_ENGINE_UNKNOWN", `Engine "${id}" was not found`); },
    timingSafeEqual,
    getFips() { return 0; },
    setFips(val) { if (val) { throw __nodeError(Error, "ERR_CRYPTO_FIPS_FORCED", "Cannot set FIPS mode in a non-FIPS build."); } },
    verify: unavailable("verify"),
    hash(algorithm, data, outputEncoding = "hex") { validateString(algorithm, "algorithm"); return new Hash(algorithm).update(data).digest(outputEncoding); },
    Certificate: unavailable("Certificate"), Cipher: undefined, Cipheriv: unavailable("Cipheriv"), Decipher: undefined, Decipheriv: unavailable("Decipheriv"),
    DiffieHellman: unavailable("DiffieHellman"), DiffieHellmanGroup: unavailable("DiffieHellmanGroup"), ECDH: unavailable("ECDH"),
    Hash, Hmac, KeyObject,
    Sign: unavailable("Sign"), Verify: unavailable("Verify"), X509Certificate: unavailable("X509Certificate"),
    secureHeapUsed() { return { total: 0, used: 0, utilization: 0, min: 0 }; },
  };
  Object.defineProperties(module.exports, {
    fips: { configurable: true, enumerable: false, get() { return 0; }, set(v) { module.exports.setFips(v); } },
    constants: { configurable: false, enumerable: true, writable: false, value: {} },
    webcrypto: { configurable: false, enumerable: true, get() { return crypto; } },
    subtle: { configurable: false, enumerable: true, get() { return crypto.subtle; } },
    getRandomValues: { configurable: false, enumerable: true, get() { return (array) => crypto.getRandomValues(array); } },
    prng: { configurable: true, enumerable: false, get() { return randomBytes; } },
    pseudoRandomBytes: { configurable: true, enumerable: false, get() { return randomBytes; } },
    rng: { configurable: true, enumerable: false, get() { return randomBytes; } },
  });
