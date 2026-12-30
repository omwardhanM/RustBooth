mod bg;
mod blur;
mod color_grade;
mod mask_refine;

use bg::BgReplacer;
pub use bg::{BgImage, BgMode, SharedBgImage, SOLID_COLOR_PRESETS};
use blur::BackgroundBlur;
use color_grade::ColorGrader;
pub use color_grade::ColorSettings;
use mask_refine::MaskRefiner;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rb_core::{Frame, PixelFormat};

const MIRROR_BIT: u64 = 0b0000_0001;
const FLIP_V_BIT: u64 = 0b0000_0010;
const SEG_VIEW_SHIFT: u64 = 2;
const SEG_VIEW_MASK: u64 = 0b0000_1100;
const SEG_TO_OUT_BIT: u64 = 0b0001_0000;
const BG_MODE_SHIFT: u64 = 5;
const BG_MODE_MASK: u64 = 0b0110_0000;
const BLUR_STRENGTH_SHIFT: u64 = 8;
const BLUR_STRENGTH_MASK: u64 = 0x0000_0000_0000_FF00;
const BG_R_SHIFT: u64 = 16;
const BG_G_SHIFT: u64 = 24;
const BG_B_SHIFT: u64 = 32;
const BG_IMG_BLUR_SHIFT: u64 = 40;
const BG_IMG_BLUR_MASK: u64 = 0x0000_FF00_0000_0000;

/// Debug visualization modes for inspecting the segmentation alpha matte.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SegViewMode {
    #[default]
    Off,
    /// Raw grayscale alpha matte (`0 = black`, `1 = white`).
    Mask,
    /// Semi-transparent green tint on background pixels.
    Overlay,
    /// Foreground multiplied by alpha over pure black (reveals edge halos).
    Cutout,
}

impl SegViewMode {
    pub const ALL: &'static [SegViewMode] = &[Self::Off, Self::Mask, Self::Overlay, Self::Cutout];

    pub fn from_slug(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "mask" => Some(Self::Mask),
            "overlay" | "green" => Some(Self::Overlay),
            "cutout" | "black" => Some(Self::Cutout),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Mask => "Mask (Grayscale)",
            Self::Overlay => "Overlay (Green Tint)",
            Self::Cutout => "Cutout (Black BG)",
        }
    }

    const fn to_bits(self) -> u64 {
        match self {
            Self::Off => 0,
            Self::Mask => 1,
            Self::Overlay => 2,
            Self::Cutout => 3,
        }
    }

    const fn from_bits(bits: u64) -> Self {
        match bits {
            1 => Self::Mask,
            2 => Self::Overlay,
            3 => Self::Cutout,
            _ => Self::Off,
        }
    }
}

/// Toggleable frame effects applied before frames reach virtual camera outputs or preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FxSettings {
    pub mirror: bool,
    pub flip_vertical: bool,
    pub seg_view: SegViewMode,
    pub apply_seg_to_output: bool,
    pub bg_mode: BgMode,
    /// Blur strength quantized to `0..=255` (`0.0..=1.0`) for `BgMode::Blur`.
    pub blur_strength: u8,
    /// Optional blur strength quantized to `0..=255` (`0.0..=1.0`) for `BgMode::Image`.
    pub bg_image_blur: u8,
    /// Solid background replacement color (`RGB8`).
    pub bg_color: [u8; 3],
    /// Single-pass whole-frame color grading settings (`Radiance`, `Brightness`, `Contrast`,
    /// `Saturation`, `Warmth`).
    pub color: ColorSettings,
}

impl Default for FxSettings {
    fn default() -> Self {
        Self {
            mirror: false,
            flip_vertical: false,
            seg_view: SegViewMode::Off,
            apply_seg_to_output: false,
            bg_mode: BgMode::None,
            blur_strength: 0,
            bg_image_blur: 0,
            bg_color: SOLID_COLOR_PRESETS[0].1,
            color: ColorSettings {
                radiance: 0,
                brightness: 0,
                contrast: 0,
                saturation: 0,
                warmth: 0,
                apply_to_bg: false,
            },
        }
    }
}

