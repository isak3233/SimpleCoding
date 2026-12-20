use sc_core::pairing::Pairing;

/// No payload or parse error may be logged. A damaged grid can be retried
/// silently, while a decoded, unrelated QR deserves visible feedback.
pub fn scan(y: &[u8], width: usize, height: usize, stride: usize) -> Option<Result<String, ()>> {
    let mut image =
        rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y0| y[y0 * stride + x]);
    let mut result = None;
    for grid in image.detect_grids() {
        let mut bytes = vec![];
        if grid.decode_to(&mut bytes).is_err() {
            continue;
        }
        if let Ok(code) = String::from_utf8(bytes)
            && code.trim_start().starts_with("scpair1:")
            && Pairing::decode(&code).is_ok()
        {
            return Some(Ok(code));
        }
        result = Some(Err(()));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrcode::{Color, QrCode};
    use ssh_key::{PrivateKey, private::Ed25519Keypair};

    fn read(code: &str, scale: usize, rotate: bool, noise: u8) -> Option<Result<String, ()>> {
        let qr = QrCode::new(code).unwrap();
        let size = (qr.width() + 8) * scale;
        let stride = size + 12;
        let mut y = vec![255; stride * size];
        for row in 0..size {
            for col in 0..size {
                let x = col / scale;
                let z = row / scale;
                let black = (4..qr.width() + 4).contains(&x)
                    && (4..qr.width() + 4).contains(&z)
                    && qr[(x - 4, z - 4)] == Color::Dark;
                let i = if rotate {
                    col * stride + size - row - 1
                } else {
                    row * stride + col
                };
                let n = (i.wrapping_mul(2654435761) >> 24) as u8 & noise;
                y[i] = if black { n } else { 255 - n };
            }
        }
        scan(&y, size, size, stride)
    }

    #[test]
    fn pairing_frames() {
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[1; 32]));
        let p = Pairing {
            v: 2,
            name: "Laptop".into(),
            host: "vm".into(),
            ssh_port: 22,
            user: "me".into(),
            daemon_port: 7877,
            sync_port: 7878,
            token: "test".into(),
            key: key.to_openssh(Default::default()).unwrap().to_string(),
            host_key: key.public_key().to_openssh().unwrap(),
        };
        let code = p.encode();
        for (scale, rotate, noise) in [(5, false, 0), (5, true, 0), (4, true, 15)] {
            assert!(read(&code, scale, rotate, noise) == Some(Ok(code.clone())));
        }
    }

    #[test]
    fn rejects_other_and_malformed_codes() {
        for code in ["hello", "scpair1:e30"] {
            assert_eq!(read(code, 6, false, 0), Some(Err(())));
        }
    }
}
