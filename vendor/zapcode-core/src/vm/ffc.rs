//! (0034) Finite-field cryptography for `__crypto`, on num-bigint: DSA
//! (FIPS 186's signatures; parameters made for the sizes OpenSSL accepts)
//! and Diffie-Hellman (RFC 2409's and 3526's MODP groups, safe primes made
//! as OpenSSL makes them, its checks and its private values' lengths), their
//! keys' DER (PKCS#8, SPKI), and the little DER the module needs to read and
//! write. Randomness is the caller's seeded stream.

use num_bigint::BigUint;
use num_integer::Integer;
use num_traits::{One, Zero};

pub(super) type Rng = chacha20::ChaCha20Rng;

pub(super) const OID_DSA: &str = "1.2.840.10040.4.1";
pub(super) const OID_DH: &str = "1.2.840.113549.1.3.1";

// ── DER ──

/// A TLV.
pub(super) fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    let n = content.len();
    if n < 0x80 {
        v.push(n as u8);
    } else {
        let b = n.to_be_bytes();
        let b: Vec<u8> = b.iter().copied().skip_while(|x| *x == 0).collect();
        v.push(0x80 | b.len() as u8);
        v.extend(b);
    }
    v.extend_from_slice(content);
    v
}

pub(super) fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

/// An INTEGER (unsigned).
pub(super) fn int(x: &BigUint) -> Vec<u8> {
    let mut b = x.to_bytes_be();
    if b[0] & 0x80 != 0 {
        b.insert(0, 0);
    }
    tlv(0x02, &b)
}

pub(super) fn small_int(n: u64) -> Vec<u8> {
    int(&BigUint::from(n))
}

/// An OBJECT IDENTIFIER from its dotted form.
pub(super) fn oid(dotted: &str) -> Vec<u8> {
    let arcs: Vec<u64> = dotted.split('.').filter_map(|a| a.parse().ok()).collect();
    let mut out = vec![(arcs[0] * 40 + arcs[1]) as u8];
    for &a in &arcs[2..] {
        let mut tmp = vec![(a & 0x7f) as u8];
        let mut x = a >> 7;
        while x > 0 {
            tmp.push(0x80 | (x & 0x7f) as u8);
            x >>= 7;
        }
        tmp.reverse();
        out.extend(tmp);
    }
    tlv(0x06, &out)
}

pub(super) fn oid_text(content: &[u8]) -> String {
    if content.is_empty() {
        return String::new();
    }
    let mut arcs = vec![u64::from(content[0] / 40), u64::from(content[0] % 40)];
    let mut x = 0u64;
    for &b in &content[1..] {
        x = (x << 7) | u64::from(b & 0x7f);
        if b & 0x80 == 0 {
            arcs.push(x);
            x = 0;
        }
    }
    arcs.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
}

/// A reader of DER: one TLV after another.
pub(super) struct Der<'a>(pub(super) &'a [u8]);

impl<'a> Der<'a> {
    /// The next TLV: its tag, its content and the whole of it.
    pub(super) fn next(&mut self) -> Option<(u8, &'a [u8], &'a [u8])> {
        let b = self.0;
        if b.len() < 2 {
            return None;
        }
        let tag = b[0];
        let (len, head) = if b[1] < 0x80 {
            (b[1] as usize, 2)
        } else {
            let n = (b[1] & 0x7f) as usize;
            if n == 0 || n > 4 || b.len() < 2 + n {
                return None;
            }
            (b[2..2 + n].iter().fold(0usize, |a, x| (a << 8) | *x as usize), 2 + n)
        };
        if b.len() < head + len {
            return None;
        }
        self.0 = &b[head + len..];
        Some((tag, &b[head..head + len], &b[..head + len]))
    }
    pub(super) fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        match self.next()? {
            (t, c, _) if t == tag => Some(c),
            _ => None,
        }
    }
    pub(super) fn uint(&mut self) -> Option<BigUint> {
        self.expect(0x02).map(BigUint::from_bytes_be)
    }
    pub(super) fn done(&self) -> bool {
        self.0.is_empty()
    }
}

