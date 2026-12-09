//! Zero-dependency constant-time CPace-X25519 PAKE for 6-digit wireless pairing codes.
//!
//! Uses TweetNaCl-style 16-limb 16-bit field arithmetic mod 2^255 - 19 so the exact same
//! algorithm ports verbatim to Kotlin (`LongArray(16)`) and Swift (`[Int64]`) without
//! third-party crypto dependencies or 128-bit integer requirements.

use ring::hmac;
use sha2::{Digest, Sha256, Sha512};
use subtle::ConstantTimeEq;

/// Field element modulo p = 2^255 - 19 represented in 16 signed 64-bit limbs of 16 bits each.
type Fe = [i64; 16];

/// Curve25519 Montgomery constant A = 486662 = 7 * 65536 + 27910.
const FE_A: Fe = [27910, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
/// (A - 2) / 4 = 121665 = 1 * 65536 + 56129 (RFC 7748 a24).
const FE_A24: Fe = [56129, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const FE_ZERO: Fe = [0; 16];
const FE_ONE: Fe = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
/// Canonical little-endian encoding of p - 1 = 2^255 - 20.
const P_MINUS_1: [u8; 32] = [
    0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
];

fn carry(o: &mut Fe) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        if i < 15 {
            o[i + 1] += c - 1;
        } else {
            o[0] += 38 * (c - 1);
        }
        o[i] -= c << 16;
    }
}

fn cswap(p: &mut Fe, q: &mut Fe, b: i64) {
    let mask = !b.wrapping_sub(1);
    for i in 0..16 {
        let t = mask & (p[i] ^ q[i]);
        p[i] ^= t;
        q[i] ^= t;
    }
}

fn add(a: &Fe, b: &Fe) -> Fe {
    let mut o = [0i64; 16];
    for i in 0..16 {
        o[i] = a[i] + b[i];
    }
    o
}

fn sub(a: &Fe, b: &Fe) -> Fe {
    let mut o = [0i64; 16];
    for i in 0..16 {
        o[i] = a[i] - b[i];
    }
    o
}

fn neg(a: &Fe) -> Fe {
    sub(&FE_ZERO, a)
}

fn mul(a: &Fe, b: &Fe) -> Fe {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    let mut o = [0i64; 16];
    o.copy_from_slice(&t[..16]);
    carry(&mut o);
    carry(&mut o);
    o
}

fn sq(a: &Fe) -> Fe {
    mul(a, a)
}

/// Computes a^(p - 2) = a^(2^255 - 21) mod p.
fn inv(i: &Fe) -> Fe {
    let mut c = *i;
    for a in (0..=253).rev() {
        c = sq(&c);
        if a != 2 && a != 4 {
            c = mul(&c, i);
        }
    }
    c
}

/// Computes the Legendre symbol a^((p - 1) / 2) = a^(2^254 - 10) mod p.
fn legendre(i: &Fe) -> Fe {
    let mut c = *i;
    for a in (0..=252).rev() {
        c = sq(&c);
        if a != 0 && a != 3 {
            c = mul(&c, i);
        }
    }
    c
}

fn unpack(n: &[u8; 32]) -> Fe {
    let mut o = [0i64; 16];
    for i in 0..16 {
        o[i] = (n[2 * i] as i64) + ((n[2 * i + 1] as i64) << 8);
    }
    o[15] &= 0x7fff;
    o
}

fn pack(n: &Fe) -> [u8; 32] {
    let mut t = *n;
    carry(&mut t);
    carry(&mut t);
    carry(&mut t);
    let mut m = [0i64; 16];
    for _ in 0..2 {
        m[0] = t[0] - 0xffed;
        for i in 1..15 {
            m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xffff;
        }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let b = (m[15] >> 16) & 1;
        m[14] &= 0xffff;
        cswap(&mut t, &mut m, 1 - b);
    }
    let mut o = [0u8; 32];
    for i in 0..16 {
        o[2 * i] = (t[i] & 0xff) as u8;
        o[2 * i + 1] = ((t[i] >> 8) & 0xff) as u8;
    }
    o
}

/// RFC 7748 X25519 scalar multiplication on Montgomery u-coordinate (clamps `scalar`).
pub fn x25519(scalar: &[u8; 32], u_bytes: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    let x_1 = unpack(u_bytes);
    x25519_ladder(&k, &x_1)
}

fn x25519_ladder(k: &[u8; 32], x_1: &Fe) -> [u8; 32] {
    let mut x_2 = FE_ONE;
    let mut z_2 = FE_ZERO;
    let mut x_3 = *x_1;
    let mut z_3 = FE_ONE;
    let mut swap = 0i64;

    for t in (0..=254).rev() {
        let k_t = ((k[t >> 3] >> (t & 7)) & 1) as i64;
        swap ^= k_t;
        cswap(&mut x_2, &mut x_3, swap);
        cswap(&mut z_2, &mut z_3, swap);
        swap = k_t;

        let a = add(&x_2, &z_2);
        let aa = sq(&a);
        let b = sub(&x_2, &z_2);
        let bb = sq(&b);
        let e = sub(&aa, &bb);
        let c = add(&x_3, &z_3);
        let d = sub(&x_3, &z_3);
        let da = mul(&d, &a);
        let cb = mul(&c, &b);
        x_3 = sq(&add(&da, &cb));
        z_3 = mul(x_1, &sq(&sub(&da, &cb)));
        x_2 = mul(&aa, &bb);
        z_2 = mul(&e, &add(&aa, &mul(&FE_A24, &e)));
    }
    cswap(&mut x_2, &mut x_3, swap);
    cswap(&mut z_2, &mut z_3, swap);
    pack(&mul(&x_2, &inv(&z_2)))
}

