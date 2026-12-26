//! A copy of a terminal's screen and history that can be sent to another process.

use crate::session::Term;
use crate::sixel;
use alacritty_terminal::grid::{Cursor, Dimensions};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::color::COUNT;
use alacritty_terminal::vte::ansi::{CharsetIndex, CursorShape, CursorStyle, Handler, Processor, Rgb, StandardCharset, StdSyncHandler};
use serde::{Deserialize, Serialize};

const CHARSETS: [CharsetIndex; 4] = [CharsetIndex::G0, CharsetIndex::G1, CharsetIndex::G2, CharsetIndex::G3];
const SHAPES: [CursorShape; 3] = [CursorShape::Block, CursorShape::Underline, CursorShape::Beam];

/// Private modes and their numbers.
const MODES: &[(TermMode, u16)] = &[
    (TermMode::APP_CURSOR, 1),
    (TermMode::ORIGIN, 6),
    (TermMode::LINE_WRAP, 7),
    (TermMode::SHOW_CURSOR, 25),
    (TermMode::MOUSE_REPORT_CLICK, 1000),
    (TermMode::MOUSE_DRAG, 1002),
    (TermMode::MOUSE_MOTION, 1003),
    (TermMode::FOCUS_IN_OUT, 1004),
    (TermMode::UTF8_MOUSE, 1005),
    (TermMode::SGR_MOUSE, 1006),
    (TermMode::ALTERNATE_SCROLL, 1007),
    (TermMode::URGENCY_HINTS, 1042),
    (TermMode::BRACKETED_PASTE, 2004),
];

const KITTY: &[TermMode] = &[
    TermMode::DISAMBIGUATE_ESC_CODES,
    TermMode::REPORT_EVENT_TYPES,
    TermMode::REPORT_ALTERNATE_KEYS,
    TermMode::REPORT_ALL_KEYS_AS_ESC,
    TermMode::REPORT_ASSOCIATED_TEXT,
];

/// Neighboring cells that differ only in their character.
#[derive(Serialize, Deserialize)]
struct Run {
    look: Cell,
    text: String,
}

#[derive(Serialize, Deserialize)]
struct Pen {
    line: i32,
    column: usize,
    look: Cell,
    wrap_next: bool,
    line_drawing: [bool; 4],
}

impl Pen {
    fn take(c: &Cursor<Cell>) -> Self {
        Pen {
            line: c.point.line.0,
            column: c.point.column.0,
            look: c.template.clone(),
            wrap_next: c.input_needs_wrap,
            line_drawing: CHARSETS.map(|i| c.charsets[i] != StandardCharset::Ascii),
        }
    }

    fn cursor(&self) -> Cursor<Cell> {
        let mut c = Cursor {
            point: Point::new(Line(self.line), Column(self.column)),
            template: self.look.clone(),
            input_needs_wrap: self.wrap_next,
            ..Default::default()
        };
        for (i, special) in CHARSETS.into_iter().zip(self.line_drawing) {
            if special {
                c.charsets[i] = StandardCharset::SpecialCharacterAndLineDrawing;
            }
        }
        c
    }
}

#[derive(Serialize, Deserialize)]
struct Screen {
    history: usize,
    lines: Vec<Vec<Run>>,
    pen: Pen,
    saved: Pen,
    /// The keyboard mode in use. Only kept because saved text files have it.
    kitty: u8,
}

impl Screen {
    fn take(t: &Term, max_history: usize) -> Self {
        let g = t.grid();
        let history = t.history_size().min(max_history);
        let blank = Cell::default();
        let mut lines = vec![];
        for l in -(history as i32)..=t.bottommost_line().0 {
            let row = &g[Line(l)];
            let end = (0..t.columns()).rev().find(|c| row[Column(*c)] != blank).map_or(0, |c| c + 1);
            let mut runs: Vec<Run> = vec![];
            for c in 0..end {
                let cell = &row[Column(c)];
                match runs.last_mut() {
                    Some(r) if r.look.fg == cell.fg && r.look.bg == cell.bg && r.look.flags == cell.flags && r.look.extra == cell.extra => {
                        r.text.push(cell.c)
                    }
                    _ => runs.push(Run { look: Cell { c: ' ', ..cell.clone() }, text: cell.c.into() }),
                }
            }
            lines.push(runs);
        }
        Screen { history, lines, pen: Pen::take(&g.cursor), saved: Pen::take(&g.saved_cursor), kitty: keyboard(t) }
    }

