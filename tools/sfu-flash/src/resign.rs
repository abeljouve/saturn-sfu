//! Rebuilds a re-signed firmware image package, and patches a flash dump to
//! carry it.
//!
//! A re-signed package carries a brand-new root key, so the whole certificate
//! chain is regenerated under it: keeping the original trusted boot firmware
//! certificate, which is rooted in the vendor key, next to a new trusted key
//! certificate would leave two different roots in one package. BL2 and BL33
//! payloads are preserved (either may be replaced), and the trusted boot
//! firmware certificate simply carries the SHA-256 digest of the BL2 that is
//! in the package.
//!
//! Every certificate is produced in the shape of the TF-A `cert_create` tool:
//! same fields, same extension object identifiers and critical flags, with the
//! common name and validity copied from the certificate being replaced. The
//! anti-rollback counters are forced to zero and a non-zero counter in the
//! input is refused, because an accepted counter above the device value can
//! burn one-time-programmable bits.

use std::fs;
use std::path::Path;

use rand::RngCore;
use rsa::{RsaPrivateKey, RsaPublicKey};

use crate::bail;
use crate::certchain::nv_counter_is_zero;
use crate::der;
use crate::error::{Error, Result};
use crate::fip::Fip;
use crate::gpt;
use crate::pki;
use crate::x509::{self, Certificate};

const SKI_OID: &str = "2.5.29.14";
const AKI_OID: &str = "2.5.29.35";
const NV_OIDS: [&str; 2] = ["1.3.6.1.4.1.4128.2100.1", "1.3.6.1.4.1.4128.2100.2"];

/// One freshly generated key for each role in the chain of trust.
pub struct KeySet {
    pub root: RsaPrivateKey,
    pub trusted_world: RsaPrivateKey,
    pub non_trusted_world: RsaPrivateKey,
    pub soc_content: RsaPrivateKey,
    pub nt_content: RsaPrivateKey,
}

/// Names of the key files read from or written to the key directory.
const KEY_FILES: [&str; 5] = [
    "root.pem",
    "trusted-world.pem",
    "non-trusted-world.pem",
    "soc-content.pem",
    "nt-content.pem",
];

impl KeySet {
    /// Loads the keys from `dir` if present, generating and saving any that are
    /// missing. With no directory, generates ephemeral keys.
    pub fn load_or_generate(dir: Option<&Path>) -> Result<KeySet> {
        let mut keys = Vec::with_capacity(5);
        for name in KEY_FILES {
            keys.push(load_or_generate_one(dir, name)?);
        }
        let mut it = keys.into_iter();
        Ok(KeySet {
            root: it.next().unwrap(),
            trusted_world: it.next().unwrap(),
            non_trusted_world: it.next().unwrap(),
            soc_content: it.next().unwrap(),
            nt_content: it.next().unwrap(),
        })
    }
}

fn load_or_generate_one(dir: Option<&Path>, name: &str) -> Result<RsaPrivateKey> {
    if let Some(dir) = dir {
        let path = dir.join(name);
        if path.exists() {
            return pki::read_private_key(&fs::read(&path)?).map_err(|e| e.context(path.display()));
        }
        let key = pki::generate(2048)?;
        fs::create_dir_all(dir)?;
        use rsa::pkcs8::{EncodePrivateKey, LineEnding};
        let pem = key
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|e| Error::new(format!("cannot encode key: {e}")))?;
        fs::write(&path, pem.as_bytes()).map_err(|e| Error::from(e).context(path.display()))?;
        Ok(key)
    } else {
        pki::generate(2048)
    }
}

/// What to replace when re-signing.
#[derive(Default)]
pub struct Replacements {
    pub bl33: Option<Vec<u8>>,
    pub bl2: Option<Vec<u8>>,
}

/// Returns an 8-byte random positive serial number.
fn random_serial() -> [u8; 8] {
    let mut serial = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut serial);
    serial[0] &= 0x7f; // keep it a short, positive INTEGER
    serial[0] |= 0x40;
    serial
}

/// `DigestInfo` for a SHA-256 digest, the value of a hash extension.
fn digest_info(digest: &[u8]) -> Vec<u8> {
    der::sequence(&[
        der::sequence(&[der::oid("2.16.840.1.101.3.4.2.1").unwrap(), der::null()]),
        der::octet_string(digest),
    ])
}

