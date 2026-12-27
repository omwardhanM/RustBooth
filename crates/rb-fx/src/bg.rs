use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crate::blur::BackgroundBlur;
use crate::mask_refine::blend_u8;

/// Mutually exclusive background effect modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BgMode {
    #[default]
    None,
    Blur,
    Color,
    Image,
}

impl BgMode {
    pub const ALL: &'static [BgMode] = &[Self::None, Self::Blur, Self::Color, Self::Image];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Blur => "Blur",
            Self::Color => "Solid Color",
            Self::Image => "Image",
        }
    }

    pub(crate) const fn to_bits(self) -> u64 {
        match self {
            Self::None => 0,
            Self::Blur => 1,
            Self::Color => 2,
            Self::Image => 3,
        }
    }

    pub(crate) const fn from_bits(bits: u64) -> Self {
        match bits {
            1 => Self::Blur,
            2 => Self::Color,
            3 => Self::Image,
            _ => Self::None,
        }
    }
}

/// Four tasteful non-green solid-color background presets.
pub const SOLID_COLOR_PRESETS: [(&str, [u8; 3]); 4] = [
    ("Charcoal", [0x1E, 0x22, 0x2A]),
    ("Cream", [0xE8, 0xDF, 0xD3]),
    ("Slate Blue", [0x2B, 0x4C, 0x7E]),
    ("Soft White", [0xF2, 0xF4, 0xF7]),
];

/// Decoded `RGBA8` background image tagged with a monotonically increasing sequence number.
#[derive(Clone, Debug)]
pub struct BgImage {
    pub width: u32,
    pub height: u32,
    pub seq: u64,
    pub data: Vec<u8>,
}

struct SharedBgImageInner {
    seq: AtomicU64,
    image: RwLock<Option<Arc<BgImage>>>,
}

/// Lock-free-checked shared background image slot.
///
/// The capture thread compares `seq()` (~1 ns) every frame and acquires the `RwLock`
/// only when the user actually selects a different image.
#[derive(Clone)]
pub struct SharedBgImage(Arc<SharedBgImageInner>);

impl Default for SharedBgImage {
    fn default() -> Self {
        Self(Arc::new(SharedBgImageInner {
            seq: AtomicU64::new(0),
            image: RwLock::new(None),
        }))
    }
}

impl SharedBgImage {
    pub fn set(&self, image: Option<Arc<BgImage>>) {
        let next_seq = image.as_ref().map_or(0, |img| img.seq);
        if let Ok(mut slot) = self.0.image.write() {
            *slot = image;
            self.0.seq.store(next_seq, Ordering::Release);
        }
    }

    pub fn seq(&self) -> u64 {
        self.0.seq.load(Ordering::Acquire)
    }

    pub fn get(&self) -> Option<Arc<BgImage>> {
        self.0.image.read().ok().and_then(|g| g.clone())
    }
}

/// Real-time background replacer using a cached cover-fit buffer, optional cached
/// Dual Kawase pre-blur, and the shared `u8` mask LUT.
#[derive(Default)]
pub struct BgReplacer {
    cover_key: (u64, usize, usize),
    cover_bg: Vec<u8>,
    scaled_key: (u64, usize, usize, u8),
    scaled_bg: Vec<u8>,
}

