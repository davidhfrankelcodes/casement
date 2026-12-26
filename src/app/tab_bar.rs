//! The tab bar, and the menus that open from it.

use super::*;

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

impl App {
    pub(super) fn theme_color(&self, c: &str, terminal: Color32) -> Option<Color32> {
        match c {
            "accent" => Some(ACCENT),
            "terminalBackground" => Some(terminal),
            c => Color::parse(c).map(Color::egui),
        }
    }

    pub(super) fn tab_bar(&mut self, ui: &mut Ui, bar: Rect, theme: &Theme, focused: bool, dark: bool) {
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
            for (on, icon) in [
                (t.bell, "🔔\u{fe0e}"),
                (t.zoomed, "🔍\u{fe0e}"),
                (t.broadcast, "📡"),
                (t.panes.get(&t.focus).is_some_and(|p| p.read_only), "🔒\u{fe0e}"),
            ] {
                if on && w > 80.0 {
                    painter.text(pos2(left, r.center().y), Align2::LEFT_CENTER, icon, FontId::proportional(11.0), fg);
                    left += 18.0;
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
                    // Left as it was, it can go on following the program
                    if title != self.tabs[i].title() {
                        self.tabs[i].title = (!title.trim().is_empty()).then_some(title);
                    }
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
                        0 => self.minimize(&ctx),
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
}
