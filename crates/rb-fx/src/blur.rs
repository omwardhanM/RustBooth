use crate::build_lut_region;
use crate::mask_refine::blend_u8;

const MAX_LEVELS: usize = 4;
const MIN_LEVEL_DIM: usize = 4;

#[derive(Default)]
struct Level {
    w: usize,
    h: usize,
    data: Vec<[f32; 4]>, // (R * w, G * w, B * w, w)
}

impl Level {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            data: vec![[0.0; 4]; w * h],
        }
    }
}

/// Premultiplied Normalized Dual Kawase background blur consuming a pre-refined `u8` mask LUT.
///
/// Packs each downsampled base pixel as `(R*w, G*w, B*w, w)` with `w = (1 - a)^2`
/// so foreground pixels cannot bleed halos into the blurred background.
/// Both numerator and denominator traverse the same energy-conserving Marius Bjørge
/// Dual Kawase pyramid (5-tap downsample, 8-tap shared-weight bilinear upsample).
#[derive(Default)]
pub(crate) struct BackgroundBlur {
    lut_key: (usize, usize),
    levels: Vec<Level>,
    base_fx_lut: Vec<(usize, usize)>,
    base_fy_lut: Vec<(usize, usize)>,
    bg_x_lut: Vec<(usize, usize, f32)>,
    bg_y_lut: Vec<(usize, usize, f32)>,
}

/// Chooses a cache-friendly base pyramid resolution preserving aspect ratio.
/// `1280x720 -> 320x180`, `640x480 -> 320x240`, `1920x1080 -> 384x216`, `720x1280 -> 180x320`.
pub fn compute_base_size(frame_w: usize, frame_h: usize) -> (usize, usize) {
    if frame_w == 0 || frame_h == 0 {
        return (0, 0);
    }
    let max_dim = frame_w.max(frame_h);
    let target_max = if max_dim > 1280 { 384.0 } else { 320.0 };
    let scale = (target_max / max_dim as f32).min(0.5);
    let bw = ((frame_w as f32 * scale).round() as usize).max(MIN_LEVEL_DIM);
    let bh = ((frame_h as f32 * scale).round() as usize).max(MIN_LEVEL_DIM);
    (bw, bh)
}

