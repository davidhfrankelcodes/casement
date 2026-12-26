//! A terminal pane: a session plus everything about viewing and touching it.

use crate::clip;
use crate::input::{self, KeyEv};
use crate::session::{self, Fds, GridSize, Mark, Outcome, Saved, Session, Term, TermEvent, is_private_uri};
use crate::settings::{Profile, ScrollbarState, Settings, Stretch, expand};
use crate::text::{Draw, Engine, Look};
use crate::tree::PaneId;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{RegexIter, RegexSearch};
use eframe::egui::{self, Color32, CursorIcon, Event, Modifiers, PointerButton, Pos2, Rect, Sense, Ui, pos2, vec2};
use std::collections::HashMap;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use winit::keyboard::{Key, NamedKey};

pub struct Search {
    pub query: String,
    pub case: bool,
    pub regex: bool,
    pub matches: Vec<(Point, Point)>,
    pub current: usize,
    pub error: bool,
    pub focus: bool,
    done: Option<(String, bool, bool, u64)>,
    at: Instant,
}

struct MarkMode {
    anchor: Point,
    head: Point,
}

/// Things a pane asks the window to do.
pub enum PaneEvent {
    Focus,
    Paste(String),
    Zoom(f32),
}

pub struct Pane {
    pub id: PaneId,
    pub profile: Profile,
    pub session: Session,
    pub zoom: f32,
    pub opacity: Option<f32>,
    pub effects: bool,
    pub read_only: bool,
    pub app_title: Option<String>,
    pub search: Option<Search>,
    pub block_mode: bool,
    pub bell: Option<Instant>,
    mark: Option<MarkMode>,
    clicks: (u8, Instant, Point),
    selecting: bool,
    dragging_bar: Option<f32>,
    /// The button that is down, and whether the program was told.
    held: Option<(PointerButton, bool)>,
    last_cell: Point,
    wheel: f32,
    /// Wheel movement with ctrl held, in notches.
    notches: f32,
    /// Whether the program was last told that it has focus.
    has_focus: bool,
    link: Option<(Point, Point, String)>,
    marks: (u64, Instant, Vec<Mark>),
    look: Option<Look>,
    typed: Instant,
    pub rect: Rect,
    pub menu_at: Option<Pos2>,
}

/// The parts of a pane that move with it to another window.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct State {
    session: session::State,
    zoom: f32,
    opacity: Option<f32>,
    effects: bool,
    read_only: bool,
    app_title: Option<String>,
}

pub struct ViewEnv<'a> {
    pub engine: &'a mut Engine,
    pub settings: &'a Settings,
    pub images: &'a mut HashMap<String, Option<egui::TextureHandle>>,
    pub dark: bool,
    pub focused: bool,
    pub interactive: bool,
}

pub fn scroll_mode(t: &Term) -> TermMode {
    *t.mode()
}

impl Pane {
    pub fn new(
        id: PaneId,
        profile: Profile,
        s: &Settings,
        size: GridSize,
        cwd: Option<&str>,
        saved: Option<Saved>,
        ctx: &egui::Context,
    ) -> Self {
        let session = Session::spawn(&profile, &s.globals.word_delimiters, size, (8, 16), cwd, saved, ctx);
        Self::with_session(id, profile, session)
    }

    /// Everything needed to carry on with this pane in another window. On failure it is unchanged.
    pub fn detach(mut self) -> Result<(State, Option<Fds>), (Box<Self>, String)> {
        for e in self.session.shared.events.lock().unwrap().iter() {
            if let TermEvent::Title(t) = e {
                self.app_title = t.clone();
            }
        }
        let Pane { id, profile, session, zoom, opacity, effects, read_only, app_title, .. } = self;
        match session.detach() {
            Ok((session, fds)) => Ok((State { session, zoom, opacity, effects, read_only, app_title }, fds)),
            Err((session, e)) => {
                let p = Pane { zoom, opacity, effects, read_only, app_title, ..Self::with_session(id, profile, *session) };
                Err((Box::new(p), e))
            }
        }
    }

    pub fn attach(id: PaneId, profile: Profile, s: &Settings, state: State, fds: Option<Fds>, ctx: &egui::Context) -> Self {
        let session = Session::attach(&profile, &s.globals.word_delimiters, state.session, fds, (8, 16), ctx);
        let State { zoom, opacity, effects, read_only, app_title, .. } = state;
        Pane { zoom, opacity, effects, read_only, app_title, ..Self::with_session(id, profile, session) }
    }

    fn with_session(id: PaneId, profile: Profile, session: Session) -> Self {
        let now = Instant::now();
        let mut p = Pane {
            id,
            profile,
            session,
            zoom: 1.0,
            opacity: None,
            effects: false,
            read_only: false,
            app_title: None,
            search: None,
            block_mode: false,
            bell: None,
            mark: None,
            clicks: (0, now, Point::default()),
            selecting: false,
            dragging_bar: None,
            held: None,
            last_cell: Point::default(),
            wheel: 0.0,
            notches: 0.0,
            has_focus: false,
            link: None,
            marks: (0, now, vec![]),
            look: None,
            typed: now,
            rect: Rect::NOTHING,
            menu_at: None,
        };
        p.effects = p.profile.retro_terminal_effect;
        p
    }

    pub fn restart(&mut self, s: &Settings, ctx: &egui::Context) {
        let cwd = self.session.cwd();
        self.session = Session::spawn(&self.profile, &s.globals.word_delimiters, self.session.size, (8, 16), cwd.as_deref(), None, ctx);
        self.look = None;
        self.app_title = None;
        // These are about what was there before
        (self.mark, self.held, self.selecting) = (None, None, false);
        self.marks = (0, Instant::now(), vec![]);
        if let Some(s) = &mut self.search {
            s.done = None;
        }
    }