impl BgReplacer {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Replaces background pixels with a solid RGB color using integer blending.
    pub fn apply_color_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        mask_lut: &[u8],
        color: [u8; 3],
    ) {
        let pixels = frame_w.saturating_mul(frame_h);
        if pixels == 0 || rgba.len() < pixels * 4 || mask_lut.len() < pixels {
            return;
        }
        let [cr, cg, cb] = color;
        for (px, &m) in rgba[..pixels * 4]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(&mask_lut[..pixels])
        {
            if m == 255 {
                continue;
            }
            if m == 0 {
                px[0] = cr;
                px[1] = cg;
                px[2] = cb;
                px[3] = 255;
            } else {
                px[0] = blend_u8(px[0], cr, m);
                px[1] = blend_u8(px[1], cg, m);
                px[2] = blend_u8(px[2], cb, m);
                px[3] = 255;
            }
        }
    }

    /// Replaces background pixels with a cover-fit (aspect-ratio-preserving center-crop)
    /// copy of `bg_image`, optionally pre-blurred once when `(seq, w, h, blur_strength)` changes.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_image_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        mask_lut: &[u8],
        bg_image: &BgImage,
        blur_strength: u8,
        blur: &mut BackgroundBlur,
    ) {
        let pixels = frame_w.saturating_mul(frame_h);
        if pixels == 0
            || bg_image.width == 0
            || bg_image.height == 0
            || bg_image.data.len() < (bg_image.width as usize) * (bg_image.height as usize) * 4
            || rgba.len() < pixels * 4
            || mask_lut.len() < pixels
        {
            return;
        }
        let byte_len = pixels * 4;
        let c_key = (bg_image.seq, frame_w, frame_h);
        if self.cover_key != c_key || self.cover_bg.len() != byte_len {
            scale_cover_bilinear(bg_image, frame_w, frame_h, &mut self.cover_bg);
            self.cover_key = c_key;
            self.scaled_key = (0, 0, 0, 0);
        }

        let active_bg: &[u8] = if blur_strength == 0 {
            &self.cover_bg[..byte_len]
        } else {
            let s_key = (bg_image.seq, frame_w, frame_h, blur_strength);
            if self.scaled_key != s_key || self.scaled_bg.len() != byte_len {
                if self.scaled_bg.len() != byte_len {
                    self.scaled_bg.resize(byte_len, 255);
                }
                self.scaled_bg.copy_from_slice(&self.cover_bg[..byte_len]);
                blur.blur_rgba_full_in_place(
                    &mut self.scaled_bg,
                    frame_w,
                    frame_h,
                    blur_strength as f32 / 255.0,
                );
                self.scaled_key = s_key;
            }
            &self.scaled_bg[..byte_len]
        };

        for ((px, bpx), &m) in rgba[..byte_len]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(active_bg.as_chunks::<4>().0.iter())
            .zip(&mask_lut[..pixels])
        {
            if m == 255 {
                continue;
            }
            if m == 0 {
                px.copy_from_slice(bpx);
            } else {
                px[0] = blend_u8(px[0], bpx[0], m);
                px[1] = blend_u8(px[1], bpx[1], m);
                px[2] = blend_u8(px[2], bpx[2], m);
                px[3] = 255;
            }
        }
    }
}

