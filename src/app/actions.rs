//! What every action does.

use super::*;

const LAST: f64 = 1e6;

impl App {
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

    pub(super) fn save_snippet(&mut self, ctx: &egui::Context, name: &str, input: &str, keys: Option<&str>) {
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
}