/// A PKCS#8's algorithm OID, its parameters (their DER) and its private key's octets.
pub(super) fn pkcs8_split(der: &[u8]) -> Option<(String, Option<&[u8]>, &[u8])> {
    let mut d = Der(Der(der).expect(0x30)?);
    d.expect(0x02)?;
    let mut alg = Der(d.expect(0x30)?);
    let o = oid_text(alg.expect(0x06)?);
    let params = alg.next().map(|(_, _, whole)| whole);
    Some((o, params, d.expect(0x04)?))
}

/// An SPKI's algorithm OID, its parameters (their DER) and its key's bits (unused-bits octet left out).
pub(super) fn spki_split(der: &[u8]) -> Option<(String, Option<&[u8]>, &[u8])> {
    let mut d = Der(Der(der).expect(0x30)?);
    let mut alg = Der(d.expect(0x30)?);
    let o = oid_text(alg.expect(0x06)?);
    let params = alg.next().map(|(_, _, whole)| whole);
    let bits = d.expect(0x03)?;
    Some((o, params, bits.get(1..)?))
}

pub(super) fn pkcs8_of(alg: &[u8], private: &[u8]) -> Vec<u8> {
    seq(&[small_int(0), alg.to_vec(), tlv(0x04, private)])
}

pub(super) fn spki_of(alg: &[u8], public: &[u8]) -> Vec<u8> {
    let mut bits = vec![0u8];
    bits.extend_from_slice(public);
    seq(&[alg.to_vec(), tlv(0x03, &bits)])
}

// ── Numbers ──

fn fill(rng: &mut Rng, out: &mut [u8]) {
    rand_core::Rng::fill_bytes(rng, out);
}

/// A random number of at most `bits` bits.
fn rand_bits(rng: &mut Rng, bits: u64) -> BigUint {
    let mut b = vec![0u8; bits.div_ceil(8) as usize];
    fill(rng, &mut b);
    let extra = b.len() as u64 * 8 - bits;
    if extra > 0 {
        b[0] &= 0xff >> extra;
    }
    BigUint::from_bytes_be(&b)
}

/// A random number in `[1, n)`.
fn rand_below(rng: &mut Rng, n: &BigUint) -> BigUint {
    loop {
        let x = rand_bits(rng, n.bits());
        if !x.is_zero() && &x < n {
            return x;
        }
    }
}

fn small_primes() -> &'static [u32] {
    static P: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let n = 1 << 14;
        let mut sieve = vec![true; n];
        let mut out = Vec::new();
        for i in 2..n {
            if sieve[i] {
                out.push(i as u32);
                let mut j = i * i;
                while j < n {
                    sieve[j] = false;
                    j += i;
                }
            }
        }
        out
    })
}

/// Miller-Rabin with `rounds` random bases (after trial division).
pub(super) fn is_prime(n: &BigUint, rounds: usize, rng: &mut Rng) -> bool {
    let two = BigUint::from(2u32);
    if n < &two {
        return false;
    }
    for &p in small_primes().iter().take(256) {
        let p = BigUint::from(p);
        if n == &p {
            return true;
        }
        if (n % &p).is_zero() {
            return false;
        }
    }
    miller_rabin(n, rounds, rng)
}

fn miller_rabin(n: &BigUint, rounds: usize, rng: &mut Rng) -> bool {
    let one = BigUint::one();
    let nm1 = n - &one;
    let s = nm1.trailing_zeros().unwrap_or(0);
    let d = &nm1 >> s;
    let three = BigUint::from(3u32);
    for i in 0..rounds {
        let a = if i == 0 { BigUint::from(2u32) } else { BigUint::from(2u32) + rand_below(rng, &(n - &three)) };
        let mut x = a.modpow(&d, n);
        if x == one || x == nm1 {
            continue;
        }
        let mut composite = true;
        for _ in 1..s {
            x = (&x * &x) % n;
            if x == nm1 {
                composite = false;
                break;
            }
        }
        if composite {
            return false;
        }
    }
    true
}