impl FxSettings {
    pub const fn is_geom_identity(self) -> bool {
        !self.mirror && !self.flip_vertical
    }

    pub fn blur_strength_f32(self) -> f32 {
        self.blur_strength as f32 / 255.0
    }

    const fn to_bits(self) -> u64 {
        (if self.mirror { MIRROR_BIT } else { 0 })
            | (if self.flip_vertical { FLIP_V_BIT } else { 0 })
            | (self.seg_view.to_bits() << SEG_VIEW_SHIFT)
            | (if self.apply_seg_to_output {
                SEG_TO_OUT_BIT
            } else {
                0
            })
            | (self.bg_mode.to_bits() << BG_MODE_SHIFT)
            | ((self.blur_strength as u64) << BLUR_STRENGTH_SHIFT)
            | ((self.bg_color[0] as u64) << BG_R_SHIFT)
            | ((self.bg_color[1] as u64) << BG_G_SHIFT)
            | ((self.bg_color[2] as u64) << BG_B_SHIFT)
            | ((self.bg_image_blur as u64) << BG_IMG_BLUR_SHIFT)
    }

    const fn from_bits(bits: u64) -> Self {
        Self {
            mirror: bits & MIRROR_BIT != 0,
            flip_vertical: bits & FLIP_V_BIT != 0,
            seg_view: SegViewMode::from_bits((bits & SEG_VIEW_MASK) >> SEG_VIEW_SHIFT),
            apply_seg_to_output: bits & SEG_TO_OUT_BIT != 0,
            bg_mode: BgMode::from_bits((bits & BG_MODE_MASK) >> BG_MODE_SHIFT),
            blur_strength: ((bits & BLUR_STRENGTH_MASK) >> BLUR_STRENGTH_SHIFT) as u8,
            bg_image_blur: ((bits & BG_IMG_BLUR_MASK) >> BG_IMG_BLUR_SHIFT) as u8,
            bg_color: [
                ((bits >> BG_R_SHIFT) & 0xFF) as u8,
                ((bits >> BG_G_SHIFT) & 0xFF) as u8,
                ((bits >> BG_B_SHIFT) & 0xFF) as u8,
            ],
            color: ColorSettings {
                radiance: 0,
                brightness: 0,
                contrast: 0,
                saturation: 0,
                warmth: 0,
                apply_to_bg: false,
            },
        }
    }
}

/// Lock-free handle shared between the GUI thread and capture/processing thread.
#[derive(Clone, Default)]
pub struct SharedFxSettings(Arc<SharedFxState>);

#[derive(Default)]
struct SharedFxState {
    base: AtomicU64,
    color: AtomicU64,
}

impl SharedFxSettings {
    pub fn new(initial: FxSettings) -> Self {
        Self(Arc::new(SharedFxState {
            base: AtomicU64::new(initial.to_bits()),
            color: AtomicU64::new(initial.color.to_bits()),
        }))
    }

    pub fn load(&self) -> FxSettings {
        let mut s = FxSettings::from_bits(self.0.base.load(Ordering::Relaxed));
        s.color = ColorSettings::from_bits(self.0.color.load(Ordering::Relaxed));
        s
    }

    pub fn store(&self, settings: FxSettings) {
        self.0.base.store(settings.to_bits(), Ordering::Relaxed);
        self.0
            .color
            .store(settings.color.to_bits(), Ordering::Relaxed);
    }
}

/// Stateful frame-effects processor with cached fast guided-filter mask LUT,
/// Dual Kawase background blur, cover-fit background replacement, and LUT color grading.
#[derive(Default)]
pub struct FxPipeline {
    lut_key: (
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        bool,
        bool,
    ),
    x_lut: Vec<(usize, usize, f32)>,
    y_lut: Vec<(usize, usize, f32)>,
    refiner: MaskRefiner,
    blur: BackgroundBlur,
    bg: BgReplacer,
    grader: ColorGrader,
}

