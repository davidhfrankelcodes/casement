//! Describing tabs and windows, to duplicate them, and to save them and open them again.

use super::*;

/// How a pane that is being reopened gets its contents.
pub(super) enum Start {
    Moved(Box<crate::pane::State>, Option<crate::session::Fds>),
    Saved(Saved),
}

type Starts = std::vec::IntoIter<Start>;

/// How often to check for a changed layout, and to save text that has changed.
const SAVE_LAYOUT: Duration = Duration::from_secs(10);

const SAVE_TEXT: Duration = Duration::from_secs(60);

/// What was last saved.
pub(super) struct LastSave {
    pub(super) checked: Instant,
    pub(super) layout: String,
    pub(super) text_at: Instant,
    /// The state of each pane's output at the time.
    pub(super) output: Vec<u64>,
    pub(super) thread: Option<std::thread::JoinHandle<()>>,
    pub(super) closed: bool,
}

impl App {
    /// JSON describing a pane well enough to open it again.
    pub(super) fn describe_pane(p: &Pane) -> Value {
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

    pub(super) fn describe_tab(t: &Tab) -> Value {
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

    pub(super) fn open_described(&mut self, ctx: &egui::Context, v: &Value) {
        if v["settings"] == true {
            return self.open_settings();
        }
        self.open_tab(ctx, v, &mut vec![].into_iter());
    }

    /// Open a tab from its description, taking what its panes contain from `starts`.
    pub(super) fn open_tab(&mut self, ctx: &egui::Context, v: &Value, starts: &mut Starts) -> usize {
        let mut panes = BTreeMap::new();
        let root = self.build_node(ctx, &v["panes"], &mut panes, starts);
        let i = self.insert_tab(Some(root), panes, false);
        self.tabs[i].title = v["title"].as_str().map(String::from);
        self.tabs[i].color = v["color"].as_str().and_then(Color::parse);
        i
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
    pub(super) fn forget_unwanted(&self) {
        if !cfg!(test) && !self.settings.broken {
            state::forget(self.settings.globals.first_window_preference == FirstWindow::DefaultProfile, !self.keeps_text());
        }
    }

    /// Carry on as a window from last time.
    pub(super) fn restore_window(&mut self, ctx: &egui::Context, w: state::Window) {
        let text = if self.keeps_text() { state::load_text(&w) } else { vec![] };
        self.restore_layout(ctx, &w.layout, text);
        if !w.name.is_empty() && self.server.as_ref().is_some_and(|s| s.name.is_empty()) {
            self.rename_window(w.name);
        }
        self.window_id = w.id;
        self.restored = true;
        if !self.tiling {
            if let Some([x, y]) = w.size.filter(|s| s.iter().all(|v| (100.0..20000.0).contains(v))) {
                self.size = w.size;
                self.reopen = Some((vec2(x, y), w.maximized, 8));
            } else if w.maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            }
        }
    }

    /// `force` saves right away, and `closing` says that the window is going away.
    pub(super) fn save_layout(&mut self, ctx: &egui::Context, force: bool, closing: bool) {
        if cfg!(test)
            || self.saved.closed
            || self.is_quake()
            || self.server.as_ref().is_some_and(|s| s.temporary)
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
        let place = if closing { self.place.get_now() } else { self.place.get() };
        // Tiled windows are often told that they're maximized, and mustn't ask for it later
        let maximized = !self.tiling && ctx.input(|i| i.viewport().maximized == Some(true));
        let as_text = format!("{place:?} {:?} {maximized} {layout}", self.size);
        if !closing && as_text == self.saved.layout && !(new_text && (force || self.saved.text_at.elapsed() >= SAVE_TEXT)) {
            return;
        }
        // An older save mustn't finish after this one
        if let Some(t) = self.saved.thread.take() {
            let _ = t.join();
        }
        let text = keep.then(|| self.text_saver());
        let name = self.server.as_ref().map_or(String::new(), |s| s.name.clone());
        let mut w = state::Window::new(self.window_id.clone(), name, layout, place);
        (w.size, w.maximized) = (self.size, maximized);
        self.saved.closed = closing;
        let save = move || state::save_window(w, text.map(|t| t()), closing);
        if force {
            save();
        } else {
            self.saved.thread = Some(std::thread::spawn(save));
        }
        (self.saved.layout, self.saved.output, self.saved.text_at) = (as_text, output, Instant::now());
    }

    pub(super) fn remember_closed(&mut self, v: Value) {
        self.closed.push(v);
        if self.closed.len() > 50 {
            self.closed.remove(0);
        }
    }
}