    pub fn set_profile(&mut self, p: Profile, s: &Settings) {
        if p.retro_terminal_effect != self.profile.retro_terminal_effect {
            self.effects = p.retro_terminal_effect;
        }
        self.profile = p;
        self.session.apply_config(&self.profile, &s.globals.word_delimiters);
        self.look = None;
    }

    pub fn title(&self) -> String {
        let fixed = self.profile.tab_title.clone().filter(|t| !t.is_empty());
        if self.profile.suppress_application_title {
            return fixed.unwrap_or_else(|| self.profile.name.clone());
        }
        self.app_title.clone().filter(|t| !t.is_empty()).or(fixed).unwrap_or_else(|| self.profile.name.clone())
    }

    pub fn opacity(&self) -> f32 {
        self.opacity.unwrap_or(self.profile.opacity).clamp(0.0, 100.0) / 100.0
    }

    pub fn background(&self, s: &Settings, dark: bool) -> Color32 {
        crate::text::rgb32(Look::for_profile(&self.profile, s, dark).bg)
    }

    // ---- Selection and clipboard ----

    pub fn has_selection(&self) -> bool {
        self.session.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty())
    }

    pub fn clear_selection(&mut self) {
        self.session.term.lock().selection = None;
        self.mark = None;
    }

    pub fn selected_text(&self) -> Option<String> {
        self.session.term.lock().selection_to_string().filter(|s| !s.is_empty())
    }

    /// Copy the selection. False if there was nothing to copy.
    pub fn copy(&mut self, ctx: &egui::Context, s: &Settings, single_line: bool, dismiss: bool) -> bool {
        let Some(mut text) = self.selected_text() else { return false };
        if !s.globals.trim_block_selection {
            // Lines come out trimmed; give rectangles their full width back
            let t = self.session.term.lock();
            if let Some(r) = t.selection.as_ref().and_then(|s| s.to_range(&t)).filter(|r| r.is_block) {
                let width = r.end.column.0 - r.start.column.0 + 1;
                text = text.lines().map(|l| format!("{l:<width$}")).collect::<Vec<_>>().join("\n");
            }
        }
        if single_line {
            text = text.lines().map(str::trim_end).collect::<Vec<_>>().join("");
        }
        let html = match &s.globals.copy_formatting {
            serde_json::Value::Bool(b) => *b,
            serde_json::Value::String(f) => f == "all" || f == "html",
            serde_json::Value::Array(a) => a.iter().any(|f| f == "html"),
            _ => false,
        };
        let html = (html && !single_line)
            .then(|| self.look.as_ref().and_then(|l| l.html(&self.session.term.lock(), &self.profile.font)))
            .flatten();
        clip::set(ctx, text, html);
        if dismiss {
            self.clear_selection();
        }
        true
    }

    pub fn select_all(&mut self) {
        let mut t = self.session.term.lock();
        let (a, b) = (Point::new(t.topmost_line(), Column(0)), Point::new(t.bottommost_line(), t.last_column()));
        let mut s = Selection::new(SelectionType::Simple, a, Side::Left);
        s.update(b, Side::Right);
        t.selection = Some(s);
    }

    fn select_span(&mut self, span: (Point, Point)) {
        let mut t = self.session.term.lock();
        let mut s = Selection::new(SelectionType::Simple, span.0, Side::Left);
        s.update(span.1, Side::Right);
        t.selection = Some(s);
        t.scroll_to_point(span.0);
    }

    pub fn toggle_mark_mode(&mut self) {
        if self.mark.take().is_some() {
            self.clear_selection();
            return;
        }
        let p = {
            let t = self.session.term.lock();
            t.grid().cursor.point
        };
        self.mark = Some(MarkMode { anchor: p, head: p });
        self.show_mark();
    }

    pub fn switch_endpoint(&mut self) {
        if let Some(m) = &mut self.mark {
            std::mem::swap(&mut m.anchor, &mut m.head);
        }
    }

    fn show_mark(&mut self) {
        let Some(m) = &self.mark else { return };
        let mut t = self.session.term.lock();
        let ty = if self.block_mode { SelectionType::Block } else { SelectionType::Simple };
        let (a, h) = (m.anchor, m.head);
        let (sa, sh) = if h < a { (Side::Right, Side::Left) } else { (Side::Left, Side::Right) };
        let mut s = Selection::new(ty, a, sa);
        s.update(h, sh);
        t.selection = Some(s);
        t.scroll_to_point(h);
    }

    /// Move the keyboard selection. True if the key was used.
    fn mark_key(&mut self, k: &KeyEv) -> bool {
        let Key::Named(n) = &k.key else { return false };
        let Some(m) = &mut self.mark else { return false };
        let t = self.session.term.lock();
        let (mut p, last) = (m.head, t.last_column());
        let page = t.screen_lines() as i32;
        match n {
            NamedKey::Escape => {
                drop(t);
                self.clear_selection();
                return true;
            }
            NamedKey::ArrowLeft if k.mods.ctrl => p = t.semantic_search_left(p.sub(&*t, Boundary::Grid, 1)),
            NamedKey::ArrowRight if k.mods.ctrl => p = t.semantic_search_right(p.add(&*t, Boundary::Grid, 1)),
            NamedKey::ArrowLeft => p = p.sub(&*t, Boundary::Grid, 1),
            NamedKey::ArrowRight => p = p.add(&*t, Boundary::Grid, 1),
            NamedKey::ArrowUp => p.line -= 1,
            NamedKey::ArrowDown => p.line += 1,
            NamedKey::PageUp => p.line -= page,
            NamedKey::PageDown => p.line += page,
            NamedKey::Home if k.mods.ctrl => p = Point::new(t.topmost_line(), Column(0)),
            NamedKey::End if k.mods.ctrl => p = Point::new(t.bottommost_line(), last),
            NamedKey::Home => p.column = Column(0),
            NamedKey::End => p.column = last,
            _ => return false,
        }
        p.line = p.line.clamp(t.topmost_line(), t.bottommost_line());
        // The pane may have become narrower
        p.column = p.column.min(last);
        drop(t);
        m.head = p;
        if !k.mods.shift {
            m.anchor = p;
        }
        self.show_mark();
        true
    }

    // ---- Input ----

    pub fn send(&mut self, bytes: Vec<u8>) {
        if self.read_only || self.session.exited {
            return;
        }
        if self.profile.snap_on_input {
            let mut t = self.session.term.lock();
            if t.grid().display_offset() != 0 {
                t.scroll_display(Scroll::Bottom);
            }
        }
        self.typed = Instant::now();
        self.session.write(bytes);
    }

    /// Tell the program when it gains or loses focus, if it wants to know.
    pub fn set_focus(&mut self, on: bool) {
        if on != self.has_focus {
            self.has_focus = on;
            if self.session.term.lock().mode().contains(TermMode::FOCUS_IN_OUT) {
                self.session.write(if on { "\x1b[I" } else { "\x1b[O" });
            }
        }
    }

    pub fn key(&mut self, k: &KeyEv) {
        if self.mark.is_some() && k.pressed && self.mark_key(k) {
            return;
        }
        let mode = scroll_mode(&self.session.term.lock());
        let Some(bytes) = input::encode(k, mode) else { return };
        // These say nothing by themselves, and ctrl may be on its way to copying the selection
        if !k.pressed || k.is_modifier() {
            if !self.read_only {
                self.session.write(bytes);
            }
            return;
        }
        // Output may have removed the selection, which doesn't end mark mode
        if self.mark.is_some() || self.has_selection() {
            self.clear_selection();
        }
        if k.key == Key::Named(NamedKey::Enter) && self.profile.auto_mark_prompts {
            self.session.auto_mark();
        }
        self.send(bytes);
    }

    pub fn paste(&mut self, text: &str, s: &Settings) {
        let mut t = text.replace("\r\n", "\r").replace('\n', "\r");
        if s.globals.trim_paste {
            t.truncate(t.trim_end().len());
        }
        // No control characters: a paste must not be able to act as key presses or end bracketing early
        t.retain(|c| c == '\r' || c == '\t' || !c.is_control());
        if self.session.term.lock().mode().contains(TermMode::BRACKETED_PASTE) {
            t = format!("\x1b[200~{t}\x1b[201~");
        }
        self.send(t.into_bytes());
    }

    pub fn bracketed(&self) -> bool {
        self.session.term.lock().mode().contains(TermMode::BRACKETED_PASTE)
    }

    pub fn scroll(&mut self, s: Scroll) {
        self.session.term.lock().scroll_display(s);
    }

    pub fn clear(&mut self, what: &str) {
        self.clear_selection();
        if what != "screen" {
            self.session.term.lock().grid_mut().clear_history();
        }
        if what != "scrollback" {
            // Keep the line being edited, and tell the shell nothing: this is what WT does.
            let mut t = self.session.term.lock();
            let row = t.grid().cursor.point.line;
            if row.0 > 0 {
                let lines = t.screen_lines() as i32;
                for l in 0..lines {
                    let from = Line(l + row.0);
                    for c in 0..t.columns() {
                        let cell = if from.0 < lines { t.grid()[from][Column(c)].clone() } else { Default::default() };
                        t.grid_mut()[Line(l)][Column(c)] = cell;
                    }
                }
                t.grid_mut().cursor.point.line = Line(0);
            }
        }
        self.session.shared.generation.fetch_add(1, Relaxed);
    }

    // ---- Marks ----

    pub fn scroll_to_mark(&mut self, dir: &str) {
        let mut t = self.session.term.lock();
        let top = -(t.grid().display_offset() as i32);
        let marks = self.session.marks(&t);
        let target = match dir {
            "next" => marks.iter().find(|m| m.line > top).map(|m| m.line),
            "first" => marks.first().map(|m| m.line),
            "last" => marks.last().map(|m| m.line),
            _ => marks.iter().rev().find(|m| m.line < top).map(|m| m.line),
        };
        if let Some(l) = target {
            t.scroll_display(Scroll::Delta(top - l));
        } else if dir == "next" {
            t.scroll_display(Scroll::Bottom);
        }
    }

    pub fn select_mark(&mut self, dir: &str, output: bool) {
        let span = {
            let t = self.session.term.lock();
            let marks = self.session.marks(&t);
            let at = t.selection.as_ref().and_then(|s| s.to_range(&t)).map(|r| r.start.line.0);
            let spans: Vec<_> = (0..marks.len()).filter_map(|i| self.session.command_span(&t, &marks, i, output)).collect();
            match (dir, at) {
                ("next", Some(a)) => spans.iter().find(|s| s.0.line.0 > a).copied(),
                ("next", None) => None,
                (_, Some(a)) => spans.iter().rev().find(|s| s.0.line.0 < a).copied(),
                _ => spans.last().copied(),
            }
        };
        if let Some(s) = span {
            self.select_span(s);
        }
    }

    // ---- Search ----

    pub fn open_search(&mut self) {
        let query = self.selected_text().filter(|t| !t.contains('\n')).or_else(|| self.search.take().map(|s| s.query)).unwrap_or_default();
        self.search = Some(Search {
            query,
            case: false,
            regex: false,
            matches: vec![],
            current: 0,
            error: false,
            focus: true,
            done: None,
            at: Instant::now(),
        });
    }

    fn update_search(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.search else { return };
        let generation = self.session.shared.generation.load(Relaxed);
        let key = (s.query.clone(), s.case, s.regex, generation);
        if s.done.as_ref() == Some(&key) {
            return;
        }
        // New output alone only refreshes results a few times a second
        let same_query = s.done.as_ref().is_some_and(|d| (&d.0, d.1, d.2) == (&key.0, key.1, key.2));
        if same_query && s.at.elapsed() < Duration::from_millis(250) {
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        }
        s.at = Instant::now();
        s.done = Some(key);
        s.error = false;
        s.matches.clear();
        if s.query.is_empty() {
            return;
        }
        let body = if s.regex { s.query.clone() } else { escape_regex(&s.query) };
        let Ok(mut re) = RegexSearch::new(&format!("(?{}){body}", if s.case { "-i" } else { "i" })) else {
            s.error = true;
            return;
        };
        let t = self.session.term.lock();
        let (a, b) = (Point::new(t.topmost_line(), Column(0)), Point::new(t.bottommost_line(), t.last_column()));
        s.matches = RegexIter::new(a, b, Direction::Right, &t, &mut re).take(10_000).map(|m| (*m.start(), *m.end())).collect();
        if !same_query {
            // Start from the bottom, where the eye is
            s.current = s.matches.len().saturating_sub(1);
            drop(t);
            self.reveal_match();
        } else {
            s.current = s.current.min(s.matches.len().saturating_sub(1));
        }
    }

    fn reveal_match(&mut self) {
        if let Some(m) = self.search.as_ref().and_then(|s| s.matches.get(s.current)) {
            self.session.term.lock().scroll_to_point(m.0);
        }
    }

    pub fn step_search(&mut self, forward: bool) {
        if let Some(s) = &mut self.search
            && !s.matches.is_empty()
        {
            let n = s.matches.len();
            s.current = (s.current + if forward { 1 } else { n - 1 }) % n;
        }
        self.reveal_match();
    }

    // ---- Viewing ----

    pub fn drain_events(&mut self) -> Vec<TermEvent> {
        std::mem::take(&mut *self.session.shared.events.lock().unwrap())
    }

    fn cell_at(&self, pos: Pos2, origin: Pos2, cell: (f32, f32)) -> (Point, Side) {
        let t = self.session.term.lock();
        let x = ((pos.x - origin.x) / cell.0).max(0.0);
        let y = ((pos.y - origin.y) / cell.1).floor().clamp(0.0, t.screen_lines() as f32 - 1.0);
        let col = (x as usize).min(t.columns() - 1);
        let side = if x.fract() < 0.5 && (x as usize) < t.columns() { Side::Left } else { Side::Right };
        (Point::new(Line(y as i32 - t.grid().display_offset() as i32), Column(col)), side)
    }

    pub fn show(&mut self, ui: &mut Ui, rect: Rect, env: &mut ViewEnv) -> Vec<PaneEvent> {
        let mut out = vec![];
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        self.rect = rect;
        self.update_search(&ctx);

        let unfocused = if env.focused { None } else { self.profile.unfocused() };
        let shown = &unfocused.clone().unwrap_or_else(|| self.profile.clone());
        let look = Look::for_profile(shown, env.settings, env.dark);
        if self.look.as_ref() != Some(&look) {
            *self.session.shared.palette.lock().unwrap() = look.palette();
        }
        let face = env.engine.face(&shown.font, self.zoom, ppp);
        let m = env.engine.metrics(face);
        let cell = (m.w / ppp, m.h / ppp);
        let [pl, pt, pr, pb] = shown.padding_ltrb();
        let cols = (((rect.width() - pl - pr) * ppp + 0.5) / m.w).floor().max(2.0) as usize;
        let rows = (((rect.height() - pt - pb) * ppp + 0.5) / m.h).floor().max(1.0) as usize;
        self.session.resize(GridSize { cols, rows }, (m.w as u16, m.h as u16));
        let origin = pos2(((rect.min.x + pl) * ppp).round() / ppp, ((rect.min.y + pt) * ppp).round() / ppp);

        // Background, then image
        let painter = ui.painter().with_clip_rect(rect);
        let opacity = unfocused.as_ref().map_or(self.opacity(), |u| u.opacity / 100.0);
        let bg = {
            let t = self.session.term.lock();
            crate::text::rgb32(look.resolve(&t).bg)
        };
        painter.rect_filled(rect, 0.0, bg.gamma_multiply(opacity));
        if let Some(img) = shown.background_image.as_deref().filter(|i| !i.is_empty()) {
            paint_image(&painter, rect, img, shown, env.images);
        }

        let response = ui.interact(rect, ui.scope_id().with(("pane", self.id)), Sense::click_and_drag());
        if env.interactive {
            self.mouse(&ctx, &response, rect, origin, cell, env.settings, &mut out);
        }

        // Cursor blink restarts on typing, so it's always visible while you type
        let (blinks, history, offset, selection) = {
            let t = self.session.term.lock();
            let selection = t.selection.as_ref().and_then(|s| s.to_range(&t));
            (t.cursor_style().blinking, t.history_size(), t.grid().display_offset(), selection)
        };
        let phase = self.typed.elapsed().as_millis() % 1060;
        let animate = blinks && env.focused && !env.settings.globals.disable_animations;
        let on = !animate || phase < 530;
        if animate {
            ctx.request_repaint_after(Duration::from_millis((if phase < 530 { 530 - phase } else { 1060 - phase }) as u64 + 1));
        }
        let mut highlights = vec![];
        if let Some(s) = &self.search {
            let (top, bottom) = (Line(-(offset as i32)), Line(rows as i32 - offset as i32 - 1));
            highlights = s
                .matches
                .iter()
                .enumerate()
                .filter(|(_, m)| m.1.line >= top && m.0.line <= bottom)
                .map(|(i, m)| (m.0, m.1, i == s.current))
                .collect();
        }
        let draw = Draw {
            cursor: on && !self.session.exited,
            focused: env.focused,
            selection,
            highlights,
            link: self.link.as_ref().map(|l| (l.0, l.1)),
            builtin_glyphs: shown.font.builtin_glyphs,
            images: self.session.shared.images.lock().unwrap().visible(),
        };
        env.engine.paint_term(&painter, origin, face, &self.session.term.lock(), &look, &draw);
        self.look = Some(look);

        if self.effects {
            retro(&painter, rect, ppp);
        }
        if let Some(t) = self.bell {
            let a = 1.0 - t.elapsed().as_secs_f32() / 0.2;
            if a > 0.0 && self.profile.bell("window") {
                painter.rect_filled(rect, 0.0, Color32::from_white_alpha((a * 50.0) as u8));
                ctx.request_repaint();
            }
        }
        self.scrollbar(ui, &painter, rect, history, offset, rows, env);
        if env.focused && env.interactive {
            // Lets input methods place their popup at the cursor
            let p = self.session.term.lock().grid().cursor.point;
            let r = Rect::from_min_size(
                origin + vec2(p.column.0 as f32 * cell.0, (p.line.0 + offset as i32) as f32 * cell.1),
                vec2(cell.0, cell.1),
            );
            ime_at(&ctx, r);
        }
        self.search_box(ui, rect);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn mouse(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        rect: Rect,
        origin: Pos2,
        cell: (f32, f32),
        s: &Settings,
        out: &mut Vec<PaneEvent>,
    ) {
        let mode = scroll_mode(&self.session.term.lock());
        let (events, mods, pointer) = ctx.input(|i| (i.events.clone(), i.modifiers, i.pointer.latest_pos()));
        let hovered = response.contains_pointer() && pointer.is_some_and(|p| rect.contains(p) && p.x < rect.max.x - 10.0);
        let reporting = mode.intersects(TermMode::MOUSE_MODE) && !mods.shift;

        // Links
        self.link = None;
        if hovered && self.held.is_none() {
            let p = self.cell_at(pointer.unwrap(), origin, cell).0;
            self.link = find_link(&self.session.term.lock(), p, s.globals.detect_urls);
            let icon = if self.link.is_some() && mods.ctrl {
                CursorIcon::PointingHand
            } else if reporting {
                CursorIcon::Default
            } else {
                CursorIcon::Text
            };
            ctx.set_cursor_icon(icon);
        }
        if s.globals.focus_follow_mouse && hovered && ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
            out.push(PaneEvent::Focus);
        }

        for e in events {
            match e {
                Event::PointerButton { pos, button, pressed: true, modifiers } if hovered && rect.contains(pos) => {
                    out.push(PaneEvent::Focus);
                    let (p, side) = self.cell_at(pos, origin, cell);
                    self.last_cell = p;
                    if button == PointerButton::Primary
                        && modifiers.ctrl
                        && let Some((_, _, url)) = &self.link
                    {
                        open_url(url);
                        continue;
                    }
                    self.held = Some((button, reporting));
                    if reporting {
                        self.report(mode, button_code(button), p, modifiers, true);
                        continue;
                    }
                    match button {
                        PointerButton::Primary => self.press(p, side, modifiers),
                        PointerButton::Secondary if self.profile.right_click_context_menu => self.menu_at = Some(pos),
                        PointerButton::Secondary => {
                            if !self.copy(ctx, s, false, true)
                                && let Some(t) = clip::get(ctx)
                            {
                                out.push(PaneEvent::Paste(t));
                            }
                        }
                        PointerButton::Middle => out.extend(clip::get_primary().map(PaneEvent::Paste)),
                        _ => {}
                    }
                }
                Event::PointerButton { pos, button, pressed: false, modifiers } if self.held.is_some_and(|h| h.0 == button) => {
                    let told = self.held.take().is_some_and(|h| h.1);
                    let p = self.cell_at(pos, origin, cell).0;
                    if self.selecting {
                        self.selecting = false;
                        if let Some(t) = self.selected_text() {
                            clip::set_primary(t);
                            if s.globals.copy_on_select {
                                self.copy(ctx, s, false, false);
                            }
                        } else {
                            self.clear_selection();
                        }
                    } else if told && mode.intersects(TermMode::MOUSE_MODE) {
                        self.report(mode, button_code(button), p, modifiers, false);
                    }
                }
                Event::PointerMoved(pos) => {
                    let (p, side) = self.cell_at(pos, origin, cell);
                    if self.selecting {
                        let mut t = self.session.term.lock();
                        if let Some(sel) = &mut t.selection {
                            sel.update(p, side);
                        }
                    } else if reporting && p != self.last_cell {
                        let drag = self.held.filter(|h| h.1 && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION));
                        if let Some((b, _)) = drag {
                            self.report(mode, button_code(b) + 32, p, mods, true);
                        } else if self.held.is_none() && hovered && mode.contains(TermMode::MOUSE_MOTION) {
                            self.report(mode, 35, p, mods, true);
                        }
                    }
                    self.last_cell = p;
                }
                Event::MouseWheel { unit, delta, modifiers, .. } if hovered => {
                    let lines = match unit {
                        egui::MouseWheelUnit::Line => delta.y * 3.0,
                        egui::MouseWheelUnit::Point => delta.y / cell.1,
                        egui::MouseWheelUnit::Page => delta.y * self.session.size.rows as f32,
                    };
                    if modifiers.ctrl && !reporting {
                        // Touchpads send many small movements where a wheel sends one notch
                        self.notches += lines / 3.0;
                        let n = self.notches.trunc();
                        self.notches -= n;
                        if n == 0.0 {
                            continue;
                        }
                        if modifiers.shift && s.globals.scroll_to_change_opacity {
                            let o = self.opacity() * 100.0 + n * 5.0;
                            self.opacity = Some(o.clamp(0.0, 100.0));
                        } else if s.globals.scroll_to_zoom {
                            out.push(PaneEvent::Zoom(n));
                        }
                        continue;
                    }
                    self.wheel += lines;
                    let n = self.wheel.trunc() as i32;
                    self.wheel -= n as f32;
                    if n == 0 {
                        continue;
                    }
                    if reporting {
                        let p = self.cell_at(pointer.unwrap(), origin, cell).0;
                        // One report per notch, not per line
                        for _ in 0..(n.abs() + 2) / 3 {
                            self.report(mode, if n > 0 { 64 } else { 65 }, p, modifiers, true);
                        }
                    } else if mode.contains(TermMode::ALT_SCREEN) {
                        if mode.contains(TermMode::ALTERNATE_SCROLL) {
                            let c = if n > 0 { 'A' } else { 'B' };
                            let seq = if mode.contains(TermMode::APP_CURSOR) { format!("\x1bO{c}") } else { format!("\x1b[{c}") };
                            self.send(seq.repeat(n.unsigned_abs() as usize).into_bytes());
                        }
                    } else {
                        self.scroll(Scroll::Delta(n));
                        if self.selecting
                            && let Some(pos) = pointer
                        {
                            let (p, side) = self.cell_at(pos, origin, cell);
                            if let Some(sel) = &mut self.session.term.lock().selection {
                                sel.update(p, side);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // Dragging past the edge scrolls
        if self.selecting
            && let Some(p) = pointer
        {
            let d = if p.y < rect.min.y {
                rect.min.y - p.y
            } else if p.y > rect.max.y {
                rect.max.y - p.y
            } else {
                0.0
            };
            if d != 0.0 {
                self.scroll(Scroll::Delta((d / 20.0).round() as i32 + d.signum() as i32));
                let (c, side) = self.cell_at(p, origin, cell);
                if let Some(sel) = &mut self.session.term.lock().selection {
                    sel.update(c, side);
                }
                ctx.request_repaint_after(Duration::from_millis(30));
            }
        }
    }

    fn press(&mut self, p: Point, side: Side, m: Modifiers) {
        self.mark = None;
        let repeat = self.clicks.1.elapsed() < Duration::from_millis(400) && self.clicks.2 == p;
        self.clicks = (if repeat { self.clicks.0 % 3 + 1 } else { 1 }, Instant::now(), p);
        self.selecting = true;
        let mut t = self.session.term.lock();
        if m.shift
            && self.clicks.0 == 1
            && let Some(sel) = &mut t.selection
        {
            sel.update(p, side);
            return;
        }
        let ty = match self.clicks.0 {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ if m.alt || self.block_mode => SelectionType::Block,
            _ => SelectionType::Simple,
        };
        t.selection = Some(Selection::new(ty, p, side));
    }

    fn report(&mut self, mode: TermMode, code: u8, p: Point, m: Modifiers, pressed: bool) {
        if self.read_only {
            return;
        }
        let code = code + 4 * m.shift as u8 + 8 * m.alt as u8 + 16 * m.ctrl as u8;
        let line = p.line.0 + self.session.term.lock().grid().display_offset() as i32;
        let (c, l) = (p.column.0 + 1, line.max(0) as usize + 1);
        if mode.contains(TermMode::SGR_MOUSE) {
            self.session.write(format!("\x1b[<{code};{c};{l}{}", if pressed { 'M' } else { 'm' }));
        } else if c < 223 && l < 223 {
            let code = if pressed { code } else { (code & !3) | 3 };
            self.session.write(vec![0x1b, b'[', b'M', 32 + code, 32 + c as u8, 32 + l as u8]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn scrollbar(&mut self, ui: &mut Ui, painter: &egui::Painter, rect: Rect, history: usize, offset: usize, rows: usize, env: &ViewEnv) {
        let state = self.profile.scrollbar_state;
        if state == ScrollbarState::Hidden || (history == 0 && state != ScrollbarState::Always) {
            self.dragging_bar = None;
            return;
        }
        let track = Rect::from_min_max(pos2(rect.max.x - 10.0, rect.min.y), rect.max);
        let r = ui.interact(track, ui.scope_id().with(("bar", self.id)), Sense::click_and_drag());
        let wide = r.hovered() || r.dragged() || state == ScrollbarState::Always;
        let total = (history + rows) as f32;
        let h = (track.height() * rows as f32 / total).max(24.0).min(track.height());
        let room = track.height() - h;
        let top = track.min.y + if history == 0 { 0.0 } else { room * (1.0 - offset as f32 / history as f32) };
        if env.interactive {
            if (r.drag_started() || r.clicked())
                && let Some(p) = r.interact_pointer_pos()
            {
                self.dragging_bar = Some(if p.y >= top && p.y <= top + h { p.y - top } else { h / 2.0 });
            }
            if let (Some(grab), Some(p)) = (self.dragging_bar, r.interact_pointer_pos())
                && room > 0.0
            {
                let f = ((p.y - grab - track.min.y) / room).clamp(0.0, 1.0);
                let want = ((1.0 - f) * history as f32).round() as i32;
                self.scroll(Scroll::Delta(want - offset as i32));
            }
            if !r.dragged() {
                self.dragging_bar = None;
            }
        }
        let fg = self.look.as_ref().map_or(Color32::GRAY, |l| crate::text::rgb32(l.fg));
        if wide {
            painter.rect_filled(track, 0.0, fg.gamma_multiply(0.08));
        }
        let w = if wide { 8.0 } else { 2.0 };
        painter.rect_filled(Rect::from_min_size(pos2(rect.max.x - w - 1.0, top), vec2(w, h)), w / 2.0, fg.gamma_multiply(0.45));

        let tick = |line: i32, c: Color32, x0: f32| {
            let y = track.min.y + track.height() * (line + history as i32) as f32 / total;
            painter.rect_filled(Rect::from_min_size(pos2(x0, y), vec2(rect.max.x - x0, 2.0)), 0.0, c);
        };
        if self.profile.show_marks_on_scrollbar {
            let generation = self.session.shared.generation.load(Relaxed);
            if self.marks.0 != generation {
                if self.marks.1.elapsed() > Duration::from_millis(200) || self.marks.0 == 0 {
                    let t = self.session.term.lock();
                    let list = self.session.marks(&t);
                    drop(t);
                    self.marks = (generation, Instant::now(), list);
                } else {
                    ui.ctx().request_repaint_after(Duration::from_millis(200));
                }
            }
            for m in &self.marks.2 {
                let c = match m.outcome {
                    Outcome::Unknown => fg,
                    Outcome::Ok => Color32::from_rgb(0x16, 0xC6, 0x0C),
                    Outcome::Failed => Color32::from_rgb(0xE7, 0x48, 0x56),
                };
                tick(m.line, c, track.min.x + 4.0);
            }
        }
        if let Some(s) = &self.search {
            for m in s.matches.iter().take(2000) {
                tick(m.0.line.0, Color32::from_rgb(255, 200, 60), track.min.x + 6.0);
            }
        }
    }

    fn search_box(&mut self, ui: &mut Ui, rect: Rect) {
        let id = self.id;
        let Some(s) = &mut self.search else { return };
        let (mut step, mut close) = (None, false);
        egui::Area::new(egui::Id::unique(("search", id)))
            .order(egui::Order::Middle)
            .fixed_pos(rect.right_top() + vec2(-14.0, 4.0))
            .pivot(egui::Align2::RIGHT_TOP)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut s.query)
                                .hint_text("Find")
                                .desired_width(180.0)
                                .id(egui::Id::unique(("find", id))),
                        );
                        if std::mem::take(&mut s.focus) {
                            edit.request_focus();
                        }
                        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            step = Some(ui.input(|i| i.modifiers.shift));
                            edit.request_focus();
                        }
                        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            close = true;
                        }
                        let n = s.matches.len();
                        let label = if s.error {
                            "Bad pattern".into()
                        } else if s.query.is_empty() {
                            String::new()
                        } else if n == 0 {
                            "No results".into()
                        } else {
                            format!("{}/{}{}", s.current + 1, n, if n == 10_000 { "+" } else { "" })
                        };
                        ui.add_sized([64.0, 18.0], egui::Label::new(egui::RichText::new(label).weak()));
                        if ui.button("↑").on_hover_text("Previous match (Enter)").clicked() {
                            step = Some(false);
                        }
                        if ui.button("↓").on_hover_text("Next match (Shift+Enter)").clicked() {
                            step = Some(true);
                        }
                        ui.toggle_value(&mut s.case, "Aa").on_hover_text("Match case");
                        ui.toggle_value(&mut s.regex, ".*").on_hover_text("Regular expression");
                        close |= ui.button("✕").on_hover_text("Close (Esc)").clicked();
                    });
                });
            });
        if let Some(f) = step {
            self.step_search(f);
        }
        if close {
            self.search = None;
        }
    }
}

