use crate::mask_refine::blend_u8;

const RAD_SHIFT: u64 = 0;
const BRI_SHIFT: u64 = 8;
const CON_SHIFT: u64 = 16;
const SAT_SHIFT: u64 = 24;
const WARM_SHIFT: u64 = 32;
const APPLY_BG_BIT: u64 = 1 << 40;

/// Lock-free color-grading parameters applied in a single pass after background compositing.
/// Default (`all zero`, `apply_to_bg = false`) is an exact no-op identity fast path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorSettings {
    /// Balanced brightness + contrast boost (`0..=100%`).
    pub radiance: u8,
    /// Brightness adjustment (`-100..=100`).
    pub brightness: i8,
    /// Contrast adjustment around mid-gray (`-100..=100`).
    pub contrast: i8,
    /// Rec.709 saturation adjustment (`-100..=100`; `-100` = grayscale).
    pub saturation: i8,
    /// Color temperature / warmth shift (`-100..=100`; positive = warmer).
    pub warmth: i8,
    /// When `false` (default), color adjustments only affect the foreground person
    /// and leave the background / blur / backdrop untouched.
    pub apply_to_bg: bool,
}

impl ColorSettings {
    pub const fn is_identity(self) -> bool {
        self.radiance == 0
            && self.brightness == 0
            && self.contrast == 0
            && self.saturation == 0
            && self.warmth == 0
    }

    pub const fn clamped(self) -> Self {
        Self {
            radiance: if self.radiance > 100 {
                100
            } else {
                self.radiance
            },
            brightness: clamp_i8(self.brightness),
            contrast: clamp_i8(self.contrast),
            saturation: clamp_i8(self.saturation),
            warmth: clamp_i8(self.warmth),
            apply_to_bg: self.apply_to_bg,
        }
    }

    pub(crate) const fn to_bits(self) -> u64 {
        let s = self.clamped();
        ((s.radiance as u64) << RAD_SHIFT)
            | ((s.brightness as u8 as u64) << BRI_SHIFT)
            | ((s.contrast as u8 as u64) << CON_SHIFT)
            | ((s.saturation as u8 as u64) << SAT_SHIFT)
            | ((s.warmth as u8 as u64) << WARM_SHIFT)
            | (if s.apply_to_bg { APPLY_BG_BIT } else { 0 })
    }

    pub(crate) const fn from_bits(bits: u64) -> Self {
        Self {
            radiance: ((bits >> RAD_SHIFT) & 0xFF) as u8,
            brightness: ((bits >> BRI_SHIFT) & 0xFF) as u8 as i8,
            contrast: ((bits >> CON_SHIFT) & 0xFF) as u8 as i8,
            saturation: ((bits >> SAT_SHIFT) & 0xFF) as u8 as i8,
            warmth: ((bits >> WARM_SHIFT) & 0xFF) as u8 as i8,
            apply_to_bg: bits & APPLY_BG_BIT != 0,
        }
        .clamped()
    }
}

const fn clamp_i8(v: i8) -> i8 {
    if v < -100 {
        -100
    } else if v > 100 {
        100
    } else {
        v
    }
}

/// Zero-allocation color grader with L1-cached `[u8; 256]` tone LUTs and fixed-point
/// Rec.709 saturation (`0.00 ms` when `settings.is_identity()`).
pub struct ColorGrader {
    lut_key: (u8, i8, i8, i8),
    lut_r: [u8; 256],
    lut_g: [u8; 256],
    lut_b: [u8; 256],
}

impl Default for ColorGrader {
    fn default() -> Self {
        let mut id = [0u8; 256];
        for (i, slot) in id.iter_mut().enumerate() {
            *slot = i as u8;
        }
        Self {
            lut_key: (0, 0, 0, 0),
            lut_r: id,
            lut_g: id,
            lut_b: id,
        }
    }
}

