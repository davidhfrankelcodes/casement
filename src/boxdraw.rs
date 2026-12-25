//! Box drawing, blocks and powerline shapes, drawn as geometry so they always meet at cell edges.

/// Weight (0 none, 1 light, 2 heavy, 3 double) of each arm: left, up, right, down. From U+2500.
const ARMS: &str = "1010 2020 0101 0202 h13 h23 v13 v23 h14 h24 v14 v24 0011 0021 0012 0022 \
1001 2001 1002 2002 0110 0120 0210 0220 1100 2100 1200 2200 0111 0121 0211 0112 \
0212 0221 0122 0222 1101 2101 1201 1102 1202 2201 2102 2202 1011 2011 1021 2021 \
1012 2012 1022 2022 1110 2110 1120 2120 1210 2210 1220 2220 1111 2111 1121 2121 \
1211 1112 1212 2211 1221 2112 1122 2221 2122 2212 1222 2222 h12 h22 v12 v22 \
3030 0303 0031 0013 0033 3001 1003 3003 0130 0310 0330 3100 1300 3300 0131 0313 \
0333 3101 1303 3303 3031 1013 3033 3130 1310 3330 3131 1313 3333 a a a a \
d d d 1000 0100 0010 0001 2000 0200 0020 0002 1020 0102 2010 0201";

pub enum Prim {
    /// x0, y0, x1, y1 in cell pixels, and coverage.
    Rect(f32, f32, f32, f32, f32),
    Tri([(f32, f32); 3]),
    /// A stroked path and its width.
    Line(Vec<(f32, f32)>, f32),
}

pub fn is_builtin(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{259F}' | '\u{E0B0}'..='\u{E0B3}')
}

/// Shapes for `c` in a `w` by `h` pixel cell. `lw` is the light line width.
pub fn shapes(c: char, w: f32, h: f32, lw: f32) -> Vec<Prim> {
    use Prim::*;
    let u = c as u32;
    let mut out = vec![];
    // Center lines snapped to whole pixels
    let (cx, cy) = (((w - lw) / 2.0).floor() + lw / 2.0, ((h - lw) / 2.0).floor() + lw / 2.0);
    match u {
        0x2500..=0x257F => {
            let spec = ARMS.split_whitespace().nth((u - 0x2500) as usize).unwrap();
            let b = spec.as_bytes();
            match b[0] {
                b'h' | b'v' => {
                    let t = lw * (b[1] - b'0') as f32;
                    let n = (b[2] - b'0') as f32;
                    let len = if b[0] == b'h' { w } else { h };
                    let gap = (len / n / 3.0).round().max(1.0);
                    for i in 0..n as i32 {
                        let a = (len * i as f32 / n).round() + (gap / 2.0).floor();
                        let z = (len * (i + 1) as f32 / n).round() - (gap / 2.0).ceil();
                        out.push(if b[0] == b'h' {
                            Rect(a, cy - t / 2.0, z, cy + t / 2.0, 1.0)
                        } else {
                            Rect(cx - t / 2.0, a, cx + t / 2.0, z, 1.0)
                        });
                    }
                }
                b'a' => {
                    let (hx, vy) = [(w, h), (0.0, h), (0.0, 0.0), (w, 0.0)][(u - 0x256D) as usize];
                    let r = (w.min(h) / 2.0).floor();
                    let (sx, sy) = ((hx - cx).signum(), (vy - cy).signum());
                    let mut pts = vec![(hx, cy)];
                    for i in 0..=8 {
                        let a = std::f32::consts::FRAC_PI_2 * i as f32 / 8.0;
                        pts.push((cx + sx * r * (1.0 - a.sin()), cy + sy * r * (1.0 - a.cos())));
                    }
                    pts.push((cx, vy));
                    out.push(Line(pts, lw));
                }
                b'd' => {
                    if u != 0x2572 {
                        out.push(Line(vec![(0.0, h), (w, 0.0)], lw));
                    }
                    if u != 0x2571 {
                        out.push(Line(vec![(0.0, 0.0), (w, h)], lw));
                    }
                }
                _ => arms(&mut out, [b[0] - b'0', b[1] - b'0', b[2] - b'0', b[3] - b'0'], w, h, cx, cy, lw),
            }
        }
        0x2580 => out.push(Rect(0.0, 0.0, w, (h / 2.0).round(), 1.0)),
        0x2581..=0x2588 => out.push(Rect(0.0, h - (h * (u - 0x2580) as f32 / 8.0).round(), w, h, 1.0)),
        0x2589..=0x258F => out.push(Rect(0.0, 0.0, (w * (0x2590 - u) as f32 / 8.0).round().max(1.0), h, 1.0)),
        0x2590 => out.push(Rect((w / 2.0).round(), 0.0, w, h, 1.0)),
        0x2591..=0x2593 => out.push(Rect(0.0, 0.0, w, h, (u - 0x2590) as f32 * 0.25)),
        0x2594 => out.push(Rect(0.0, 0.0, w, (h / 8.0).round().max(1.0), 1.0)),
        0x2595 => out.push(Rect(w - (w / 8.0).round().max(1.0), 0.0, w, h, 1.0)),
        0x2596..=0x259F => {
            // Bits: upper left, upper right, lower left, lower right
            let bits = [0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111][(u - 0x2596) as usize];
            let (mx, my) = ((w / 2.0).round(), (h / 2.0).round());
            for (bit, r) in [(8, (0.0, 0.0, mx, my)), (4, (mx, 0.0, w, my)), (2, (0.0, my, mx, h)), (1, (mx, my, w, h))] {
                if bits & bit != 0 {
                    out.push(Rect(r.0, r.1, r.2, r.3, 1.0));
                }
            }
        }
        0xE0B0 => out.push(Tri([(0.0, 0.0), (w, h / 2.0), (0.0, h)])),
        0xE0B1 => out.push(Line(vec![(0.0, 0.0), (w, h / 2.0), (0.0, h)], lw)),
        0xE0B2 => out.push(Tri([(w, 0.0), (0.0, h / 2.0), (w, h)])),
        0xE0B3 => out.push(Line(vec![(w, 0.0), (0.0, h / 2.0), (w, h)], lw)),
        _ => {}
    }
    out
}

