//! The window: tabs, panes, the title bar, menus and dialogs, and what every action does.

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
const LAST: f64 = 1e6;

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

/// How a pane that is being reopened gets its contents.
enum Start {
    Moved(Box<crate::pane::State>, Option<crate::session::Fds>),
    Saved(Saved),
}
type Starts = std::vec::IntoIter<Start>;

/// What a new window starts out with.
pub enum Origin {
    Nothing,
    /// A tab from another window.
    Tab(Package),
    /// A window from last time, by the id it was saved under.
    Window(String),
}

/// Tells a window started to restore another one which that is.
pub const RESTORE_ENV: &str = "SASHLIGHT_RESTORE";

/// How often to check for a changed layout, and to save text that has changed.
const SAVE_LAYOUT: Duration = Duration::from_secs(10);
const SAVE_TEXT: Duration = Duration::from_secs(60);

/// What was last saved.
struct LastSave {
    checked: Instant,
    layout: String,
    text_at: Instant,
    /// The state of each pane's output at the time.
    output: Vec<u64>,
    thread: Option<std::thread::JoinHandle<()>>,
    closed: bool,
}

/// How long settings.json has to stay the same before it is read again.
const SETTLE: Duration = Duration::from_millis(120);

/// How long to wait for the window under the pointer to speak up.
const CLAIM_TIME: Duration = Duration::from_millis(400);