/// Tell egui where the text cursor is, so the compositor can show an input method there.
fn ime_at(ctx: &egui::Context, r: Rect) {
    ctx.output_mut(|o| {
        o.ime = Some(egui::output::IMEOutput {
            purpose: egui::IMEPurpose::Terminal,
            rect: r,
            cursor_rect: r,
            should_interrupt_composition: false,
        })
    });
}

fn button_code(b: PointerButton) -> u8 {
    match b {
        PointerButton::Primary => 0,
        PointerButton::Middle => 1,
        PointerButton::Secondary => 2,
        PointerButton::Extra1 => 128,
        PointerButton::Extra2 => 129,
    }
}

pub fn escape_regex(s: &str) -> String {
    s.chars().flat_map(|c| if r"\.+*?()|[]{}^$#&-~".contains(c) { vec!['\\', c] } else { vec![c] }).collect()
}

pub fn open_url(url: &str) {
    let ok = ["http://", "https://", "file://", "mailto:", "ftp://"].iter().any(|p| url.to_lowercase().starts_with(p));
    if ok {
        let _ = open::that_detached(url);
    }
}

fn retro(p: &egui::Painter, r: Rect, ppp: f32) {
    let mut m = egui::Mesh::default();
    let step = (3.0 * ppp).round() / ppp;
    let mut y = r.min.y;
    while y < r.max.y {
        m.add_colored_rect(Rect::from_min_size(pos2(r.min.x, y), vec2(r.width(), step / 3.0)), Color32::from_black_alpha(90));
        y += step;
    }
    p.add(m);
    p.rect_filled(r, 0.0, Color32::from_rgba_premultiplied(0, 10, 4, 0));
}