fn arms(out: &mut Vec<Prim>, arm: [u8; 4], w: f32, h: f32, cx: f32, cy: f32, lw: f32) {
    let g = (lw * 1.5).ceil().max(2.0);
    for i in 0..4 {
        let s = arm[i];
        if s == 0 {
            continue;
        }
        let horizontal = i % 2 == 0;
        // Walk outward along the arm: `dir` is +1 for right and down.
        let dir = if i >= 2 { 1.0 } else { -1.0 };
        let (c, cross, len) = if horizontal { (cx, cy, w) } else { (cy, cx, h) };
        let edge = if dir > 0.0 { len } else { 0.0 };
        let opposite = arm[(i + 2) % 4];
        // Perpendicular arms on the negative and positive side
        let sides = if horizontal { [arm[1], arm[3]] } else { [arm[0], arm[2]] };
        let mut rail = |offset: f32, t: f32, start: f32| {
            let (a, b) = (c + dir * start, edge);
            let (a, b) = (a.min(b), a.max(b));
            let (p, q) = (cross + offset - t / 2.0, cross + offset + t / 2.0);
            out.push(if horizontal { Prim::Rect(a, p, b, q, 1.0) } else { Prim::Rect(p, a, q, b, 1.0) });
        };
        if s == 3 {
            for (side, off) in [(0, -g), (1, g)] {
                let (near, far) = (sides[side], sides[1 - side]);
                let start = match (near, far) {
                    (3, _) => g - lw / 2.0,
                    (0, 3) => -g - lw / 2.0,
                    _ => -lw / 2.0,
                };
                rail(off, lw, start);
            }
        } else {
            let t = lw * s as f32;
            let start = match (sides, opposite) {
                ([3, 3], 0) => g - lw / 2.0,
                ([3, 0] | [0, 3], 0) => -g - lw / 2.0,
                ([a, b], _) => -(a.max(b).clamp(1, 2) as f32 * lw) / 2.0,
            };
            rail(0.0, t, start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paint a glyph into a character grid and say which edges it touches.
    fn edges(c: char) -> [bool; 4] {
        let (w, h) = (10.0, 20.0);
        let mut e = [false; 4];
        for p in shapes(c, w, h, 1.0) {
            let pts: Vec<(f32, f32)> = match p {
                Prim::Rect(a, b, c, d, _) => {
                    assert!(a >= 0.0 && b >= 0.0 && c <= w && d <= h && a < c && b < d, "{a} {b} {c} {d}");
                    vec![(a, b), (c, d)]
                }
                Prim::Tri(t) => t.to_vec(),
                Prim::Line(l, _) => l,
            };
            for (x, y) in pts {
                e[0] |= x <= 0.0;
                e[1] |= y <= 0.0;
                e[2] |= x >= w;
                e[3] |= y >= h;
            }
        }
        e
    }

    #[test]
    fn table_is_complete_and_arms_reach_their_edges() {
        assert_eq!(ARMS.split_whitespace().count(), 128);
        for (c, e) in [
            ('─', [1, 0, 1, 0]),
            ('│', [0, 1, 0, 1]),
            ('┌', [0, 0, 1, 1]),
            ('┘', [1, 1, 0, 0]),
            ('┼', [1, 1, 1, 1]),
            ('╔', [0, 0, 1, 1]),
            ('╝', [1, 1, 0, 0]),
            ('╠', [0, 1, 1, 1]),
            ('╬', [1, 1, 1, 1]),
            ('╭', [0, 0, 1, 1]),
            ('╯', [1, 1, 0, 0]),
            ('╿', [0, 1, 0, 1]),
            ('╳', [1, 1, 1, 1]),
            ('█', [1, 1, 1, 1]),
            ('▖', [1, 0, 0, 1]),
        ] {
            assert_eq!(edges(c), e.map(|v| v == 1), "{c}");
        }
        for u in 0x2500..=0x259F {
            assert!(!shapes(char::from_u32(u).unwrap(), 9.0, 19.0, 1.0).is_empty(), "{u:x}");
        }
    }
}
