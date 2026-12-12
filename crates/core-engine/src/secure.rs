//! Whole-file operations done with lopdf: AES-256 protection, unlocking and compression.
use std::{collections::BTreeMap, io::Cursor, sync::Arc};

use anyhow::{Context, Result};
use lopdf::{
    encryption::crypt_filters::{Aes256CryptFilter, CryptFilter},
    Document, EncryptionState, EncryptionVersion, Object, Permissions,
};

use crate::edit::{CompressLevel, Protect};

/// AES-256 (PDF 2.0, V5/R6). `owner_password` defaults to a random one so permissions stick.
pub fn protect(pdf: &[u8], p: &Protect) -> Result<Vec<u8>> {
    anyhow::ensure!(!p.user_password.is_empty() || !(p.allow_print && p.allow_copy && p.allow_edit), "set an open password or restrict a permission");
    let mut doc = Document::load_mem(pdf)?;
    anyhow::ensure!(!doc.is_encrypted(), "document is already encrypted");
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    let owner = if p.owner_password.is_empty() {
        let mut r = [0u8; 16];
        getrandom::fill(&mut r).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
        r.iter().map(|b| format!("{b:02x}")).collect()
    } else {
        p.owner_password.clone()
    };
    let mut perms = Permissions::COPYABLE_FOR_ACCESSIBILITY;
    if p.allow_print {
        perms |= Permissions::PRINTABLE | Permissions::PRINTABLE_IN_HIGH_QUALITY;
    }
    if p.allow_copy {
        perms |= Permissions::COPYABLE;
    }
    if p.allow_edit {
        perms |= Permissions::MODIFIABLE | Permissions::ANNOTABLE | Permissions::FILLABLE | Permissions::ASSEMBLABLE;
    }
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: &owner,
        user_password: &p.user_password,
        permissions: perms,
    })?;
    doc.encrypt(&state)?;
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

/// Removes encryption with the open or owner password.
pub fn unlock(pdf: &[u8], password: &str) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem_with_options(pdf, lopdf::LoadOptions::with_password(password)).context("wrong password")?;
    if let Ok(id) = doc.trailer.get(b"Encrypt").and_then(Object::as_reference) {
        doc.objects.remove(&id);
    }
    doc.trailer.remove(b"Encrypt");
    doc.encryption_state = None;
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

/// Recompresses large images as JPEG, drops metadata and unused objects.
pub fn compress(pdf: &[u8], level: CompressLevel) -> Result<Vec<u8>> {
    let (max_px, quality) = match level {
        CompressLevel::Low => (2400u32, 85u8),
        CompressLevel::Medium => (1600, 72),
        CompressLevel::High => (1000, 55),
    };
    let mut doc = Document::load_mem(pdf)?;
    for object in doc.objects.values_mut() {
        let Object::Stream(stream) = object else { continue };
        if let Some(jpeg) = recompress(stream, max_px, quality) {
            let (bytes, w, h, gray) = jpeg;
            if bytes.len() < stream.content.len() {
                let d = &mut stream.dict;
                d.set("Filter", "DCTDecode");
                d.set("Width", w as i64);
                d.set("Height", h as i64);
                d.set("BitsPerComponent", 8);
                d.set("ColorSpace", if gray { "DeviceGray" } else { "DeviceRGB" });
                d.remove(b"DecodeParms");
                d.remove(b"Decode");
                stream.set_content(bytes);
            }
        }
    }
    // Strip metadata (XMP and document info).
    if let Ok(catalog) = doc.catalog_mut() {
        catalog.remove(b"Metadata");
    }
    doc.trailer.remove(b"Info");
    doc.prune_objects();
    doc.compress();
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

/// Decodes an 8-bit RGB/gray image stream (JPEG or Flate) and re-encodes it as a smaller JPEG.
fn recompress(stream: &lopdf::Stream, max_px: u32, quality: u8) -> Option<(Vec<u8>, u32, u32, bool)> {
    let d = &stream.dict;
    if d.get(b"Subtype").ok()?.as_name().ok()? != b"Image" || d.has(b"ImageMask") || d.has(b"Decode") {
        return None;
    }
    let filter = d.get(b"Filter").ok().and_then(|f| match f {
        Object::Name(n) => Some(n.clone()),
        Object::Array(a) if a.len() == 1 => a[0].as_name().ok().map(<[u8]>::to_vec),
        _ => None,
    });
    let img = match filter.as_deref() {
        Some(b"DCTDecode") => image::load_from_memory_with_format(&stream.content, image::ImageFormat::Jpeg).ok()?,
        Some(b"FlateDecode") => {
            let (w, h) = (d.get(b"Width").ok()?.as_i64().ok()? as u32, d.get(b"Height").ok()?.as_i64().ok()? as u32);
            if d.get(b"BitsPerComponent").ok()?.as_i64().ok()? != 8 {
                return None;
            }
            let channels = match d.get(b"ColorSpace").ok()?.as_name().ok()? {
                b"DeviceRGB" => 3,
                b"DeviceGray" => 1,
                _ => return None, // indexed, CMYK, ICC…: leave alone
            };
            let raw = stream.decompressed_content().ok()?;
            if channels == 3 {
                image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, raw)?)
            } else {
                image::DynamicImage::ImageLuma8(image::GrayImage::from_raw(w, h, raw)?)
            }
        }
        _ => return None,
    };
    let gray = matches!(img.color(), image::ColorType::L8 | image::ColorType::L16);
    let img = if img.width().max(img.height()) > max_px { img.resize(max_px, max_px, image::imageops::FilterType::Lanczos3) } else { img };
    let img = if gray { image::DynamicImage::ImageLuma8(img.to_luma8()) } else { image::DynamicImage::ImageRgb8(img.to_rgb8()) };
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(Cursor::new(&mut out), quality).encode_image(&img).ok()?;
    Some((out, img.width(), img.height(), gray))
}
