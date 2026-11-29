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

use super::ffc;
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
// (0034)
const OID_RSA_PSS: &str = "1.2.840.113549.1.1.10";
const OID_ED448: &str = "1.3.101.113";
const OID_X448: &str = "1.3.101.111";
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
        // (0034)
        OID_RSA_PSS => ("rsa-pss", None),
        ffc::OID_DSA => ("dsa", None),
        ffc::OID_DH => ("dh", None),
        OID_ED448 => ("ed448", None),
        OID_X448 => ("x448", None),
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
    /// (0034) Of an rsa-pss key too, and of fewer than 1024 bits (node's 512).
    fn rsa_private(&self) -> Option<rsa::PrivateKey> {
        use pkcs1::DecodeRsaPrivateKey;
        let (_, _, inner) = ffc::pkcs8_split(&self.der)?;
        rsa::PrivateKey::from_pkcs1_der(inner).ok()
    }
    fn rsa_public(&self) -> Option<rsa::PublicKey> {
        if self.private {
            return self.rsa_private().map(|k| k.to_public_key());
        }
        let (_, _, raw) = ffc::spki_split(&self.der)?;
        rsa_public_pkcs1(raw)
    }
    /// (0034) An rsa-pss key's restrictions (`None`: none; an rsa key's too).
    fn pss(&self) -> Option<Pss> {
        if self.asym != "rsa-pss" {
            return None;
        }
        let params = if self.private { ffc::pkcs8_split(&self.der)?.1 } else { ffc::spki_split(&self.der)?.1 };
        Pss::parse(params?)
    }
    /// The raw private key bytes of an Ed25519/X25519 (32), Ed448 (57) or
    /// X448 (56) key.
    fn okp_private_bytes(&self) -> Option<Vec<u8>> {
        let (_, _, inner) = pkcs8_parts(&self.der)?;
        let n = okp_len(self.asym)?;
        // An OCTET STRING of its length.
        if inner.len() == n + 2 && inner[0] == 0x04 && inner[1] as usize == n {
            return Some(inner[2..].to_vec());
        }
        None
    }
    fn okp_public_bytes(&self) -> Option<Vec<u8>> {
        if self.private {
            let k = self.okp_private_bytes()?;
            return okp_public_of(self.asym, &k);
        }
        let (_, _, raw) = spki_parts(&self.der)?;
        (raw.len() == okp_len(self.asym)?).then_some(raw)
    }
    fn okp_private(&self) -> Option<[u8; 32]> {
        self.okp_private_bytes()?.try_into().ok()
    }
    fn okp_public(&self) -> Option<[u8; 32]> {
        self.okp_public_bytes()?.try_into().ok()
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
            // (0034)
            ("ed448" | "x448", _) => okp_spki(self.asym, &self.okp_public_bytes()?),
            ("rsa-pss", _) => {
                use pkcs1::EncodeRsaPublicKey;
                let (_, params, _) = ffc::pkcs8_split(&self.der)?;
                let alg = pss_alg(params);
                ffc::spki_of(&alg, self.rsa_public()?.to_pkcs1_der().ok()?.as_bytes())
            }
            ("dsa", _) => ffc::Dsa::from_pkcs8(&self.der)?.public().spki(),
            ("dh", _) => ffc::Dh::from_pkcs8(&self.der)?.public().spki(),
            _ => return None,
        })
    }
}

// ── (0034) Keys of node's other kinds ──

/// An RSA public key of PKCS#1 DER, of any size (node takes 512 bits).
fn rsa_public_pkcs1(der: &[u8]) -> Option<rsa::PublicKey> {
    let mut d = ffc::Der(ffc::Der(der).expect(0x30)?);
    let (n, e) = (d.expect(0x02)?, d.expect(0x02)?);
    rsa_public_ne(n, e)
}

fn rsa_public_ne(n: &[u8], e: &[u8]) -> Option<rsa::PublicKey> {
    let strip = |b: &[u8]| b.iter().copied().skip_while(|x| *x == 0).collect::<Vec<u8>>();
    let (n, e) = (strip(n), strip(e));
    if n.is_empty() || e.is_empty() || n[n.len() - 1] & 1 == 0 || e[e.len() - 1] & 1 == 0 {
        return None;
    }
    let bits = (n.len() * 8) as u32;
    let n = rsa::BoxedUint::from_be_slice(&n, bits).ok()?;
    let e = rsa::BoxedUint::from_be_slice(&e, (e.len() * 8) as u32).ok()?;
    Some(rsa::PublicKey::new_unchecked(n, e))
}

/// The length of an Ed25519/X25519/Ed448/X448 key's raw bytes.
fn okp_len(asym: &str) -> Option<usize> {
    Some(match asym {
        "ed25519" | "x25519" => 32,
        "ed448" => 57,
        "x448" => 56,
        _ => return None,
    })
}

fn okp_oid(asym: &str) -> &'static str {
    match asym {
        "ed25519" => OID_ED25519,
        "x25519" => OID_X25519,
        "ed448" => OID_ED448,
        _ => OID_X448,
    }
}

fn okp_pkcs8(asym: &str, k: &[u8]) -> Vec<u8> {
    ffc::pkcs8_of(&ffc::seq(&[ffc::oid(okp_oid(asym))]), &ffc::tlv(0x04, k))
}

fn okp_spki(asym: &str, k: &[u8]) -> Vec<u8> {
    ffc::spki_of(&ffc::seq(&[ffc::oid(okp_oid(asym))]), k)
}

