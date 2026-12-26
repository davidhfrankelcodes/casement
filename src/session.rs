//! One running program: its PTY, its emulated screen, and the threads that connect them.

use crate::cli::split_words;
use crate::settings::{Profile, expand};
use crate::sixel::{self, Image, Images};
use crate::snapshot::{Snapshot, Text};
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::{Flags, Hyperlink as CellLink};
use alacritty_terminal::term::color::COUNT;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, Handler, Hyperlink, Processor, Rgb, Timeout};
use eframe::egui;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

pub type Term = alacritty_terminal::Term<Proxy>;

/// Prompts and command lines are tagged in the grid itself, as private hyperlinks,
/// so marks follow their text through scrolling, reflow and history eviction.
const PROMPT: &str = "sashlight-prompt:";
const COMMAND: &str = "sashlight-command:";

/// Where the cursor is drawn, and how. `Term::renderable_content` knows too, but it panics when half
/// of a wide character is left behind in the first column.
pub fn cursor(t: &Term) -> (Point, CursorShape) {
    let mut p = t.grid().cursor.point;
    if p.column > 0 && t.grid()[p].flags.contains(Flags::WIDE_CHAR_SPACER) {
        p.column -= 1;
    }
    (p, if t.mode().contains(TermMode::SHOW_CURSOR) { t.cursor_style().shape } else { CursorShape::Hidden })
}

/// To be called after any output. Scrolling only part of the screen can move a view that is scrolled
/// back further than there is history.
fn stay_in_history(t: &mut Term) {
    if t.grid().display_offset() > t.history_size() {
        t.scroll_display(Scroll::Bottom);
        t.scroll_display(Scroll::Top);
    }
}

/// The rest of a tag of this kind. Saved text may still have those from before the program was renamed.
fn untag<'a>(uri: &'a str, kind: &str) -> Option<&'a str> {
    uri.strip_prefix(kind).or_else(|| uri.strip_prefix("casement-")?.strip_prefix(kind.strip_prefix("sashlight-")?))
}

/// Links that are really tags, which nobody should see.
pub fn is_private_uri(uri: &str) -> bool {
    is_mark_uri(uri) || sixel::is_tag(uri)
}

fn is_mark_uri(uri: &str) -> bool {
    untag(uri, PROMPT).or(untag(uri, COMMAND)).is_some()
}

pub enum TermEvent {
    Title(Option<String>),
    Bell,
    Copy(String),
    Notify(String),
    /// `Err` holds the signal that killed the process.
    Exited(Result<i32, i32>),
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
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
    /// Colors that the program has changed, by their index in the palette.
    colors: Mutex<HashMap<usize, Rgb>>,
    pub size: Mutex<WindowSize>,
    /// Bumped whenever output arrives.
    pub generation: AtomicU64,
    /// OSC 9;4 state (0 none, 1 normal, 2 error, 3 indeterminate, 4 paused) and percentage.
    pub progress: Mutex<(u8, u8)>,
    pub cwd: Mutex<Option<String>>,
    mark_id: AtomicU32,
    exits: Mutex<HashMap<u32, Outcome>>,
    pub integrated: AtomicBool,
    pub images: Mutex<Images>,
    fixed_images: AtomicBool,
    exit: Mutex<Exit>,
    ctx: egui::Context,
}

/// How the program ended, and who gets to hear about it.
#[derive(Default)]
struct Exit {
    status: Option<Result<i32, i32>>,
    /// Set once the session has moved to another window.
    relay: Option<File>,
}

/// Everything about a session that another process needs to carry on with it.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct State {
    pub screen: Snapshot,
    pid: Option<i32>,
    exited: bool,
    status: Option<Result<i32, i32>>,
    cwd: Option<String>,
    progress: (u8, u8),
    mark_id: u32,
    exits: Vec<(u32, Outcome)>,
    integrated: bool,
    images: Vec<Image>,
    /// Whether images go to the top left corner instead of the cursor (DECSDM).
    fixed_images: bool,
    /// Output that was read but not shown yet.
    unread: Vec<u8>,
}

/// What a pane showed, kept for the next time Sashlight starts.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Saved {
    text: Text,
    mark_id: u32,
    exits: Vec<(u32, Outcome)>,
}

/// Lines of history that are kept, whatever `historySize` allows.
const SAVED_HISTORY: usize = 10_000;

