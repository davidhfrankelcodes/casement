//! Sixel images: decoding them, and keeping the ones on a screen.
//!
//! Each cell that an image covers is tagged with the image and the part it shows, as a private
//! hyperlink. So images follow their text through scrolling, reflow and history eviction, and
//! whatever is printed over them replaces them.

use crate::session::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::vte::ansi::Handler;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const TAG: &str = "sashlight-image:";
/// The longest side, and the most pixels, of an image. The rest is cut off.
const MAX_SIDE: usize = 8192;
const MAX_PIXELS: usize = 1 << 25;
/// How many bytes of pixels to collect before looking for unused images, and to keep at most.
const SWEEP: usize = 64 << 20;
const KEEP: usize = 512 << 20;
/// What goes along when a tab moves to another window.
const MOVE: usize = 64 << 20;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Image {
    pub id: u64,
    pub width: usize,
    pub height: usize,
    /// Not premultiplied.
    pub rgba: Vec<u8>,
    /// The size of a cell when the image was shown.
    pub cell: (usize, usize),
    /// Shown on the alternate screen.
    alternate: bool,
    /// Counts up, so the oldest can go first.
    age: u64,
}

type Rgba = [u8; 4];
const CLEAR: Rgba = [0; 4];

/// The colors a VT340 starts with, in percent.
const VT340: [[u8; 3]; 16] = [
    [0, 0, 0],
    [20, 20, 80],
    [80, 13, 13],
    [20, 80, 20],
    [80, 20, 80],
    [20, 80, 80],
    [80, 80, 20],
    [53, 53, 53],
    [26, 26, 26],
    [33, 33, 60],
    [60, 26, 26],
    [33, 60, 33],
    [60, 33, 60],
    [33, 60, 60],
    [60, 60, 33],
    [80, 80, 80],
];

fn percent(v: usize) -> u8 {
    ((v.min(100) * 255 + 50) / 100) as u8
}

