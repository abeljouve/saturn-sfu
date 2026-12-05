//! The slice of X.509 that a Trusted Firmware-A certificate uses: parse one,
//! read its extensions, and build one in the shape the TF-A `cert_create`
//! tool produces.
//!
//! Every certificate here is self-issued (issuer equal to subject) and signed
//! with its own subject key. Authentication is RSASSA-PKCS1-v1_5 with SHA-256
//! over the `TBSCertificate`.

use rsa::{RsaPrivateKey, RsaPublicKey};

use crate::bail;
use crate::der::{self, Tlv};
use crate::error::Result;
use crate::pki;

/// The object identifier of the X.509 common name attribute.
const COMMON_NAME: &str = "2.5.4.3";
const SUBJECT_KEY_ID: &str = "2.5.29.14";
const AUTHORITY_KEY_ID: &str = "2.5.29.35";
const BASIC_CONSTRAINTS: &str = "2.5.29.19";
/// AlgorithmIdentifier for `sha256WithRSAEncryption`, with its NULL parameter.
const SHA256_RSA_ALG: &[u8] = &[
    0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b, 0x05, 0x00,
];

/// One parsed certificate extension.
#[derive(Debug, Clone)]
pub struct Extension {
    pub oid: String,
    pub critical: bool,
    pub value: Vec<u8>,
}

/// A parsed certificate, keeping the bytes needed to re-verify and rebuild it.
#[derive(Debug, Clone)]
pub struct Certificate {
    /// The signed `TBSCertificate`, exactly as it appears in the DER.
    pub tbs_der: Vec<u8>,
    pub serial: Vec<u8>,
    pub subject_cn: String,
    /// The `Validity` SEQUENCE, kept verbatim so a rebuild can reuse it.
    pub validity_der: Vec<u8>,
    pub public_key: RsaPublicKey,
    pub signature: Vec<u8>,
    pub extensions: Vec<Extension>,
}

impl Certificate {
    /// Parses a DER certificate.
    pub fn parse(der_bytes: &[u8]) -> Result<Certificate> {
        let top = Tlv::parse(der_bytes)?;
        let items = top.children_of(der::SEQUENCE)?;
        let [tbs, _alg, sig] = items.as_slice() else {
            bail!("certificate is not a three-field SEQUENCE");
        };
        let signature = strip_bit_string(sig.expect(der::BIT_STRING)?)?.to_vec();

        let fields = tbs.children_of(der::SEQUENCE)?;
        if fields.len() < 8 {
            bail!("TBSCertificate has too few fields");
        }
        let serial = fields[1].expect(der::INTEGER)?.to_vec();
        let subject_cn = common_name(&fields[5])?;
        let validity_der = fields[4].der.to_vec();
        let public_key = pki::read_public_key(fields[6].der)?;

        let mut extensions = Vec::new();
        let ext_container = fields[7].children_of(der::context(3))?;
        let [ext_seq] = ext_container.as_slice() else {
            bail!("extensions field is malformed");
        };
        for ext in ext_seq.children_of(der::SEQUENCE)? {
            let parts = ext.children_of(der::SEQUENCE)?;
            let oid = der::oid_to_string(parts[0].expect(der::OID)?)?;
            let (critical, value) = match parts.as_slice() {
                [_, crit, val] => (
                    crit.expect(der::BOOLEAN)? == [0xff],
                    val.expect(der::OCTET_STRING)?,
                ),
                [_, val] => (false, val.expect(der::OCTET_STRING)?),
                _ => bail!("extension {oid} is malformed"),
            };
            extensions.push(Extension {
                oid,
                critical,
                value: value.to_vec(),
            });
        }

        Ok(Certificate {
            tbs_der: tbs.der.to_vec(),
            serial,
            subject_cn,
            validity_der,
            public_key,
            signature,
            extensions,
        })
    }

    /// True when the certificate's signature verifies under `key`.
    pub fn signed_by(&self, key: &RsaPublicKey) -> bool {
        pki::verify(key, &self.tbs_der, &self.signature)
    }

    pub fn extension(&self, oid: &str) -> Option<&Extension> {
        self.extensions.iter().find(|e| e.oid == oid)
    }
}

/// Returns the content of a BIT STRING, requiring no unused bits.
fn strip_bit_string(value: &[u8]) -> Result<&[u8]> {
    match value.split_first() {
        Some((0, rest)) => Ok(rest),
        _ => bail!("BIT STRING with unused bits is not supported here"),
    }
}

