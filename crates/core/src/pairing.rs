//! Sensitive pairing payload. Never log the input or JSON parsing errors.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use serde::{Deserialize, Serialize};
use ssh_key::{
    Algorithm, PrivateKey, PublicKey, private::Ed25519Keypair, public::Ed25519PublicKey,
};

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
const HEX: u8 = 0;
const CASED_HEX: u8 = 1;
const TEXT: u8 = 2;
const INVALID: &str = "Invalid pairing code";
const ALPHABET: &[u8; 45] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

// RFC 9285 uses big-endian byte pairs and least-significant digit first.
fn base45(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(2) {
        let mut value = chunk.iter().fold(0usize, |n, &b| n * 256 + usize::from(b));
        for _ in 0..=chunk.len() {
            out.push(ALPHABET[value % 45] as char);
            value /= 45;
        }
    }
    out
}

fn unbase45(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for chunk in text.as_bytes().chunks(3) {
        let mut value = 0usize;
        for b in chunk.iter().rev() {
            value = value * 45 + ALPHABET.iter().position(|c| c == b).context(INVALID)?;
        }
        match chunk.len() {
            3 => out.extend(u16::try_from(value).context(INVALID)?.to_be_bytes()),
            2 => out.push(u8::try_from(value).context(INVALID)?),
            _ => anyhow::bail!(INVALID),
        }
    }
    Ok(out)
}

fn put_string(out: &mut Vec<u8>, s: &str) -> Result<()> {
    out.extend(
        u16::try_from(s.len())
            .context("Pairing field too long")?
            .to_be_bytes(),
    );
    out.extend(s.as_bytes());
    Ok(())
}

fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (chunk, rest) = data.split_first_chunk().context(INVALID)?;
    *data = rest;
    Ok(*chunk)
}

fn read_u16(data: &mut &[u8]) -> Result<u16> {
    Ok(u16::from_be_bytes(take(data)?))
}

fn read_string(data: &mut &[u8]) -> Result<String> {
    let len = usize::from(read_u16(data)?);
    let bytes = data.split_off(..len).context(INVALID)?;
    Ok(std::str::from_utf8(bytes).context(INVALID)?.to_owned())
}

fn put_token(data: &mut Vec<u8>, text: &str) -> Result<()> {
    let mut token = [0; 32];
    if hex::decode_to_slice(text, &mut token).is_ok() {
        // Generated tokens are lowercase. Preserve any uppercase positions
        // in custom hex credentials because authentication is case-sensitive.
        let mut uppercase = 0u64;
        for (i, b) in text.bytes().enumerate() {
            if b.is_ascii_uppercase() {
                uppercase |= 1 << i;
            }
        }
        data.push(if uppercase == 0 { HEX } else { CASED_HEX });
        data.extend(token);
        if uppercase != 0 {
            data.extend(uppercase.to_be_bytes());
        }
    } else {
        data.push(TEXT);
        put_string(data, text)?;
    }
    Ok(())
}

fn read_token(data: &mut &[u8]) -> Result<String> {
    let [kind] = take(data)?;
    let token = match kind {
        HEX | CASED_HEX => {
            let mut token = hex::encode(take::<32>(data)?);
            if kind == CASED_HEX {
                let uppercase = u64::from_be_bytes(take(data)?);
                for i in 0..64 {
                    if uppercase & (1 << i) != 0 {
                        token[i..=i].make_ascii_uppercase();
                    }
                }
            }
            token
        }
        TEXT => read_string(data)?,
        _ => anyhow::bail!(INVALID),
    };
    Ok(token)
}

impl Pairing {
    // Wire version, Pairing.v, token, seed, host public key, three ports,
    // host, user, name. Ports and UTF-8 byte lengths are big-endian u16.
    // Key comments and PEM formatting are intentionally omitted.
    pub fn encode(&self) -> Result<String> {
        let key = PrivateKey::from_openssh(&self.key)?;
        let host = PublicKey::from_openssh(&self.host_key)?;
        let mut data = vec![2, u8::try_from(self.v)?];
        put_token(&mut data, &self.token)?;
        data.extend(
            key.key_data()
                .ed25519()
                .context(INVALID)?
                .private
                .to_bytes(),
        );
        data.extend(host.key_data().ed25519().context(INVALID)?.0);
        for port in [self.ssh_port, self.daemon_port, self.sync_port] {
            data.extend(port.to_be_bytes());
        }
        for field in [&self.host, &self.user, &self.name] {
            put_string(&mut data, field)?;
        }
        // A final Base45 space must survive clipboard whitespace trimming.
        Ok(format!("SCPAIR2:{}:", base45(&data)))
    }

