//! Sensitive pairing payload. Never log the input or JSON parsing errors.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use serde::{Deserialize, Serialize};
use ssh_key::{Algorithm, PrivateKey, PublicKey};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Pairing {
    pub v: u32,
    pub name: String,
    pub host: String,
    #[serde(default = "ssh_port")]
    pub ssh_port: u16,
    pub user: String,
    pub daemon_port: u16,
    #[serde(default = "sync_port")]
    pub sync_port: u16,
    pub token: String,
    pub key: String,
    pub host_key: String,
}
fn sync_port() -> u16 {
    7878
}
fn ssh_port() -> u16 {
    22
}
impl Pairing {
    pub fn encode(&self) -> String {
        format!(
            "scpair1:{}",
            BASE64.encode(serde_json::to_vec(self).unwrap())
        )
    }
    pub fn decode(input: &str) -> Result<Self> {
        let code = input
            .lines()
            .find_map(|s| s.trim().strip_prefix("scpair1:"))
            .context("Paste a pairing code starting with scpair1:")?;
        let p: Self = serde_json::from_slice(&BASE64.decode(code).context("Invalid pairing code")?)
            .ok()
            .context("Incomplete pairing details")?;
        ensure!(matches!(p.v, 1 | 2), "Unsupported pairing version");
        ensure!(
            !p.name.trim().is_empty()
                && p.ssh_port != 0
                && p.daemon_port != 0
                && p.sync_port != 0
                && [&p.host, &p.user, &p.token]
                    .iter()
                    .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic())),
            "Invalid VM, username, port or token"
        );
        let key = PrivateKey::from_openssh(&p.key).context("Invalid OpenSSH private key")?;
        ensure!(
            key.algorithm() == Algorithm::Ed25519 && !key.is_encrypted(),
            "Expected an unencrypted Ed25519 key"
        );
        ensure!(
            PublicKey::from_openssh(&p.host_key)?.algorithm() == Algorithm::Ed25519,
            "Expected an Ed25519 host key"
        );
        Ok(p)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Pairing {
        let key = PrivateKey::from(ssh_key::private::Ed25519Keypair::from_seed(&[1; 32]));
        Pairing {
            v: 1,
            name: "Å".into(),
            host: "vm".into(),
            ssh_port: 22,
            user: "user".into(),
            daemon_port: 1234,
            sync_port: 7878,
            token: "test".into(),
            key: key.to_openssh(Default::default()).unwrap().to_string(),
            host_key: key.public_key().to_openssh().unwrap(),
        }
    }
    #[test]
    fn roundtrip() {
        let p = sample();
        let code = p.encode();
        assert!(!code.contains('='));
        assert!(Pairing::decode(&format!("junk\n {code} \nmore")).unwrap() == p);
        let mut v = serde_json::to_value(&p).unwrap();
        v.as_object_mut().unwrap().remove("ssh_port");
        v.as_object_mut().unwrap().remove("sync_port");
        assert!(
            Pairing::decode(&format!("scpair1:{}", BASE64.encode(v.to_string()))).unwrap() == p
        );
    }
    #[test]
    fn rejects_invalid() {
        assert!(Pairing::decode("scpair1:%%%").is_err());
        for (field, value) in [
            ("v", serde_json::json!(3)),
            ("key", "bad".into()),
            ("host_key", "bad".into()),
            ("token", "".into()),
            ("daemon_port", 0.into()),
        ] {
            let mut v = serde_json::to_value(sample()).unwrap();
            v[field] = value;
            assert!(Pairing::decode(&format!("scpair1:{}", BASE64.encode(v.to_string()))).is_err());
        }
    }
}
