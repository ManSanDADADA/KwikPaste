//! 长截图拼接（纯函数）。帧是同尺寸的 BGRA，以行为单位比对。
//!
//! 新帧和最后拼进去的那帧比：顶上、底下逐行相同的部分当作固定的页头、页尾（悬浮导航栏等），
//! 在中间部分找向下的位移 `dy`，把新帧页尾之前的最后 `dy` 行接到已拼部分；页尾在结束时补一次。

use std::hash::{DefaultHasher, Hasher as _};

pub const MAX_HEIGHT: usize = 30_000;

/// 中间部分少于这么多行时不比对。
const MIN_MIDDLE: usize = 16;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// 接上了这么多行。
    Appended(usize),
    /// 和最后拼进去的那帧一样。
    Same,
    /// 往上滚了，不拼。
    Up,
    /// 没对上（滚得太快），不拼。
    Lost,
    /// 到长度上限，接上了放得下的部分（可能是 0 行）。
    Full(usize),
}

pub struct Image {
    pub width: usize,
    pub height: usize,
    pub bgra: Vec<u8>,
}

pub struct Stitcher {
    width: usize,
    height: usize,
    /// 已拼部分。
    body: Vec<u8>,
    /// 最后拼进去的那帧和它每行的哈希。
    last: Vec<u8>,
    last_hashes: Vec<u64>,
    /// 已拼部分止于 `last` 的这一行（不含）；`last` 从这行起是还没拼进去的页尾。
    /// 不变式：已拼部分的行数不少于它。
    body_tail: usize,
    frames: usize,
    limit: usize,
}

impl Stitcher {
    /// 第一帧。尺寸为 0 或长度不对时 `None`。
    pub fn new(width: usize, height: usize, bgra: Vec<u8>) -> Option<Self> {
        Self::with_limit(width, height, bgra, MAX_HEIGHT)
    }

    /// 同上，指定长度上限（测试用；`new` 用 [`MAX_HEIGHT`]）。
    pub fn with_limit(width: usize, height: usize, bgra: Vec<u8>, limit: usize) -> Option<Self> {
        let length = width.checked_mul(height)?.checked_mul(4)?;
        if length == 0 || bgra.len() != length {
            return None;
        }
        Some(Self {
            width,
            height,
            body: bgra.clone(),
            last_hashes: hashes(&bgra, width * 4),
            last: bgra,
            body_tail: height,
            frames: 1,
            limit,
        })
    }

    /// 拼一帧。长度和第一帧不同的帧当作没对上。
    pub fn push(&mut self, bgra: &[u8]) -> Outcome {
        if bgra.len() != self.last.len() {
            return Outcome::Lost;
        }
        if self.height() >= self.limit {
            return Outcome::Full(0);
        }
        let hashes = hashes(bgra, self.stride());
        if hashes == self.last_hashes {
            return Outcome::Same;
        }

        // 两帧不全同，所以 `top < h`、`top + bottom < h`：中间至少一行。
        let h = self.height;
        let old = &self.last_hashes;
        let top = hashes
            .iter()
            .zip(old)
            .take_while(|(new, old)| new == old)
            .count();
        let bottom = hashes
            .iter()
            .skip(top)
            .rev()
            .zip(old.iter().skip(top).rev())
            .take_while(|(new, old)| new == old)
            .count();
        let keep = h - bottom;
        let (Some(new_middle), Some(old_middle)) = (hashes.get(top..keep), old.get(top..keep))
        else {
            return Outcome::Lost;
        };
        if new_middle.len() < MIN_MIDDLE {
            return Outcome::Lost;
        }
        let shift = match (
            best_shift(new_middle, old_middle),
            best_shift(old_middle, new_middle),
        ) {
            (Some(down), Some(up)) if up.beats(down) => return Outcome::Up,
            (Some(down), _) => down,
            (None, Some(_)) => return Outcome::Up,
            (None, None) => return Outcome::Lost,
        };

        // 已拼部分对齐到旧帧的第 `keep` 行：页尾变长时截掉，变短时从旧帧补。对齐不改变长图高度，
        // 而高度不到上限，所以下面至少能接一行。
        let stride = self.stride();
        if self.body_tail > keep {
            let rows = self.body_tail - keep;
            self.body
                .truncate(self.body.len().saturating_sub(rows * stride));
        } else if let Some(rows) = self.last.get(self.body_tail * stride..keep * stride) {
            self.body.extend_from_slice(rows);
        }
        let room = self.limit.saturating_sub(self.body.len() / stride + bottom);
        let rows = shift.dy.min(room);
        // `dy` 小于中间部分的行数，所以 `start >= top`。
        let start = keep - shift.dy;
        if let Some(new_rows) = bgra.get(start * stride..(start + rows) * stride) {
            self.body.extend_from_slice(new_rows);
        }
        self.last = bgra.to_vec();
        self.last_hashes = hashes;
        self.body_tail = keep;
        self.frames += 1;
        if rows < shift.dy {
            Outcome::Full(rows)
        } else {
            Outcome::Appended(rows)
        }
    }

