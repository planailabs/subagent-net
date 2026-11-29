//! (0033) node's crypto's primitives for a host's `node:crypto` and
//! `crypto.subtle` (`__crypto(op, ...args)`): ciphers, signatures, key
//! pairs, key encodings, key agreement, key derivation and certificates, on
//! RustCrypto's pure-Rust crates. Stateless: what a cipher has done so far,
//! a key's bytes, are the host's (its JavaScript keeps them); what needs
//! randomness (key pairs, PSS and ECDSA signatures, RSA encryption) is given
//! a seed the host drew from the run's logged randomness, so a run replays
//! alike. Keys cross as DER: a private one as PKCS#8, a public one as SPKI.
//! What fails as OpenSSL would is `{ err }` (the host words it as node).

use std::sync::Arc;

use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use indexmap::IndexMap;
use rand_core::SeedableRng;

use super::Vm;
use crate::error::{Result, ZapcodeError};
use crate::value::Value;

type Rng = chacha20::ChaCha20Rng;

fn bad(op: &str, what: &str) -> ZapcodeError {
    ZapcodeError::TypeError(format!("__crypto {op}: {what}"))
}

/// What fails as OpenSSL fails: `{ err }`.
fn fail(why: &str) -> Value {
    let mut m = IndexMap::new();
    m.insert(Arc::from("err"), s(why));
    Value::object(m)
}

fn s(v: &str) -> Value {
    Value::String(Arc::from(v))
}

fn u8a(b: Vec<u8>) -> Value {
    let n = b.len();
    super::binary::view("Uint8Array", super::binary::buffer(b), 0, n)
}

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = IndexMap::new();
    for (k, v) in pairs {
        m.insert(Arc::from(k), v);
    }
    Value::object(m)
}

/// A typed array's bytes (a string's UTF-8; nothing for `undefined`).
fn bytes_of(v: &Value) -> Option<Vec<u8>> {
    match v {
        Value::String(t) => Some(crate::utf16::display(t).into_owned().into_bytes()),
        Value::Undefined | Value::Null => None,
        v => super::binary::view_bytes(v).or_else(|| super::binary::buffer_bytes(v)),
    }
}

fn rng_of(seed: &[u8]) -> Rng {
    let mut k = [0u8; 32];
    for (i, b) in seed.iter().enumerate() {
        k[i % 32] ^= *b;
    }
    Rng::from_seed(k)
}

// ── AES ──

enum Aes {
    A128(aes::Aes128),
    A192(aes::Aes192),
    A256(aes::Aes256),
}

impl Aes {
    fn new(key: &[u8]) -> Option<Aes> {
        Some(match key.len() {
            16 => Aes::A128(aes::Aes128::new_from_slice(key).ok()?),
            24 => Aes::A192(aes::Aes192::new_from_slice(key).ok()?),
            32 => Aes::A256(aes::Aes256::new_from_slice(key).ok()?),
            _ => return None,
        })
    }
    fn enc(&self, b: &mut [u8; 16]) {
        let mut blk = aes::Block::from(*b);
        match self {
            Aes::A128(c) => c.encrypt_block(&mut blk),
            Aes::A192(c) => c.encrypt_block(&mut blk),
            Aes::A256(c) => c.encrypt_block(&mut blk),
        }
        b.copy_from_slice(&blk);
    }
    fn dec(&self, b: &mut [u8; 16]) {
        let mut blk = aes::Block::from(*b);
        match self {
            Aes::A128(c) => c.decrypt_block(&mut blk),
            Aes::A192(c) => c.decrypt_block(&mut blk),
            Aes::A256(c) => c.decrypt_block(&mut blk),
        }
        b.copy_from_slice(&blk);
    }
}

fn block(b: &[u8]) -> [u8; 16] {
    let mut o = [0u8; 16];
    o.copy_from_slice(&b[..16]);
    o
}

/// The keystream of a 128-bit big-endian counter from `iv` (bits `width`
/// of it counting: 128 for CTR, 32 for GCM), from byte `offset` on.
fn ctr(aes: &Aes, iv: [u8; 16], width: u32, offset: usize, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let add = |iv: [u8; 16], n: u128| -> [u8; 16] {
        let x = u128::from_be_bytes(iv);
        let mask = if width == 128 { u128::MAX } else { (1u128 << width) - 1 };
        let lo = (x & mask).wrapping_add(n) & mask;
        ((x & !mask) | lo).to_be_bytes()
    };
    let mut k = offset / 16;
    let mut skip = offset % 16;
    let mut i = 0;
    while i < data.len() {
        let mut ks = add(iv, k as u128);
        aes.enc(&mut ks);
        for &b in &ks[skip..] {
            if i >= data.len() {
                break;
            }
            out.push(data[i] ^ b);
            i += 1;
        }
        skip = 0;
        k += 1;
    }
    out
}

/// GF(2^128) multiplication as GCM has it.
fn gmul(x: u128, y: u128) -> u128 {
    let r: u128 = 0xe1 << 120;
    let (mut z, mut v) = (0u128, y);
    for i in 0..128 {
        if (x >> (127 - i)) & 1 == 1 {
            z ^= v;
        }
        v = if v & 1 == 1 { (v >> 1) ^ r } else { v >> 1 };
    }
    z
}

fn ghash(h: u128, parts: &[&[u8]]) -> u128 {
    let mut y = 0u128;
    for p in parts {
        for c in p.chunks(16) {
            let mut b = [0u8; 16];
            b[..c.len()].copy_from_slice(c);
            y = gmul(y ^ u128::from_be_bytes(b), h);
        }
    }
    y
}

fn gcm_j0(aes: &Aes, iv: &[u8]) -> ([u8; 16], u128) {
    let mut h = [0u8; 16];
    aes.enc(&mut h);
    let h = u128::from_be_bytes(h);
    let j0 = if iv.len() == 12 {
        let mut j = [0u8; 16];
        j[..12].copy_from_slice(iv);
        j[15] = 1;
        j
    } else {
        let mut lens = [0u8; 16];
        lens[8..].copy_from_slice(&((iv.len() as u64) * 8).to_be_bytes());
        ghash(h, &[iv, &lens]).to_be_bytes()
    };
    (j0, h)
}

fn inc32(b: [u8; 16]) -> [u8; 16] {
    let mut o = b;
    let n = u32::from_be_bytes([b[12], b[13], b[14], b[15]]).wrapping_add(1);
    o[12..].copy_from_slice(&n.to_be_bytes());
    o
}

// ── Digests ──

macro_rules! by_digest {
    ($name:expr, $D:ident => $body:expr, $none:expr) => {
        match $name {
            "sha1" => {
                type $D = sha1::Sha1;
                $body
            }
            "sha224" => {
                type $D = sha2::Sha224;
                $body
            }
            "sha256" => {
                type $D = sha2::Sha256;
                $body
            }
            "sha384" => {
                type $D = sha2::Sha384;
                $body
            }
            "sha512" => {
                type $D = sha2::Sha512;
                $body
            }
            _ => $none,
        }
    };
}

fn digest(alg: &str, data: &[u8]) -> Option<Vec<u8>> {
    super::webapi::hash(alg, data)
}

fn hmac(alg: &str, key: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    use hmac::Mac;
    by_digest!(alg, D => {
        let mut m = <hmac::Hmac<D> as hmac::KeyInit>::new_from_slice(key).ok()?;
        m.update(data);
        Some(m.finalize().into_bytes().to_vec())
    }, None)
}

// ── Keys ──

const OID_RSA: &str = "1.2.840.113549.1.1.1";
const OID_EC: &str = "1.2.840.10045.2.1";
const OID_ED25519: &str = "1.3.101.112";
const OID_X25519: &str = "1.3.101.110";
const OID_P256: &str = "1.2.840.10045.3.1.7";
const OID_P384: &str = "1.3.132.0.34";