pub fn paint_image(p: &egui::Painter, rect: Rect, path: &str, prof: &Profile, cache: &mut HashMap<String, Option<egui::TextureHandle>>) {
    let Some(tex) = load_image(p.ctx(), path, cache) else { return };
    let size = tex.resolution_vec2();
    let scale = match prof.background_image_stretch_mode {
        Stretch::None => vec2(1.0, 1.0) / p.ctx().pixels_per_point(),
        Stretch::Fill => rect.size() / size,
        Stretch::Uniform => egui::Vec2::splat((rect.width() / size.x).min(rect.height() / size.y)),
        Stretch::UniformToFill => egui::Vec2::splat((rect.width() / size.x).max(rect.height() / size.y)),
    };
    let a = prof.background_image_alignment.to_lowercase();
    let f = |lo: &str, hi: &str| {
        if a.contains(lo) {
            0.0
        } else if a.contains(hi) {
            1.0
        } else {
            0.5
        }
    };
    let sz = size * scale;
    let min = rect.min + (rect.size() - sz) * vec2(f("left", "right"), f("top", "bottom"));
    let tint = Color32::WHITE.gamma_multiply(prof.background_image_opacity.clamp(0.0, 1.0));
    p.image(tex.id(), Rect::from_min_size(min, sz), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), tint);
}

