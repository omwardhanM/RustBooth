use crate::build_lut_region;

const GF_SUBSAMPLE: usize = 4;
const GF_EPS: f32 = 1e-4;
/// Half-width of the smoothstep transition band around 0.5 after guided-filter
/// localization. `0.10` sharpens soft mask halos while preserving RVM's fine hair edges.
const GF_EDGE_WIDTH: f32 = 0.10;
const MIN_GF_DIM: usize = 8;

/// Zero-allocation Fast Guided Filter edge re-snap producing a frame-sized `u8` alpha LUT.
///
/// Linear coefficients `(a, b)` are computed at `1 / GF_SUBSAMPLE^2` resolution only when
/// a fresh segmentation mask arrives (`mask_seq` changes), pre-folded with smoothstep band
/// and luma scaling (`a' = a * inv_band / 65280`, `b' = (b - lo_edge) * inv_band`) and packed
/// contiguously into `ab_low`. The per-frame apply pass evaluates `a' * luma + b'` against
/// the **live** frame's luma so edges stay crisp between ~19 Hz RVM updates on a 30 fps stream.
#[derive(Default)]
pub(crate) struct MaskRefiner {
    coef_key: (
        u64,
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
    low_w: usize,
    low_h: usize,
    p_low: Vec<f32>,
    i_low: Vec<f32>,
    mean_i: Vec<f32>,
    mean_p: Vec<f32>,
    corr_i: Vec<f32>,
    corr_ip: Vec<f32>,
    prod: Vec<f32>,
    a_tmp: Vec<f32>,
    b_tmp: Vec<f32>,
    a_low: Vec<f32>,
    b_low: Vec<f32>,
    ab_low: Vec<[f32; 2]>,
    /// Per-cell classification over `(lw, lh)`: `0` = guaranteed bg, `255` = guaranteed fg, `1` = mixed edge.
    cell_state: Vec<u8>,
    box_tmp: Vec<f32>,
    box_prefix: Vec<f32>,
    up_x_lut: Vec<(usize, usize, f32)>,
    up_y_lut: Vec<(usize, usize, f32)>,
    low_lut_key: (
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
    low_mx_lut: Vec<(usize, usize, f32)>,
    low_my_lut: Vec<(usize, usize, f32)>,
    lut: Vec<u8>,
}

impl MaskRefiner {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Updates `self.lut` (`frame_w * frame_h`, `0 = background`, `255 = foreground`).
    /// `flip_mask = (mirror_x, flip_y)` aligns an unflipped raw segmentation mask against
    /// an already mirrored/flipped live frame at zero copy cost.
    /// Passing `mask_seq == 0` forces coefficient recomputation (used by unit tests).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn refine(
        &mut self,
        rgba: &[u8],
        frame_w: usize,
        frame_h: usize,
        mask: &[f32],
        mask_w: usize,
        mask_h: usize,
        content_rect: (usize, usize, usize, usize),
        mask_seq: u64,
        flip_mask: (bool, bool),
    ) -> &[u8] {
        let (cx, cy, cw, ch) = content_rect;
        let pixels = frame_w.saturating_mul(frame_h);
        if frame_w == 0
            || frame_h == 0
            || mask_w == 0
            || mask_h == 0
            || cw == 0
            || ch == 0
            || cx >= mask_w
            || cy >= mask_h
            || rgba.len() < pixels * 4
            || mask.len() < mask_w * mask_h
        {
            self.lut.clear();
            return &self.lut;
        }
        let eff_cw = cw.min(mask_w - cx);
        let eff_ch = ch.min(mask_h - cy);

        if self.lut.len() != pixels {
            self.lut.resize(pixels, 0);
        }

        // Tiny frames fall back directly to bilinear mask rasterization.
        if frame_w < MIN_GF_DIM || frame_h < MIN_GF_DIM {
            rasterize_bilinear(
                mask,
                mask_w,
                mask_h,
                cx,
                cy,
                eff_cw,
                eff_ch,
                frame_w,
                frame_h,
                flip_mask,
                &mut self.lut,
            );
            return &self.lut;
        }

        let lw = frame_w.div_ceil(GF_SUBSAMPLE).max(2);
        let lh = frame_h.div_ceil(GF_SUBSAMPLE).max(2);
        let key = (
            mask_seq,
            frame_w,
            frame_h,
            mask_w,
            mask_h,
            cx,
            cy,
            eff_cw,
            eff_ch,
            flip_mask.0,
            flip_mask.1,
        );
        let needs_coef =
            mask_seq == 0 || self.coef_key != key || self.low_w != lw || self.low_h != lh;

        if needs_coef {
            self.recompute_coefficients(
                rgba, frame_w, frame_h, mask, mask_w, mask_h, cx, cy, eff_cw, eff_ch, lw, lh,
                flip_mask,
            );
            self.coef_key = key;
        }

        self.apply_live_luma(rgba, frame_w);
        &self.lut
    }

    #[allow(clippy::too_many_arguments)]
    fn recompute_coefficients(
        &mut self,
        rgba: &[u8],
        frame_w: usize,
        frame_h: usize,
        mask: &[f32],
        mask_w: usize,
        mask_h: usize,
        cx: usize,
        cy: usize,
        cw: usize,
        ch: usize,
        lw: usize,
        lh: usize,
        flip_mask: (bool, bool),
    ) {
        let n = lw * lh;
        if self.low_w != lw || self.low_h != lh {
            self.low_w = lw;
            self.low_h = lh;
            self.p_low.resize(n, 0.0);
            self.i_low.resize(n, 0.0);
            self.mean_i.resize(n, 0.0);
            self.mean_p.resize(n, 0.0);
            self.corr_i.resize(n, 0.0);
            self.corr_ip.resize(n, 0.0);
            self.prod.resize(n, 0.0);
            self.a_tmp.resize(n, 0.0);
            self.b_tmp.resize(n, 0.0);
            self.a_low.resize(n, 0.0);
            self.b_low.resize(n, 0.0);
            self.ab_low.resize(n, [0.0; 2]);
            self.cell_state.resize(n, 1);
            self.box_tmp.resize(n, 0.0);
        }
        if self.up_x_lut.len() != frame_w || self.up_y_lut.len() != frame_h {
            self.up_x_lut = build_lut_region(0, lw, lw, frame_w);
            self.up_y_lut = build_lut_region(0, lh, lh, frame_h);
        }

        let low_key = (
            mask_w,
            mask_h,
            cx,
            cy,
            cw,
            ch,
            lw,
            lh,
            flip_mask.0,
            flip_mask.1,
        );
        if self.low_lut_key != low_key {
            self.low_lut_key = low_key;
            self.low_mx_lut = build_lut_region(cx, cw, mask_w, lw);
            self.low_my_lut = build_lut_region(cy, ch, mask_h, lh);
            if flip_mask.0 {
                self.low_mx_lut.reverse();
            }
            if flip_mask.1 {
                self.low_my_lut.reverse();
            }
        }
        let row_bytes = frame_w * 4;

        for (ly, &(my0, my1, mfy)) in self.low_my_lut.iter().enumerate() {
            let inv_mfy = 1.0 - mfy;
            let mrow0 = &mask[my0 * mask_w..(my0 + 1) * mask_w];
            let mrow1 = &mask[my1 * mask_w..(my1 + 1) * mask_w];
            let y0 = ly * GF_SUBSAMPLE;
            let y1 = (y0 + GF_SUBSAMPLE).min(frame_h);
            let dst_off = ly * lw;

            for (lx, &(mx0, mx1, mfx)) in self.low_mx_lut.iter().enumerate() {
                let m0 = mrow0[mx0];
                let m1 = mrow1[mx0];
                let top = m0 + (mrow0[mx1] - m0) * mfx;
                let bot = m1 + (mrow1[mx1] - m1) * mfx;
                self.p_low[dst_off + lx] = (top * inv_mfy + bot * mfy).clamp(0.0, 1.0);

                let x0 = lx * GF_SUBSAMPLE;
                let x1 = (x0 + GF_SUBSAMPLE).min(frame_w);
                let mut acc = 0u32;
                for yy in y0..y1 {
                    let row = &rgba[yy * row_bytes..];
                    for xx in x0..x1 {
                        let p = xx * 4;
                        acc +=
                            77 * row[p] as u32 + 150 * row[p + 1] as u32 + 29 * row[p + 2] as u32;
                    }
                }
                let cnt = ((y1 - y0) * (x1 - x0)).max(1) as f32;
                self.i_low[dst_off + lx] = acc as f32 / (cnt * 65280.0);
            }
        }

        let r = (lw.min(lh) / 96).max(1);
        box_f32(
            &self.i_low,
            &mut self.mean_i,
            &mut self.box_tmp,
            &mut self.box_prefix,
            lw,
            lh,
            r,
        );
        box_f32(
            &self.p_low,
            &mut self.mean_p,
            &mut self.box_tmp,
            &mut self.box_prefix,
            lw,
            lh,
            r,
        );

        for i in 0..n {
            self.prod[i] = self.i_low[i] * self.i_low[i];
        }
        box_f32(
            &self.prod,
            &mut self.corr_i,
            &mut self.box_tmp,
            &mut self.box_prefix,
            lw,
            lh,
            r,
        );

        for i in 0..n {
            self.prod[i] = self.i_low[i] * self.p_low[i];
        }
        box_f32(
            &self.prod,
            &mut self.corr_ip,
            &mut self.box_tmp,
            &mut self.box_prefix,
            lw,
            lh,
            r,
        );

        // Pre-fold smoothstep band and `1 / 65280` luma scale before the linear box pass,
        // eliminating ~2.76M float ops/frame in `apply_live_luma` at 1280x720.
        let lo_edge = 0.5 - GF_EDGE_WIDTH;
        let inv_band = 1.0 / (2.0 * GF_EDGE_WIDTH);
        let a_scale = inv_band / 65280.0_f32;
        for i in 0..n {
            let var_i = (self.corr_i[i] - self.mean_i[i] * self.mean_i[i]).max(0.0);
            let cov = self.corr_ip[i] - self.mean_i[i] * self.mean_p[i];
            let a = cov / (var_i + GF_EPS);
            let b = self.mean_p[i] - a * self.mean_i[i];
            self.a_tmp[i] = a * a_scale;
            self.b_tmp[i] = (b - lo_edge) * inv_band;
        }

        box_f32(
            &self.a_tmp,
            &mut self.a_low,
            &mut self.box_tmp,
            &mut self.box_prefix,
            lw,
            lh,
            r,
        );
        box_f32(
            &self.b_tmp,
            &mut self.b_low,
            &mut self.box_tmp,
            &mut self.box_prefix,
            lw,
            lh,
            r,
        );
        for (dst, (&a, &b)) in self
            .ab_low
            .iter_mut()
            .zip(self.a_low.iter().zip(self.b_low.iter()))
        {
            *dst = [a, b];
        }

        // Classify each 2x2 corner cell over the entire possible luma range [0, 65280].
        // Since `a * lum + b` is affine in `lum` and bilinear over the 4 corners, solid
        // background (`0`) and foreground (`255`) interior tiles skip per-pixel live luma.
        let eps = 1e-5_f32;
        for y0 in 0..lh {
            let y1 = (y0 + 1).min(lh - 1);
            let r0 = y0 * lw;
            let r1 = y1 * lw;
            for x0 in 0..lw {
                let x1 = (x0 + 1).min(lw - 1);
                let corners = [
                    self.ab_low[r0 + x0],
                    self.ab_low[r0 + x1],
                    self.ab_low[r1 + x0],
                    self.ab_low[r1 + x1],
                ];
                let mut all_bg = true;
                let mut all_fg = true;
                for [a, b] in corners {
                    let v0 = b;
                    let v1 = a * 65280.0 + b;
                    if v0 > -eps || v1 > -eps {
                        all_bg = false;
                    }
                    if v0 < 1.0 + eps || v1 < 1.0 + eps {
                        all_fg = false;
                    }
                }
                self.cell_state[r0 + x0] = if all_bg {
                    0
                } else if all_fg {
                    255
                } else {
                    1
                };
            }
        }
    }

    fn apply_live_luma(&mut self, rgba: &[u8], frame_w: usize) {
        let lw = self.low_w;
        let row_bytes = frame_w * 4;

        for (y, &(y0, y1, fy)) in self.up_y_lut.iter().enumerate() {
            let inv_fy = 1.0 - fy;
            let row0 = &self.ab_low[y0 * lw..(y0 + 1) * lw];
            let row1 = &self.ab_low[y1 * lw..(y1 + 1) * lw];
            let states = &self.cell_state[y0 * lw..(y0 + 1) * lw];
            let srow = &rgba[y * row_bytes..(y + 1) * row_bytes];
            let drow = &mut self.lut[y * frame_w..(y + 1) * frame_w];

            for ((out, px), &(x0, x1, fx)) in drow
                .iter_mut()
                .zip(srow.as_chunks::<4>().0.iter())
                .zip(self.up_x_lut.iter())
            {
                match states[x0] {
                    0 => *out = 0,
                    255 => *out = 255,
                    _ => {
                        let ab00 = row0[x0];
                        let ab01 = row0[x1];
                        let ab10 = row1[x0];
                        let ab11 = row1[x1];

                        let a = (ab00[0] + (ab01[0] - ab00[0]) * fx) * inv_fy
                            + (ab10[0] + (ab11[0] - ab10[0]) * fx) * fy;
                        let b = (ab00[1] + (ab01[1] - ab00[1]) * fx) * inv_fy
                            + (ab10[1] + (ab11[1] - ab10[1]) * fx) * fy;

                        let lum =
                            (77 * px[0] as u32 + 150 * px[1] as u32 + 29 * px[2] as u32) as f32;
                        let t = (a * lum + b).clamp(0.0, 1.0);
                        *out = (t * t * (3.0 - 2.0 * t) * 255.0) as u8;
                    }
                }
            }
        }
    }

    pub(crate) fn current_lut(&self) -> &[u8] {
        &self.lut
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize_bilinear(
    mask: &[f32],
    mask_w: usize,
    mask_h: usize,
    cx: usize,
    cy: usize,
    cw: usize,
    ch: usize,
    frame_w: usize,
    frame_h: usize,
    flip_mask: (bool, bool),
    out: &mut [u8],
) {
    let mut x_lut = build_lut_region(cx, cw, mask_w, frame_w);
    let mut y_lut = build_lut_region(cy, ch, mask_h, frame_h);
    if flip_mask.0 {
        x_lut.reverse();
    }
    if flip_mask.1 {
        y_lut.reverse();
    }
    for (y, &(y0, y1, fy)) in y_lut.iter().enumerate() {
        let inv_fy = 1.0 - fy;
        let mrow0 = &mask[y0 * mask_w..(y0 + 1) * mask_w];
        let mrow1 = &mask[y1 * mask_w..(y1 + 1) * mask_w];
        let drow = &mut out[y * frame_w..(y + 1) * frame_w];
        for (dst, &(x0, x1, fx)) in drow.iter_mut().zip(x_lut.iter()) {
            let m0 = mrow0[x0];
            let m1 = mrow1[x0];
            let top = m0 + (mrow0[x1] - m0) * fx;
            let bot = m1 + (mrow1[x1] - m1) * fx;
            *dst = ((top * inv_fy + bot * fy).clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
}

fn box_f32(
    src: &[f32],
    dst: &mut [f32],
    tmp: &mut [f32],
    prefix: &mut Vec<f32>,
    w: usize,
    h: usize,
    r: usize,
) {
    let needed = w.max(h) + 1;
    if prefix.len() < needed {
        prefix.resize(needed, 0.0);
    }
    prefix[0] = 0.0;
    for y in 0..h {
        let base = y * w;
        for x in 0..w {
            prefix[x + 1] = prefix[x] + src[base + x];
        }
        for x in 0..w {
            let lo = x.saturating_sub(r);
            let hi = (x + r + 1).min(w);
            tmp[base + x] = (prefix[hi] - prefix[lo]) / (hi - lo) as f32;
        }
    }
    for x in 0..w {
        for y in 0..h {
            prefix[y + 1] = prefix[y] + tmp[y * w + x];
        }
        for y in 0..h {
            let lo = y.saturating_sub(r);
            let hi = (y + r + 1).min(h);
            dst[y * w + x] = (prefix[hi] - prefix[lo]) / (hi - lo) as f32;
        }
    }
}

/// Fast division by 255 for `x = a * m + b * (255 - m)` (`0 <= x <= 65025`).
#[inline(always)]
pub(crate) fn blend_u8(fg: u8, bg: u8, m: u8) -> u8 {
    let m = m as u32;
    let x = fg as u32 * m + bg as u32 * (255 - m);
    ((x + 1 + (x >> 8)) >> 8) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_u8_matches_exact_div_255() {
        for m in [0u8, 1, 64, 127, 128, 191, 254, 255] {
            for fg in [0u8, 37, 128, 200, 255] {
                for bg in [0u8, 53, 128, 210, 255] {
                    let x = fg as u32 * m as u32 + bg as u32 * (255 - m as u32);
                    let expected = ((x + 127) / 255) as u8;
                    let got = blend_u8(fg, bg, m);
                    assert!(
                        (got as i32 - expected as i32).abs() <= 1,
                        "fg={fg} bg={bg} m={m}: got={got} expected={expected}"
                    );
                }
            }
        }
        assert_eq!(blend_u8(200, 20, 0), 20);
        assert_eq!(blend_u8(200, 20, 255), 200);
    }

    #[test]
    fn snaps_coarse_mask_edge_onto_sharp_luma_boundary() {
        let (w, h) = (64usize, 32usize);
        let mut rgba = vec![0u8; w * h * 4];
        let mut mask = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                if x < 32 {
                    rgba[idx..idx + 4].copy_from_slice(&[20, 20, 30, 255]);
                } else {
                    rgba[idx..idx + 4].copy_from_slice(&[230, 220, 210, 255]);
                }
                mask[y * w + x] = ((x as f32 - 28.0) / 8.0).clamp(0.0, 1.0);
            }
        }
        let mut refiner = MaskRefiner::new();
        let lut = refiner
            .refine(&rgba, w, h, &mask, w, h, (0, 0, w, h), 1, (false, false))
            .to_vec();
        assert_eq!(lut[16 * w + 4], 0, "far background must be 0");
        assert_eq!(lut[16 * w + 60], 255, "far foreground must be 255");
        assert!(
            lut[16 * w + 30] < lut[16 * w + 33],
            "edge must transition sharply across x=32"
        );

        // Verify solid-tile fast path matches exact brute-force evaluation bit-for-bit.
        let lw = refiner.low_w;
        for y in 0..h {
            let (y0, y1, fy) = refiner.up_y_lut[y];
            let inv_fy = 1.0 - fy;
            for x in 0..w {
                let (x0, x1, fx) = refiner.up_x_lut[x];
                let ab00 = refiner.ab_low[y0 * lw + x0];
                let ab01 = refiner.ab_low[y0 * lw + x1];
                let ab10 = refiner.ab_low[y1 * lw + x0];
                let ab11 = refiner.ab_low[y1 * lw + x1];
                let a = (ab00[0] + (ab01[0] - ab00[0]) * fx) * inv_fy
                    + (ab10[0] + (ab11[0] - ab10[0]) * fx) * fy;
                let b = (ab00[1] + (ab01[1] - ab00[1]) * fx) * inv_fy
                    + (ab10[1] + (ab11[1] - ab10[1]) * fx) * fy;
                let idx = (y * w + x) * 4;
                let lum = (77 * rgba[idx] as u32
                    + 150 * rgba[idx + 1] as u32
                    + 29 * rgba[idx + 2] as u32) as f32;
                let t = (a * lum + b).clamp(0.0, 1.0);
                let expected = (t * t * (3.0 - 2.0 * t) * 255.0) as u8;
                assert_eq!(lut[y * w + x], expected, "mismatch at ({x},{y})");
            }
        }
    }

    #[test]
    fn flip_mask_mirrors_and_flips_without_copy() {
        let (w, h) = (16usize, 16usize);
        let mut rgba = vec![0u8; w * h * 4];
        let mut mask = vec![0.0f32; w * h];
        // Foreground in top-left quadrant only.
        for y in 0..h / 2 {
            for x in 0..w / 2 {
                mask[y * w + x] = 1.0;
            }
        }
        let mut refiner = MaskRefiner::new();
        // Flip horizontally + vertically => foreground moves to bottom-right quadrant.
        for y in h / 2..h {
            for x in w / 2..w {
                let idx = (y * w + x) * 4;
                rgba[idx..idx + 4].copy_from_slice(&[240, 240, 240, 255]);
            }
        }
        let lut = refiner.refine(&rgba, w, h, &mask, w, h, (0, 0, w, h), 1, (true, true));
        assert_eq!(lut[2 * w + 2], 0, "top-left must now be bg");
        assert_eq!(lut[13 * w + 13], 255, "bottom-right must now be fg");
    }

    #[test]
    fn handles_tiny_frames_without_panic() {
        let rgba = vec![200, 100, 50, 255, 200, 100, 50, 255];
        let mask = [0.0f32, 1.0f32];
        let mut refiner = MaskRefiner::new();
        let lut = refiner.refine(&rgba, 2, 1, &mask, 2, 1, (0, 0, 2, 1), 1, (false, false));
        assert_eq!(lut, &[0, 255]);
        let lut_m = refiner.refine(&rgba, 2, 1, &mask, 2, 1, (0, 0, 2, 1), 2, (true, false));
        assert_eq!(lut_m, &[255, 0]);
    }
}
