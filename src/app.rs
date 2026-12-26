//! The window: its state, what happens every frame, and how it is laid out.

mod actions;
mod overlays;
mod saving;
mod tab_bar;
mod windows;

pub use tab_bar::paint_profile_icon;

use crate::actions::{Action, Body, Command};
use crate::input::{Bridge, KeyEv};
use crate::ipc;
use crate::palette::Palette;
use crate::pane::{Pane, PaneEvent, ViewEnv, open_url};
use crate::place;
use crate::session::{GridSize, Saved, TermEvent};
use crate::settings::{
    self, CloseButton, CloseOnExit, Color, FirstWindow, LaunchMode, Profile, Settings, TabPosition, TabSwitcher, TabWidth, Theme,
    WindowButtons, profile_for_args,
};
use crate::settings_ui::SettingsUi;
use crate::snippets::{self, Outcome, SnippetsPane};
use crate::text::Engine;
use crate::transfer::{self, Package};
use crate::tree::{Dir, GAP, Node, PaneId};
use crate::{cli, clip, quake, state};
use alacritty_terminal::grid::Scroll;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Key as EKey, Pos2, Rect, Sense, Stroke, Ui, ViewportCommand, pos2, vec2,
};
use overlays::Dialog;
use saving::{LastSave, Start};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};
use winit::keyboard::{Key, KeyCode, NamedKey};

pub const TAB_BAR: f32 = 40.0;

/// From the left of a 16 point icon to the text after it, in tabs, menus and settings.
pub const ICON_STEP: f32 = 24.0;

const ACCENT: Color32 = Color32::from_rgb(0x4C, 0xA0, 0xE0);

pub struct Tab {
    pub id: u64,
    pub title: Option<String>,
    pub color: Option<Color>,
    /// `None` for the settings tab.
    pub root: Option<Node>,
    pub panes: BTreeMap<PaneId, Pane>,
    pub focus: PaneId,
    history: Vec<PaneId>,
    pub zoomed: bool,
    pub broadcast: bool,
    used: u64,
    pub bell: bool,
}

impl Tab {
    pub fn title(&self) -> String {
        self.title.clone().unwrap_or_else(|| self.panes.get(&self.focus).map_or("Settings".into(), Pane::title))
    }
    pub fn pane(&mut self) -> Option<&mut Pane> {
        self.panes.get_mut(&self.focus)
    }
    /// The pane that a `moveFocus` or `swapPane` direction leads to.
    fn toward(&self, direction: &str) -> Option<PaneId> {
        let root = self.root.as_ref()?;
        let leaves = root.leaves();
        let (n, at) = (leaves.len(), leaves.iter().position(|l| *l == self.focus)?);
        match direction {
            "previous" => self.history.last().copied(),
            "nextInOrder" => Some(leaves[(at + 1) % n]),
            "previousInOrder" => Some(leaves[(at + n - 1) % n]),
            "first" => Some(leaves[0]),
            d => root.neighbor(self.focus, Dir::parse(d)?),
        }
    }
    fn color(&self) -> Option<Color> {
        self.color.or_else(|| self.panes.get(&self.focus)?.profile.tab_color)
    }
}

struct Drag {
    tab: u64,
    /// Where in the tab it was picked up.
    grab: f32,
    at: Pos2,
}

/// What a new window starts out with.
pub enum Origin {
    Nothing,
    /// A tab from another window.
    Tab(Package),
    /// A window from last time, by the id it was saved under, and how it gets to where it was.
    Window(String, Option<place::Placing>),
}

/// Tells a window started to restore another one which that is.
pub const RESTORE_ENV: &str = "SASHLIGHT_RESTORE";

/// How long settings.json has to stay the same before it is read again.
const SETTLE: Duration = Duration::from_millis(120);

pub struct App {
    pub settings: Settings,
    pub engine: Engine,
    images: HashMap<String, Option<egui::TextureHandle>>,
    pub bridge: Arc<Bridge>,
    pub server: Option<ipc::Server>,
    pub tabs: Vec<Tab>,
    pub active: usize,
    next_id: u64,
    clock: u64,
    closed: Vec<Value>,
    pub palette: Option<Palette>,
    pub snippets: Option<SnippetsPane>,
    dialog: Option<Dialog>,
    rename: Option<(u64, String, bool)>,
    color_picker: Option<u64>,
    menu_open: bool,
    drag: Option<Drag>,
    /// The middle of each tab, from the last time they were drawn.
    tab_centers: Vec<f32>,
    /// A tab dropped outside this window, until another one claims it.
    offer: Option<(u64, Instant)>,
    /// A window looking for the one its tab was dropped on.
    offered: Option<(u32, Instant)>,
    /// Where a tab we claimed should go.
    drop_at: Option<(Pos2, Instant)>,
    toast: Option<(String, Instant)>,
    pub settings_ui: SettingsUi,
    /// The scale that icons were last prepared for.
    icons_for: f32,
    settings_changed: Arc<AtomicBool>,
    changed_at: Option<Instant>,
    /// Keys that a program has seen go down, and should see come up.
    down: HashSet<KeyCode>,
    focus_mode: bool,
    pub on_top: bool,
    /// When other windows were last told our title.
    told_title: Option<Instant>,
    style_key: String,
    title: String,
    /// For a window that is opening where it was last time.
    placing: Option<place::Placing>,
    place: place::Tracker,
    quitting: bool,
    was_focused: bool,
    /// A quake window that has yet to be sized to its screen (Hyprland does this itself).
    unsized_quake: bool,
    /// This window is one that was open before.
    pub restored: bool,
    /// The size to open with again, whether to maximize after that, and how many more frames to try.
    reopen: Option<(egui::Vec2, bool, u8)>,
    /// The last size that wasn't from being maximized or full screen.
    size: Option<[f32; 2]>,
    pub activator: Option<crate::activate::Activator>,
    /// Passed to us by whoever wants us to come to the front.
    token: Option<String>,
    /// The size we asked for, the columns and rows it should hold, and for how many more frames to see to it.
    pub fit: Option<(egui::Vec2, usize, usize, u8)>,
    tiling: bool,
    /// Identifies this window among the saved ones.
    window_id: String,
    saved: LastSave,
    area: Rect,
    pending: Vec<Action>,
    recent: Vec<String>,
    _watcher: Option<notify::RecommendedWatcher>,
}

