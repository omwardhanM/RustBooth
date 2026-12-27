use std::io::Cursor;

use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// Reusable pure-Rust MJPEG decoder backed by `zune-jpeg`.
pub struct MjpgDecoder {
    options: DecoderOptions,
}

impl MjpgDecoder {
    pub fn new() -> Self {
        let options = DecoderOptions::new_fast().jpeg_set_out_colorspace(ColorSpace::RGBA);
        Self { options }
    }

    /// Decodes a single JPEG/MJPEG frame into `out` as tightly packed `RGBA8`.
    /// Returns `(width, height)` on success.
    pub fn decode_into(&self, jpeg_bytes: &[u8], out: &mut Vec<u8>) -> Result<(u32, u32), String> {
        let mut decoder = JpegDecoder::new_with_options(Cursor::new(jpeg_bytes), self.options);
        decoder
            .decode_headers()
            .map_err(|e| format!("jpeg header decode failed: {e:?}"))?;
        let info = decoder
            .info()
            .ok_or_else(|| "jpeg missing image info".to_string())?;
        let w = info.width as u32;
        let h = info.height as u32;
        if w == 0 || h == 0 {
            return Err("jpeg has zero dimension".to_string());
        }
        let min_needed = (w as usize) * (h as usize) * 4;
        let needed = decoder.decoded_output_bytes().unwrap_or(0).max(min_needed);
        if out.len() != needed {
            out.resize(needed, 0);
        }
        decoder
            .decode_into(out)
            .map_err(|e| format!("jpeg decode failed: {e:?}"))?;
        Ok((w, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_truncated_frame_without_panic() {
        let dec = MjpgDecoder::new();
        let mut out = Vec::new();
        assert!(dec
            .decode_into(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00], &mut out)
            .is_err());
    }

    #[test]
    fn rejects_empty_buffer_without_panic() {
        let dec = MjpgDecoder::new();
        let mut out = Vec::new();
        assert!(dec.decode_into(&[], &mut out).is_err());
    }
}
