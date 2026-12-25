//! One running program: its PTY, its emulated screen, and the threads that connect them.

use crate::cli::split_words;
use crate::settings::{Profile, expand};
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Hyperlink as CellLink;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, Handler, Hyperlink, Processor, Rgb, Timeout};
use eframe::egui;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub type Term = alacritty_terminal::Term<Proxy>;

/// Prompts and command lines are tagged in the grid itself, as private hyperlinks,
/// so marks follow their text through scrolling, reflow and history eviction.
const PROMPT: &str = "casement-prompt:";
const COMMAND: &str = "casement-command:";

pub fn is_mark_uri(uri: &str) -> bool {
    uri.starts_with(PROMPT) || uri.starts_with(COMMAND)
}

pub enum TermEvent {
    Title(Option<String>),
    Bell,
    Copy(String),
    Notify(String),
    /// `Err` holds the signal that killed the process.
    Exited(Result<i32, i32>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Unknown,
    Ok,
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub struct Mark {
    pub line: i32,
    pub outcome: Outcome,
}

pub struct Shared {
    pub events: Mutex<Vec<TermEvent>>,
    pub palette: Mutex<Vec<Rgb>>,
    pub size: Mutex<WindowSize>,
    /// Bumped whenever output arrives.
    pub generation: AtomicU64,
    /// OSC 9;4 state (0 none, 1 normal, 2 error, 3 indeterminate, 4 paused) and percentage.
    pub progress: Mutex<(u8, u8)>,
    pub cwd: Mutex<Option<String>>,
    mark_id: AtomicU32,
    exits: Mutex<HashMap<u32, Outcome>>,
    pub integrated: AtomicBool,
    ctx: egui::Context,
}

#[derive(Clone)]
pub struct Proxy {
    shared: Arc<Shared>,
    tx: Sender<Vec<u8>>,
}

impl EventListener for Proxy {
    fn send_event(&self, e: Event) {
        let push = |e| self.shared.events.lock().unwrap().push(e);
        match e {
            Event::Title(t) => push(TermEvent::Title(Some(t))),
            Event::ResetTitle => push(TermEvent::Title(None)),
            Event::Bell => push(TermEvent::Bell),
            Event::ClipboardStore(_, s) => push(TermEvent::Copy(s)),
            Event::PtyWrite(s) => {
                let _ = self.tx.send(s.into_bytes());
            }
            Event::ColorRequest(i, f) => {
                if let Some(c) = self.shared.palette.lock().unwrap().get(i) {
                    let _ = self.tx.send(f(*c).into_bytes());
                }
            }
            Event::TextAreaSizeRequest(f) => {
                let _ = self.tx.send(f(*self.shared.size.lock().unwrap()).into_bytes());
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct Session {
    pub term: Arc<FairMutex<Term>>,
    pub shared: Arc<Shared>,
    tx: Sender<Vec<u8>>,
    pty: Option<File>,
    pub pid: Option<i32>,
    pub size: GridSize,
    pub started: Instant,
    pub exited: bool,
}

fn term_config(p: &Profile, word_delimiters: &str) -> Config {
    Config {
        scrolling_history: if p.history_size < 0 { 1_000_000 } else { (p.history_size as usize).min(1_000_000) },
        // HollowBlock can't be requested by programs, so it stands for "whatever the profile says".
        default_cursor_style: CursorStyle { shape: CursorShape::HollowBlock, blinking: true },
        semantic_escape_chars: word_delimiters.into(),
        kitty_keyboard: true,
        ..Default::default()
    }
}

impl Session {
    /// A screen with no program behind it.
    pub fn blank(p: &Profile, word_delimiters: &str, size: GridSize, cell: (u16, u16), ctx: &egui::Context) -> (Self, Receiver<Vec<u8>>) {
        let win = WindowSize { num_lines: size.rows as u16, num_cols: size.cols as u16, cell_width: cell.0, cell_height: cell.1 };
        let shared = Arc::new(Shared {
            events: Default::default(),
            palette: Default::default(),
            size: Mutex::new(win),
            generation: AtomicU64::new(1),
            progress: Default::default(),
            cwd: Default::default(),
            mark_id: AtomicU32::new(0),
            exits: Default::default(),
            integrated: AtomicBool::new(false),
            ctx: ctx.clone(),
        });
        let (tx, rx) = channel::<Vec<u8>>();
        let term = Term::new(term_config(p, word_delimiters), &size, Proxy { shared: shared.clone(), tx: tx.clone() });
        (
            Session {
                term: Arc::new(FairMutex::new(term)),
                shared,
                tx,
                pty: None,
                pid: None,
                size,
                started: Instant::now(),
                exited: false,
            },
            rx,
        )
    }

    pub fn spawn(p: &Profile, word_delimiters: &str, size: GridSize, cell: (u16, u16), cwd: Option<&str>, ctx: &egui::Context) -> Self {
        let (mut s, rx) = Self::blank(p, word_delimiters, size, cell, ctx);
        let win = *s.shared.size.lock().unwrap();

        let line = p.commandline.clone().unwrap_or_else(|| std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()));
        let words = match split_words(&line) {
            Ok(w) if !w.is_empty() => w,
            Ok(_) => vec!["/bin/sh".into()],
            Err(e) => {
                s.fail(&line, &e);
                return s;
            }
        };
        let dir = expand(cwd.or(p.starting_directory.as_deref()).unwrap_or("~"));
        let bad_dir = !std::path::Path::new(&dir).is_dir();
        let dir = if bad_dir { crate::settings::home() } else { dir.clone().into() };
        let mut env: HashMap<String, String> = [
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("TERM_PROGRAM", "casement"),
            ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION")),
            ("CASEMENT_PROFILE_ID", &p.guid),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        env.insert("PWD".into(), dir.to_string_lossy().into());
        env.extend(p.environment.iter().map(|(k, v)| (k.clone(), expand(v))));
        let opts = tty::Options {
            shell: Some(tty::Shell::new(expand(&words[0]), words[1..].to_vec())),
            working_directory: Some(dir),
            drain_on_exit: false,
            env,
        };
        let pty = match tty::new(&opts, win, 0) {
            Ok(p) => p,
            Err(e) => {
                s.fail(&line, &e.to_string());
                return s;
            }
        };
        if bad_dir && let Some(d) = cwd.or(p.starting_directory.as_deref()) {
            s.print(&format!("\x1b[33m[could not open the starting directory \"{d}\", using your home directory]\x1b[m\r\n"));
        }
        // Reads and writes each have a thread, so plain blocking I/O is what we want.
        let fd = pty.file().as_raw_fd();
        unsafe {
            let fl = libc::fcntl(fd, libc::F_GETFL);
            libc::fcntl(fd, libc::F_SETFL, fl & !libc::O_NONBLOCK);
        }
        let dup = || pty.file().try_clone();
        let (Ok(control), Ok(mut writer), Ok(reader)) = (dup(), dup(), dup()) else {
            s.fail(&line, "out of file descriptors");
            return s;
        };
        let pid = pty.child().id() as i32;
        (s.pty, s.pid) = (Some(control), Some(pid));
        std::thread::spawn(move || {
            while let Ok(b) = rx.recv() {
                if writer.write_all(&b).is_err() {
                    break;
                }
            }
        });
        let drained = Arc::new(AtomicBool::new(false));
        let (term, shared, done) = (s.term.clone(), s.shared.clone(), drained.clone());
        std::thread::spawn(move || {
            read_loop(reader, &term, &shared);
            done.store(true, Relaxed);
        });
        let shared = s.shared.clone();
        std::thread::spawn(move || {
            // Wait without reaping, so the pid stays ours until `pty` is dropped.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            while unsafe { libc::waitid(libc::P_PID, pid as u32, &mut info, libc::WEXITED | libc::WNOWAIT) } != 0 {
                if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    break;
                }
            }
            let status = unsafe { info.si_status() };
            // Let the last output land first. A background job may hold the PTY open, so don't wait for long.
            for _ in 0..20 {
                if drained.load(Relaxed) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            shared.events.lock().unwrap().push(TermEvent::Exited(if info.si_code == libc::CLD_EXITED { Ok(status) } else { Err(status) }));
            shared.ctx.request_repaint();
            drop(pty);
        });
        s
    }

    fn fail(&mut self, line: &str, err: &str) {
        self.print(&format!("\x1b[31m[could not start `{line}`: {err}]\x1b[m\r\n"));
        self.shared.events.lock().unwrap().push(TermEvent::Exited(Ok(127)));
        self.exited = true;
        self.shared.ctx.request_repaint();
    }

    /// Show text as if the program had printed it.
    pub fn print(&self, text: &str) {
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut *self.term.lock(), text.as_bytes());
        self.shared.generation.fetch_add(1, Relaxed);
    }

    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.tx.send(bytes.into());
    }

    pub fn resize(&mut self, size: GridSize, cell: (u16, u16)) {
        let win = WindowSize { num_lines: size.rows as u16, num_cols: size.cols as u16, cell_width: cell.0, cell_height: cell.1 };
        {
            let mut cur = self.shared.size.lock().unwrap();
            if self.size == size && (cur.cell_width, cur.cell_height) == cell {
                return;
            }
            *cur = win;
        }
        self.size = size;
        self.term.lock().resize(size);
        if let Some(f) = &self.pty {
            let ws = libc::winsize {
                ws_row: win.num_lines,
                ws_col: win.num_cols,
                ws_xpixel: win.num_cols.saturating_mul(win.cell_width),
                ws_ypixel: win.num_lines.saturating_mul(win.cell_height),
            };
            unsafe { libc::ioctl(f.as_raw_fd(), libc::TIOCSWINSZ, &ws) };
        }
    }

    pub fn apply_config(&self, p: &Profile, word_delimiters: &str) {
        self.term.lock().set_options(term_config(p, word_delimiters));
    }

    /// Where the shell says it is, or failing that, where the kernel says it is.
    pub fn cwd(&self) -> Option<String> {
        let told = self.shared.cwd.lock().unwrap().clone().filter(|d| std::path::Path::new(d).is_dir());
        told.or_else(|| {
            std::fs::read_link(format!("/proc/{}/cwd", self.pid.filter(|_| !self.exited)?)).ok().map(|p| p.to_string_lossy().into_owned())
        })
    }

    /// The name of a program running in front of the shell, if any.
    pub fn foreground(&self) -> Option<String> {
        let (f, pid) = (self.pty.as_ref()?, self.pid.filter(|_| !self.exited)?);
        let fg = unsafe { libc::tcgetpgrp(f.as_raw_fd()) };
        if fg <= 0 || fg == pid {
            return None;
        }
        std::fs::read_to_string(format!("/proc/{fg}/comm")).ok().map(|s| s.trim().to_string())
    }

    /// Mark the cursor's line as a prompt, for shells without integration.
    pub fn mark_here(&self) {
        let id = self.shared.mark_id.fetch_add(1, Relaxed) + 1;
        let mut t = self.term.lock();
        let line = t.grid().cursor.point.line;
        t.grid_mut()[line][Column(0)].set_hyperlink(Some(CellLink::new(Some(id), format!("{PROMPT}{id}"))));
        self.shared.generation.fetch_add(1, Relaxed);
    }

    pub fn auto_mark(&self) {
        if !self.shared.integrated.load(Relaxed) && !self.term.lock().mode().contains(TermMode::ALT_SCREEN) {
            self.mark_here();
        }
    }

    pub fn clear_marks(&self) {
        let mut t = self.term.lock();
        let (top, bottom, cols) = (t.topmost_line().0, t.bottommost_line().0, t.columns());
        for l in top..=bottom {
            for c in 0..cols {
                let cell = &mut t.grid_mut()[Line(l)][Column(c)];
                if cell.hyperlink().is_some_and(|h| is_mark_uri(h.uri())) {
                    cell.set_hyperlink(None);
                }
            }
        }
        self.shared.generation.fetch_add(1, Relaxed);
    }

    /// Every prompt still in the buffer, oldest first.
    pub fn marks(&self, t: &Term) -> Vec<Mark> {
        let exits = self.shared.exits.lock().unwrap();
        let mut out: Vec<Mark> = vec![];
        let mut last = 0;
        for l in t.topmost_line().0..=t.bottommost_line().0 {
            let row = &t.grid()[Line(l)];
            let id = (0..t.columns().min(4)).find_map(|c| row[Column(c)].hyperlink()?.uri().strip_prefix(PROMPT)?.parse::<u32>().ok());
            if let Some(id) = id
                && id != last
            {
                last = id;
                out.push(Mark { line: l, outcome: exits.get(&id).copied().unwrap_or(Outcome::Unknown) });
            }
        }
        out
    }

    /// The span of the typed command, or of its output, for the prompt at `mark`.
    pub fn command_span(&self, t: &Term, marks: &[Mark], index: usize, output: bool) -> Option<(Point, Point)> {
        let start = marks.get(index)?.line;
        let end = marks.get(index + 1).map_or(t.grid().cursor.point.line.0, |m| m.line - 1).max(start);
        let mut span: Option<(Point, Point)> = None;
        for l in start..=end {
            for c in 0..t.columns() {
                if t.grid()[Line(l)][Column(c)].hyperlink().is_some_and(|h| h.uri().starts_with(COMMAND)) {
                    let p = Point::new(Line(l), Column(c));
                    span = Some((span.map_or(p, |s| s.0), p));
                }
            }
        }
        if !output {
            return span;
        }
        let first = span.map_or(start, |s| s.1.line.0) + 1;
        (first <= end).then(|| (Point::new(Line(first), Column(0)), Point::new(Line(end), t.last_column())))
    }

    /// The whole buffer as text.
    pub fn text(&self) -> String {
        let t = self.term.lock();
        let s = t.bounds_to_string(Point::new(t.topmost_line(), Column(0)), Point::new(t.bottommost_line(), t.last_column()));
        s.trim_end().to_string() + "\n"
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let (Some(f), Some(pid)) = (&self.pty, self.pid.filter(|_| !self.exited)) {
            unsafe {
                let fg = libc::tcgetpgrp(f.as_raw_fd());
                if fg > 1 && fg != pid {
                    libc::killpg(fg, libc::SIGHUP);
                }
                libc::killpg(pid, libc::SIGHUP);
            }
        }
    }
}

fn read_loop(mut file: File, term: &FairMutex<Term>, shared: &Shared) {
    let mut buf = vec![0u8; 1 << 16];
    let mut parser: Processor = Processor::new();
    let mut scanner = Scanner::default();
    loop {
        // While a synchronized update is open, wake up at its deadline even if nothing arrives.
        if parser.sync_timeout().pending_timeout() {
            let left = parser.sync_timeout().sync_timeout().map_or(0, |t| t.saturating_duration_since(Instant::now()).as_millis() as i32);
            let mut p = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut p, 1, left + 1) } == 0 {
                parser.stop_sync(&mut *term.lock());
                shared.generation.fetch_add(1, Relaxed);
                shared.ctx.request_repaint();
                continue;
            }
        }
        let n = match file.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        {
            let mut t = term.lock();
            let mut from = 0;
            for (end, osc) in scanner.scan(&buf[..n]) {
                parser.advance(&mut *t, &buf[from..end]);
                from = end;
                handle_osc(&osc, &mut t, shared);
            }
            parser.advance(&mut *t, &buf[from..n]);
        }
        shared.generation.fetch_add(1, Relaxed);
        shared.ctx.request_repaint();
    }
}

/// The OSC sequences alacritty_terminal has no notion of.
fn handle_osc(osc: &[u8], term: &mut Term, shared: &Shared) {
    let s = String::from_utf8_lossy(osc);
    let mut parts = s.split(';');
    let tag = |prefix: &str, id: u32| Some(Hyperlink { id: Some(format!("{prefix}{id}")), uri: format!("{prefix}{id}") });
    match parts.next() {
        Some("7") => {
            let rest = &s[2..];
            let path = rest.strip_prefix("file://").map_or(rest, |r| r.find('/').map_or("", |i| &r[i..]));
            *shared.cwd.lock().unwrap() = Some(percent_decode(path));
        }
        Some("9") => match parts.next() {
            Some("4") => {
                let n = |v: Option<&str>| v.and_then(|v| v.trim().parse::<u8>().ok()).unwrap_or(0);
                let (state, pct) = (n(parts.next()), n(parts.next()));
                if state <= 4 {
                    *shared.progress.lock().unwrap() = (state, pct.min(100));
                }
            }
            Some("9") => *shared.cwd.lock().unwrap() = Some(s[4..].trim_matches('"').to_string()),
            Some(_) => shared.events.lock().unwrap().push(TermEvent::Notify(s[2..].to_string())),
            None => {}
        },
        Some("777") if parts.next() == Some("notify") => {
            shared.events.lock().unwrap().push(TermEvent::Notify(parts.collect::<Vec<_>>().join(": ")));
        }
        Some("133") => {
            shared.integrated.store(true, Relaxed);
            let id = shared.mark_id.load(Relaxed);
            match parts.next() {
                Some("A") => {
                    let id = shared.mark_id.fetch_add(1, Relaxed) + 1;
                    term.set_hyperlink(tag(PROMPT, id));
                }
                Some("B") => term.set_hyperlink(tag(COMMAND, id)),
                Some("C") => term.set_hyperlink(None),
                Some("D") => {
                    term.set_hyperlink(None);
                    let o = match parts.next().and_then(|c| c.parse::<i32>().ok()) {
                        Some(0) => Outcome::Ok,
                        Some(_) => Outcome::Failed,
                        None => Outcome::Unknown,
                    };
                    shared.exits.lock().unwrap().insert(id, o);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Finds complete OSC strings in the byte stream, across read boundaries.
#[derive(Default)]
struct Scanner {
    state: Scan,
    buf: Vec<u8>,
}

#[derive(Default, PartialEq)]
enum Scan {
    #[default]
    Ground,
    Esc,
    Osc,
    OscEsc,
    /// Inside DCS, APC, PM or SOS, whose payload may contain anything.
    Other,
    OtherEsc,
}

impl Scanner {
    /// Offsets just past each OSC terminator, with the OSC's contents.
    fn scan(&mut self, data: &[u8]) -> Vec<(usize, Vec<u8>)> {
        let mut out = vec![];
        let mut i = 0;
        while i < data.len() {
            let b = data[i];
            match self.state {
                Scan::Ground => match data[i..].iter().position(|&b| b == 0x1b) {
                    Some(p) => {
                        i += p;
                        self.state = Scan::Esc;
                    }
                    None => break,
                },
                Scan::Esc => {
                    self.state = match b {
                        b']' => {
                            self.buf.clear();
                            Scan::Osc
                        }
                        b'P' | b'_' | b'^' | b'X' => Scan::Other,
                        0x1b => Scan::Esc,
                        _ => Scan::Ground,
                    }
                }
                Scan::Osc | Scan::OscEsc if b == 0x07 || (self.state == Scan::OscEsc && b == b'\\') => {
                    out.push((i + 1, std::mem::take(&mut self.buf)));
                    self.state = Scan::Ground;
                }
                Scan::Osc => match b {
                    0x1b => self.state = Scan::OscEsc,
                    0x18 | 0x1a => self.state = Scan::Ground,
                    _ if self.buf.len() < 8192 => self.buf.push(b),
                    _ => {}
                },
                Scan::OscEsc => {
                    // Not a terminator: the ESC began something new. Look at this byte again.
                    self.state = Scan::Esc;
                    continue;
                }
                Scan::Other => match b {
                    0x1b => self.state = Scan::OtherEsc,
                    0x18 | 0x1a => self.state = Scan::Ground,
                    _ => {}
                },
                Scan::OtherEsc => {
                    if b != b'\\' {
                        self.state = Scan::Esc;
                        continue;
                    }
                    self.state = Scan::Ground;
                }
            }
            i += 1;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use std::time::Duration;

    fn oscs(chunks: &[&[u8]]) -> Vec<String> {
        let mut s = Scanner::default();
        chunks.iter().flat_map(|c| s.scan(c)).map(|(_, o)| String::from_utf8(o).unwrap()).collect()
    }

    #[test]
    fn scanner() {
        assert_eq!(oscs(&[b"x\x1b]133;A\x07y\x1b]7;file://h/a\x1b\\z"]), ["133;A", "7;file://h/a"]);
        assert_eq!(oscs(&[b"\x1b", b"]13", b"3;B\x1b", b"\\"]), ["133;B"]);
        assert_eq!(oscs(&[b"\x1bP\x1b[1m]133;A\x07\x1b\\\x1b]9;hi\x07"]), ["9;hi"]);
        assert_eq!(oscs(&[b"\x1b]0;unterminated\x1b[31mred\x1b]133;C\x07"]), ["133;C"]);
        let mut s = Scanner::default();
        assert_eq!(s.scan(b"ab\x1b]1\x07cd")[0].0, 6);
    }

    #[test]
    fn decodes_paths() {
        assert_eq!(percent_decode("/a%20b/%C3%A9%zz"), "/a b/é%zz");
    }

    fn run(cmd: &str) -> Session {
        let text = serde_json::json!({ "profiles": { "list": [ { "name": "t", "commandline": cmd } ] } }).to_string();
        let s = Settings::from_text("/x".into(), text);
        Session::spawn(&s.profiles[0], " ", GridSize { cols: 40, rows: 10 }, (8, 16), Some("/"), &egui::Context::default())
    }
    fn wait_exit(s: &Session) -> Result<i32, i32> {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            if let Some(r) = s.shared.events.lock().unwrap().iter().find_map(|e| if let TermEvent::Exited(r) = e { Some(*r) } else { None })
            {
                return r;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the process never exited");
    }

    #[test]
    fn runs_programs_and_reports_exit() {
        let s = run("sh -c 'printf \"hi $TERM_PROGRAM $(pwd)\"; exit 3'");
        assert_eq!(wait_exit(&s), Ok(3));
        assert_eq!(s.text(), "hi casement /\n");
        assert_eq!(wait_exit(&run("sh -c 'kill -9 $$'")), Err(9));
        let bad = run("/no/such/program");
        assert_eq!(wait_exit(&bad), Ok(127));
        assert!(bad.text().contains("could not start"));
    }

    #[test]
    fn exit_is_noticed_while_a_background_job_holds_the_pty() {
        let s = run("sh -c 'sleep 3 & echo bye'");
        let t = Instant::now();
        assert_eq!(wait_exit(&s), Ok(0));
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(s.text().contains("bye"));
    }

    #[test]
    fn dropping_a_session_hangs_up_its_program() {
        let s = run("sleep 1000");
        let pid = s.pid.unwrap();
        drop(s);
        let t = Instant::now();
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(t.elapsed() < Duration::from_secs(5), "still running");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn marks_survive_scrolling_and_reflow() {
        let script = r"printf '\033]133;A\007$ \033]133;B\007first\033]133;C\007\n'; seq 1 30; printf '\033]133;D;0\007\033]133;A\007$ \033]133;B\007second cmd\033]133;C\007\nout\n\033]133;D;1\007\033]133;A\007$ \033]133;B\007'; printf '\033]9;4;1;42\007\033]7;file://host/usr\007'";
        let mut s = run(&format!("sh -c {}", crate::cli::quote(script)));
        let _ = wait_exit(&s);
        assert_eq!(*s.shared.progress.lock().unwrap(), (1, 42));
        assert_eq!(s.cwd().as_deref(), Some("/usr"));
        for cols in [40, 20, 60] {
            s.resize(GridSize { cols, rows: 7 }, (8, 16));
            let t = s.term.lock();
            let m = s.marks(&t);
            assert_eq!(m.iter().map(|m| m.outcome).collect::<Vec<_>>(), [Outcome::Ok, Outcome::Failed, Outcome::Unknown]);
            let get = |i, out| s.command_span(&t, &m, i, out).map(|(a, b)| t.bounds_to_string(a, b).trim().to_string());
            assert_eq!(get(0, false).as_deref(), Some("first"));
            assert_eq!(get(1, false).as_deref(), Some("second cmd"));
            assert_eq!(get(1, true).as_deref(), Some("out"));
            assert_eq!(get(0, true).unwrap().lines().count(), 30);
        }
        s.clear_marks();
        assert!(s.marks(&s.term.lock()).is_empty());
    }
}