impl BackgroundBlur {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Blurs background pixels of `rgba` in place using `mask_lut` (`0 = bg`, `255 = fg`).
    /// `strength` is normalized in `0.0..=1.0`. Zero is an immediate no-op.
    pub fn apply_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        mask_lut: &[u8],
        strength: f32,
    ) {
        let s = strength.clamp(0.0, 1.0);
        let pixels = frame_w.saturating_mul(frame_h);
        if s <= 0.004
            || frame_w == 0
            || frame_h == 0
            || rgba.len() < pixels * 4
            || mask_lut.len() < pixels
        {
            return;
        }
        self.ensure_state(frame_w, frame_h);
        if self.levels.len() < 2 {
            return;
        }

        // 1. Build premultiplied 2x2 sub-grid base level: (R*w, G*w, B*w, w), w = (1 - a)^2.
        self.build_base_level(rgba, frame_w, mask_lut);

        // 2. Dual Kawase pyramid with continuous crossfade across depths.
        let avail_levels = self.levels.len() - 1;
        let (active_depth, deep_mix, bg_mix) = compute_blur_schedule(s, avail_levels);
        self.run_pyramid(active_depth, deep_mix);

        // 3. Normalize level 0 once (~57k pixels vs 600k+) and composite with integer math.
        normalize_level0(&mut self.levels[0]);
        self.composite_in_place(rgba, frame_w, mask_lut, bg_mix);
    }

    /// Uniformly blurs an entire opaque `RGBA8` frame (e.g. a cached static background
    /// image) in place using the same Dual Kawase pyramid. No mask or normalization needed.
    pub(crate) fn blur_rgba_full_in_place(
        &mut self,
        rgba: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        strength: f32,
    ) {
        let s = strength.clamp(0.0, 1.0);
        let pixels = frame_w.saturating_mul(frame_h);
        if s <= 0.004 || frame_w == 0 || frame_h == 0 || rgba.len() < pixels * 4 {
            return;
        }
        self.ensure_state(frame_w, frame_h);
        if self.levels.len() < 2 {
            return;
        }

        self.build_base_level_uniform(rgba, frame_w);
        let avail_levels = self.levels.len() - 1;
        let (active_depth, deep_mix, bg_mix) = compute_blur_schedule(s, avail_levels);
        self.run_pyramid(active_depth, deep_mix);
        self.composite_uniform_in_place(rgba, frame_w, bg_mix);
    }

    fn run_pyramid(&mut self, active_depth: usize, deep_mix: f32) {
        for k in 0..active_depth {
            let (left, right) = self.levels.split_at_mut(k + 1);
            kawase_down(&left[k], &mut right[0]);
        }

        for k in (0..active_depth).rev() {
            let mix = if k + 1 == active_depth { deep_mix } else { 1.0 };
            let (left, right) = self.levels.split_at_mut(k + 1);
            kawase_up(&right[0], &mut left[k], mix);
        }
    }

    fn build_base_level_uniform(&mut self, rgba: &[u8], frame_w: usize) {
        let level0 = &mut self.levels[0];
        let bw = level0.w;
        let row_bytes = frame_w * 4;

        for (by, &(fy0, fy1)) in self.base_fy_lut.iter().enumerate() {
            let frow0 = &rgba[fy0 * row_bytes..(fy0 + 1) * row_bytes];
            let frow1 = &rgba[fy1 * row_bytes..(fy1 + 1) * row_bytes];
            let drow = &mut level0.data[by * bw..(by + 1) * bw];

            for (dst, &(fx0, fx1)) in drow.iter_mut().zip(self.base_fx_lut.iter()) {
                let i0 = fx0 * 4;
                let i1 = fx1 * 4;
                let r = (frow0[i0] as f32 + frow0[i1] as f32 + frow1[i0] as f32 + frow1[i1] as f32)
                    * 0.25;
                let g = (frow0[i0 + 1] as f32
                    + frow0[i1 + 1] as f32
                    + frow1[i0 + 1] as f32
                    + frow1[i1 + 1] as f32)
                    * 0.25;
                let b = (frow0[i0 + 2] as f32
                    + frow0[i1 + 2] as f32
                    + frow1[i0 + 2] as f32
                    + frow1[i1 + 2] as f32)
                    * 0.25;
                *dst = [r, g, b, 1.0];
            }
        }
    }

    fn composite_uniform_in_place(&self, rgba: &mut [u8], frame_w: usize, bg_mix: f32) {
        let level0 = &self.levels[0];
        let bw = level0.w;
        let row_bytes = frame_w * 4;
        let mix_u8 = (bg_mix * 255.0).round() as u8;
        let fg_m = 255 - mix_u8;

        for (y, &(by0, by1, bfy)) in self.bg_y_lut.iter().enumerate() {
            let inv_bfy = 1.0 - bfy;
            let brow0 = &level0.data[by0 * bw..(by0 + 1) * bw];
            let brow1 = &level0.data[by1 * bw..(by1 + 1) * bw];
            let drow = &mut rgba[y * row_bytes..(y + 1) * row_bytes];

            for (px, &(bx0, bx1, bfx)) in drow
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(self.bg_x_lut.iter())
            {
                let Some((br_u8, bg_u8, bb_u8)) =
                    sample_bg_u8(brow0, brow1, bx0, bx1, bfx, bfy, inv_bfy)
                else {
                    continue;
                };
                if fg_m == 0 {
                    px[0] = br_u8;
                    px[1] = bg_u8;
                    px[2] = bb_u8;
                } else {
                    px[0] = blend_u8(px[0], br_u8, fg_m);
                    px[1] = blend_u8(px[1], bg_u8, fg_m);
                    px[2] = blend_u8(px[2], bb_u8, fg_m);
                }
                px[3] = 255;
            }
        }
    }

    fn ensure_state(&mut self, frame_w: usize, frame_h: usize) {
        let key = (frame_w, frame_h);
        if self.lut_key == key {
            return;
        }
        self.lut_key = key;

        let (bw, bh) = compute_base_size(frame_w, frame_h);
        self.levels.clear();
        let (mut lw, mut lh) = (bw, bh);
        self.levels.push(Level::new(lw, lh));
        for _ in 0..MAX_LEVELS {
            let nw = lw / 2;
            let nh = lh / 2;
            if nw < MIN_LEVEL_DIM || nh < MIN_LEVEL_DIM {
                break;
            }
            lw = nw;
            lh = nh;
            self.levels.push(Level::new(lw, lh));
        }

        self.base_fx_lut = build_subgrid_lut(frame_w, bw);
        self.base_fy_lut = build_subgrid_lut(frame_h, bh);
        self.bg_x_lut = build_lut_region(0, bw, bw, frame_w);
        self.bg_y_lut = build_lut_region(0, bh, bh, frame_h);
    }

    fn build_base_level(&mut self, rgba: &[u8], frame_w: usize, mask_lut: &[u8]) {
        let level0 = &mut self.levels[0];
        let bw = level0.w;
        let row_bytes = frame_w * 4;
        let inv_255 = 1.0 / 255.0_f32;

        for (by, &(fy0, fy1)) in self.base_fy_lut.iter().enumerate() {
            let frow0 = &rgba[fy0 * row_bytes..(fy0 + 1) * row_bytes];
            let frow1 = &rgba[fy1 * row_bytes..(fy1 + 1) * row_bytes];
            let mrow0 = &mask_lut[fy0 * frame_w..(fy0 + 1) * frame_w];
            let mrow1 = &mask_lut[fy1 * frame_w..(fy1 + 1) * frame_w];
            let drow = &mut level0.data[by * bw..(by + 1) * bw];

            for (dst, &(fx0, fx1)) in drow.iter_mut().zip(self.base_fx_lut.iter()) {
                let bg00 = (255 - mrow0[fx0]) as f32 * inv_255;
                let bg01 = (255 - mrow0[fx1]) as f32 * inv_255;
                let bg10 = (255 - mrow1[fx0]) as f32 * inv_255;
                let bg11 = (255 - mrow1[fx1]) as f32 * inv_255;

                // Square `(1 - alpha)` to strongly suppress semi-transparent foreground edge bleed.
                let w00 = bg00 * bg00;
                let w01 = bg01 * bg01;
                let w10 = bg10 * bg10;
                let w11 = bg11 * bg11;

                let i0 = fx0 * 4;
                let i1 = fx1 * 4;
                let r = frow0[i0] as f32 * w00
                    + frow0[i1] as f32 * w01
                    + frow1[i0] as f32 * w10
                    + frow1[i1] as f32 * w11;
                let g = frow0[i0 + 1] as f32 * w00
                    + frow0[i1 + 1] as f32 * w01
                    + frow1[i0 + 1] as f32 * w10
                    + frow1[i1 + 1] as f32 * w11;
                let b = frow0[i0 + 2] as f32 * w00
                    + frow0[i1 + 2] as f32 * w01
                    + frow1[i0 + 2] as f32 * w10
                    + frow1[i1 + 2] as f32 * w11;
                let w_sum = w00 + w01 + w10 + w11;

                *dst = [r * 0.25, g * 0.25, b * 0.25, w_sum * 0.25];
            }
        }
    }

    fn composite_in_place(&self, rgba: &mut [u8], frame_w: usize, mask_lut: &[u8], bg_mix: f32) {
        let level0 = &self.levels[0];
        let bw = level0.w;
        let row_bytes = frame_w * 4;

        if bg_mix >= 0.999 {
            for (y, &(by0, by1, bfy)) in self.bg_y_lut.iter().enumerate() {
                let inv_bfy = 1.0 - bfy;
                let mrow = &mask_lut[y * frame_w..(y + 1) * frame_w];
                let brow0 = &level0.data[by0 * bw..(by0 + 1) * bw];
                let brow1 = &level0.data[by1 * bw..(by1 + 1) * bw];
                let drow = &mut rgba[y * row_bytes..(y + 1) * row_bytes];

                for ((px, &m), &(bx0, bx1, bfx)) in drow
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(mrow.iter())
                    .zip(self.bg_x_lut.iter())
                {
                    if m == 255 {
                        continue;
                    }
                    let Some((br_u8, bg_u8, bb_u8)) =
                        sample_bg_u8(brow0, brow1, bx0, bx1, bfx, bfy, inv_bfy)
                    else {
                        continue;
                    };
                    if m == 0 {
                        px[0] = br_u8;
                        px[1] = bg_u8;
                        px[2] = bb_u8;
                    } else {
                        px[0] = blend_u8(px[0], br_u8, m);
                        px[1] = blend_u8(px[1], bg_u8, m);
                        px[2] = blend_u8(px[2], bb_u8, m);
                    }
                }
            }
        } else {
            for (y, &(by0, by1, bfy)) in self.bg_y_lut.iter().enumerate() {
                let inv_bfy = 1.0 - bfy;
                let mrow = &mask_lut[y * frame_w..(y + 1) * frame_w];
                let brow0 = &level0.data[by0 * bw..(by0 + 1) * bw];
                let brow1 = &level0.data[by1 * bw..(by1 + 1) * bw];
                let drow = &mut rgba[y * row_bytes..(y + 1) * row_bytes];

                for ((px, &m), &(bx0, bx1, bfx)) in drow
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(mrow.iter())
                    .zip(self.bg_x_lut.iter())
                {
                    if m == 255 {
                        continue;
                    }
                    let Some((br_u8, bg_u8, bb_u8)) =
                        sample_bg_u8(brow0, brow1, bx0, bx1, bfx, bfy, inv_bfy)
                    else {
                        continue;
                    };
                    let k = ((255 - m) as f32 * bg_mix).round() as u8;
                    let fg_m = 255 - k;
                    px[0] = blend_u8(px[0], br_u8, fg_m);
                    px[1] = blend_u8(px[1], bg_u8, fg_m);
                    px[2] = blend_u8(px[2], bb_u8, fg_m);
                }
            }
        }
    }
}

