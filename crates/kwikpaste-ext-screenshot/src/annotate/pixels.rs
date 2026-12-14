//! 马赛克和模糊的像素函数。输入输出都是 `width × height` 的 BGRA，输出 Alpha 为 255。

/// `bgra` 长度是否正好是 `width × height × 4`。
fn size_matches(bgra: &[u8], width: usize, height: usize) -> bool {
    width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .is_some_and(|len| len == bgra.len())
}

/// 马赛克：按 `block` × `block` 的块取平均（边上不满一块的按实际像素平均）。
/// 长度不对时原样返回；结果同尺寸，Alpha 为 255。
pub fn mosaic(bgra: &[u8], width: usize, height: usize, block: usize) -> Vec<u8> {
    if block == 0 || !size_matches(bgra, width, height) {
        return bgra.to_vec();
    }
    let mut out = vec![255; bgra.len()];
    for top in (0..height).step_by(block) {
        let bottom = (top + block).min(height);
        for left in (0..width).step_by(block) {
            let right = (left + block).min(width);
            let mut sum = [0u32; 3];
            for y in top..bottom {
                let row = y * width * 4;
                for pixel in bgra
                    .get(row + left * 4..row + right * 4)
                    .unwrap_or_default()
                    .chunks_exact(4)
                {
                    for (acc, v) in sum.iter_mut().zip(pixel) {
                        *acc += u32::from(*v);
                    }
                }
            }
            let count = ((bottom - top) * (right - left)) as u32;
            let avg = sum.map(|s| ((s + count / 2) / count) as u8);
            for y in top..bottom {
                let row = y * width * 4;
                for pixel in out
                    .get_mut(row + left * 4..row + right * 4)
                    .unwrap_or_default()
                    .chunks_exact_mut(4)
                {
                    pixel[..3].copy_from_slice(&avg);
                }
            }
        }
    }
    out
}

/// 模糊：横竖分离的盒式模糊做 3 遍，边缘取最近的像素。长度不对时原样返回。
pub fn blur(bgra: &[u8], width: usize, height: usize, radius: usize) -> Vec<u8> {
    if !size_matches(bgra, width, height) {
        return bgra.to_vec();
    }
    let mut src = bgra.to_vec();
    let mut dst = bgra.to_vec();
    if radius > 0 && width > 0 && height > 0 {
        for _ in 0..3 {
            // 横向：每行一条线，像素间隔 4 字节。
            box_pass(&src, &mut dst, height, width, width * 4, 4, radius);
            // 竖向：每列一条线，像素间隔一整行。
            box_pass(&dst, &mut src, width, height, 4, width * 4, radius);
        }
    }
    for pixel in src.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    src
}

/// 一遍盒式模糊：`lines` 条线，每条 `len` 个像素；线与线相隔 `line_step` 字节，线上像素相隔 `step` 字节。
fn box_pass(
    src: &[u8],
    dst: &mut [u8],
    lines: usize,
    len: usize,
    line_step: usize,
    step: usize,
    radius: usize,
) {
    let window = (2 * radius + 1) as i32;
    let last = len - 1;
    let sample = |base: usize, i: isize| -> i32 {
        let i = i.max(0).min(last as isize) as usize;
        src.get(base + i * step).map_or(0, |v| i32::from(*v))
    };
    let r = radius as isize;
    for line in 0..lines {
        for channel in 0..3 {
            let base = line * line_step + channel;
            let mut sum: i32 = (-r..=r).map(|k| sample(base, k)).sum();
            for i in 0..len as isize {
                if let Some(out) = dst.get_mut(base + i as usize * step) {
                    *out = ((sum + window / 2) / window) as u8;
                }
                sum += sample(base, i + r + 1) - sample(base, i - r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(v: u8) -> [u8; 4] {
        [v, v, v, 255]
    }

    fn image(width: usize, height: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..height {
            for x in 0..width {
                out.extend_from_slice(&px(f(x, y)));
            }
        }
        out
    }

    fn at(img: &[u8], width: usize, x: usize, y: usize) -> u8 {
        img[(y * width + x) * 4]
    }

    #[test]
    fn mosaic_averages_each_block() {
        // 左上块 0、10、20、30 → 15；其余块各自平均。
        let src = image(4, 4, |x, y| {
            ((x % 2) * 10 + (y % 2) * 20) as u8 + (x / 2 * 40 + y / 2 * 80) as u8
        });
        let out = mosaic(&src, 4, 4, 2);
        assert_eq!(out.len(), src.len());
        for y in 0..4 {
            for x in 0..4 {
                let base = (x / 2 * 40 + y / 2 * 80) as u8;
                assert_eq!(at(&out, 4, x, y), base + 15);
            }
        }
        assert!(out.chunks_exact(4).all(|c| c[3] == 255));
    }

    #[test]
    fn mosaic_keeps_a_one_pixel_edge_block() {
        let src = image(3, 3, |x, y| (x * 10 + y * 30) as u8);
        let out = mosaic(&src, 3, 3, 2);
        // 右下角那块只有一个像素。
        assert_eq!(at(&out, 3, 2, 2), at(&src, 3, 2, 2));
        // 左上块：0、10、30、40。
        assert_eq!(at(&out, 3, 0, 0), 20);
    }

    #[test]
    fn blur_leaves_a_flat_image_alone() {
        let src = image(7, 5, |_, _| 90);
        assert_eq!(blur(&src, 7, 5, 3), src);
    }

    #[test]
    fn blur_spreads_a_dot_symmetrically() {
        let src = image(9, 9, |x, y| if x == 4 && y == 4 { 255 } else { 0 });
        let out = blur(&src, 9, 9, 1);
        let center = at(&out, 9, 4, 4);
        assert!(center > 0 && center < 255);
        let (up, down) = (at(&out, 9, 4, 3), at(&out, 9, 4, 5));
        let (left, right) = (at(&out, 9, 3, 4), at(&out, 9, 5, 4));
        assert!(up > 0);
        assert_eq!(up, down);
        assert_eq!(left, right);
        assert_eq!(up, left);
        assert!(up < center);
        assert!(out.chunks_exact(4).all(|c| c[3] == 255));
    }

    #[test]
    fn wrong_length_returns_the_input() {
        let src = vec![1, 2, 3, 4, 5];
        assert_eq!(mosaic(&src, 2, 2, 2), src);
        assert_eq!(blur(&src, 2, 2, 1), src);
    }
}