fn load_image(ctx: &egui::Context, path: &str, cache: &mut HashMap<String, Option<egui::TextureHandle>>) -> Option<egui::TextureHandle> {
    cache
        .entry(path.to_string())
        .or_insert_with(|| {
            let bytes = std::fs::read(expand(path)).ok()?;
            let img = image::load_from_memory(&bytes).ok()?;
            let max = ctx.input(|i| i.max_texture_side).min(4096) as u32;
            let img = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img }.to_rgba8();
            let size = [img.width() as usize, img.height() as usize];
            Some(ctx.load_texture(path, egui::ColorImage::from_rgba_unmultiplied(size, &img), egui::TextureOptions::LINEAR))
        })
        .clone()
}

/// The link under a cell: an OSC 8 hyperlink, or something that looks like a URL.
pub fn find_link(t: &Term, p: Point, detect: bool) -> Option<(Point, Point, String)> {
    let grid = t.grid();
    if p.line < t.topmost_line() {
        // History was cleared since the pointer's position was looked up
        return None;
    }
    if let Some(h) = grid[p].hyperlink().filter(|h| !is_private_uri(h.uri())) {
        let same = |q: Point| grid[q].hyperlink().is_some_and(|o| o == h);
        let (mut a, mut b) = (p, p);
        while a.column.0 > 0 && same(Point::new(a.line, a.column - 1)) {
            a.column -= 1;
        }
        while b.column < t.last_column() && same(Point::new(b.line, b.column + 1)) {
            b.column += 1;
        }
        return Some((a, b, h.uri().to_string()));
    }
    if !detect {
        return None;
    }
    // Join wrapped rows, at most a few screens' worth
    let last = t.last_column();
    let wraps = |l: Line| grid[l][last].flags.contains(Flags::WRAPLINE);
    let (mut a, mut b) = (p.line, p.line);
    while a > t.topmost_line() && p.line.0 - a.0 < 20 && wraps(a - 1) {
        a -= 1;
    }
    while b < t.bottommost_line() && b.0 - p.line.0 < 20 && wraps(b) {
        b += 1;
    }
    let mut chars = vec![];
    for l in a.0..=b.0 {
        for c in 0..t.columns() {
            let cell = &grid[Line(l)][Column(c)];
            if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                chars.push((cell.c, Point::new(Line(l), Column(c))));
            }
        }
    }
    let at = chars.iter().position(|(_, q)| *q == p)?;
    let text: Vec<char> = chars.iter().map(|c| c.0).collect();
    let (s, e) = url_around(&text, at)?;
    Some((chars[s].1, chars[e - 1].1, text[s..e].iter().collect()))
}