enum Dialog {
    Paste { text: String, why: &'static str },
    CloseWindow,
    About,
    RenameWindow(String),
    SaveSnippet { name: String, input: String, run: bool },
    Warnings(Vec<String>),
    Export(String),
}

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
    on_top: bool,
    style_key: String,
    title: String,
    /// The id and workspace of a window that is opening where it was last time.
    placing: Option<(String, String)>,
    place: place::Tracker,
    quitting: bool,
    was_focused: bool,
    /// A quake window that has yet to be sized to its screen (Hyprland does this itself).
    unsized_quake: bool,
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
    pub fn new(
        ctx: &egui::Context,
        settings: Settings,
        bridge: Arc<Bridge>,
        server: Option<ipc::Server>,
        startup: Vec<Action>,
        focus_mode: bool,
        origin: Origin,
    ) -> Self {
        *bridge.ctx.lock().unwrap() = Some(ctx.clone());
        let engine = Engine::new();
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
            style_key: String::new(),
            title: String::new(),
            placing: None,
            place: Default::default(),
            quitting: false,
            was_focused: true,
            unsized_quake: !quake::on_hyprland(),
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
        app.show_warnings();
        match origin {
            Origin::Nothing => {}
            Origin::Tab(p) => {
                app.adopt(ctx, p, None);
                return app;
            }
            Origin::Window(id) => {
                if let Some(w) = state::window(&id) {
                    app.placing = w.workspace.clone().filter(|_| quake::on_hyprland()).map(|ws| (id, ws));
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
            && ipc::windows().iter().filter(|w| !w.is_quake()).count() <= 1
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

    fn show_warnings(&mut self) {
        if !self.settings.warnings.is_empty() {
            self.dialog = Some(Dialog::Warnings(self.settings.warnings.clone()));
        }
    }

    pub fn toast(&mut self, t: impl Into<String>) {
        self.toast = Some((t.into(), Instant::now()));
    }

    fn dark(&self, ctx: &egui::Context) -> bool {
        ctx.system_theme().is_none_or(|t| t == egui::Theme::Dark)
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

    // ---- Tabs and panes ----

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

    /// JSON describing a pane well enough to open it again.
    fn describe_pane(p: &Pane) -> Value {
        let mut v = json!({ "profile": p.profile.guid });
        for (k, x) in &p.profile.launch {
            v[k] = x.clone();
        }
        if let Some(d) = p.session.cwd() {
            v["startingDirectory"] = d.into();
        }
        v
    }

    fn describe_node(n: &Node, t: &Tab) -> Value {
        match n {
            Node::Leaf(i) => Self::describe_pane(&t.panes[i]),
            Node::Split { vertical, ratio, a, b } => {
                json!({ "vertical": vertical, "ratio": ratio, "a": Self::describe_node(a, t), "b": Self::describe_node(b, t) })
            }
        }
    }

    fn describe_tab(t: &Tab) -> Value {
        match &t.root {
            Some(r) => json!({ "title": t.title, "color": t.color.map(Color::hex), "panes": Self::describe_node(r, t) }),
            None => json!({ "settings": true }),
        }
    }

    fn build_node(&mut self, ctx: &egui::Context, v: &Value, panes: &mut BTreeMap<PaneId, Pane>, starts: &mut Starts) -> Node {
        if let (Some(a), Some(b)) = (v.get("a"), v.get("b")) {
            let ratio = v["ratio"].as_f64().unwrap_or(0.5).clamp(0.05, 0.95) as f32;
            let (a, b) = (self.build_node(ctx, a, panes, starts), self.build_node(ctx, b, panes, starts));
            return Node::Split { vertical: v["vertical"].as_bool().unwrap_or(true), ratio, a: a.into(), b: b.into() };
        }
        let p = profile_for_args(&self.settings, &Action::new("newTab", v.clone()), None);
        let pane = match starts.next() {
            Some(Start::Moved(state, fds)) => Pane::attach(self.id(), p, &self.settings, *state, fds, ctx),
            Some(Start::Saved(s)) => self.spawn_pane(ctx, p, None, Some(s)),
            None => self.spawn_pane(ctx, p, None, None),
        };
        let id = pane.id;
        panes.insert(id, pane);
        Node::Leaf(id)
    }

    fn open_described(&mut self, ctx: &egui::Context, v: &Value) {
        if v["settings"] == true {
            return self.open_settings();
        }
        self.open_tab(ctx, v, &mut vec![].into_iter());
    }

    /// Open a tab from its description, taking what its panes contain from `starts`.
    fn open_tab(&mut self, ctx: &egui::Context, v: &Value, starts: &mut Starts) -> usize {
        let mut panes = BTreeMap::new();
        let root = self.build_node(ctx, &v["panes"], &mut panes, starts);
        let i = self.insert_tab(Some(root), panes, false);
        self.tabs[i].title = v["title"].as_str().map(String::from);
        self.tabs[i].color = v["color"].as_str().and_then(Color::parse);
        i
    }

    // ---- Moving tabs between windows ----

    /// Take a tab out of this window with its programs still running.
    pub fn detach_tab(&mut self, ctx: &egui::Context, i: usize) -> Result<Package, String> {
        let t = self.tabs.get(i).ok_or("there is no such tab")?;
        let Some(root) = &t.root else { return Err("the settings tab stays with its window".into()) };
        let leaves = root.leaves();
        if leaves.len() > transfer::MAX_PANES {
            return Err("it has too many panes".into());
        }
        let mut v = Self::describe_tab(t);
        v["focus"] = leaves.iter().position(|l| *l == t.focus).into();
        v["zoomed"] = t.zoomed.into();
        v["broadcast"] = t.broadcast.into();
        let mut tab = self.tabs.remove(i);
        let profiles: Vec<_> = leaves.iter().map(|l| (*l, tab.panes[l].profile.clone())).collect();
        let mut panes = vec![];
        for id in &leaves {
            match tab.panes.remove(id).unwrap().detach() {
                Ok(p) => panes.push(p),
                Err((p, e)) => {
                    // Put back what was already taken apart
                    for (id, (state, fds)) in profiles.into_iter().zip(panes) {
                        let (id, profile) = id;
                        tab.panes.insert(id, Pane::attach(id, profile, &self.settings, state, fds, ctx));
                    }
                    tab.panes.insert(*id, *p);
                    self.tabs.insert(i, tab);
                    return Err(e);
                }
            }
        }
        self.active = if i < self.active { self.active - 1 } else { self.active.min(self.tabs.len().saturating_sub(1)) };
        Ok(Package { tab: v.to_string(), panes })
    }

    /// Open a tab that came from another window.
    pub fn adopt(&mut self, ctx: &egui::Context, p: Package, at: Option<usize>) {
        let v: Value = serde_json::from_str(&p.tab).unwrap_or_default();
        let starts: Vec<_> = p.panes.into_iter().map(|(s, f)| Start::Moved(s.into(), f)).collect();
        let i = self.open_tab(ctx, &v, &mut starts.into_iter());
        let mut tab = self.tabs.remove(i);
        let leaves = tab.root.as_ref().map_or(vec![], Node::leaves);
        if let Some(id) = v["focus"].as_u64().and_then(|f| leaves.get(f as usize)) {
            tab.focus = *id;
        }
        tab.zoomed = v["zoomed"] == true;
        tab.broadcast = v["broadcast"] == true;
        let at = at.unwrap_or(i).min(self.tabs.len());
        self.tabs.insert(at, tab);
        self.switch_to(at);
    }

    /// Give a tab to another window, or a new one when there is no `to`. It comes back if that fails.
    fn give_tab(&mut self, ctx: &egui::Context, i: usize, to: Option<&ipc::Window>, name: &str) {
        let was_active = self.active;
        let r = self.detach_tab(ctx, i).and_then(|p| {
            let r = match to {
                Some(w) => ipc::give(w, &p),
                None => transfer::send_to_new_window(name, &p),
            };
            r.map_err(|e| {
                self.adopt(ctx, p, Some(i));
                self.switch_to(was_active);
                e.to_string()
            })
        });
        if let Err(e) = r {
            self.toast(format!("Could not move the tab: {e}"));
        }
    }

    /// `moveTab` with a window, which is given as for `-w`.
    fn move_tab_to(&mut self, ctx: &egui::Context, window: &str) {
        if cfg!(test) {
            return;
        }
        let me = std::process::id();
        let mut windows = ipc::windows();
        if matches!(window, "0" | "last") {
            windows.retain(|w| w.pid() != Some(me));
        }
        match ipc::resolve(window, &windows) {
            ipc::Target::Existing(w) if w.pid() == Some(me) => {}
            ipc::Target::Existing(w) => self.give_tab(ctx, self.active, Some(&w), ""),
            // On its own it would only trade one window for another
            ipc::Target::New(name) if name.is_empty() && self.tabs.len() < 2 => {}
            ipc::Target::New(name) => self.give_tab(ctx, self.active, None, &name),
        }
    }

    /// A tab was let go outside this window. Only the window it landed on can tell, because it is the
    /// one the pointer enters next, so ask them all.
    fn dropped_outside(&mut self, ctx: &egui::Context, tab: u64) {
        if cfg!(test) || self.tabs.iter().any(|t| t.id == tab && t.root.is_none()) {
            return;
        }
        let me = std::process::id();
        let asked = ipc::windows().iter().filter(|w| w.pid() != Some(me) && ipc::offer(w).is_ok()).count();
        if asked > 0 && quake::on_hyprland() {
            let _ = quake::nudge_pointer();
        }
        let since = Instant::now();
        self.offer = Some((tab, if asked == 0 { since.checked_sub(CLAIM_TIME).unwrap_or(since) } else { since }));
        ctx.request_repaint_after(CLAIM_TIME);
    }

    fn move_offers_along(&mut self, ctx: &egui::Context) {
        if let Some((pid, at)) = self.offered {
            if at.elapsed() > CLAIM_TIME {
                self.offered = None;
            } else if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
                self.offered = None;
                self.drop_at = Some((p, Instant::now()));
                if let Some(w) = ipc::windows().iter().find(|w| w.pid() == Some(pid)) {
                    let _ = ipc::claim(w);
                }
            }
        }
        if let Some((tab, at)) = self.offer {
            if at.elapsed() < CLAIM_TIME {
                ctx.request_repaint_after(CLAIM_TIME - at.elapsed());
                return;
            }
            self.offer = None;
            if let Some(i) = self.tabs.iter().position(|t| t.id == tab)
                && self.tabs.len() > 1
            {
                self.give_tab(ctx, i, None, "");
            }
        }
    }

    fn hear(&mut self, ctx: &egui::Context, m: ipc::Message) {
        match m {
            ipc::Message::Run(list) => {
                for a in &list {
                    self.run(ctx, a);
                }
                // Hiding the quake window mustn't bring it straight back
                if !list.iter().all(|a| a.name == "quakeMode") {
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
            }
            ipc::Message::Offer(pid) => self.offered = Some((pid, Instant::now())),
            ipc::Message::Claim(pid) => {
                let Some((tab, _)) = self.offer.take() else { return };
                let window = ipc::windows().into_iter().find(|w| w.pid() == Some(pid));
                if let (Some(w), Some(i)) = (window, self.tabs.iter().position(|t| t.id == tab)) {
                    self.give_tab(ctx, i, Some(&w), "");
                }
            }
            ipc::Message::Adopt(p) => {
                let at = self.drop_at.take().filter(|(p, t)| t.elapsed() < Duration::from_secs(3) && p.y < TAB_BAR);
                let at = at.map(|(p, _)| self.tab_centers.iter().filter(|c| **c < p.x).count());
                self.adopt(ctx, p, at);
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
        }
    }

    pub fn layout(&self) -> Value {
        json!({ "active": self.active, "snippets": self.snippets.is_some(), "tabs": self.tabs.iter().map(Self::describe_tab).collect::<Vec<_>>() })
    }

    /// Every pane, in the order `layout` has them.
    fn panes_in_order(&self) -> impl Iterator<Item = &Pane> {
        self.tabs.iter().flat_map(|t| t.root.iter().flat_map(Node::leaves).map(|id| &t.panes[&id]))
    }

    /// Copies the text of every pane when called, which may be on another thread.
    pub fn text_saver(&self) -> impl FnOnce() -> Vec<Saved> + Send + 'static {
        let savers: Vec<_> = self.panes_in_order().map(|p| p.session.saver()).collect();
        move || savers.into_iter().map(|s| s()).collect()
    }

    pub fn restore_layout(&mut self, ctx: &egui::Context, v: &Value, text: Vec<Saved>) {
        let mut starts = text.into_iter().map(Start::Saved).collect::<Vec<_>>().into_iter();
        for t in v["tabs"].as_array().into_iter().flatten() {
            if t["settings"] == true {
                self.open_settings();
            } else {
                self.open_tab(ctx, t, &mut starts);
            }
        }
        self.snippets = (v["snippets"] == true).then(|| SnippetsPane::new(false));
        self.switch_to(v["active"].as_u64().unwrap_or(0) as usize);
    }

    fn keeps_text(&self) -> bool {
        self.settings.globals.first_window_preference == FirstWindow::PersistedContent
    }

    /// What was saved before this was turned off shouldn't linger.
    fn forget_unwanted(&self) {
        if !cfg!(test) && !self.settings.broken {
            state::forget(self.settings.globals.first_window_preference == FirstWindow::DefaultProfile, !self.keeps_text());
        }
    }

    /// Carry on as a window from last time.
    fn restore_window(&mut self, ctx: &egui::Context, w: state::Window) {
        let text = if self.keeps_text() { state::load_text(&w) } else { vec![] };
        self.restore_layout(ctx, &w.layout, text);
        if !w.name.is_empty() && self.server.as_ref().is_some_and(|s| s.name.is_empty()) {
            self.rename_window(w.name);
        }
        self.window_id = w.id;
    }

    /// `force` saves right away, and `closing` says that the window is going away.
    fn save_layout(&mut self, ctx: &egui::Context, force: bool, closing: bool) {
        if cfg!(test)
            || self.saved.closed
            || self.is_quake()
            || self.settings.globals.first_window_preference == FirstWindow::DefaultProfile
        {
            return;
        }
        if !closing {
            self.place.look(ctx);
        }
        let keep = self.keeps_text();
        let output: Vec<u64> =
            if keep { self.panes_in_order().map(|p| p.session.shared.generation.load(Relaxed)).collect() } else { vec![] };
        let new_text = output != self.saved.output;
        if !force {
            let wait = SAVE_LAYOUT.saturating_sub(self.saved.checked.elapsed());
            let wait_text = SAVE_TEXT.saturating_sub(self.saved.text_at.elapsed());
            // There may be nothing to draw by then
            if new_text {
                ctx.request_repaint_after(wait.max(wait_text));
            }
            if !wait.is_zero() {
                ctx.request_repaint_after(wait);
                return;
            }
            if self.saved.thread.as_ref().is_some_and(|t| !t.is_finished()) {
                ctx.request_repaint_after(Duration::from_secs(1));
                return;
            }
        }
        self.saved.checked = Instant::now();
        let layout = self.layout();
        let workspace = if closing { self.place.get_now() } else { self.place.get() };
        let as_text = format!("{workspace:?} {layout}");
        if !closing && as_text == self.saved.layout && !(new_text && (force || self.saved.text_at.elapsed() >= SAVE_TEXT)) {
            return;
        }
        // An older save mustn't finish after this one
        if let Some(t) = self.saved.thread.take() {
            let _ = t.join();
        }
        let text = keep.then(|| self.text_saver());
        let name = self.server.as_ref().map_or(String::new(), |s| s.name.clone());
        let w = state::Window::new(self.window_id.clone(), name, layout, workspace);
        self.saved.closed = closing;
        let save = move || state::save_window(w, text.map(|t| t()), closing);
        if force {
            save();
        } else {
            self.saved.thread = Some(std::thread::spawn(save));
        }
        (self.saved.layout, self.saved.output, self.saved.text_at) = (as_text, output, Instant::now());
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

    fn remember_closed(&mut self, v: Value) {
        self.closed.push(v);
        if self.closed.len() > 50 {
            self.closed.remove(0);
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

    // ---- Paste ----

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

    // ---- Actions ----

    /// Run a command. False means it had nothing to do, so its key should reach the shell.
    pub fn run(&mut self, ctx: &egui::Context, a: &Action) -> bool {
        let dir = a.str("direction").and_then(Dir::parse);
        let n = self.tabs.len();
        let index = |k: &str| a.f64(k).map(|i| if i > LAST { n.saturating_sub(1) } else { i as usize });
        match a.name.as_str() {
            "newTab" | "splitPane" if a.str("type") == Some("snippets") => self.toggle_snippets(ctx),
            "newTab" => self.new_tab(ctx, a),
            "splitPane" => {
                if self.tab().is_none_or(|t| t.root.is_none()) {
                    self.new_tab(ctx, a);
                } else {
                    self.split(ctx, a);
                }
            }
            "newWindow" => {
                let v = Value::Array(vec![Action { name: "newTab".into(), args: a.args.clone() }.to_json()]);
                self.new_window(if a.args.is_empty() { None } else { Some(v) });
            }
            "duplicateTab" => {
                let Some(d) = self.tab().filter(|t| t.root.is_some()).map(|t| Self::describe_tab(t)) else { return false };
                self.open_described(ctx, &d);
            }
            "closeTab" => self.close_tab(index("index").unwrap_or(self.active)),
            "closeOtherTabs" => {
                let keep = index("index").unwrap_or(self.active);
                if keep >= n {
                    return false;
                }
                for i in (0..n).rev().filter(|i| *i != keep) {
                    self.close_tab(i);
                }
            }
            "closeTabsAfter" => {
                let keep = index("index").unwrap_or(self.active);
                for i in (keep + 1..n).rev() {
                    self.close_tab(i);
                }
            }
            "closePane" => {
                let (t, f) = (self.active, self.tab().map_or(0, |t| t.focus));
                self.close_pane(t, f);
            }
            "closeOtherPanes" => {
                let i = self.active;
                let Some(t) = self.tab() else { return false };
                let ids: Vec<_> = t.panes.keys().copied().filter(|p| *p != t.focus).collect();
                for id in ids {
                    self.close_pane(i, id);
                }
            }
            "closeWindow" => self.request_close(ctx),
            "quit" => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            "restoreLastClosed" => {
                let Some(v) = self.closed.pop() else { return false };
                self.open_described(ctx, &v);
            }
            "nextTab" | "prevTab" => {
                if n < 2 {
                    return true;
                }
                let mru = match a.str("tabSwitcherMode") {
                    Some(m) => m == "mru",
                    None => self.settings.globals.tab_switcher_mode == TabSwitcher::Mru,
                };
                if mru {
                    let mut order: Vec<usize> = (0..n).collect();
                    order.sort_by_key(|i| std::cmp::Reverse(self.tabs[*i].used));
                    self.switch_to(order[if a.name == "nextTab" { 1 } else { n - 1 }]);
                } else {
                    self.switch_to((self.active + if a.name == "nextTab" { 1 } else { n - 1 }) % n);
                }
            }
            "switchToTab" => self.switch_to(index("index").unwrap_or(0)),
            "moveTab" if a.str("window").is_some_and(|w| !w.is_empty()) => self.move_tab_to(ctx, a.str("window").unwrap()),
            "moveTab" => {
                let to = match a.str("direction") {
                    _ if n == 0 => return false,
                    Some("forward") => (self.active + 1).min(n - 1),
                    Some("backward") => self.active.saturating_sub(1),
                    _ => return false,
                };
                self.tabs.swap(self.active, to);
                self.active = to;
            }
            "moveFocus" => return self.move_focus(a.str("direction").unwrap_or("")),
            "focusPane" => {
                let i = a.f64("id").unwrap_or(0.0) as usize;
                let id = self.tab().and_then(|t| t.root.as_ref()?.leaves().get(i).copied());
                if let Some(i) = id {
                    self.focus_pane(i)
                }
            }
            "swapPane" => {
                let Some(t) = self.tab() else { return false };
                let Some(o) = t.toward(a.str("direction").unwrap_or("previous")) else { return false };
                let f = t.focus;
                t.root.as_mut().unwrap().swap(f, o);
            }
            "resizePane" => {
                let Some(t) = self.tab() else { return false };
                let (f, Some(r), Some(d)) = (t.focus, t.root.as_mut(), dir) else { return false };
                return r.resize(f, d, 0.05);
            }
            "movePane" => self.move_pane(a.f64("index").unwrap_or(0.0)),
            "togglePaneZoom" => {
                let Some(t) = self.tab() else { return false };
                t.zoomed = !t.zoomed && t.panes.len() > 1;
            }
            "toggleSplitOrientation" => {
                let Some(t) = self.tab() else { return false };
                let f = t.focus;
                return t.root.as_mut().is_some_and(|r| r.toggle_orientation(f));
            }
            "toggleBroadcastInput" => {
                let Some(t) = self.tab() else { return false };
                t.broadcast = !t.broadcast;
                let on = t.broadcast;
                self.toast(if on { "Input goes to every pane in this tab" } else { "Broadcast input is off" });
            }
            "commandPalette" => {
                let line = a.str("launchMode") == Some("commandLine");
                self.palette = if self.palette.is_some() { None } else { Some(Palette::commands(line)) };
            }
            "tabSearch" => self.palette = Some(Palette::tabs()),
            "openSettings" => match a.str("target").unwrap_or("settingsUI") {
                "settingsUI" => self.open_settings(),
                "defaultsFile" => {
                    let p = settings::state_dir().join("defaults.json");
                    let _ = settings::write_atomic(&p, settings::DEFAULTS_JSON);
                    self.open_file(&p);
                }
                "directory" => self.open_file(&settings::config_dir()),
                _ => self.open_file(&self.settings.path.clone()),
            },
            "openNewTabDropdown" => self.menu_open = !self.menu_open,
            "openTabRenamer" => {
                let Some(t) = self.tab() else { return false };
                self.rename = Some((t.id, t.title(), true));
            }
            "renameTab" => {
                let title = a.str("title").filter(|t| !t.is_empty()).map(String::from);
                if let Some(t) = self.tab() {
                    t.title = title;
                }
            }
            "openTabColorPicker" => self.color_picker = self.tab().map(|t| t.id),
            "setTabColor" => {
                let c = a.str("color").and_then(Color::parse);
                if let Some(t) = self.tab() {
                    t.color = c;
                }
            }
            "openWindowRenamer" => self.dialog = Some(Dialog::RenameWindow(self.server.as_ref().map_or(String::new(), |s| s.name.clone()))),
            "renameWindow" => self.rename_window(a.str("name").unwrap_or("").into()),
            "identifyWindow" => {
                let (id, name) = self.server.as_ref().map_or((0, String::new()), |s| (s.id, s.name.clone()));
                self.toast(format!("Window {id}{}", if name.is_empty() { String::new() } else { format!(": {name}") }));
            }
            "quakeMode" => self.quake_mode(ctx),
            "openAbout" => self.dialog = Some(Dialog::About),
            "toggleFullscreen" => {
                let f = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!f));
            }
            "setFullScreen" => ctx.send_viewport_cmd(ViewportCommand::Fullscreen(a.bool("isFullScreen").unwrap_or(true))),
            "setMaximized" => ctx.send_viewport_cmd(ViewportCommand::Maximized(a.bool("isMaximized").unwrap_or(true))),
            "toggleFocusMode" => self.focus_mode = !self.focus_mode,
            "setFocusMode" => self.focus_mode = a.bool("isFocusMode").unwrap_or(true),
            "toggleAlwaysOnTop" => {
                self.on_top = !self.on_top;
                self.apply_level(ctx);
            }
            "multipleActions" => {
                for v in a.args.get("actions").and_then(Value::as_array).cloned().unwrap_or_default() {
                    if let Ok(a) = Action::from_json(&v) {
                        self.run(ctx, &a);
                    }
                }
            }
            "wt" if let Some(args) = cli::for_window(a.str("commandline").unwrap_or("")) => self.start(&args, &[]),
            "wt" => match cli::parse_line(a.str("commandline").unwrap_or("")) {
                Ok(list) => list.iter().for_each(|a| {
                    self.run(ctx, a);
                }),
                Err(e) => self.toast(e),
            },
            "paste" => {
                if let Some(t) = clip::get(ctx) {
                    self.paste(t);
                }
            }
            "sendInput" => {
                let b = a.str("input").unwrap_or("").as_bytes().to_vec();
                self.each_target(|p| p.send(b.clone()));
            }
            "showSuggestions" => {
                let source = a.args.get("source").cloned().unwrap_or("all".into());
                let wants = |s: &str| source == s || source.as_array().is_some_and(|l| l.iter().any(|v| v == s));
                if !wants("tasks") && !wants("all") {
                    self.toast("Only snippets (\"tasks\") can be suggested so far");
                    return true;
                }
                let cwd = self.pane().and_then(|p| p.session.cwd());
                let list = snippets::commands(&self.settings, cwd.as_deref());
                if list.is_empty() {
                    self.toast("There are no snippets yet");
                } else {
                    self.palette = Some(Palette::menu("Snippets", list));
                }
            }
            "saveSnippet" => {
                let name = a.str("name").unwrap_or("").to_string();
                match a.str("commandline") {
                    Some(c) => self.save_snippet(ctx, &name, c, a.str("keyChord")),
                    None => {
                        let input = self.pane().and_then(|p| p.selected_text()).unwrap_or_default();
                        self.dialog = Some(Dialog::SaveSnippet { name, input: input.trim_end().into(), run: true });
                    }
                }
            }
            "exportBuffer" => {
                let Some(text) = self.pane().map(|p| p.session.text()) else { return false };
                match a.str("path") {
                    Some(p) => {
                        let p = settings::expand(p);
                        match std::fs::write(&p, text) {
                            Ok(()) => self.toast(format!("Saved {p}")),
                            Err(e) => self.toast(format!("Could not save {p}: {e}")),
                        }
                    }
                    None => {
                        let title: String =
                            self.tab().unwrap().title().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).take(40).collect();
                        self.dialog = Some(Dialog::Export(format!("~/{title}.txt")));
                    }
                }
            }
            "searchWeb" => {
                let Some(t) = self.pane().and_then(|p| p.selected_text()) else { return false };
                let q: String = t
                    .trim()
                    .bytes()
                    .map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") })
                    .collect();
                let url = a.str("queryUrl").unwrap_or(&self.settings.globals.search_web_default_query_url).replace("%s", &q);
                open_url(&url);
            }
            "restartConnection" => {
                let s = self.settings.clone();
                if let Some(p) = self.pane() {
                    p.restart(&s, ctx)
                }
            }
            "unbound" => {}
            _ => return self.run_in_pane(ctx, a),
        }
        true
    }

    fn save_snippet(&mut self, ctx: &egui::Context, name: &str, input: &str, keys: Option<&str>) {
        let mut s = self.settings.clone();
        match s.add_snippet(name, input, keys) {
            Ok(()) => {
                self.apply_settings(ctx, s);
                self.toast("Snippet saved");
            }
            Err(e) => {
                self.settings_changed.store(true, Relaxed);
                self.toast(e);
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

    /// Actions that only concern the focused pane.
    fn run_in_pane(&mut self, ctx: &egui::Context, a: &Action) -> bool {
        let s = self.settings.clone();
        let Some(t) = self.tab() else { return false };
        if matches!(a.name.as_str(), "adjustFontSize" | "resetFontSize") {
            let d = a.f64("delta").unwrap_or(1.0) as f32;
            for p in t.panes.values_mut().filter(|p| p.id == t.focus) {
                let size = p.profile.font.size;
                p.zoom = if a.name == "resetFontSize" { 1.0 } else { ((size * p.zoom + d).clamp(4.0, 128.0)) / size };
            }
            return t.root.is_some();
        }
        let Some(p) = t.pane() else { return false };
        let page = p.session.size.rows as i32;
        let rows = a.f64("rowsToScroll").map_or(3, |r| r as i32);
        match a.name.as_str() {
            "copy" => {
                let dismiss = a.bool("dismissSelection").unwrap_or(true);
                return p.copy(ctx, &s, a.bool("singleLine") == Some(true), dismiss);
            }
            "selectAll" => p.select_all(),
            "markMode" => p.toggle_mark_mode(),
            "toggleBlockSelection" => p.block_mode = !p.block_mode,
            "switchSelectionEndpoint" => p.switch_endpoint(),
            "showContextMenu" => p.menu_at = Some(p.rect.center()),
            "scrollUp" => p.scroll(Scroll::Delta(rows)),
            "scrollDown" => p.scroll(Scroll::Delta(-rows)),
            "scrollUpPage" => p.scroll(Scroll::Delta(page)),
            "scrollDownPage" => p.scroll(Scroll::Delta(-page)),
            "scrollToTop" => p.scroll(Scroll::Top),
            "scrollToBottom" => p.scroll(Scroll::Bottom),
            "clearBuffer" => p.clear(a.str("clear").unwrap_or("all")),
            "scrollToMark" => p.scroll_to_mark(a.str("direction").unwrap_or("previous")),
            "addMark" => p.session.mark_here(),
            "clearAllMarks" | "clearMark" => p.session.clear_marks(),
            "selectCommand" => p.select_mark(a.str("direction").unwrap_or("prev"), false),
            "selectOutput" => p.select_mark(a.str("direction").unwrap_or("prev"), true),
            "find" => p.open_search(),
            "findMatch" => {
                if p.search.is_none() {
                    return false;
                }
                p.step_search(a.str("direction") != Some("prev"));
            }
            "toggleShaderEffects" => p.effects = !p.effects,
            "toggleReadOnlyMode" => {
                p.read_only = !p.read_only;
                let on = p.read_only;
                self.toast(if on { "This pane is now read-only" } else { "This pane accepts input again" });
            }
            "adjustOpacity" => {
                let v = a.f64("opacity").unwrap_or(0.0) as f32;
                let o = if a.bool("relative") == Some(false) { v } else { p.opacity() * 100.0 + v };
                p.opacity = Some(o.clamp(0.0, 100.0));
            }
            "setColorScheme" => {
                let Some(name) = a.str("colorScheme") else { return false };
                let mut args = serde_json::Map::new();
                args.insert("colorScheme".into(), name.into());
                let prof = profile_for_args(&s, &Action { name: String::new(), args }, Some(&p.profile));
                p.set_profile(prof, &s);
            }
            _ => {
                self.toast(format!("\"{}\" isn't supported here yet", a.name));
            }
        }
        true
    }

    fn move_focus(&mut self, d: &str) -> bool {
        let Some(t) = self.tab() else { return false };
        // With one pane there is nothing to move to, so alt+arrows keep working in the shell
        if t.panes.len() < 2 {
            return false;
        }
        if let Some(i) = t.toward(d) {
            self.focus_pane(i);
        }
        true
    }

    fn move_pane(&mut self, index: f64) {
        let from = self.active;
        let to = if index > LAST { self.tabs.len() } else { index as usize };
        let Some(t) = self.tab() else { return };
        if t.root.is_none() || to == from || (t.panes.len() == 1 && to >= self.tabs.len()) {
            return;
        }
        let t = &mut self.tabs[from];
        let id = t.focus;
        let Some(pane) = t.panes.remove(&id) else { return };
        t.root = t.root.take().and_then(|r| r.without(id));
        t.history.retain(|h| *h != id);
        t.zoomed = false;
        let emptied = t.root.is_none();
        if let Some(r) = &t.root {
            t.focus = t.history.pop().unwrap_or(r.leaves()[0]);
        }
        let dest = self.tabs.get(to).filter(|d| d.root.is_some()).map(|d| d.id);
        let gone = self.tabs[from].id;
        match dest {
            Some(d) => {
                let i = self.tabs.iter().position(|t| t.id == d).unwrap();
                let t = &mut self.tabs[i];
                let target = t.focus;
                t.root.as_mut().unwrap().split(target, Node::Leaf(id), Dir::Right, 0.5);
                t.panes.insert(id, pane);
                self.switch_to(i);
                self.focus_pane(id);
            }
            None => {
                self.insert_tab(Some(Node::Leaf(id)), [(id, pane)].into(), false);
            }
        }
        if emptied && let Some(i) = self.tabs.iter().position(|t| t.id == gone) {
            self.tabs.remove(i);
            if i < self.active {
                self.active -= 1;
            }
        }
    }

    fn new_window(&mut self, actions: Option<Value>) {
        match actions {
            Some(a) => self.start_window(&[("SASHLIGHT_STARTUP", a.to_string())]),
            None => self.start_window(&[]),
        }
    }

    fn start_window(&mut self, env: &[(&str, String)]) {
        self.start(&["-w".into(), "new".into()], env);
    }

    /// Run another Sashlight.
    fn start(&mut self, args: &[String], env: &[(&str, String)]) {
        if cfg!(test) {
            return;
        }
        let start = |exe| std::process::Command::new(exe).args(args).envs(env.iter().map(|(k, v)| (k, v))).spawn();
        match std::env::current_exe().and_then(start) {
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
            }
            Err(e) => self.toast(format!("Could not open a window: {e}")),
        }
    }

    fn is_quake(&self) -> bool {
        self.server.as_ref().is_some_and(|s| s.name == quake::NAME)
    }

    /// Show or hide the quake window, which may be this one.
    fn quake_mode(&mut self, ctx: &egui::Context) {
        if cfg!(test) {
            return;
        }
        if self.is_quake() && !quake::on_hyprland() {
            let shown = ctx.input(|i| i.focused && i.viewport().minimized != Some(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(shown));
            if !shown {
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            return;
        }
        match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg("--quake").spawn()) {
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
            }
            Err(e) => self.toast(format!("Could not open the quake window: {e}")),
        }
    }

    fn rename_window(&mut self, name: String) {
        if let Some(s) = &mut self.server {
            s.name = name;
            s.announce();
        }
    }

    fn apply_level(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if self.on_top {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        }));
    }

    fn request_close(&mut self, ctx: &egui::Context) {
        let terminals = self.tabs.iter().filter(|t| t.root.is_some()).count();
        if self.settings.globals.confirm_close_all_tabs && terminals > 1 {
            self.dialog = Some(Dialog::CloseWindow);
        } else {
            self.quitting = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    // ---- Per-frame work ----

    /// Everything that must happen even while the window is hidden.
    pub fn tick(&mut self, ctx: &egui::Context) {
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
        self.move_offers_along(ctx);
        for a in std::mem::take(&mut self.pending) {
            self.run(ctx, &a);
        }

        let mut close = vec![];
        let window_focused = ctx.input(|i| i.focused);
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
                            attention |= p.profile.bell("taskbar") && !window_focused;
                            if p.profile.bell("audible") && !quiet {
                                ring(p.profile.raw.get("bellSound"));
                            }
                        }
                        TermEvent::Exited(r) => {
                            p.session.exited = true;
                            // A shell passes on its last command's status, so a nonzero exit is only
                            // suspicious when it comes straight after launch.
                            let quick = p.session.started.elapsed() < Duration::from_secs(1);
                            let go = match p.profile.close_on_exit {
                                CloseOnExit::Always => true,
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
        self.settings = new;
        self.forget_unwanted();
        self.images.clear();
        self.icons_for = 0.0;
        self.on_top = self.settings.globals.always_on_top;
        self.apply_level(ctx);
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

    fn overlay_open(&self) -> bool {
        self.palette.is_some() || self.dialog.is_some() || self.rename.is_some() || self.color_picker.is_some() || self.menu_open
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
        if focused != self.was_focused {
            self.was_focused = focused;
            if focused {
                if let Some(s) = &self.server {
                    s.announce();
                }
            } else if self.settings.globals.auto_hide_window && self.is_quake() && quake::on_hyprland() {
                std::thread::spawn(|| quake::show(quake::Show::Off, std::process::id()));
            } else if self.settings.globals.auto_hide_window {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            let many = self.tabs.iter().filter(|t| t.root.is_some()).count() > 1;
            let ask = !self.quitting && self.settings.globals.confirm_close_all_tabs && many;
            // Even when asking first: at logout there may be no time for an answer
            self.save_layout(&ctx, true, !ask);
            if ask {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.dialog = Some(Dialog::CloseWindow);
            }
        }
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
        if let Some((id, ws)) = &self.placing {
            // The window appears with its first frame, and until then its title says where it goes.
            // On a hidden workspace, the second frame is the last one until it is shown.
            if ctx.cumulative_frame_nr() == 0 {
                ctx.request_repaint();
                return;
            }
            place::done(id, ws);
            self.placing = None;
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

    fn context_menu(&mut self, ctx: &egui::Context) {
        let map = self.settings.actions.clone();
        let Some(p) = self.pane() else { return };
        let Some(at) = p.menu_at else { return };
        let selected = p.has_selection();
        let mut open = true;
        let mut run = None;
        egui::Popup::new(
            egui::Id::unique("context"),
            ctx.clone(),
            at,
            egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("context_layer")),
        )
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .show(|ui| {
            ui.set_min_width(200.0);
            let mut item = |ui: &mut Ui, label: &str, a: Action, on: bool| {
                if ui.add_enabled(on, egui::Button::new(label).shortcut_text(map.chord_text(&a))).clicked() {
                    run = Some(a);
                }
            };
            item(ui, "Copy", Action::new("copy", json!({ "singleLine": false })), selected);
            item(ui, "Paste", Action::simple("paste"), true);
            item(ui, "Select all", Action::simple("selectAll"), true);
            item(ui, "Find...", Action::simple("find"), true);
            item(ui, "Search the web", Action::simple("searchWeb"), selected);
            item(ui, "Save as snippet...", Action::simple("saveSnippet"), selected);
            ui.separator();
            item(ui, "Split pane right", Action::new("splitPane", json!({ "split": "right", "splitMode": "duplicate" })), true);
            item(ui, "Split pane down", Action::new("splitPane", json!({ "split": "down", "splitMode": "duplicate" })), true);
            item(ui, "Duplicate tab", Action::simple("duplicateTab"), true);
            item(ui, "Restart connection", Action::simple("restartConnection"), true);
            item(ui, "Close pane", Action::simple("closePane"), true);
        });
        if !open || run.is_some() {
            p.menu_at = None;
        }
        if let Some(a) = run {
            self.run(ctx, &a);
        }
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

    // ---- Tab bar ----

    fn theme_color(&self, c: &str, terminal: Color32) -> Option<Color32> {
        match c {
            "accent" => Some(ACCENT),
            "terminalBackground" => Some(terminal),
            c => Color::parse(c).map(Color::egui),
        }
    }

    fn tab_bar(&mut self, ui: &mut Ui, bar: Rect, theme: &Theme, focused: bool, dark: bool) {
        let ctx = ui.ctx().clone();
        let light = theme.app == "light";
        let panel = ui.visuals().panel_fill;
        let term_bg = |app: &Self, t: &Tab| t.panes.get(&t.focus).map_or(panel, |p| p.background(&app.settings, dark));
        let row = if focused { &theme.tab_row_background } else { &theme.tab_row_unfocused_background };
        let current = self.tabs.get(self.active).map_or(Color32::BLACK, |t| term_bg(self, t));
        let row = row.as_deref().and_then(|c| self.theme_color(c, current)).unwrap_or(if light {
            Color32::from_gray(0xDA)
        } else {
            Color32::from_gray(0x2B)
        });
        let painter = ui.painter().with_clip_rect(bar);
        painter.rect_filled(bar, 0.0, row);
        let ink = |bg: Color32| {
            let over = |a: u8, b: u8| (a as f32 + b as f32 * (1.0 - bg.a() as f32 / 255.0)) as u8;
            let c = Color(over(bg.r(), row.r()), over(bg.g(), row.g()), over(bg.b(), row.b()), 255);
            if c.is_dark() { Color32::from_gray(240) } else { Color32::from_gray(25) }
        };

        let drag = ui.interact(bar, ui.scope_id().with("titlebar"), Sense::click_and_drag());
        if drag.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let m = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!m));
        }

        let caption = match self.settings.globals.window_buttons {
            WindowButtons::Automatic => self.settings.globals.show_tabs_in_titlebar && !self.tiling,
            WindowButtons::Always => true,
            WindowButtons::Never => false,
        };
        let right = bar.max.x - if caption { 46.0 * 3.0 } else { 0.0 };
        let avail = (right - bar.min.x - 8.0 - 76.0).max(60.0);
        let n = self.tabs.len().max(1) as f32;
        let mode = self.settings.globals.tab_width_mode;
        let mut widths: Vec<f32> = (0..self.tabs.len())
            .map(|i| match mode {
                TabWidth::Equal => 240.0,
                TabWidth::Compact if i != self.active => 44.0,
                _ => {
                    let g = painter.layout_no_wrap(self.tabs[i].title(), FontId::proportional(12.5), Color32::WHITE);
                    (g.size().x + 70.0).clamp(80.0, 320.0)
                }
            })
            .collect();
        let total: f32 = widths.iter().sum();
        if total > avail {
            let each = avail / n;
            widths.iter_mut().for_each(|w| *w = (*w * avail / total).max(each.min(36.0)));
        }

        let mut x = bar.min.x + 8.0;
        let (mut switch, mut close, mut reorder, mut act) = (None, None, None, None);
        let pointer = ctx.input(|i| i.pointer.latest_pos());
        self.tab_centers.clear();
        for (i, w) in widths.into_iter().enumerate() {
            let slot = Rect::from_min_max(pos2(x, bar.min.y + 7.0), pos2(x + w, bar.max.y));
            x += w;
            self.tab_centers.push(slot.center().x);
            let t = &self.tabs[i];
            let (tid, active) = (t.id, i == self.active);
            let mut r = slot;
            if let (Some(d), Some(p)) = (&mut self.drag, pointer)
                && d.tab == tid
            {
                d.at = p;
                let min = (p.x - d.grab).clamp(bar.min.x, (right - w).max(bar.min.x));
                r = Rect::from_min_size(pos2(min, slot.min.y), slot.size());
                let c = r.center().x;
                if c < slot.min.x && i > 0 {
                    reorder = Some((i, i - 1));
                } else if c > slot.max.x && i + 1 < self.tabs.len() {
                    reorder = Some((i, i + 1));
                }
            }
            let resp = ui.interact(r, ui.scope_id().with(("tab", tid)), Sense::click_and_drag());
            if resp.is_pointer_button_down_on() && !active && ctx.input(|i| i.pointer.primary_pressed()) {
                switch = Some(i);
            }
            if resp.drag_started_by(egui::PointerButton::Primary)
                && let Some(p) = resp.interact_pointer_pos()
            {
                self.drag = Some(Drag { tab: tid, grab: p.x - slot.min.x, at: p });
            }
            if resp.middle_clicked() {
                close = Some(i);
            }
            if resp.double_clicked() {
                self.rename = Some((tid, self.tabs[i].title(), true));
            }
            let t = &self.tabs[i];
            let hovered = resp.hovered() || pointer.is_some_and(|p| r.contains(p));
            let term = term_bg(self, t);
            let custom = t.color().map(Color::egui);
            let bg = if active {
                custom.unwrap_or(theme.tab_background.as_deref().and_then(|c| self.theme_color(c, term)).unwrap_or(term))
            } else {
                let base = custom
                    .map(|c| c.gamma_multiply(0.45))
                    .or(theme.tab_unfocused_background.as_deref().and_then(|c| self.theme_color(c, term)))
                    .unwrap_or(Color32::TRANSPARENT);
                if hovered && base == Color32::TRANSPARENT {
                    if light { Color32::from_black_alpha(18) } else { Color32::from_white_alpha(18) }
                } else {
                    base
                }
            };
            painter.rect_filled(r, CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, bg);
            let fg = ink(bg);
            if !active && i + 1 != self.active && i + 1 < self.tabs.len() && !hovered {
                painter.vline(r.max.x, egui::Rangef::new(r.min.y + 8.0, r.max.y - 8.0), Stroke::new(1.0, fg.gamma_multiply(0.2)));
            }

            let mut left = r.min.x + 10.0;
            let ir = Rect::from_center_size(pos2(left + 8.0, r.center().y), vec2(16.0, 16.0));
            let progress =
                t.panes.values().map(|p| *p.session.shared.progress.lock().unwrap()).max_by_key(|p| p.0.min(1)).unwrap_or((0, 0));
            if progress.0 != 0 {
                ring_progress(&painter, ir, progress, fg);
                if progress.0 == 3 {
                    ctx.request_repaint_after(Duration::from_millis(33));
                }
                left += ICON_STEP;
            } else if !theme.icon_hidden {
                let icon = t.panes.get(&t.focus).map_or(Some("⚙".to_string()), |p| p.profile.icon.clone());
                paint_profile_icon(&painter, &mut self.engine, ir, icon.as_deref(), fg);
                left += ICON_STEP;
            }
            let t = &self.tabs[i];
            for (on, icon) in
                [(t.bell, "🔔"), (t.zoomed, "🔍"), (t.broadcast, "📡"), (t.panes.get(&t.focus).is_some_and(|p| p.read_only), "🔒")]
            {
                if on && w > 80.0 {
                    painter.text(pos2(left, r.center().y), Align2::LEFT_CENTER, icon, FontId::proportional(11.0), fg);
                    left += 16.0;
                }
            }

            let show_x = w > 60.0
                && match theme.close_button {
                    CloseButton::Always => true,
                    CloseButton::Hover => hovered,
                    CloseButton::ActiveOnly => active,
                    CloseButton::Never => false,
                };
            let text_right = r.max.x - if show_x { 32.0 } else { 8.0 };
            if self.rename.as_ref().is_some_and(|r| r.0 == tid) {
                let edit = Rect::from_min_max(pos2(left, r.center().y - 11.0), pos2(text_right.max(left + 60.0), r.center().y + 11.0));
                let (_, text, first) = self.rename.as_mut().unwrap();
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(edit));
                let e = child.add(egui::TextEdit::singleline(text).desired_width(edit.width()).id(egui::Id::unique("rename_tab")));
                if std::mem::take(first) {
                    e.request_focus();
                    select_all_text(&ctx, e.id, text.chars().count());
                } else if ctx.input(|i| i.key_pressed(EKey::Escape)) {
                    self.rename = None;
                } else if e.lost_focus() {
                    let title = std::mem::take(text);
                    self.tabs[i].title = (!title.trim().is_empty()).then_some(title);
                    self.rename = None;
                }
            } else {
                let g = painter.layout_job(egui::text::LayoutJob {
                    wrap: egui::text::TextWrapping {
                        max_width: (text_right - left).max(0.0),
                        max_rows: 1,
                        break_anywhere: true,
                        ..Default::default()
                    },
                    ..egui::text::LayoutJob::single_section(
                        t.title(),
                        egui::TextFormat::simple(FontId::proportional(12.5), fg.gamma_multiply(if active { 1.0 } else { 0.8 })),
                    )
                });
                if g.elided {
                    resp.clone().on_hover_text(self.tabs[i].title());
                }
                if text_right - left > 12.0 {
                    painter.galley(pos2(left, r.center().y - g.size().y / 2.0), g, fg);
                }
            }
            if show_x {
                let xr = Rect::from_center_size(pos2(r.max.x - 18.0, r.center().y), vec2(20.0, 20.0));
                if icon_button(ui, &painter, xr, ("close", tid), Icon::Cross, fg).clicked() {
                    close = Some(i);
                }
            }
            egui::Popup::context_menu(&resp).show(|ui| {
                ui.set_min_width(200.0);
                for (label, a) in [
                    ("Change tab color...", Action::simple("openTabColorPicker")),
                    ("Rename tab", Action::simple("openTabRenamer")),
                    ("Duplicate tab", Action::simple("duplicateTab")),
                    ("Move tab to new window", Action::new("moveTab", json!({ "window": "new" }))),
                    ("Split tab", Action::new("splitPane", json!({ "split": "auto", "splitMode": "duplicate" }))),
                    ("Export text", Action::simple("exportBuffer")),
                    ("Find", Action::simple("find")),
                    ("", Action::default()),
                    ("Close tabs after this", Action::simple("closeTabsAfter")),
                    ("Close other tabs", Action::simple("closeOtherTabs")),
                    ("Close tab", Action::simple("closeTab")),
                ] {
                    if label.is_empty() {
                        ui.separator();
                    } else if ui.add(egui::Button::new(label).shortcut_text(self.settings.actions.chord_text(&a))).clicked() {
                        act = Some((i, a));
                    }
                }
            });
            if self.color_picker == Some(tid) {
                self.pick_color(&ctx, i, r);
            }
        }
        if self.drag.is_some() && !ctx.input(|i| i.pointer.primary_down()) {
            let d = self.drag.take().unwrap();
            // The pointer may have left by now, so go by where the button came up
            let up = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::PointerButton { pos, pressed: false, .. } => Some(*pos),
                    _ => None,
                })
            });
            if !ctx.content_rect().contains(up.unwrap_or(d.at)) {
                self.dropped_outside(&ctx, d.tab);
            }
        } else if self.drag.as_ref().is_some_and(|d| !ctx.content_rect().contains(d.at)) {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
        }

        // New tab, and its menu
        let plus = Rect::from_center_size(pos2(x + 22.0, bar.center().y + 2.0), vec2(32.0, 28.0));
        let more = Rect::from_center_size(pos2(x + 54.0, bar.center().y + 2.0), vec2(28.0, 28.0));
        let fg = ink(row);
        if icon_button(ui, &painter, plus, "plus", Icon::Plus, fg).on_hover_text("New tab").clicked() {
            act = Some((self.active, Action::simple("newTab")));
        }
        let menu = icon_button(ui, &painter, more, "more", Icon::Chevron, fg);
        if menu.clicked() {
            self.menu_open = !self.menu_open;
        }
        if self.menu_open {
            self.new_tab_menu(&ctx, &menu);
        }

        if caption {
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            for (k, icon) in [Icon::Minimize, Icon::Maximize, Icon::Cross].into_iter().enumerate() {
                let r = Rect::from_min_size(pos2(right + 46.0 * k as f32, bar.min.y), vec2(46.0, 32.0));
                if icon_button(ui, &painter, r, ("caption", k), icon, fg).clicked() {
                    match k {
                        0 => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                        1 => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                        _ => self.request_close(&ctx),
                    }
                }
            }
        }

        if let Some(i) = switch {
            self.switch_to(i);
        }
        if let Some((a, b)) = reorder {
            self.tabs.swap(a, b);
            if self.active == a {
                self.active = b;
            } else if self.active == b {
                self.active = a;
            }
            ctx.request_repaint();
        }
        if let Some((i, a)) = act {
            self.switch_to(i);
            self.run(&ctx, &a);
        }
        if let Some(i) = close {
            self.close_tab(i);
        }
    }

    fn pick_color(&mut self, ctx: &egui::Context, i: usize, under: Rect) {
        let mut open = true;
        let mut picked = None;
        let tab = &self.tabs[i];
        let mut custom = tab.color.unwrap_or(Color(0x4C, 0xA0, 0xE0, 255));
        egui::Popup::new(
            egui::Id::unique("tab_color"),
            ctx.clone(),
            under,
            egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("tab_color_layer")),
        )
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            const COLORS: [&str; 16] = [
                "#8B0000", "#FF0000", "#FF4500", "#FFA500", "#FFD700", "#ADFF2F", "#32CD32", "#006400", "#008080", "#00FFFF", "#1E90FF",
                "#00008B", "#4B0082", "#8A2BE2", "#FF00FF", "#FF69B4",
            ];
            egui::Grid::new("swatches").spacing([6.0, 6.0]).show(ui, |ui| {
                for (k, c) in COLORS.iter().enumerate() {
                    let c = Color::parse(c).unwrap();
                    let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                    ui.painter().rect_filled(r, 4.0, c.egui());
                    if resp.hovered() {
                        ui.painter().rect_stroke(r, 4.0, Stroke::new(2.0, ui.visuals().strong_text_color()), egui::StrokeKind::Outside);
                    }
                    if resp.clicked() {
                        picked = Some((Some(c), true));
                    }
                    if k % 4 == 3 {
                        ui.end_row();
                    }
                }
            });
            ui.horizontal(|ui| {
                let mut rgb = [custom.0, custom.1, custom.2];
                if ui.color_edit_button_srgb(&mut rgb).changed() {
                    custom = Color(rgb[0], rgb[1], rgb[2], 255);
                    picked = Some((Some(custom), false));
                }
                ui.label("Custom");
                if ui.button("Reset").clicked() {
                    picked = Some((None, true));
                }
            });
        });
        if let Some((c, done)) = picked {
            self.tabs[i].color = c;
            open &= !done;
        }
        if !open {
            self.color_picker = None;
        }
    }

    fn new_tab_menu(&mut self, ctx: &egui::Context, button: &egui::Response) {
        let entries = crate::menu::build(&self.settings);
        let mut open = true;
        let mut chosen = None;
        let default = self.settings.default_profile().guid.clone();
        let App { settings, engine, .. } = self;
        egui::Popup::menu(button).id(egui::Id::unique("new_tab_menu")).open_bool(&mut open).show(|ui| {
            ui.set_min_width(250.0);
            egui::ScrollArea::vertical()
                .max_height(ctx.content_rect().height() - 180.0)
                .show(ui, |ui| menu_entries(ui, &entries, settings, engine, &default, &mut chosen));
            ui.separator();
            for (label, a) in [
                ("Settings", Action::new("openSettings", json!({ "target": "settingsUI" }))),
                ("Command palette", Action::simple("commandPalette")),
                ("About", Action::simple("openAbout")),
            ] {
                if ui.add(egui::Button::new(label).shortcut_text(settings.actions.chord_text(&a))).clicked() {
                    chosen = Some(a);
                }
            }
        });
        if ctx.input(|i| i.key_pressed(EKey::Escape)) {
            open = false;
        }
        if let Some(mut a) = chosen {
            open = false;
            // As in WT: alt opens in a pane, shift in a window
            let m = ctx.input(|i| i.modifiers);
            if a.name == "newTab" && m.alt {
                a.name = "splitPane".into();
            } else if a.name == "newTab" && m.shift {
                a.name = "newWindow".into();
            }
            self.pending.push(a);
            ctx.request_repaint();
        }
        self.menu_open = open;
    }

    // ---- Overlays ----

    fn show_palette(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.palette.take() else { return };
        let titles: Vec<String> = self.tabs.iter().map(Tab::title).collect();
        match p.show(ctx, &self.settings, &titles, &self.recent) {
            crate::palette::Pick::Open => self.palette = Some(p),
            crate::palette::Pick::Closed => {}
            crate::palette::Pick::Tab(i) => self.switch_to(i),
            crate::palette::Pick::Command(c) => {
                if p.is_root() {
                    self.recent.retain(|r| *r != c.id);
                    self.recent.insert(0, c.id.clone());
                    self.recent.truncate(5);
                    if !cfg!(test) {
                        state::update(|st| st.recent_commands = self.recent.clone());
                    }
                }
                self.run_command(ctx, &c);
            }
            crate::palette::Pick::Line(l) => {
                self.run(ctx, &Action::new("wt", json!({ "commandline": l })));
            }
        }
        ctx.request_repaint();
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else { return };
        let mut keep = true;
        let (enter, escape) = ctx.input(|i| (i.key_pressed(EKey::Enter), i.key_pressed(EKey::Escape)));
        let resp = egui::Modal::new(egui::Id::unique("dialog")).show(ctx, |ui| {
            ui.set_width(440.0);
            // Returns (confirmed, cancelled)
            let buttons = |ui: &mut Ui, yes: &str, no: &str| {
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let n = !no.is_empty() && ui.button(no).clicked();
                    let y = ui.add(egui::Button::new(egui::RichText::new(yes).color(Color32::WHITE)).fill(Color32::from_rgb(0x00, 0x5F, 0xB8))).clicked();
                    (y, n)
                })
                .inner
            };
            match &mut d {
                Dialog::Paste { text, why } => {
                    ui.heading("Warning");
                    ui.add_space(6.0);
                    ui.label(*why);
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        let shown: String = text.chars().take(4000).collect();
                        ui.add(egui::Label::new(egui::RichText::new(shown).monospace()).wrap());
                    });
                    let (y, n) = buttons(ui, "Paste anyway", "Cancel");
                    if y || (enter && !n) {
                        let t = std::mem::take(text);
                        self.paste_now(&t);
                        keep = false;
                    }
                    keep &= !n;
                }
                Dialog::CloseWindow => {
                    ui.heading("Do you want to close all tabs?");
                    let running: Vec<String> = self.tabs.iter().flat_map(|t| t.panes.values()).filter_map(|p| p.session.foreground()).collect();
                    if !running.is_empty() {
                        ui.add_space(6.0);
                        ui.label(format!("Still running: {}", running.join(", ")));
                    }
                    let (y, n) = buttons(ui, "Close all", "Cancel");
                    if y || (enter && !n) {
                        self.quitting = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                        keep = false;
                    }
                    keep &= !n;
                }
                Dialog::About => {
                    ui.heading("Sashlight");
                    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                    ui.add_space(6.0);
                    ui.label("A terminal for Linux in the style of Windows Terminal. It is an independent project, not affiliated with Microsoft.");
                    ui.add_space(6.0);
                    ui.weak(format!("Settings: {}", self.settings.path.display()));
                    keep = !buttons(ui, "OK", "").0 && !enter;
                }
                Dialog::RenameWindow(name) => {
                    ui.heading("Rename window");
                    ui.add_space(6.0);
                    let e = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY).hint_text("Window name"));
                    if ui.memory(|m| m.focused().is_none()) && !enter {
                        e.request_focus();
                    }
                    let (y, n) = buttons(ui, "Rename", "Cancel");
                    if y || (enter && !n) {
                        let n = std::mem::take(name);
                        self.rename_window(n);
                        keep = false;
                    }
                    keep &= !n;
                }
                Dialog::SaveSnippet { name, input, run } => {
                    ui.heading("Save snippet");
                    ui.add_space(6.0);
                    let label = ui.label("Name");
                    let e = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY).hint_text("Optional")).labelled_by(label.id);
                    let done = enter && e.lost_focus();
                    if ui.memory(|m| m.focused().is_none()) && !enter {
                        e.request_focus();
                    }
                    let label = ui.label("Command");
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        let edit = egui::TextEdit::multiline(input).code_editor().desired_rows(2).desired_width(f32::INFINITY);
                        ui.add(edit).labelled_by(label.id);
                    });
                    ui.checkbox(run, "Run it right away, instead of only typing it");
                    let (y, n) = buttons(ui, "Save", "Cancel");
                    if y || done {
                        // Enter sends a carriage return
                        let mut text = input.trim_end_matches(['\r', '\n']).replace("\r\n", "\r").replace('\n', "\r");
                        if text.trim().is_empty() {
                            self.toast("There is nothing to save");
                        } else {
                            text.extend(run.then_some('\r'));
                            self.save_snippet(ctx, name.trim(), &text, None);
                            keep = false;
                        }
                    }
                    keep &= !n;
                }
                Dialog::Export(path) => {
                    ui.heading("Export text");
                    ui.add_space(6.0);
                    let e = ui.add(egui::TextEdit::singleline(path).desired_width(f32::INFINITY));
                    if ui.memory(|m| m.focused().is_none()) && !enter {
                        e.request_focus();
                    }
                    let exists = std::path::Path::new(&settings::expand(path)).exists();
                    if exists {
                        ui.colored_label(Color32::from_rgb(0xE0, 0x80, 0x30), "That file exists and will be replaced.");
                    }
                    let (y, n) = buttons(ui, if exists { "Replace" } else { "Save" }, "Cancel");
                    if y || (enter && !exists && !n) {
                        let a = Action::new("exportBuffer", json!({ "path": path }));
                        self.pending.push(a);
                        ctx.request_repaint();
                        keep = false;
                    }
                    keep &= !n;
                }
                Dialog::Warnings(w) => {
                    ui.heading("There are problems with your settings");
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        for w in w.iter() {
                            ui.add(egui::Label::new(format!("• {w}")).wrap());
                        }
                    });
                    let (y, n) = buttons(ui, "OK", "Open settings file");
                    if n {
                        self.pending.push(Action::new("openSettings", json!({ "target": "settingsFile" })));
                        ctx.request_repaint();
                    }
                    keep = !y && !n && !enter;
                }
            }
        });
        if keep && !escape && !resp.should_close() && self.dialog.is_none() {
            self.dialog = Some(d);
        }
    }

    fn show_toast(&mut self, ctx: &egui::Context) {
        let Some((t, at)) = &self.toast else { return };
        let left = 3.0 - at.elapsed().as_secs_f32();
        if left <= 0.0 {
            self.toast = None;
            return;
        }
        egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -28.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).inner_margin(12.0).show(ui, |ui| ui.label(t));
            });
        ctx.request_repaint_after(Duration::from_secs_f32(left));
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