fn okp_public_of(asym: &str, k: &[u8]) -> Option<Vec<u8>> {
    Some(match asym {
        "ed25519" => ed25519_dalek::SigningKey::from_bytes(&k.try_into().ok()?).verifying_key().to_bytes().to_vec(),
        "x25519" => x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(<[u8; 32]>::try_from(k).ok()?)).to_bytes().to_vec(),
        "ed448" => ed448_goldilocks::SigningKey::try_from(k).ok()?.verifying_key().to_bytes().to_vec(),
        "x448" => x448::x448(k.try_into().ok()?, x448::X448_BASEPOINT_BYTES)?.to_vec(),
        _ => return None,
    })
}

/// An rsa-pss key's RSASSA-PSS-params: its digest, MGF1's and the least salt.
#[derive(Clone)]
struct Pss {
    hash: &'static str,
    mgf1: &'static str,
    salt: usize,
}

const HASH_OIDS: [(&str, &str); 8] = [
    ("sha1", "1.3.14.3.2.26"),
    ("sha224", "2.16.840.1.101.3.4.2.4"),
    ("sha256", "2.16.840.1.101.3.4.2.1"),
    ("sha384", "2.16.840.1.101.3.4.2.2"),
    ("sha512", "2.16.840.1.101.3.4.2.3"),
    ("sha512-224", "2.16.840.1.101.3.4.2.5"),
    ("sha512-256", "2.16.840.1.101.3.4.2.6"),
    ("md5", "1.2.840.113549.2.5"),
];
const OID_MGF1: &str = "1.2.840.113549.1.1.8";

fn hash_of_oid(o: &str) -> Option<&'static str> {
    HASH_OIDS.iter().find(|(_, x)| *x == o).map(|(n, _)| *n)
}

/// A digest's name as node's options give it (`sha512-256`, `SHA256`, …).
fn hash_name(n: &str) -> Option<&'static str> {
    let n = n.to_ascii_lowercase().replace('_', "-");
    let n = match n.as_str() {
        "sha-1" => "sha1",
        "sha-224" => "sha224",
        "sha-256" => "sha256",
        "sha-384" => "sha384",
        "sha-512" => "sha512",
        "sha512/224" | "sha-512/224" => "sha512-224",
        "sha512/256" | "sha-512/256" => "sha512-256",
        x => x,
    }
    .to_string();
    HASH_OIDS.iter().find(|(x, _)| *x == n).map(|(x, _)| *x)
}

impl Pss {
    fn parse(der: &[u8]) -> Option<Pss> {
        let mut outer = ffc::Der(der);
        let mut d = ffc::Der(outer.expect(0x30)?);
        let mut p = Pss { hash: "sha1", mgf1: "sha1", salt: 20 };
        let alg = |c: &[u8]| -> Option<&'static str> {
            let mut a = ffc::Der(ffc::Der(c).expect(0x30)?);
            hash_of_oid(&ffc::oid_text(a.expect(0x06)?))
        };
        while let Some((tag, c, _)) = d.next() {
            match tag {
                0xa0 => p.hash = alg(c)?,
                0xa1 => {
                    let mut m = ffc::Der(ffc::Der(c).expect(0x30)?);
                    if ffc::oid_text(m.expect(0x06)?) != OID_MGF1 {
                        return None;
                    }
                    let (_, _, whole) = m.next()?;
                    p.mgf1 = alg(whole)?;
                }
                0xa2 => p.salt = ffc::Der(c).uint()?.to_u64_digits().first().copied().unwrap_or(0) as usize,
                _ => {}
            }
        }
        Some(p)
    }
    /// Its DER (what is the default left out, as OpenSSL writes it).
    fn der(&self) -> Vec<u8> {
        let alg = |h: &str| ffc::seq(&[ffc::oid(HASH_OIDS.iter().find(|(n, _)| *n == h).map_or("1.3.14.3.2.26", |(_, o)| o)), vec![0x05, 0x00]]);
        let mut parts = Vec::new();
        if self.hash != "sha1" {
            parts.push(ffc::tlv(0xa0, &alg(self.hash)));
        }
        if self.mgf1 != "sha1" {
            parts.push(ffc::tlv(0xa1, &ffc::seq(&[ffc::oid(OID_MGF1), alg(self.mgf1)])));
        }
        if self.salt != 20 {
            parts.push(ffc::tlv(0xa2, &ffc::small_int(self.salt as u64)));
        }
        ffc::seq(&parts)
    }
}

/// An rsa-pss key's AlgorithmIdentifier (its parameters as given, if any).
fn pss_alg(params: Option<&[u8]>) -> Vec<u8> {
    let mut parts = vec![ffc::oid(OID_RSA_PSS)];
    if let Some(p) = params {
        parts.push(p.to_vec());
    }
    ffc::seq(&parts)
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
                // (0034) A DER private key of no type said: PKCS#8, or OpenSSL's DSA form.
                "" if want_private && pkcs8::PrivateKeyInfoRef::from_der(data).is_err() && ffc::Dsa::from_traditional(data).is_some() => "DSA PRIVATE KEY".to_string(),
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
            use pkcs8::EncodePublicKey;
            let k = rsa_public_pkcs1(&der).ok_or("decode")?;
            Key { asym: "rsa", curve: None, private: false, der: k.to_public_key_der().map_err(|_| "decode")?.as_bytes().to_vec() }
        }
        // (0034) OpenSSL's own form of a DSA key.
        "DSA PRIVATE KEY" => Key { asym: "dsa", curve: None, private: true, der: ffc::Dsa::from_traditional(&der).and_then(|k| k.pkcs8()).ok_or("decode")? },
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
        (a @ ("ed25519" | "x25519" | "ed448" | "x448"), _) => {
            m.push(("crv".into(), match a { "ed25519" => "Ed25519", "x25519" => "X25519", "ed448" => "Ed448", _ => "X448" }.into()));
            if k.private {
                m.push(("d".into(), b64url(&k.okp_private_bytes()?)));
            }
            m.push(("x".into(), b64url(&k.okp_public_bytes()?)));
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
                // (0034) Of any size.
                let k = rsa_public_ne(&bytes("n")?, &bytes("e")?).ok_or("jwk")?;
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
            let asym = match crv.as_str() {
                "Ed25519" => "ed25519",
                "X25519" => "x25519",
                "Ed448" => "ed448",
                "X448" => "x448",
                _ => return Err("curve"),
            };
            let n = okp_len(asym).ok_or("curve")?;
            if private {
                let d = bytes("d")?;
                if d.len() != n {
                    return Err("jwk");
                }
                Key { asym, curve: None, private: true, der: okp_pkcs8(asym, &d) }
            } else {
                let x = bytes("x")?;
                if x.len() != n {
                    return Err("jwk");
                }
                Key { asym, curve: None, private: false, der: okp_spki(asym, &x) }
            }
        }
        _ => return Err("jwk"),
    })
}