fn url_around(text: &[char], at: usize) -> Option<(usize, usize)> {
    let ok = |c: char| !c.is_whitespace() && !c.is_control() && !"\"<>|{}^`\u{2502}".contains(c);
    if !ok(text[at]) {
        return None;
    }
    let mut lo = at;
    while lo > 0 && ok(text[lo - 1]) {
        lo -= 1;
    }
    let mut hi = at + 1;
    while hi < text.len() && ok(text[hi]) {
        hi += 1;
    }
    let schemes = ["https://", "http://", "file://", "ftp://", "mailto:"];
    let starts =
        |i: usize| schemes.iter().find(|s| text[i..hi].iter().map(|c| c.to_ascii_lowercase()).take(s.len()).eq(s.chars())).map(|s| s.len());
    let (s, len) = (lo..=at).rev().find_map(|i| starts(i).map(|n| (i, n)))?;
    let mut e = hi;
    while e > s + len {
        let c = text[e - 1];
        let count = |x: char| text[s..e].iter().filter(|c| **c == x).count();
        let extra = match c {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' => true,
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            _ => false,
        };
        if !extra {
            break;
        }
        e -= 1;
    }
    (e > s + len && at < e).then_some((s, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let find = |t: &str, at: usize| {
            let c: Vec<char> = t.chars().collect();
            url_around(&c, at).map(|(a, b)| c[a..b].iter().collect::<String>())
        };
        assert_eq!(find("see https://a.b/c?d=1, ok", 10).as_deref(), Some("https://a.b/c?d=1"));
        assert_eq!(find("(https://en.wikipedia.org/wiki/A_(b))", 8).as_deref(), Some("https://en.wikipedia.org/wiki/A_(b)"));
        assert_eq!(find("see https://a.b", 1), None);
        assert_eq!(find("https://", 2), None);
        assert_eq!(find("a:https://x.y.", 13), None);
    }

    #[test]
    fn literal_search_is_escaped() {
        assert_eq!(escape_regex("a.b(c)"), r"a\.b\(c\)");
    }
}