/// The Miller-Rabin rounds after a candidate passed one (its chance of
/// being composite then far below 2^-80 for these sizes).
fn rounds_for(bits: u64) -> usize {
    if bits >= 1024 { 6 } else { 12 }
}

/// The first prime from `start` on in steps of `step` (both even-adjusted by
/// the caller), `(p - 1) / 2` prime too if `safe`; candidates of other than
/// `bits` bits are stepped over (and the search starts again from `restart`).
fn search(mut p: BigUint, step: &BigUint, bits: u64, safe: bool, rng: &mut Rng, restart: &mut dyn FnMut(&mut Rng) -> BigUint) -> BigUint {
    let primes = &small_primes()[1..];
    let one = BigUint::one();
    loop {
        // Residues of the candidate (and of its half) by the small primes, stepped.
        let rs: Vec<u32> = primes.iter().map(|&q| (&p % q).to_u32_digits().first().copied().unwrap_or(0)).collect();
        let ss: Vec<u32> = primes.iter().map(|&q| (step % q).to_u32_digits().first().copied().unwrap_or(0)).collect();
        let mut k: u64 = 0;
        let found = loop {
            if k > 1 << 20 {
                break None;
            }
            let ok = primes.iter().enumerate().all(|(i, &q)| {
                let r = ((u64::from(rs[i]) + k % u64::from(q) * u64::from(ss[i])) % u64::from(q)) as u32;
                // p divisible by q, or (p - 1) / 2 is (2·half + 1 ≡ 0 ⇔ p ≡ 1 when q is odd: half ≡ 0 ⇔ p ≡ 1).
                r != 0 && !(safe && r == 1)
            });
            if ok {
                let c = &p + step * k;
                if c.bits() != bits {
                    break None;
                }
                let r = rounds_for(bits);
                if safe {
                    let h = (&c - &one) >> 1u32;
                    if miller_rabin(&h, 1, rng) && miller_rabin(&c, 1, rng) && miller_rabin(&h, r, rng) && miller_rabin(&c, r, rng) {
                        break Some(c);
                    }
                } else if miller_rabin(&c, r, rng) {
                    break Some(c);
                }
            }
            k += 1;
        };
        match found {
            Some(c) => return c,
            None => p = restart(rng),
        }
    }
}

// ── DSA ──

/// A DSA key: its domain parameters and its values (`x` a private one's).
pub(super) struct Dsa {
    pub(super) p: BigUint,
    pub(super) q: BigUint,
    pub(super) g: BigUint,
    pub(super) y: BigUint,
    pub(super) x: Option<BigUint>,
}

impl Dsa {
    fn alg(&self) -> Vec<u8> {
        seq(&[oid(OID_DSA), seq(&[int(&self.p), int(&self.q), int(&self.g)])])
    }
    pub(super) fn pkcs8(&self) -> Option<Vec<u8>> {
        Some(pkcs8_of(&self.alg(), &int(self.x.as_ref()?)))
    }
    pub(super) fn spki(&self) -> Vec<u8> {
        spki_of(&self.alg(), &int(&self.y))
    }
    fn params(der: &[u8]) -> Option<(BigUint, BigUint, BigUint)> {
        let mut d = Der(Der(der).expect(0x30)?);
        Some((d.uint()?, d.uint()?, d.uint()?))
    }
    pub(super) fn from_pkcs8(der: &[u8]) -> Option<Dsa> {
        let (o, params, private) = pkcs8_split(der)?;
        if o != OID_DSA {
            return None;
        }
        let (p, q, g) = Self::params(params?)?;
        let x = Der(private).uint()?;
        let y = g.modpow(&x, &p);
        Some(Dsa { p, q, g, y, x: Some(x) })
    }
    pub(super) fn from_spki(der: &[u8]) -> Option<Dsa> {
        let (o, params, public) = spki_split(der)?;
        if o != OID_DSA {
            return None;
        }
        let (p, q, g) = Self::params(params?)?;
        Some(Dsa { p, q, g, y: Der(public).uint()?, x: None })
    }
    /// OpenSSL's own form (`DSA PRIVATE KEY`): `0, p, q, g, y, x`.
    pub(super) fn from_traditional(der: &[u8]) -> Option<Dsa> {
        let mut d = Der(Der(der).expect(0x30)?);
        d.uint()?;
        let (p, q, g, y, x) = (d.uint()?, d.uint()?, d.uint()?, d.uint()?, d.uint()?);
        Some(Dsa { p, q, g, y, x: Some(x) })
    }
    pub(super) fn public(&self) -> Dsa {
        Dsa { p: self.p.clone(), q: self.q.clone(), g: self.g.clone(), y: self.y.clone(), x: None }
    }
}