const ED_PKCS8: [u8; 16] = [0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];
const ED_SPKI: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

/// An asymmetric key: its kind and its DER (PKCS#8 for a private one, SPKI
/// for a public one).
struct Key {
    asym: &'static str,
    curve: Option<&'static str>,
    private: bool,
    der: Vec<u8>,
}

fn x_pkcs8(oid_last: u8, k: &[u8]) -> Vec<u8> {
    let mut v = ED_PKCS8.to_vec();
    v[11] = oid_last;
    v.extend_from_slice(k);
    v
}

fn x_spki(oid_last: u8, k: &[u8]) -> Vec<u8> {
    let mut v = ED_SPKI.to_vec();
    v[8] = oid_last;
    v.extend_from_slice(k);
    v
}

fn spki_parts(der: &[u8]) -> Option<(String, Option<String>, Vec<u8>)> {
    use der::Decode;
    let info = spki::SubjectPublicKeyInfoRef::from_der(der).ok()?;
    let oid = info.algorithm.oid.to_string();
    let param = info.algorithm.parameters.as_ref().and_then(|p| p.decode_as::<der::asn1::ObjectIdentifier>().ok()).map(|o| o.to_string());
    Some((oid, param, info.subject_public_key.raw_bytes().to_vec()))
}

fn pkcs8_parts(der: &[u8]) -> Option<(String, Option<String>, Vec<u8>)> {
    use der::Decode;
    let info = pkcs8::PrivateKeyInfoRef::from_der(der).ok()?;
    let oid = info.algorithm.oid.to_string();
    let param = info.algorithm.parameters.as_ref().and_then(|p| p.decode_as::<der::asn1::ObjectIdentifier>().ok()).map(|o| o.to_string());
    Some((oid, param, info.private_key.as_bytes().to_vec()))
}

fn kind_of(oid: &str, param: Option<&str>) -> Option<(&'static str, Option<&'static str>)> {
    Some(match oid {
        OID_RSA => ("rsa", None),
        OID_ED25519 => ("ed25519", None),
        OID_X25519 => ("x25519", None),
        OID_EC => (
            "ec",
            Some(match param? {
                OID_P256 => "prime256v1",
                OID_P384 => "secp384r1",
                _ => return None,
            }),
        ),
        _ => return None,
    })
}

impl Key {
    fn private(der: Vec<u8>) -> Option<Key> {
        let (oid, param, _) = pkcs8_parts(&der)?;
        let (asym, curve) = kind_of(&oid, param.as_deref())?;
        Some(Key { asym, curve, private: true, der })
    }
    fn public(der: Vec<u8>) -> Option<Key> {
        let (oid, param, _) = spki_parts(&der)?;
        let (asym, curve) = kind_of(&oid, param.as_deref())?;
        Some(Key { asym, curve, private: false, der })
    }
    fn rsa_private(&self) -> Option<rsa::PrivateKey> {
        use pkcs8::DecodePrivateKey;
        rsa::PrivateKey::from_pkcs8_der(&self.der).ok()
    }
    fn rsa_public(&self) -> Option<rsa::PublicKey> {
        use pkcs8::DecodePublicKey;
        if self.private {
            return self.rsa_private().map(|k| k.to_public_key());
        }
        rsa::PublicKey::from_public_key_der(&self.der).ok()
    }
    /// The raw private key bytes of an Ed25519/X25519 key (its seed).
    fn okp_private(&self) -> Option<[u8; 32]> {
        let (_, _, inner) = pkcs8_parts(&self.der)?;
        // An OCTET STRING of 32 bytes.
        if inner.len() == 34 && inner[0] == 0x04 && inner[1] == 0x20 {
            let mut k = [0u8; 32];
            k.copy_from_slice(&inner[2..]);
            return Some(k);
        }
        None
    }
    fn okp_public(&self) -> Option<[u8; 32]> {
        if self.private {
            let k = self.okp_private()?;
            return Some(match self.asym {
                "ed25519" => ed25519_dalek::SigningKey::from_bytes(&k).verifying_key().to_bytes(),
                _ => x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(k)).to_bytes(),
            });
        }
        let (_, _, raw) = spki_parts(&self.der)?;
        raw.try_into().ok()
    }
    /// The public key's SPKI.
    fn spki(&self) -> Option<Vec<u8>> {
        if !self.private {
            return Some(self.der.clone());
        }
        use pkcs8::EncodePublicKey;
        Some(match (self.asym, self.curve) {
            ("rsa", _) => self.rsa_public()?.to_public_key_der().ok()?.as_bytes().to_vec(),
            ("ec", Some("prime256v1")) => p256::SecretKey::from_pkcs8_der(&self.der).ok()?.public_key().to_public_key_der().ok()?.as_bytes().to_vec(),
            ("ec", Some("secp384r1")) => p384::SecretKey::from_pkcs8_der(&self.der).ok()?.public_key().to_public_key_der().ok()?.as_bytes().to_vec(),
            ("ed25519", _) => x_spki(0x70, &self.okp_public()?),
            ("x25519", _) => x_spki(0x6e, &self.okp_public()?),
            _ => return None,
        })
    }
}

use pkcs8::DecodePrivateKey as _;

/// A key from PEM text, DER (`type` saying which), or JWK (JSON).
fn parse_key(want_private: bool, format: &str, ty: &str, data: &[u8], passphrase: Option<&[u8]>) -> std::result::Result<Key, &'static str> {
    use der::Decode;
    if format == "jwk" {
        return key_from_jwk(std::str::from_utf8(data).map_err(|_| "jwk")?, want_private);
    }
    let (label, der) = if format == "pem" {
        let text = std::str::from_utf8(data).map_err(|_| "pem")?;
        let start = text.find("-----BEGIN ").ok_or("pem")?;
        let (label, der) = pem_rfc7468_decode(&text[start..]).ok_or("pem")?;
        (label, der)
    } else {
        (
            match ty {
                "pkcs1" if want_private => "RSA PRIVATE KEY".to_string(),
                "pkcs1" => "RSA PUBLIC KEY".to_string(),
                "sec1" => "EC PRIVATE KEY".to_string(),
                "pkcs8" => if passphrase.is_some() && pkcs8::EncryptedPrivateKeyInfoRef::from_der(data).is_ok() { "ENCRYPTED PRIVATE KEY".to_string() } else { "PRIVATE KEY".to_string() },
                _ => "PUBLIC KEY".to_string(),
            },
            data.to_vec(),
        )
    };
    let key = match label.as_str() {
        "PRIVATE KEY" => Key::private(der).ok_or("unsupported")?,
        "ENCRYPTED PRIVATE KEY" => {
            let Some(pass) = passphrase else { return Err("passphrase") };
            let enc = pkcs8::EncryptedPrivateKeyInfoRef::from_der(&der).map_err(|_| "decode")?;
            let doc = enc.decrypt(pass).map_err(|_| "bad decrypt")?;
            Key::private(doc.as_bytes().to_vec()).ok_or("unsupported")?
        }
        "RSA PRIVATE KEY" => {
            use pkcs1::DecodeRsaPrivateKey;
            use pkcs8::EncodePrivateKey;
            let k = rsa::PrivateKey::from_pkcs1_der(&der).map_err(|_| "decode")?;
            Key { asym: "rsa", curve: None, private: true, der: k.to_pkcs8_der().map_err(|_| "decode")?.as_bytes().to_vec() }
        }
        "RSA PUBLIC KEY" => {
            use pkcs1::DecodeRsaPublicKey;
            use pkcs8::EncodePublicKey;
            let k = rsa::PublicKey::from_pkcs1_der(&der).map_err(|_| "decode")?;
            Key { asym: "rsa", curve: None, private: false, der: k.to_public_key_der().map_err(|_| "decode")?.as_bytes().to_vec() }
        }
        "EC PRIVATE KEY" => {
            use pkcs8::EncodePrivateKey;
            if let Ok(k) = p256::SecretKey::from_sec1_der(&der) {
                Key { asym: "ec", curve: Some("prime256v1"), private: true, der: k.to_pkcs8_der().map_err(|_| "decode")?.as_bytes().to_vec() }
            } else if let Ok(k) = p384::SecretKey::from_sec1_der(&der) {
                Key { asym: "ec", curve: Some("secp384r1"), private: true, der: k.to_pkcs8_der().map_err(|_| "decode")?.as_bytes().to_vec() }
            } else {
                return Err("decode");
            }
        }
        "PUBLIC KEY" => Key::public(der).ok_or("unsupported")?,
        "CERTIFICATE" => {
            let cert = x509_cert::Certificate::from_der(&der).map_err(|_| "decode")?;
            use der::Encode;
            Key::public(cert.tbs_certificate().subject_public_key_info().to_der().map_err(|_| "decode")?).ok_or("unsupported")?
        }
        _ => return Err("pem"),
    };
    if !want_private && key.private {
        let spki = key.spki().ok_or("decode")?;
        return Ok(Key { asym: key.asym, curve: key.curve, private: false, der: spki });
    }
    Ok(key)
}