/// Elligator2 map-to-curve for Curve25519 (A = 486662, non-square Z = 2).
/// Maps any 32-byte uniform input to a valid Montgomery u-coordinate on Curve25519.
pub fn elligator2(seed: &[u8; 32]) -> [u8; 32] {
    let r = unpack(seed);
    let r2 = sq(&r);
    let two_r2 = add(&r2, &r2);
    let denom = add(&FE_ONE, &two_r2);
    let neg_a = neg(&FE_A);
    let mut u1 = mul(&neg_a, &inv(&denom));
    let u1_sq = sq(&u1);
    let gx1 = add(&add(&mul(&u1_sq, &u1), &mul(&FE_A, &u1_sq)), &u1);
    let leg = pack(&legendre(&gx1));
    let is_nonsquare = i64::from(leg.ct_eq(&P_MINUS_1).unwrap_u8());
    let mut u2 = sub(&neg(&u1), &FE_A);
    cswap(&mut u1, &mut u2, is_nonsquare);
    pack(&u1)
}

/// Returns `true` iff all 32 bytes are zero (constant time).
pub fn is_all_zero(bytes: &[u8; 32]) -> bool {
    bool::from(bytes.ct_eq(&[0u8; 32]))
}

/// Computes the CPace session ID binding app_id and both fresh nonces.
pub fn compute_sid(app_id: &str, client_nonce: &str, hub_nonce: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"Connekt CPace sid v1\n");
    hasher.update(app_id.as_bytes());
    hasher.update(b"\n");
    hasher.update(client_nonce.as_bytes());
    hasher.update(b"\n");
    hasher.update(hub_nonce.as_bytes());
    hasher.finalize().into()
}

/// Maps `(code, tls_sha256, sid)` to the CPace-X25519 password-derived generator `u_G`.
pub fn derive_generator(code: &str, tls_sha256: &str, sid: &[u8; 32]) -> [u8; 32] {
    let sid_hex = encode_lower_hex(sid);
    let mut hasher = Sha512::new();
    hasher.update(b"Connekt CPace255 v1\n");
    hasher.update(code.as_bytes());
    hasher.update(b"\n");
    hasher.update(tls_sha256.as_bytes());
    hasher.update(b"\n");
    hasher.update(sid_hex.as_bytes());
    let digest: [u8; 64] = hasher.finalize().into();
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&digest[..32]);
    elligator2(&seed)
}

/// Derives the shared session confirmation key `ISK` from the CPace transcript.
pub fn derive_isk(
    shared_k: &[u8; 32],
    ya: &[u8; 32],
    yb: &[u8; 32],
    tls_sha256: &str,
    sid: &[u8; 32],
    client_public_key: &str,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"Connekt CPace ISK v1\n");
    hasher.update(shared_k);
    hasher.update(ya);
    hasher.update(yb);
    hasher.update(tls_sha256.as_bytes());
    hasher.update(sid);
    hasher.update(client_public_key.as_bytes());
    hasher.finalize().into()
}

/// Computes HMAC-SHA256(isk, label) for key confirmation.
pub fn confirm_mac(isk: &[u8; 32], label: &[u8]) -> [u8; 32] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, isk);
    let tag = hmac::sign(&key, label);
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

/// Computes the 6-digit approval SAS verification code.
pub fn approval_sas(
    tls_sha256: &str,
    client_public_key: &str,
    nonce_h: &str,
    nonce_c: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"Connekt SAS v1\n");
    hasher.update(tls_sha256.as_bytes());
    hasher.update(b"\n");
    hasher.update(client_public_key.as_bytes());
    hasher.update(b"\n");
    hasher.update(nonce_h.as_bytes());
    hasher.update(b"\n");
    hasher.update(nonce_c.as_bytes());
    let digest: [u8; 32] = hasher.finalize().into();
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{num:06}")
}