/// A DSA key pair of an `l`-bit `p` and an `n`-bit `q` (OpenSSL's sizes: `l`
/// at least 1024, rounded up to 64 bits; `n` 160, 224 or 256).
pub(super) fn dsa_keygen(l: u64, n: u64, rng: &mut Rng) -> std::result::Result<Dsa, &'static str> {
    if l < 1024 {
        return Err("bad ffc parameters");
    }
    if !matches!(n, 160 | 224 | 256) || n >= l {
        return Err("keygen failed");
    }
    let l = l.div_ceil(64) * 64;
    let one = BigUint::one();
    // q: an n-bit prime.
    let mut fresh_q = |rng: &mut Rng| {
        let mut x = rand_bits(rng, n);
        x.set_bit(n - 1, true);
        x.set_bit(0, true);
        x
    };
    let start = fresh_q(rng);
    let q = search(start, &BigUint::from(2u32), n, false, rng, &mut fresh_q);
    // p: an l-bit prime ≡ 1 (mod 2q).
    let two_q = &q << 1u32;
    let mut fresh_p = |rng: &mut Rng| {
        let mut x = rand_bits(rng, l);
        x.set_bit(l - 1, true);
        let c = &x % &two_q;
        let p = x - c + &one;
        if p.bits() == l { p } else { p + &two_q }
    };
    let start = fresh_p(rng);
    let p = search(start, &two_q, l, false, rng, &mut fresh_p);
    let e = (&p - &one) / &q;
    let mut h = BigUint::from(2u32);
    let g = loop {
        let g = h.modpow(&e, &p);
        if g > one {
            break g;
        }
        h += 1u32;
    };
    let x = rand_below(rng, &q);
    let y = g.modpow(&x, &p);
    Ok(Dsa { p, q, g, y, x: Some(x) })
}

/// The leftmost `min(N, outlen)` bits of a hash, as a number.
fn dsa_z(hash: &[u8], q: &BigUint) -> BigUint {
    let n = q.bits() as usize;
    let z = BigUint::from_bytes_be(hash);
    if hash.len() * 8 > n { z >> (hash.len() * 8 - n) } else { z }
}

fn pad(x: &BigUint, len: usize) -> Vec<u8> {
    let b = x.to_bytes_be();
    let mut v = vec![0u8; len.saturating_sub(b.len())];
    v.extend(b);
    v
}

pub(super) fn dsa_sign(k: &Dsa, hash: &[u8], p1363: bool, rng: &mut Rng) -> Option<Vec<u8>> {
    let x = k.x.as_ref()?;
    let z = dsa_z(hash, &k.q);
    let two = BigUint::from(2u32);
    let (r, s) = loop {
        let n = rand_below(rng, &k.q);
        let r = k.g.modpow(&n, &k.p) % &k.q;
        if r.is_zero() {
            continue;
        }
        let ninv = n.modpow(&(&k.q - &two), &k.q);
        let s = (ninv * ((&z + x * &r) % &k.q)) % &k.q;
        if !s.is_zero() {
            break (r, s);
        }
    };
    Some(if p1363 {
        let len = (k.q.bits() as usize).div_ceil(8);
        [pad(&r, len), pad(&s, len)].concat()
    } else {
        seq(&[int(&r), int(&s)])
    })
}