    fn restore(&self, t: &mut Term) {
        let rows = t.screen_lines();
        let mut left = self.history;
        while left > 0 {
            let n = left.min(rows);
            t.grid_mut().scroll_up(&(Line(0)..Line(rows as i32)), n);
            left -= n;
        }
        // The profile may allow less history here
        let skip = self.history - t.history_size().min(self.history);
        let (top, cols) = (t.topmost_line().0, t.columns());
        for (i, runs) in self.lines.iter().skip(skip).take(t.total_lines()).enumerate() {
            let row = &mut t.grid_mut()[Line(top + i as i32)];
            let cells = runs.iter().flat_map(|r| r.text.chars().map(|c| Cell { c, ..r.look.clone() }));
            for (c, cell) in cells.take(cols).enumerate() {
                row[Column(c)] = cell;
            }
        }
        t.grid_mut().cursor = self.pen.cursor();
        t.grid_mut().saved_cursor = self.saved.cursor();
    }
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub cols: usize,
    pub rows: usize,
    primary: Screen,
    alternate: Option<Screen>,
    mode: u32,
    colors: Vec<(u16, [u8; 3])>,
    cursor: Option<(u8, bool)>,
    /// Keyboard modes that programs have stacked up on the primary and alternate screen, oldest first.
    keyboard: [Vec<u8>; 2],
}

/// What was printed in a terminal, to be shown again above a new program.
#[derive(Serialize, Deserialize)]
pub struct Text {
    pub cols: usize,
    pub rows: usize,
    screen: Screen,
}

impl Text {
    /// Unlike taking a `Snapshot`, this leaves the terminal as it was.
    pub fn take(t: &mut Term, max_history: usize) -> Self {
        let mut screen = if t.mode().contains(TermMode::ALT_SCREEN) {
            // Only the screen in front can be read, and swapping wipes the alternate one
            let (front, selection) = (t.grid().clone(), t.selection.take());
            t.swap_alt();
            let s = Screen::take(t, max_history);
            t.swap_alt();
            *t.grid_mut() = front;
            t.selection = selection;
            s
        } else {
            Screen::take(t, max_history)
        };
        // The images aren't saved, so neither is the space they took up at the end of lines
        for line in &mut screen.lines {
            for r in line.iter_mut().filter(|r| sixel::at(&r.look).is_some()) {
                r.look.set_hyperlink(None);
            }
            let used = line.iter().rposition(|r| r.look != Cell::default() || !r.text.trim_matches(' ').is_empty());
            line.truncate(used.map_or(0, |i| i + 1));
        }
        Text { cols: t.columns(), rows: t.screen_lines(), screen }
    }

    pub fn is_empty(&self) -> bool {
        self.screen.lines.iter().all(Vec::is_empty)
    }

    /// Fill in a new terminal of the same size, leaving the cursor on the last line in use.
    pub fn restore(&self, t: &mut Term) {
        self.screen.restore(t);
        let used = self.screen.lines.iter().rposition(|l| !l.is_empty()).map_or(0, |i| i as i32 - self.screen.history as i32);
        let line = used.max(self.screen.pen.line).clamp(0, t.bottommost_line().0);
        t.grid_mut().cursor = Cursor { point: Point::new(Line(line), Column(0)), ..Default::default() };
        t.grid_mut().saved_cursor = Default::default();
    }
}

fn keyboard(t: &Term) -> u8 {
    KITTY.iter().enumerate().filter(|(_, m)| t.mode().contains(**m)).map(|(i, _)| 1 << i).sum()
}

/// The stack of keyboard modes. It can only be read by taking it apart.
fn unstack(t: &mut Term) -> Vec<u8> {
    let mut all = vec![];
    for _ in 0..32 {
        all.push(keyboard(t));
        feed(t, "\x1b[<u");
    }
    all.truncate(all.iter().rposition(|k| *k != 0).map_or(0, |i| i + 1));
    all.reverse();
    all
}

fn feed(t: &mut Term, s: &str) {
    Processor::<StdSyncHandler>::new().advance(t, s.as_bytes());
}

impl Snapshot {
    /// This leaves the terminal showing its primary screen, so it is only for ones about to go away.
    pub fn take(t: &mut Term) -> Self {
        let mode = *t.mode();
        let style = t.cursor_style();
        let cursor = SHAPES.iter().position(|s| *s == style.shape).map(|i| (i as u8, style.blinking));
        let colors = (0..COUNT).filter_map(|i| t.colors()[i].map(|c| (i as u16, [c.r, c.g, c.b]))).collect();
        let alternate = mode.contains(TermMode::ALT_SCREEN).then(|| {
            let s = (Screen::take(t, usize::MAX), unstack(t));
            t.swap_alt();
            s
        });
        let (alternate, on_alternate) = alternate.map_or((None, vec![]), |(s, k)| (Some(s), k));
        Snapshot {
            cols: t.columns(),
            rows: t.screen_lines(),
            primary: Screen::take(t, usize::MAX),
            alternate,
            mode: mode.bits(),
            colors,
            cursor,
            keyboard: [unstack(t), on_alternate],
        }
    }