/// Bilinearly scales `src` into `dst_w x dst_h` using CSS-style `object-fit: cover`
/// (preserves aspect ratio and center-crops overflow so there are never black bars or distortion).
fn scale_cover_bilinear(src: &BgImage, dst_w: usize, dst_h: usize, out: &mut Vec<u8>) {
    let sw = src.width as usize;
    let sh = src.height as usize;
    let needed = dst_w * dst_h * 4;
    if out.len() != needed {
        out.resize(needed, 255);
    }

    let scale = (dst_w as f32 / sw as f32).max(dst_h as f32 / sh as f32);
    let crop_w = dst_w as f32 / scale;
    let crop_h = dst_h as f32 / scale;
    let off_x = ((sw as f32 - crop_w) * 0.5).max(0.0);
    let off_y = ((sh as f32 - crop_h) * 0.5).max(0.0);
    let max_x = sw.saturating_sub(1);
    let max_y = sh.saturating_sub(1);
    let step_x = crop_w / dst_w as f32;
    let step_y = crop_h / dst_h as f32;

    let mut x_lut = Vec::with_capacity(dst_w);
    for dx in 0..dst_w {
        let sx = (off_x + (dx as f32 + 0.5) * step_x - 0.5).clamp(0.0, max_x as f32);
        let x0 = sx.floor() as usize;
        let x1 = (x0 + 1).min(max_x);
        x_lut.push((x0 * 4, x1 * 4, sx - x0 as f32));
    }

    let src_row_bytes = sw * 4;
    let dst_row_bytes = dst_w * 4;
    for dy in 0..dst_h {
        let sy = (off_y + (dy as f32 + 0.5) * step_y - 0.5).clamp(0.0, max_y as f32);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(max_y);
        let fy = sy - y0 as f32;
        let inv_fy = 1.0 - fy;
        let srow0 = &src.data[y0 * src_row_bytes..(y0 + 1) * src_row_bytes];
        let srow1 = &src.data[y1 * src_row_bytes..(y1 + 1) * src_row_bytes];
        let drow = &mut out[dy * dst_row_bytes..(dy + 1) * dst_row_bytes];

        for (dp, &(i0, i1, fx)) in drow.as_chunks_mut::<4>().0.iter_mut().zip(x_lut.iter()) {
            let inv_fx = 1.0 - fx;
            let w00 = inv_fx * inv_fy;
            let w01 = fx * inv_fy;
            let w10 = inv_fx * fy;
            let w11 = fx * fy;
            dp[0] = (srow0[i0] as f32 * w00
                + srow0[i1] as f32 * w01
                + srow1[i0] as f32 * w10
                + srow1[i1] as f32 * w11) as u8;
            dp[1] = (srow0[i0 + 1] as f32 * w00
                + srow0[i1 + 1] as f32 * w01
                + srow1[i0 + 1] as f32 * w10
                + srow1[i1 + 1] as f32 * w11) as u8;
            dp[2] = (srow0[i0 + 2] as f32 * w00
                + srow0[i1 + 2] as f32 * w01
                + srow1[i0 + 2] as f32 * w10
                + srow1[i1 + 2] as f32 * w11) as u8;
            dp[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_keeps_fg_sharp_and_replaces_bg() {
        let mut replacer = BgReplacer::new();
        let mut rgba = vec![
            10, 20, 30, 255, // bg (0)
            100, 100, 100, 255, // edge (128)
            200, 50, 25, 255, // fg (255)
        ];
        let lut = [0u8, 128, 255];
        replacer.apply_color_in_place(&mut rgba, 3, 1, &lut, [20, 40, 200]);

        assert_eq!(&rgba[0..4], &[20, 40, 200, 255]);
        assert!((rgba[4] as i32 - 60).abs() <= 1);
        assert!((rgba[5] as i32 - 70).abs() <= 1);
        assert!((rgba[6] as i32 - 150).abs() <= 1);
        assert_eq!(&rgba[8..12], &[200, 50, 25, 255]);
    }

    #[test]
    fn image_cover_fit_crops_without_distortion() {
        let mut src_data = Vec::new();
        for _y in 0..2 {
            src_data.extend_from_slice(&[255, 0, 0, 255]);
            src_data.extend_from_slice(&[0, 255, 0, 255]);
            src_data.extend_from_slice(&[0, 255, 0, 255]);
            src_data.extend_from_slice(&[0, 0, 255, 255]);
        }
        let img = BgImage {
            width: 4,
            height: 2,
            seq: 1,
            data: src_data,
        };
        let mut out = Vec::new();
        scale_cover_bilinear(&img, 2, 2, &mut out);
        for px in out.as_chunks::<4>().0 {
            assert_eq!(px, &[0, 255, 0, 255]);
        }

        let mut p_data = Vec::new();
        for y in 0..4 {
            let col = if y == 0 {
                [255, 0, 0, 255]
            } else if y == 3 {
                [0, 0, 255, 255]
            } else {
                [0, 255, 0, 255]
            };
            p_data.extend_from_slice(&col);
            p_data.extend_from_slice(&col);
        }
        let p_img = BgImage {
            width: 2,
            height: 4,
            seq: 2,
            data: p_data,
        };
        scale_cover_bilinear(&p_img, 2, 2, &mut out);
        for px in out.as_chunks::<4>().0 {
            assert_eq!(px, &[0, 255, 0, 255]);
        }
    }

    #[test]
    fn image_composite_keeps_fg_sharp_and_replaces_bg() {
        let mut replacer = BgReplacer::new();
        let mut blur = BackgroundBlur::new();
        let bg = BgImage {
            width: 2,
            height: 1,
            seq: 1,
            data: vec![0, 0, 200, 255, 0, 0, 200, 255],
        };
        let mut rgba = vec![100, 100, 100, 255, 220, 10, 10, 255];
        let lut = [0u8, 255];
        replacer.apply_image_in_place(&mut rgba, 2, 1, &lut, &bg, 0, &mut blur);
        assert_eq!(&rgba[0..4], &[0, 0, 200, 255]);
        assert_eq!(&rgba[4..8], &[220, 10, 10, 255]);
    }

    #[test]
    fn image_blur_smooths_bg_without_affecting_fg() {
        let mut replacer = BgReplacer::new();
        let mut blur = BackgroundBlur::new();
        let (w, h) = (64usize, 36usize);
        let mut bg_data = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let v = if x < w / 2 { 255u8 } else { 0u8 };
                let i = (y * w + x) * 4;
                bg_data[i] = v;
                bg_data[i + 1] = v;
                bg_data[i + 2] = v;
                bg_data[i + 3] = 255;
            }
        }
        let bg = BgImage {
            width: w as u32,
            height: h as u32,
            seq: 7,
            data: bg_data,
        };
        let mut lut = vec![0u8; w * h];
        // Mark bottom-right pixel as foreground so it must stay untouched.
        lut[(h - 1) * w + (w - 1)] = 255;

        let mut sharp = vec![40u8; w * h * 4];
        replacer.apply_image_in_place(&mut sharp, w, h, &lut, &bg, 0, &mut blur);
        assert_eq!(sharp[((h / 2) * w + (w / 2 - 1)) * 4], 255);
        assert_eq!(sharp[((h / 2) * w + (w / 2)) * 4], 0);
        assert_eq!(sharp[((h - 1) * w + (w - 1)) * 4], 40);

        let mut blurred = vec![40u8; w * h * 4];
        replacer.apply_image_in_place(&mut blurred, w, h, &lut, &bg, 180, &mut blur);
        let left_edge = blurred[((h / 2) * w + (w / 2 - 1)) * 4];
        let right_edge = blurred[((h / 2) * w + (w / 2)) * 4];
        assert!(
            left_edge < 240,
            "expected left edge smoothed, got {left_edge}"
        );
        assert!(
            right_edge > 15,
            "expected right edge smoothed, got {right_edge}"
        );
        assert_eq!(blurred[((h - 1) * w + (w - 1)) * 4], 40);
    }
}