fn details(k: &Key) -> Value {
    match (k.asym, k.curve) {
        ("rsa" | "rsa-pss", _) => {
            use rsa::traits::PublicKeyParts;
            let Some(p) = k.rsa_public() else { return obj(vec![]) };
            let e = p.e().to_be_bytes_trimmed_vartime().to_vec();
            let mut d = vec![("modulusLength", Value::Int(p.n().bit_width() as i64)), ("publicExponent", u8a(e))];
            // (0034) An rsa-pss key's restrictions.
            if let Some(pss) = k.pss() {
                d.extend([("hashAlgorithm", s(pss.hash)), ("mgf1HashAlgorithm", s(pss.mgf1)), ("saltLength", Value::Int(pss.salt as i64))]);
            }
            obj(d)
        }
        ("dsa", _) => {
            let d = if k.private { ffc::Dsa::from_pkcs8(&k.der) } else { ffc::Dsa::from_spki(&k.der) };
            let Some(d) = d else { return obj(vec![]) };
            obj(vec![("modulusLength", Value::Int(d.p.bits() as i64)), ("divisorLength", Value::Int(d.q.bits() as i64))])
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

/// A key pair (`Err` OpenSSL's reason): its PKCS#8 and SPKI.
fn keygen(asym: &str, opts: &Value, seed: &[u8]) -> std::result::Result<(Vec<u8>, Vec<u8>), &'static str> {
    let r = keygen_of(asym, opts, seed)?;
    let spki = r.spki().ok_or("keygen")?;
    Ok((r.der, spki))
}

fn keygen_of(asym: &str, opts: &Value, seed: &[u8]) -> std::result::Result<Key, &'static str> {
    use pkcs8::EncodePrivateKey;
    let get = |k: &str| match opts {
        Value::Object(o) => o.borrow().get(k).cloned().unwrap_or_default(),
        _ => Value::Undefined,
    };
    let mut rng = rng_of(seed);
    let fail = "keygen";
    Ok(match asym {
        "rsa" | "rsa-pss" => {
            let bits = get("modulusLength").to_number() as usize;
            // (0034) OpenSSL's least, not the rsa crate's 1024.
            if bits < 512 {
                return Err("key size too small");
            }
            let e = match get("publicExponent") {
                Value::Undefined => 65537u64,
                v => v.to_number() as u64,
            };
            let key = rsa::PrivateKey::new_with_exp_unchecked(&mut rng, bits, rsa::BoxedUint::from(e)).map_err(|_| fail)?;
            if asym == "rsa-pss" {
                use pkcs1::EncodeRsaPrivateKey;
                // Its restrictions, if any were asked for (OpenSSL's defaults
                // for the others: MGF1 of the digest, a salt of its length).
                let name = |k: &str| match get(k) {
                    Value::String(n) => hash_name(&n).ok_or("invalid digest").map(Some),
                    _ => Ok(None),
                };
                let (hash, mgf1) = (name("hashAlgorithm")?, name("mgf1HashAlgorithm")?);
                let salt = match get("saltLength") {
                    Value::Undefined | Value::Null => None,
                    v => Some(v.to_number() as usize),
                };
                let params = (hash.is_some() || mgf1.is_some() || salt.is_some()).then(|| {
                    let h = hash.unwrap_or("sha1");
                    let len = digest(h, b"").map_or(20, |d| d.len());
                    Pss { hash: h, mgf1: mgf1.unwrap_or(h), salt: salt.unwrap_or(len) }.der()
                });
                let pkcs1 = key.to_pkcs1_der().map_err(|_| fail)?;
                Key { asym: "rsa-pss", curve: None, private: true, der: ffc::pkcs8_of(&pss_alg(params.as_deref()), pkcs1.as_bytes()) }
            } else {
                Key { asym: "rsa", curve: None, private: true, der: key.to_pkcs8_der().map_err(|_| fail)?.as_bytes().to_vec() }
            }
        }
        // (0034) DSA: an `l`-bit prime (`modulusLength`), an `n`-bit one (`divisorLength`, 224 if none).
        "dsa" => {
            let l = get("modulusLength").to_number() as u64;
            let n = match get("divisorLength") {
                Value::Undefined | Value::Null => 224,
                v => v.to_number() as u64,
            };
            let mut r = ffc::Rng::from_seed(rng_seed(seed));
            let k = ffc::dsa_keygen(l, n, &mut r)?;
            Key { asym: "dsa", curve: None, private: true, der: k.pkcs8().ok_or(fail)? }
        }
        // (0034) DH: of a group (`group`), a prime (`prime`, `generator`) or a new one (`primeLength`).
        "dh" => {
            let mut r = ffc::Rng::from_seed(rng_seed(seed));
            let g = match get("generator") {
                Value::Undefined | Value::Null => 2u64,
                v => v.to_number() as u64,
            };
            let (p, len) = match (get("group"), get("prime")) {
                (Value::String(name), _) => {
                    let (p, below) = ffc::group(&name).ok_or("unknown group")?;
                    let len = below.map_or(ffc::PrivLen::Exactly(p.bits() - 2), ffc::PrivLen::Below);
                    (p, len)
                }
                (_, prime @ Value::Object(_)) => {
                    let p = num_bigint::BigUint::from_bytes_be(&bytes_of(&prime).unwrap_or_default());
                    let len = ffc::known(&p).map_or(ffc::PrivLen::Exactly(p.bits().saturating_sub(2).max(1)), ffc::PrivLen::Below);
                    (p, len)
                }
                _ => {
                    let bits = get("primeLength").to_number() as u64;
                    if bits < 512 {
                        return Err("modulus too small");
                    }
                    (ffc::safe_prime(bits, g, &mut r), ffc::PrivLen::Exactly(ffc::made_len(bits)))
                }
            };
            if p.bits() < 512 {
                return Err("modulus too small");
            }
            let k = ffc::dh_keygen(p, num_bigint::BigUint::from(g), len, &mut r);
            Key { asym: "dh", curve: None, private: true, der: k.pkcs8().ok_or(fail)? }
        }
        "ed448" | "x448" => {
            let mut k = vec![0u8; okp_len(asym).unwrap_or(56)];
            rand_core::Rng::fill_bytes(&mut rng, &mut k);
            Key { asym: if asym == "ed448" { "ed448" } else { "x448" }, curve: None, private: true, der: okp_pkcs8(asym, &k) }
        }
        "ec" => match get("namedCurve").to_js_string().as_str() {
            "prime256v1" | "P-256" => Key { asym: "ec", curve: Some("prime256v1"), private: true, der: <p256::SecretKey as rsa::Generate>::generate_from_rng(&mut rng).to_pkcs8_der().map_err(|_| fail)?.as_bytes().to_vec() },
            "secp384r1" | "P-384" => Key { asym: "ec", curve: Some("secp384r1"), private: true, der: <p384::SecretKey as rsa::Generate>::generate_from_rng(&mut rng).to_pkcs8_der().map_err(|_| fail)?.as_bytes().to_vec() },
            _ => return Err(fail),
        },
        "ed25519" | "x25519" => {
            let mut k = [0u8; 32];
            rand_core::Rng::fill_bytes(&mut rng, &mut k);
            Key { asym: if asym == "ed25519" { "ed25519" } else { "x25519" }, curve: None, private: true, der: x_pkcs8(if asym == "ed25519" { 0x70 } else { 0x6e }, &k) }
        }
        _ => return Err(fail),
    })
}

/// (0034) A seed for the finite-field module's stream (as `rng_of` folds one).
fn rng_seed(seed: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 32];
    for (i, b) in seed.iter().enumerate() {
        k[i % 32] ^= *b;
    }
    k
}

