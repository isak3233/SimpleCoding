use sc_core::pairing::Pairing;

pub struct Frame<'a> {
    pub y: &'a [u8],
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub angle: i32,
}

impl Frame<'_> {
    pub fn display_size(&self) -> (usize, usize) {
        if self.angle % 180 == 0 {
            (self.width, self.height)
        } else {
            (self.height, self.width)
        }
    }

    pub fn sample(&self, x: usize, row: usize) -> u8 {
        let (sx, sy) = match self.angle {
            90 => (row, self.height - 1 - x),
            180 => (self.width - 1 - x, self.height - 1 - row),
            270 => (self.width - 1 - row, x),
            _ => (x, row),
        };
        self.y[sy * self.stride + sx]
    }

    /// No payload or parse error may be logged. A damaged grid can be retried
    /// silently, while a decoded, unrelated QR deserves visible feedback.
    /// Cycles through complementary binarization strategies (1D adaptive,
    /// global Otsu, 2D local box mean, and slight downscales) so dense
    /// pairing QR codes decode reliably across uneven lighting, backlit
    /// monitors, and static camera phases.
    pub fn scan_attempt(&self, attempt: usize) -> Option<Result<String, ()>> {
        let (pw, ph) = self.display_size();
        let mut image = match attempt % 6 {
            0 => rqrr::PreparedImage::prepare_from_greyscale(pw, ph, |x, row| self.sample(x, row)),
            1 => {
                let buf = self.extract(pw, ph);
                let t = otsu(&buf);
                rqrr::PreparedImage::prepare_from_bitmap(pw, ph, |x, y| buf[y * pw + x] <= t)
            }
            2 => {
                let buf = self.extract(pw, ph);
                let bits = box2d_bitmap(&buf, pw, ph);
                rqrr::PreparedImage::prepare_from_bitmap(pw, ph, |x, y| bits[y * pw + x])
            }
            3 if pw >= 400 => {
                let (tw, th) = (pw * 3 / 4, ph * 3 / 4);
                let buf = self.extract(tw, th);
                let bits = box2d_bitmap(&buf, tw, th);
                rqrr::PreparedImage::prepare_from_bitmap(tw, th, |x, y| bits[y * tw + x])
            }
            4 if pw >= 400 => {
                let (tw, th) = (pw * 8 / 9, ph * 8 / 9);
                let buf = self.extract(tw, th);
                let t = otsu(&buf);
                rqrr::PreparedImage::prepare_from_bitmap(tw, th, |x, y| buf[y * tw + x] <= t)
            }
            5 if pw >= 400 => {
                let (tw, th) = (pw * 2 / 3, ph * 2 / 3);
                let buf = self.extract(tw, th);
                let t = otsu(&buf);
                rqrr::PreparedImage::prepare_from_bitmap(tw, th, |x, y| buf[y * tw + x] <= t)
            }
            _ => rqrr::PreparedImage::prepare_from_greyscale(pw, ph, |x, row| self.sample(x, row)),
        };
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

    fn extract(&self, tw: usize, th: usize) -> Vec<u8> {
        let (pw, ph) = self.display_size();
        let mut buf = Vec::with_capacity(tw * th);
        if tw == pw && th == ph {
            for y in 0..ph {
                for x in 0..pw {
                    buf.push(self.sample(x, y));
                }
            }
            return buf;
        }
        for y in 0..th {
            let gy = (y * ph) << 8;
            let sy0 = (gy / th) >> 8;
            let fy = (gy / th) & 0xff;
            let sy1 = (sy0 + 1).min(ph - 1);
            for x in 0..tw {
                let gx = (x * pw) << 8;
                let sx0 = (gx / tw) >> 8;
                let fx = (gx / tw) & 0xff;
                let sx1 = (sx0 + 1).min(pw - 1);
                let p00 = self.sample(sx0, sy0) as usize;
                let p10 = self.sample(sx1, sy0) as usize;
                let p01 = self.sample(sx0, sy1) as usize;
                let p11 = self.sample(sx1, sy1) as usize;
                let top = p00 * (256 - fx) + p10 * fx;
                let bot = p01 * (256 - fx) + p11 * fx;
                buf.push(((top * (256 - fy) + bot * fy + 32768) >> 16) as u8);
            }
        }
        buf
    }
}