pub fn encode_lower_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_to_32(hex: &str) -> [u8; 32] {
        assert_eq!(hex.len(), 64);
        let mut out = [0u8; 32];
        for i in 0..32 {
            out[i] = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap();
        }
        out
    }

    #[test]
    fn rfc7748_x25519_vectors() {
        // RFC 7748 Section 5.2 Test Vector 1
        let k1 = hex_to_32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
        let u1 = hex_to_32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
        let out1 = x25519(&k1, &u1);
        assert_eq!(
            encode_lower_hex(&out1),
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"
        );

        // RFC 7748 Section 5.2 Test Vector 2
        let k2 = hex_to_32("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d");
        let u2 = hex_to_32("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493");
        let out2 = x25519(&k2, &u2);
        assert_eq!(
            encode_lower_hex(&out2),
            "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957"
        );

        // RFC 7748 Section 6.1 Alice/Bob Diffie-Hellman
        let base = hex_to_32("0900000000000000000000000000000000000000000000000000000000000000");
        let alice_priv =
            hex_to_32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let bob_priv =
            hex_to_32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
        let alice_pub = x25519(&alice_priv, &base);
        let bob_pub = x25519(&bob_priv, &base);
        assert_eq!(
            encode_lower_hex(&alice_pub),
            "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
        );
        assert_eq!(
            encode_lower_hex(&bob_pub),
            "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
        );
        let shared_a = x25519(&alice_priv, &bob_pub);
        let shared_b = x25519(&bob_priv, &alice_pub);
        assert_eq!(shared_a, shared_b);
        assert_eq!(
            encode_lower_hex(&shared_a),
            "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
        );
    }

    #[test]
    fn elligator2_always_produces_curve_points() {
        for idx in 0u8..100 {
            let mut seed = [0u8; 32];
            seed[0] = idx;
            seed[31] = idx.wrapping_mul(37);
            let u_bytes = elligator2(&seed);
            let u = unpack(&u_bytes);
            let u2 = sq(&u);
            let gx = add(&add(&mul(&u2, &u), &mul(&FE_A, &u2)), &u);
            let leg = pack(&legendre(&gx));
            assert_ne!(leg, P_MINUS_1, "seed {idx} mapped to twist instead of curve");
        }
    }

    #[test]
    fn cpace_roundtrip_and_cross_language_vector() {
        let app_id = "demo";
        let tls_hub = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let tls_mitm = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let client_nonce = "11111111111111111111111111111111";
        let hub_nonce = "22222222222222222222222222222222";
        let client_pub = format!("04{}", "ab".repeat(64));

        let sid = compute_sid(app_id, client_nonce, hub_nonce);
        let g = derive_generator("482915", tls_hub, &sid);
        let ya_scalar = hex_to_32("101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f");
        let yb_scalar = hex_to_32("303132333435363738393a3b3c3d3e3f404142434445464748494a4b4c4d4e4f");

        let ya = x25519(&ya_scalar, &g);
        let yb = x25519(&yb_scalar, &g);
        let k_client = x25519(&ya_scalar, &yb);
        let k_hub = x25519(&yb_scalar, &ya);
        assert_eq!(k_client, k_hub);
        assert!(!is_all_zero(&k_client));

        let isk_c = derive_isk(&k_client, &ya, &yb, tls_hub, &sid, &client_pub);
        let isk_h = derive_isk(&k_hub, &ya, &yb, tls_hub, &sid, &client_pub);
        assert_eq!(isk_c, isk_h);
        let mac_c = confirm_mac(&isk_c, b"client-confirm");
        let mac_h = confirm_mac(&isk_h, b"hub-confirm");
        assert_ne!(mac_c, mac_h);

        // Wrong PIN derives a completely different generator and shared secret.
        let g_wrong = derive_generator("482916", tls_hub, &sid);
        assert_ne!(g, g_wrong);
        let ya_wrong = x25519(&ya_scalar, &g_wrong);
        let k_wrong_hub = x25519(&yb_scalar, &ya_wrong);
        assert_ne!(k_wrong_hub, k_client);

        // MITM TLS cert mismatch derives a completely different generator.
        let g_mitm = derive_generator("482915", tls_mitm, &sid);
        assert_ne!(g, g_mitm);

        // Cross-language golden assertions shared verbatim with Kotlin and Swift tests.
        assert_eq!(
            encode_lower_hex(&sid),
            "ffb1876f376a6048ee2b033017892311f718af5b0db8346ce1303e6f378c8986"
        );
        assert_eq!(
            encode_lower_hex(&g),
            "a1afc1021f62df51e7ea013d434e309f068bd1b5aca9b8358b8c8abd4883ae32"
        );
        assert_eq!(
            encode_lower_hex(&ya),
            "0e2ef5f14f02fc70ba68720c2f65648da5c6502d2f692ca0ed8a026d8fd1db4d"
        );
        assert_eq!(
            encode_lower_hex(&yb),
            "50f878e6ff1fe2d94924cb619da386b98321a7a32e0412007a2b05c904d1e145"
        );
        assert_eq!(
            encode_lower_hex(&k_client),
            "6bf7c6bbf2380f8ff4f1e00e0ac03f3ee72a79a73377a0386e6662f50f01434e"
        );
        assert_eq!(
            encode_lower_hex(&mac_c),
            "34918fa5810fe78b5ceeeee4f40040c8b7e066c96c7a3460d58c4b022ac942f3"
        );
        assert_eq!(
            encode_lower_hex(&mac_h),
            "c63c3a01ae1a6a1e8b9ae45a8d2a4af9d99ab95d5ef639c4a9411727190a88b1"
        );

        let sas = approval_sas(tls_hub, &client_pub, &"aa".repeat(32), &"bb".repeat(32));
        assert_eq!(sas, "135434");
    }
}
