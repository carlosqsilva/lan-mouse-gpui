use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::{fs::File, io::BufReader};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use dimpl::{
    DtlsCertificate,
    certificate::{CertificateError, generate_self_signed_certificate},
    crypto::rust_crypto,
};
use pem::Pem;
use sha2::{Digest, Sha256};
use thiserror::Error;

// not the usual tag, kept to be compatible with existing files
const PRIVATE_KEY_TAG: &str = "PRIVATE_KEY";
const CERTIFICATE_TAG: &str = "CERTIFICATE";

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("could not generate a certificate: {0}")]
    Generate(#[from] CertificateError),
    #[error("invalid certificate file: {0}")]
    Pem(#[from] pem::PemError),
    #[error(
        "invalid certificate file: expected a {PRIVATE_KEY_TAG} followed by a {CERTIFICATE_TAG}"
    )]
    MissingBlock,
    #[error("invalid certificate file: only ECDSA keys (P-256 or P-384) are supported")]
    UnsupportedKey,
}

pub fn generate_fingerprint(cert: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(cert);
    let bytes = hash
        .finalize()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>();
    bytes.join(":").to_lowercase()
}

pub fn certificate_fingerprint(cert: &DtlsCertificate) -> String {
    generate_fingerprint(&cert.certificate)
}

/// load certificate from file
pub fn load_certificate(path: &Path) -> Result<DtlsCertificate, Error> {
    let f = File::open(path)?;

    let mut reader = BufReader::new(f);
    let mut pem = String::new();
    reader.read_to_string(&mut pem)?;
    parse_pem(&pem)
}

/// The file contains the private key, followed by the certificate and
/// optionally the rest of its chain, which is not used.
fn parse_pem(pem: &str) -> Result<DtlsCertificate, Error> {
    let blocks = pem::parse_many(pem)?;
    let [key, certificate, ..] = blocks.as_slice() else {
        return Err(Error::MissingBlock);
    };
    if key.tag() != PRIVATE_KEY_TAG || certificate.tag() != CERTIFICATE_TAG {
        return Err(Error::MissingBlock);
    }
    // otherwise dimpl panics when connecting
    rust_crypto::default_provider()
        .key_provider
        .load_private_key(key.contents())
        .map_err(|_| Error::UnsupportedKey)?;
    Ok(DtlsCertificate {
        certificate: certificate.contents().to_vec(),
        private_key: key.contents().to_vec(),
    })
}

fn serialize_pem(cert: &DtlsCertificate) -> String {
    pem::encode_many(&[
        Pem::new(PRIVATE_KEY_TAG, cert.private_key.as_slice()),
        Pem::new(CERTIFICATE_TAG, cert.certificate.as_slice()),
    ])
}

pub(crate) fn load_or_generate_key_and_cert(path: &Path) -> Result<DtlsCertificate, Error> {
    if path.exists() && path.is_file() {
        Ok(load_certificate(path)?)
    } else {
        generate_key_and_cert(path)
    }
}

pub(crate) fn generate_key_and_cert(path: &Path) -> Result<DtlsCertificate, Error> {
    let cert = generate_self_signed_certificate()?;
    let serialized = serialize_pem(&cert);
    let parent = path.parent().expect("is a path");
    fs::create_dir_all(parent)?;
    let f = File::create(path)?;
    #[cfg(unix)]
    {
        let mut perm = f.metadata()?.permissions();
        perm.set_mode(0o400); /* r-- --- --- */
        f.set_permissions(perm)?;
    }
    let mut writer = BufWriter::new(f);
    writer.write_all(serialized.as_bytes())?;
    Ok(cert)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written by Lan Mouse 0.11. Only used here.
    const OLD_FILE: &str = "\
-----BEGIN PRIVATE_KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgSwgzWaccIoe5lShO
bR2bKCi43HbitSVFIg6W6+RakYmhRANCAAR5XL2C9rwpB0UjzAfQ4Gz6zXh/lUbV
1x+vc+pZG67w4Elzx/gM1VWFiNB2fMl5iM4k937DC+EE4eJHzLMQ/BNt
-----END PRIVATE_KEY-----

-----BEGIN CERTIFICATE-----
MIIBWzCCAQKgAwIBAgIUJMC9cIAVPgPb6RIXLmHrCQwjmjYwCgYIKoZIzj0EAwIw
ITEfMB0GA1UEAwwWcmNnZW4gc2VsZiBzaWduZWQgY2VydDAgFw03NTAxMDEwMDAw
MDBaGA80MDk2MDEwMTAwMDAwMFowITEfMB0GA1UEAwwWcmNnZW4gc2VsZiBzaWdu
ZWQgY2VydDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABHlcvYL2vCkHRSPMB9Dg
bPrNeH+VRtXXH69z6lkbrvDgSXPH+AzVVYWI0HZ8yXmIziT3fsML4QTh4kfMsxD8
E22jFjAUMBIGA1UdEQQLMAmCB2lnbm9yZWQwCgYIKoZIzj0EAwIDRwAwRAIgNLV9
r0eKkZLpOPJ3QTWSdHnGuT3TAaes1WWYHtM7OPUCIAc88sNwTAGWFL6BiDiy42N3
aWNuoC1gccYqM2LJxTjG
-----END CERTIFICATE-----
";

    /// Otherwise a device had to be authorized again after an update.
    #[test]
    fn existing_certificates_are_kept() {
        let cert = parse_pem(OLD_FILE).unwrap();
        assert_eq!(
            certificate_fingerprint(&cert),
            "6f:1d:10:22:87:ba:3d:fc:62:ec:d5:81:65:79:68:eb:\
             44:1e:9a:1c:c4:d8:6d:33:1c:44:e7:94:35:85:89:55"
        );
        assert_eq!(serialize_pem(&cert).replace("\r\n", "\n"), OLD_FILE);
    }

    #[test]
    fn invalid_certificate_files_are_errors() {
        let generated = serialize_pem(&generate_self_signed_certificate().unwrap());
        assert!(parse_pem(&generated).is_ok());
        assert!(matches!(parse_pem(""), Err(Error::MissingBlock)));
        let (_, certificate) = OLD_FILE.split_once("-----END PRIVATE_KEY-----\n").unwrap();
        assert!(matches!(parse_pem(certificate), Err(Error::MissingBlock)));
        let invalid = Pem::new(PRIVATE_KEY_TAG, b"invalid".as_slice()).to_string() + certificate;
        assert!(matches!(parse_pem(&invalid), Err(Error::UnsupportedKey)));
    }

    /// Authorized keys are stored as fingerprints, so the format must not change.
    #[test]
    fn fingerprint_is_colon_separated_lowercase_sha256() {
        assert_eq!(
            generate_fingerprint(b"abc"),
            "ba:78:16:bf:8f:01:cf:ea:41:41:40:de:5d:ae:22:23:\
             b0:03:61:a3:96:17:7a:9c:b4:10:ff:61:f2:00:15:ad"
        );
    }
}