impl FxPipeline {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies mirror/flip geometry directly to `frame` in place.
    pub fn apply_geometry_in_place(&mut self, frame: &mut Frame, settings: FxSettings) {
        if settings.is_geom_identity() || !frame.is_valid() || frame.format != PixelFormat::Rgba8 {
            return;
        }
        let w = frame.width as usize;
        let h = frame.height as usize;
        let row_bytes = w * 4;
        let pixels = &mut frame.data[..row_bytes * h];

        match (settings.mirror, settings.flip_vertical) {
            (false, false) => {}
            (true, false) => {
                for row in pixels.chunks_exact_mut(row_bytes) {
                    mirror_row_rgba(row, w);
                }
            }
            (false, true) => {
                let half_h = h / 2;
                let (top_part, rest) = pixels.split_at_mut(half_h * row_bytes);
                let bot_part = &mut rest[(h % 2) * row_bytes..];
                for (top, bot) in top_part
                    .chunks_exact_mut(row_bytes)
                    .zip(bot_part.chunks_exact_mut(row_bytes).rev())
                {
                    top.swap_with_slice(bot);
                }
            }
            (true, true) => {
                let half_h = h / 2;
                let (top_part, rest) = pixels.split_at_mut(half_h * row_bytes);
                let (mid_part, bot_part) = rest.split_at_mut((h % 2) * row_bytes);
                for (top, bot) in top_part
                    .chunks_exact_mut(row_bytes)
                    .zip(bot_part.chunks_exact_mut(row_bytes).rev())
                {
                    for (tp, bp) in top
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(bot.as_chunks_mut::<4>().0.iter_mut().rev())
                    {
                        std::mem::swap(tp, bp);
                    }
                }
                if !mid_part.is_empty() {
                    mirror_row_rgba(mid_part, w);
                }
            }
        }
    }

