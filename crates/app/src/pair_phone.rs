use crate::vm_setup;
use qrcode::{Color, EcLevel, QrCode};
use sc_core::{config::RemoteTarget, pairing::Pairing};
use slint::{Rgb8Pixel, SharedPixelBuffer};
use ssh_key::{PrivateKey, private::Ed25519Keypair};

pub(crate) fn field<'a>(output: &'a str, prefix: &str) -> Result<&'a str, String> {
    let mut values = output.lines().filter_map(|line| line.strip_prefix(prefix));
    match (values.next(), values.next()) {
        (Some(value), None) if !value.is_empty() => Ok(value),
        _ => Err("Invalid SSH pairing response.".into()),
    }
}

fn parse_response(output: &str) -> Result<(&str, &str, &str), String> {
    Ok((
        field(output, "SC_TOKEN=")?,
        field(output, "SC_HOST_KEY=")?,
        field(output, "SC_USER=")?,
    ))
}

/// Datum, tid (UTC) och början av nyckelns fingeravtryck, så att två telefoner kan skiljas
/// åt i `authorized_keys`. Äldre rader har samma början men bara datumet.
fn comment(key: &PrivateKey, now: time::OffsetDateTime) -> String {
    let print = key.fingerprint(ssh_key::HashAlg::Sha256);
    let print: String = print.as_bytes()[..4]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!(
        "simplecoding-phone-{}T{:02}-{:02}-{print}",
        now.date(),
        now.hour(),
        now.minute()
    )
}

fn provision(
    t: &RemoteTarget,
    config: &str,
    run: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, String> {
    let host = field(config, "hostname ")?;
    let ssh_port = field(config, "port ")?
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or("Invalid SSH port.")?;
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).map_err(|_| "Cannot generate phone key.")?;
    let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    let comment = comment(&key, time::OffsetDateTime::now_utc());
    key.set_comment(comment);
    let public = key
        .public_key()
        .to_openssh()
        .map_err(|_| "Cannot encode phone public key.")?;
    let private = key
        .to_openssh(Default::default())
        .map_err(|_| "Cannot encode phone key.")?;
    let script = include_str!("pair_phone.sh")
        .replace('\r', "")
        .replace("@PORT@", &t.daemon_port.to_string())
        .replace("@SYNC_PORT@", &t.sync_port.to_string())
        .replace("@PUBLIC_KEY@", &public);
    let response = run(&script)?;
    let (token, host_key, user) = parse_response(&response)?;
    let code = Pairing {
        v: 2,
        name: t.name.clone(),
        host: host.into(),
        ssh_port,
        user: user.into(),
        daemon_port: t.daemon_port,
        sync_port: t.sync_port,
        token: token.into(),
        key: private.to_string(),
        host_key: host_key.into(),
    }
    .encode()
    .map_err(|_| "Invalid pairing details from VM.")?;
    // Validate exactly as the phone will, without echoing any credential.
    Pairing::decode(&code).map_err(|_| "Invalid pairing details from VM.")?;
    Ok(code)
}

pub fn pair(t: &RemoteTarget) -> Result<(String, SharedPixelBuffer<Rgb8Pixel>), String> {
    let out = vm_setup::command(t)?
        .args(["-G", "--", &t.ssh_host])
        .output()
        .map_err(|e| format!("Cannot start SSH: {e}"))?;
    if !out.status.success() {
        return Err("Cannot resolve SSH configuration.".into());
    }
    let code = provision(t, &String::from_utf8_lossy(&out.stdout), |s| {
        vm_setup::ssh(t, s)
    })?;
    let pixels = qr(&code)?;
    Ok((code, pixels))
}