// ── Signatures ──

/// (0034) A digest's bytes by node's name (`sha512-224`, the host's `sha512_224`).
fn hash_bytes(alg: &str, data: &[u8]) -> Option<Vec<u8>> {
    digest(&alg.replace("sha512-", "sha512_"), data)
}

fn hash_canon(alg: &str) -> String {
    alg.replace("sha512_", "sha512-")
}

/// PKCS#1's DigestInfo of a hash.
fn digest_info(alg: &str, hash: &[u8]) -> Option<Vec<u8>> {
    let o = HASH_OIDS.iter().find(|(n, _)| *n == hash_canon(alg))?.1;
    Some(ffc::seq(&[ffc::seq(&[ffc::oid(o), vec![0x05, 0x00]]), ffc::tlv(0x04, hash)]))
}

fn mgf1(alg: &str, seed: &[u8], len: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(len);
    let mut c: u32 = 0;
    while out.len() < len {
        out.extend(hash_bytes(alg, &[seed, &c.to_be_bytes()].concat())?);
        c += 1;
    }
    out.truncate(len);
    Some(out)
}

/// The RSA private operation of `em` (as long as the modulus).
fn rsa_private_op(key: &rsa::PrivateKey, em: &[u8], rng: &mut Rng) -> std::result::Result<Vec<u8>, &'static str> {
    use rsa::traits::PublicKeyParts;
    let prec = key.n().as_ref().bits_precision();
    let c = rsa::BoxedUint::from_be_slice(em, prec).map_err(|_| "data too large for key size")?;
    if &c >= key.n().as_ref() {
        return Err("data too large for key size");
    }
    let m = rsa::hazmat::rsa_decrypt_and_check(key, Some(rng), &c).map_err(|_| "sign")?;
    let mut out = m.to_be_bytes_trimmed_vartime().to_vec();
    while out.len() < key.size() {
        out.insert(0, 0);
    }
    Ok(out)
}

/// The RSA public operation of `sig` (`None` if it is no number below the modulus).
fn rsa_public_op(key: &rsa::PublicKey, sig: &[u8]) -> Option<Vec<u8>> {
    use rsa::traits::PublicKeyParts;
    if sig.len() != key.size() {
        return None;
    }
    let c = rsa::BoxedUint::from_be_slice(sig, key.n().as_ref().bits_precision()).ok()?;
    if &c >= key.n().as_ref() {
        return None;
    }
    let m = rsa::hazmat::rsa_encrypt(key, &c).ok()?;
    let mut out = m.to_be_bytes_trimmed_vartime().to_vec();
    while out.len() < key.size() {
        out.insert(0, 0);
    }
    Some(out)
}

fn modulus_bits(key: &rsa::PublicKey) -> usize {
    use rsa::traits::PublicKeyParts;
    key.n().bit_width() as usize
}

