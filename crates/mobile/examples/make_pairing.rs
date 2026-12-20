use anyhow::{Result, bail};
use sc_core::pairing::Pairing;
use std::{env, fs};

#[cfg(not(target_os = "android"))]
fn write_qr(code: &str, path: &str) -> Result<()> {
    use qrcode::{Color, EcLevel, QrCode};
    let qr = QrCode::with_error_correction_level(code, EcLevel::L)?;
    let quiet = 6usize;
    let scale = 8usize;
    let side = (qr.width() + quiet * 2) * scale;
    let mut rgb = vec![255u8; side * side * 3];
    for row in 0..qr.width() {
        for col in 0..qr.width() {
            if qr[(col, row)] == Color::Dark {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let y = (row + quiet) * scale + dy;
                        let x = (col + quiet) * scale + dx;
                        let i = (y * side + x) * 3;
                        rgb[i] = 0;
                        rgb[i + 1] = 0;
                        rgb[i + 2] = 0;
                    }
                }
            }
        }
    }
    image::save_buffer(path, &rgb, side as u32, side as u32, image::ColorType::Rgb8)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (host, ssh_port, user, daemon_port, token, key, host_key, name, qr_out) = match args
        .as_slice()
    {
        [
            host,
            ssh_port,
            user,
            daemon_port,
            token,
            key,
            host_key,
            name,
        ] => (
            host,
            ssh_port,
            user,
            daemon_port,
            token,
            key,
            host_key,
            name,
            None,
        ),
        [
            host,
            ssh_port,
            user,
            daemon_port,
            token,
            key,
            host_key,
            name,
            qr_out,
        ] => (
            host,
            ssh_port,
            user,
            daemon_port,
            token,
            key,
            host_key,
            name,
            Some(qr_out.as_str()),
        ),
        _ => bail!(
            "usage: make_pairing HOST SSH_PORT USER DAEMON_PORT TOKEN PRIVATE_KEY HOST_KEY_PUB NAME [QR_PNG]"
        ),
    };
    let pairing = Pairing {
        v: 2,
        host: host.clone(),
        ssh_port: ssh_port.parse()?,
        user: user.clone(),
        daemon_port: daemon_port.parse()?,
        sync_port: 7878,
        token: token.clone(),
        key: fs::read_to_string(key)?,
        host_key: fs::read_to_string(host_key)?.trim().to_owned(),
        name: name.clone(),
    };
    let encoded = pairing.encode()?;
    #[cfg(not(target_os = "android"))]
    if let Some(path) = qr_out {
        write_qr(&encoded, path)?;
    }
    #[cfg(target_os = "android")]
    let _ = qr_out;
    println!("{encoded}");
    Ok(())
}