    /// Applies a segmentation debug view mode in place using bilinear upscaling.
    /// `content_rect = (cx, cy, cw, ch)` specifies the active (unpadded) mask region so
    /// letterboxed masks from non-16:9 webcams map back with exact aspect ratio.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_seg_view_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        mask: &[f32],
        mask_w: usize,
        mask_h: usize,
        content_rect: (usize, usize, usize, usize),
        mode: SegViewMode,
        flip_mask: (bool, bool),
    ) {
        let (cx, cy, cw, ch) = content_rect;
        if mode == SegViewMode::Off
            || frame_w == 0
            || frame_h == 0
            || mask_w == 0
            || mask_h == 0
            || cw == 0
            || ch == 0
            || cx >= mask_w
            || cy >= mask_h
            || rgba.len() < frame_w * frame_h * 4
            || mask.len() < mask_w * mask_h
        {
            return;
        }
        let eff_cw = cw.min(mask_w - cx);
        let eff_ch = ch.min(mask_h - cy);
        self.ensure_luts(
            mask_w, mask_h, cx, cy, eff_cw, eff_ch, frame_w, frame_h, flip_mask,
        );
        let row_bytes = frame_w * 4;

        for (y, &(y0, y1, fy)) in self.y_lut.iter().enumerate() {
            let inv_fy = 1.0 - fy;
            let mrow0 = &mask[y0 * mask_w..(y0 + 1) * mask_w];
            let mrow1 = &mask[y1 * mask_w..(y1 + 1) * mask_w];
            let drow = &mut rgba[y * row_bytes..(y + 1) * row_bytes];

            match mode {
                SegViewMode::Off => return,
                SegViewMode::Mask => {
                    for (px, &(x0, x1, fx)) in drow
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(self.x_lut.iter())
                    {
                        let v = (sample_alpha(mrow0, mrow1, x0, x1, fx, fy, inv_fy) * 255.0) as u8;
                        px[0] = v;
                        px[1] = v;
                        px[2] = v;
                        px[3] = 255;
                    }
                }
                SegViewMode::Overlay => {
                    for (px, &(x0, x1, fx)) in drow
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(self.x_lut.iter())
                    {
                        let a = sample_alpha(mrow0, mrow1, x0, x1, fx, fy, inv_fy);
                        let bg = (1.0 - a) * 0.65;
                        let fg = 1.0 - bg;
                        px[0] = (px[0] as f32 * fg) as u8;
                        px[1] = (px[1] as f32 * fg + 210.0 * bg) as u8;
                        px[2] = (px[2] as f32 * fg + 40.0 * bg) as u8;
                        px[3] = 255;
                    }
                }
                SegViewMode::Cutout => {
                    for (px, &(x0, x1, fx)) in drow
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(self.x_lut.iter())
                    {
                        let a = sample_alpha(mrow0, mrow1, x0, x1, fx, fy, inv_fy);
                        px[0] = (px[0] as f32 * a) as u8;
                        px[1] = (px[1] as f32 * a) as u8;
                        px[2] = (px[2] as f32 * a) as u8;
                        px[3] = 255;
                    }
                }
            }
        }
    }

    /// Refines `mask` against the live frame's luma via Fast Guided Filter and
    /// applies premultiplied Dual Kawase background blur in place.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_blur_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        mask: &[f32],
        mask_w: usize,
        mask_h: usize,
        content_rect: (usize, usize, usize, usize),
        mask_seq: u64,
        strength: f32,
        flip_mask: (bool, bool),
    ) {
        let lut = self.refiner.refine(
            rgba,
            frame_w,
            frame_h,
            mask,
            mask_w,
            mask_h,
            content_rect,
            mask_seq,
            flip_mask,
        );
        self.blur
            .apply_in_place(rgba, frame_w, frame_h, lut, strength);
    }

    /// Refines `mask` against the live frame's luma and replaces background pixels
    /// with a solid RGB color in place.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_bg_color_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        mask: &[f32],
        mask_w: usize,
        mask_h: usize,
        content_rect: (usize, usize, usize, usize),
        mask_seq: u64,
        color: [u8; 3],
        flip_mask: (bool, bool),
    ) {
        let lut = self.refiner.refine(
            rgba,
            frame_w,
            frame_h,
            mask,
            mask_w,
            mask_h,
            content_rect,
            mask_seq,
            flip_mask,
        );
        self.bg
            .apply_color_in_place(rgba, frame_w, frame_h, lut, color);
    }

    /// Refines `mask` against the live frame's luma and replaces background pixels
    /// with a cover-fit cached background image (optionally pre-blurred) in place.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_bg_image_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        mask: &[f32],
        mask_w: usize,
        mask_h: usize,
        content_rect: (usize, usize, usize, usize),
        mask_seq: u64,
        bg_image: &BgImage,
        blur_strength: u8,
        flip_mask: (bool, bool),
    ) {
        let lut = self.refiner.refine(
            rgba,
            frame_w,
            frame_h,
            mask,
            mask_w,
            mask_h,
            content_rect,
            mask_seq,
            flip_mask,
        );
        self.bg.apply_image_in_place(
            rgba,
            frame_w,
            frame_h,
            lut,
            bg_image,
            blur_strength,
            &mut self.blur,
        );
    }

    /// Applies single-pass LUT color grading and fixed-point Rec.709 saturation in place.
    pub fn apply_color_grade_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        settings: ColorSettings,
    ) {
        self.grader.apply_in_place(rgba, frame_w, frame_h, settings);
    }

    /// Grades only the foreground person using the refined mask already computed for this
    /// frame (avoids re-evaluating the guided filter on a blurred or replaced background).
    pub fn apply_color_grade_cached_mask_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        settings: ColorSettings,
    ) {
        let lut = self.refiner.current_lut();
        self.grader
            .apply_masked_in_place(rgba, frame_w, frame_h, settings, lut);
    }

    /// Refines `mask` against the live ungraded frame's luma and grades only the foreground
    /// person in place (used when no background effect ran earlier on this frame).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_color_grade_with_mask_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        mask: &[f32],
        mask_w: usize,
        mask_h: usize,
        content_rect: (usize, usize, usize, usize),
        mask_seq: u64,
        settings: ColorSettings,
        flip_mask: (bool, bool),
    ) {
        let lut = self.refiner.refine(
            rgba,
            frame_w,
            frame_h,
            mask,
            mask_w,
            mask_h,
            content_rect,
            mask_seq,
            flip_mask,
        );
        self.grader
            .apply_masked_in_place(rgba, frame_w, frame_h, settings, lut);
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_luts(
        &mut self,
        mask_w: usize,
        mask_h: usize,
        cx: usize,
        cy: usize,
        cw: usize,
        ch: usize,
        dst_w: usize,
        dst_h: usize,
        flip_mask: (bool, bool),
    ) {
        let key = (
            mask_w,
            mask_h,
            cx,
            cy,
            cw,
            ch,
            dst_w,
            dst_h,
            flip_mask.0,
            flip_mask.1,
        );
        if self.lut_key == key {
            return;
        }
        self.lut_key = key;
        self.x_lut = build_lut_region(cx, cw, mask_w, dst_w);
        self.y_lut = build_lut_region(cy, ch, mask_h, dst_h);
        if flip_mask.0 {
            self.x_lut.reverse();
        }
        if flip_mask.1 {
            self.y_lut.reverse();
        }
    }
}

