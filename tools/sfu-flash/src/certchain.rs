//! Verifies the certificate chain of trust inside a firmware image package.
//!
//! The chain follows the Trusted Firmware-A TBBR model. Every certificate is
//! self-issued and signed with its own subject key; the trust flows through
//! public keys carried in extensions:
//!
//! - the trusted key certificate holds the trusted-world and non-trusted-world
//!   public keys;
//! - the SoC and non-trusted key certificates are signed by those world keys
//!   and each carries the public key of its content certificate;
//! - the content certificates carry the SHA-256 digest of the image they
//!   authenticate (BL2 in the trusted boot firmware certificate, BL33 in the
//!   non-trusted firmware content certificate).
//!
//! This checks internal consistency only. A platform can additionally bind the
//! root key through one-time-programmable memory, in which case a package with
//! a different root is rejected regardless of what this reports.

use rsa::RsaPublicKey;

use crate::bail;
use crate::der::{self, Tlv};
use crate::error::Result;
use crate::fip::Fip;
use crate::pki;
use crate::x509::Certificate;

// ARM TBBR extension object identifiers (enterprise arc 4128.2100).
const TRUSTED_NV: &str = "1.3.6.1.4.1.4128.2100.1";
const NON_TRUSTED_NV: &str = "1.3.6.1.4.1.4128.2100.2";
const TRUSTED_BOOT_FW_HASH: &str = "1.3.6.1.4.1.4128.2100.201";
const TRUSTED_WORLD_PK: &str = "1.3.6.1.4.1.4128.2100.302";
const NON_TRUSTED_WORLD_PK: &str = "1.3.6.1.4.1.4128.2100.303";
const SOC_FW_CONTENT_PK: &str = "1.3.6.1.4.1.4128.2100.501";
const NON_TRUSTED_FW_CONTENT_PK: &str = "1.3.6.1.4.1.4128.2100.1101";
const NON_TRUSTED_BOOTLOADER_HASH: &str = "1.3.6.1.4.1.4128.2100.1201";

/// One checked link, with a short result line.
pub struct Step {
    pub ok: bool,
    pub text: String,
}

/// Outcome of verifying a whole package.
pub struct ChainResult {
    pub steps: Vec<Step>,
    pub all_ok: bool,
}

/// Reads an RSA public key out of a public-key extension (an SPKI value).
fn ext_key(cert: &Certificate, oid: &str) -> Result<RsaPublicKey> {
    match cert.extension(oid) {
        Some(ext) => pki::read_public_key(&ext.value),
        None => bail!("certificate is missing extension {oid}"),
    }
}

/// Reads the digest out of a hash extension (a DER DigestInfo).
fn ext_digest(cert: &Certificate, oid: &str) -> Result<Vec<u8>> {
    let ext = match cert.extension(oid) {
        Some(ext) => ext,
        None => bail!("certificate is missing extension {oid}"),
    };
    let info = Tlv::parse(&ext.value)?;
    let parts = info.children_of(der::SEQUENCE)?;
    match parts.as_slice() {
        [_alg, digest] => Ok(digest.expect(der::OCTET_STRING)?.to_vec()),
        _ => bail!("malformed hash extension {oid}"),
    }
}

/// Refuses any anti-rollback counter other than zero. A non-zero counter in an
/// accepted certificate can burn one-time-programmable bits on a device.
pub fn nv_counter_is_zero(cert: &Certificate, oid: &str) -> Result<bool> {
    match cert.extension(oid) {
        Some(ext) => {
            let value = Tlv::parse(&ext.value)?;
            Ok(value.expect(der::INTEGER)?.iter().all(|&b| b == 0))
        }
        None => Ok(true),
    }
}

struct Checker<'a> {
    package: &'a [u8],
    fip: &'a Fip,
    steps: Vec<Step>,
    all_ok: bool,
}