    /// Fill in a new terminal of the same size.
    pub fn restore(&self, t: &mut Term) {
        for (s, modes) in [Some(&self.primary), self.alternate.as_ref()].into_iter().zip(&self.keyboard) {
            let Some(s) = s else { continue };
            if !std::ptr::eq(s, &self.primary) {
                t.swap_alt();
            }
            s.restore(t);
            for m in modes {
                feed(t, &format!("\x1b[>{m}u"));
            }
        }
        let mode = TermMode::from_bits_truncate(self.mode);
        let on = |m| if mode.contains(m) { 'h' } else { 'l' };
        let mut s: String = MODES.iter().map(|(m, n)| format!("\x1b[?{n}{}", on(*m))).collect();
        s += &format!("\x1b[4{}\x1b[20{}", on(TermMode::INSERT), on(TermMode::LINE_FEED_NEW_LINE));
        s += if mode.contains(TermMode::APP_KEYPAD) { "\x1b=" } else { "\x1b>" };
        feed(t, &s);
        // Changing modes may have moved the cursor
        t.grid_mut().cursor = self.alternate.as_ref().unwrap_or(&self.primary).pen.cursor();
        for (i, [r, g, b]) in &self.colors {
            t.set_color(*i as usize, Rgb { r: *r, g: *g, b: *b });
        }
        if let Some((shape, blinking)) = self.cursor {
            t.set_cursor_style(Some(CursorStyle { shape: SHAPES[(shape as usize).min(2)], blinking }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{GridSize, Session};
    use crate::settings::Settings;
    use crate::ui_tests::BITS;

    type Look = (Vec<Cell>, usize, Point, Cell, bool, TermMode);

    fn look(s: &Session) -> Look {
        let t = s.term.lock();
        let g = t.grid();
        let cells = (t.topmost_line().0..=t.bottommost_line().0).flat_map(|l| (0..t.columns()).map(move |c| g[Line(l)][Column(c)].clone()));
        (cells.collect(), t.history_size(), g.cursor.point, g.cursor.template.clone(), g.cursor.input_needs_wrap, *t.mode())
    }

    #[track_caller]
    fn same(a: &Session, b: &Session, what: &str) {
        let (x, y) = (look(a), look(b));
        assert_eq!((x.1, x.2, x.4, x.5), (y.1, y.2, y.4, y.5), "{what}");
        assert_eq!(x.3, y.3, "{what}");
        for (i, (p, q)) in x.0.iter().zip(&y.0).enumerate() {
            let cols = a.size.cols;
            assert_eq!(p, q, "line {}, column {} {what}", i as i32 / cols as i32 - x.1 as i32, i % cols);
        }
    }

    #[test]
    fn a_moved_screen_is_the_same_and_stays_so() {
        let p = Settings::from_text("/x".into(), r#"{ "profiles": { "defaults": { "historySize": 40 } } }"#.into()).profiles[0].clone();
        let size = GridSize { cols: 23, rows: 9 };
        let new = || Session::blank(&p, " ", size, (8, 16), &Default::default()).0;
        let mut seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(9);
        let mut rnd = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % n as u64) as usize
        };
        for _ in 0..400 {
            // Links without an id get a number, which differs between terminals
            let mut some = || (0..rnd(80)).map(|_| BITS[rnd(BITS.len())]).collect::<String>().replace("]8;;h", "]8;id=x;h");
            let (first, second) = (some(), some());
            let (a, b, moved, reopened) = (new(), new(), new(), new());
            a.print(&first);
            b.print(&first);
            // What is saved comes back as it was
            let text = Text::take(&mut a.term.lock(), usize::MAX);
            text.restore(&mut reopened.term.lock());
            same(&a, &b, &format!("after saving {first:?}"));
            if !a.term.lock().mode().contains(TermMode::ALT_SCREEN) {
                let (x, y) = (look(&a), look(&reopened));
                assert!(x.0 == y.0 && x.1 == y.1, "reopened after {first:?}");
            }
            let snap = Snapshot::take(&mut a.term.lock());
            snap.restore(&mut moved.term.lock());
            same(&b, &moved, &format!("after moving {first:?}"));
            // Scrolling regions stay behind, so start without one. So do keyboard modes left on an
            // alternate screen that isn't in use, which no program relies on.
            let second = if snap.alternate.is_none() && first.contains("1049h") { second.replace("\x1b[?1049h", "") } else { second };
            for s in [&b, &moved] {
                s.print("\x1b[r");
                s.print(&second);
            }
            same(&b, &moved, &format!("after moving {first:?} and then {second:?}"));
        }
    }
}
