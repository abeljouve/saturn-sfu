//! RSA helpers built on the `rsa` crate: the one place that talks to it.
//!
//! Every vendor signature here is RSASSA-PKCS1-v1_5 with SHA-256, so the
//! module exposes exactly that, plus the key handling the re-signing path
//! needs (generation, reading PEM or DER keys, and byte-exact `RSAPublicKey`
//! and `SubjectPublicKeyInfo` encodings).

use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use rsa::traits::PublicKeyParts;
use rsa::{BigUint, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256};

use crate::bail;
use crate::der;
use crate::error::{Error, Result};

/// SHA-256 of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Builds a public key from a big-endian modulus and an exponent.
pub fn public_key(modulus_be: &[u8], exponent: u64) -> Result<RsaPublicKey> {
    RsaPublicKey::new(BigUint::from_bytes_be(modulus_be), BigUint::from(exponent))
        .map_err(|e| Error::new(format!("invalid RSA public key: {e}")))
}

/// Reads a public key from PEM or DER `SubjectPublicKeyInfo`.
pub fn read_public_key(bytes: &[u8]) -> Result<RsaPublicKey> {
    if bytes.starts_with(b"-----") {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| Error::new("public key is not valid UTF-8 text"))?;
        RsaPublicKey::from_public_key_pem(text)
            .map_err(|e| Error::new(format!("cannot read PEM public key: {e}")))
    } else {
        RsaPublicKey::from_public_key_der(bytes)
            .map_err(|e| Error::new(format!("cannot read DER public key: {e}")))
    }
}

/// Reads a private key from a PEM or DER file, PKCS#8 or PKCS#1.
pub fn read_private_key(bytes: &[u8]) -> Result<RsaPrivateKey> {
    if bytes.starts_with(b"-----") {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| Error::new("private key is not valid UTF-8 text"))?;
        RsaPrivateKey::from_pkcs8_pem(text)
            .or_else(|_| RsaPrivateKey::from_pkcs1_pem(text))
            .map_err(|e| Error::new(format!("cannot read PEM private key: {e}")))
    } else {
        RsaPrivateKey::from_pkcs8_der(bytes)
            .or_else(|_| RsaPrivateKey::from_pkcs1_der(bytes))
            .map_err(|e| Error::new(format!("cannot read DER private key: {e}")))
    }
}

/// Generates a fresh RSA private key.
pub fn generate(bits: usize) -> Result<RsaPrivateKey> {
    RsaPrivateKey::new(&mut rand::rngs::OsRng, bits)
        .map_err(|e| Error::new(format!("RSA key generation failed: {e}")))
}

/// Verifies an RSASSA-PKCS1-v1_5 SHA-256 signature over `message`.
pub fn verify(key: &RsaPublicKey, message: &[u8], signature: &[u8]) -> bool {
    key.verify(Pkcs1v15Sign::new::<Sha256>(), &sha256(message), signature)
        .is_ok()
}

/// Signs `message` with RSASSA-PKCS1-v1_5 and SHA-256.
pub fn sign(key: &RsaPrivateKey, message: &[u8]) -> Result<Vec<u8>> {
    key.sign(Pkcs1v15Sign::new::<Sha256>(), &sha256(message))
        .map_err(|e| Error::new(format!("signing failed: {e}")))
}

/// Big-endian modulus of a public key, without a leading zero.
pub fn modulus_be(key: &RsaPublicKey) -> Vec<u8> {
    key.n().to_bytes_be()
}

/// Public exponent of a key, as the small integer it always is here.
pub fn exponent(key: &RsaPublicKey) -> Result<u64> {
    let bytes = key.e().to_bytes_be();
    if bytes.len() > 8 {
        bail!("RSA public exponent is too large");
    }
    let mut value = 0u64;
    for b in bytes {
        value = (value << 8) | u64::from(b);
    }
    Ok(value)
}

/// `RSAPublicKey ::= SEQUENCE { modulus INTEGER, publicExponent INTEGER }`.
pub fn rsa_public_key_der(key: &RsaPublicKey) -> Vec<u8> {
    der::sequence(&[
        der::integer(&key.n().to_bytes_be()),
        der::integer(&key.e().to_bytes_be()),
    ])
}

/// `SubjectPublicKeyInfo` for an RSA key, encoded exactly as OpenSSL does.
pub fn spki_der(key: &RsaPublicKey) -> Vec<u8> {
    let algorithm = der::sequence(&[
        der::oid("1.2.840.113549.1.1.1").unwrap(), // rsaEncryption
        der::null(),
    ]);
    der::sequence(&[algorithm, der::bit_string(&rsa_public_key_der(key))])
}

/// The X.509 key identifier: SHA-1 of the `RSAPublicKey` encoding.
pub fn key_identifier(key: &RsaPublicKey) -> [u8; 20] {
    crate::sha1::digest(&rsa_public_key_der(key))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Three distinct RSA-2048 private keys, so tests avoid slow generation.
    pub(crate) const TEST_KEYS: [&str; 3] = [KEY1, KEY2, KEY3];

    pub(crate) fn test_key(n: usize) -> RsaPrivateKey {
        read_private_key(TEST_KEYS[n].as_bytes()).unwrap()
    }

    #[test]
    fn sign_then_verify() {
        let key = test_key(0);
        let sig = sign(&key, b"saturn").unwrap();
        assert!(verify(&key.to_public_key(), b"saturn", &sig));
        assert!(!verify(&key.to_public_key(), b"saturn!", &sig));
    }

    #[test]
    fn components_round_trip() {
        let pubk = test_key(1).to_public_key();
        assert_eq!(exponent(&pubk).unwrap(), 65537);
        let rebuilt = public_key(&modulus_be(&pubk), 65537).unwrap();
        assert_eq!(rebuilt, pubk);
    }

    #[test]
    fn spki_is_self_describing() {
        let pubk = test_key(2).to_public_key();
        let der = spki_der(&pubk);
        assert_eq!(read_public_key(&der).unwrap(), pubk);
    }

    const KEY1: &str = include_str!("testdata/key1.pem");
    const KEY2: &str = include_str!("testdata/key2.pem");
    const KEY3: &str = include_str!("testdata/key3.pem");
}
