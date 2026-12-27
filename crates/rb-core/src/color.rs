use crate::{Frame, PixelFormat};

#[inline(always)]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

#[inline(always)]
fn rgba_pair_to_yuy2(p0: &[u8], p1: &[u8]) -> [u8; 4] {
    let (r0, g0, b0) = (p0[0] as i32, p0[1] as i32, p0[2] as i32);
    let (r1, g1, b1) = (p1[0] as i32, p1[1] as i32, p1[2] as i32);

    // BT.601 limited-range (16..235) matching PipeWire/Chrome YUY2 colorimetry.
    let y0 = ((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16;
    let y1 = ((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16;
    let r = (r0 + r1) >> 1;
    let g = (g0 + g1) >> 1;
    let b = (b0 + b1) >> 1;
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;

    [clamp_u8(y0), clamp_u8(u), clamp_u8(y1), clamp_u8(v)]
}

/// Converts packed `YUY2` (`Y0 U Y1 V`, BT.601 limited range) into `RGBA8`.
/// `src` must have at least `height * src_stride` bytes; `dst` must have `width * height * 4`.
pub fn yuy2_to_rgba(src: &[u8], src_stride: usize, width: u32, height: u32, dst: &mut [u8]) {
    let w = width as usize;
    let h = height as usize;
    let src_row_bytes = (w / 2) * 4;
    let dst_row_bytes = w * 4;
    if src_stride < src_row_bytes
        || src.len() < h.saturating_mul(src_stride)
        || dst.len() < h.saturating_mul(dst_row_bytes)
    {
        return;
    }

    for row in 0..h {
        let srow = &src[row * src_stride..row * src_stride + src_row_bytes];
        let drow = &mut dst[row * dst_row_bytes..(row + 1) * dst_row_bytes];
        for (sp, dp) in srow
            .as_chunks::<4>()
            .0
            .iter()
            .zip(drow.as_chunks_mut::<8>().0.iter_mut())
        {
            let y0 = sp[0] as i32;
            let u = sp[1] as i32 - 128;
            let y1 = sp[2] as i32;
            let v = sp[3] as i32 - 128;

            let c0 = 298 * (y0 - 16);
            let c1 = 298 * (y1 - 16);
            let r_delta = 409 * v;
            let g_delta = -100 * u - 208 * v;
            let b_delta = 516 * u;

            dp[0] = clamp_u8((c0 + r_delta + 128) >> 8);
            dp[1] = clamp_u8((c0 + g_delta + 128) >> 8);
            dp[2] = clamp_u8((c0 + b_delta + 128) >> 8);
            dp[3] = 255;
            dp[4] = clamp_u8((c1 + r_delta + 128) >> 8);
            dp[5] = clamp_u8((c1 + g_delta + 128) >> 8);
            dp[6] = clamp_u8((c1 + b_delta + 128) >> 8);
            dp[7] = 255;
        }
    }
}

/// Converts `RGBA8` into packed `YUY2` (BT.601 limited range 16..235).
pub fn rgba_to_yuy2(src: &[u8], width: u32, height: u32, dst: &mut [u8], dst_stride: usize) {
    let w = width as usize;
    let h = height as usize;
    let src_row_bytes = w * 4;
    let dst_row_bytes = (w / 2) * 4;
    if dst_stride < dst_row_bytes
        || src.len() < h.saturating_mul(src_row_bytes)
        || dst.len() < h.saturating_mul(dst_stride)
    {
        return;
    }

    for row in 0..h {
        let srow = &src[row * src_row_bytes..(row + 1) * src_row_bytes];
        let drow = &mut dst[row * dst_stride..row * dst_stride + dst_row_bytes];
        for (sp, dp) in srow
            .as_chunks::<8>()
            .0
            .iter()
            .zip(drow.as_chunks_mut::<4>().0.iter_mut())
        {
            dp.copy_from_slice(&rgba_pair_to_yuy2(&sp[0..4], &sp[4..8]));
        }
    }
}

/// Writes an `Rgba8` frame into `dst` in `target_fmt`, performing nearest-neighbor
/// scaling when `dst_w != src.width || dst_h != src.height`.
pub fn convert_rgba_frame(
    src: &Frame,
    target_fmt: PixelFormat,
    dst_w: u32,
    dst_h: u32,
    dst: &mut [u8],
    dst_stride: usize,
) {
    if !src.is_valid()
        || src.format != PixelFormat::Rgba8
        || dst_w == 0
        || dst_h == 0
        || dst.len() < dst_stride.saturating_mul(dst_h as usize)
    {
        fill_black(target_fmt, dst, dst_stride, dst_h);
        return;
    }

    if src.width == dst_w && src.height == dst_h {
        convert_rgba_same_size(&src.data, dst_w, dst_h, target_fmt, dst, dst_stride);
        return;
    }

    let sw = src.width as usize;
    let sh = src.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let src_row_bytes = sw * 4;
    let step_x = ((sw as u64) << 16) / dw as u64;
    let max_sx = sw - 1;

    for dy in 0..dh {
        let sy = dy * sh / dh;
        let srow = &src.data[sy * src_row_bytes..(sy + 1) * src_row_bytes];
        let drow = &mut dst[dy * dst_stride..];
        let mut sx_fp = 0u64;
        match target_fmt {
            PixelFormat::Rgba8 => {
                if drow.len() < dw * 4 {
                    return;
                }
                for dp in drow[..dw * 4].as_chunks_mut::<4>().0 {
                    let si = ((sx_fp >> 16) as usize).min(max_sx) * 4;
                    dp.copy_from_slice(&srow[si..si + 4]);
                    sx_fp += step_x;
                }
            }
            PixelFormat::Bgra8 | PixelFormat::Bgrx8 => {
                if drow.len() < dw * 4 {
                    return;
                }
                for dp in drow[..dw * 4].as_chunks_mut::<4>().0 {
                    let si = ((sx_fp >> 16) as usize).min(max_sx) * 4;
                    dp[0] = srow[si + 2];
                    dp[1] = srow[si + 1];
                    dp[2] = srow[si];
                    dp[3] = 255;
                    sx_fp += step_x;
                }
            }
            PixelFormat::Yuy2 => {
                let pairs = dw / 2;
                if drow.len() < pairs * 4 {
                    return;
                }
                for dp in drow[..pairs * 4].as_chunks_mut::<4>().0 {
                    let si0 = ((sx_fp >> 16) as usize).min(max_sx) * 4;
                    sx_fp += step_x;
                    let si1 = ((sx_fp >> 16) as usize).min(max_sx) * 4;
                    sx_fp += step_x;
                    dp.copy_from_slice(&rgba_pair_to_yuy2(
                        &srow[si0..si0 + 4],
                        &srow[si1..si1 + 4],
                    ));
                }
            }
            PixelFormat::Mjpg => {}
        }
    }
}

fn convert_rgba_same_size(
    src: &[u8],
    width: u32,
    height: u32,
    target_fmt: PixelFormat,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w * 4;

    match target_fmt {
        PixelFormat::Rgba8 => {
            if dst_stride < row_bytes {
                return;
            }
            if dst_stride == row_bytes {
                let total = row_bytes * h;
                dst[..total].copy_from_slice(&src[..total]);
            } else {
                for row in 0..h {
                    let s = &src[row * row_bytes..(row + 1) * row_bytes];
                    let d = &mut dst[row * dst_stride..row * dst_stride + row_bytes];
                    d.copy_from_slice(s);
                }
            }
        }
        PixelFormat::Bgra8 | PixelFormat::Bgrx8 => {
            if dst_stride < row_bytes {
                return;
            }
            for row in 0..h {
                let srow = &src[row * row_bytes..(row + 1) * row_bytes];
                let drow = &mut dst[row * dst_stride..row * dst_stride + row_bytes];
                for (sp, dp) in srow
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(drow.as_chunks_mut::<4>().0.iter_mut())
                {
                    dp[0] = sp[2];
                    dp[1] = sp[1];
                    dp[2] = sp[0];
                    dp[3] = 255;
                }
            }
        }
        PixelFormat::Yuy2 => rgba_to_yuy2(src, width, height, dst, dst_stride),
        PixelFormat::Mjpg => {}
    }
}

/// Fills a buffer with neutral black (Y=16, U=128, V=128 for `YUY2` so black isn't green).
pub fn fill_black(format: PixelFormat, dst: &mut [u8], stride: usize, height: u32) {
    let rows = height as usize;
    let total = stride.saturating_mul(rows).min(dst.len());
    match format {
        PixelFormat::Yuy2 => {
            for r in 0..rows {
                let start = r * stride;
                if start >= total {
                    break;
                }
                let end = (start + stride).min(total);
                for px in dst[start..end].as_chunks_mut::<4>().0 {
                    px[0] = 16;
                    px[1] = 128;
                    px[2] = 16;
                    px[3] = 128;
                }
            }
        }
        _ => dst[..total].fill(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuy2_rgba_round_trip_close() {
        let rgba: Vec<u8> = vec![
            220, 40, 40, 255, 220, 40, 40, 255, 40, 200, 40, 255, 40, 200, 40, 255, 40, 40, 220,
            255, 40, 40, 220, 255, 230, 230, 230, 255, 230, 230, 230, 255,
        ];
        let mut yuy2 = vec![0u8; 4 * 2 * 2];
        rgba_to_yuy2(&rgba, 4, 2, &mut yuy2, 8);
        let mut back = vec![0u8; rgba.len()];
        yuy2_to_rgba(&yuy2, 8, 4, 2, &mut back);

        for (a, b) in rgba.iter().zip(back.iter()) {
            let diff = (*a as i32 - *b as i32).abs();
            assert!(diff <= 12, "channel mismatch {a} vs {b} (diff={diff})");
        }
    }

    #[test]
    fn fill_black_yuy2_uses_neutral_chroma() {
        let mut buf = vec![0u8; 16];
        fill_black(PixelFormat::Yuy2, &mut buf, 8, 2);
        assert_eq!(&buf[0..4], &[16, 128, 16, 128]);
        assert_eq!(&buf[8..12], &[16, 128, 16, 128]);
    }

    #[test]
    fn convert_scales_cleanly_to_bgrx_and_yuy2() {
        let src = Frame {
            width: 4,
            height: 2,
            format: PixelFormat::Rgba8,
            seq: 1,
            pts_ns: 0,
            data: [255, 0, 0, 255].repeat(8),
        };
        let mut bgrx = vec![0u8; 2 * 2 * 4];
        convert_rgba_frame(&src, PixelFormat::Bgrx8, 2, 2, &mut bgrx, 8);
        assert_eq!(&bgrx[0..4], &[0, 0, 255, 255]);

        let mut yuy2 = vec![0u8; 2 * 2 * 2];
        convert_rgba_frame(&src, PixelFormat::Yuy2, 2, 2, &mut yuy2, 4);
        assert_ne!(&yuy2[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn handles_boundary_extremes_and_odd_sizes_safely() {
        // Extremes (black & white) stay bounded with full alpha.
        let extremes = [0u8, 0, 0, 255, 255, 255, 255, 255];
        let mut yuy2 = [0u8; 4];
        rgba_to_yuy2(&extremes, 2, 1, &mut yuy2, 4);
        let mut out = [0u8; 8];
        yuy2_to_rgba(&yuy2, 4, 2, 1, &mut out);
        assert!(out[0] <= 24 && out[1] <= 24 && out[2] <= 24 && out[3] == 255);
        assert!(out[4] >= 230 && out[5] >= 230 && out[6] >= 230 && out[7] == 255);

        // Odd width & zero dimensions must not panic.
        let mut odd_yuy2 = [0u8; 6];
        let odd_rgba = [120u8, 80, 40, 255].repeat(3);
        rgba_to_yuy2(&odd_rgba, 3, 1, &mut odd_yuy2, 6);
        let mut odd_out = [0u8; 12];
        yuy2_to_rgba(&odd_yuy2, 6, 3, 1, &mut odd_out);
        // YUY2 is 4:2:2 (2 pixels/pair): odd width converts the full pair and leaves tail untouched.
        assert_eq!(odd_out[3], 255);
        assert_eq!(odd_out[7], 255);
        assert_eq!(odd_out[11], 0);

        let empty = Frame {
            width: 0,
            height: 0,
            format: PixelFormat::Rgba8,
            seq: 0,
            pts_ns: 0,
            data: vec![],
        };
        let mut dst = [99u8; 8];
        convert_rgba_frame(&empty, PixelFormat::Bgrx8, 2, 1, &mut dst, 8);
        assert_eq!(dst, [0u8; 8]);
    }
}