fn pem_rfc7468_decode(text: &str) -> Option<(String, Vec<u8>)> {
    let first = text.lines().next()?;
    let label = first.strip_prefix("-----BEGIN ")?.strip_suffix("-----")?.to_string();
    let end = format!("-----END {label}-----");
    let body_end = text.find(&end)?;
    let body: String = text[first.len()..body_end].lines().filter(|l| !l.contains(':')).collect::<Vec<_>>().join("");
    let der = super::binary::bytes_of(body.trim(), "base64")?;
    Some((label, der))
}

fn pem(label: &str, der: &[u8]) -> String {
    let b64 = super::binary::text_of(der, "base64").unwrap_or_default();
    let mut out = format!("-----BEGIN {label}-----\n");
    for c in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(c).unwrap_or_default());
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

fn b64url(b: &[u8]) -> String {
    super::binary::text_of(b, "base64url").unwrap_or_default()
}

fn unb64url(s: &str) -> Option<Vec<u8>> {
    super::binary::bytes_of(s, "base64url")
}

fn jwk_of(k: &Key) -> Option<String> {
    let mut m: Vec<(String, String)> = Vec::new();
    match (k.asym, k.curve) {
        ("rsa", _) => {
            use rsa::traits::{PrivateKeyParts, PublicKeyParts};
            let p = k.rsa_public()?;
            m.push(("kty".into(), "RSA".into()));
            m.push(("n".into(), b64url(&p.n().to_be_bytes_trimmed_vartime())));
            m.push(("e".into(), b64url(&p.e().to_be_bytes_trimmed_vartime())));
            if k.private {
                let s = k.rsa_private()?;
                m.push(("d".into(), b64url(&s.d().to_be_bytes_trimmed_vartime())));
                let primes = s.primes();
                m.push(("p".into(), b64url(&primes[0].to_be_bytes_trimmed_vartime())));
                m.push(("q".into(), b64url(&primes[1].to_be_bytes_trimmed_vartime())));
                m.push(("dp".into(), b64url(&s.dp()?.to_be_bytes_trimmed_vartime())));
                m.push(("dq".into(), b64url(&s.dq()?.to_be_bytes_trimmed_vartime())));
                m.push(("qi".into(), b64url(&s.crt_coefficient()?.to_be_bytes_trimmed_vartime())));
            }
        }
        ("ec", Some(c)) => {
            let (crv, pt, d) = ec_points(k, c)?;
            let n = (pt.len() - 1) / 2;
            m.push(("kty".into(), "EC".into()));
            m.push(("x".into(), b64url(&pt[1..1 + n])));
            m.push(("y".into(), b64url(&pt[1 + n..])));
            m.push(("crv".into(), crv.into()));
            if let Some(d) = d {
                m.push(("d".into(), b64url(&d)));
            }
        }
        (a @ ("ed25519" | "x25519"), _) => {
            m.push(("crv".into(), if a == "ed25519" { "Ed25519" } else { "X25519" }.into()));
            if k.private {
                m.push(("d".into(), b64url(&k.okp_private()?)));
            }
            m.push(("x".into(), b64url(&k.okp_public()?)));
            m.push(("kty".into(), "OKP".into()));
        }
        _ => return None,
    }
    // node's order: EC's `kty`, `x`, `y`, `crv`, `d`; RSA's `kty`, `n`, `e`, `d`, `p`, …; OKP's `crv`, `d`, `x`, `kty`.
    Some(format!("{{{}}}", m.iter().map(|(a, b)| format!("{}:{}", serde_json_str(a), serde_json_str(b))).collect::<Vec<_>>().join(",")))
}

fn serde_json_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// An EC key's curve name (JWK's), its uncompressed point and its scalar.
fn ec_points(k: &Key, curve: &str) -> Option<(&'static str, Vec<u8>, Option<Vec<u8>>)> {
    use pkcs8::DecodePublicKey;
    Some(match curve {
        "prime256v1" => {
            if k.private {
                let s = p256::SecretKey::from_pkcs8_der(&k.der).ok()?;
                ("P-256", s.public_key().to_sec1_bytes().to_vec(), Some(s.to_bytes().to_vec()))
            } else {
                ("P-256", p256::PublicKey::from_public_key_der(&k.der).ok()?.to_sec1_bytes().to_vec(), None)
            }
        }
        _ => {
            if k.private {
                let s = p384::SecretKey::from_pkcs8_der(&k.der).ok()?;
                ("P-384", s.public_key().to_sec1_bytes().to_vec(), Some(s.to_bytes().to_vec()))
            } else {
                ("P-384", p384::PublicKey::from_public_key_der(&k.der).ok()?.to_sec1_bytes().to_vec(), None)
            }
        }
    })
}

fn jwk_field(json: &str, name: &str) -> Option<String> {
    let pat = format!("\"{name}\"");
    let i = json.find(&pat)? + pat.len();
    let rest = json[i..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_string())
}