#[inline(always)]
pub(crate) fn sample_alpha(
    mrow0: &[f32],
    mrow1: &[f32],
    x0: usize,
    x1: usize,
    fx: f32,
    fy: f32,
    inv_fy: f32,
) -> f32 {
    let m0 = mrow0[x0];
    let m1 = mrow1[x0];
    let top = m0 + (mrow0[x1] - m0) * fx;
    let bot = m1 + (mrow1[x1] - m1) * fx;
    (top * inv_fy + bot * fy).clamp(0.0, 1.0)
}

pub(crate) fn build_lut_region(
    offset: usize,
    src_len: usize,
    full_len: usize,
    dst_len: usize,
) -> Vec<(usize, usize, f32)> {
    let mut lut = Vec::with_capacity(dst_len);
    let max_full = full_len.saturating_sub(1);
    let max_local = src_len.saturating_sub(1) as f32;
    for d in 0..dst_len {
        let local =
            ((d as f32 + 0.5) * (src_len as f32 / dst_len as f32) - 0.5).clamp(0.0, max_local);
        let pos = (offset as f32 + local).clamp(0.0, max_full as f32);
        let i0 = pos.floor() as usize;
        let i1 = (i0 + 1).min(max_full);
        lut.push((i0, i1, pos - i0 as f32));
    }
    lut
}