fn compute_blur_schedule(strength: f32, avail_levels: usize) -> (usize, f32, f32) {
    let depth = strength * avail_levels as f32;
    if depth <= 1.0 {
        (1, 1.0_f32, depth)
    } else {
        let full = (depth.floor() as usize).min(avail_levels - 1);
        let frac = (depth - full as f32).clamp(0.0, 1.0);
        if frac > 0.001 && full < avail_levels {
            (full + 1, frac, 1.0)
        } else {
            (full, 1.0, 1.0)
        }
    }
}

#[inline(always)]
fn sample_bg_u8(
    brow0: &[[f32; 4]],
    brow1: &[[f32; 4]],
    bx0: usize,
    bx1: usize,
    bfx: f32,
    bfy: f32,
    inv_bfy: f32,
) -> Option<(u8, u8, u8)> {
    let inv_bfx = 1.0 - bfx;
    let bw00 = inv_bfx * inv_bfy;
    let bw01 = bfx * inv_bfy;
    let bw10 = inv_bfx * bfy;
    let bw11 = bfx * bfy;

    let p00 = brow0[bx0];
    let p01 = brow0[bx1];
    let p10 = brow1[bx0];
    let p11 = brow1[bx1];

    let w = p00[3] * bw00 + p01[3] * bw01 + p10[3] * bw10 + p11[3] * bw11;
    if w <= 1e-4 {
        return None;
    }
    let mut br = p00[0] * bw00 + p01[0] * bw01 + p10[0] * bw10 + p11[0] * bw11;
    let mut bg = p00[1] * bw00 + p01[1] * bw01 + p10[1] * bw10 + p11[1] * bw11;
    let mut bb = p00[2] * bw00 + p01[2] * bw01 + p10[2] * bw10 + p11[2] * bw11;
    if w < 0.999 {
        let inv_w = 1.0 / w;
        br *= inv_w;
        bg *= inv_w;
        bb *= inv_w;
    }
    // Rust `f32 as u8` saturates to `0..=255` and maps `NaN` to `0`.
    Some((br as u8, bg as u8, bb as u8))
}