/// The descriptors that go with a `State` whose program is still running.
pub struct Fds {
    pub pty: OwnedFd,
    pub pidfd: OwnedFd,
    /// Delivers the exit status, for as long as the process that can collect it is around.
    pub status: OwnedFd,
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
                // A VT220 with sixel images and colors
                let s = if s == "\x1b[?6c" { "\x1b[?62;4;22c".into() } else { s };
                let _ = self.tx.send(s.into_bytes());
            }
            Event::ColorRequest(i, f) => {
                let set = self.shared.colors.lock().unwrap().get(&i).copied();
                if let Some(c) = set.or_else(|| self.shared.palette.lock().unwrap().get(i).copied()) {
                    let _ = self.tx.send(f(c).into_bytes());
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
    reader: Option<(OwnedFd, JoinHandle<Vec<u8>>)>,
}

fn local_time() -> String {
    let mut b = [0u8; 32];
    let n = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&libc::time(std::ptr::null_mut()), &mut tm);
        libc::strftime(b.as_mut_ptr().cast(), b.len(), c"%Y-%m-%d %H:%M".as_ptr(), &tm)
    };
    String::from_utf8_lossy(&b[..n]).into()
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
            colors: Default::default(),
            size: Mutex::new(win),
            generation: AtomicU64::new(1),
            progress: Default::default(),
            cwd: Default::default(),
            mark_id: AtomicU32::new(0),
            exits: Default::default(),
            integrated: AtomicBool::new(false),
            images: Default::default(),
            fixed_images: AtomicBool::new(false),
            exit: Default::default(),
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
                reader: None,
            },
            rx,
        )
    }

    /// Start the profile's program, below the text in `saved` if there is any.
    pub fn spawn(
        p: &Profile,
        word_delimiters: &str,
        size: GridSize,
        cell: (u16, u16),
        cwd: Option<&str>,
        saved: Option<Saved>,
        ctx: &egui::Context,
    ) -> Self {
        let saved = saved.filter(|s| !s.text.is_empty() && s.text.cols > 1 && s.text.rows > 0);
        let start = saved.as_ref().map_or(size, |s| GridSize { cols: s.text.cols, rows: s.text.rows });
        let (mut s, rx) = Self::blank(p, word_delimiters, start, cell, ctx);
        if let Some(v) = saved {
            v.text.restore(&mut s.term.lock());
            s.shared.mark_id.store(v.mark_id, Relaxed);
            s.shared.exits.lock().unwrap().extend(v.exits);
            s.resize(size, cell);
            s.print(&format!("\r\n\x1b[2m[Restored {}]\x1b[m\r\n", local_time()));
        }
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
            ("TERM_PROGRAM", "sashlight"),
            ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION")),
            ("SASHLIGHT_PROFILE_ID", &p.guid),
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
        let pid = pty.child().id() as i32;
        let started = pty.file().try_clone().and_then(|f| s.connect(f, rx, vec![]));
        let Ok(drained) = started else {
            s.fail(&line, "out of file descriptors");
            return s;
        };
        s.pid = Some(pid);
        // `pty` stays around to collect the exit status, but mustn't keep the terminal open: the
        // session may move to another window, and closing it there has to hang up the program.
        if let Ok(null) = File::open("/dev/null") {
            unsafe { libc::dup3(null.as_raw_fd(), fd, libc::O_CLOEXEC) };
        }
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
            shared.ended(if info.si_code == libc::CLD_EXITED { Ok(status) } else { Err(status) }, &drained);
            drop(pty);
        });
        s
    }

    /// Start moving bytes between a PTY and the screen. The result turns true when output has ended.
    fn connect(&mut self, pty: File, rx: Receiver<Vec<u8>>, unread: Vec<u8>) -> std::io::Result<Arc<AtomicBool>> {
        let (mut writer, reader) = (pty.try_clone()?, pty.try_clone()?);
        let (stopped, stop) = std::io::pipe()?;
        std::thread::spawn(move || {
            while let Ok(b) = rx.recv() {
                if writer.write_all(&b).is_err() {
                    break;
                }
            }
        });
        let drained = Arc::new(AtomicBool::new(false));
        let (term, shared, done, tx) = (self.term.clone(), self.shared.clone(), drained.clone(), self.tx.clone());
        let thread = std::thread::spawn(move || {
            let rest = read_loop(reader, &stopped.into(), unread, &term, &shared, &tx);
            done.store(true, Relaxed);
            rest
        });
        self.pty = Some(pty);
        self.reader = Some((stop.into(), thread));
        Ok(drained)
    }

    /// Copies the text when called, which may be on another thread.
    pub fn saver(&self) -> impl FnOnce() -> Saved + Send + 'static {
        let (term, shared) = (self.term.clone(), self.shared.clone());
        move || Saved {
            text: Text::take(&mut term.lock(), SAVED_HISTORY),
            mark_id: shared.mark_id.load(Relaxed),
            exits: shared.exits.lock().unwrap().iter().map(|(k, v)| (*k, *v)).collect(),
        }
    }

    /// Let go of the program without disturbing it, so another window can take over.
    /// On failure nothing has changed.
    pub fn detach(mut self) -> Result<(State, Option<Fds>), (Box<Self>, String)> {
        let mut fds = None;
        let mut unread = vec![];
        // Once the status is known the pid may be gone, and there is only the screen to move
        let ended = self.exited || self.shared.exit.lock().unwrap().status.is_some();
        let mut relay = None;
        if let (Some(pid), false) = (self.pid, ended) {
            let ready = (|| {
                let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
                if pidfd < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd) };
                let pty = self.pty.as_ref().ok_or(std::io::ErrorKind::NotFound)?.try_clone()?.into();
                let (status, relay) = std::io::pipe()?;
                Ok((Fds { pty, pidfd, status: status.into() }, File::from(OwnedFd::from(relay))))
            })();
            match ready {
                Ok((f, r)) => (fds, relay) = (Some(f), Some(r)),
                // It ended just now. The status is always known before the pid is given up
                Err(_) if self.shared.exit.lock().unwrap().status.is_some() => {}
                Err(e) => return Err((Box::new(self), e.to_string())),
            }
        }
        if let Some((stop, thread)) = self.reader.take() {
            drop(stop);
            unread = thread.join().unwrap_or_default();
        }
        if relay.is_some() {
            let mut exit = self.shared.exit.lock().unwrap();
            if exit.status.is_none() {
                exit.relay = relay;
            } else {
                fds = None;
            }
        }
        // From here on, dropping this session must not hang up the program
        self.pty = None;
        let status = self.shared.exit.lock().unwrap().status.filter(|_| !self.exited);
        let images = {
            let t = self.term.lock();
            self.shared.images.lock().unwrap().take(&t)
        };
        let state = State {
            screen: Snapshot::take(&mut self.term.lock()),
            pid: self.pid.filter(|_| fds.is_some()),
            exited: self.exited,
            status,
            cwd: self.shared.cwd.lock().unwrap().clone(),
            progress: *self.shared.progress.lock().unwrap(),
            mark_id: self.shared.mark_id.load(Relaxed),
            exits: self.shared.exits.lock().unwrap().iter().map(|(k, v)| (*k, *v)).collect(),
            integrated: self.shared.integrated.load(Relaxed),
            images,
            fixed_images: self.shared.fixed_images.load(Relaxed),
            unread,
        };
        Ok((state, fds))
    }

    /// Carry on with a program that another session let go of.
    pub fn attach(p: &Profile, word_delimiters: &str, state: State, fds: Option<Fds>, cell: (u16, u16), ctx: &egui::Context) -> Self {
        let size = GridSize { cols: state.screen.cols, rows: state.screen.rows };
        let (mut s, rx) = Self::blank(p, word_delimiters, size, cell, ctx);
        state.screen.restore(&mut s.term.lock());
        s.shared.note_colors(&s.term.lock());
        *s.shared.cwd.lock().unwrap() = state.cwd;
        *s.shared.progress.lock().unwrap() = state.progress;
        s.shared.mark_id.store(state.mark_id, Relaxed);
        s.shared.integrated.store(state.integrated, Relaxed);
        s.shared.images.lock().unwrap().put(state.images);
        s.shared.fixed_images.store(state.fixed_images, Relaxed);
        s.shared.exits.lock().unwrap().extend(state.exits);
        s.exited = state.exited;
        if let Some(r) = state.status {
            s.shared.ended(r, &AtomicBool::new(true));
        }
        let Some(fds) = fds else { return s };
        s.pid = state.pid;
        let drained = match s.connect(fds.pty.into(), rx, state.unread) {
            Ok(d) => d,
            Err(e) => {
                s.fail("the moved tab", &e.to_string());
                return s;
            }
        };
        let shared = s.shared.clone();
        std::thread::spawn(move || {
            let r = await_exit(fds.status.into(), &fds.pidfd);
            shared.ended(r, &drained);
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
        let mut t = self.term.lock();
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut *t, text.as_bytes());
        stay_in_history(&mut t);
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
            let id = (0..t.columns().min(4)).find_map(|c| untag(row[Column(c)].hyperlink()?.uri(), PROMPT)?.parse::<u32>().ok());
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
                if t.grid()[Line(l)][Column(c)].hyperlink().is_some_and(|h| untag(h.uri(), COMMAND).is_some()) {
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

impl Shared {
    /// Questions about colors are answered while the terminal is busy, so keep a copy at hand.
    fn note_colors(&self, t: &Term) {
        *self.colors.lock().unwrap() = (0..COUNT).filter_map(|i| Some((i, t.colors()[i]?))).collect();
    }

    /// The program has ended with this status, or signal.
    fn ended(&self, r: Result<i32, i32>, drained: &AtomicBool) {
        // Let the last output land first. A background job may hold the PTY open, so don't wait for long.
        for _ in 0..20 {
            if drained.load(Relaxed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut exit = self.exit.lock().unwrap();
        exit.status = Some(r);
        if let Some(f) = &mut exit.relay {
            let (kind, n) = match r {
                Ok(n) => (0u8, n),
                Err(n) => (1, n),
            };
            let _ = f.write_all(&[&[kind][..], &n.to_ne_bytes()].concat());
            return;
        }
        self.events.lock().unwrap().push(TermEvent::Exited(r));
        self.ctx.request_repaint();
    }
}

/// Wait for a program that isn't our child. Its parent sends the status, unless that is gone by
/// then, in which case the kernel is asked.
fn await_exit(mut status: File, pidfd: &OwnedFd) -> Result<i32, i32> {
    let mut b = [0u8; 5];
    if status.read_exact(&mut b).is_ok() {
        let n = i32::from_ne_bytes([b[1], b[2], b[3], b[4]]);
        return if b[0] == 0 { Ok(n) } else { Err(n) };
    }
    let mut p = libc::pollfd { fd: pidfd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    while unsafe { libc::poll(&mut p, 1, -1) } < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {}
    // struct pidfd_info, as of its first version. The status appears once init has reaped the program.
    #[repr(C)]
    #[derive(Default)]
    struct Info {
        mask: u64,
        cgroup: u64,
        ids: [u32; 11],
        exit_code: i32,
    }
    const GET_INFO: u64 = 3 << 30 | (size_of::<Info>() as u64) << 16 | 0xFF << 8 | 11;
    const EXIT: u64 = 1 << 3;
    for _ in 0..20 {
        let mut i = Info { mask: EXIT, ..Default::default() };
        if unsafe { libc::ioctl(pidfd.as_raw_fd(), GET_INFO as _, &mut i) } == 0 && i.mask & EXIT != 0 {
            let c = i.exit_code;
            return if libc::WIFSIGNALED(c) { Err(libc::WTERMSIG(c)) } else { Ok(libc::WEXITSTATUS(c)) };
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // Kernels before 6.15 can't say
    Ok(0)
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

/// Show output until it ends, or until the other end of `stop` closes. In that case, returns output
/// that was read but not shown, because the parser couldn't be left in the middle of a sequence.
fn read_loop(mut file: File, stop: &OwnedFd, unread: Vec<u8>, term: &FairMutex<Term>, shared: &Shared, tx: &Sender<Vec<u8>>) -> Vec<u8> {
    let mut buf = vec![0u8; 1 << 16];
    let mut parser: Processor = Processor::new();
    let mut scanner = Scanner::default();
    let show = |parser: &mut Processor, scanner: &mut Scanner, data: &[u8]| {
        let found = scanner.scan(data);
        {
            let mut t = term.lock();
            let mut from = 0;
            for (end, found) in found {
                parser.advance(&mut *t, &data[from..end]);
                from = end;
                match found {
                    Found::Osc(osc) => handle_osc(&osc, &mut t, shared),
                    Found::Csi(csi) => handle_csi(&csi, shared, tx),
                    Found::Reset => shared.fixed_images.store(false, Relaxed),
                    Found::Image(image) => {
                        // What comes before the image may still be held back, and it decides where the image goes
                        if parser.sync_timeout().pending_timeout() {
                            parser.stop_sync(&mut *t);
                        }
                        let size = *shared.size.lock().unwrap();
                        let fixed = shared.fixed_images.load(Relaxed);
                        shared.images.lock().unwrap().show(&mut t, image, (size.cell_width, size.cell_height), fixed);
                    }
                }
            }
            parser.advance(&mut *t, &data[from..]);
            stay_in_history(&mut t);
        }
        shared.generation.fetch_add(1, Relaxed);
        shared.ctx.request_repaint();
    };
    if !unread.is_empty() {
        show(&mut parser, &mut scanner, &unread);
    }
    let stop_sync = |parser: &mut Processor| {
        let mut t = term.lock();
        parser.stop_sync(&mut *t);
        stay_in_history(&mut t);
    };
    let pty = file.as_raw_fd();
    let poll = |stop_fd: i32, timeout: i32| {
        let fd = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let mut p = [fd(pty), fd(stop_fd)];
        unsafe { libc::poll(p.as_mut_ptr(), 2, timeout) };
        (p[0].revents != 0, p[1].revents != 0)
    };
    let mut stopping = 0;
    loop {
        if stopping > 0 {
            // An image can take long to arrive, and nothing of it is shown until then
            if let Some(image) = scanner.unfinished_image() {
                stop_sync(&mut parser);
                return image;
            }
            // Nothing more to read means the last sequence is complete, unless it visibly isn't
            let wait = if scanner.state == Scan::Ground { 0 } else { 50 };
            if stopping > 64 || !poll(-1, wait).0 {
                stop_sync(&mut parser);
                return vec![];
            }
            stopping += 1;
        } else if !parser.sync_timeout().pending_timeout() {
            let (data, stop) = poll(stop.as_raw_fd(), -1);
            if stop {
                stopping = 1;
                continue;
            }
            if !data {
                continue;
            }
        }
        // While a synchronized update is open, wake up at its deadline even if nothing arrives.
        if parser.sync_timeout().pending_timeout() {
            let left = parser.sync_timeout().sync_timeout().map_or(0, |t| t.saturating_duration_since(Instant::now()).as_millis() as i32);
            let (data, stop) = poll(stop.as_raw_fd(), left + 1);
            if stop && stopping == 0 {
                stopping = 1;
                continue;
            }
            if !data {
                stop_sync(&mut parser);
                shared.generation.fetch_add(1, Relaxed);
                shared.ctx.request_repaint();
                continue;
            }
        }
        let n = match file.read(&mut buf) {
            Ok(0) => return vec![],
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return vec![],
        };
        // A program that never pauses can be interrupted after any line or string, such as an image
        if stopping > 0
            && let Some(i) = (0..n).rev().find(|&i| buf[i] == b'\n' || (i > 0 && buf[i - 1..=i] == *b"\x1b\\"))
        {
            show(&mut parser, &mut scanner, &buf[..=i]);
            if scanner.state == Scan::Ground {
                stop_sync(&mut parser);
                return buf[i + 1..n].to_vec();
            }
            show(&mut parser, &mut scanner, &buf[i + 1..n]);
            continue;
        }
        show(&mut parser, &mut scanner, &buf[..n]);
    }
}

/// The OSC sequences alacritty_terminal has no notion of.
fn handle_osc(osc: &[u8], term: &mut Term, shared: &Shared) {
    let s = String::from_utf8_lossy(osc);
    let mut parts = s.split(';');
    let tag = |prefix: &str, id: u32| Some(Hyperlink { id: Some(format!("{prefix}{id}")), uri: format!("{prefix}{id}") });
    match parts.next() {
        Some("7") => {
            let rest = s.get(2..).unwrap_or("");
            let (host, path) = rest.strip_prefix("file://").map_or(("", rest), |r| r.split_at(r.find('/').unwrap_or(r.len())));
            // Over ssh, it is a folder on another machine
            if is_this_machine(host) {
                *shared.cwd.lock().unwrap() = Some(percent_decode(path));
            }
        }
        Some("9") => match parts.next() {
            Some("4") => {
                let n = |v: Option<&str>| v.and_then(|v| v.trim().parse::<u8>().ok()).unwrap_or(0);
                let (state, pct) = (n(parts.next()), n(parts.next()));
                if state <= 4 {
                    *shared.progress.lock().unwrap() = (state, pct.min(100));
                }
            }
            Some("9") => *shared.cwd.lock().unwrap() = Some(s.get(4..).unwrap_or("").trim_matches('"').to_string()),
            Some(_) => shared.events.lock().unwrap().push(TermEvent::Notify(s[2..].to_string())),
            None => {}
        },
        Some("4" | "10" | "11" | "12" | "104" | "110" | "111" | "112") => shared.note_colors(term),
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

/// What programs ask before they send images, as far as alacritty_terminal has no answer.
fn handle_csi(csi: &str, shared: &Shared, tx: &Sender<Vec<u8>>) {
    let size = *shared.size.lock().unwrap();
    let (w, h) = (size.cell_width as u32, size.cell_height as u32);
    let reply = |s: String| {
        let _ = tx.send(s.into_bytes());
    };
    if csi == "16t" {
        return reply(format!("\x1b[6;{h};{w}t"));
    }
    let Some(kind) = csi.chars().last() else { return };
    let n: Vec<u32> = csi.trim_start_matches('?').trim_end_matches(kind).split(';').map(|n| n.parse().unwrap_or(0)).collect();
    match kind {
        'h' | 'l' => shared.fixed_images.store(kind == 'h', Relaxed),
        // The number of colors, and the largest image
        'S' => match (n.first(), n.get(1)) {
            (Some(1), Some(1..=4)) => reply("\x1b[?1;0;256S".into()),
            (Some(2), Some(1..=4)) => reply(format!("\x1b[?2;0;{};{}S", w * size.num_cols as u32, h * size.num_lines as u32)),
            (Some(1 | 2), _) => reply(format!("\x1b[?{};2S", n[0])),
            _ => reply(format!("\x1b[?{};1S", n[0])),
        },
        _ => {}
    }
}

fn is_this_machine(host: &str) -> bool {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let short = |h: &str| h.trim().split('.').next().unwrap_or("").to_lowercase();
    host.is_empty() || short(host) == "localhost" || host == "127.0.0.1" || short(host) == short(&name)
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

/// Something in the output that alacritty_terminal doesn't deal with.
enum Found {
    Osc(Vec<u8>),
    /// A control sequence without its ESC [.
    Csi(String),
    Image(Image),
    Reset,
}

/// The most bytes of an image. Longer ones are ignored.
const MAX_IMAGE: usize = 64 << 20;

/// Finds complete OSC strings, images and some control sequences in the byte stream, across read boundaries.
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
    Csi,
    Osc,
    OscEsc,
    /// Inside the parameters of a DCS.
    Dcs,
    Sixel,
    SixelEsc,
    /// Inside DCS, APC, PM or SOS, whose payload may contain anything.
    Other,
    OtherEsc,
}

impl Scanner {
    /// What was read of an image that isn't complete, from its beginning.
    fn unfinished_image(&mut self) -> Option<Vec<u8>> {
        let end: &[u8] = match self.state {
            Scan::Sixel => b"",
            Scan::SixelEsc => b"\x1b",
            _ => return None,
        };
        self.state = Scan::Ground;
        Some([b"\x1bP", &std::mem::take(&mut self.buf)[..], end].concat())
    }

    /// What was found, with the offsets just past each.
    fn scan(&mut self, data: &[u8]) -> Vec<(usize, Found)> {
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
                        b'[' => {
                            self.buf.clear();
                            Scan::Csi
                        }
                        b'P' => {
                            self.buf.clear();
                            Scan::Dcs
                        }
                        b'c' => {
                            out.push((i + 1, Found::Reset));
                            Scan::Ground
                        }
                        b'_' | b'^' | b'X' => Scan::Other,
                        0x1b => Scan::Esc,
                        _ => Scan::Ground,
                    }
                }
                Scan::Osc | Scan::OscEsc if b == 0x07 || (self.state == Scan::OscEsc && b == b'\\') => {
                    out.push((i + 1, Found::Osc(std::mem::take(&mut self.buf))));
                    self.state = Scan::Ground;
                }
                Scan::Csi => match b {
                    0x1b => self.state = Scan::Esc,
                    0x18 | 0x1a => self.state = Scan::Ground,
                    0x20..=0x3f if self.buf.len() < 32 => self.buf.push(b),
                    0x20..=0x3f => {}
                    0x40..=0x7e => {
                        self.state = Scan::Ground;
                        self.buf.push(b);
                        let s = String::from_utf8_lossy(&self.buf);
                        let mode = |s: &str| s.split(';').any(|n| n == "80");
                        let ours = match b {
                            b't' => s == "16t",
                            b'S' => s.starts_with('?'),
                            b'h' | b'l' => s.strip_prefix('?').is_some_and(|s| mode(&s[..s.len() - 1])),
                            _ => false,
                        };
                        if ours {
                            out.push((i + 1, Found::Csi(s.into_owned())));
                        }
                    }
                    _ => {}
                },
                Scan::Dcs => match b {
                    0x1b => self.state = Scan::OtherEsc,
                    0x18 | 0x1a => self.state = Scan::Ground,
                    b'q' => {
                        self.buf.push(b);
                        self.state = Scan::Sixel;
                    }
                    b'0'..=b'9' | b';' if self.buf.len() < 64 => self.buf.push(b),
                    _ => self.state = Scan::Other,
                },
                Scan::Sixel => {
                    let n = data[i..].iter().position(|b| matches!(b, 0x1b | 0x18 | 0x1a)).unwrap_or(data.len() - i);
                    if self.buf.len() + n > MAX_IMAGE {
                        self.buf = vec![];
                        self.state = Scan::Other;
                        continue;
                    }
                    self.buf.extend_from_slice(&data[i..i + n]);
                    i += n;
                    match data.get(i) {
                        Some(0x1b) => self.state = Scan::SixelEsc,
                        Some(_) => self.state = Scan::Ground,
                        None => {}
                    }
                }
                Scan::SixelEsc => {
                    let dcs = std::mem::take(&mut self.buf);
                    if b != b'\\' {
                        self.state = Scan::Esc;
                        continue;
                    }
                    self.state = Scan::Ground;
                    out.extend(sixel::decode(&dcs).map(|image| (i + 1, Found::Image(image))));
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
pub mod tests {
    use super::*;
    use crate::settings::Settings;
    use std::time::Duration;

    fn oscs(chunks: &[&[u8]]) -> Vec<String> {
        let mut s = Scanner::default();
        chunks
            .iter()
            .flat_map(|c| s.scan(c))
            .map(|(_, f)| match f {
                Found::Osc(o) => String::from_utf8(o).unwrap(),
                Found::Csi(s) => s,
                Found::Image(i) => format!("{}x{}", i.width, i.height),
                Found::Reset => "reset".into(),
            })
            .collect()
    }

    #[test]
    fn scanner() {
        assert_eq!(oscs(&[b"x\x1b]133;A\x07y\x1b]7;file://h/a\x1b\\z"]), ["133;A", "7;file://h/a"]);
        assert_eq!(oscs(&[b"\x1b", b"]13", b"3;B\x1b", b"\\"]), ["133;B"]);
        assert_eq!(oscs(&[b"\x1bP\x1b[1m]133;A\x07\x1b\\\x1b]9;hi\x07"]), ["9;hi"]);
        assert_eq!(oscs(&[b"\x1b]0;unterminated\x1b[31mred\x1b]133;C\x07"]), ["133;C"]);
        assert_eq!(oscs(&[b"\x1bP0;1", b";0q\"1;1#", b"1!20~-~\x1b", b"\\\x1b]9;a\x07"]), ["20x12", "9;a"]);
        assert_eq!(oscs(&[b"\x1bP+q544e\x1b\\\x1bP$qm\x1b\\\x1bPq~\x18\x1b]9;a\x07"]), ["9;a"]);
        assert_eq!(oscs(&[b"\x1b[16t\x1b[?2;1;0S\x1b[3S\x1b[?25;", b"80h\x1b[?25l\x1b[80h\x1bc"]), ["16t", "?2;1;0S", "?25;80h", "reset"]);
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
        Session::spawn(&s.profiles[0], " ", GridSize { cols: 40, rows: 10 }, (8, 16), Some("/"), None, &egui::Context::default())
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
        assert_eq!(s.text(), "hi sashlight /\n");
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
        let script = r"printf '\033]133;A\007$ \033]133;B\007first\033]133;C\007\n'; seq 1 30; printf '\033]133;D;0\007\033]133;A\007$ \033]133;B\007second cmd\033]133;C\007\nout\n\033]133;D;1\007\033]133;A\007$ \033]133;B\007'; printf '\033]9;4;1;42\007\033]7;file://localhost/usr\007'";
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

    /// What moving to another window does: pack, serialize, unpack, carry on.
    fn moved(s: Session) -> Session {
        let (state, fds) = s.detach().unwrap_or_else(|(_, e)| panic!("{e}"));
        let bytes = postcard::to_stdvec(&state).unwrap();
        let p = Settings::from_text("/x".into(), "{}".into()).profiles[0].clone();
        Session::attach(&p, " ", postcard::from_bytes(&bytes).unwrap(), fds, (8, 16), &egui::Context::default())
    }
    fn see(s: &Session, what: &str) {
        let t = Instant::now();
        while !s.text().contains(what) {
            assert!(t.elapsed() < Duration::from_secs(10), "waiting for {what:?} in:\n{}", s.text());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_moved_program_keeps_running_and_reports_its_exit() {
        let s = run("sh -c 'seq 1 50; echo ready; read a; echo got $a; read b; exit 7'");
        see(&s, "ready");
        let before = s.text();
        let s = moved(s);
        assert_eq!(s.text(), before);
        s.write("one\n");
        see(&s, "got one");
        let mut s = moved(moved(s));
        s.resize(GridSize { cols: 30, rows: 5 }, (8, 16));
        assert!(s.text().starts_with("1\n2\n"));
        s.write("two\n");
        assert_eq!(wait_exit(&s), Ok(7));
    }

    #[test]
    fn moving_loses_no_output() {
        let mut s = run(r#"sh -c 'i=0; while [ $i -lt 60000 ]; do i=$((i+1)); printf "\033[3%dmn%dé\033[m\n" $((i%8)) $i; done; read x'"#);
        for n in [500, 20000, 40000] {
            see(&s, "n");
            let t = Instant::now();
            let last =
                |s: &Session| s.text().lines().rev().find_map(|l| l.strip_prefix('n')?.strip_suffix('é')?.parse::<u32>().ok()).unwrap_or(0);
            while last(&s) < n {
                assert!(t.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(1));
            }
            s = moved(s);
        }
        see(&s, "n60000é");
        let nums: Vec<u32> = s
            .text()
            .lines()
            .map(|l| l.strip_prefix('n').and_then(|l| l.strip_suffix('é')).unwrap_or_else(|| panic!("{l:?}")).parse().unwrap())
            .collect();
        assert!(nums.len() > 5000 && nums.windows(2).all(|w| w[1] == w[0] + 1));
    }

    #[test]
    fn moving_keeps_modes_colors_marks_and_both_screens() {
        let script = r"printf '\033]133;A\007$ \033]133;B\007cmd\033]133;C\007\nshell text\n\033]133;D;1\007\033]133;A\007\033[31;1mred\033[4 q\033[?2004h\033]10;#102030\007\033[?1049h\033[2J\033[3;5Hfull 漢字\033[?1h\033[?1002h\033[?1006h\033[?25l\033[>5u'; read x; printf '\033[<u\033[?1049l'; read x";
        let s = run(&format!("sh -c {}", crate::cli::quote(script)));
        see(&s, "漢字");
        std::thread::sleep(Duration::from_millis(50));
        let look = |s: &Session| {
            let t = s.term.lock();
            let c = &t.grid().cursor;
            let cells: Vec<_> = t.grid().iter_from(Point::new(t.topmost_line() - 1, t.last_column())).map(|c| c.cell.clone()).collect();
            (*t.mode(), c.point, c.template.clone(), cells, t.colors()[256], t.cursor_style())
        };
        let before = look(&s);
        assert!(before.0.contains(TermMode::ALT_SCREEN | TermMode::MOUSE_DRAG | TermMode::DISAMBIGUATE_ESC_CODES));
        let s = moved(s);
        assert!(before == look(&s));
        s.write("\n");
        see(&s, "shell text");
        let t = s.term.lock();
        let m = s.marks(&t);
        assert_eq!(m.iter().map(|m| m.outcome).collect::<Vec<_>>(), [Outcome::Failed, Outcome::Unknown]);
        assert_eq!(*t.mode() & TermMode::KITTY_KEYBOARD_PROTOCOL, TermMode::NONE);
        assert!(t.grid().cursor.template.flags.contains(alacritty_terminal::term::cell::Flags::BOLD));
    }

    /// Save, close, and start `cmd` below what was saved.
    fn reopened(s: Session, cmd: &str, size: GridSize) -> Session {
        let bytes = postcard::to_stdvec(&s.saver()()).unwrap();
        drop(s);
        let text = serde_json::json!({ "profiles": { "list": [ { "name": "t", "commandline": cmd } ] } }).to_string();
        let p = Settings::from_text("/x".into(), text).profiles[0].clone();
        Session::spawn(&p, " ", size, (8, 16), Some("/"), Some(postcard::from_bytes(&bytes).unwrap()), &egui::Context::default())
    }

    #[test]
    fn text_comes_back_above_a_new_program() {
        let long = "x".repeat(60);
        let s = run(&format!(r#"sh -c 'seq 1 50; echo {long}; printf "\033]133;A\007\033[31;1;4mred\033[?25l\033[?2004h"; read x'"#));
        see(&s, "red");
        // Wider and taller, so that the wrapped line joins up again
        let s = reopened(s, "sh -c 'echo fresh; read x'", GridSize { cols: 80, rows: 20 });
        see(&s, "fresh");
        let text = s.text();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[..50].join(" "), (1..=50).map(|i| i.to_string()).collect::<Vec<_>>().join(" "));
        assert_eq!(lines[50..52], [long.as_str(), "red"]);
        assert!(lines[52].starts_with("[Restored 20") && lines[53..] == ["fresh"], "{text}");
        {
            let t = s.term.lock();
            assert_eq!(s.marks(&t).len(), 1);
            // Nothing carries over to the new program
            assert!(t.mode().contains(TermMode::SHOW_CURSOR) && !t.mode().contains(TermMode::BRACKETED_PASTE));
            let above: Line = t.grid().cursor.point.line - 1;
            assert!(t.grid()[above][Column(0)].flags.is_empty());
        }
        // New marks mustn't be taken for old ones
        s.mark_here();
        assert_eq!(s.marks(&s.term.lock()).len(), 2);
        // And again, narrower
        let s = reopened(s, "echo third", GridSize { cols: 30, rows: 5 });
        see(&s, "third");
        assert_eq!(s.text().matches("[Restored").count(), 2);
        assert!(s.text().starts_with("1\n2\n"));
        // Nothing was printed, so nothing is announced
        let s = reopened(run("sleep 5"), "echo hi", GridSize { cols: 30, rows: 5 });
        see(&s, "hi");
        assert_eq!(s.text(), "hi\n");
    }

    #[test]
    fn saving_does_not_disturb_a_full_screen_program() {
        let s = run(
            r#"sh -c 'seq 1 30; echo shell; printf "\033[?1049h\033[2J\033[3;5Hfull\033[?1h\033[?1002h\033[>5u\033[31m\033[?25l"; read x; printf "more"; read x; printf "\033[?1049l"; read x'"#,
        );
        see(&s, "full");
        std::thread::sleep(Duration::from_millis(50));
        s.term.lock().selection = Some(alacritty_terminal::selection::Selection::new(
            alacritty_terminal::selection::SelectionType::Lines,
            Point::new(Line(2), Column(4)),
            alacritty_terminal::index::Side::Left,
        ));
        let look = |s: &Session| {
            let t = s.term.lock();
            let cells: Vec<_> = t.grid().iter_from(Point::new(Line(-1), t.last_column())).map(|c| c.cell.clone()).collect();
            (*t.mode(), t.grid().cursor.point, t.grid().cursor.template.clone(), cells, t.selection_to_string())
        };
        let before = look(&s);
        let saved = s.saver()();
        assert!(before == look(&s) && before.4.is_some());
        s.write("\n");
        see(&s, "more");
        s.write("\n");
        see(&s, "shell");
        assert!(s.text().starts_with("1\n2\n") && !s.text().contains("full"));
        // What gets saved is the shell's screen
        let p = Settings::from_text("/x".into(), "{}".into()).profiles[0].clone();
        let (b, _) = Session::blank(&p, " ", s.size, (8, 16), &egui::Context::default());
        saved.text.restore(&mut b.term.lock());
        assert!(b.text().ends_with("30\nshell\n") && b.text().starts_with("1\n2\n"), "{}", b.text());
    }

    /// Files written by one version are read by the next. If this fails, raise `state::FORMAT`.
    /// The image cells of the screen and history, as (line, column, image column, image row).
    fn tags(s: &Session) -> Vec<(i32, usize, usize, usize)> {
        let t = s.term.lock();
        let all = (t.topmost_line().0..=t.bottommost_line().0).flat_map(|l| (0..t.columns()).map(move |c| (l, c)));
        all.filter_map(|(l, c)| sixel::at(&t.grid()[Line(l)][Column(c)]).map(|(_, x, y)| (l, c, x, y))).collect()
    }

    /// A shell command that shows a red image of this many pixels. Cells are 8 by 16.
    fn red(w: usize, h: usize) -> String {
        assert_eq!(h % 6, 0);
        format!("\\033P0;1q\\0421;1;{w};{h}#1;2;100;0;0{}\\033\\134", format!("#1!{w}~-").repeat(h / 6))
    }

    #[test]
    fn images_scroll_and_are_overwritten_like_text() {
        // 3 by 3 cells at column 2, on the last of 10 lines
        let s = run(&format!("sh -c 'printf \"\\033[10;3H{}\\r\\nabc\"'", red(20, 42)));
        see(&s, "abc");
        let mut want: Vec<_> = (0..9).map(|i| (6 + i / 3, 2 + i as usize % 3, i as usize % 3, i as usize / 3)).collect();
        assert_eq!(tags(&s), want);
        assert_eq!(s.term.lock().grid().cursor.point.line, Line(9));
        // The text went below the image. Now over the middle of it, and then all of it into the history
        s.print("\x1b[8;4Hx");
        want.remove(4);
        assert_eq!(tags(&s), want);
        s.print("\x1b[10;1H\n\n\n\n\n\n\n\n");
        want.iter_mut().for_each(|t| t.0 -= 8);
        assert_eq!(tags(&s), want);
        assert_eq!(s.shared.images.lock().unwrap().visible().len(), 1);
    }

    #[test]
    fn images_can_stay_in_the_corner() {
        let s = run(&format!("sh -c 'printf \"\\033[?80h\\033[5;5H{}here\"'", red(16, 36)));
        see(&s, "here");
        assert_eq!(tags(&s), [(0, 0, 0, 0), (0, 1, 1, 0), (1, 0, 0, 1), (1, 1, 1, 1), (2, 0, 0, 2), (2, 1, 1, 2)]);
        assert!(s.text().lines().nth(4).unwrap().starts_with("    here"), "{}", s.text());
    }

    #[test]
    fn images_come_after_text_that_is_held_back() {
        let s = run(&format!("sh -c 'printf \"\\033[?2026h\\033[4;1Hab{}\\033[?2026l\\r\\nend\"'", red(8, 12)));
        see(&s, "end");
        assert_eq!(tags(&s), [(3, 2, 0, 0)]);
    }

    #[test]
    fn images_on_a_color_are_cut_off_by_a_narrow_window() {
        let mut s = run(&format!("sh -c 'printf \"\\033[44m{}\\033[m\\r\\nend\"; read x'", red(160, 36)));
        see(&s, "end");
        s.resize(GridSize { cols: 12, rows: 10 }, (8, 16));
        let want: Vec<_> = (0..36).map(|i| (i / 12, i as usize % 12, i as usize % 12, i as usize / 12)).collect();
        assert_eq!(tags(&s), want);
    }

    #[test]
    fn unused_images_are_dropped() {
        let (w, h) = (1200, 1200);
        let s = run("cat");
        let image = || sixel::decode(format!("0;1q\"1;1;{w};{h}#1~").as_bytes()).unwrap();
        for i in 0..40 {
            let mut t = s.term.lock();
            t.grid_mut().cursor.point = Point::new(Line(0), Column(0));
            s.shared.images.lock().unwrap().show(&mut t, image(), (200, 200), i % 2 == 0);
        }
        // Each is 5.8 MB, and the unused ones go whenever 64 MB have come together
        let n = s.shared.images.lock().unwrap().visible().len();
        assert!((1..=13).contains(&n), "{n}");
    }

    #[test]
    fn a_moved_terminal_keeps_its_images() {
        let s = run(&format!("sh -c 'printf \"{}\\r\\nready\"; read x'", red(20, 42)));
        see(&s, "ready");
        let (before, pixels) = (tags(&s), |s: &Session| {
            let v = s.shared.images.lock().unwrap().visible();
            v.into_iter().map(|(id, i)| (id, i.width, i.rgba.clone())).collect::<Vec<_>>()
        });
        let was = pixels(&s);
        assert_eq!((before.len(), was.len()), (9, 1));
        let s = moved(s);
        assert_eq!(tags(&s), before);
        assert!(pixels(&s) == was);
    }

    #[test]
    fn moving_in_the_middle_of_an_image_loses_nothing() {
        // Far more than is read before giving up on the end of a sequence
        let piece = r"#1!20~\$".repeat(500);
        let mut s = run(&format!(
            "sh -c 'printf \"\\033P9;1q\"; i=0; while [ $i -lt 1500 ]; do i=$((i+1)); printf \"{piece}\"; done; printf \"\\033\\134\\r\\nend\"; read x'"
        ));
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(3));
            s = moved(s);
            assert_eq!(s.text().trim(), "", "too late, or part of the image is shown");
        }
        see(&s, "end");
        assert_eq!((s.text().trim(), tags(&s).len()), ("end", 3));
    }

    #[test]
    fn saved_text_has_no_images() {
        let p = Settings::from_text("/x".into(), "{}".into()).profiles[0].clone();
        let s = run(&format!("sh -c 'printf \"a{}b\\r\\nready\"'", red(20, 42)));
        see(&s, "ready");
        let saved = s.saver()();
        assert!(!tags(&s).is_empty());
        let mut t = Session::blank(&p, " ", s.size, (8, 16), &egui::Context::default()).0;
        saved.text.restore(&mut t.term.lock());
        assert_eq!(tags(&t), []);
        assert!(t.text().contains("ready") && t.text().starts_with('a'), "{}", t.text());
        t.exited = true;
    }

    #[test]
    fn programs_can_ask_about_images() {
        let ask = "\\033[c\\033[16t\\033[?1;1;0S\\033[?2;1;0S\\033[?9;1;0S";
        let s = run(&format!("sh -c 'stty raw -echo; printf \"{ask}\"; head -c 53 | tr \"\\033\" E; printf .'"));
        see(&s, ".");
        let text = s.text().replace('\n', "");
        assert!(text.contains("E[?62;4;22cE[6;16;8tE[?1;0;256SE[?2;0;320;160SE[?9;1S"), "{text}");
    }

    #[test]
    fn marks_from_before_the_new_name_still_work() {
        let p = Settings::from_text("/x".into(), "{}".into()).profiles[0].clone();
        let found = |name: &str| {
            let (s, _) = Session::blank(&p, " ", GridSize { cols: 20, rows: 6 }, (8, 16), &egui::Context::default());
            let tag = |kind: &str, text: &str| format!("\x1b]8;id=1;{name}-{kind}:1\x07{text}\x1b]8;;\x07");
            s.print(&format!("before\r\n{}{}\r\nout", tag("prompt", "$ "), tag("command", "ls -l")));
            let term = s.term.lock();
            let marks = s.marks(&term);
            (marks.iter().map(|m| m.line).collect::<Vec<_>>(), s.command_span(&term, &marks, 0, false))
        };
        assert_eq!(found("casement"), found("sashlight"));
        let command = Some((Point::new(Line(1), Column(2)), Point::new(Line(1), Column(6))));
        assert_eq!(found("casement"), (vec![1], command));
        for name in ["casement", "sashlight"] {
            assert!(is_mark_uri(&format!("{name}-prompt:1")) && is_mark_uri(&format!("{name}-command:1")));
        }
        assert!(!is_mark_uri("https://example.com/casement-prompt:1") && !is_mark_uri("prompt:1"));
    }

    #[test]
    fn saved_text_keeps_its_format() {
        let p = Settings::from_text("/x".into(), "{}".into()).profiles[0].clone();
        let (s, _) = Session::blank(&p, " ", GridSize { cols: 8, rows: 2 }, (8, 16), &egui::Context::default());
        s.print("a\x1b[1;31mb\x1b[48;2;1;2;3mc\x1b[m\r\n\x1b]8;id=i;x:y\x07l\x1b]8;;\x07\u{e9}\u{301}");
        s.shared.exits.lock().unwrap().insert(3, Outcome::Failed);
        let hex: String = postcard::to_stdvec(&s.saver()()).unwrap().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "08020002030120001000110000016101200001001102000162012000010101020302000163020120001000110001000001016903783a79016c01200010001100010102cc81000002c3a90202012000100011000000000000000000012000100011000000000000000000010302"
        );
    }

    #[test]
    fn a_program_that_ends_during_the_move_still_reports_it() {
        for ms in [0, 2, 5, 10, 20] {
            let s = run(&format!("sh -c 'sleep 0.0{ms:02}; exit 4'"));
            std::thread::sleep(Duration::from_millis(ms + 3));
            assert_eq!(wait_exit(&moved(s)), Ok(4), "{ms}");
        }
    }

    #[test]
    fn closing_a_moved_session_ends_everything_in_it() {
        // The shell ignores the signal sent to it, so only the terminal closing can end the read
        let s = run("sh -c 'trap \"\" HUP; echo up; read x; echo done >&2; exec sleep 0.01'");
        see(&s, "up");
        let pid = s.pid.unwrap();
        drop(moved(s));
        let t = Instant::now();
        while std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z")) {
            assert!(t.elapsed() < Duration::from_secs(5), "still running");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