fn key_from_jwk(json: &str, want_private: bool) -> std::result::Result<Key, &'static str> {
    use pkcs8::{EncodePrivateKey, EncodePublicKey};
    let f = |n: &str| jwk_field(json, n);
    let bytes = |n: &str| f(n).and_then(|v| unb64url(&v)).ok_or("jwk");
    let kty = f("kty").ok_or("jwk")?;
    let private = want_private && f("d").is_some();
    if want_private && f("d").is_none() {
        return Err("jwk");
    }
    Ok(match kty.as_str() {
        "RSA" => {
            let big = |n: &str| -> std::result::Result<rsa::BoxedUint, &'static str> {
                let b = bytes(n)?;
                Ok(rsa::BoxedUint::from_be_slice_vartime(&b))
            };
            if private {
                let k = rsa::PrivateKey::from_p_q(big("p")?, big("q")?, big("e")?).map_err(|_| "jwk")?;
                Key { asym: "rsa", curve: None, private: true, der: k.to_pkcs8_der().map_err(|_| "jwk")?.as_bytes().to_vec() }
            } else {
                let k = rsa::PublicKey::new(big("n")?, big("e")?).map_err(|_| "jwk")?;
                Key { asym: "rsa", curve: None, private: false, der: k.to_public_key_der().map_err(|_| "jwk")?.as_bytes().to_vec() }
            }
        }
        "EC" => {
            let crv = f("crv").ok_or("jwk")?;
            let (x, y) = (bytes("x")?, bytes("y")?);
            let mut pt = vec![4u8];
            pt.extend(&x);
            pt.extend(&y);
            match crv.as_str() {
                "P-256" if private => Key { asym: "ec", curve: Some("prime256v1"), private: true, der: p256::SecretKey::from_slice(&bytes("d")?).map_err(|_| "jwk")?.to_pkcs8_der().map_err(|_| "jwk")?.as_bytes().to_vec() },
                "P-256" => Key { asym: "ec", curve: Some("prime256v1"), private: false, der: p256::PublicKey::from_sec1_bytes(&pt).map_err(|_| "jwk")?.to_public_key_der().map_err(|_| "jwk")?.as_bytes().to_vec() },
                "P-384" if private => Key { asym: "ec", curve: Some("secp384r1"), private: true, der: p384::SecretKey::from_slice(&bytes("d")?).map_err(|_| "jwk")?.to_pkcs8_der().map_err(|_| "jwk")?.as_bytes().to_vec() },
                "P-384" => Key { asym: "ec", curve: Some("secp384r1"), private: false, der: p384::PublicKey::from_sec1_bytes(&pt).map_err(|_| "jwk")?.to_public_key_der().map_err(|_| "jwk")?.as_bytes().to_vec() },
                _ => return Err("curve"),
            }
        }
        "OKP" => {
            let crv = f("crv").ok_or("jwk")?;
            let last = match crv.as_str() {
                "Ed25519" => 0x70,
                "X25519" => 0x6e,
                _ => return Err("curve"),
            };
            let asym = if last == 0x70 { "ed25519" } else { "x25519" };
            if private {
                Key { asym, curve: None, private: true, der: x_pkcs8(last, &bytes("d")?) }
            } else {
                Key { asym, curve: None, private: false, der: x_spki(last, &bytes("x")?) }
            }
        }
        _ => return Err("jwk"),
    })
}

fn details(k: &Key) -> Value {
    match (k.asym, k.curve) {
        ("rsa", _) => {
            use rsa::traits::PublicKeyParts;
            let Some(p) = k.rsa_public() else { return obj(vec![]) };
            let e = p.e().to_be_bytes_trimmed_vartime().to_vec();
            obj(vec![("modulusLength", Value::Int(p.n().bit_width() as i64)), ("publicExponent", u8a(e))])
        }
        ("ec", Some(c)) => obj(vec![("namedCurve", s(c))]),
        _ => obj(vec![]),
    }
}

/// A key's export: its private key as PKCS#8/PKCS#1/SEC1, its public one
/// as SPKI/PKCS#1, PEM or DER (an encrypted PKCS#8 with a passphrase).
fn export(k: &Key, ty: &str, format: &str, cipher: Option<&str>, pass: Option<&[u8]>, seed: &[u8]) -> Option<Value> {
    use pkcs1::{EncodeRsaPrivateKey, EncodeRsaPublicKey};
    let (label, der): (&str, Vec<u8>) = match (k.private, ty) {
        (true, "pkcs8") => match (cipher, pass) {
            (Some(_), Some(p)) => {
                let info = pkcs8::PrivateKeyInfoRef::try_from(k.der.as_slice()).ok()?;
                let mut rng = rng_of(seed);
                let doc = info.encrypt_with_rng(&mut rng, p).ok()?;
                ("ENCRYPTED PRIVATE KEY", doc.as_bytes().to_vec())
            }
            _ => ("PRIVATE KEY", k.der.clone()),
        },
        (true, "pkcs1") if k.asym == "rsa" => ("RSA PRIVATE KEY", k.rsa_private()?.to_pkcs1_der().ok()?.as_bytes().to_vec()),
        (true, "sec1") if k.asym == "ec" => (
            "EC PRIVATE KEY",
            match k.curve? {
                "prime256v1" => p256::SecretKey::from_pkcs8_der(&k.der).ok()?.to_sec1_der().ok()?.to_vec(),
                _ => p384::SecretKey::from_pkcs8_der(&k.der).ok()?.to_sec1_der().ok()?.to_vec(),
            },
        ),
        (false, "spki") => ("PUBLIC KEY", k.der.clone()),
        (false, "pkcs1") if k.asym == "rsa" => ("RSA PUBLIC KEY", k.rsa_public()?.to_pkcs1_der().ok()?.as_bytes().to_vec()),
        _ => return None,
    };
    Some(if format == "pem" { s(&pem(label, &der)) } else { u8a(der) })
}

fn keygen(asym: &str, opts: &Value, seed: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    use pkcs8::EncodePrivateKey;
    let get = |k: &str| match opts {
        Value::Object(o) => o.borrow().get(k).cloned().unwrap_or_default(),
        _ => Value::Undefined,
    };
    let mut rng = rng_of(seed);
    let k = match asym {
        "rsa" => {
            let bits = get("modulusLength").to_number() as usize;
            let e = match get("publicExponent") {
                Value::Undefined => 65537u64,
                v => v.to_number() as u64,
            };
            let key = rsa::PrivateKey::new_with_exp_unchecked(&mut rng, bits, rsa::BoxedUint::from(e)).ok()?;
            Key { asym: "rsa", curve: None, private: true, der: key.to_pkcs8_der().ok()?.as_bytes().to_vec() }
        }
        "ec" => match get("namedCurve").to_js_string().as_str() {
            "prime256v1" | "P-256" => Key { asym: "ec", curve: Some("prime256v1"), private: true, der: <p256::SecretKey as rsa::Generate>::generate_from_rng(&mut rng).to_pkcs8_der().ok()?.as_bytes().to_vec() },
            "secp384r1" | "P-384" => Key { asym: "ec", curve: Some("secp384r1"), private: true, der: <p384::SecretKey as rsa::Generate>::generate_from_rng(&mut rng).to_pkcs8_der().ok()?.as_bytes().to_vec() },
            _ => return None,
        },
        "ed25519" | "x25519" => {
            let mut k = [0u8; 32];
            rand_core::Rng::fill_bytes(&mut rng, &mut k);
            Key { asym: if asym == "ed25519" { "ed25519" } else { "x25519" }, curve: None, private: true, der: x_pkcs8(if asym == "ed25519" { 0x70 } else { 0x6e }, &k) }
        }
        _ => return None,
    };
    let spki = k.spki()?;
    Some((k.der, spki))
}

// ── Signatures ──

fn sign(k: &Key, alg: Option<&str>, data: &[u8], padding: i64, salt: Option<usize>, p1363: bool, seed: &[u8]) -> std::result::Result<Vec<u8>, &'static str> {
    use signature::hazmat::RandomizedPrehashSigner;
    let mut rng = rng_of(seed);
    match (k.asym, k.curve) {
        ("rsa", _) => {
            let alg = alg.unwrap_or("sha256");
            let key = k.rsa_private().ok_or("decode")?;
            let hash = digest(alg, data).ok_or("digest")?;
            by_digest!(alg, D => {
                if padding == 6 {
                    let len = salt.unwrap_or(hash.len());
                    key.sign_with_rng(&mut rng, rsa::pss::Pss::<D>::new_with_salt(len), &hash).map_err(|_| "sign")
                } else {
                    key.sign_with_rng(&mut rng, rsa::Pkcs1v15Sign::new::<D>(), &hash).map_err(|_| "sign")
                }
            }, Err("digest"))
        }
        ("ec", Some(c)) => {
            let hash = digest(alg.unwrap_or("sha256"), data).ok_or("digest")?;
            if c == "prime256v1" {
                let sk = p256::ecdsa::SigningKey::from(p256::SecretKey::from_pkcs8_der(&k.der).map_err(|_| "decode")?);
                let sig: p256::ecdsa::Signature = sk.sign_prehash_with_rng(&mut rng, &hash).map_err(|_| "sign")?;
                Ok(if p1363 { sig.to_bytes().to_vec() } else { sig.to_der().as_bytes().to_vec() })
            } else {
                let sk = p384::ecdsa::SigningKey::from(p384::SecretKey::from_pkcs8_der(&k.der).map_err(|_| "decode")?);
                let sig: p384::ecdsa::Signature = sk.sign_prehash_with_rng(&mut rng, &hash).map_err(|_| "sign")?;
                Ok(if p1363 { sig.to_bytes().to_vec() } else { sig.to_der().as_bytes().to_vec() })
            }
        }
        ("ed25519", _) => {
            use ed25519_dalek::Signer;
            let sk = ed25519_dalek::SigningKey::from_bytes(&k.okp_private().ok_or("decode")?);
            Ok(sk.sign(data).to_bytes().to_vec())
        }
        _ => Err("operation not supported for this keytype"),
    }
}