/// EMSA-PSS's encoding of a hash, of `em_bits` bits.
fn pss_encode(alg: &str, mgf: &str, mhash: &[u8], em_bits: usize, salt: &[u8]) -> Option<Vec<u8>> {
    let em_len = em_bits.div_ceil(8);
    let h_len = mhash.len();
    if em_len < h_len + salt.len() + 2 {
        return None;
    }
    let h = hash_bytes(alg, &[&[0u8; 8][..], mhash, salt].concat())?;
    let mut db = vec![0u8; em_len - salt.len() - h_len - 2];
    db.push(1);
    db.extend_from_slice(salt);
    let mask = mgf1(mgf, &h, em_len - h_len - 1)?;
    for (d, m) in db.iter_mut().zip(mask) {
        *d ^= m;
    }
    db[0] &= 0xff >> (8 * em_len - em_bits);
    Some([db, h, vec![0xbc]].concat())
}

/// EMSA-PSS's check: the salt's length if `em` encodes `mhash` (a salt of
/// `salt` bytes, or of any length).
fn pss_check(alg: &str, mgf: &str, mhash: &[u8], em: &[u8], em_bits: usize, salt: Option<usize>) -> Option<usize> {
    let em_len = em_bits.div_ceil(8);
    let h_len = mhash.len();
    let em = if em.len() > em_len {
        if em[..em.len() - em_len].iter().any(|x| *x != 0) {
            return None;
        }
        &em[em.len() - em_len..]
    } else {
        em
    };
    if em.len() != em_len || em_len < h_len + 2 || em[em_len - 1] != 0xbc {
        return None;
    }
    let (masked, h) = (&em[..em_len - h_len - 1], &em[em_len - h_len - 1..em_len - 1]);
    let top = 0xffu8 << (8 - (8 * em_len - em_bits)).min(8) as u32;
    if 8 * em_len > em_bits && masked[0] & top != 0 {
        return None;
    }
    let mask = mgf1(mgf, h, masked.len())?;
    let mut db: Vec<u8> = masked.iter().zip(mask).map(|(a, b)| a ^ b).collect();
    db[0] &= 0xff >> (8 * em_len - em_bits);
    let one = db.iter().position(|x| *x != 0)?;
    if db[one] != 1 {
        return None;
    }
    let s = &db[one + 1..];
    if salt.is_some_and(|n| n != s.len()) {
        return None;
    }
    let h2 = hash_bytes(alg, &[&[0u8; 8][..], mhash, s].concat())?;
    (h2 == h).then_some(s.len())
}

/// The digest of a signature with an RSA key: the one asked for, an rsa-pss
/// key's own (no other allowed), else SHA-256.
fn rsa_digest(k: &Key, alg: Option<&str>) -> std::result::Result<String, &'static str> {
    let pss = k.pss();
    Ok(match (alg, &pss) {
        (Some(a), Some(p)) if hash_canon(a) != p.hash => return Err("digest not allowed"),
        (Some(a), _) => hash_canon(a),
        (None, Some(p)) => p.hash.to_string(),
        (None, None) => "sha256".to_string(),
    })
}

/// Whether an RSA signature is PSS's: an rsa-pss key's always (`-1` no
/// padding asked for), an rsa key's with `RSA_PKCS1_PSS_PADDING`.
fn rsa_is_pss(k: &Key, padding: i64) -> std::result::Result<bool, &'static str> {
    Ok(match (k.asym, padding) {
        ("rsa-pss", -1 | 6) => true,
        ("rsa-pss", _) => return Err("illegal or unsupported padding mode"),
        (_, 6) => true,
        (_, -1 | 1) => false,
        _ => return Err("illegal or unsupported padding mode"),
    })
}

/// The salt's length of a PSS signature: asked for (`-1` the digest's, `-2`
/// the largest), else the largest; at least an rsa-pss key's least.
fn pss_salt(k: &Key, salt: Option<i64>, h_len: usize, max: usize) -> std::result::Result<usize, &'static str> {
    let n = match salt {
        None | Some(-2) => max,
        Some(-1) => h_len,
        Some(n) if n < 0 => return Err("invalid salt length"),
        Some(n) => n as usize,
    };
    if let Some(p) = k.pss() {
        if n < p.salt {
            return Err("pss saltlen too small");
        }
    }
    if n > max {
        return Err("salt too large");
    }
    Ok(n)
}

