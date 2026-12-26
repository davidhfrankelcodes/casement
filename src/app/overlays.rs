//! What appears on top of the window: the palette, dialogs, the context menu and short messages.

use super::*;

pub(super) enum Dialog {
    Paste { text: String, why: &'static str },
    CloseWindow,
    About,
    RenameWindow(String),
    SaveSnippet { name: String, input: String, run: bool },
    Warnings(Vec<String>),
    Export(String),
}

impl App {
    pub(super) fn show_warnings(&mut self) {
        if !self.settings.warnings.is_empty() {
            self.dialog = Some(Dialog::Warnings(self.settings.warnings.clone()));
        }
    }

    pub fn toast(&mut self, t: impl Into<String>) {
        self.toast = Some((t.into(), Instant::now()));
    }

    pub(super) fn overlay_open(&self) -> bool {
        self.palette.is_some() || self.dialog.is_some() || self.rename.is_some() || self.color_picker.is_some() || self.menu_open
    }

    pub(super) fn context_menu(&mut self, ctx: &egui::Context) {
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

    pub(super) fn show_palette(&mut self, ctx: &egui::Context) {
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

    pub(super) fn show_dialog(&mut self, ctx: &egui::Context) {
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

    pub(super) fn show_toast(&mut self, ctx: &egui::Context) {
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
}