fn menu_entries(ui: &mut Ui, list: &[crate::menu::Entry], s: &Settings, engine: &mut Engine, default: &str, chosen: &mut Option<Action>) {
    use crate::menu::Entry::*;
    for e in list {
        match e {
            Separator => {
                ui.separator();
            }
            Profile { guid, name, icon, position } => {
                let a = Action::new("newTab", json!({ "profile": guid }));
                let shown = Action::new("newTab", json!({ "index": position }));
                // The placeholder color lets the button pick its own
                let color = if guid == default { ui.visuals().strong_text_color() } else { Color32::PLACEHOLDER };
                let font = egui::TextStyle::Button.resolve(ui.style());
                let mut text = egui::text::LayoutJob::default();
                text.append(name, ICON_STEP, egui::TextFormat::simple(font, color));
                let r = ui.add(egui::Button::new(text).shortcut_text(s.actions.chord_text(&shown)));
                let ir =
                    Rect::from_center_size(pos2(r.rect.min.x + ui.spacing().button_padding.x + 8.0, r.rect.center().y), vec2(16.0, 16.0));
                paint_profile_icon(ui.painter(), engine, ir, icon.as_deref(), ui.visuals().text_color());
                if r.clicked() {
                    *chosen = Some(a);
                }
            }
            Command { name, action } => {
                if ui.add(egui::Button::new(name).shortcut_text(s.actions.chord_text(action))).clicked() {
                    *chosen = Some(action.clone());
                }
            }
            Folder { name, entries } => {
                ui.menu_button(name, |ui| menu_entries(ui, entries, s, engine, default, chosen));
            }
        }
    }
}

