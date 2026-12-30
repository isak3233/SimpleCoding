//! Image attachment validation, encoding, and local storage helpers.

use crate::protocol::ImageAttachment;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_IMAGES_PER_MESSAGE: usize = 4;

pub fn mime_for_ext(ext: &str) -> Option<&'static str> {
    match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

pub fn ext_for_mime(mime: &str) -> Option<&'static str> {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some("png"),
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        _ => None,
    }
}

fn clean_file_stem(name: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "image".into()
    } else {
        trimmed.into()
    }
}

pub fn read_image_file(path: &Path) -> Result<ImageAttachment, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .ok_or_else(|| "Unsupported image format (no file extension)".to_string())?;
    let mime = mime_for_ext(ext)
        .ok_or_else(|| format!("Unsupported image format: .{ext} (use png, jpg, webp, or gif)"))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not read image: {e}"))?;
    if meta.len() > MAX_IMAGE_BYTES as u64 {
        return Err(format!(
            "Image is too large ({} MB; max {} MB)",
            meta.len() / (1024 * 1024),
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read image: {e}"))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "Image is too large (max {} MB)",
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image")
        .to_string();
    Ok(ImageAttachment {
        name,
        mime: mime.to_string(),
        data_base64: STANDARD.encode(&bytes),
    })
}

pub fn encode_image_bytes(
    name: String,
    mime: String,
    bytes: &[u8],
) -> Result<ImageAttachment, String> {
    if bytes.is_empty() {
        return Err("Image data is empty".into());
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "Image is too large (max {} MB)",
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    if ext_for_mime(&mime).is_none() {
        return Err(format!("Unsupported image MIME type: {mime}"));
    }
    Ok(ImageAttachment {
        name,
        mime,
        data_base64: STANDARD.encode(bytes),
    })
}

pub fn encode_png_attachment(name: &str, png_bytes: &[u8]) -> Result<ImageAttachment, String> {
    if png_bytes.is_empty() {
        return Err("Image data is empty".into());
    }
    if png_bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "Image is too large (max {} MB)",
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let name = if name.trim().is_empty() {
        "clipboard.png".into()
    } else {
        name.to_string()
    };
    Ok(ImageAttachment {
        name,
        mime: "image/png".into(),
        data_base64: STANDARD.encode(png_bytes),
    })
}

/// Decodes standard base64 image payload bytes.
pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    STANDARD
        .decode(input.trim())
        .map_err(|e| format!("Invalid base64 image data: {e}"))
}

/// Saves image attachments under `data_dir()/attachments/<session_id>/` and returns absolute paths.
pub fn save_attachments(
    session_id: Uuid,
    attachments: &[ImageAttachment],
) -> Result<Vec<PathBuf>, String> {
    if attachments.is_empty() {
        return Ok(Vec::new());
    }
    if attachments.len() > MAX_IMAGES_PER_MESSAGE {
        return Err(format!(
            "Too many images (max {MAX_IMAGES_PER_MESSAGE} per message)"
        ));
    }
    let dir = crate::data_dir()
        .join("attachments")
        .join(session_id.to_string());
    crate::private::own_dir(&dir).map_err(|e| format!("Could not create attachments dir: {e}"))?;
    let mut paths = Vec::with_capacity(attachments.len());
    for att in attachments {
        let ext = ext_for_mime(&att.mime)
            .ok_or_else(|| format!("Unsupported image MIME type: {}", att.mime))?;
        let bytes = STANDARD
            .decode(att.data_base64.trim())
            .map_err(|e| format!("Invalid base64 image data: {e}"))?;
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
            return Err(format!(
                "Image size out of range (max {} MB)",
                MAX_IMAGE_BYTES / (1024 * 1024)
            ));
        }
        let stem = clean_file_stem(&att.name);
        let path = dir.join(format!("{}-{stem}.{ext}", Uuid::new_v4()));
        crate::private::write(&path, &bytes).map_err(|e| format!("Could not save image: {e}"))?;
        paths.push(path);
    }
    Ok(paths)
}

/// Extracts local image paths referenced as Markdown images `![alt](path)` in `markdown`.
/// Ignores remote `http://`/`https://` URLs, strips `file://`, resolves relative paths against
/// `workdir`, and only returns existing files with supported image extensions.
pub fn extract_markdown_image_paths(markdown: &str, workdir: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut rest = markdown;
    while let Some(start) = rest.find("![") {
        rest = &rest[start + 2..];
        let Some(alt_end) = rest.find(']') else {
            break;
        };
        let alt = rest[..alt_end].trim().to_string();
        let after_alt = &rest[alt_end + 1..];
        if !after_alt.starts_with('(') {
            continue;
        }
        let target_src = &after_alt[1..];
        let Some(close) = target_src.find(')') else {
            break;
        };
        let raw = target_src[..close].trim();
        rest = &target_src[close + 1..];
        let raw = raw
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(raw)
            .split_whitespace()
            .next()
            .unwrap_or("");
        if raw.is_empty() {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("data:")
        {
            continue;
        }
        let cleaned = if let Some(after_scheme) = raw.strip_prefix("file://") {
            let decoded = after_scheme.replace("%20", " ");
            if cfg!(windows) && decoded.starts_with('/') && decoded.as_bytes().get(2) == Some(&b':')
            {
                decoded[1..].to_string()
            } else if let Some(stripped) = decoded.strip_prefix("localhost/") {
                format!("/{stripped}")
            } else {
                decoded
            }
        } else {
            raw.replace("%20", " ")
        };
        let candidate = Path::new(&cleaned);
        let resolved = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            workdir.join(candidate)
        };
        let ext_ok = resolved
            .extension()
            .and_then(|e| e.to_str())
            .and_then(mime_for_ext)
            .is_some();
        if ext_ok && resolved.is_file() && seen.insert(resolved.clone()) {
            found.push((alt, resolved));
            if found.len() >= MAX_IMAGES_PER_MESSAGE {
                break;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_encodes_images() {
        let dir = std::env::temp_dir().join(format!("sc-core-att-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\ntest").unwrap();
        let att = read_image_file(&png).unwrap();
        assert_eq!(att.name, "shot.png");
        assert_eq!(att.mime, "image/png");
        assert!(!att.data_base64.is_empty());

        let bad_ext = dir.join("note.txt");
        std::fs::write(&bad_ext, b"hi").unwrap();
        assert!(read_image_file(&bad_ext).is_err());

        assert!(encode_png_attachment("big.png", &vec![0u8; MAX_IMAGE_BYTES + 1]).is_err());
        assert_eq!(ext_for_mime("image/jpeg"), Some("jpg"));
        assert_eq!(mime_for_ext(".webp"), Some("image/webp"));
        assert_eq!(clean_file_stem("../../weird file!.png"), "weird-file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_local_markdown_images_only() {
        let dir = std::env::temp_dir().join(format!("sc-core-mdimg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("shot.png");
        let img2 = dir.join("shot2.jpg");
        std::fs::write(&img, b"\x89PNG\r\n\x1a\ntest").unwrap();
        std::fs::write(&img2, b"\xff\xd8\xff\xe0test").unwrap();
        let md = format!(
            "Here is ![Result](shot.png) and ![Dup]({}) and ![Web](https://example.com/a.png) and ![Missing](nope.png) and ![Abs]({})",
            img.display(),
            img2.display()
        );
        let extracted = extract_markdown_image_paths(&md, &dir);
        assert_eq!(extracted.len(), 2);
        assert_eq!(extracted[0].0, "Result");
        assert_eq!(extracted[0].1, img);
        assert_eq!(extracted[1].0, "Abs");
        assert_eq!(extracted[1].1, img2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