/// Compositors that manage window placement themselves, where caption buttons only get in the way.
fn is_tiling() -> bool {
    let d = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    ["hyprland", "sway", "i3", "niri", "river", "dwm", "bspwm", "awesome", "qtile", "xmonad", "wlroots"]
        .iter()
        .any(|w| d.split(':').any(|p| p == *w))
}

/// The room that this many columns and rows need, with the padding around them.
pub fn grid_size(engine: &mut Engine, p: &Profile, cols: usize, rows: usize, ppp: f32) -> egui::Vec2 {
    let face = engine.face(&p.font, 1.0, ppp);
    let m = engine.metrics(face);
    let [l, t, r, b] = p.padding_ltrb();
    // A little more, so that rounding doesn't cost a column
    vec2((cols as f32 * m.w + 1.0) / ppp + l + r, (rows as f32 * m.h + 1.0) / ppp + t + b)
}

fn watch(changed: Arc<AtomicBool>, ctx: egui::Context) -> Option<notify::RecommendedWatcher> {
    use notify::Watcher;
    let mut w = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
        if e.is_ok_and(|e| !e.kind.is_access() && e.paths.iter().any(|p| p.file_name().is_some_and(|f| f == "settings.json"))) {
            changed.store(true, Relaxed);
            ctx.request_repaint();
        }
    })
    .ok()?;
    w.watch(&settings::config_dir(), notify::RecursiveMode::NonRecursive).ok()?;
    // With a symlinked file, edits happen in the target's directory
    if let Ok(real) = std::fs::canonicalize(settings::config_dir().join("settings.json"))
        && let Some(d) = real.parent().filter(|d| *d != settings::config_dir())
    {
        let _ = w.watch(d, notify::RecursiveMode::NonRecursive);
    }
    Some(w)
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ctx: &egui::Context,
        engine: Engine,
        settings: Settings,
        bridge: Arc<Bridge>,
        server: Option<ipc::Server>,
        startup: Vec<Action>,
        focus_mode: bool,
        origin: Origin,
    ) -> Self {
        *bridge.ctx.lock().unwrap() = Some(ctx.clone());
        install_fonts(ctx, &engine);
        let settings_changed = Arc::new(AtomicBool::new(false));
        let watcher = if cfg!(test) { None } else { watch(settings_changed.clone(), ctx.clone()) };
        let st = if cfg!(test) { state::State::default() } else { state::load() };
        let mode = settings.globals.launch_mode;
        let mut app = App {
            engine,
            images: HashMap::new(),
            bridge,
            server,
            tabs: vec![],
            active: 0,
            next_id: 1,
            clock: 0,
            closed: vec![],
            palette: None,
            snippets: None,
            dialog: None,
            rename: None,
            color_picker: None,
            menu_open: false,
            drag: None,
            tab_centers: vec![],
            offer: None,
            offered: None,
            drop_at: None,
            toast: None,
            settings_ui: SettingsUi::with_sidebar(st.settings_sidebar),
            icons_for: 0.0,
            settings_changed,
            changed_at: None,
            down: HashSet::new(),
            focus_mode: focus_mode || matches!(mode, LaunchMode::Focus | LaunchMode::MaximizedFocus),
            on_top: settings.globals.always_on_top,
            told_title: None,
            style_key: String::new(),
            title: String::new(),
            placing: None,
            place: Default::default(),
            quitting: false,
            was_focused: true,
            unsized_quake: !quake::on_hyprland(),
            restored: false,
            reopen: None,
            size: None,
            activator: None,
            token: None,
            fit: None,
            tiling: is_tiling(),
            saved: LastSave {
                checked: Instant::now(),
                layout: String::new(),
                text_at: Instant::now(),
                output: vec![],
                thread: None,
                closed: false,
            },
            window_id: state::new_id(),
            area: Rect::from_min_size(Pos2::ZERO, vec2(960.0, 600.0)),
            pending: vec![],
            recent: st.recent_commands,
            _watcher: watcher,
            settings,
        };
        let c = ctx.clone();
        crate::appearance::watch(move || c.request_repaint());
        app.show_warnings();
        app.apply_tray();
        match origin {
            Origin::Nothing => {}
            Origin::Tab(p) => {
                app.adopt(ctx, p, None);
                return app;
            }
            Origin::Window(id, placing) => {
                app.placing = placing;
                if let Some(w) = state::window(&id) {
                    app.restore_window(ctx, w);
                }
                if app.tabs.is_empty() {
                    app.run(ctx, &Action::simple("newTab"));
                }
                return app;
            }
        }
        let startup = if startup.is_empty() && !app.settings.globals.startup_actions.trim().is_empty() {
            cli::parse_line(&app.settings.globals.startup_actions.clone()).unwrap_or_else(|e| {
                app.toast(format!("startupActions: {e}"));
                vec![]
            })
        } else {
            startup
        };
        app.forget_unwanted();
        if !cfg!(test)
            && startup.is_empty()
            && !app.is_quake()
            && app.settings.globals.first_window_preference != FirstWindow::DefaultProfile
            && ipc::windows().iter().filter(|w| !w.is_quake() && !w.temporary).count() <= 1
        {
            let mut windows = state::reopen().into_iter();
            if let Some(w) = windows.next() {
                app.restore_window(ctx, w);
            }
            for w in windows {
                app.start_window(&[(RESTORE_ENV, w.id)]);
            }
        }
        for a in startup {
            app.run(ctx, &a);
        }
        if app.tabs.is_empty() {
            app.run(ctx, &Action::simple("newTab"));
        }
        app
    }

    fn dark(&self, ctx: &egui::Context) -> bool {
        ctx.system_theme().map_or(!crate::appearance::light(), |t| t == egui::Theme::Dark)
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn tab(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    pub fn pane(&mut self) -> Option<&mut Pane> {
        self.tab()?.pane()
    }

    /// Whether tabs and panes agree with each other.
    #[cfg(test)]
    pub fn check(&self) -> Result<(), String> {
        if self.active >= self.tabs.len().max(1) {
            return Err(format!("tab {} of {} is active", self.active, self.tabs.len()));
        }
        for t in self.tabs.iter().filter(|t| t.root.is_some()) {
            let mut leaves = t.root.as_ref().unwrap().leaves();
            leaves.sort();
            let known = |id: &PaneId| t.panes.contains_key(id);
            if !leaves.iter().eq(t.panes.keys()) || !known(&t.focus) || !t.history.iter().all(known) || (t.zoomed && t.panes.len() < 2) {
                let panes: Vec<_> = t.panes.keys().collect();
                return Err(format!("layout {leaves:?}, panes {panes:?}, focus {}, history {:?}, zoomed {}", t.focus, t.history, t.zoomed));
            }
        }
        Ok(())
    }

    fn spawn_pane(&mut self, ctx: &egui::Context, profile: Profile, cwd: Option<&str>, saved: Option<Saved>) -> Pane {
        let id = self.id();
        // The first frame corrects this, but starting close avoids a visible reflow
        let face = self.engine.face(&profile.font, 1.0, ctx.pixels_per_point());
        let m = self.engine.metrics(face);
        let [l, t, r, b] = profile.padding_ltrb();
        let ppp = ctx.pixels_per_point();
        let size = GridSize {
            cols: ((self.area.width() - l - r) * ppp / m.w).max(2.0) as usize,
            rows: ((self.area.height() - t - b) * ppp / m.h).max(1.0) as usize,
        };
        Pane::new(id, profile, &self.settings, size, cwd, saved, ctx)
    }

    /// Give a new window the exact size for its columns and rows, now that the font is known.
    fn fit_grid(&mut self, ctx: &egui::Context, full: Rect) {
        if let Some((size, maximize, tries)) = self.reopen.take() {
            // Asking has no effect until the compositor has answered for the first time
            if (full.size() - size).abs().max_elem() >= 1.0 && tries > 0 {
                self.reopen = Some((size, maximize, tries - 1));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                ctx.request_repaint();
            } else if maximize {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            }
            return;
        }
        let Some((asked, cols, rows, tries)) = self.fit else { return };
        let ours = ctx.input(|i| i.viewport().maximized != Some(true) && i.viewport().fullscreen != Some(true));
        if self.tiling || !ours || tries == 0 {
            self.fit = None;
            return;
        }
        let Some(p) = self.pane().map(|p| p.profile.clone()) else { return };
        let grid = grid_size(&mut self.engine, &p, cols, rows, ctx.pixels_per_point());
        let mut want = (full.size() - self.area.size() + grid).ceil();
        // Given less than we asked for, there is no room for more
        for i in 0..2 {
            if full.size()[i] < asked[i] - 2.0 {
                want[i] = want[i].min(full.size()[i]);
            }
        }
        // The scale and size can still change in the first frames
        self.fit = Some((asked, cols, rows, tries - 1));
        if (full.size() - want).abs().max_elem() >= 1.0 {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(want));
        }
        ctx.request_repaint();
    }

    fn insert_tab(&mut self, root: Option<Node>, panes: BTreeMap<PaneId, Pane>, background: bool) -> usize {
        let id = self.id();
        self.clock += 1;
        let focus = root.as_ref().map_or(0, |r| r.leaves()[0]);
        let color = None;
        let tab = Tab {
            id,
            title: None,
            color,
            root,
            panes,
            focus,
            history: vec![],
            zoomed: false,
            broadcast: false,
            used: self.clock,
            bell: false,
        };
        let at = match self.settings.globals.new_tab_position {
            TabPosition::AfterCurrent if !self.tabs.is_empty() => self.active + 1,
            _ => self.tabs.len(),
        };
        self.tabs.insert(at, tab);
        if !background || self.tabs.len() == 1 {
            self.active = at;
        } else if at <= self.active {
            self.active += 1;
        }
        at
    }

    fn new_tab(&mut self, ctx: &egui::Context, a: &Action) {
        let p = profile_for_args(&self.settings, a, None);
        let pane = self.spawn_pane(ctx, p, None, None);
        let id = pane.id;
        self.insert_tab(Some(Node::Leaf(id)), [(id, pane)].into(), a.bool("background") == Some(true));
    }

    pub fn switch_to(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.active = i;
            self.clock += 1;
            self.tabs[i].used = self.clock;
            self.tabs[i].bell = false;
        }
    }

    fn focus_pane(&mut self, id: PaneId) {
        if let Some(t) = self.tab()
            && t.focus != id
            && t.panes.contains_key(&id)
        {
            let old = t.focus;
            t.history.retain(|h| *h != old);
            t.history.push(old);
            t.focus = id;
            t.zoomed = false;
        }
    }

    fn split(&mut self, ctx: &egui::Context, a: &Action) {
        let duplicate = a.str("splitMode") == Some("duplicate");
        let Some(tab) = self.tab() else { return };
        let Some(pane) = tab.pane() else { return };
        let (target, current, cwd) = (pane.id, pane.profile.clone(), pane.session.cwd());
        // Not the pane's own idea of where it is, which it only has once it has been drawn
        let area = self.area;
        let rects = self.tab().and_then(|t| t.root.as_ref()).map_or(vec![], |r| r.rects(area));
        let rect = rects.iter().find(|r| r.0 == target).map_or(area, |r| r.1);
        let dir = match a.str("split").unwrap_or("auto") {
            "vertical" => Dir::Right,
            "horizontal" => Dir::Down,
            s => Dir::parse(s).unwrap_or(if rect.width() > rect.height() { Dir::Right } else { Dir::Down }),
        };
        let p = profile_for_args(&self.settings, a, duplicate.then_some(&current));
        let cwd = cwd.filter(|_| duplicate && !a.args.contains_key("startingDirectory"));
        let new = self.spawn_pane(ctx, p, cwd.as_deref(), None);
        let id = new.id;
        let size = a.f64("size").unwrap_or(0.5) as f32;
        let tab = self.tab().unwrap();
        tab.root.as_mut().unwrap().split(target, Node::Leaf(id), dir, size);
        tab.panes.insert(id, new);
        self.focus_pane(id);
    }

    pub fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        let was_active = i == self.active;
        let t = self.tabs.remove(i);
        if t.root.is_some() {
            self.remember_closed(Self::describe_tab(&t));
        }
        if i < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.settings.globals.tab_switcher_mode == TabSwitcher::Mru
            && was_active
            && let Some(m) = (0..self.tabs.len()).max_by_key(|j| self.tabs[*j].used)
        {
            self.active = m;
        }
    }

    pub fn close_pane(&mut self, tab: usize, id: PaneId) {
        let Some(t) = self.tabs.get_mut(tab) else { return };
        if t.panes.len() <= 1 {
            return self.close_tab(tab);
        }
        let Some(p) = t.panes.remove(&id) else { return };
        let next = t.root.as_ref().and_then(|r| [Dir::Left, Dir::Up, Dir::Right, Dir::Down].iter().find_map(|d| r.neighbor(id, *d)));
        t.root = t.root.take().and_then(|r| r.without(id));
        t.history.retain(|h| *h != id);
        t.zoomed = false;
        if t.focus == id {
            t.focus = t.history.pop().or(next).unwrap_or_else(|| *t.panes.keys().next().unwrap());
        }
        let d = json!({ "title": null, "color": null, "panes": Self::describe_pane(&p) });
        self.remember_closed(d);
    }

    pub fn open_settings(&mut self) {
        if let Some(i) = self.tabs.iter().position(|t| t.root.is_none()) {
            return self.switch_to(i);
        }
        self.settings_ui.reset(&self.settings);
        self.insert_tab(None, BTreeMap::new(), false);
    }

    fn open_file(&mut self, p: &std::path::Path) {
        if cfg!(test) {
            return;
        }
        if let Err(e) = open::that_detached(p) {
            self.toast(format!("Could not open {}: {e}", p.display()));
        }
    }

    fn paste(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        let Some(p) = self.pane() else { return };
        let bracketed = p.bracketed();
        let g = &self.settings.globals;
        let sent = if g.trim_paste { text.trim_end() } else { &text };
        let multi = sent.contains(['\n', '\r']);
        let warn_multi = match &g.multi_line_paste_warning {
            Value::Bool(b) => *b && !bracketed,
            Value::String(s) if s == "always" => true,
            Value::String(s) if s == "never" => false,
            _ => !bracketed,
        };
        let why = if g.large_paste_warning && text.len() > 5 * 1024 {
            "You are about to paste text that is longer than 5 KiB. Do you wish to continue?"
        } else if multi && warn_multi {
            "You are about to paste text that contains multiple lines. In a shell, this may run commands you didn't expect. Do you wish to continue?"
        } else {
            return self.paste_now(&text);
        };
        self.dialog = Some(Dialog::Paste { text, why });
    }

    fn paste_now(&mut self, text: &str) {
        let s = self.settings.clone();
        self.each_target(|p| p.paste(text, &s));
    }

    /// The focused pane, or all of a broadcasting tab's panes.
    fn each_target(&mut self, mut f: impl FnMut(&mut Pane)) {
        if let Some(t) = self.tab() {
            if t.broadcast {
                t.panes.values_mut().for_each(f);
            } else if let Some(p) = t.pane() {
                f(p);
            }
        }
    }

    /// Open the snippets pane, go to it, or close it if that is where we are.
    fn toggle_snippets(&mut self, ctx: &egui::Context) {
        match &mut self.snippets {
            Some(_) if SnippetsPane::has_focus(ctx) => self.close_snippets(ctx),
            Some(p) => p.focus(),
            None => self.snippets = Some(SnippetsPane::new(true)),
        }
        ctx.request_repaint();
    }

    fn close_snippets(&mut self, ctx: &egui::Context) {
        self.snippets = None;
        ctx.memory_mut(|m| m.stop_text_input());
    }

    fn show_snippets(&mut self, ui: &mut Ui, rect: Rect) {
        let Some(mut p) = self.snippets.take() else { return };
        let cwd = self.pane().and_then(|p| p.session.cwd());
        let r = p.show(ui, rect, &self.settings, cwd, !self.overlay_open());
        self.snippets = Some(p);
        let ctx = ui.ctx().clone();
        match r {
            None => return,
            Some(Outcome::Send(input)) => {
                ctx.memory_mut(|m| m.stop_text_input());
                self.run(&ctx, &Action::new("sendInput", json!({ "input": input })));
            }
            Some(Outcome::Leave) => ctx.memory_mut(|m| m.stop_text_input()),
            Some(Outcome::New) => self.dialog = Some(Dialog::SaveSnippet { name: String::new(), input: String::new(), run: true }),
            Some(Outcome::Edit) => {
                self.run(&ctx, &Action::new("openSettings", json!({ "target": "settingsFile" })));
            }
            Some(Outcome::Close) => self.close_snippets(&ctx),
        }
        ctx.request_repaint();
    }

    /// Everything that must happen even while the window is hidden.
    pub fn tick(&mut self, ctx: &egui::Context) {
        // Not when drawing, which hidden windows don't
        if ctx.input(|i| i.viewport().close_requested()) {
            let many = self.tabs.iter().filter(|t| t.root.is_some()).count() > 1;
            let ask = !self.quitting && self.settings.globals.confirm_close_all_tabs && many;
            // Even when asking first: at logout there may be no time for an answer
            self.save_layout(ctx, true, !ask);
            if ask {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.dialog = Some(Dialog::CloseWindow);
            }
        }
        // A window that was left for another workspace isn't drawn again, and then only `raw` is up to date
        let focused = ctx.input(|i| i.raw.focused);
        if focused != self.was_focused {
            self.was_focused = focused;
            if focused {
                if let Some(s) = &mut self.server {
                    s.announce();
                }
            } else if self.settings.globals.auto_hide_window && self.is_quake() && quake::on_hyprland() {
                std::thread::spawn(|| quake::show(quake::Show::Off, std::process::id()));
            } else if self.settings.globals.auto_hide_window {
                self.minimize(ctx);
            }
        }
        if self.unsized_quake
            && self.is_quake()
            && let Some(m) = ctx.input(|i| i.viewport().monitor_size)
        {
            self.unsized_quake = false;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(m.x, m.y / 2.0)));
        }
        if self.settings_changed.swap(false, Relaxed) {
            self.changed_at = Some(Instant::now());
        }
        if let Some(t) = self.changed_at {
            // Editors may write in steps, so give them a moment
            let left = SETTLE.saturating_sub(t.elapsed());
            if left.is_zero() {
                self.changed_at = None;
                self.take_settings(ctx, Settings::load());
            } else {
                ctx.request_repaint_after(left);
            }
        }
        let inbox = self.server.as_ref().map_or(vec![], |s| std::mem::take(&mut *s.inbox.lock().unwrap()));
        for m in inbox {
            self.hear(ctx, m);
        }
        if let Some(a) = &mut self.activator {
            a.listen();
        }
        self.move_offers_along(ctx);
        for a in std::mem::take(&mut self.pending) {
            self.run(ctx, &a);
        }

        let mut close = vec![];
        let mut attention = false;
        for (ti, t) in self.tabs.iter_mut().enumerate() {
            for p in t.panes.values_mut() {
                for e in p.drain_events() {
                    match e {
                        TermEvent::Title(s) => p.app_title = s,
                        TermEvent::Copy(s) => clip::set(ctx, s, None),
                        TermEvent::Notify(s) => notify(&p.title(), &s),
                        TermEvent::Bell => {
                            let quiet = p.bell.is_some_and(|b| b.elapsed() < Duration::from_millis(100));
                            p.bell = Some(Instant::now());
                            t.bell = ti != self.active;
                            attention |= p.profile.bell("taskbar") && !focused;
                            if p.profile.bell("audible") && !quiet {
                                ring(p.profile.raw.get("bellSound"));
                            }
                        }
                        TermEvent::Exited(r) => {
                            // Already so if it never started, and the reason has to be seen
                            let started = !std::mem::replace(&mut p.session.exited, true);
                            // A shell passes on its last command's status, so a nonzero exit is only
                            // suspicious when it comes straight after launch.
                            let quick = p.session.started.elapsed() < Duration::from_secs(1);
                            let go = match p.profile.close_on_exit {
                                CloseOnExit::Always => started,
                                CloseOnExit::Never => false,
                                CloseOnExit::Graceful => r == Ok(0),
                                CloseOnExit::Automatic => matches!(r, Ok(0)) || (r.is_ok() && !quick),
                            };
                            if go {
                                close.push((t.id, p.id));
                            } else {
                                let how = match r {
                                    Ok(c) => format!("exited with code {c}"),
                                    Err(s) => format!("was ended by signal {s}"),
                                };
                                p.session.print(&format!("\r\n\x1b[m[process {how}]\r\nYou can now close this terminal with Ctrl+D, or press Enter to restart.\r\n"));
                            }
                        }
                    }
                }
            }
        }
        if attention {
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        for (t, p) in close {
            if let Some(i) = self.tabs.iter().position(|x| x.id == t) {
                self.close_pane(i, p);
            }
        }
        if self.tabs.is_empty() && !self.quitting {
            self.quitting = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        self.tell_title(ctx);
        self.save_layout(ctx, false, false);
    }

    /// Use settings that were read again, unless they are the same or make no sense.
    pub fn take_settings(&mut self, ctx: &egui::Context, new: Settings) {
        if new.text == self.settings.text && !new.broken {
            return;
        }
        if new.broken && !self.settings.broken {
            let say = |w: &String| w.replace("the defaults are in use", "your last working settings stay in use");
            self.dialog = Some(Dialog::Warnings(new.warnings.iter().map(say).collect()));
            return;
        }
        self.apply_settings(ctx, new);
        self.show_warnings();
    }

    pub fn apply_settings(&mut self, ctx: &egui::Context, new: Settings) {
        let on_top = new.globals.always_on_top;
        // Unless the setting itself has changed, what was toggled since stays
        if on_top != self.settings.globals.always_on_top {
            self.on_top = on_top;
            self.apply_level(ctx);
        }
        let hid = self.settings.globals.minimize_to_notification_area;
        self.settings = new;
        self.apply_tray();
        if hid && !self.settings.globals.minimize_to_notification_area {
            crate::tray::unhide();
        }
        self.forget_unwanted();
        self.images.clear();
        self.icons_for = 0.0;
        for t in &mut self.tabs {
            for p in t.panes.values_mut() {
                if let Some(np) = self.settings.find_profile(&p.profile.guid) {
                    let args = Action { name: String::new(), args: p.profile.launch.clone() };
                    p.set_profile(profile_for_args(&self.settings, &args, Some(np)), &self.settings);
                }
            }
        }
        self.settings_ui.settings_reloaded(&self.settings);
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if self.tab().is_none_or(|t| t.root.is_some()) {
            self.settings_ui.stop_recording();
        }
        for k in self.bridge.take() {
            if !k.pressed {
                if k.code.map_or(!k.shared, |c| self.down.remove(&c)) {
                    self.each_target(|p| p.key(&k));
                }
                continue;
            }
            if self.settings_ui.capture_key(&k) {
                continue;
            }
            // Keys egui also saw only trigger shortcuts, and never ones a text field needs
            if k.shared {
                let editing = self.palette.is_some() || ctx.egui_wants_keyboard_input();
                let text_key = !(k.mods.ctrl || k.mods.alt)
                    || (k.mods.ctrl
                        && ["a", "c", "v", "x", "z", "left", "right", "home", "end", "backspace", "insert"]
                            .iter()
                            .any(|n| k.names().iter().any(|m| m == n)));
                if self.dialog.is_some() || (editing && text_key) {
                    continue;
                }
                self.shortcut(ctx, &k);
                continue;
            }
            if self.shortcut(ctx, &k) {
                continue;
            }
            let s = &self.settings;
            let Some(t) = self.tabs.get_mut(self.active) else { continue };
            if let Some(p) = t.panes.get_mut(&t.focus).filter(|p| p.session.exited) {
                if k.key == Key::Named(NamedKey::Enter) {
                    p.restart(s, ctx);
                } else if k.mods.ctrl && k.names().iter().any(|n| n == "d") {
                    let (i, id) = (self.active, t.focus);
                    self.close_pane(i, id);
                }
                continue;
            }
            self.down.extend(k.code);
            self.each_target(|p| p.key(&k));
        }
        // Text committed by an input method
        let capturing = self.bridge.capture.load(Relaxed);
        for e in ctx.input(|i| i.events.clone()) {
            match e {
                egui::Event::Ime(egui::ImeEvent::Commit(text)) if capturing => self.each_target(|p| p.send(text.clone().into_bytes())),
                egui::Event::Paste(text) if capturing => self.paste(text),
                _ => {}
            }
        }
    }

    fn shortcut(&mut self, ctx: &egui::Context, k: &KeyEv) -> bool {
        let Some(cmd) = self.settings.actions.lookup(k.mods, &k.names()).cloned() else { return false };
        self.run_command(ctx, &cmd)
    }

    pub fn run_command(&mut self, ctx: &egui::Context, c: &Command) -> bool {
        match &c.body {
            Body::Run(a) => self.run(ctx, a),
            Body::Menu(items) => {
                self.palette = Some(Palette::menu(&c.name, items.clone()));
                true
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.keys(&ctx);
        let focused = ctx.input(|i| i.focused);
        let dark = self.dark(&ctx);
        let theme = self.settings.theme(dark);
        self.style(&ctx, &theme);
        self.engine.begin_frame(&ctx);
        if self.icons_for != ctx.pixels_per_point() {
            // Ahead of time, so that the new tab menu has them when it opens
            self.icons_for = ctx.pixels_per_point();
            let icons = self.settings.visible_profiles().filter_map(|p| p.icon.clone()).filter(|i| crate::icon::is_file(i));
            crate::icon::prepare(&ctx, icons, 16.0);
        }

        let full = ui.max_rect();
        // A tab that is gone can't be edited, and would hold on to the keyboard
        let gone = |id: u64| !self.tabs.iter().any(|t| t.id == id);
        self.rename.take_if(|r| gone(r.0));
        self.color_picker.take_if(|t| gone(*t));
        // These are part of the tab bar, so it has to be there
        let needed = self.rename.is_some() || self.color_picker.is_some() || self.menu_open;
        let bar = needed
            || !self.focus_mode
                && (self.settings.globals.always_show_tabs || self.settings.globals.show_tabs_in_titlebar || self.tabs.len() > 1);
        let mut area = full;
        if bar {
            let r = Rect::from_min_size(full.min, vec2(full.width(), TAB_BAR));
            area.min.y = r.max.y;
            self.tab_bar(ui, r, &theme, focused, dark);
        }
        let side = self.snippets.as_ref().filter(|_| self.tabs.get(self.active).is_some_and(|t| t.root.is_some())).map(|p| p.rect(area));
        if let Some(r) = side {
            area.max.x = r.min.x;
        }
        self.area = area;
        self.fit_grid(&ctx, full);
        let normal = |v: &egui::ViewportInfo| ![v.maximized, v.fullscreen, v.minimized].contains(&Some(true));
        if self.reopen.is_none() && ctx.input(|i| normal(i.viewport())) {
            self.size = Some(full.size().round().into());
        }
        self.content(ui, area, focused, dark);
        if let Some(r) = side {
            self.show_snippets(ui, r);
        }
        let active = self.active;
        for (i, t) in self.tabs.iter_mut().enumerate() {
            t.bell &= i != active;
            for p in t.panes.values_mut() {
                p.set_focus(focused && i == active && p.id == t.focus);
            }
        }
        self.title(&ctx);

        let frame = if focused { &theme.frame } else { &theme.unfocused_frame };
        if let Some(c) = frame.as_deref().and_then(|c| self.theme_color(c, Color32::TRANSPARENT)) {
            ui.painter().rect_stroke(full, 0.0, Stroke::new(1.0, c), egui::StrokeKind::Inside);
        }
        self.show_palette(&ctx);
        self.show_dialog(&ctx);
        self.show_toast(&ctx);
        self.resize_edges(ui, full);

        let terminal = self.tab().is_some_and(|t| t.root.is_some());
        let popup = egui::Popup::is_any_open(&ctx);
        let capture = terminal && !self.overlay_open() && !popup && !ctx.egui_wants_keyboard_input();
        self.bridge.capture.store(capture, Relaxed);
    }

    fn title(&mut self, ctx: &egui::Context) {
        if self.placing.is_some() {
            // The window appears with its first frame, and until then its title says where it goes.
            // On a hidden workspace, the second frame is the last one until it is shown.
            if ctx.cumulative_frame_nr() == 0 {
                ctx.request_repaint();
                return;
            }
            self.placing.take().unwrap().done();
        }
        let t = if self.settings.globals.show_terminal_title_in_titlebar {
            self.tab().map_or("Sashlight".into(), |t| t.title())
        } else {
            "Sashlight".into()
        };
        if t != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(t.clone()));
            self.title = t;
        }
    }

    fn content(&mut self, ui: &mut Ui, area: Rect, focused: bool, dark: bool) {
        let ctx = ui.ctx().clone();
        let overlay = self.palette.is_some() || self.dialog.is_some();
        let elsewhere = overlay || self.snippets.is_some() && SnippetsPane::has_focus(&ctx);
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let Some(root) = &mut t.root else {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
            child.set_clip_rect(area);
            if let Some(s) = self.settings_ui.show(&mut child, &self.settings, &mut self.engine, &mut self.images, dark) {
                self.settings_result(&ctx, s);
            }
            return;
        };
        let rects = if t.zoomed { vec![(t.focus, area)] } else { root.rects(area) };
        let many = rects.len() > 1;

        let mut dividers = vec![];
        if !t.zoomed {
            root.dividers(area, vec![], &mut dividers);
        }
        for (_, vertical, r, ratio) in dividers {
            let line = if vertical {
                let x = r.min.x + r.width() * ratio;
                Rect::from_min_max(pos2(x - GAP / 2.0, r.min.y), pos2(x + GAP / 2.0, r.max.y))
            } else {
                let y = r.min.y + r.height() * ratio;
                Rect::from_min_max(pos2(r.min.x, y - GAP / 2.0), pos2(r.max.x, y + GAP / 2.0))
            };
            ui.painter().rect_filled(line, 0.0, Color32::from_gray(if dark { 60 } else { 180 }));
        }

        let mut events = vec![];
        let focus = t.focus;
        for (id, rect) in rects {
            let Some(p) = t.panes.get_mut(&id) else { continue };
            let mut env = ViewEnv {
                engine: &mut self.engine,
                settings: &self.settings,
                images: &mut self.images,
                dark,
                focused: focused && id == focus && !elsewhere,
                interactive: !overlay,
            };
            for e in p.show(ui, rect, &mut env) {
                events.push((id, e));
            }
            if many && (id == focus || t.broadcast) {
                let c = if t.broadcast { Color32::from_rgb(0xE0, 0x80, 0x30) } else { ACCENT };
                ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, if focused { c } else { Color32::GRAY }), egui::StrokeKind::Inside);
            }
        }
        // Dividers interact after the panes so they win where the two overlap
        let mut dividers = vec![];
        if let (false, Some(root)) = (t.zoomed, &mut t.root) {
            root.dividers(area, vec![], &mut dividers);
            for (path, vertical, r, _) in dividers {
                let Node::Split { ratio, .. } = root.at_path(&path) else { continue };
                let hit = if vertical {
                    Rect::from_x_y_ranges(egui::Rangef::point(r.min.x + r.width() * *ratio).expand(3.0), r.y_range())
                } else {
                    Rect::from_x_y_ranges(r.x_range(), egui::Rangef::point(r.min.y + r.height() * *ratio).expand(3.0))
                };
                let resp = ui.interact(hit, ui.scope_id().with(("divider", &path)), Sense::drag());
                if resp.hovered() || resp.dragged() {
                    ctx.set_cursor_icon(if vertical { CursorIcon::ResizeHorizontal } else { CursorIcon::ResizeVertical });
                }
                if resp.dragged()
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    let f = if vertical { (p.x - r.min.x) / r.width() } else { (p.y - r.min.y) / r.height() };
                    *ratio = f.clamp(0.05, 0.95);
                }
            }
        }
        for (id, e) in events {
            match e {
                PaneEvent::Focus => self.focus_pane(id),
                PaneEvent::Paste(t) => self.paste(t),
                PaneEvent::Zoom(d) => {
                    self.run(&ctx, &Action::new("adjustFontSize", json!({ "delta": d })));
                }
            }
        }
        self.context_menu(&ctx);
    }

    pub fn settings_result(&mut self, ctx: &egui::Context, r: crate::settings_ui::Outcome) {
        use crate::settings_ui::Outcome::*;
        match r {
            Save(user) => {
                let mut s = self.settings.clone();
                match s.save(user) {
                    Ok(()) => {
                        self.settings_ui.saved();
                        self.apply_settings(ctx, s);
                        self.show_warnings();
                    }
                    Err(e) => {
                        self.settings_changed.store(true, Relaxed);
                        self.toast(e);
                    }
                }
            }
            OpenJson => {
                self.run(ctx, &Action::new("openSettings", json!({ "target": "settingsFile" })));
            }
        }
    }

    /// Borderless windows need their own resize handles, except where the compositor provides them.
    fn resize_edges(&mut self, ui: &mut Ui, full: Rect) {
        let ctx = ui.ctx();
        if self.tiling
            || !self.settings.globals.show_tabs_in_titlebar
            || ctx.input(|i| i.viewport().maximized == Some(true) || i.viewport().fullscreen == Some(true))
        {
            return;
        }
        let Some(p) = ctx.input(|i| i.pointer.latest_pos()).filter(|p| full.contains(*p)) else { return };
        use egui::viewport::ResizeDirection::*;
        let (l, r, t, b) = (p.x - full.min.x < 5.0, full.max.x - p.x < 5.0, p.y - full.min.y < 5.0, full.max.y - p.y < 5.0);
        let (dir, icon) = match (l, r, t, b) {
            (true, _, true, _) => (NorthWest, CursorIcon::ResizeNwSe),
            (_, true, _, true) => (SouthEast, CursorIcon::ResizeNwSe),
            (_, true, true, _) => (NorthEast, CursorIcon::ResizeNeSw),
            (true, _, _, true) => (SouthWest, CursorIcon::ResizeNeSw),
            (true, ..) => (West, CursorIcon::ResizeHorizontal),
            (_, true, ..) => (East, CursorIcon::ResizeHorizontal),
            (_, _, true, _) => (North, CursorIcon::ResizeVertical),
            (.., true) => (South, CursorIcon::ResizeVertical),
            _ => return,
        };
        ctx.set_cursor_icon(icon);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
        }
    }

    fn style(&mut self, ctx: &egui::Context, theme: &Theme) {
        let key = format!("{}{}", theme.app, self.settings.globals.disable_animations);
        if self.style_key == key {
            return;
        }
        self.style_key = key;
        let light = theme.app == "light";
        ctx.set_theme(if light { egui::Theme::Light } else { egui::Theme::Dark });
        let animate = !self.settings.globals.disable_animations;
        ctx.all_styles_mut(|s| {
            use egui::{FontFamily::Proportional, TextStyle::*};
            s.text_styles.insert(Body, FontId::new(13.5, Proportional));
            s.text_styles.insert(Button, FontId::new(13.5, Proportional));
            s.text_styles.insert(Small, FontId::new(11.5, Proportional));
            s.text_styles.insert(Heading, FontId::new(20.0, Proportional));
            s.spacing.button_padding = vec2(10.0, 5.0);
            s.spacing.item_spacing = vec2(8.0, 6.0);
            s.spacing.interact_size.y = 26.0;
            s.animation_time = if animate { 0.1 } else { 0.0 };
            let v = &mut s.visuals;
            v.window_corner_radius = 8.into();
            v.menu_corner_radius = 8.into();
            for w in
                [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open, &mut v.widgets.noninteractive]
            {
                w.corner_radius = 4.into();
            }
            v.selection.bg_fill = Color32::from_rgb(0x00, 0x5F, 0xB8);
            v.selection.stroke.color = Color32::WHITE;
            if v.dark_mode {
                v.panel_fill = Color32::from_gray(0x20);
                v.window_fill = Color32::from_gray(0x2C);
                v.extreme_bg_color = Color32::from_gray(0x1A);
                v.widgets.noninteractive.fg_stroke.color = Color32::from_gray(225);
                v.widgets.inactive.fg_stroke.color = Color32::from_gray(225);
            } else {
                v.panel_fill = Color32::from_gray(0xF3);
                v.window_fill = Color32::from_gray(0xFA);
                v.widgets.noninteractive.fg_stroke.color = Color32::from_gray(30);
                v.widgets.inactive.fg_stroke.color = Color32::from_gray(30);
            }
        });
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.tick(ctx);
    }
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        App::ui(self, ui);
    }
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
    fn persist_egui_memory(&self) -> bool {
        false
    }
}

