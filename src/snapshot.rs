//! A copy of a terminal's screen and history that can be sent to another process.

use crate::session::Term;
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
    kitty: u8,
}

impl Screen {
    fn take(t: &Term) -> Self {
        let g = t.grid();
        let blank = Cell::default();
        let mut lines = vec![];
        for l in t.topmost_line().0..=t.bottommost_line().0 {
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
        let kitty = KITTY.iter().enumerate().filter(|(_, m)| t.mode().contains(**m)).map(|(i, _)| 1 << i).sum();
        Screen { history: t.history_size(), lines, pen: Pen::take(&g.cursor), saved: Pen::take(&g.saved_cursor), kitty }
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
        if self.kitty != 0 {
            feed(t, &format!("\x1b[>{}u", self.kitty));
        }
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
            let s = Screen::take(t);
            t.swap_alt();
            s
        });
        Snapshot { cols: t.columns(), rows: t.screen_lines(), primary: Screen::take(t), alternate, mode: mode.bits(), colors, cursor }
    }

    /// Fill in a new terminal of the same size.
    pub fn restore(&self, t: &mut Term) {
        self.primary.restore(t);
        if let Some(a) = &self.alternate {
            t.swap_alt();
            a.restore(t);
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