fn verify(k: &Key, alg: Option<&str>, data: &[u8], sig: &[u8], padding: i64, salt: Option<usize>, p1363: bool) -> std::result::Result<bool, &'static str> {
    use signature::hazmat::PrehashVerifier;
    match (k.asym, k.curve) {
        ("rsa", _) => {
            let alg = alg.unwrap_or("sha256");
            let key = k.rsa_public().ok_or("decode")?;
            let hash = digest(alg, data).ok_or("digest")?;
            by_digest!(alg, D => {
                Ok(if padding == 6 {
                    let scheme = rsa::pss::Pss::<D> { blinded: false, digest: <D as sha2::digest::Digest>::new(), salt_len: salt };
                    key.verify(scheme, &hash, sig).is_ok()
                } else {
                    key.verify(rsa::Pkcs1v15Sign::new::<D>(), &hash, sig).is_ok()
                })
            }, Err("digest"))
        }
        ("ec", Some(c)) => {
            let hash = digest(alg.unwrap_or("sha256"), data).ok_or("digest")?;
            let pubk = k.spki().ok_or("decode")?;
            use pkcs8::DecodePublicKey;
            if c == "prime256v1" {
                let vk = p256::ecdsa::VerifyingKey::from_public_key_der(&pubk).map_err(|_| "decode")?;
                let sig = if p1363 { p256::ecdsa::Signature::from_slice(sig) } else { p256::ecdsa::Signature::from_der(sig) };
                Ok(sig.is_ok_and(|s| vk.verify_prehash(&hash, &s).is_ok()))
            } else {
                let vk = p384::ecdsa::VerifyingKey::from_public_key_der(&pubk).map_err(|_| "decode")?;
                let sig = if p1363 { p384::ecdsa::Signature::from_slice(sig) } else { p384::ecdsa::Signature::from_der(sig) };
                Ok(sig.is_ok_and(|s| vk.verify_prehash(&hash, &s).is_ok()))
            }
        }
        ("ed25519", _) => {
            let vk = ed25519_dalek::VerifyingKey::from_bytes(&k.okp_public().ok_or("decode")?).map_err(|_| "decode")?;
            let Ok(sig) = <[u8; 64]>::try_from(sig) else { return Ok(false) };
            Ok(vk.verify_strict(data, &ed25519_dalek::Signature::from_bytes(&sig)).is_ok())
        }
        _ => Err("operation not supported for this keytype"),
    }
}

// ── RSA encryption ──

fn rsa_crypt(k: &Key, encrypt: bool, private_op: bool, data: &[u8], padding: i64, oaep: &str, label: Option<Vec<u8>>, seed: &[u8]) -> std::result::Result<Vec<u8>, &'static str> {
    let mut rng = rng_of(seed);
    match (encrypt, private_op) {
        // publicEncrypt / RSA-OAEP's encrypt.
        (true, false) => {
            let key = k.rsa_public().ok_or("decode")?;
            match padding {
                1 => key.encrypt(&mut rng, rsa::Pkcs1v15Encrypt, data).map_err(|_| "data too large for key size"),
                4 => by_digest!(oaep, D => {
                    let p = match label { Some(l) if !l.is_empty() => rsa::Oaep::<D>::new_with_label(l), _ => rsa::Oaep::<D>::new() };
                    key.encrypt(&mut rng, p, data).map_err(|_| "data too large for key size")
                }, Err("digest")),
                _ => Err("unknown padding type"),
            }
        }
        // privateDecrypt / RSA-OAEP's decrypt.
        (false, true) => {
            let key = k.rsa_private().ok_or("decode")?;
            match padding {
                1 => key.decrypt(rsa::Pkcs1v15Encrypt, data).map_err(|_| "decryption failed"),
                4 => by_digest!(oaep, D => {
                    let p = match label { Some(l) if !l.is_empty() => rsa::Oaep::<D>::new_with_label(l), _ => rsa::Oaep::<D>::new() };
                    key.decrypt(p, data).map_err(|_| "oaep decoding error")
                }, Err("digest")),
                _ => Err("unknown padding type"),
            }
        }
        // privateEncrypt: PKCS#1 type 1 padding, the private operation.
        (true, true) => {
            let key = k.rsa_private().ok_or("decode")?;
            key.sign(rsa::Pkcs1v15Sign::new_unprefixed(), data).map_err(|_| "data too large for key size")
        }
        // publicDecrypt: the public operation, type 1 padding taken off.
        (false, false) => {
            use rsa::traits::PublicKeyParts;
            let key = k.rsa_public().ok_or("decode")?;
            let n = key.size();
            let c = rsa::BoxedUint::from_be_slice_vartime(data);
            let m = rsa::hazmat::rsa_encrypt(&key, &c).map_err(|_| "decryption failed")?;
            let mut em = m.to_be_bytes_trimmed_vartime().to_vec();
            while em.len() < n {
                em.insert(0, 0);
            }
            if em.len() < 11 || em[0] != 0 || em[1] != 1 {
                return Err("padding check failed");
            }
            let mut i = 2;
            while i < em.len() && em[i] == 0xff {
                i += 1;
            }
            if i >= em.len() || em[i] != 0 || i < 10 {
                return Err("padding check failed");
            }
            Ok(em[i + 1..].to_vec())
        }
    }
}

// ── Key agreement ──

fn ec_secret(curve: &str, private: &[u8], public: &[u8]) -> std::result::Result<Vec<u8>, &'static str> {
    match curve {
        "prime256v1" => {
            let sk = p256::SecretKey::from_slice(private).map_err(|_| "private")?;
            let pk = p256::PublicKey::from_sec1_bytes(public).map_err(|_| "public")?;
            Ok(p256::ecdh::diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine()).raw_secret_bytes().to_vec())
        }
        "secp384r1" => {
            let sk = p384::SecretKey::from_slice(private).map_err(|_| "private")?;
            let pk = p384::PublicKey::from_sec1_bytes(public).map_err(|_| "public")?;
            Ok(p384::ecdh::diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine()).raw_secret_bytes().to_vec())
        }
        _ => Err("curve"),
    }
}

fn ec_public_point(curve: &str, private: &[u8], compressed: bool) -> Option<Vec<u8>> {
    use p256::elliptic_curve::sec1::ToSec1Point;
    Some(match curve {
        "prime256v1" => p256::SecretKey::from_slice(private).ok()?.public_key().to_sec1_point(compressed).as_bytes().to_vec(),
        "secp384r1" => p384::SecretKey::from_slice(private).ok()?.public_key().to_sec1_point(compressed).as_bytes().to_vec(),
        _ => return None,
    })
}

fn ec_convert(curve: &str, point: &[u8], compressed: bool) -> Option<Vec<u8>> {
    use p256::elliptic_curve::sec1::ToSec1Point;
    Some(match curve {
        "prime256v1" => p256::PublicKey::from_sec1_bytes(point).ok()?.to_sec1_point(compressed).as_bytes().to_vec(),
        "secp384r1" => p384::PublicKey::from_sec1_bytes(point).ok()?.to_sec1_point(compressed).as_bytes().to_vec(),
        _ => return None,
    })
}