/// Normalizes premultiplied `level[0]` once (`~57k` pixels) so `composite_in_place`
/// skips float division across nearly all `600k+` background pixels.
fn normalize_level0(level0: &mut Level) {
    for p in &mut level0.data {
        let w = p[3];
        if w > 1e-4 {
            let inv_w = 1.0 / w;
            p[0] *= inv_w;
            p[1] *= inv_w;
            p[2] *= inv_w;
            p[3] = 1.0;
        } else {
            *p = [0.0; 4];
        }
    }
}

fn build_subgrid_lut(src_len: usize, dst_len: usize) -> Vec<(usize, usize)> {
    let mut lut = Vec::with_capacity(dst_len);
    let max_i = src_len.saturating_sub(1) as f32;
    let ratio = src_len as f32 / dst_len.max(1) as f32;
    for d in 0..dst_len {
        let l0 = ((d as f32 + 0.25) * ratio - 0.5).clamp(0.0, max_i).round() as usize;
        let l1 = ((d as f32 + 0.75) * ratio - 0.5).clamp(0.0, max_i).round() as usize;
        lut.push((l0, l1));
    }
    lut
}

/// Marius Bjørge Dual Kawase 5-tap downsample: center `4/8`, 4 diagonals `1/8`.
fn kawase_down(src: &Level, dst: &mut Level) {
    let sw = src.w;
    let sh = src.h;
    let dw = dst.w;
    let dh = dst.h;
    let max_x = sw.saturating_sub(1);
    let max_y = sh.saturating_sub(1);

    for dy in 0..dh {
        let sy = ((dy * 2 + 1) * sh / (dh.max(1) * 2)).min(max_y);
        let row_c = sy * sw;
        let row_m = sy.saturating_sub(1) * sw;
        let row_p = (sy + 1).min(max_y) * sw;
        let drow = dy * dw;

        for dx in 0..dw {
            let sx = ((dx * 2 + 1) * sw / (dw.max(1) * 2)).min(max_x);
            let xm = sx.saturating_sub(1);
            let xp = (sx + 1).min(max_x);

            let c = src.data[row_c + sx];
            let tl = src.data[row_m + xm];
            let tr = src.data[row_m + xp];
            let bl = src.data[row_p + xm];
            let br = src.data[row_p + xp];

            dst.data[drow + dx] = [
                (c[0] * 4.0 + tl[0] + tr[0] + bl[0] + br[0]) * 0.125,
                (c[1] * 4.0 + tl[1] + tr[1] + bl[1] + br[1]) * 0.125,
                (c[2] * 4.0 + tl[2] + tr[2] + bl[2] + br[2]) * 0.125,
                (c[3] * 4.0 + tl[3] + tr[3] + bl[3] + br[3]) * 0.125,
            ];
        }
    }
}

