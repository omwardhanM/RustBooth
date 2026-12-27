/// Active (unpadded) image rectangle inside a letterboxed model input or output mask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LetterboxRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl LetterboxRect {
    pub const fn as_tuple(self) -> (usize, usize, usize, usize) {
        (
            self.x as usize,
            self.y as usize,
            self.w as usize,
            self.h as usize,
        )
    }
}

/// Computes the uniform-scale centered content rectangle inside `dst_w x dst_h`.
pub fn compute_letterbox(src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> LetterboxRect {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return LetterboxRect {
            x: 0,
            y: 0,
            w: dst_w as u32,
            h: dst_h as u32,
        };
    }
    let scale = (dst_w as f32 / src_w as f32).min(dst_h as f32 / src_h as f32);
    let content_w = ((src_w as f32 * scale).round() as usize).clamp(1, dst_w);
    let content_h = ((src_h as f32 * scale).round() as usize).clamp(1, dst_h);
    let pad_x = (dst_w - content_w) / 2;
    let pad_y = (dst_h - content_h) / 2;
    LetterboxRect {
        x: pad_x as u32,
        y: pad_y as u32,
        w: content_w as u32,
        h: content_h as u32,
    }
}

/// Reusable aspect-ratio-preserving bilinear downscaler producing planar `NCHW`
/// `[1, 3, dst_h, dst_w]` `f32` normalized to `[0.0, 1.0]` for RVM.
///
/// Padding regions outside the letterboxed frame use edge replication (branchless in
/// the inner loop) to avoid harsh black borders next to subjects on 4:3/portrait cameras.
pub struct Preprocessor {
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    rect: LetterboxRect,
    x_lut: Vec<(usize, usize, f32)>,
    y_lut: Vec<(usize, usize, f32)>,
}

impl Preprocessor {
    pub fn new(dst_w: usize, dst_h: usize) -> Self {
        Self {
            src_w: 0,
            src_h: 0,
            dst_w,
            dst_h,
            rect: LetterboxRect {
                x: 0,
                y: 0,
                w: dst_w as u32,
                h: dst_h as u32,
            },
            x_lut: Vec::new(),
            y_lut: Vec::new(),
        }
    }

    fn ensure_luts(&mut self, src_w: usize, src_h: usize) {
        if self.src_w == src_w && self.src_h == src_h {
            return;
        }
        self.src_w = src_w;
        self.src_h = src_h;
        self.rect = compute_letterbox(src_w, src_h, self.dst_w, self.dst_h);
        self.x_lut = build_lut(
            src_w,
            self.dst_w,
            self.rect.x as usize,
            self.rect.w as usize,
        );
        self.y_lut = build_lut(
            src_h,
            self.dst_h,
            self.rect.y as usize,
            self.rect.h as usize,
        );
    }

    /// Letterboxes and bilinearly resizes tightly-packed `Rgba8` (`src_w x src_h`) into
    /// `out` (`3 * dst_w * dst_h`) scaled to `[0.0, 1.0]`. Returns the active content rectangle.
    pub fn fill_nchw_f32(
        &mut self,
        rgba: &[u8],
        src_w: usize,
        src_h: usize,
        out: &mut [f32],
    ) -> LetterboxRect {
        let plane = self.dst_w * self.dst_h;
        debug_assert_eq!(out.len(), plane * 3);
        if src_w == 0 || src_h == 0 || rgba.len() < src_w * src_h * 4 {
            out.fill(0.0);
            return self.rect;
        }
        self.ensure_luts(src_w, src_h);

        let scale = 1.0 / 255.0_f32;
        let (r_plane, rest) = out.split_at_mut(plane);
        let (g_plane, b_plane) = rest.split_at_mut(plane);
        let row_bytes = src_w * 4;

        for (dy, &(y0, y1, fy)) in self.y_lut.iter().enumerate() {
            // Fold `1 / 255` into row weights once per row to save 3 multiplies per pixel.
            let inv_fy_s = (1.0 - fy) * scale;
            let fy_s = fy * scale;
            let row0 = &rgba[y0 * row_bytes..(y0 + 1) * row_bytes];
            let row1 = &rgba[y1 * row_bytes..(y1 + 1) * row_bytes];
            let dst_off = dy * self.dst_w;

            for (dx, &(x0, x1, fx)) in self.x_lut.iter().enumerate() {
                let inv_fx = 1.0 - fx;
                let w00 = inv_fx * inv_fy_s;
                let w01 = fx * inv_fy_s;
                let w10 = inv_fx * fy_s;
                let w11 = fx * fy_s;

                let i0 = x0 * 4;
                let i1 = x1 * 4;
                let idx = dst_off + dx;
                r_plane[idx] = w00 * row0[i0] as f32
                    + w01 * row0[i1] as f32
                    + w10 * row1[i0] as f32
                    + w11 * row1[i1] as f32;
                g_plane[idx] = w00 * row0[i0 + 1] as f32
                    + w01 * row0[i1 + 1] as f32
                    + w10 * row1[i0 + 1] as f32
                    + w11 * row1[i1 + 1] as f32;
                b_plane[idx] = w00 * row0[i0 + 2] as f32
                    + w01 * row0[i1 + 2] as f32
                    + w10 * row1[i0 + 2] as f32
                    + w11 * row1[i1 + 2] as f32;
            }
        }
        self.rect
    }
}