    fn from_binary(mut data: &[u8]) -> Result<Self> {
        let [version, v] = take(&mut data)?;
        ensure!(version == 2, "Unsupported pairing version");
        let token = read_token(&mut data)?;
        let seed = take(&mut data)?;
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
        let host_key = PublicKey::from(Ed25519PublicKey(take(&mut data)?));
        let pairing = Self {
            v: v.into(),
            token,
            key: key.to_openssh(Default::default())?.to_string(),
            host_key: host_key.to_openssh()?,
            ssh_port: read_u16(&mut data)?,
            daemon_port: read_u16(&mut data)?,
            sync_port: read_u16(&mut data)?,
            host: read_string(&mut data)?,
            user: read_string(&mut data)?,
            name: read_string(&mut data)?,
        };
        ensure!(data.is_empty(), INVALID);
        Ok(pairing)
    }

    pub fn decode(input: &str) -> Result<Self> {
        let (prefix, code) = input
            .lines()
            .filter_map(|s| s.trim().split_once(':'))
            .find(|(prefix, _)| {
                prefix.eq_ignore_ascii_case("scpair1") || prefix.eq_ignore_ascii_case("scpair2")
            })
            .context("Paste a pairing code starting with SCPAIR2: or scpair1:")?;
        let p: Self = if prefix.eq_ignore_ascii_case("scpair2") {
            Self::from_binary(&unbase45(code.strip_suffix(':').context(INVALID)?)?)?
        } else {
            serde_json::from_slice(&BASE64.decode(code).context(INVALID)?)
                .ok()
                .context("Incomplete pairing details")?
        };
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
    fn legacy(p: &Pairing) -> String {
        format!("scpair1:{}", BASE64.encode(serde_json::to_vec(p).unwrap()))
    }

    #[test]
    fn roundtrip() {
        let p = sample();
        let code = legacy(&p);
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
    fn base45_vectors() {
        for (raw, encoded) in [
            ("AB", "BB8"),
            ("Hello!!", "%69 VD92EX0"),
            ("base-45", "UJCLQE7W581"),
        ] {
            assert_eq!(base45(raw.as_bytes()), encoded);
            assert_eq!(unbase45(encoded).unwrap(), raw.as_bytes());
        }
        for bad in ["A", "::", ":::", "abc"] {
            assert!(unbase45(bad).is_err());
        }
    }

    #[test]
    fn compact_roundtrip() {
        let mut p = sample();
        assert!(Pairing::decode(&legacy(&p).replacen("scpair1", "ScPair1", 1)).unwrap() == p);
        for token in ["test".into(), "ab".repeat(32), "aB".repeat(32)] {
            p.token = token;
            let code = p.encode().unwrap();
            assert!(code.starts_with("SCPAIR2:"));
            assert!(code.bytes().all(|b| ALPHABET.contains(&b)));
            let mixed = code.replacen("SCPAIR2", "ScPair2", 1);
            assert!(Pairing::decode(&format!("junk\n {mixed} \nmore")).unwrap() == p);
        }
    }

    #[test]
    fn rejects_invalid_compact() {
        let code = sample().encode().unwrap();
        let mut bytes = unbase45(&code[8..code.len() - 1]).unwrap();
        for n in 0..bytes.len() {
            assert!(Pairing::from_binary(&bytes[..n]).is_err());
        }
        bytes.push(0);
        assert!(Pairing::from_binary(&bytes).is_err());
        bytes.pop();
        bytes[0] = 3;
        assert!(Pairing::from_binary(&bytes).is_err());
        let mut p = sample();
        p.ssh_port = 0;
        assert!(Pairing::decode(&p.encode().unwrap()).is_err());
    }

    #[test]
    fn qr_size() {
        use qrcode::{EcLevel, QrCode};
        let mut p = sample();
        p.v = 2;
        p.name = "oracle".into();
        p.user = "opc".into();
        p.host = "192.0.2.123".into();
        p.token = "0123456789abcdef".repeat(4);
        let mut key = PrivateKey::from_openssh(&p.key).unwrap();
        key.set_comment("simplecoding-phone-2026-12-20");
        p.key = key.to_openssh(Default::default()).unwrap().to_string();
        p.host_key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]))
            .public_key()
            .to_openssh()
            .unwrap();
        let old = legacy(&p);
        let new = p.encode().unwrap();
        // scpair1: 956 chars, QR version 22-L (105×105 modules).
        // SCPAIR2: 206 chars, QR version 8-M (49×49 modules).
        let width = |s: &str, level| {
            QrCode::with_error_correction_level(s, level)
                .unwrap()
                .width()
        };
        assert_eq!(
            (
                old.len(),
                width(&old, EcLevel::L),
                new.len(),
                width(&new, EcLevel::M)
            ),
            (956, 105, 206, 49)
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