/// Marius Bjørge Dual Kawase 8-tap upsample with shared bilinear weights:
/// 4 diagonals `2/12`, 4 cardinals `1/12`.
fn kawase_up(src: &Level, dst: &mut Level, mix: f32) {
    let sw = src.w;
    let sh = src.h;
    let dw = dst.w;
    let dh = dst.h;
    let max_x = sw.saturating_sub(1) as isize;
    let max_y = sh.saturating_sub(1) as isize;
    let sx_scale = sw as f32 / dw.max(1) as f32;
    let sy_scale = sh as f32 / dh.max(1) as f32;
    let blend = mix < 0.999;
    let inv_mix = 1.0 - mix;
    let w_diag = 2.0 / 12.0;
    let w_card = 1.0 / 12.0;
    let clamp_x = |i: isize| i.clamp(0, max_x) as usize;
    let clamp_y = |i: isize| i.clamp(0, max_y) as usize;

    for dy in 0..dh {
        let cy = (dy as f32 + 0.5) * sy_scale - 0.5;
        let iy = cy.floor() as isize;
        let fy = cy - iy as f32;
        let inv_fy = 1.0 - fy;
        let r0 = &src.data[clamp_y(iy - 2) * sw..][..sw];
        let r1 = &src.data[clamp_y(iy - 1) * sw..][..sw];
        let r2 = &src.data[clamp_y(iy) * sw..][..sw];
        let r3 = &src.data[clamp_y(iy + 1) * sw..][..sw];
        let r4 = &src.data[clamp_y(iy + 2) * sw..][..sw];
        let r5 = &src.data[clamp_y(iy + 3) * sw..][..sw];
        let drow = &mut dst.data[dy * dw..(dy + 1) * dw];

        for (dx, slot) in drow.iter_mut().enumerate() {
            let cx = (dx as f32 + 0.5) * sx_scale - 0.5;
            let ix = cx.floor() as isize;
            let fx = cx - ix as f32;
            let inv_fx = 1.0 - fx;
            let w00 = inv_fx * inv_fy;
            let w01 = fx * inv_fy;
            let w10 = inv_fx * fy;
            let w11 = fx * fy;

            let x0 = clamp_x(ix - 2);
            let x1 = clamp_x(ix - 1);
            let x2 = clamp_x(ix);
            let x3 = clamp_x(ix + 1);
            let x4 = clamp_x(ix + 2);
            let x5 = clamp_x(ix + 3);

            let d0 = bilinear4(r1[x1], r1[x2], r2[x1], r2[x2], w00, w01, w10, w11);
            let d1 = bilinear4(r1[x3], r1[x4], r2[x3], r2[x4], w00, w01, w10, w11);
            let d2 = bilinear4(r3[x1], r3[x2], r4[x1], r4[x2], w00, w01, w10, w11);
            let d3 = bilinear4(r3[x3], r3[x4], r4[x3], r4[x4], w00, w01, w10, w11);

            let c0 = bilinear4(r2[x0], r2[x1], r3[x0], r3[x1], w00, w01, w10, w11);
            let c1 = bilinear4(r2[x4], r2[x5], r3[x4], r3[x5], w00, w01, w10, w11);
            let c2 = bilinear4(r0[x2], r0[x3], r1[x2], r1[x3], w00, w01, w10, w11);
            let c3 = bilinear4(r4[x2], r4[x3], r5[x2], r5[x3], w00, w01, w10, w11);

            let up = [
                (d0[0] + d1[0] + d2[0] + d3[0]) * w_diag + (c0[0] + c1[0] + c2[0] + c3[0]) * w_card,
                (d0[1] + d1[1] + d2[1] + d3[1]) * w_diag + (c0[1] + c1[1] + c2[1] + c3[1]) * w_card,
                (d0[2] + d1[2] + d2[2] + d3[2]) * w_diag + (c0[2] + c1[2] + c2[2] + c3[2]) * w_card,
                (d0[3] + d1[3] + d2[3] + d3[3]) * w_diag + (c0[3] + c1[3] + c2[3] + c3[3]) * w_card,
            ];

            if blend {
                slot[0] = slot[0] * inv_mix + up[0] * mix;
                slot[1] = slot[1] * inv_mix + up[1] * mix;
                slot[2] = slot[2] * inv_mix + up[2] * mix;
                slot[3] = slot[3] * inv_mix + up[3] * mix;
            } else {
                *slot = up;
            }
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn bilinear4(
    p00: [f32; 4],
    p01: [f32; 4],
    p10: [f32; 4],
    p11: [f32; 4],
    w00: f32,
    w01: f32,
    w10: f32,
    w11: f32,
) -> [f32; 4] {
    [
        p00[0] * w00 + p01[0] * w01 + p10[0] * w10 + p11[0] * w11,
        p00[1] * w00 + p01[1] * w01 + p10[1] * w10 + p11[1] * w11,
        p00[2] * w00 + p01[2] * w01 + p10[2] * w10 + p11[2] * w11,
        p00[3] * w00 + p01[3] * w01 + p10[3] * w10 + p11[3] * w11,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mask_refine::MaskRefiner;

    fn luma_variance(rgba: &[u8]) -> f32 {
        let n = rgba.len() / 4;
        if n == 0 {
            return 0.0;
        }
        let mean: f32 = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0] as f32)
            .sum::<f32>()
            / n as f32;
        rgba.as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let d = p[0] as f32 - mean;
                d * d
            })
            .sum::<f32>()
            / n as f32
    }

    #[test]
    fn base_size_scales_aspect_ratios() {
        assert_eq!(compute_base_size(1280, 720), (320, 180));
        assert_eq!(compute_base_size(640, 480), (320, 240));
        assert_eq!(compute_base_size(1920, 1080), (384, 216));
        assert_eq!(compute_base_size(720, 1280), (180, 320));
    }

    #[test]
    fn foreground_pixels_stay_sharp_and_do_not_bleed() {
        let (w, h) = (64usize, 32usize);
        let mut rgba = vec![0u8; w * h * 4];
        let mut lut = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                if x < 32 {
                    rgba[idx..idx + 4].copy_from_slice(&[0, 0, 200, 255]);
                    lut[y * w + x] = 0;
                } else {
                    rgba[idx..idx + 4].copy_from_slice(&[255, 0, 0, 255]);
                    lut[y * w + x] = 255;
                }
            }
        }

        let mut blur = BackgroundBlur::new();
        blur.apply_in_place(&mut rgba, w, h, &lut, 1.0);

        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                if x < 32 {
                    assert_eq!(rgba[idx], 0, "red foreground bled into bg at ({x},{y})");
                    assert!(
                        rgba[idx + 2] >= 198 && rgba[idx + 2] <= 202,
                        "bg blue drifted at ({x},{y}): {}",
                        rgba[idx + 2]
                    );
                } else {
                    assert_eq!(&rgba[idx..idx + 4], &[255, 0, 0, 255]);
                }
            }
        }
    }

    #[test]
    fn strength_zero_is_noop_and_higher_strength_smooths_more() {
        let (w, h) = (128usize, 72usize);
        let mut orig = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let v = if ((x / 4) + (y / 4)) % 2 == 0 {
                    240
                } else {
                    20
                };
                let idx = (y * w + x) * 4;
                orig[idx..idx + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let lut = vec![0u8; w * h];
        let mut blur = BackgroundBlur::new();

        let mut f0 = orig.clone();
        blur.apply_in_place(&mut f0, w, h, &lut, 0.0);
        assert_eq!(f0, orig);

        let mut vars = Vec::new();
        for s in [0.0_f32, 0.25, 0.5, 1.0] {
            let mut f = orig.clone();
            blur.apply_in_place(&mut f, w, h, &lut, s);
            vars.push(luma_variance(&f));
        }
        assert!(
            vars[0] > vars[1] && vars[1] > vars[2] && vars[2] > vars[3],
            "vars={vars:?}"
        );
    }

    #[test]
    fn benchmark_720p_refine_plus_dual_kawase() {
        let (w, h) = (1280usize, 720usize);
        let mut rgba = vec![120u8; w * h * 4];
        let mut mask = vec![0.0f32; 512 * 288];
        for y in 0..288usize {
            for x in 0..512usize {
                let dx = (x as f32 - 256.0) / 100.0;
                let dy = (y as f32 - 170.0) / 120.0;
                if dx * dx + dy * dy < 1.0 {
                    mask[y * 512 + x] = 1.0;
                }
            }
        }
        let mut refiner = MaskRefiner::new();
        let mut blur = BackgroundBlur::new();
        // Warmup allocates buffers once.
        let lut = refiner.refine(
            &rgba,
            w,
            h,
            &mask,
            512,
            288,
            (0, 0, 512, 288),
            1,
            (false, false),
        );
        blur.apply_in_place(&mut rgba, w, h, lut, 0.6);

        let t0 = std::time::Instant::now();
        for _ in 0..10 {
            let lut = refiner.refine(
                &rgba,
                w,
                h,
                &mask,
                512,
                288,
                (0, 0, 512, 288),
                1,
                (false, false),
            );
            blur.apply_in_place(&mut rgba, w, h, lut, 0.6);
        }
        let ms = t0.elapsed().as_secs_f32() * 100.0;
        println!("refine_plus_dual_kawase_720p_s0.6: {ms:.2} ms/frame");
    }
}