pub fn select_all_text(ctx: &egui::Context, id: egui::Id, len: usize) {
    use egui::text::{CCursor, CCursorRange};
    let mut st = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
    st.store(ctx, id);
}

fn run_detached(cmd: &str, args: &[&str]) -> bool {
    use std::process::{Command, Stdio};
    match Command::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(mut c) => {
            std::thread::spawn(move || c.wait());
            true
        }
        Err(_) => false,
    }
}

fn ring(sound: Option<&Value>) {
    if cfg!(test) {
        return;
    }
    let custom = match sound {
        Some(Value::String(s)) => Some(settings::expand(s)),
        Some(Value::Array(a)) => a.first().and_then(Value::as_str).map(settings::expand),
        _ => None,
    };
    let file = custom.unwrap_or_else(|| "/usr/share/sounds/freedesktop/stereo/bell.oga".into());
    if std::path::Path::new(&file).exists() {
        let _ = run_detached("pw-play", &[&file]) || run_detached("paplay", &[&file]);
    }
}

fn notify(title: &str, body: &str) {
    if !cfg!(test) {
        run_detached("notify-send", &["--app-name=Sashlight", "--", title, body]);
    }
}

/// Use the desktop's own interface font, with the terminal font behind it for symbols.
fn install_fonts(ctx: &egui::Context, e: &Engine) {
    let mut f = egui::FontDefinitions::default();
    let sans =
        e.font_data(&["Segoe UI", "Adwaita Sans", "Inter", "Cantarell", "Noto Sans", "Ubuntu", "DejaVu Sans", "Liberation Sans"], 400);
    let mono = e.font_data(&[e.monospace_family()], 400);
    for (name, data, family, first) in
        [("ui", sans, egui::FontFamily::Proportional, true), ("term", mono.clone(), egui::FontFamily::Monospace, true)]
    {
        if let Some((bytes, index)) = data {
            f.font_data.insert(name.into(), Arc::new(egui::FontData { index, ..egui::FontData::from_owned(bytes) }));
            let list = f.families.entry(family).or_default();
            if first {
                list.insert(0, name.into());
            }
        }
    }
    if mono.is_some() {
        f.families.entry(egui::FontFamily::Proportional).or_default().push("term".into());
    }
    ctx.set_fonts(f);
    e.add_fallbacks(ctx);
}
