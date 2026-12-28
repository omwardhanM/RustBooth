use std::io::Cursor;
use std::path::Path;

use image_webp::WebPDecoder;
use rb_fx::BgImage;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BG_DIM: u32 = 4096;
const MAX_BG_PIXELS: u64 = 16_777_216;
pub const THUMB_W: usize = 192;
pub const THUMB_H: usize = 108;

/// Embedded background replacement presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BgPreset {
    Office,
    Home,
    Studio,
    Nature,
}

impl BgPreset {
    pub const ALL: &'static [BgPreset] = &[Self::Office, Self::Home, Self::Studio, Self::Nature];

    pub fn from_slug(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "office" => Some(Self::Office),
            "home" => Some(Self::Home),
            "studio" => Some(Self::Studio),
            "nature" => Some(Self::Nature),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Office => "Office",
            Self::Home => "Home",
            Self::Studio => "Studio",
            Self::Nature => "Nature",
        }
    }

    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::Office => include_bytes!("../../../assets/backgrounds/office.jpg"),
            Self::Home => include_bytes!("../../../assets/backgrounds/home.jpg"),
            Self::Studio => include_bytes!("../../../assets/backgrounds/studio.jpg"),
            Self::Nature => include_bytes!("../../../assets/backgrounds/nature.jpg"),
        }
    }
}

pub fn load_app_icon() -> Option<BgImage> {
    decode_image_bytes(include_bytes!("../../../assets/icons/rustbooth.png"), 0).ok()
}

/// Bilinear RGBA8 downscaler shared by preset thumbnails and system tray icon pixmaps.
pub fn downsample_rgba(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || src.len() < sw * sh * 4 {
        return out;
    }
    let x_scale = sw as f32 / dw as f32;
    let y_scale = sh as f32 / dh as f32;
    for dy in 0..dh {
        let sy = ((dy as f32 + 0.5) * y_scale - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy - y0 as f32;
        for dx in 0..dw {
            let sx = ((dx as f32 + 0.5) * x_scale - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - x0 as f32;

            let i00 = (y0 * sw + x0) * 4;
            let i10 = (y0 * sw + x1) * 4;
            let i01 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;
            let dst = (dy * dw + dx) * 4;
            for c in 0..4 {
                let top = src[i00 + c] as f32 * (1.0 - fx) + src[i10 + c] as f32 * fx;
                let bot = src[i01 + c] as f32 * (1.0 - fx) + src[i11 + c] as f32 * fx;
                out[dst + c] = (top * (1.0 - fy) + bot * fy).round() as u8;
            }
        }
    }
    out
}

/// Center-crops `src` to match `dw:dh` aspect ratio, then bilinearly downscales to `dw×dh`
/// so portrait and ultrawide custom images never appear squished inside `16:9` thumbnail tiles.
pub fn downsample_cover_rgba(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || src.len() < sw * sh * 4 {
        return out;
    }
    let src_aspect = sw as f32 / sh as f32;
    let dst_aspect = dw as f32 / dh as f32;
    let (crop_x, crop_y, crop_w, crop_h) = if src_aspect > dst_aspect {
        let cw = sh as f32 * dst_aspect;
        ((sw as f32 - cw) * 0.5, 0.0, cw, sh as f32)
    } else {
        let ch = sw as f32 / dst_aspect;
        (0.0, (sh as f32 - ch) * 0.5, sw as f32, ch)
    };
    let x_scale = crop_w / dw as f32;
    let y_scale = crop_h / dh as f32;
    for dy in 0..dh {
        let sy = (crop_y + (dy as f32 + 0.5) * y_scale - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy - y0 as f32;
        for dx in 0..dw {
            let sx = (crop_x + (dx as f32 + 0.5) * x_scale - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - x0 as f32;

            let i00 = (y0 * sw + x0) * 4;
            let i10 = (y0 * sw + x1) * 4;
            let i01 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;
            let dst = (dy * dw + dx) * 4;
            for c in 0..4 {
                let top = src[i00 + c] as f32 * (1.0 - fx) + src[i10 + c] as f32 * fx;
                let bot = src[i01 + c] as f32 * (1.0 - fx) + src[i11 + c] as f32 * fx;
                out[dst + c] = (top * (1.0 - fy) + bot * fy).round() as u8;
            }
        }
    }
    out
}

pub fn load_preset_image(preset: BgPreset, seq: u64) -> Result<BgImage, String> {
    decode_image_bytes(preset.bytes(), seq)
        .map_err(|e| format!("failed to decode preset {}: {e}", preset.label()))
}

pub fn load_image_file(path: &Path, seq: u64) -> Result<BgImage, String> {
    let meta =
        std::fs::metadata(path).map_err(|e| format!("cannot access {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("not a regular file: {}", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "image too large ({:.1} MB > 32 MB limit)",
            meta.len() as f32 / (1024.0 * 1024.0)
        ));
    }
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    decode_image_bytes(&bytes, seq)
}

/// Decodes PNG, JPEG, or WebP bytes into tightly packed `RGBA8`, enforcing size caps.
pub fn decode_image_bytes(bytes: &[u8], seq: u64) -> Result<BgImage, String> {
    if bytes.is_empty() {
        return Err("image file is empty".into());
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes, seq)
    } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        decode_jpeg(bytes, seq)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        decode_webp(bytes, seq)
    } else {
        Err("unsupported image format (use PNG, JPEG, or WebP)".into())
    }
}

fn validate_dims(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("image has zero dimension".into());
    }
    if width > MAX_BG_DIM || height > MAX_BG_DIM || (width as u64) * (height as u64) > MAX_BG_PIXELS
    {
        return Err(format!(
            "image dimensions {width}x{height} exceed {MAX_BG_DIM}x{MAX_BG_DIM} limit"
        ));
    }
    Ok(())
}