pub fn qr(text: &str) -> Result<SharedPixelBuffer<Rgb8Pixel>, String> {
    // Prefer M through version 10. For larger codes preserve module size.
    let code = match QrCode::with_error_correction_level(text, EcLevel::M) {
        Ok(code) if code.width() <= 57 => code,
        _ => QrCode::with_error_correction_level(text, EcLevel::L)
            .map_err(|_| "Pairing text is too long for a QR code.")?,
    };
    // Leave four white modules on each side and scale by whole pixels.
    let width = code.width();
    let scale = (384 / (width + 8)).max(2);
    let side = (width + 8) * scale;
    let mut pixels = SharedPixelBuffer::new(side as u32, side as u32);
    let data = pixels.make_mut_slice();
    data.fill(Rgb8Pixel::new(255, 255, 255));
    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == Color::Dark {
                for row in 0..scale {
                    let i = ((y + 4) * scale + row) * side + (x + 4) * scale;
                    data[i..i + scale].fill(Rgb8Pixel::new(0, 0, 0));
                }
            }
        }
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_markers() {
        let response =
            "welcome\r\nSC_USER=dev\r\nSC_HOST_KEY=ssh-ed25519 example\r\nSC_TOKEN=abc=\r\n";
        assert_eq!(
            parse_response(response).unwrap(),
            ("abc=", "ssh-ed25519 example", "dev")
        );
        for bad in [
            response.replace("SC_USER=dev", "SC_USER="),
            response.replace("SC_HOST_KEY=", ""),
            response.replace("SC_TOKEN=", ""),
            format!("{response}SC_TOKEN=other"),
        ] {
            assert_eq!(
                parse_response(&bad).unwrap_err(),
                "Invalid SSH pairing response."
            );
        }
    }

    #[test]
    fn fake_ssh_pairing() {
        let t = RemoteTarget {
            name: "Build machine".into(),
            ssh_host: "alias".into(),
            identity_file: None,
            daemon_port: 9000,
            sync: false,
            sync_port: 7878,
            local_port: 0,
            token: None,
        };
        let host_key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]))
            .public_key()
            .to_openssh()
            .unwrap();
        let config = "user dev\nhostname build.example.org\nport 2222\n";
        let mut keys = Vec::new();
        let mut comments = Vec::new();
        for _ in 0..2 {
            let code = provision(&t, config, |script| {
                assert!(!script.contains("PRIVATE KEY"));
                assert!(!script.contains('\r'));
                for part in [
                    "mkdir -p",
                    "chmod 700",
                    "chmod 600",
                    ">> \"$keys\"",
                    "authorized_keys",
                    "daemon.env",
                    "SIMPLECODING_TOKEN=",
                    "config.toml",
                    "ssh_host_ed25519_key.pub",
                    "id -un",
                ] {
                    assert!(script.contains(part), "{part}");
                }
                let options =
                    r#"restrict,port-forwarding,command="/bin/false",permitopen="127.0.0.1:9000",permitopen="127.0.0.1:7878",permitlisten="127.0.0.1:1" "#;
                let line = script
                    .split_once(options)
                    .unwrap()
                    .1
                    .split_once('\'')
                    .unwrap()
                    .0;
                assert!(line.starts_with("ssh-ed25519 "));
                let comment = line.rsplit(' ').next().unwrap();
                assert!(comment.starts_with("simplecoding-phone-20"));
                assert!(
                    comment
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                );
                comments.push(comment.to_string());
                keys.push(line.to_string());
                Ok(format!(
                    "SC_TOKEN=test\nSC_HOST_KEY={host_key}\nSC_USER=dev\n"
                ))
            })
            .unwrap();
            assert!(code.starts_with("SCPAIR2:"));
            let p = Pairing::decode(&code).unwrap();
            assert_eq!(p.host, "build.example.org");
            assert_eq!(p.ssh_port, 2222);
            assert_eq!(p.name, t.name);
            assert_eq!(p.daemon_port, 9000);
            assert_eq!(p.user, "dev");
            assert_eq!(p.token, "test");
            assert_eq!(p.host_key, host_key);
            let private = PrivateKey::from_openssh(p.key).unwrap();
            assert_eq!(
                private.public_key().key_data(),
                ssh_key::PublicKey::from_openssh(keys.last().unwrap())
                    .unwrap()
                    .key_data()
            );
            let pixels = qr(&code).unwrap();
            assert_eq!(pixels.height(), pixels.width());
            assert_eq!(pixels.as_slice()[0], Rgb8Pixel::new(255, 255, 255));
            assert!(pixels.as_slice().contains(&Rgb8Pixel::new(0, 0, 0)));
        }
        assert_ne!(keys[0], keys[1]);
        assert_ne!(comments[0], comments[1]);
        assert!(provision(&t, "hostname build\nport 0", |_| unreachable!()).is_err());
        assert_eq!(
            provision(&t, config, |_| Err("offline".into())).unwrap_err(),
            "offline"
        );
    }
}