// ── Certificates ──

fn oid_name(oid: &str) -> Option<&'static str> {
    Some(match oid {
        "2.5.4.3" => "CN",
        "2.5.4.6" => "C",
        "2.5.4.7" => "L",
        "2.5.4.8" => "ST",
        "2.5.4.10" => "O",
        "2.5.4.11" => "OU",
        "2.5.4.5" => "serialNumber",
        "2.5.4.9" => "street",
        "2.5.4.12" => "title",
        "2.5.4.17" => "postalCode",
        "2.5.4.42" => "GN",
        "2.5.4.4" => "SN",
        "2.5.4.46" => "dnQualifier",
        "0.9.2342.19200300.100.1.25" => "DC",
        "0.9.2342.19200300.100.1.1" => "UID",
        "1.2.840.113549.1.9.1" => "emailAddress",
        _ => return None,
    })
}

fn name_text(name: &x509_cert::name::Name) -> String {
    let mut lines = Vec::new();
    for rdn in name.iter_rdn() {
        for atv in rdn.iter() {
            let oid = atv.oid.to_string();
            let key = oid_name(&oid).map(str::to_string).unwrap_or(oid);
            let v = &atv.value;
            let text = std::str::from_utf8(v.value()).unwrap_or("").to_string();
            lines.push(format!("{key}={text}"));
        }
    }
    lines.join("\n")
}

fn asn1_time(t: &x509_cert::time::Time) -> (String, f64) {
    let dt = t.to_date_time();
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let text = format!("{} {:>2} {:02}:{:02}:{:02} {} GMT", MONTHS[dt.month() as usize - 1], dt.day(), dt.hour(), dt.minutes(), dt.seconds(), dt.year());
    let secs = dt.unix_duration().as_secs_f64();
    (text, secs * 1000.0)
}

fn colon_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":")
}