impl Checker<'_> {
    fn record(&mut self, ok: bool, text: impl Into<String>) {
        self.all_ok &= ok;
        self.steps.push(Step {
            ok,
            text: text.into(),
        });
    }

    fn cert(&self, stem: &str) -> Result<Certificate> {
        match self.fip.payload_of(self.package, stem) {
            Some(der) => Certificate::parse(der),
            None => bail!("package has no {stem}"),
        }
    }

    /// Checks a certificate's self-signature and its anti-rollback counters.
    fn self_signed(&mut self, stem: &str, cert: &Certificate) {
        let ok = cert.signed_by(&cert.public_key);
        self.record(ok, format!("{stem}: self-signature {}", yn(ok)));
        for oid in [TRUSTED_NV, NON_TRUSTED_NV] {
            match nv_counter_is_zero(cert, oid) {
                Ok(true) => {}
                Ok(false) => {
                    self.record(false, format!("{stem}: anti-rollback counter is not zero"))
                }
                Err(e) => self.record(false, format!("{stem}: {e}")),
            }
        }
    }

    /// Checks that `cert`'s subject key equals a key advertised by a parent.
    fn keyed_by(&mut self, stem: &str, cert: &Certificate, parent: &str, expected: &RsaPublicKey) {
        let ok = &cert.public_key == expected;
        self.record(ok, format!("{stem}: key matches {parent} {}", yn(ok)));
    }

    fn digest(&mut self, stem: &str, cert: &Certificate, oid: &str, image: &str) {
        let payload = self.fip.payload_of(self.package, image);
        let claimed = ext_digest(cert, oid);
        match (payload, claimed) {
            (Some(bytes), Ok(digest)) => {
                let ok = digest == pki::sha256(bytes);
                self.record(ok, format!("{stem}: {image} digest {}", yn(ok)));
            }
            (None, Ok(_)) => self.record(
                true,
                format!("{stem}: {image} digest present, no payload to compare"),
            ),
            (_, Err(e)) => self.record(false, format!("{stem}: {e}")),
        }
    }

    fn run(&mut self) -> Result<()> {
        let root = self.cert("trusted-key-cert")?;
        self.self_signed("trusted-key-cert", &root);

        // Trusted boot branch: BL2, rooted directly in the root key.
        let tb = self.cert("tb-fw-cert")?;
        self.self_signed("tb-fw-cert", &tb);
        self.keyed_by("tb-fw-cert", &tb, "root key", &root.public_key);
        self.digest("tb-fw-cert", &tb, TRUSTED_BOOT_FW_HASH, "bl2");

        // SoC branch, under the trusted-world key. No BL31 payload here.
        let trusted_world = ext_key(&root, TRUSTED_WORLD_PK)?;
        if let Ok(soc_key) = self.cert("soc-fw-key-cert") {
            self.self_signed("soc-fw-key-cert", &soc_key);
            self.keyed_by(
                "soc-fw-key-cert",
                &soc_key,
                "trusted-world key",
                &trusted_world,
            );
            let soc_content = ext_key(&soc_key, SOC_FW_CONTENT_PK)?;
            if let Ok(soc) = self.cert("soc-fw-cert") {
                self.self_signed("soc-fw-cert", &soc);
                self.keyed_by("soc-fw-cert", &soc, "soc-fw-key-cert key", &soc_content);
            }
        }

        // Non-trusted branch, under the non-trusted-world key: BL33.
        let non_trusted_world = ext_key(&root, NON_TRUSTED_WORLD_PK)?;
        let nt_key = self.cert("nt-fw-key-cert")?;
        self.self_signed("nt-fw-key-cert", &nt_key);
        self.keyed_by(
            "nt-fw-key-cert",
            &nt_key,
            "non-trusted-world key",
            &non_trusted_world,
        );
        let nt_content = ext_key(&nt_key, NON_TRUSTED_FW_CONTENT_PK)?;
        let nt = self.cert("nt-fw-cert")?;
        self.self_signed("nt-fw-cert", &nt);
        self.keyed_by("nt-fw-cert", &nt, "nt-fw-key-cert key", &nt_content);
        self.digest("nt-fw-cert", &nt, NON_TRUSTED_BOOTLOADER_HASH, "bl33");
        Ok(())
    }
}

fn yn(ok: bool) -> &'static str {
    if ok { "OK" } else { "FAILED" }
}

/// Verifies the chain of trust of the package that starts at `package`.
pub fn verify(fip: &Fip, package: &[u8]) -> Result<ChainResult> {
    let mut checker = Checker {
        package,
        fip,
        steps: Vec::new(),
        all_ok: true,
    };
    checker.run()?;
    Ok(ChainResult {
        steps: checker.steps,
        all_ok: checker.all_ok,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_and_counter_helpers() {
        // A content certificate carrying a zero counter and a known digest.
        let digest = pki::sha256(b"payload");
        let info = der::sequence(&[
            der::sequence(&[der::oid("2.16.840.1.101.3.4.2.1").unwrap(), der::null()]),
            der::octet_string(&digest),
        ]);
        let cert_der = crate::x509::build(
            &[1],
            "Non-Trusted Firmware Content Certificate",
            &crate::resign::tests::validity(),
            &pki::tests::test_key(0).to_public_key(),
            &[
                crate::x509::extension(NON_TRUSTED_NV, true, der::integer(&[0])).unwrap(),
                crate::x509::extension(NON_TRUSTED_BOOTLOADER_HASH, true, info).unwrap(),
            ],
            &pki::tests::test_key(0),
        )
        .unwrap();
        let cert = Certificate::parse(&cert_der).unwrap();
        assert_eq!(
            ext_digest(&cert, NON_TRUSTED_BOOTLOADER_HASH).unwrap(),
            digest
        );
        assert!(nv_counter_is_zero(&cert, NON_TRUSTED_NV).unwrap());

        let bad = crate::x509::build(
            &[1],
            "x",
            &crate::resign::tests::validity(),
            &pki::tests::test_key(0).to_public_key(),
            &[crate::x509::extension(NON_TRUSTED_NV, true, der::integer(&[1])).unwrap()],
            &pki::tests::test_key(0),
        )
        .unwrap();
        assert!(!nv_counter_is_zero(&Certificate::parse(&bad).unwrap(), NON_TRUSTED_NV).unwrap());
    }
}