pub(super) fn dsa_verify(k: &Dsa, hash: &[u8], sig: &[u8], p1363: bool) -> bool {
    let (r, s) = if p1363 {
        let len = (k.q.bits() as usize).div_ceil(8);
        if sig.len() != 2 * len {
            return false;
        }
        (BigUint::from_bytes_be(&sig[..len]), BigUint::from_bytes_be(&sig[len..]))
    } else {
        let mut outer = Der(sig);
        let Some(inner) = outer.expect(0x30) else { return false };
        if !outer.done() {
            return false;
        }
        let mut d = Der(inner);
        match (d.uint(), d.uint()) {
            (Some(r), Some(s)) if d.done() => (r, s),
            _ => return false,
        }
    };
    if r.is_zero() || s.is_zero() || r >= k.q || s >= k.q {
        return false;
    }
    let w = s.modpow(&(&k.q - BigUint::from(2u32)), &k.q);
    let z = dsa_z(hash, &k.q);
    let u1 = (&z * &w) % &k.q;
    let u2 = (&r * &w) % &k.q;
    let v = ((k.g.modpow(&u1, &k.p) * k.y.modpow(&u2, &k.p)) % &k.p) % &k.q;
    v == r
}

// ── Diffie-Hellman ──

/// RFC 2409's and RFC 3526's MODP groups (node's `getDiffieHellman` names),
/// their generator 2.
const GROUPS: [(&str, &str); 8] = include!("ffc_groups.in");

/// How long a private value is made (OpenSSL's choices): of a group it knows
/// (RFC 3526's), below `2^n`; of parameters it made, exactly `n` bits; of
/// any other prime, exactly two bits shorter than it.
#[derive(Clone, Copy)]
pub(super) enum PrivLen {
    Below(u64),
    Exactly(u64),
}

/// A group's prime and how its private values are made, by node's name.
pub(super) fn group(name: &str) -> Option<(BigUint, Option<u64>)> {
    let (_, hex) = GROUPS.iter().find(|(n, _)| *n == name)?;
    let p = BigUint::parse_bytes(hex.as_bytes(), 16)?;
    // OpenSSL's named groups and the lengths of their private values.
    let below = match name {
        "modp5" => Some(200),
        "modp14" => Some(225),
        "modp15" => Some(275),
        "modp16" => Some(325),
        "modp17" => Some(375),
        "modp18" => Some(400),
        _ => None,
    };
    Some((p, below))
}

/// The group (named by OpenSSL) whose prime `p` is, if any: its private
/// values' length.
pub(super) fn known(p: &BigUint) -> Option<u64> {
    let hex = format!("{p:x}");
    let (name, _) = GROUPS.iter().find(|(_, h)| *h == hex)?;
    group(name).and_then(|(_, n)| n)
}

/// The private values' length of parameters OpenSSL made of `bits`.
pub(super) fn made_len(bits: u64) -> u64 {
    match bits {
        ..=512 => 125,
        ..=768 => 150,
        ..=1024 => 175,
        ..=1536 => 200,
        ..=2048 => 225,
        ..=3072 => 275,
        ..=4096 => 325,
        ..=6144 => 375,
        _ => 400,
    }
}

/// A safe prime of `bits` bits for generator `g`, as OpenSSL makes one
/// (`p ≡ 23 (mod 24)` for 2, `59 (mod 60)` for 5, `11 (mod 12)` else).
pub(super) fn safe_prime(bits: u64, g: u64, rng: &mut Rng) -> BigUint {
    let (add, rem) = match g {
        2 => (24u32, 23u32),
        5 => (60, 59),
        _ => (12, 11),
    };
    let add = BigUint::from(add);
    let mut fresh = |rng: &mut Rng| {
        let mut x = rand_bits(rng, bits);
        x.set_bit(bits - 1, true);
        x.set_bit(bits - 2, true);
        let c = &x % &add;
        x - c + BigUint::from(rem)
    };
    let start = fresh(rng);
    search(start, &add, bits, true, rng, &mut fresh)
}