    /// 现在的长图高度（已拼部分加最后一帧的页尾）。
    pub fn height(&self) -> usize {
        self.body.len() / self.stride() + self.height.saturating_sub(self.body_tail)
    }

    pub fn width(&self) -> usize {
        self.width
    }

    /// 拼进去的帧数（含第一帧）。
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// 长图最下面的 `rows` 行（预览用）。
    pub fn bottom(&self, rows: usize) -> Image {
        let stride = self.stride();
        let tail = self.tail();
        let rows = rows.min(self.height());
        let from_tail = rows.min(tail.len() / stride);
        let from_body = rows - from_tail;
        let mut bgra = Vec::with_capacity(rows * stride);
        bgra.extend_from_slice(
            self.body
                .get(self.body.len().saturating_sub(from_body * stride)..)
                .unwrap_or_default(),
        );
        bgra.extend_from_slice(
            tail.get(tail.len().saturating_sub(from_tail * stride)..)
                .unwrap_or_default(),
        );
        Image {
            width: self.width,
            height: rows,
            bgra,
        }
    }

    /// 结束：已拼部分加最后一帧的页尾。
    pub fn finish(self) -> Image {
        let height = self.height();
        let tail = self.body_tail * self.stride();
        let mut bgra = self.body;
        bgra.extend_from_slice(self.last.get(tail..).unwrap_or_default());
        Image {
            width: self.width,
            height,
            bgra,
        }
    }

    fn stride(&self) -> usize {
        self.width * 4
    }

    /// 最后一帧里还没拼进去的页尾。
    fn tail(&self) -> &[u8] {
        self.last
            .get(self.body_tail * self.stride()..)
            .unwrap_or_default()
    }
}

/// 一个候选位移：新帧中间部分的第 `i` 行对旧帧的第 `i + dy` 行，`overlap` 行里有 `matches` 行相同。
#[derive(Clone, Copy)]
struct Shift {
    dy: usize,
    matches: usize,
    overlap: usize,
}

impl Shift {
    /// 相同的比例更高。
    fn beats(self, other: Shift) -> bool {
        self.matches * other.overlap > other.matches * self.overlap
    }

    fn is_good(self) -> bool {
        self.matches * 10 >= self.overlap * 9
    }
}

/// `new[i] == old[i + dy]` 比例最高的 `dy`（同样高时取小的），重叠不少于四分之一、相同不少于 90%。
fn best_shift(new: &[u64], old: &[u64]) -> Option<Shift> {
    let m = new.len();
    let mut best: Option<Shift> = None;
    for dy in 1..m {
        let overlap = m - dy;
        if overlap < m / 4 {
            break;
        }
        let matches = new
            .iter()
            .zip(old.iter().skip(dy))
            .filter(|(new, old)| new == old)
            .count();
        let shift = Shift {
            dy,
            matches,
            overlap,
        };
        if best.is_none_or(|best| shift.beats(best)) {
            best = Some(shift);
        }
    }
    best.filter(|shift| shift.is_good())
}