fn x509(der: &[u8]) -> Option<Value> {
    use der::{Decode, Encode};
    let cert = x509_cert::Certificate::from_der(der).ok()?;
    let tbs = cert.tbs_certificate();
    let (from, from_ms) = asn1_time(&tbs.validity().not_before);
    let (to, to_ms) = asn1_time(&tbs.validity().not_after);
    let serial = tbs.serial_number().as_bytes().iter().map(|x| format!("{x:02X}")).collect::<String>();
    let spki = tbs.subject_public_key_info().to_der().ok()?;
    let mut san = Vec::new();
    let mut ca = false;
    let mut key_usage: Option<Vec<String>> = None;
    let mut info = Vec::new();
    if let Some(exts) = tbs.extensions() {
        for e in exts.iter() {
            let oid = e.extn_id.to_string();
            let raw = e.extn_value.as_bytes();
            match oid.as_str() {
                "2.5.29.17" => {
                    if let Ok(names) = x509_cert::ext::pkix::SubjectAltName::from_der(raw) {
                        for n in names.0.iter() {
                            san.push(general_name(n));
                        }
                    }
                }
                "2.5.29.19" => {
                    if let Ok(bc) = x509_cert::ext::pkix::BasicConstraints::from_der(raw) {
                        ca = bc.ca;
                    }
                }
                "2.5.29.37" => {
                    if let Ok(eku) = x509_cert::ext::pkix::ExtendedKeyUsage::from_der(raw) {
                        key_usage = Some(eku.0.iter().map(|o| o.to_string()).collect());
                    }
                }
                "1.3.6.1.5.5.7.1.1" => {
                    if let Ok(aia) = x509_cert::ext::pkix::AuthorityInfoAccessSyntax::from_der(raw) {
                        for ad in aia.0.iter() {
                            let method = match ad.access_method.to_string().as_str() {
                                "1.3.6.1.5.5.7.48.1" => "OCSP".to_string(),
                                "1.3.6.1.5.5.7.48.2" => "CA Issuers".to_string(),
                                o => o.to_string(),
                            };
                            info.push(format!("{method} - {}", general_name(&ad.access_location)));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let fp = |alg: &str| colon_hex(&digest(alg, der).unwrap_or_default());
    Some(obj(vec![
        ("subject", s(&name_text(tbs.subject()))),
        ("issuer", s(&name_text(tbs.issuer()))),
        ("subjectAltName", if san.is_empty() { Value::Undefined } else { s(&san.join(", ")) }),
        ("infoAccess", if info.is_empty() { Value::Undefined } else { s(&(info.join("\n") + "\n")) }),
        ("validFrom", s(&from)),
        ("validTo", s(&to)),
        ("validFromMs", Value::Float(from_ms)),
        ("validToMs", Value::Float(to_ms)),
        ("serialNumber", s(&serial)),
        ("fingerprint", s(&fp("sha1"))),
        ("fingerprint256", s(&fp("sha256"))),
        ("fingerprint512", s(&fp("sha512"))),
        ("keyUsage", key_usage.map_or(Value::Undefined, |k| Value::array(k.iter().map(|x| s(x)).collect()))),
        ("ca", Value::Bool(ca)),
        ("spki", u8a(spki)),
        ("selfIssued", Value::Bool(tbs.subject() == tbs.issuer())),
    ]))
}

fn general_name(n: &x509_cert::ext::pkix::name::GeneralName) -> String {
    use x509_cert::ext::pkix::name::GeneralName;
    match n {
        GeneralName::DnsName(d) => format!("DNS:{}", d.as_str()),
        GeneralName::Rfc822Name(e) => format!("email:{}", e.as_str()),
        GeneralName::UniformResourceIdentifier(u) => format!("URI:{}", u.as_str()),
        GeneralName::IpAddress(ip) => {
            let b = ip.as_bytes();
            if b.len() == 4 {
                format!("IP Address:{}.{}.{}.{}", b[0], b[1], b[2], b[3])
            } else {
                let groups: Vec<String> = b.chunks(2).map(|c| format!("{:X}", u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))).collect();
                format!("IP Address:{}", groups.join(":"))
            }
        }
        GeneralName::DirectoryName(d) => format!("DirName:{}", name_text(d).replace('\n', "/")),
        _ => "othername:<unsupported>".to_string(),
    }
}

/// Whether `der` (a certificate) is signed by the key `issuer_spki`.
fn x509_verify(der: &[u8], issuer_spki: &[u8]) -> Option<bool> {
    use der::{Decode, Encode};
    let cert = x509_cert::Certificate::from_der(der).ok()?;
    let tbs = cert.tbs_certificate().to_der().ok()?;
    let sig = cert.signature().raw_bytes();
    let k = Key::public(issuer_spki.to_vec())?;
    let (alg, p1363) = match cert.signature_algorithm().oid.to_string().as_str() {
        "1.2.840.113549.1.1.5" => ("sha1", false),
        "1.2.840.113549.1.1.11" => ("sha256", false),
        "1.2.840.113549.1.1.12" => ("sha384", false),
        "1.2.840.113549.1.1.13" => ("sha512", false),
        "1.2.840.10045.4.3.2" => ("sha256", false),
        "1.2.840.10045.4.3.3" => ("sha384", false),
        "1.3.101.112" => ("", false),
        _ => return Some(false),
    };
    verify(&k, if alg.is_empty() { None } else { Some(alg) }, &tbs, sig, 1, None, p1363).ok()
}

impl Vm {
    /// `__crypto(op, ...args)`.
    pub(crate) fn crypto_call(&mut self, args: &[Value]) -> Result<Value> {
        let op = args.first().map(Value::to_js_string).unwrap_or_default();
        let arg = |i: usize| args.get(i + 1).cloned().unwrap_or_default();
        let b = |i: usize| bytes_of(&arg(i)).unwrap_or_default();
        let ob = |i: usize| bytes_of(&arg(i));
        let st = |i: usize| match arg(i) {
            Value::Undefined | Value::Null => String::new(),
            v => v.to_js_string(),
        };
        let n = |i: usize| arg(i).to_number();
        self.tracker.check_time(&self.limits)?;
        let total: usize = args.iter().map(|a| bytes_of(a).map_or(0, |x| x.len())).sum();
        self.tracker.check_alloc_request(total.saturating_mul(2), &self.limits)?;
        let key_of = |i: usize, private: bool| -> Option<Key> { if private { Key::private(b(i)) } else { Key::public(b(i)) } };
        Ok(match op.as_str() {
            // AES: ECB and CBC on whole blocks (no padding: the host's),
            // CTR and GCM's keystream from a byte offset, GCM's tag.
            "aes_ecb" | "aes_cbc" => {
                let Some(aes) = Aes::new(&b(0)) else { return Ok(fail("key")) };
                let (iv, data, enc) = if op == "aes_cbc" { (b(1), b(2), arg(3).is_truthy()) } else { (vec![0; 16], b(1), arg(2).is_truthy()) };
                if data.len() % 16 != 0 || iv.len() != 16 {
                    return Ok(fail("length"));
                }
                let mut prev = block(&iv);
                let mut out = Vec::with_capacity(data.len());
                for c in data.chunks(16) {
                    let mut x = block(c);
                    if enc {
                        if op == "aes_cbc" {
                            for k in 0..16 {
                                x[k] ^= prev[k];
                            }
                        }
                        aes.enc(&mut x);
                        prev = x;
                    } else {
                        aes.dec(&mut x);
                        if op == "aes_cbc" {
                            for k in 0..16 {
                                x[k] ^= prev[k];
                            }
                        }
                        prev = block(c);
                    }
                    out.extend_from_slice(&x);
                }
                u8a(out)
            }
            "aes_ctr" => {
                let Some(aes) = Aes::new(&b(0)) else { return Ok(fail("key")) };
                let iv = b(1);
                if iv.len() != 16 {
                    return Ok(fail("iv"));
                }
                u8a(ctr(&aes, block(&iv), 128, n(2) as usize, &b(3)))
            }
            "gcm_ctr" => {
                let Some(aes) = Aes::new(&b(0)) else { return Ok(fail("key")) };
                let (j0, _) = gcm_j0(&aes, &b(1));
                u8a(ctr(&aes, inc32(j0), 32, n(2) as usize, &b(3)))
            }
            "gcm_tag" => {
                let Some(aes) = Aes::new(&b(0)) else { return Ok(fail("key")) };
                let (j0, h) = gcm_j0(&aes, &b(1));
                let (aad, ct) = (b(2), b(3));
                let mut lens = [0u8; 16];
                lens[..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
                lens[8..].copy_from_slice(&((ct.len() as u64) * 8).to_be_bytes());
                let sh = ghash(h, &[&aad, &ct, &lens]);
                let mut e = j0;
                aes.enc(&mut e);
                let tag = (u128::from_be_bytes(e) ^ sh).to_be_bytes();
                let len = (n(4) as usize).clamp(1, 16);
                u8a(tag[..len].to_vec())
            }
            // ChaCha20 (counter 1 on, a byte offset into it) and Poly1305's
            // tag of the AEAD (encrypting: of the plaintext; decrypting:
            // whether the tag holds).
            "chacha_xor" => {
                use chacha20::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
                let (key, nonce) = (b(0), b(1));
                if key.len() != 32 || nonce.len() != 12 {
                    return Ok(fail("key"));
                }
                let mut c = chacha20::ChaCha20::new_from_slices(&key, &nonce).map_err(|_| bad(&op, "key"))?;
                c.seek(64u64 + n(2) as u64);
                let mut data = b(3);
                c.apply_keystream(&mut data);
                u8a(data)
            }
            "chacha_seal" => {
                use chacha20poly1305::aead::{AeadInOut, KeyInit as _};
                let c = chacha20poly1305::ChaCha20Poly1305::new_from_slice(&b(0)).map_err(|_| bad(&op, "key"))?;
                let nonce = b(1);
                if nonce.len() != 12 {
                    return Ok(fail("iv"));
                }
                let mut data = b(3);
                let tag = c.encrypt_inout_detached(nonce.as_slice().try_into().map_err(|_| bad(&op, "iv"))?, &b(2), data.as_mut_slice().into()).map_err(|_| bad(&op, "seal"))?;
                u8a(tag.to_vec())
            }
            "chacha_open" => {
                use chacha20poly1305::aead::{AeadInOut, KeyInit as _};
                let c = chacha20poly1305::ChaCha20Poly1305::new_from_slice(&b(0)).map_err(|_| bad(&op, "key"))?;
                let nonce = b(1);
                let tag = b(4);
                if nonce.len() != 12 || tag.len() != 16 {
                    return Ok(Value::Bool(false));
                }
                let mut data = b(3);
                Value::Bool(c.decrypt_inout_detached(nonce.as_slice().try_into().map_err(|_| bad(&op, "iv"))?, &b(2), data.as_mut_slice().into(), tag.as_slice().try_into().map_err(|_| bad(&op, "tag"))?).is_ok())
            }
            // Keys: parsed (`{ asym, curve, private, der }`), exported,
            // their JWK and details, made.
            "key_parse" => match parse_key(st(0) == "private", &st(1), &st(2), &b(3), ob(4).as_deref()) {
                Ok(k) => obj(vec![("asym", s(k.asym)), ("curve", k.curve.map_or(Value::Undefined, s)), ("private", Value::Bool(k.private)), ("der", u8a(k.der))]),
                Err(e) => fail(e),
            },
            "key_public" => match key_of(0, true).and_then(|k| k.spki()) {
                Some(d) => u8a(d),
                None => fail("decode"),
            },
            "key_export" => match key_of(0, arg(1).is_truthy()).and_then(|k| export(&k, &st(2), &st(3), ob(4).map(|_| "").or(if st(4).is_empty() { None } else { Some("") }), ob(5).as_deref(), &b(6))) {
                Some(v) => v,
                None => fail("export"),
            },
            "key_jwk" => match key_of(0, arg(1).is_truthy()).and_then(|k| jwk_of(&k)) {
                Some(j) => s(&j),
                None => fail("jwk"),
            },
            "key_details" => match key_of(0, arg(1).is_truthy()) {
                Some(k) => details(&k),
                None => fail("decode"),
            },
            "key_raw" => match key_of(0, arg(1).is_truthy()) {
                Some(k) => match (k.asym, k.curve) {
                    ("ed25519" | "x25519", _) => match if k.private { k.okp_private() } else { k.okp_public() } {
                        Some(r) => u8a(r.to_vec()),
                        None => fail("decode"),
                    },
                    ("ec", Some(c)) => match ec_points(&k, c) {
                        Some((_, pt, d)) => u8a(if k.private { d.unwrap_or_default() } else if arg(2).is_truthy() { ec_convert(c, &pt, true).unwrap_or_default() } else { pt }),
                        None => fail("decode"),
                    },
                    _ => fail("type"),
                },
                None => fail("decode"),
            },
            "key_from_raw" => {
                use pkcs8::{EncodePrivateKey, EncodePublicKey};
                let (asym, curve, raw, private) = (st(0), st(1), b(2), arg(3).is_truthy());
                let der = match (asym.as_str(), curve.as_str(), private) {
                    ("ed25519", _, true) => Some(x_pkcs8(0x70, &raw)),
                    ("ed25519", _, false) => Some(x_spki(0x70, &raw)),
                    ("x25519", _, true) => Some(x_pkcs8(0x6e, &raw)),
                    ("x25519", _, false) => Some(x_spki(0x6e, &raw)),
                    ("ec", "prime256v1", true) => p256::SecretKey::from_slice(&raw).ok().and_then(|k| k.to_pkcs8_der().ok()).map(|d| d.as_bytes().to_vec()),
                    ("ec", "prime256v1", false) => p256::PublicKey::from_sec1_bytes(&raw).ok().and_then(|k| k.to_public_key_der().ok()).map(|d| d.as_bytes().to_vec()),
                    ("ec", "secp384r1", true) => p384::SecretKey::from_slice(&raw).ok().and_then(|k| k.to_pkcs8_der().ok()).map(|d| d.as_bytes().to_vec()),
                    ("ec", "secp384r1", false) => p384::PublicKey::from_sec1_bytes(&raw).ok().and_then(|k| k.to_public_key_der().ok()).map(|d| d.as_bytes().to_vec()),
                    _ => None,
                };
                match der {
                    Some(d) => u8a(d),
                    None => fail("decode"),
                }
            }
            "keygen" => match keygen(&st(0), &arg(1), &b(2)) {
                Some((private, public)) => Value::array(vec![u8a(private), u8a(public)]),
                None => fail("keygen"),
            },
            // Signatures: `sign(der, digest, data, padding, saltLength,
            // p1363, seed)` with a private key (PKCS#8), `verify(der,
            // private?, digest, data, signature, padding, saltLength, p1363)`.
            "sign" => {
                let Some(k) = key_of(0, true) else { return Ok(fail("decode")) };
                let alg = st(1);
                let salt = match arg(4) {
                    Value::Undefined | Value::Null => None,
                    v => Some(v.to_number().max(0.0) as usize),
                };
                match sign(&k, if alg.is_empty() { None } else { Some(&alg) }, &b(2), n(3) as i64, salt, arg(5).is_truthy(), &b(6)) {
                    Ok(sig) => u8a(sig),
                    Err(e) => fail(e),
                }
            }
            "verify" => {
                let Some(k) = key_of(0, arg(1).is_truthy()) else { return Ok(fail("decode")) };
                let alg = st(2);
                let salt = match arg(6) {
                    Value::Undefined | Value::Null => None,
                    v => Some(v.to_number().max(0.0) as usize),
                };
                match verify(&k, if alg.is_empty() { None } else { Some(&alg) }, &b(3), &b(4), n(5) as i64, salt, arg(7).is_truthy()) {
                    Ok(ok) => Value::Bool(ok),
                    Err(e) => fail(e),
                }
            }
            // RSA's encryption: `rsa(der, private?, encrypt?, data, padding,
            // oaepHash, label, seed)`.
            "rsa" => {
                let private = arg(1).is_truthy();
                let Some(k) = key_of(0, private).filter(|k| k.asym == "rsa") else { return Ok(fail("decode")) };
                let oaep = st(5);
                match rsa_crypt(&k, arg(2).is_truthy(), private, &b(3), n(4) as i64, if oaep.is_empty() { "sha1" } else { &oaep }, ob(6), &b(7)) {
                    Ok(out) => u8a(out),
                    Err(e) => fail(e),
                }
            }
            // ECDH: a key pair of a curve's (private scalar, public point),
            // a point of a scalar, the shared secret, a point converted.
            "ecdh_gen" => {
                let curve = st(0);
                let mut rng = rng_of(&b(1));
                let d = match curve.as_str() {
                    "prime256v1" => <p256::SecretKey as rsa::Generate>::generate_from_rng(&mut rng).to_bytes().to_vec(),
                    "secp384r1" => <p384::SecretKey as rsa::Generate>::generate_from_rng(&mut rng).to_bytes().to_vec(),
                    _ => return Ok(fail("curve")),
                };
                let p = ec_public_point(&curve, &d, false).unwrap_or_default();
                Value::array(vec![u8a(d), u8a(p)])
            }
            "ecdh_public" => match ec_public_point(&st(0), &b(1), arg(2).is_truthy()) {
                Some(p) => u8a(p),
                None => fail("private"),
            },
            "ecdh_secret" => match ec_secret(&st(0), &b(1), &b(2)) {
                Ok(x) => u8a(x),
                Err(e) => fail(e),
            },
            "ecdh_convert" => match ec_convert(&st(0), &b(1), arg(2).is_truthy()) {
                Some(p) => u8a(p),
                None => fail("public"),
            },
            // `diffieHellman({ privateKey, publicKey })` (EC, X25519).
            "dh" => {
                let (Some(sk), Some(pk)) = (key_of(0, true), key_of(1, false)) else { return Ok(fail("decode")) };
                if sk.asym != pk.asym || sk.curve != pk.curve {
                    return Ok(fail("mismatch"));
                }
                match (sk.asym, sk.curve) {
                    ("x25519", _) => {
                        let (Some(s), Some(p)) = (sk.okp_private(), pk.okp_public()) else { return Ok(fail("decode")) };
                        u8a(x25519_dalek::StaticSecret::from(s).diffie_hellman(&x25519_dalek::PublicKey::from(p)).to_bytes().to_vec())
                    }
                    ("ec", Some(c)) => {
                        let (Some((_, _, Some(d))), Some((_, pt, _))) = (ec_points(&sk, c), ec_points(&pk, c)) else { return Ok(fail("decode")) };
                        match ec_secret(c, &d, &pt) {
                            Ok(x) => u8a(x),
                            Err(e) => fail(e),
                        }
                    }
                    _ => fail("operation not supported for this keytype"),
                }
            }
            // Key derivation: PBKDF2, HKDF, scrypt.
            "pbkdf2" => {
                let (alg, pass, salt, iter, len) = (st(0), b(1), b(2), n(3) as u32, n(4) as usize);
                let mut out = vec![0u8; len];
                let ok = by_digest!(alg.as_str(), D => pbkdf2::pbkdf2::<hmac::Hmac<D>>(&pass, &salt, iter.max(1), &mut out).is_ok(), false);
                if ok { u8a(out) } else { fail("digest") }
            }
            "hkdf" => {
                let (alg, ikm, salt, info, len) = (st(0), b(1), b(2), b(3), n(4) as usize);
                let mut out = vec![0u8; len];
                let ok = by_digest!(alg.as_str(), D => hkdf::Hkdf::<D>::new(Some(&salt), &ikm).expand(&info, &mut out).is_ok(), false);
                if ok { u8a(out) } else { fail("length") }
            }
            "scrypt" => {
                let (pass, salt, cost, r, p, len) = (b(0), b(1), n(2) as u64, n(3) as u32, n(4) as u32, n(5) as usize);
                if cost < 2 || !cost.is_power_of_two() {
                    return Ok(fail("param"));
                }
                let Ok(params) = scrypt::Params::new(cost.trailing_zeros() as u8, r, p) else { return Ok(fail("param")) };
                let mut out = vec![0u8; len];
                match scrypt::scrypt(&pass, &salt, &params, &mut out) {
                    Ok(()) => u8a(out),
                    Err(_) => fail("param"),
                }
            }
            "hmac" => match hmac(&st(0), &b(1), &b(2)) {
                Some(m) => u8a(m),
                None => fail("digest"),
            },
            // Certificates: parsed (DER, or PEM text), verified.
            "x509" => {
                let raw = b(0);
                let der = if raw.starts_with(b"-----BEGIN") { std::str::from_utf8(&raw).ok().and_then(pem_rfc7468_decode).map(|(_, d)| d).unwrap_or_default() } else { raw };
                match x509(&der) {
                    Some(Value::Object(o)) => {
                        o.borrow_mut().insert(Arc::from("raw"), u8a(der));
                        Value::Object(o)
                    }
                    _ => fail("decode"),
                }
            }
            "x509_verify" => Value::Bool(x509_verify(&b(0), &b(1)).unwrap_or(false)),
            "pem" => s(&pem(&st(0), &b(1))),
            _ => return Err(bad(&op, "no such operation")),
        })
    }
}