/// Rebuilds one certificate from the original, keeping its shape but swapping
/// in new keys, digests and signature.
fn regenerate(
    original_der: &[u8],
    subject: &RsaPublicKey,
    signer: &RsaPrivateKey,
    pk_subs: &[(&str, &RsaPublicKey)],
    hash_subs: &[(&str, &[u8])],
) -> Result<Vec<u8>> {
    let original = Certificate::parse(original_der)?;
    let mut extensions = Vec::with_capacity(original.extensions.len());
    for ext in &original.extensions {
        let oid = ext.oid.as_str();
        let encoded = if oid == SKI_OID {
            x509::subject_key_id(subject)?
        } else if oid == AKI_OID {
            x509::authority_key_id(subject)?
        } else if NV_OIDS.contains(&oid) {
            if !nv_counter_is_zero(&original, oid)? {
                bail!("refusing to re-sign: {oid} anti-rollback counter is not zero");
            }
            x509::extension(oid, ext.critical, der::integer(&[0]))?
        } else if let Some((_, key)) = pk_subs.iter().find(|(o, _)| *o == oid) {
            x509::extension(oid, ext.critical, pki::spki_der(key))?
        } else if let Some((_, digest)) = hash_subs.iter().find(|(o, _)| *o == oid) {
            x509::extension(oid, ext.critical, digest_info(digest))?
        } else {
            x509::extension(oid, ext.critical, ext.value.clone())?
        };
        extensions.push(encoded);
    }
    x509::build(
        &random_serial(),
        &original.subject_cn,
        &original.validity_der,
        subject,
        &extensions,
        signer,
    )
}

/// Produces a re-signed package from the original `package` and its `fip`.
pub fn resign(package: &[u8], fip: &Fip, keys: &KeySet, repl: &Replacements) -> Result<Vec<u8>> {
    let payload = |stem: &str| -> Result<&[u8]> {
        fip.payload_of(package, stem)
            .ok_or_else(|| Error::new(format!("package has no {stem}")))
    };

    let bl2: Vec<u8> = match &repl.bl2 {
        Some(b) => b.clone(),
        None => payload("bl2")?.to_vec(),
    };
    let bl33: Vec<u8> = match &repl.bl33 {
        Some(b) => b.clone(),
        None => payload("bl33")?.to_vec(),
    };
    let bl2_digest = pki::sha256(&bl2);
    let bl33_digest = pki::sha256(&bl33);

    let root_pub = keys.root.to_public_key();
    let tw_pub = keys.trusted_world.to_public_key();
    let ntw_pub = keys.non_trusted_world.to_public_key();
    let soc_pub = keys.soc_content.to_public_key();
    let nt_pub = keys.nt_content.to_public_key();

    let trusted_key_cert = regenerate(
        payload("trusted-key-cert")?,
        &root_pub,
        &keys.root,
        &[
            ("1.3.6.1.4.1.4128.2100.302", &tw_pub),
            ("1.3.6.1.4.1.4128.2100.303", &ntw_pub),
        ],
        &[],
    )?;
    let tb_fw_cert = regenerate(
        payload("tb-fw-cert")?,
        &root_pub,
        &keys.root,
        &[],
        &[("1.3.6.1.4.1.4128.2100.201", &bl2_digest)],
    )?;
    let soc_key_cert = regenerate(
        payload("soc-fw-key-cert")?,
        &tw_pub,
        &keys.trusted_world,
        &[("1.3.6.1.4.1.4128.2100.501", &soc_pub)],
        &[],
    )?;
    let soc_cert = regenerate(
        payload("soc-fw-cert")?,
        &soc_pub,
        &keys.soc_content,
        &[],
        &[], // SoC hash kept verbatim: no BL31 payload exists
    )?;
    let nt_key_cert = regenerate(
        payload("nt-fw-key-cert")?,
        &ntw_pub,
        &keys.non_trusted_world,
        &[("1.3.6.1.4.1.4128.2100.1101", &nt_pub)],
        &[],
    )?;
    let nt_cert = regenerate(
        payload("nt-fw-cert")?,
        &nt_pub,
        &keys.nt_content,
        &[],
        &[("1.3.6.1.4.1.4128.2100.1201", &bl33_digest)],
    )?;

    // Rebuild in the original entry order, with new payloads where regenerated.
    let mut items: Vec<([u8; 16], &[u8])> = Vec::with_capacity(fip.entries.len());
    for entry in &fip.entries {
        let bytes: &[u8] = match entry.stem() {
            Some("bl2") => &bl2,
            Some("bl33") => &bl33,
            Some("trusted-key-cert") => &trusted_key_cert,
            Some("tb-fw-cert") => &tb_fw_cert,
            Some("soc-fw-key-cert") => &soc_key_cert,
            Some("soc-fw-cert") => &soc_cert,
            Some("nt-fw-key-cert") => &nt_key_cert,
            Some("nt-fw-cert") => &nt_cert,
            _ => fip.payload(package, entry)?,
        };
        items.push((entry.uuid, bytes));
    }
    Ok(crate::fip::build(fip.serial_number, fip.flags, &items))
}