fn otsu(buf: &[u8]) -> u8 {
    let mut hist = [0u64; 256];
    for &v in buf {
        hist[v as usize] += 1;
    }
    let total = buf.len() as f64;
    let sum: f64 = hist
        .iter()
        .enumerate()
        .map(|(i, &c)| i as f64 * c as f64)
        .sum();
    let (mut sum_b, mut w_b, mut best_var, mut best_lo, mut best_hi) =
        (0.0, 0.0, -1.0, 128usize, 128usize);
    for (t, &count) in hist.iter().enumerate() {
        w_b += count as f64;
        if w_b == 0.0 {
            continue;
        }
        let w_f = total - w_b;
        if w_f == 0.0 {
            break;
        }
        sum_b += t as f64 * count as f64;
        let m_b = sum_b / w_b;
        let m_f = (sum - sum_b) / w_f;
        let var = w_b * w_f * (m_b - m_f) * (m_b - m_f);
        if var > best_var {
            best_var = var;
            best_lo = t;
            best_hi = t;
        } else if (var - best_var).abs() <= f64::EPSILON * best_var.max(1.0) {
            best_hi = t;
        }
    }
    ((best_lo + best_hi) / 2) as u8
}

fn box2d_bitmap(buf: &[u8], w: usize, h: usize) -> Vec<bool> {
    let mut sat = vec![0u64; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0u64;
        for x in 0..w {
            row += buf[y * w + x] as u64;
            sat[(y + 1) * (w + 1) + (x + 1)] = sat[y * (w + 1) + (x + 1)] + row;
        }
    }
    let rad = (w / 32).max(8);
    let mut bits = Vec::with_capacity(w * h);
    for y in 0..h {
        let y1 = y.saturating_sub(rad);
        let y2 = (y + rad + 1).min(h);
        for x in 0..w {
            let x1 = x.saturating_sub(rad);
            let x2 = (x + rad + 1).min(w);
            let area = ((x2 - x1) * (y2 - y1)) as u64;
            let sum = sat[y2 * (w + 1) + x2] + sat[y1 * (w + 1) + x1]
                - sat[y1 * (w + 1) + x2]
                - sat[y2 * (w + 1) + x1];
            bits.push((buf[y * w + x] as u64) * area * 100 < sum * 95);
        }
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrcode::{Color, QrCode};
    use ssh_key::{PrivateKey, private::Ed25519Keypair};

    fn read(
        code: &str,
        scale: usize,
        rotate: bool,
        noise: u8,
        angle: i32,
        attempt: usize,
    ) -> Option<Result<String, ()>> {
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
        Frame {
            y: &y,
            width: size,
            height: size,
            stride,
            angle,
        }
        .scan_attempt(attempt)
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
        for (scale, rotate, noise, angle, attempt) in [
            (5, false, 0, 0, 0),
            (5, true, 0, 0, 1),
            (5, true, 0, 90, 2),
            (8, false, 0, 90, 3),
            (8, false, 0, 90, 4),
            (9, false, 0, 90, 5),
            (4, true, 15, 270, 0),
        ] {
            assert!(
                read(&code, scale, rotate, noise, angle, attempt) == Some(Ok(code.clone())),
                "failed for scale={scale} rotate={rotate} noise={noise} angle={angle} attempt={attempt}"
            );
        }
    }

    #[test]
    fn rejects_other_and_malformed_codes() {
        for code in ["hello", "scpair1:e30"] {
            assert_eq!(read(code, 6, false, 0, 0, 0), Some(Err(())));
        }
    }
}