/// An image file, an emoji or symbol, or a plain prompt when there is no icon.
pub fn paint_profile_icon(p: &egui::Painter, engine: &mut Engine, r: Rect, icon: Option<&str>, fg: Color32) {
    match icon.filter(|i| !i.is_empty() && *i != "none") {
        Some(i) if !crate::icon::is_file(i) => engine.paint_icon(p, r, i, fg),
        Some(i) if crate::icon::paint(p, r, i) => {}
        _ => {
            p.rect_stroke(r.shrink(0.5), 3.0, Stroke::new(1.0, fg.gamma_multiply(0.7)), egui::StrokeKind::Inside);
            let s = Stroke::new(1.3, fg);
            p.line(vec![r.min + vec2(4.0, 5.0), r.min + vec2(7.0, 8.0), r.min + vec2(4.0, 11.0)], s);
            p.line_segment([r.min + vec2(8.5, 11.5), r.min + vec2(12.5, 11.5)], s);
        }
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Plus,
    Chevron,
    Cross,
    Minimize,
    Maximize,
}

fn icon_button(ui: &Ui, p: &egui::Painter, r: Rect, id: impl std::hash::Hash + std::fmt::Debug, icon: Icon, fg: Color32) -> egui::Response {
    let resp = ui.interact(r, ui.scope_id().with(id), Sense::click());
    if resp.hovered() {
        p.rect_filled(r, 4.0, fg.gamma_multiply(0.14));
    }
    let (c, s) = (r.center(), Stroke::new(1.2, fg));
    match icon {
        Icon::Plus => {
            p.line_segment([c - vec2(5.5, 0.0), c + vec2(5.5, 0.0)], s);
            p.line_segment([c - vec2(0.0, 5.5), c + vec2(0.0, 5.5)], s);
        }
        Icon::Chevron => {
            p.line(vec![c + vec2(-4.5, -2.0), c + vec2(0.0, 2.5), c + vec2(4.5, -2.0)], s);
        }
        Icon::Cross => {
            p.line_segment([c - vec2(4.0, 4.0), c + vec2(4.0, 4.0)], s);
            p.line_segment([c + vec2(-4.0, 4.0), c + vec2(4.0, -4.0)], s);
        }
        Icon::Minimize => {
            p.line_segment([c - vec2(5.0, 0.0), c + vec2(5.0, 0.0)], s);
        }
        Icon::Maximize => {
            p.rect_stroke(Rect::from_center_size(c, vec2(10.0, 10.0)), 1.0, s, egui::StrokeKind::Inside);
        }
    }
    resp
}

fn ring_progress(p: &egui::Painter, r: Rect, (state, pct): (u8, u8), fg: Color32) {
    let color = match state {
        2 => Color32::from_rgb(0xE7, 0x48, 0x56),
        4 => Color32::from_rgb(0xF9, 0xC0, 0x40),
        _ => ACCENT,
    };
    let (start, sweep) = if state == 3 { ((p.ctx().input(|i| i.time) * 1.2).fract() as f32, 0.3) } else { (0.0, pct as f32 / 100.0) };
    p.circle_stroke(r.center(), 6.5, Stroke::new(2.0, fg.gamma_multiply(0.2)));
    let pts = (0..=24)
        .map(|i| {
            let a = (start + sweep * i as f32 / 24.0) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            r.center() + 6.5 * vec2(a.cos(), a.sin())
        })
        .collect();
    p.line(pts, Stroke::new(2.0, color));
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
}