fn sign(k: &Key, alg: Option<&str>, data: &[u8], padding: i64, salt: Option<i64>, p1363: bool, seed: &[u8]) -> std::result::Result<Vec<u8>, &'static str> {
    use signature::hazmat::RandomizedPrehashSigner;
    let mut rng = rng_of(seed);
    match (k.asym, k.curve) {
        ("rsa" | "rsa-pss", _) => {
            let alg = rsa_digest(k, alg)?;
            let is_pss = rsa_is_pss(k, padding)?;
            let key = k.rsa_private().ok_or("decode")?;
            let hash = hash_bytes(&alg, data).ok_or("digest")?;
            let pubk = key.to_public_key();
            if is_pss {
                let em_bits = modulus_bits(&pubk) - 1;
                let max = em_bits.div_ceil(8).checked_sub(hash.len() + 2).ok_or("data too large for key size")?;
                let n = pss_salt(k, salt, hash.len(), max)?;
                let mut s = vec![0u8; n];
                rand_core::Rng::fill_bytes(&mut rng, &mut s);
                let mgf = k.pss().map_or(alg.clone(), |p| p.mgf1.to_string());
                let em = pss_encode(&alg, &mgf, &hash, em_bits, &s).ok_or("data too large for key size")?;
                rsa_private_op(&key, &em, &mut rng)
            } else {
                use rsa::traits::PublicKeyParts;
                let t = digest_info(&alg, &hash).ok_or("digest")?;
                let k_len = key.size();
                if k_len < t.len() + 11 {
                    return Err("digest too big for rsa key");
                }
                let mut em = vec![0u8, 1];
                em.extend(std::iter::repeat_n(0xff, k_len - t.len() - 3));
                em.push(0);
                em.extend(t);
                rsa_private_op(&key, &em, &mut rng)
            }
        }
        ("ec", Some(c)) => {
            let hash = hash_bytes(alg.unwrap_or("sha256"), data).ok_or("digest")?;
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
        // (0034)
        ("dsa", _) => {
            let hash = hash_bytes(alg.unwrap_or("sha256"), data).ok_or("digest")?;
            let d = ffc::Dsa::from_pkcs8(&k.der).ok_or("decode")?;
            let mut r = ffc::Rng::from_seed(rng_seed(seed));
            ffc::dsa_sign(&d, &hash, p1363, &mut r).ok_or("sign")
        }
        ("ed25519", _) => {
            use ed25519_dalek::Signer;
            if alg.is_some() {
                return Err("invalid digest");
            }
            let sk = ed25519_dalek::SigningKey::from_bytes(&k.okp_private().ok_or("decode")?);
            Ok(sk.sign(data).to_bytes().to_vec())
        }
        ("ed448", _) => {
            if alg.is_some() {
                return Err("invalid digest");
            }
            let sk = ed448_goldilocks::SigningKey::try_from(k.okp_private_bytes().ok_or("decode")?.as_slice()).map_err(|_| "decode")?;
            Ok(sk.sign_raw(data).to_bytes().to_vec())
        }
        _ => Err("operation not supported for this keytype"),
    }
}

fn verify(k: &Key, alg: Option<&str>, data: &[u8], sig: &[u8], padding: i64, salt: Option<i64>, p1363: bool) -> std::result::Result<bool, &'static str> {
    use signature::hazmat::PrehashVerifier;
    match (k.asym, k.curve) {
        ("rsa" | "rsa-pss", _) => {
            let alg = rsa_digest(k, alg)?;
            let is_pss = rsa_is_pss(k, padding)?;
            let key = k.rsa_public().ok_or("decode")?;
            let hash = hash_bytes(&alg, data).ok_or("digest")?;
            let Some(em) = rsa_public_op(&key, sig) else { return Ok(false) };
            if is_pss {
                let want = match salt {
                    None | Some(-2) => None,
                    Some(-1) => Some(hash.len()),
                    Some(n) if n < 0 => return Err("invalid salt length"),
                    Some(n) => Some(n as usize),
                };
                let least = k.pss().map_or(0, |p| p.salt);
                if want.is_some_and(|n| n < least) {
                    return Err("pss saltlen too small");
                }
                let mgf = k.pss().map_or(alg.clone(), |p| p.mgf1.to_string());
                Ok(pss_check(&alg, &mgf, &hash, &em, modulus_bits(&key) - 1, want).is_some_and(|n| n >= least))
            } else {
                let Some(t) = digest_info(&alg, &hash) else { return Err("digest") };
                let k_len = em.len();
                if k_len < t.len() + 11 {
                    return Ok(false);
                }
                let mut want = vec![0u8, 1];
                want.extend(std::iter::repeat_n(0xff, k_len - t.len() - 3));
                want.push(0);
                want.extend(t);
                Ok(em == want)
            }
        }
        ("ec", Some(c)) => {
            let hash = hash_bytes(alg.unwrap_or("sha256"), data).ok_or("digest")?;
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
        // (0034)
        ("dsa", _) => {
            let hash = hash_bytes(alg.unwrap_or("sha256"), data).ok_or("digest")?;
            let d = if k.private { ffc::Dsa::from_pkcs8(&k.der).map(|d| d.public()) } else { ffc::Dsa::from_spki(&k.der) };
            Ok(ffc::dsa_verify(&d.ok_or("decode")?, &hash, sig, p1363))
        }
        ("ed25519", _) => {
            if alg.is_some() {
                return Err("invalid digest");
            }
            let vk = ed25519_dalek::VerifyingKey::from_bytes(&k.okp_public().ok_or("decode")?).map_err(|_| "decode")?;
            let Ok(sig) = <[u8; 64]>::try_from(sig) else { return Ok(false) };
            Ok(vk.verify_strict(data, &ed25519_dalek::Signature::from_bytes(&sig)).is_ok())
        }
        ("ed448", _) => {
            if alg.is_some() {
                return Err("invalid digest");
            }
            let pk: [u8; 57] = k.okp_public_bytes().ok_or("decode")?.try_into().map_err(|_| "decode")?;
            let Ok(vk) = ed448_goldilocks::VerifyingKey::from_bytes(&pk.into()) else { return Ok(false) };
            let Ok(sig) = ed448_goldilocks::Signature::try_from(sig) else { return Ok(false) };
            Ok(vk.verify_raw(&sig, data).is_ok())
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

/// (0034) AES key wrap: RFC 3394's (`iv` its 8-byte integrity value) or,
/// `pad`, RFC 5649's (`iv` its 4 bytes); `None` what OpenSSL refuses (too
/// short, not of whole blocks, a value that doesn't check).
fn aes_kw(aes: &Aes, iv: &[u8], data: &[u8], enc: bool, pad: bool) -> Option<Vec<u8>> {
    let step = |a: [u8; 8], r: [u8; 8], t: u64| -> ([u8; 8], [u8; 8]) {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&a);
        b[8..].copy_from_slice(&r);
        aes.enc(&mut b);
        let mut a2 = [0u8; 8];
        a2.copy_from_slice(&b[..8]);
        for (x, y) in a2.iter_mut().zip(t.to_be_bytes()) {
            *x ^= y;
        }
        (a2, b[8..].try_into().unwrap_or_default())
    };
    let unstep = |a: [u8; 8], r: [u8; 8], t: u64| -> ([u8; 8], [u8; 8]) {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&a);
        for (x, y) in b[..8].iter_mut().zip(t.to_be_bytes()) {
            *x ^= y;
        }
        b[8..].copy_from_slice(&r);
        aes.dec(&mut b);
        (b[..8].try_into().unwrap_or_default(), b[8..].try_into().unwrap_or_default())
    };
    let wrap = |a: [u8; 8], p: &[u8]| -> Vec<u8> {
        let n = p.len() / 8;
        let mut r: Vec<[u8; 8]> = p.chunks(8).map(|c| c.try_into().unwrap_or_default()).collect();
        let mut a = a;
        for j in 0..6 {
            for i in 0..n {
                let (a2, r2) = step(a, r[i], (n * j + i + 1) as u64);
                a = a2;
                r[i] = r2;
            }
        }
        let mut out = a.to_vec();
        for x in r {
            out.extend(x);
        }
        out
    };
    let unwrap = |c: &[u8]| -> ([u8; 8], Vec<u8>) {
        let n = c.len() / 8 - 1;
        let mut a: [u8; 8] = c[..8].try_into().unwrap_or_default();
        let mut r: Vec<[u8; 8]> = c[8..].chunks(8).map(|x| x.try_into().unwrap_or_default()).collect();
        for j in (0..6).rev() {
            for i in (0..n).rev() {
                let (a2, r2) = unstep(a, r[i], (n * j + i + 1) as u64);
                a = a2;
                r[i] = r2;
            }
        }
        (a, r.concat())
    };
    if !pad {
        let iv: [u8; 8] = iv.try_into().ok()?;
        if data.len() % 8 != 0 || data.len() < if enc { 16 } else { 24 } {
            return None;
        }
        if enc {
            return Some(wrap(iv, data));
        }
        let (a, p) = unwrap(data);
        return (a == iv).then_some(p);
    }
    let iv: [u8; 4] = iv.try_into().ok()?;
    if enc {
        if data.is_empty() {
            return None;
        }
        let mut a = [0u8; 8];
        a[..4].copy_from_slice(&iv);
        a[4..].copy_from_slice(&(data.len() as u32).to_be_bytes());
        let mut p = data.to_vec();
        p.resize(data.len().div_ceil(8) * 8, 0);
        if p.len() == 8 {
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&a);
            b[8..].copy_from_slice(&p);
            aes.enc(&mut b);
            return Some(b.to_vec());
        }
        return Some(wrap(a, &p));
    }
    if data.len() % 8 != 0 || data.len() < 16 {
        return None;
    }
    let (a, p) = if data.len() == 16 {
        let mut b: [u8; 16] = data.try_into().ok()?;
        aes.dec(&mut b);
        (b[..8].try_into().ok()?, b[8..].to_vec())
    } else {
        unwrap(data)
    };
    if a[..4] != iv {
        return None;
    }
    let len = u32::from_be_bytes(a[4..].try_into().ok()?) as usize;
    if len > p.len() || len + 8 <= p.len() || p[len..].iter().any(|x| *x != 0) {
        return None;
    }
    Some(p[..len].to_vec())
}