impl ColorGrader {
    pub fn apply_in_place(
        &mut self,
        rgba: &mut [u8],
        width: usize,
        height: usize,
        settings: ColorSettings,
    ) {
        let s = settings.clamped();
        if s.is_identity() || width == 0 || height == 0 {
            return;
        }
        let len = (width * height * 4).min(rgba.len() & !3);
        if len == 0 {
            return;
        }

        self.ensure_luts(s.radiance, s.brightness, s.contrast, s.warmth);
        let lr = &self.lut_r;
        let lg = &self.lut_g;
        let lb = &self.lut_b;
        let pixels = &mut rgba[..len];

        if s.saturation == 0 {
            for px in pixels.as_chunks_mut::<4>().0 {
                px[0] = lr[px[0] as usize];
                px[1] = lg[px[1] as usize];
                px[2] = lb[px[2] as usize];
            }
        } else {
            // Fixed-point Q8 saturation factor: -100 -> 0 (B&W), 0 -> 256, +100 -> 512 (2.0x).
            let sat_q8 = ((1.0 + s.saturation as f32 / 100.0) * 256.0).round() as i32;
            for px in pixels.as_chunks_mut::<4>().0 {
                let r = lr[px[0] as usize] as i32;
                let g = lg[px[1] as usize] as i32;
                let b = lb[px[2] as usize] as i32;
                // Rec.709 luma weights (54 + 183 + 19 = 256): 0.2109, 0.7148, 0.0742.
                let y = (54 * r + 183 * g + 19 * b) >> 8;
                px[0] = (y + (((r - y) * sat_q8) >> 8)).clamp(0, 255) as u8;
                px[1] = (y + (((g - y) * sat_q8) >> 8)).clamp(0, 255) as u8;
                px[2] = (y + (((b - y) * sat_q8) >> 8)).clamp(0, 255) as u8;
            }
        }
    }

    /// Grades only foreground pixels according to `mask_lut` (`0 = background`, `255 = person`),
    /// leaving pure background pixels completely untouched and smoothly blending edges.
    pub fn apply_masked_in_place(
        &mut self,
        rgba: &mut [u8],
        width: usize,
        height: usize,
        settings: ColorSettings,
        mask_lut: &[u8],
    ) {
        let s = settings.clamped();
        if s.is_identity() || width == 0 || height == 0 {
            return;
        }
        let count = width
            .saturating_mul(height)
            .min(rgba.len() / 4)
            .min(mask_lut.len());
        if count == 0 {
            return;
        }

        self.ensure_luts(s.radiance, s.brightness, s.contrast, s.warmth);
        let lr = &self.lut_r;
        let lg = &self.lut_g;
        let lb = &self.lut_b;
        let pixels = &mut rgba[..count * 4];
        let masks = &mask_lut[..count];

        if s.saturation == 0 {
            for (px, &m) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(masks.iter()) {
                if m == 0 {
                    continue;
                }
                let gr = lr[px[0] as usize];
                let gg = lg[px[1] as usize];
                let gb = lb[px[2] as usize];
                if m == 255 {
                    px[0] = gr;
                    px[1] = gg;
                    px[2] = gb;
                } else {
                    px[0] = blend_u8(px[0], gr, m);
                    px[1] = blend_u8(px[1], gg, m);
                    px[2] = blend_u8(px[2], gb, m);
                }
            }
        } else {
            let sat_q8 = ((1.0 + s.saturation as f32 / 100.0) * 256.0).round() as i32;
            for (px, &m) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(masks.iter()) {
                if m == 0 {
                    continue;
                }
                let r = lr[px[0] as usize] as i32;
                let g = lg[px[1] as usize] as i32;
                let b = lb[px[2] as usize] as i32;
                let y = (54 * r + 183 * g + 19 * b) >> 8;
                let gr = (y + (((r - y) * sat_q8) >> 8)).clamp(0, 255) as u8;
                let gg = (y + (((g - y) * sat_q8) >> 8)).clamp(0, 255) as u8;
                let gb = (y + (((b - y) * sat_q8) >> 8)).clamp(0, 255) as u8;
                if m == 255 {
                    px[0] = gr;
                    px[1] = gg;
                    px[2] = gb;
                } else {
                    px[0] = blend_u8(px[0], gr, m);
                    px[1] = blend_u8(px[1], gg, m);
                    px[2] = blend_u8(px[2], gb, m);
                }
            }
        }
    }

