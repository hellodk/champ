//! Verified release artifacts (detached RSA-SHA256 signature over the `.sha256` file).

use sha2::{Digest, Sha256};

pub const DEFAULT_RELEASE_PUBLIC_KEY: &str = "-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAwSTe0qhcUM2dFxsFJBcO
xgPnRp5/xBMzbp43D6E37xBj2Kf5/FUCqhBb/9a6EuzPa0UJ+6gfrRB85b2OwbOw
dQ4I4DAeHMz2uQNNAr1tdtqbFuyJ7wTOqM4F0CDK23bcFEJRroWWDPh849GygEKS
kFBawnSqXT7j2aRr1H7rAcr52MAYik2IiN67IpMfCklE92+/VzpoNkog14ByQNzg
3KQvzfWxPPCSkni+xe63IiLObeQCGc53tBFnyfM0qvTJJdcZhdbZetLRIxGh7oAC
Sjq5q6TWRIr13eGRSLhEeyE6tFMNGvog87GnOteYmD5PvEHUIdfN0xK/Egtnfvai
cQIDAQAB
-----END PUBLIC KEY-----
";

#[derive(Debug, PartialEq, Eq)]
pub struct ChecksumLine {
    pub digest_hex: String,
    pub file_name: String,
}

/// Parse the first line of a `sha256sum`-format checksum file.
pub fn parse_checksum_file(bytes: &[u8]) -> Option<ChecksumLine> {
    let first = std::str::from_utf8(bytes)
        .ok()?
        .lines()
        .next()?
        .trim()
        .trim_end_matches('\r');
    let mut parts = first.split_whitespace();
    let digest = parts.next()?;
    if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let name = parts.next()?;
    let name = name.strip_prefix('*').unwrap_or(name);
    if name.is_empty() {
        return None;
    }
    Some(ChecksumLine {
        digest_hex: digest.to_ascii_lowercase(),
        file_name: name.to_string(),
    })
}

pub fn verify_signature(checksum_bytes: &[u8], signature: &[u8], public_key_pem: &str) -> bool {
    use rsa::pkcs8::DecodePublicKey;
    use rsa::{Pkcs1v15Sign, RsaPublicKey};
    let Ok(key) = RsaPublicKey::from_public_key_pem(public_key_pem) else {
        return false;
    };
    let digest = Sha256::digest(checksum_bytes);
    let padding = Pkcs1v15Sign::new::<Sha256>();
    key.verify(padding, &digest, signature).is_ok()
}

/// Match artifact bytes to a `sha256sum`-format checksum file.
pub fn verify_artifact_digest(
    artifact: &[u8],
    checksum_file: &[u8],
) -> Result<ChecksumLine, String> {
    let line =
        parse_checksum_file(checksum_file).ok_or_else(|| "malformed checksum file".to_string())?;
    let actual = hex_digest(artifact);
    if actual != line.digest_hex {
        return Err(format!(
            "artifact digest mismatch (expected {}, got {actual})",
            line.digest_hex
        ));
    }
    Ok(line)
}

/// Verify detached signature on the checksum file and the artifact digest.
pub fn verify_signed_artifact(
    artifact: &[u8],
    checksum_file: &[u8],
    signature: &[u8],
    public_key_pem: &str,
) -> Result<(), String> {
    if !verify_signature(checksum_file, signature, public_key_pem) {
        return Err("checksum signature is invalid".into());
    }
    verify_artifact_digest(artifact, checksum_file)?;
    Ok(())
}

pub fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn parses_checksum_line() {
        let parsed = parse_checksum_file(b"abcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcd  champ-1.0.0-linux.tgz\n").unwrap();
        assert_eq!(parsed.digest_hex.len(), 64);
        assert_eq!(parsed.file_name, "champ-1.0.0-linux.tgz");
    }

    #[test]
    fn verify_matches_openssl_signing() {
        let artifact = b"hello artifact";
        let digest = hex_digest(artifact);
        let checksum_file = format!("{digest}  bundle.tar.gz\n");
        let tmp = tempfile_dir();
        let dir = std::path::Path::new(&tmp);
        let _ = std::fs::create_dir_all(dir);
        let priv_path = dir.join("priv.pem");
        let pub_path = dir.join("pub.pem");
        let checksum_path = dir.join("sum.sha256");
        let sig_path = dir.join("sum.sig");
        Command::new("openssl")
            .args(["genrsa", "-out"])
            .arg(&priv_path)
            .arg("2048")
            .status()
            .expect("openssl genrsa");
        Command::new("openssl")
            .args(["rsa", "-in"])
            .arg(&priv_path)
            .args(["-pubout", "-out"])
            .arg(&pub_path)
            .status()
            .expect("openssl rsa -pubout");
        std::fs::write(&checksum_path, &checksum_file).unwrap();
        Command::new("openssl")
            .args(["dgst", "-sha256", "-sign"])
            .arg(&priv_path)
            .args(["-out"])
            .arg(&sig_path)
            .arg(&checksum_path)
            .status()
            .expect("openssl dgst -sign");
        let pub_pem = std::fs::read_to_string(&pub_path).unwrap();
        let sig = std::fs::read(&sig_path).unwrap();
        assert!(verify_signed_artifact(artifact, checksum_file.as_bytes(), &sig, &pub_pem).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    fn tempfile_dir() -> String {
        std::env::temp_dir()
            .join(format!("champ-sign-test-{}", std::process::id()))
            .to_string_lossy()
            .into_owned()
    }
}