/// (0034) A SPKAC (base64, as node's `Certificate` takes it): its SPKI, its
/// challenge, what is signed (the DER of both), the signature's digest and
/// the signature.
fn spkac(text: &[u8]) -> Option<(Vec<u8>, Vec<u8>, Vec<u8>, Option<&'static str>, Vec<u8>)> {
    let t: String = std::str::from_utf8(text).ok()?.chars().filter(|c| !c.is_whitespace()).collect();
    let der = super::binary::bytes_of(&t, "base64")?;
    let mut outer = ffc::Der(ffc::Der(&der).expect(0x30)?);
    let (_, pkac, signed) = outer.next()?;
    let mut alg = ffc::Der(outer.expect(0x30)?);
    let sig_oid = ffc::oid_text(alg.expect(0x06)?);
    let sig = outer.expect(0x03)?.get(1..)?.to_vec();
    let mut p = ffc::Der(pkac);
    let (_, _, spki) = p.next()?;
    let challenge = p.expect(0x16)?.to_vec();
    let h = match sig_oid.as_str() {
        "1.2.840.113549.1.1.4" => Some("md5"),
        "1.2.840.113549.1.1.5" | "1.2.840.10045.4.1" | "1.2.840.10040.4.3" => Some("sha1"),
        "1.2.840.113549.1.1.14" | "1.2.840.10045.4.3.1" => Some("sha224"),
        "1.2.840.113549.1.1.11" | "1.2.840.10045.4.3.2" | "2.16.840.1.101.3.4.3.2" => Some("sha256"),
        "1.2.840.113549.1.1.12" | "1.2.840.10045.4.3.3" => Some("sha384"),
        "1.2.840.113549.1.1.13" | "1.2.840.10045.4.3.4" => Some("sha512"),
        OID_ED25519 | OID_ED448 => None,
        _ => return None,
    };
    Some((spki.to_vec(), challenge, signed.to_vec(), h, sig))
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
                    ("ed25519" | "x25519" | "ed448" | "x448", _) => match if k.private { k.okp_private_bytes() } else { k.okp_public_bytes() } {
                        Some(r) => u8a(r),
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
                    // (0034)
                    (a @ ("ed448" | "x448"), _, true) if okp_len(a) == Some(raw.len()) => Some(okp_pkcs8(a, &raw)),
                    (a @ ("ed448" | "x448"), _, false) if okp_len(a) == Some(raw.len()) => Some(okp_spki(a, &raw)),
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
                Ok((private, public)) => Value::array(vec![u8a(private), u8a(public)]),
                Err(e) => fail(e),
            },
            // Signatures: `sign(der, digest, data, padding, saltLength,
            // p1363, seed)` with a private key (PKCS#8), `verify(der,
            // private?, digest, data, signature, padding, saltLength, p1363)`.
            "sign" => {
                let Some(k) = key_of(0, true) else { return Ok(fail("decode")) };
                let alg = st(1);
                let salt = match arg(4) {
                    Value::Undefined | Value::Null => None,
                    v => Some(v.to_number() as i64),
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
                    v => Some(v.to_number() as i64),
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
                let Some(k) = key_of(0, private) else { return Ok(fail("decode")) };
                if k.asym != "rsa" && k.asym != "rsa-pss" {
                    return Ok(fail("operation not supported for this keytype"));
                }
                // (0034) An rsa-pss key signs only.
                if k.asym == "rsa-pss" {
                    return Ok(fail("rsa-pss operation not supported"));
                }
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
                    // (0034)
                    ("x448", _) => {
                        let (Some(s), Some(p)) = (sk.okp_private_bytes(), pk.okp_public_bytes()) else { return Ok(fail("decode")) };
                        match (<[u8; 56]>::try_from(s.as_slice()), <[u8; 56]>::try_from(p.as_slice())) {
                            (Ok(s), Ok(p)) => x448::x448(s, p).map_or_else(|| fail("derive"), |x| u8a(x.to_vec())),
                            _ => fail("decode"),
                        }
                    }
                    ("dh", _) => {
                        let (Some(a), Some(b)) = (ffc::Dh::from_pkcs8(&sk.der), ffc::Dh::from_spki(&pk.der)) else { return Ok(fail("decode")) };
                        if a.p != b.p || a.g != b.g {
                            return Ok(fail("mismatching domain parameters"));
                        }
                        let Some(x) = a.x.as_ref() else { return Ok(fail("decode")) };
                        match ffc::dh_check_public(&a.p, &b.y, ffc::known(&a.p).is_some()) {
                            Ok(()) => u8a(ffc::dh_secret(&a.p, x, &b.y)),
                            Err(_) => fail("invalid public key"),
                        }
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
            // (0034) Finite-field Diffie-Hellman's own (`createDiffieHellman`):
            // a group's prime, a new safe prime, `DH_check`'s flags, a key
            // pair (the private value kept if given), the shared secret.
            "dh_group" => match ffc::group(&st(0)) {
                Some((p, _)) => u8a(p.to_bytes_be()),
                None => fail("unknown group"),
            },
            "dh_prime" => {
                let mut r = ffc::Rng::from_seed(rng_seed(&b(2)));
                u8a(ffc::safe_prime(n(0) as u64, n(1) as u64, &mut r).to_bytes_be())
            }
            "dh_check" => {
                let mut r = ffc::Rng::from_seed(rng_seed(&b(2)));
                let (p, g) = (num_bigint::BigUint::from_bytes_be(&b(0)), num_bigint::BigUint::from_bytes_be(&b(1)));
                Value::Int(ffc::dh_check(&p, &g, &mut r))
            }
            // `dh_keys(p, g, private?, "made" | "", seed)`.
            "dh_keys" => {
                let (p, g) = (num_bigint::BigUint::from_bytes_be(&b(0)), num_bigint::BigUint::from_bytes_be(&b(1)));
                if p.bits() < 512 || p.bits() > 10000 {
                    return Ok(fail("keygen"));
                }
                let mut r = ffc::Rng::from_seed(rng_seed(&b(4)));
                let x = match ob(2) {
                    Some(x) => num_bigint::BigUint::from_bytes_be(&x),
                    None => {
                        let len = match (ffc::known(&p), st(3).as_str()) {
                            (Some(n), _) => ffc::PrivLen::Below(n),
                            (None, "made") => ffc::PrivLen::Exactly(ffc::made_len(p.bits())),
                            (None, _) => ffc::PrivLen::Exactly(p.bits() - 2),
                        };
                        ffc::dh_private(&p, len, &mut r)
                    }
                };
                let y = g.modpow(&x, &p);
                Value::array(vec![u8a(x.to_bytes_be()), u8a(y.to_bytes_be())])
            }
            "dh_compute" => {
                let (p, x, y) = (num_bigint::BigUint::from_bytes_be(&b(0)), num_bigint::BigUint::from_bytes_be(&b(1)), num_bigint::BigUint::from_bytes_be(&b(2)));
                match ffc::dh_check_public(&p, &y, ffc::known(&p).is_some()) {
                    Ok(()) => u8a(ffc::dh_secret(&p, &x, &y)),
                    Err(e) => fail(e),
                }
            }
            // (0034) AES key wrap (RFC 3394), with padding (RFC 5649):
            // `aes_kw(key, iv, data, encrypt?, pad?)`.
            "aes_kw" => {
                let Some(aes) = Aes::new(&b(0)) else { return Ok(fail("key")) };
                match aes_kw(&aes, &b(1), &b(2), arg(3).is_truthy(), arg(4).is_truthy()) {
                    Some(out) => u8a(out),
                    None => fail("wrap"),
                }
            }
            // (0034) Netscape's SPKAC (`Certificate`): `spkac(op, bytes)`,
            // `op` `verify` (a boolean), `key` (its SPKI as PEM) or
            // `challenge`; what isn't one is `{ err }`.
            "spkac" => match spkac(&b(1)) {
                Some((spki, challenge, signed, alg, sig)) => match st(0).as_str() {
                    "verify" => Value::Bool(Key::public(spki.clone()).is_some_and(|k| {
                        let (h, p1363) = (alg, false);
                        verify(&k, h, &signed, &sig, -1, None, p1363).unwrap_or(false)
                    })),
                    "key" => s(&pem("PUBLIC KEY", &spki)),
                    _ => u8a(challenge),
                },
                None => fail("spkac"),
            },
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