/// 每行一个 64 位哈希。
fn hashes(bgra: &[u8], stride: usize) -> Vec<u64> {
    bgra.chunks_exact(stride)
        .map(|row| {
            let mut hasher = DefaultHasher::new();
            hasher.write(row);
            hasher.finish()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 4;
    const H: usize = 100;

    /// 合成页面第 `r` 行：每个像素都是 `[r, r >> 8, 7, 255]`。
    fn row(r: usize) -> Vec<u8> {
        [r as u8, (r >> 8) as u8, 7, 255].repeat(WIDTH)
    }

    fn rows(ids: impl IntoIterator<Item = usize>) -> Vec<u8> {
        ids.into_iter().flat_map(row).collect()
    }

    /// 从合成页面第 `offset` 行起截一帧：高 `h`，顶上 `header` 行、底下 `footer` 行是固定的
    /// （编号 60000 起、61000 起，和页面行区分）。
    fn frame(width: usize, h: usize, offset: usize, header: usize, footer: usize) -> Vec<u8> {
        assert_eq!(width, WIDTH);
        rows((0..h).map(|i| {
            if i < header {
                60_000 + i
            } else if i >= h - footer {
                61_000 + i - (h - footer)
            } else {
                offset + i - header
            }
        }))
    }

    #[test]
    fn appends_a_plain_scroll() {
        let mut stitcher = Stitcher::new(WIDTH, H, frame(WIDTH, H, 0, 0, 0)).unwrap();
        assert_eq!(
            stitcher.push(&frame(WIDTH, H, 30, 0, 0)),
            Outcome::Appended(30)
        );
        assert_eq!(stitcher.height(), 130);
        assert_eq!(stitcher.frames(), 2);

        let bottom = stitcher.bottom(10);
        assert_eq!((bottom.width, bottom.height), (WIDTH, 10));
        assert_eq!(bottom.bgra, rows(120..130));

        let image = stitcher.finish();
        assert_eq!((image.width, image.height), (WIDTH, 130));
        assert_eq!(image.bgra, rows(0..130));
    }

    #[test]
    fn keeps_a_fixed_header_and_footer_once() {
        let mut stitcher = Stitcher::new(WIDTH, H, frame(WIDTH, H, 0, 10, 8)).unwrap();
        assert_eq!(
            stitcher.push(&frame(WIDTH, H, 25, 10, 8)),
            Outcome::Appended(25)
        );
        assert_eq!(
            stitcher.push(&frame(WIDTH, H, 50, 10, 8)),
            Outcome::Appended(25)
        );
        assert_eq!(stitcher.height(), 150);

        let image = stitcher.finish();
        let expected = rows((60_000..60_010).chain(0..132).chain(61_000..61_008));
        assert_eq!(image.height, 150);
        assert_eq!(image.bgra, expected);
    }

    #[test]
    fn the_same_frame_is_same() {
        let mut stitcher = Stitcher::new(WIDTH, H, frame(WIDTH, H, 0, 0, 0)).unwrap();
        assert_eq!(stitcher.push(&frame(WIDTH, H, 0, 0, 0)), Outcome::Same);
        assert_eq!(stitcher.height(), H);
        assert_eq!(stitcher.frames(), 1);
    }

    #[test]
    fn scrolling_up_is_skipped_until_it_comes_back() {
        let mut stitcher = Stitcher::new(WIDTH, H, frame(WIDTH, H, 0, 0, 0)).unwrap();
        assert_eq!(
            stitcher.push(&frame(WIDTH, H, 30, 0, 0)),
            Outcome::Appended(30)
        );
        assert_eq!(stitcher.push(&frame(WIDTH, H, 10, 0, 0)), Outcome::Up);
        assert_eq!(stitcher.height(), 130);
        assert_eq!(
            stitcher.push(&frame(WIDTH, H, 60, 0, 0)),
            Outcome::Appended(30)
        );
        assert_eq!(stitcher.finish().bgra, rows(0..160));
    }

    #[test]
    fn a_jump_without_overlap_is_lost() {
        let mut stitcher = Stitcher::new(WIDTH, H, frame(WIDTH, H, 0, 0, 0)).unwrap();
        assert_eq!(stitcher.push(&frame(WIDTH, H, 95, 0, 0)), Outcome::Lost);
        assert_eq!(stitcher.height(), H);
        assert_eq!(stitcher.frames(), 1);
    }

    #[test]
    fn stops_at_the_limit() {
        let mut stitcher = Stitcher::with_limit(WIDTH, H, frame(WIDTH, H, 0, 0, 0), 150).unwrap();
        assert_eq!(
            stitcher.push(&frame(WIDTH, H, 30, 0, 0)),
            Outcome::Appended(30)
        );
        assert_eq!(stitcher.push(&frame(WIDTH, H, 60, 0, 0)), Outcome::Full(20));
        assert_eq!(stitcher.height(), 150);
        assert_eq!(stitcher.push(&frame(WIDTH, H, 90, 0, 0)), Outcome::Full(0));
        assert_eq!(stitcher.height(), 150);
        assert_eq!(stitcher.finish().bgra, rows(0..150));
    }

    #[test]
    fn rejects_a_frame_of_the_wrong_size() {
        assert!(Stitcher::new(WIDTH, H, vec![0; WIDTH * 4 * H - 1]).is_none());
        assert!(Stitcher::new(0, H, Vec::new()).is_none());
        assert!(Stitcher::new(WIDTH, 0, Vec::new()).is_none());
    }
}