/// Hue in degrees starting at blue, then lightness and saturation in percent.
fn hls(h: usize, l: usize, s: usize) -> Rgba {
    let (h, l, s) = (((h % 360 + 240) % 360) as f32 / 60.0, l.min(100) as f32 / 100.0, s.min(100) as f32 / 100.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u8 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let f = |v: f32| ((v + l - c / 2.0) * 255.0).round() as u8;
    [f(r), f(g), f(b), 255]
}

/// Numbers separated by semicolons, starting at `i`, which ends up behind them. Missing ones are 0.
fn numbers(d: &[u8], i: &mut usize) -> ([usize; 5], usize) {
    let (mut n, mut count) = ([0usize; 5], 0);
    while let Some(b) = d.get(*i) {
        match b {
            b'0'..=b'9' => {
                if let Some(v) = n.get_mut(count) {
                    *v = (*v * 10 + (b - b'0') as usize).min(1 << 20);
                }
            }
            b';' => count += 1,
            _ => break,
        }
        *i += 1;
    }
    (n, count + 1)
}

/// Decode what is between ESC P and the terminator: parameters, a "q", and the picture.
pub fn decode(dcs: &[u8]) -> Option<Image> {
    let mut i = 0;
    let ([shape, ..], _) = numbers(dcs, &mut i);
    if dcs.get(i) != Some(&b'q') {
        return None;
    }
    i += 1;
    let mut palette: Vec<Rgba> = VT340.iter().map(|c| [percent(c[0] as _), percent(c[1] as _), percent(c[2] as _), 255]).collect();
    palette.resize(1024, [0, 0, 0, 255]);
    // How many pixels high and wide each dot is
    let (mut tall, mut wide) = (
        match shape {
            2 => 5,
            3 | 4 => 3,
            7.. => 1,
            _ => 2,
        },
        1,
    );
    let mut rows: Vec<Vec<Rgba>> = vec![];
    let (mut min_w, mut min_h) = (0, 0);
    let (mut x, mut y, mut color) = (0usize, 0usize, palette[0]);
    let (mut width, mut dots) = (0, 0usize);
    while let Some(&b) = dcs.get(i) {
        i += 1;
        let mut count = 1;
        let mut b = b;
        match b {
            b'"' => {
                let ([pan, pad, w, h, _], _) = numbers(dcs, &mut i);
                if rows.is_empty() {
                    let (pan, pad) = (pan.clamp(1, 100), pad.clamp(1, 100));
                    (tall, wide) =
                        (((pan as f32 / pad as f32).round() as usize).max(1), ((pad as f32 / pan as f32).round() as usize).max(1));
                    (min_w, min_h) = (w, h);
                }
                continue;
            }
            b'#' => {
                let ([n, kind, p, q, r], given) = numbers(dcs, &mut i);
                let n = n % palette.len();
                if given >= 5 {
                    match kind {
                        1 => palette[n] = hls(p, q, r),
                        2 => palette[n] = [percent(p), percent(q), percent(r), 255],
                        _ => {}
                    }
                }
                color = palette[n];
                continue;
            }
            b'$' => {
                x = 0;
                continue;
            }
            b'-' => {
                x = 0;
                y = (y + 6).min(MAX_SIDE);
                continue;
            }
            b'!' => {
                count = numbers(dcs, &mut i).0[0].max(1);
                b = *dcs.get(i)?;
                i += 1;
            }
            _ => {}
        }
        if !(b'?'..=b'~').contains(&b) {
            continue;
        }
        let bits = b - b'?';
        let end = (x + count).min(MAX_SIDE / wide);
        for bit in 0..6 {
            let row = y + bit;
            if bits >> bit & 1 == 0 || end <= x || row >= MAX_SIDE / tall {
                continue;
            }
            if rows.len() <= row {
                rows.resize(row + 1, vec![]);
            }
            let r = &mut rows[row];
            if r.len() < end {
                dots += end - r.len();
                if dots > MAX_PIXELS {
                    return None;
                }
                r.resize(end, CLEAR);
            }
            r[x..end].fill(color);
            width = width.max(end);
        }
        x = end.max(x);
    }
    let w = width.max(min_w).min(MAX_SIDE / wide);
    let h = rows.len().max(min_h).min(MAX_SIDE / tall);
    if w == 0 || h == 0 {
        return None;
    }
    let (width, height) = (w * wide, (h * tall).min(MAX_PIXELS / (w * wide)));
    let mut rgba = vec![0; width * height * 4];
    for (line, out) in rgba.chunks_exact_mut(width * 4).enumerate() {
        let Some(row) = rows.get(line / tall) else { break };
        for (px, dot) in out.chunks_exact_mut(4 * wide).zip(row) {
            px.as_chunks_mut::<4>().0.fill(*dot);
        }
    }
    Some(Image { id: 0, width, height, rgba, cell: (1, 1), alternate: false, age: 0 })
}

pub fn is_tag(uri: &str) -> bool {
    uri.starts_with(TAG)
}

/// The image in a cell, and which of its columns and rows this is.
pub fn at(cell: &Cell) -> Option<(u64, usize, usize)> {
    let link = cell.hyperlink()?;
    let mut parts = link.uri().strip_prefix(TAG)?.split(':');
    Some((u64::from_str_radix(parts.next()?, 16).ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// The images on a terminal's screens and in its history.
#[derive(Default)]
pub struct Images {
    all: HashMap<u64, Arc<Image>>,
    bytes: usize,
    sweep_at: usize,
    age: u64,
}

impl Images {
    pub fn visible(&self) -> HashMap<u64, Arc<Image>> {
        self.all.clone()
    }

    fn insert(&mut self, mut i: Image) {
        self.age += 1;
        i.age = self.age;
        self.bytes += i.rgba.len();
        self.all.insert(i.id, Arc::new(i));
    }

    /// Drop the images that no cell shows anymore.
    fn sweep(&mut self, t: &Term) {
        let alternate = t.mode().contains(TermMode::ALT_SCREEN);
        let mut used = HashSet::new();
        for l in t.topmost_line().0..=t.bottommost_line().0 {
            let row = &t.grid()[Line(l)];
            used.extend((0..t.columns()).filter_map(|c| Some(at(&row[Column(c)])?.0)));
        }
        // The primary screen can't be seen from the alternate one. The other way around, it is empty
        self.all.retain(|id, i| used.contains(id) || (alternate && !i.alternate));
        self.limit(KEEP);
        self.sweep_at = self.bytes * 2;
    }

    fn limit(&mut self, max: usize) {
        self.bytes = self.all.values().map(|i| i.rgba.len()).sum();
        while self.bytes > max {
            let Some(oldest) = self.all.values().min_by_key(|i| i.age).map(|i| i.id) else { break };
            self.bytes -= self.all.remove(&oldest).map_or(0, |i| i.rgba.len());
        }
    }

    /// Show an image at the cursor, which ends up in the last row of it. If it is `fixed`, it goes to
    /// the top left corner instead, nothing scrolls and the cursor stays.
    pub fn show(&mut self, t: &mut Term, mut image: Image, cell: (u16, u16), fixed: bool) {
        let cell = (cell.0.max(1) as usize, cell.1.max(1) as usize);
        image.id = uuid::Uuid::new_v4().as_u64_pair().0;
        image.cell = cell;
        image.alternate = t.mode().contains(TermMode::ALT_SCREEN);
        let id = image.id;
        let start = if fixed { Column(0) } else { t.grid().cursor.point.column };
        let rows = image.height.div_ceil(cell.1);
        let cols = image.width.div_ceil(cell.0).min(t.columns() - start.0);
        // The background only matters where it shows. With one, cells wrap in a narrower window, which
        // would scatter the image
        let clear = image.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 0);
        let bg = if clear { t.grid().cursor.template.bg } else { Cell::default().bg };
        // The images underneath show through where this one has no pixels
        let mut under: Vec<(usize, usize, u64, usize, usize)> = vec![];
        for row in 0..rows {
            let line = if fixed { Line(row as i32) } else { t.grid().cursor.point.line };
            if line > t.bottommost_line() {
                break;
            }
            let last = t.last_column();
            let cells = &mut t.grid_mut()[line];
            // Don't leave half of a wide character behind
            if start.0 > 0 && cells[start].flags.contains(Flags::WIDE_CHAR_SPACER) {
                cells[start - 1] = Cell::default();
            }
            let after = start + cols;
            if after <= last && cells[after].flags.contains(Flags::WIDE_CHAR_SPACER) {
                cells[after] = Cell::default();
            }
            for col in 0..cols {
                let c = &mut cells[start + col];
                if let Some((old, x, y)) = at(c) {
                    under.push((col, row, old, x, y));
                }
                let uri = format!("{TAG}{id:x}:{col}:{row}");
                *c = Cell { bg, ..Default::default() };
                c.set_hyperlink(Some(Hyperlink::new(Some(id.to_string()), uri)));
            }
            if !fixed && row + 1 < rows {
                t.linefeed();
                // At the bottom, but outside of the lines that scroll
                if t.grid().cursor.point.line == line && at(&t.grid()[line][start]) == Some((id, 0, row)) {
                    break;
                }
            }
        }
        self.merge(&mut image, &under);
        self.insert(image);
        if self.bytes > self.sweep_at.max(SWEEP) {
            self.sweep(t);
        }
    }

    fn merge(&self, new: &mut Image, under: &[(usize, usize, u64, usize, usize)]) {
        let (cw, ch) = new.cell;
        for &(col, row, old, x, y) in under {
            let Some(old) = self.all.get(&old).filter(|o| o.cell == new.cell) else { continue };
            for dy in 0..ch {
                let (ny, oy) = (row * ch + dy, y * ch + dy);
                if ny >= new.height || oy >= old.height {
                    break;
                }
                for dx in 0..cw {
                    let (nx, ox) = (col * cw + dx, x * cw + dx);
                    if nx >= new.width || ox >= old.width {
                        break;
                    }
                    let (n, o) = ((ny * new.width + nx) * 4, (oy * old.width + ox) * 4);
                    if new.rgba[n + 3] == 0 {
                        new.rgba[n..n + 4].copy_from_slice(&old.rgba[o..o + 4]);
                    }
                }
            }
        }
    }

    /// The images to send along with a terminal that moves to another process.
    pub fn take(&mut self, t: &Term) -> Vec<Image> {
        self.sweep(t);
        self.limit(MOVE);
        let mut v: Vec<Image> = self.all.values().map(|i| (**i).clone()).collect();
        v.sort_by_key(|i| i.age);
        v
    }

    pub fn put(&mut self, images: Vec<Image>) {
        for i in images {
            // They come from another process, so don't rely on them
            if i.width > 0 && i.height > 0 && i.cell.0 > 0 && i.cell.1 > 0 && i.rgba.len() == i.width * i.height * 4 {
                self.insert(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgba = [255, 0, 0, 255];
    const LIME: Rgba = [0, 255, 0, 255];

    fn picture(s: &str) -> (usize, usize, Vec<Rgba>) {
        let i = decode(s.as_bytes()).unwrap();
        assert_eq!(i.rgba.len(), i.width * i.height * 4);
        (i.width, i.height, i.rgba.as_chunks::<4>().0.to_vec())
    }

    #[test]
    fn decodes_the_language() {
        // The top dot is @, the one below it A
        assert_eq!(picture("9q#1;2;100;0;0@#2;2;0;100;0A"), (2, 2, vec![RED, CLEAR, CLEAR, LIME]));
        assert_eq!(picture("9q#1;2;100;0;0!3@$?#2;2;0;100;0@"), (3, 1, vec![RED, LIME, RED]));
        let (w, h, p) = picture("9q#1;2;100;0;0@-@");
        assert_eq!((w, h, p[0], p[1], p[6]), (1, 7, RED, CLEAR, RED));
        // Line breaks don't matter
        assert_eq!(picture("9q#1;2;100;0;0\r\n@\n@"), (2, 1, vec![RED, RED]));
    }

    #[test]
    fn sizes_and_shapes() {
        assert_eq!(picture("9q\"1;1;4;3#1;2;100;0;0@").2.len(), 12);
        // Dots are twice as high as wide unless told otherwise
        assert_eq!(picture("q#1;2;100;0;0@"), (1, 2, vec![RED; 2]));
        assert_eq!(picture("q\"1;1#1;2;100;0;0@"), (1, 1, vec![RED]));
        assert_eq!(picture("q\"1;2#1;2;100;0;0@"), (2, 1, vec![RED; 2]));
    }

    #[test]
    fn knows_the_other_way_to_name_a_color() {
        assert_eq!([hls(120, 50, 100), hls(240, 50, 100), hls(0, 50, 100), hls(77, 100, 0)], [RED, LIME, [0, 0, 255, 255], [255; 4]]);
    }

    #[test]
    fn nonsense_does_no_harm() {
        for s in ["", "q", "1;2", "q-", "q!", "q!5", "q#", "q\"", "$q@", "q\"1;1;0;0"] {
            assert!(decode(s.as_bytes()).is_none(), "{s}");
        }
        for s in
            ["q!99999999999999~", "q\"1;1;99999999;99999999~", "q\"100;1;9999;9999~", "q\"1;100;9999;9999!9999~", "q#99999;2;999;999;999~"]
        {
            let i = decode(s.as_bytes()).unwrap();
            assert!(i.width <= MAX_SIDE && i.height <= MAX_SIDE && i.width * i.height <= MAX_PIXELS, "{s}");
        }
        assert!(decode(format!("9q{}", "!8192~-".repeat(2000)).as_bytes()).is_none());
        let mut seed = 7u64;
        for _ in 0..3000 {
            let mut next = || {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (seed >> 33) as usize
            };
            let s: Vec<u8> = (0..next() % 60).map(|_| b"0123456789;;##!!\"$--?@A~~~nz"[next() % 28]).collect();
            decode(&[b"q", &s[..]].concat());
        }
    }
}
