//! Finds the RSA public keys embedded in the U-Boot binary by their shape,
//! not by a hard-coded offset.
//!
//! U-Boot stores each key as the 4096-bit modulus N, little-endian, directly
//! followed by R-squared mod N (the Montgomery conversion constant), also
//! little-endian and 512 bytes. The pair is what makes a match unambiguous:
//! R-squared has to equal 2^8192 mod N for the very N that precedes it, which
//! no run of unrelated bytes satisfies. The Montgomery constant
//! n0inv = -N^-1 mod 2^32 is derived from N and reported for cross-checking;
//! it is not stored next to the key.

use rsa::BigUint;
use rsa::RsaPublicKey;

use crate::pki;

/// Modulus size of the keys U-Boot carries, in bytes (RSA-4096).
const MODULUS_LEN: usize = 512;
/// U-Boot lays these structures out on 4-byte boundaries.
const ALIGN: usize = 4;
/// Public exponent of every vendor key.
pub const EXPONENT: u64 = 0x10001;

/// A key found in the binary, with where it sits and its Montgomery constant.
pub struct UbootKey {
    pub modulus_offset: usize,
    pub rr_offset: usize,
    pub n0inv: u32,
    pub public_key: RsaPublicKey,
}

impl UbootKey {
    /// The key as a PEM `SubjectPublicKeyInfo`, ready to feed back as a
    /// `--tag-key` or `--serial-key` argument.
    pub fn to_pem(&self) -> String {
        use rsa::pkcs8::{EncodePublicKey, LineEnding};
        self.public_key
            .to_public_key_pem(LineEnding::LF)
            .expect("RSA public key always encodes")
    }
}

/// -N^-1 mod 2^32, from the low word of N, by Newton's iteration.
fn montgomery_n0inv(modulus_le: &[u8]) -> u32 {
    let n0 = u32::from_le_bytes([modulus_le[0], modulus_le[1], modulus_le[2], modulus_le[3]]);
    // n0 is odd, so it is invertible modulo 2^32. Each step doubles the number
    // of correct low bits; four steps from the seed cover all 32.
    let mut inv = n0;
    for _ in 0..5 {
        inv = inv.wrapping_mul(2u32.wrapping_sub(n0.wrapping_mul(inv)));
    }
    inv.wrapping_neg()
}

/// Scans `blob` for embedded RSA public keys.
pub fn find_keys(blob: &[u8]) -> Vec<UbootKey> {
    let two_8192 = BigUint::from(1u8) << (MODULUS_LEN * 8 * 2);
    let mut keys = Vec::new();
    let mut offset = 0;
    while offset + 2 * MODULUS_LEN <= blob.len() {
        let modulus_le = &blob[offset..offset + MODULUS_LEN];
        // Cheap gate: odd modulus with its top bit set, i.e. a genuine
        // 4096-bit odd number, before touching big integers.
        if modulus_le[0] & 1 == 1 && modulus_le[MODULUS_LEN - 1] & 0x80 != 0 {
            let rr_le = &blob[offset + MODULUS_LEN..offset + 2 * MODULUS_LEN];
            let n = BigUint::from_bytes_le(modulus_le);
            let rr = BigUint::from_bytes_le(rr_le);
            if rr < n
                && &two_8192 % &n == rr
                && let Ok(public_key) = pki::public_key(&n.to_bytes_be(), EXPONENT)
            {
                keys.push(UbootKey {
                    modulus_offset: offset,
                    rr_offset: offset + MODULUS_LEN,
                    n0inv: montgomery_n0inv(modulus_le),
                    public_key,
                });
            }
        }
        offset += ALIGN;
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::traits::PublicKeyParts;

    /// Lays a key out the way U-Boot does, inside some surrounding bytes.
    fn embed(key: &RsaPublicKey, prefix: usize) -> Vec<u8> {
        let n = key.n();
        let mut n_le = n.to_bytes_le();
        n_le.resize(MODULUS_LEN, 0);
        let rr = (BigUint::from(1u8) << (MODULUS_LEN * 8 * 2)) % n;
        let mut rr_le = rr.to_bytes_le();
        rr_le.resize(MODULUS_LEN, 0);

        let mut blob = vec![0xffu8; prefix];
        blob.extend_from_slice(&n_le);
        blob.extend_from_slice(&rr_le);
        blob.extend_from_slice(&[0u8; 16]);
        blob
    }

    // A 4096-bit test modulus (N = p*q with small-ish factors is enough to
    // exercise the shape test; e is irrelevant to the search).
    fn big_key() -> RsaPublicKey {
        // Build N as an odd 4096-bit number from a fixed pattern.
        let mut n_le = vec![0u8; MODULUS_LEN];
        for (i, b) in n_le.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37).wrapping_add(3);
        }
        n_le[0] |= 1;
        n_le[MODULUS_LEN - 1] |= 0x80;
        RsaPublicKey::new(BigUint::from_bytes_le(&n_le), BigUint::from(EXPONENT)).unwrap()
    }

    #[test]
    fn finds_an_embedded_key() {
        let key = big_key();
        let blob = embed(&key, 0x40);
        let found = find_keys(&blob);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].modulus_offset, 0x40);
        assert_eq!(found[0].rr_offset, 0x40 + MODULUS_LEN);
        assert_eq!(found[0].public_key.n(), key.n());
    }

    #[test]
    fn ignores_random_bytes() {
        let mut blob = vec![0u8; 4096];
        for (i, b) in blob.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(91).wrapping_add(7) | 1;
        }
        assert!(find_keys(&blob).is_empty());
    }

    #[test]
    fn n0inv_is_negative_inverse() {
        let modulus_le = big_key().n().to_bytes_le();
        let inv = montgomery_n0inv(&modulus_le);
        let n0 = u32::from_le_bytes(modulus_le[..4].try_into().unwrap());
        // n0 * (-n0inv) == 1 mod 2^32  ->  n0 * n0inv == -1 mod 2^32
        assert_eq!(n0.wrapping_mul(inv), u32::MAX);
    }
}