/// The package that starts the input, whether the input is a bare package or a
/// flash dump whose bootloader area holds a `fip0` entry.
pub fn locate(data: &[u8]) -> Result<Vec<u8>> {
    if let Some(fip) = Fip::parse(data)? {
        return Ok(data[..fip.size].to_vec());
    }
    if let Some(entries) = gpt::parse(data)?
        && let Some(entry) = entries.iter().find(|e| e.name == "fip0")
    {
        let area = crate::bytes::slice(data, entry.offset, entry.size)?;
        if let Some(fip) = Fip::parse(area)? {
            return Ok(area[..fip.size].to_vec());
        }
    }
    bail!("input holds no firmware image package")
}

/// Replaces both `fip0` and `fip1` in a copy of `dump` with `new_fip`,
/// refusing to overflow the GUID partition table entry.
pub fn patch_dump(dump: &[u8], new_fip: &[u8]) -> Result<Vec<u8>> {
    let entries =
        gpt::parse(dump)?.ok_or_else(|| Error::new("dump has no GUID partition table"))?;
    let mut out = dump.to_vec();
    for name in ["fip0", "fip1"] {
        let entry = entries
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| Error::new(format!("dump has no {name} entry")))?;
        if new_fip.len() > entry.size {
            bail!(
                "re-signed package is 0x{:x} bytes, 0x{:x} too large for the {name} entry (0x{:x})",
                new_fip.len(),
                new_fip.len() - entry.size,
                entry.size
            );
        }
        // Erase the old package, then write the new one at the entry start.
        let old_len =
            Fip::parse(&out[entry.offset..entry.offset + entry.size])?.map_or(0, |f| f.size);
        let clear = old_len.max(new_fip.len());
        out[entry.offset..entry.offset + clear].fill(0xff);
        out[entry.offset..entry.offset + new_fip.len()].copy_from_slice(new_fip);
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::certchain;

    pub(crate) fn validity() -> Vec<u8> {
        der::sequence(&[
            der::encode(der::UTC_TIME, b"201015114816Z"),
            der::encode(der::UTC_TIME, b"401010114816Z"),
        ])
    }

    /// Builds a synthetic original cert with the extensions of role `stem`.
    fn original_cert(stem: &str, key: &RsaPrivateKey, exts: Vec<Vec<u8>>) -> Vec<u8> {
        let mut all = vec![
            x509::subject_key_id(&key.to_public_key()).unwrap(),
            x509::authority_key_id(&key.to_public_key()).unwrap(),
            x509::basic_constraints().unwrap(),
        ];
        all.extend(exts);
        x509::build(
            &[1, 2, 3, 4],
            stem,
            &validity(),
            &key.to_public_key(),
            &all,
            key,
        )
        .unwrap()
    }

    fn nv(oid: &str, value: u8) -> Vec<u8> {
        x509::extension(oid, true, der::integer(&[value])).unwrap()
    }

    fn hash_ext(oid: &str, data: &[u8]) -> Vec<u8> {
        x509::extension(oid, true, digest_info(&pki::sha256(data))).unwrap()
    }

    fn pk_ext(oid: &str, key: &RsaPublicKey) -> Vec<u8> {
        x509::extension(oid, true, pki::spki_der(key)).unwrap()
    }

    /// A synthetic but structurally complete original package.
    fn original_package(keys: &KeySet, bl2: &[u8], bl33: &[u8]) -> Vec<u8> {
        let r = &keys.root;
        let tw = &keys.trusted_world;
        let ntw = &keys.non_trusted_world;
        let soc = &keys.soc_content;
        let nt = &keys.nt_content;
        let certs = [
            ("bl2", bl2.to_vec()),
            ("bl33", bl33.to_vec()),
            (
                "trusted-key-cert",
                original_cert(
                    "Trusted Key Certificate",
                    r,
                    vec![
                        nv(NV_OIDS[0], 0),
                        pk_ext("1.3.6.1.4.1.4128.2100.302", &tw.to_public_key()),
                        pk_ext("1.3.6.1.4.1.4128.2100.303", &ntw.to_public_key()),
                    ],
                ),
            ),
            (
                "soc-fw-key-cert",
                // subject/signer = trusted world key
                original_cert(
                    "SoC Firmware Key Certificate",
                    tw,
                    vec![
                        nv(NV_OIDS[0], 0),
                        pk_ext("1.3.6.1.4.1.4128.2100.501", &soc.to_public_key()),
                    ],
                ),
            ),
            (
                "nt-fw-key-cert",
                original_cert(
                    "Non-Trusted Firmware Key Certificate",
                    ntw,
                    vec![
                        nv(NV_OIDS[1], 0),
                        pk_ext("1.3.6.1.4.1.4128.2100.1101", &nt.to_public_key()),
                    ],
                ),
            ),
            (
                "tb-fw-cert",
                original_cert(
                    "Trusted Boot FW Certificate",
                    r,
                    vec![
                        nv(NV_OIDS[0], 0),
                        hash_ext("1.3.6.1.4.1.4128.2100.201", bl2),
                    ],
                ),
            ),
            (
                "soc-fw-cert",
                original_cert(
                    "SoC Firmware Content Certificate",
                    soc,
                    vec![
                        nv(NV_OIDS[0], 0),
                        hash_ext("1.3.6.1.4.1.4128.2100.603", b"no bl31"),
                    ],
                ),
            ),
            (
                "nt-fw-cert",
                original_cert(
                    "Non-Trusted Firmware Content Certificate",
                    nt,
                    vec![
                        nv(NV_OIDS[1], 0),
                        hash_ext("1.3.6.1.4.1.4128.2100.1201", bl33),
                    ],
                ),
            ),
        ];
        let items: Vec<([u8; 16], &[u8])> = certs
            .iter()
            .map(|(s, b)| (crate::fip::uuid_of(s).unwrap(), b.as_slice()))
            .collect();
        crate::fip::build(0x42, 0, &items)
    }

    fn test_keys() -> KeySet {
        KeySet {
            root: pki::tests::test_key(0),
            trusted_world: pki::tests::test_key(1),
            non_trusted_world: pki::tests::test_key(2),
            soc_content: pki::tests::test_key(0),
            nt_content: pki::tests::test_key(1),
        }
    }

    #[test]
    fn resigned_chain_verifies() {
        let keys = test_keys();
        let bl2 = vec![0xa5u8; 512];
        let bl33 = vec![0x5au8; 1024];
        let package = original_package(&keys, &bl2, &bl33);

        let new_keys = KeySet {
            root: pki::tests::test_key(2),
            trusted_world: pki::tests::test_key(0),
            non_trusted_world: pki::tests::test_key(1),
            soc_content: pki::tests::test_key(2),
            nt_content: pki::tests::test_key(0),
        };
        let fip = Fip::parse(&package).unwrap().unwrap();
        let resigned = resign(&package, &fip, &new_keys, &Replacements::default()).unwrap();

        let rfip = Fip::parse(&resigned).unwrap().unwrap();
        let result = certchain::verify(&rfip, &resigned).unwrap();
        for step in &result.steps {
            assert!(step.ok, "step failed: {}", step.text);
        }
        assert!(result.all_ok);
        // BL33 digest must now be the one of the BL33 in the package.
        assert_eq!(rfip.payload_of(&resigned, "bl33").unwrap(), &bl33[..]);
    }

    #[test]
    fn refuses_nonzero_nv_counter() {
        let key = pki::tests::test_key(0);
        let tampered = original_cert("Trusted Key Certificate", &key, vec![nv(NV_OIDS[0], 1)]);
        let err = regenerate(&tampered, &key.to_public_key(), &key, &[], &[]).unwrap_err();
        assert!(err.to_string().contains("anti-rollback"));
    }

    #[test]
    fn patch_dump_checks_capacity() {
        // A tiny dump with a GPT holding fip0 and fip1.
        let mut dump = vec![0u8; 0x4000];
        write_gpt(&mut dump, &[("fip0", 0x800, 0x400), ("fip1", 0xc00, 0x400)]);
        let fip = crate::fip::build(1, 0, &[(crate::fip::uuid_of("bl2").unwrap(), b"hi")]);
        let out = patch_dump(&dump, &fip).unwrap();
        assert_eq!(
            Fip::parse(&out[0x800..0xc00]).unwrap().unwrap().size,
            fip.len()
        );
        assert_eq!(&out[0xc00..0xc00 + fip.len()], &fip[..]);

        let too_big = vec![0u8; 0x500];
        assert!(patch_dump(&dump, &too_big).is_err());
    }

    /// Minimal GPT writer for the capacity test.
    fn write_gpt(disk: &mut [u8], parts: &[(&str, usize, usize)]) {
        disk[0x200..0x208].copy_from_slice(b"EFI PART");
        disk[0x200 + 72..0x200 + 80].copy_from_slice(&2u64.to_le_bytes());
        disk[0x200 + 80..0x200 + 84].copy_from_slice(&(parts.len() as u32).to_le_bytes());
        disk[0x200 + 84..0x200 + 88].copy_from_slice(&128u32.to_le_bytes());
        for (slot, (name, off, size)) in parts.iter().enumerate() {
            let e = 0x400 + slot * 128;
            disk[e] = 1;
            let first = (off / 512) as u64;
            let last = ((off + size) / 512 - 1) as u64;
            disk[e + 32..e + 40].copy_from_slice(&first.to_le_bytes());
            disk[e + 40..e + 48].copy_from_slice(&last.to_le_bytes());
            for (i, u) in name.encode_utf16().enumerate() {
                disk[e + 56 + 2 * i..e + 58 + 2 * i].copy_from_slice(&u.to_le_bytes());
            }
        }
    }
}