/// Reads the common name out of a `Name` (`SEQUENCE OF RDN`).
fn common_name(name: &Tlv) -> Result<String> {
    for rdn in name.children_of(der::SEQUENCE)? {
        for attr in rdn.children_of(der::SET)? {
            let kv = attr.children_of(der::SEQUENCE)?;
            if kv.len() == 2 && der::oid_to_string(kv[0].expect(der::OID)?)? == COMMON_NAME {
                return Ok(String::from_utf8_lossy(kv[1].expect(der::UTF8_STRING)?).into_owned());
            }
        }
    }
    bail!("certificate name has no common name")
}

// --- Building, in the cert_create shape ------------------------------------

/// Encodes a `Name` holding a single common name.
fn name(cn: &str) -> Result<Vec<u8>> {
    Ok(der::sequence(&[der::set(&[der::sequence(&[
        der::oid(COMMON_NAME)?,
        der::utf8_string(cn),
    ])])]))
}

/// A complete `Extension` SEQUENCE.
pub fn extension(oid: &str, critical: bool, value: Vec<u8>) -> Result<Vec<u8>> {
    let mut items = vec![der::oid(oid)?];
    if critical {
        items.push(der::boolean(true));
    }
    items.push(der::octet_string(&value));
    Ok(der::sequence(&items))
}

/// The subject key identifier extension, keyed on `subject`.
pub fn subject_key_id(subject: &RsaPublicKey) -> Result<Vec<u8>> {
    extension(
        SUBJECT_KEY_ID,
        false,
        der::octet_string(&pki::key_identifier(subject)),
    )
}

/// The authority key identifier extension for a self-issued certificate.
pub fn authority_key_id(subject: &RsaPublicKey) -> Result<Vec<u8>> {
    let keyid = der::encode(der::context(0), &pki::key_identifier(subject));
    extension(AUTHORITY_KEY_ID, false, der::sequence(&[keyid]))
}

/// The empty basic-constraints extension these certificates carry.
pub fn basic_constraints() -> Result<Vec<u8>> {
    extension(BASIC_CONSTRAINTS, false, der::sequence(&[]))
}

/// Assembles and signs a certificate. `extensions` are complete `Extension`
/// SEQUENCEs in the order they should appear. The certificate is self-issued,
/// so the one common name is both issuer and subject.
pub fn build(
    serial: &[u8],
    common_name: &str,
    validity_der: &[u8],
    subject: &RsaPublicKey,
    extensions: &[Vec<u8>],
    signer: &RsaPrivateKey,
) -> Result<Vec<u8>> {
    let name = name(common_name)?;
    let tbs = der::sequence(&[
        der::explicit(0, &der::integer(&[2])), // version v3
        der::integer(serial),
        SHA256_RSA_ALG.to_vec(),
        name.clone(),
        validity_der.to_vec(),
        name,
        pki::spki_der(subject),
        der::explicit(3, &der::sequence(extensions)),
    ]);
    let signature = pki::sign(signer, &tbs)?;
    Ok(der::sequence(&[
        tbs,
        SHA256_RSA_ALG.to_vec(),
        der::bit_string(&signature),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::RsaPrivateKey;

    fn validity() -> Vec<u8> {
        der::sequence(&[
            der::encode(der::UTC_TIME, b"201015114816Z"),
            der::encode(der::UTC_TIME, b"401010114816Z"),
        ])
    }

    fn sample(signer: &RsaPrivateKey, subject: &RsaPublicKey) -> Vec<u8> {
        build(
            &[0x12, 0x34, 0x56, 0x78],
            "Trusted Key Certificate",
            &validity(),
            subject,
            &[
                subject_key_id(subject).unwrap(),
                authority_key_id(subject).unwrap(),
                basic_constraints().unwrap(),
                extension("1.3.6.1.4.1.4128.2100.1", true, der::integer(&[0])).unwrap(),
            ],
            signer,
        )
        .unwrap()
    }

    #[test]
    fn builds_a_self_signed_certificate() {
        let key = pki::tests::test_key(0);
        let der_bytes = sample(&key, &key.to_public_key());
        let cert = Certificate::parse(&der_bytes).unwrap();
        assert_eq!(cert.subject_cn, "Trusted Key Certificate");
        assert_eq!(cert.public_key, key.to_public_key());
        assert!(cert.signed_by(&key.to_public_key()));
        assert!(!cert.signed_by(&pki::tests::test_key(1).to_public_key()));
    }

    #[test]
    fn carries_the_expected_extensions() {
        let key = pki::tests::test_key(0);
        let cert = Certificate::parse(&sample(&key, &key.to_public_key())).unwrap();
        let ski = cert.extension(SUBJECT_KEY_ID).unwrap();
        assert!(!ski.critical);
        assert_eq!(
            ski.value,
            der::octet_string(&pki::key_identifier(&key.to_public_key()))
        );
        let nv = cert.extension("1.3.6.1.4.1.4128.2100.1").unwrap();
        assert!(nv.critical);
        assert_eq!(nv.value, der::integer(&[0]));
    }
}