    fn ensure_luts(&mut self, radiance: u8, brightness: i8, contrast: i8, warmth: i8) {
        let key = (radiance, brightness, contrast, warmth);
        if self.lut_key == key {
            return;
        }
        self.lut_key = key;

        // Radiance composes a balanced brightness lift (+65%) and contrast boost (+45%).
        let eff_b = (brightness as f32 + radiance as f32 * 0.65).clamp(-125.0, 125.0) / 100.0;
        let eff_c = (contrast as f32 + radiance as f32 * 0.45).clamp(-125.0, 125.0) / 100.0;
        let contrast_k = 1.0 + eff_c * 0.75;
        let warm_shift = (warmth as f32 / 100.0) * 0.14;

        // Shadow-preserving brightness curve: positive lifts midtones (pow gamma < 1 + gentle
        // gain) so pure blacks stay rich instead of turning gray; negative darkens smoothly.
        let gamma = if eff_b >= 0.0 {
            1.0 / (1.0 + eff_b * 0.55)
        } else {
            1.0 + (-eff_b) * 0.85
        };
        let gain = if eff_b >= 0.0 {
            1.0 + eff_b * 0.12
        } else {
            1.0 + eff_b * 0.22
        };

        for i in 0..256 {
            let x = i as f32 / 255.0;
            // Smooth brightness + gain, then pivot contrast around mid-gray (0.5).
            let bright = (x.powf(gamma) * gain).clamp(0.0, 1.0);
            let tone = ((bright - 0.5) * contrast_k + 0.5).clamp(0.0, 1.0);

            self.lut_r[i] = ((tone + warm_shift).clamp(0.0, 1.0) * 255.0).round() as u8;
            self.lut_g[i] = (tone * 255.0).round() as u8;
            self.lut_b[i] = ((tone - warm_shift).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mean_luma(rgba: &[u8]) -> f32 {
        let px = rgba.as_chunks::<4>().0;
        px.iter()
            .map(|p| 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32)
            .sum::<f32>()
            / px.len() as f32
    }

    #[test]
    fn identity_leaves_pixels_untouched() {
        let mut grader = ColorGrader::default();
        let orig = vec![12, 80, 200, 255, 250, 30, 5, 255];
        let mut buf = orig.clone();
        grader.apply_in_place(&mut buf, 2, 1, ColorSettings::default());
        assert_eq!(buf, orig);
    }

    #[test]
    fn radiance_increases_brightness_and_contrast_together() {
        let mut grader = ColorGrader::default();
        // Dark gray, mid gray, light gray.
        let mut buf = vec![48, 48, 48, 255, 120, 120, 120, 255, 190, 190, 190, 255];
        let before_luma = mean_luma(&buf);
        let before_spread = buf[8] as i32 - buf[0] as i32;

        grader.apply_in_place(
            &mut buf,
            3,
            1,
            ColorSettings {
                radiance: 80,
                ..Default::default()
            },
        );
        let after_luma = mean_luma(&buf);
        let after_spread = buf[8] as i32 - buf[0] as i32;

        assert!(
            after_luma > before_luma + 10.0,
            "radiance should lift brightness: {before_luma} -> {after_luma}"
        );
        assert!(
            after_spread > before_spread,
            "radiance should boost contrast spread: {before_spread} -> {after_spread}"
        );
        // Pure black stays anchored near zero (no milky gray wash).
        let mut black = vec![0, 0, 0, 255];
        grader.apply_in_place(
            &mut black,
            1,
            1,
            ColorSettings {
                radiance: 100,
                ..Default::default()
            },
        );
        assert_eq!(&black[..3], &[0, 0, 0]);
    }

    #[test]
    fn saturation_minus_100_produces_grayscale() {
        let mut grader = ColorGrader::default();
        let mut buf = vec![220, 40, 90, 255, 30, 180, 240, 255];
        grader.apply_in_place(
            &mut buf,
            2,
            1,
            ColorSettings {
                saturation: -100,
                ..Default::default()
            },
        );
        for px in buf.as_chunks::<4>().0 {
            assert_eq!(px[0], px[1]);
            assert_eq!(px[1], px[2]);
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn warmth_shifts_red_and_blue_oppositely() {
        let mut grader = ColorGrader::default();
        let mut warm = vec![128, 128, 128, 255];
        grader.apply_in_place(
            &mut warm,
            1,
            1,
            ColorSettings {
                warmth: 60,
                ..Default::default()
            },
        );
        assert!(warm[0] > warm[1] && warm[1] > warm[2]);

        let mut cool = vec![128, 128, 128, 255];
        grader.apply_in_place(
            &mut cool,
            1,
            1,
            ColorSettings {
                warmth: -60,
                ..Default::default()
            },
        );
        assert!(cool[2] > cool[1] && cool[1] > cool[0]);
    }

    #[test]
    fn masked_grade_preserves_bg_and_grades_fg_and_edges() {
        let mut grader = ColorGrader::default();
        let orig = [220, 40, 90, 255].repeat(3);
        let mask = [0u8, 128u8, 255u8];

        // Pure LUT path (saturation == 0)
        let mut lut_buf = orig.clone();
        let s_lut = ColorSettings {
            radiance: 80,
            ..Default::default()
        };
        grader.apply_masked_in_place(&mut lut_buf, 3, 1, s_lut, &mask);
        assert_eq!(&lut_buf[0..4], &orig[0..4], "bg must stay exact");
        assert_ne!(&lut_buf[8..12], &orig[8..12], "fg must be graded");
        let mut ref_full = orig[0..4].to_vec();
        grader.apply_in_place(&mut ref_full, 1, 1, s_lut);
        assert_eq!(&lut_buf[8..12], &ref_full[0..4]);
        for c in 0..3 {
            assert_eq!(lut_buf[4 + c], blend_u8(orig[4 + c], ref_full[c], 128));
        }

        // Saturation path (saturation == -100)
        let mut sat_buf = orig.clone();
        let s_sat = ColorSettings {
            saturation: -100,
            ..Default::default()
        };
        grader.apply_masked_in_place(&mut sat_buf, 3, 1, s_sat, &mask);
        assert_eq!(&sat_buf[0..4], &orig[0..4], "bg must stay in color");
        assert_eq!(sat_buf[8], sat_buf[9], "fg must be grayscale");
        assert_eq!(sat_buf[9], sat_buf[10], "fg must be grayscale");
        assert_ne!(sat_buf[4], sat_buf[5], "edge pixel blends color and B&W");
    }

    #[test]
    fn extreme_values_stay_in_bounds_without_panic() {
        let mut grader = ColorGrader::default();
        let mut buf = vec![0, 127, 255, 255, 255, 0, 10, 255];
        for s in [
            ColorSettings {
                radiance: 200,
                brightness: 127,
                contrast: 127,
                saturation: 127,
                warmth: 127,
                apply_to_bg: true,
            },
            ColorSettings {
                radiance: 0,
                brightness: -127,
                contrast: -127,
                saturation: -127,
                warmth: -127,
                apply_to_bg: false,
            },
        ] {
            let bits = s.to_bits();
            let round = ColorSettings::from_bits(bits);
            assert!(round.radiance <= 100);
            assert!((-100..=100).contains(&round.brightness));
            assert_eq!(round.apply_to_bg, s.apply_to_bg);
            grader.apply_in_place(&mut buf, 2, 1, s);
        }
        grader.apply_in_place(&mut [], 0, 0, ColorSettings::default());
        grader.apply_in_place(
            &mut buf[..3],
            1,
            1,
            ColorSettings {
                brightness: 50,
                ..Default::default()
            },
        );
    }

    #[test]
    fn benchmark_720p_color_grade() {
        let mut grader = ColorGrader::default();
        let mut buf = vec![120u8; 1280 * 720 * 4];
        let settings = ColorSettings {
            radiance: 40,
            brightness: 10,
            contrast: 15,
            saturation: 20,
            warmth: 15,
            apply_to_bg: true,
        };
        grader.apply_in_place(&mut buf, 1280, 720, settings);
        let start = std::time::Instant::now();
        let iters = 20;
        for _ in 0..iters {
            grader.apply_in_place(&mut buf, 1280, 720, settings);
        }
        let ms = start.elapsed().as_secs_f64() * 1000.0 / iters as f64;
        println!("benchmark_720p_color_grade (all 5 active): {ms:.2} ms/frame");
    }
}