fn decode_png(bytes: &[u8], seq: u64) -> Result<BgImage, String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("PNG decode failed: {e}"))?;
    let info = reader.info();
    let (w, h) = (info.width, info.height);
    let color_type = info.color_type;
    validate_dims(w, h)?;

    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| "PNG output buffer size overflow".to_string())?;
    let mut raw = vec![0u8; buf_size];
    let frame_info = reader
        .next_frame(&mut raw)
        .map_err(|e| format!("PNG frame decode failed: {e}"))?;
    let raw = &raw[..frame_info.buffer_size()];
    let pixels = (w as usize) * (h as usize);

    let data = match color_type {
        png::ColorType::Rgba => {
            if raw.len() < pixels * 4 {
                return Err("PNG RGBA buffer too short".into());
            }
            raw[..pixels * 4].to_vec()
        }
        png::ColorType::Rgb => {
            let mut rgba = Vec::with_capacity(pixels * 4);
            for rgb in raw.as_chunks::<3>().0.iter().take(pixels) {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            rgba
        }
        png::ColorType::GrayscaleAlpha => {
            let mut rgba = Vec::with_capacity(pixels * 4);
            for ga in raw.as_chunks::<2>().0.iter().take(pixels) {
                rgba.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
            rgba
        }
        png::ColorType::Grayscale => {
            let mut rgba = Vec::with_capacity(pixels * 4);
            for &g in raw.iter().take(pixels) {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
            rgba
        }
        png::ColorType::Indexed => return Err("unexpected indexed PNG after EXPAND".into()),
    };

    if data.len() != pixels * 4 {
        return Err("PNG pixel count mismatch".into());
    }
    Ok(BgImage {
        width: w,
        height: h,
        seq,
        data,
    })
}

fn decode_jpeg(bytes: &[u8], seq: u64) -> Result<BgImage, String> {
    let options = DecoderOptions::new_fast().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(Cursor::new(bytes), options);
    decoder
        .decode_headers()
        .map_err(|e| format!("JPEG header decode failed: {e:?}"))?;
    let info = decoder
        .info()
        .ok_or_else(|| "JPEG missing image info".to_string())?;
    let (w, h) = (info.width as u32, info.height as u32);
    validate_dims(w, h)?;

    let min_needed = (w as usize) * (h as usize) * 4;
    let needed = decoder.decoded_output_bytes().unwrap_or(0).max(min_needed);
    let mut data = vec![0u8; needed];
    decoder
        .decode_into(&mut data)
        .map_err(|e| format!("JPEG decode failed: {e:?}"))?;
    data.truncate(min_needed);
    Ok(BgImage {
        width: w,
        height: h,
        seq,
        data,
    })
}

fn decode_webp(bytes: &[u8], seq: u64) -> Result<BgImage, String> {
    let mut decoder =
        WebPDecoder::new(Cursor::new(bytes)).map_err(|e| format!("WebP header failed: {e}"))?;
    let (w, h) = decoder.dimensions();
    validate_dims(w, h)?;

    let has_alpha = decoder.has_alpha();
    let pixels = (w as usize) * (h as usize);
    let out_bytes = decoder
        .output_buffer_size()
        .ok_or_else(|| "WebP output buffer size overflow".to_string())?;
    let mut raw = vec![0u8; out_bytes];
    decoder
        .read_image(&mut raw)
        .map_err(|e| format!("WebP decode failed: {e}"))?;

    let data = if has_alpha {
        if raw.len() < pixels * 4 {
            return Err("WebP RGBA buffer too short".into());
        }
        raw[..pixels * 4].to_vec()
    } else {
        if raw.len() < pixels * 3 {
            return Err("WebP RGB buffer too short".into());
        }
        let mut rgba = Vec::with_capacity(pixels * 4);
        for rgb in raw.as_chunks::<3>().0.iter().take(pixels) {
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        rgba
    };

    Ok(BgImage {
        width: w,
        height: h,
        seq,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsample_rgba_preserves_solid_color() {
        let src = [42u8, 128, 220, 255].repeat(8 * 8);
        let out = downsample_rgba(&src, 8, 8, 4, 4);
        assert_eq!(out.len(), 4 * 4 * 4);
        for px in out.as_chunks::<4>().0 {
            assert_eq!(px, &[42, 128, 220, 255]);
        }
    }

    #[test]
    fn downsample_cover_rgba_crops_without_distortion() {
        // 32x9 image: outer left/right 8 cols are red, middle 16 cols are green (16:9 center).
        let (sw, sh) = (32, 9);
        let mut src = Vec::with_capacity(sw * sh * 4);
        for _y in 0..sh {
            for x in 0..sw {
                let px = if (8..24).contains(&x) {
                    [0u8, 255, 0, 255]
                } else {
                    [255u8, 0, 0, 255]
                };
                src.extend_from_slice(&px);
            }
        }
        let out = downsample_cover_rgba(&src, sw, sh, 16, 9);
        assert_eq!(out.len(), 16 * 9 * 4);
        for px in out.as_chunks::<4>().0 {
            assert_eq!(px, &[0, 255, 0, 255]);
        }
        assert!(downsample_cover_rgba(&[], 0, 0, 4, 4)
            .iter()
            .all(|&b| b == 0));
    }

    #[test]
    fn decodes_embedded_app_icon() {
        let icon = load_app_icon().expect("embedded rustbooth.png should decode");
        assert_eq!((icon.width, icon.height), (512, 512));
        assert_eq!(icon.data.len(), 512 * 512 * 4);
    }

    #[test]
    fn decodes_all_hicolor_icon_sizes_with_alpha() {
        for &(expected, bytes) in &[
            (
                64u32,
                include_bytes!("../../../assets/icons/rustbooth-64.png").as_slice(),
            ),
            (
                128u32,
                include_bytes!("../../../assets/icons/rustbooth-128.png").as_slice(),
            ),
            (
                256u32,
                include_bytes!("../../../assets/icons/rustbooth-256.png").as_slice(),
            ),
            (
                512u32,
                include_bytes!("../../../assets/icons/rustbooth.png").as_slice(),
            ),
        ] {
            let img = decode_image_bytes(bytes, 0).expect("icon PNG must decode");
            assert_eq!((img.width, img.height), (expected, expected));
            assert!(img.data.as_chunks::<4>().0.iter().any(|px| px[3] > 200));
            assert!(img.data.as_chunks::<4>().0.iter().any(|px| px[3] < 50));
        }
    }

    #[test]
    fn decodes_all_embedded_presets() {
        for (i, &preset) in BgPreset::ALL.iter().enumerate() {
            let img = load_preset_image(preset, (i + 1) as u64)
                .unwrap_or_else(|e| panic!("preset {} failed: {e}", preset.label()));
            assert!(img.width >= 640 && img.height >= 360);
            assert_eq!(
                img.data.len(),
                (img.width as usize) * (img.height as usize) * 4
            );
        }
    }

    #[test]
    fn rejects_unsupported_and_corrupt_bytes() {
        assert!(decode_image_bytes(&[], 1).is_err());
        assert!(decode_image_bytes(b"not an image", 1).is_err());
        assert!(decode_image_bytes(b"\x89PNG\r\n\x1a\nbad", 1).is_err());
        assert!(decode_image_bytes(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00], 1).is_err());
        assert!(decode_image_bytes(b"RIFF\x00\x00\x00\x00WEBPbad", 1).is_err());
    }

    #[test]
    fn rejects_oversized_dimensions() {
        assert!(validate_dims(5000, 100).is_err());
        assert!(validate_dims(0, 100).is_err());
        assert!(validate_dims(1920, 1080).is_ok());
    }

    #[test]
    fn preset_slugs_round_trip() {
        assert_eq!(BgPreset::from_slug("office"), Some(BgPreset::Office));
        assert_eq!(BgPreset::from_slug("HOME"), Some(BgPreset::Home));
        assert_eq!(BgPreset::from_slug("studio"), Some(BgPreset::Studio));
        assert_eq!(BgPreset::from_slug("nature"), Some(BgPreset::Nature));
        assert_eq!(BgPreset::from_slug("mars"), None);
    }
}
