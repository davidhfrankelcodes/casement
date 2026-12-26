//! Dealings with other windows, and with this one as a whole: moving tabs, opening windows and quake mode.

use super::*;

/// How long to wait for the window under the pointer to speak up.
const CLAIM_TIME: Duration = Duration::from_millis(400);

impl App {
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
                Some(w) => {
                    // The user goes where the tab goes
                    ipc::pass_token(w, self.activator.as_mut().and_then(|a| a.request()));
                    ipc::give(w, &p)
                }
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
    pub(super) fn move_tab_to(&mut self, ctx: &egui::Context, window: &str) {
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
    pub(super) fn dropped_outside(&mut self, ctx: &egui::Context, tab: u64) {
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

    pub(super) fn move_offers_along(&mut self, ctx: &egui::Context) {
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

    pub(super) fn hear(&mut self, ctx: &egui::Context, m: ipc::Message) {
        match m {
            ipc::Message::Run(list) => {
                for a in &list {
                    self.run(ctx, a);
                }
                // Hiding the quake window mustn't bring it straight back
                if !list.iter().all(|a| a.name == "quakeMode") {
                    self.come_forward(ctx);
                }
            }
            ipc::Message::Token(t) => self.token = Some(t),
            ipc::Message::Show => {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                self.take_focus(ctx);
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
                self.come_forward(ctx);
            }
        }
    }

    pub(super) fn new_window(&mut self, actions: Option<Value>) {
        match actions {
            Some(a) => self.start_window(&[("SASHLIGHT_STARTUP", a.to_string())]),
            None => self.start_window(&[]),
        }
    }

    pub(super) fn start_window(&mut self, env: &[(&str, String)]) {
        self.start(&["-w".into(), "new".into()], env);
    }

    /// Run another Sashlight.
    pub(super) fn start(&mut self, args: &[String], env: &[(&str, String)]) {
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

    pub(super) fn is_quake(&self) -> bool {
        self.server.as_ref().is_some_and(|s| s.name == quake::NAME)
    }

    /// Show or hide the quake window, which may be this one.
    pub(super) fn quake_mode(&mut self, ctx: &egui::Context) {
        if cfg!(test) {
            return;
        }
        if self.is_quake() && !quake::on_hyprland() {
            let shown = ctx.input(|i| i.focused && i.viewport().minimized != Some(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(shown));
            if !shown {
                self.take_focus(ctx);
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

    pub(super) fn rename_window(&mut self, name: String) {
        if let Some(s) = &mut self.server {
            s.name = name;
            s.announce();
        }
    }

    /// Something new is here for the user to see.
    fn come_forward(&mut self, ctx: &egui::Context) {
        if self.settings.globals.minimize_to_notification_area {
            crate::tray::unhide();
        }
        self.take_focus(ctx);
    }

    /// With the user's token if we were given one. Without it, Wayland leaves us where we are.
    fn take_focus(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        if let (Some(a), Some(t)) = (&self.activator, self.token.take()) {
            a.activate(t);
        } else if self.activator.is_some() && !quake::on_hyprland() && !ctx.input(|i| i.raw.focused) {
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
    }

    pub(super) fn minimize(&self, ctx: &egui::Context) {
        if !(self.settings.globals.minimize_to_notification_area && crate::tray::hide()) {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
    }

    /// Have the tray icon there or not, as the settings say.
    pub(super) fn apply_tray(&self) {
        let g = &self.settings.globals;
        crate::tray::want(g.always_show_notification_icon || g.minimize_to_notification_area);
    }

    /// Keep the title that others see up to date. Some programs change it many times a second.
    pub(super) fn tell_title(&mut self, ctx: &egui::Context) {
        const PAUSE: Duration = Duration::from_secs(1);
        let title = self.tabs.get(self.active).map_or(String::new(), Tab::title);
        let Some(s) = self.server.as_mut().filter(|s| s.title != title) else { return };
        let wait = self.told_title.map_or(Duration::ZERO, |t| PAUSE.saturating_sub(t.elapsed()));
        if !wait.is_zero() {
            return ctx.request_repaint_after(wait);
        }
        self.told_title = Some(Instant::now());
        s.title = title;
        s.write();
    }

    pub(super) fn apply_level(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if self.on_top {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        }));
    }

    pub(super) fn request_close(&mut self, ctx: &egui::Context) {
        let terminals = self.tabs.iter().filter(|t| t.root.is_some()).count();
        if self.settings.globals.confirm_close_all_tabs && terminals > 1 {
            self.dialog = Some(Dialog::CloseWindow);
        } else {
            self.quitting = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}