/// OpenSSL's `DH_check` of parameters without `q` (node's `verifyError`).
pub(super) fn dh_check(p: &BigUint, g: &BigUint, rng: &mut Rng) -> i64 {
    let one = BigUint::one();
    let mut ret = 0;
    if p.is_even() {
        ret |= 0x01;
    }
    if g <= &one || g >= &(p - &one) {
        ret |= 0x08;
    }
    if p.bits() < 512 {
        ret |= 0x80;
    }
    if p.bits() > 10000 {
        ret |= 0x100;
    }
    if !is_prime(p, rounds_for(p.bits()), rng) {
        ret |= 0x01;
    } else if !is_prime(&((p - &one) >> 1u32), rounds_for(p.bits()), rng) {
        ret |= 0x02;
    }
    ret
}

/// A private value for `p`.
pub(super) fn dh_private(p: &BigUint, len: PrivLen, rng: &mut Rng) -> BigUint {
    match len {
        PrivLen::Below(n) => loop {
            let x = rand_bits(rng, n);
            if !x.is_zero() {
                break x;
            }
        },
        PrivLen::Exactly(n) => {
            let n = n.min(p.bits() - 1);
            let mut x = rand_bits(rng, n);
            x.set_bit(n - 1, true);
            x
        }
    }
}

/// Whether `y` is a public value for `p` (node's words for why not).
pub(super) fn dh_check_public(p: &BigUint, y: &BigUint, named: bool) -> std::result::Result<(), &'static str> {
    let one = BigUint::one();
    if y <= &one {
        return Err("too small");
    }
    if y >= &(p - &one) {
        return Err("invalid");
    }
    if named && y.modpow(&((p - &one) >> 1u32), p) != one {
        return Err("invalid");
    }
    Ok(())
}

/// The shared secret, as long as the prime.
pub(super) fn dh_secret(p: &BigUint, x: &BigUint, y: &BigUint) -> Vec<u8> {
    pad(&y.modpow(x, p), (p.bits() as usize).div_ceil(8))
}

/// A DH key (its parameters, values).
pub(super) struct Dh {
    pub(super) p: BigUint,
    pub(super) g: BigUint,
    pub(super) y: BigUint,
    pub(super) x: Option<BigUint>,
}

impl Dh {
    fn alg(&self) -> Vec<u8> {
        seq(&[oid(OID_DH), seq(&[int(&self.p), int(&self.g)])])
    }
    pub(super) fn pkcs8(&self) -> Option<Vec<u8>> {
        Some(pkcs8_of(&self.alg(), &int(self.x.as_ref()?)))
    }
    pub(super) fn spki(&self) -> Vec<u8> {
        spki_of(&self.alg(), &int(&self.y))
    }
    fn params(der: &[u8]) -> Option<(BigUint, BigUint)> {
        let mut d = Der(Der(der).expect(0x30)?);
        Some((d.uint()?, d.uint()?))
    }
    pub(super) fn from_pkcs8(der: &[u8]) -> Option<Dh> {
        let (o, params, private) = pkcs8_split(der)?;
        if o != OID_DH {
            return None;
        }
        let (p, g) = Self::params(params?)?;
        let x = Der(private).uint()?;
        Some(Dh { y: g.modpow(&x, &p), p, g, x: Some(x) })
    }
    pub(super) fn from_spki(der: &[u8]) -> Option<Dh> {
        let (o, params, public) = spki_split(der)?;
        if o != OID_DH {
            return None;
        }
        let (p, g) = Self::params(params?)?;
        Some(Dh { p, g, y: Der(public).uint()?, x: None })
    }
    pub(super) fn public(&self) -> Dh {
        Dh { p: self.p.clone(), g: self.g.clone(), y: self.y.clone(), x: None }
    }
}

/// A DH key pair of `p` and `g`, its private value made as `len` says.
pub(super) fn dh_keygen(p: BigUint, g: BigUint, len: PrivLen, rng: &mut Rng) -> Dh {
    let x = dh_private(&p, len, rng);
    Dh { y: g.modpow(&x, &p), p, g, x: Some(x) }
}