fn build_lut(
    src_len: usize,
    dst_len: usize,
    pad: usize,
    content_len: usize,
) -> Vec<(usize, usize, f32)> {
    let mut lut = Vec::with_capacity(dst_len);
    let max_i = src_len.saturating_sub(1);
    let ratio = src_len as f32 / content_len.max(1) as f32;
    for d in 0..dst_len {
        let src_pos = ((d as f32 + 0.5 - pad as f32) * ratio - 0.5).clamp(0.0, max_i as f32);
        let i0 = src_pos.floor() as usize;
        let i1 = (i0 + 1).min(max_i);
        lut.push((i0, i1, src_pos - i0 as f32));
    }
    lut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_zero_to_one() {
        let mut pre = Preprocessor::new(2, 1);
        let rgba = [0u8, 0, 0, 255, 255, 255, 255, 255];
        let mut out = vec![0.0f32; 6];

        let rect = pre.fill_nchw_f32(&rgba, 2, 1, &mut out);
        assert_eq!(
            rect,
            LetterboxRect {
                x: 0,
                y: 0,
                w: 2,
                h: 1
            }
        );
        assert!((out[0] - 0.0).abs() < 1e-4);
        assert!((out[1] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn letterbox_preserves_aspect_ratios() {
        assert_eq!(
            compute_letterbox(1280, 720, 512, 288),
            LetterboxRect {
                x: 0,
                y: 0,
                w: 512,
                h: 288
            }
        );
        assert_eq!(
            compute_letterbox(640, 480, 512, 288),
            LetterboxRect {
                x: 64,
                y: 0,
                w: 384,
                h: 288
            }
        );
        assert_eq!(
            compute_letterbox(1280, 800, 512, 288),
            LetterboxRect {
                x: 25,
                y: 0,
                w: 461,
                h: 288
            }
        );
        assert_eq!(
            compute_letterbox(720, 1280, 512, 288),
            LetterboxRect {
                x: 175,
                y: 0,
                w: 162,
                h: 288
            }
        );
        assert_eq!(
            compute_letterbox(1920, 800, 512, 288),
            LetterboxRect {
                x: 0,
                y: 37,
                w: 512,
                h: 213
            }
        );
    }

    #[test]
    fn edge_replicate_fills_letterbox_padding() {
        let mut pre = Preprocessor::new(4, 2);
        // 2x2 square input into 4x2 output => content is centered at x=1..3, y=0..2.
        let rgba = [
            255, 0, 0, 255, 0, 0, 255, 255, // row 0: red, blue
            255, 0, 0, 255, 0, 0, 255, 255, // row 1: red, blue
        ];
        let mut out = vec![0.0f32; 4 * 2 * 3];
        let rect = pre.fill_nchw_f32(&rgba, 2, 2, &mut out);
        assert_eq!(
            rect,
            LetterboxRect {
                x: 1,
                y: 0,
                w: 2,
                h: 2
            }
        );
        // Left pad pixel (x=0) replicates red; right pad pixel (x=3) replicates blue.
        let plane = 4 * 2;
        assert!((out[0] - 1.0).abs() < 1e-4);
        assert!((out[plane * 2] - 0.0).abs() < 1e-4);
        assert!((out[3] - 0.0).abs() < 1e-4);
        assert!((out[plane * 2 + 3] - 1.0).abs() < 1e-4);
    }
}