#[inline]
fn mirror_row_rgba(row: &mut [u8], width: usize) {
    let half_w = width / 2;
    let (left, rest) = row.split_at_mut(half_w * 4);
    let right = &mut rest[(width % 2) * 4..];
    for (lp, rp) in left
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(right.as_chunks_mut::<4>().0.iter_mut().rev())
    {
        std::mem::swap(lp, rp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_frame(w: u32, h: u32, ids: &[u8]) -> Frame {
        let mut data = Vec::with_capacity(ids.len() * 4);
        for &id in ids {
            data.extend_from_slice(&[id, id + 10, id + 20, 255]);
        }
        Frame {
            width: w,
            height: h,
            format: PixelFormat::Rgba8,
            seq: 1,
            pts_ns: 0,
            data,
        }
    }

    fn pixel_ids(frame: &Frame) -> Vec<u8> {
        frame.data.as_chunks::<4>().0.iter().map(|p| p[0]).collect()
    }

    #[test]
    fn identity_leaves_frame_untouched() {
        let mut fx = FxPipeline::new();
        let mut f = make_frame(3, 2, &[1, 2, 3, 4, 5, 6]);
        fx.apply_geometry_in_place(&mut f, FxSettings::default());
        assert_eq!(pixel_ids(&f), vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn mirror_handles_even_and_odd_widths() {
        let mut fx = FxPipeline::new();
        let mut f_odd = make_frame(3, 2, &[1, 2, 3, 4, 5, 6]);
        fx.apply_geometry_in_place(
            &mut f_odd,
            FxSettings {
                mirror: true,
                ..Default::default()
            },
        );
        assert_eq!(pixel_ids(&f_odd), vec![3, 2, 1, 6, 5, 4]);

        let mut f_even = make_frame(4, 1, &[1, 2, 3, 4]);
        fx.apply_geometry_in_place(
            &mut f_even,
            FxSettings {
                mirror: true,
                ..Default::default()
            },
        );
        assert_eq!(pixel_ids(&f_even), vec![4, 3, 2, 1]);
    }

    #[test]
    fn flip_vertical_handles_even_and_odd_heights() {
        let mut fx = FxPipeline::new();
        let mut f_odd = make_frame(2, 3, &[1, 2, 3, 4, 5, 6]);
        fx.apply_geometry_in_place(
            &mut f_odd,
            FxSettings {
                flip_vertical: true,
                ..Default::default()
            },
        );
        assert_eq!(pixel_ids(&f_odd), vec![5, 6, 3, 4, 1, 2]);
    }

    #[test]
    fn mirror_and_flip_rotates_180_degrees() {
        let mut fx = FxPipeline::new();
        let mut f = make_frame(3, 3, &[1, 2, 3, 4, 5, 6, 7, 8, 9]);
        fx.apply_geometry_in_place(
            &mut f,
            FxSettings {
                mirror: true,
                flip_vertical: true,
                ..Default::default()
            },
        );
        assert_eq!(pixel_ids(&f), vec![9, 8, 7, 6, 5, 4, 3, 2, 1]);
    }

    #[test]
    fn shared_settings_round_trip() {
        let s = FxSettings {
            mirror: true,
            flip_vertical: true,
            seg_view: SegViewMode::Overlay,
            apply_seg_to_output: true,
            bg_mode: BgMode::Color,
            blur_strength: 165,
            bg_image_blur: 92,
            bg_color: [0x2B, 0x4C, 0x7E],
            color: ColorSettings {
                radiance: 65,
                brightness: -40,
                contrast: 85,
                saturation: -100,
                warmth: 35,
                apply_to_bg: true,
            },
        };
        let shared = SharedFxSettings::new(s);
        assert_eq!(shared.load(), s);
        let next = FxSettings {
            mirror: false,
            flip_vertical: true,
            seg_view: SegViewMode::Cutout,
            apply_seg_to_output: false,
            bg_mode: BgMode::Image,
            blur_strength: 0,
            bg_image_blur: 210,
            bg_color: [0xE8, 0xDF, 0xD3],
            color: ColorSettings {
                radiance: 100,
                brightness: 100,
                contrast: -100,
                saturation: 100,
                warmth: -100,
                apply_to_bg: false,
            },
        };
        shared.store(next);
        assert_eq!(shared.load(), next);
    }

    #[test]
    fn seg_view_mask_and_cutout_behave_correctly() {
        let mut fx = FxPipeline::new();
        let mut rgba = vec![200, 100, 50, 255, 200, 100, 50, 255];
        let mask = [0.0f32, 1.0f32];

        fx.apply_seg_view_in_place(
            &mut rgba,
            2,
            1,
            &mask,
            2,
            1,
            (0, 0, 2, 1),
            SegViewMode::Mask,
            (false, false),
        );
        assert_eq!(&rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[255, 255, 255, 255]);

        let mut rgba2 = vec![200, 100, 50, 255, 200, 100, 50, 255];
        fx.apply_seg_view_in_place(
            &mut rgba2,
            2,
            1,
            &mask,
            2,
            1,
            (0, 0, 2, 1),
            SegViewMode::Cutout,
            (false, false),
        );
        assert_eq!(&rgba2[0..4], &[0, 0, 0, 255]);
        assert_eq!(&rgba2[4..8], &[200, 100, 50, 255]);
    }

    #[test]
    fn seg_view_uncrops_letterboxed_mask_region() {
        let mut fx = FxPipeline::new();
        let mut rgba = vec![255u8; 2 * 4];
        // Mask has padded zeros on left (col 0) and right (col 3); active content is cols 1..3.
        let mask = [0.0f32, 0.25, 1.0, 0.0];
        fx.apply_seg_view_in_place(
            &mut rgba,
            2,
            1,
            &mask,
            4,
            1,
            (1, 0, 2, 1),
            SegViewMode::Mask,
            (false, false),
        );
        assert_eq!(&rgba[0..4], &[63, 63, 63, 255]);
        assert_eq!(&rgba[4..8], &[255, 255, 255, 255]);
    }

    #[test]
    fn effects_handle_odd_tiny_and_letterboxed_sizes_without_panic() {
        let bg_img = BgImage {
            width: 16,
            height: 9,
            seq: 1,
            data: [30u8, 60, 120, 255].repeat(16 * 9),
        };
        for &(fw, fh) in &[(1usize, 1usize), (3, 5), (17, 13), (127, 71), (160, 120)] {
            let mut fx = FxPipeline::new();
            let rect = (0, 0, fw.min(8), fh.min(6));
            let mask = vec![0.0f32; 8 * 6];
            let fg_mask = vec![1.0f32; 8 * 6];

            // Blur (bg_mask=0 keeps blurred image valid; fg_mask=1 preserves original pixels)
            let orig = [200u8, 50, 90, 255].repeat(fw * fh);
            let mut blur_buf = orig.clone();
            fx.apply_blur_in_place(
                &mut blur_buf,
                fw,
                fh,
                &mask,
                8,
                6,
                rect,
                1,
                0.7,
                (false, false),
            );
            assert_eq!(blur_buf.len(), fw * fh * 4);
            let mut blur_fg = orig.clone();
            fx.apply_blur_in_place(
                &mut blur_fg,
                fw,
                fh,
                &fg_mask,
                8,
                6,
                rect,
                2,
                0.7,
                (false, false),
            );
            assert_eq!(blur_fg, orig);

            // Solid color
            let mut col_bg = orig.clone();
            fx.apply_bg_color_in_place(
                &mut col_bg,
                fw,
                fh,
                &mask,
                8,
                6,
                rect,
                3,
                [10, 20, 30],
                (false, false),
            );
            assert_eq!(&col_bg[0..4], &[10, 20, 30, 255]);
            let mut col_fg = orig.clone();
            fx.apply_bg_color_in_place(
                &mut col_fg,
                fw,
                fh,
                &fg_mask,
                8,
                6,
                rect,
                4,
                [10, 20, 30],
                (false, false),
            );
            assert_eq!(col_fg, orig);

            // Image backdrop (sharp and blurred)
            for img_blur in [0u8, 180u8] {
                let mut img_bg = orig.clone();
                fx.apply_bg_image_in_place(
                    &mut img_bg,
                    fw,
                    fh,
                    &mask,
                    8,
                    6,
                    rect,
                    5 + img_blur as u64,
                    &bg_img,
                    img_blur,
                    (false, false),
                );
                assert_eq!(img_bg.len(), fw * fh * 4);
                assert!(img_bg.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
            }
        }
    }
}
