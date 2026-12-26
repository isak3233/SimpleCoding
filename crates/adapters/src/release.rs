//! Release metadata and integrity verification shared by the VM and desktop.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{fs::File, path::Path, process::Command};

const REPO: &str = "isak3233/SimpleCoding";

/// Stage on the installation filesystem so the verified binary can be renamed in place.
pub fn staging_dir(parent: &Path) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".simplecoding-update-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(parent)
}

fn curl() -> Command {
    let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    c.args([
        "-q",
        "-fsSL",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "15",
    ]);
    crate::process::hide_console(&mut c);
    c
}

fn run(c: &mut Command) -> Result<Vec<u8>> {
    let out = c.output().context("Could not run curl")?;
    ensure!(
        out.status.success(),
        "Download failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out.stdout)
}

pub struct Release {
    pub tag: String,
    metadata: serde_json::Value,
}
pub fn latest() -> Result<Release> {
    let bytes = run(curl().args([
        "--max-time",
        "30",
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
    ]))?;
    let metadata: serde_json::Value = serde_json::from_slice(&bytes)?;
    let tag = metadata["tag_name"]
        .as_str()
        .context("Missing release tag")?
        .to_owned();
    semver::Version::parse(tag.strip_prefix('v').context("Invalid release tag")?)?;
    Ok(Release { tag, metadata })
}

pub fn newer(tag: &str, current: &str) -> bool {
    let parse = |s: &str| semver::Version::parse(s.strip_prefix('v').unwrap_or(s));
    matches!((parse(tag),parse(current)),(Ok(a),Ok(b)) if a.cmp_precedence(&b).is_gt())
}

impl Release {
    pub fn download(&self, current: &str, asset: &str, dest: &Path) -> Result<()> {
        ensure!(
            newer(&self.tag, current),
            "Release is not newer than {current}"
        );
        let digest = self.metadata["assets"]
            .as_array()
            .and_then(|assets| assets.iter().find(|a| a["name"] == asset))
            .and_then(|a| a["digest"].as_str())
            .context("Missing release asset digest")?;
        let expected = parse_digest(digest)?;
        run(curl()
            .args(["--max-time", "600", "-o"])
            .arg(dest)
            .arg(format!(
                "https://github.com/{REPO}/releases/download/{}/{asset}",
                self.tag
            )))?;
        verify(File::open(dest)?, expected)
    }
}
fn parse_digest(value: &str) -> Result<&str> {
    value
        .strip_prefix("sha256:")
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("Missing or invalid SHA-256 digest")
}
fn verify(mut data: impl std::io::Read, expected: &str) -> Result<()> {
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = data.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    ensure!(
        hex::encode(hash.finalize()).eq_ignore_ascii_case(expected),
        "Release asset SHA-256 mismatch"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_missing_digest_and_downgrade_before_opening_a_download() {
        let metadata = serde_json::json!({"assets":[{"name":"asset"}]});
        let release = Release {
            tag: "v1.0.0".into(),
            metadata,
        };
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("download");
        assert!(
            release
                .download("0.9.9", "asset", &dest)
                .unwrap_err()
                .to_string()
                .contains("digest")
        );
        assert!(
            release
                .download("1.0.1", "asset", &dest)
                .unwrap_err()
                .to_string()
                .contains("not newer")
        );
        assert!(!dest.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                staging_dir(dir.path())
                    .unwrap()
                    .path()
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn verifies_digest_and_version() {
        assert!(parse_digest("").is_err());
        assert!(parse_digest("sha256:123").is_err());
        assert!(verify(&b"abc"[..], &"0".repeat(64)).is_err());
        assert!(
            verify(
                &b"abc"[..],
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            )
            .is_ok()
        );
        assert!(!newer("v1.0.0-pre", "1.0.0"));
        assert!(!newer("v1.0.0+build", "1.0.0"));
    }
}
