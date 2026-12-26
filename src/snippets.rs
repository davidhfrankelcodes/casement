//! Snippets: input to send to a shell, kept as `sendInput` actions in settings.json
//! or in a project's `.wt.json`, and the pane that lists them.

use crate::actions::{Action, Body, Command};
use crate::palette::fuzzy;
use crate::settings::{Settings, arr, parse_jsonc};
use eframe::egui::{self, Color32, CursorIcon, FontId, Key, Rect, Sense, Ui, pos2, vec2};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Snippet {
    pub name: String,
    pub input: String,
    description: String,
    /// The menus it is in, if any.
    group: String,
    keys: String,
}

impl Snippet {
    /// As a palette entry.
    fn command(self) -> Command {
        let name = if self.group.is_empty() { self.name } else { format!("{} › {}", self.group, self.name) };
        let body = Body::Run(Action::new("sendInput", json!({ "input": self.input })));
        Command { id: String::new(), name, description: self.description, body }
    }
}

/// Input on one line, with everything that can't be seen spelled out. Files from elsewhere may hide things.
pub fn preview(input: &str) -> String {
    let mut out = String::new();
    for c in input.replace("\r\n", "\r").chars() {
        match c {
            '\r' | '\n' => out.push('↵'),
            '\\' | '"' | '\'' => out.push(c),
            c => out.extend(c.escape_debug()),
        }
    }
    out
}

/// The snippets in settings.json, those inside menus included.
fn from_settings(s: &Settings) -> Vec<Snippet> {
    fn collect(s: &Settings, list: &[Command], group: &str, out: &mut Vec<Snippet>) {
        for c in list {
            match &c.body {
                Body::Run(a) if a.name == "sendInput" => {
                    let input = a.str("input").unwrap_or("").to_string();
                    let name = if c.name == a.label() { preview(&input) } else { c.name.clone() };
                    let keys = s.actions.chords_for(&c.id).first().map(|k| k.display()).unwrap_or_default();
                    out.push(Snippet { name, input, description: c.description.clone(), group: group.into(), keys });
                }
                Body::Run(_) => {}
                Body::Menu(l) if group.is_empty() => collect(s, l, &c.name, out),
                Body::Menu(l) => collect(s, l, &format!("{group} › {}", c.name), out),
            }
        }
    }
    let mut out = vec![];
    collect(s, &s.actions.commands, "", &mut out);
    out
}

/// The snippets in the `.wt.json` of a folder and those above it. The nearest one with a name wins.
fn from_folder(cwd: &Path) -> Vec<Snippet> {
    let mut out: Vec<Snippet> = vec![];
    for d in cwd.ancestors() {
        let path = d.join(".wt.json");
        // Reading a pipe would never end
        if !path.metadata().is_ok_and(|m| m.is_file() && m.len() <= 1 << 20) {
            continue;
        }
        let file = std::fs::read_to_string(&path).ok().and_then(|t| parse_jsonc(&t).ok()).unwrap_or_default();
        for v in arr(&file, "snippets") {
            let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let input = text("input");
            let name = Some(text("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| preview(&input));
            if !input.is_empty() && !out.iter().any(|o| o.name == name) {
                out.push(Snippet { name, input, description: text("description"), group: String::new(), keys: String::new() });
            }
        }
    }
    out
}

/// Every snippet, for the palette. The folder's own come first.
pub fn commands(s: &Settings, cwd: Option<&str>) -> Vec<Command> {
    let local = cwd.map(|c| from_folder(Path::new(c))).unwrap_or_default();
    local.into_iter().chain(from_settings(s)).map(Snippet::command).collect()
}

pub enum Outcome {
    Send(String),
    New,
    Edit,
    /// Give the keyboard back to the terminal.
    Leave,
    Close,
}

pub struct SnippetsPane {
    filter: String,
    selected: usize,
    grab_focus: bool,
    width: f32,
    local: Vec<Snippet>,
    /// The folder `local` is from, and when it was read.
    read: Option<(Option<String>, Instant)>,
}

impl SnippetsPane {
    pub fn new(focus: bool) -> Self {
        SnippetsPane { filter: String::new(), selected: 0, grab_focus: focus, width: 280.0, local: vec![], read: None }
    }
    fn id() -> egui::Id {
        egui::Id::unique("snippets_filter")
    }
    pub fn focus(&mut self) {
        self.grab_focus = true;
    }
    pub fn has_focus(ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.has_focus(Self::id()))
    }
    /// The part of `area` it takes up, at the right.
    pub fn rect(&self, area: Rect) -> Rect {
        let w = self.width.max(180.0).min(area.width() * 0.6).round();
        Rect::from_min_max(pos2(area.max.x - w, area.min.y), area.max)
    }

    pub fn show(&mut self, ui: &mut Ui, rect: Rect, s: &Settings, cwd: Option<String>, enabled: bool) -> Option<Outcome> {
        if self.read.as_ref().is_none_or(|(c, at)| *c != cwd || at.elapsed() > Duration::from_secs(1)) {
            self.local = cwd.as_deref().map(|c| from_folder(Path::new(c))).unwrap_or_default();
            self.read = Some((cwd, Instant::now()));
        }
        let ctx = ui.ctx().clone();
        let mut out = None;
        let v = ui.visuals().clone();
        ui.painter().rect_filled(rect, 0.0, v.panel_fill);
        ui.painter().vline(rect.min.x, rect.y_range(), v.widgets.noninteractive.bg_stroke);

        let (mut up, mut down, mut enter) = (false, false, false);
        if enabled && Self::has_focus(&ctx) {
            let key = |k| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
            (up, down, enter) = (key(Key::ArrowUp), key(Key::ArrowDown), key(Key::Enter));
            if key(Key::Escape) {
                out = Some(Outcome::Leave);
            }
        }

        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(10.0)));
        let ui = &mut ui;
        ui.set_clip_rect(rect);
        if !enabled {
            ui.disable();
        }
        ui.horizontal(|ui| {
            ui.strong("Snippets");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut button = |text: &str, tip: &str, o: Outcome| {
                    let r = ui.add(egui::Button::new(text).frame_when_inactive(false)).on_hover_text(tip);
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
                    if r.clicked() {
                        out = Some(o);
                    }
                };
                button("✕", "Close the snippets pane", Outcome::Close);
                button("+", "New snippet", Outcome::New);
            });
        });
        let e = ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .id(Self::id())
                .hint_text("Type to filter")
                .desired_width(f32::INFINITY)
                .margin(egui::Margin::symmetric(8, 6)),
        );
        if enabled && std::mem::take(&mut self.grab_focus) {
            e.request_focus();
        }
        if e.changed() {
            self.selected = 0;
        }
        ui.add_space(4.0);

        // The best of a name or input match, keeping the order they are listed in
        let hit = |s: &&Snippet| {
            [&s.name, &s.group].into_iter().any(|t| fuzzy(&self.filter, t).is_some())
                || s.input.to_lowercase().contains(&self.filter.to_lowercase())
        };
        let mine = from_settings(s);
        let none = mine.is_empty() && self.local.is_empty();
        let rows: Vec<(bool, &Snippet)> =
            self.local.iter().filter(hit).map(|s| (true, s)).chain(mine.iter().filter(hit).map(|s| (false, s))).collect();
        let n = rows.len();
        if n > 0 {
            self.selected = (self.selected.min(n - 1) + n + down as usize - up as usize) % n;
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if none {
                ui.weak("Snippets are commands you keep to run again. Save one with +, or select text and choose \"Save as snippet\" from its menu.");
            } else if n == 0 {
                ui.weak("No matching snippets");
            }
            let mut title = String::new();
            for (i, (local, s)) in rows.iter().enumerate() {
                let t = if *local { "This folder (.wt.json)" } else { &s.group };
                if t != title || (i > 0 && rows[i - 1].0 != *local) {
                    title = t.into();
                    ui.add_space(6.0);
                    ui.small(if t.is_empty() { "Settings" } else { t });
                }
                let resp = row(ui, s, i == self.selected && Self::has_focus(&ctx));
                if (up || down) && i == self.selected {
                    resp.scroll_to_me(None);
                }
                if resp.clicked() || (enter && i == self.selected) {
                    out = Some(Outcome::Send(s.input.clone()));
                }
            }
            if !none {
                ui.add_space(8.0);
                if ui.link("Edit in settings.json").clicked() {
                    out = Some(Outcome::Edit);
                }
            }
        });

        let edge = Rect::from_x_y_ranges(egui::Rangef::point(rect.min.x).expand(3.0), rect.y_range());
        let drag = ui.interact(edge, Self::id().with("edge"), Sense::drag());
        if drag.hovered() || drag.dragged() {
            ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if drag.dragged()
            && let Some(p) = drag.interact_pointer_pos()
        {
            self.width = rect.max.x - p.x;
        }
        out
    }
}

fn row(ui: &mut Ui, s: &Snippet, on: bool) -> egui::Response {
    let input = preview(&s.input);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), if s.name == input { 30.0 } else { 44.0 }), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &s.name));
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let v = ui.visuals();
    if on || resp.hovered() {
        ui.painter().rect_filled(r, 4.0, if on { v.selection.bg_fill } else { v.widgets.hovered.weak_bg_fill });
    }
    let fg = if on { Color32::WHITE } else { v.text_color() };
    let line = |text: &str, font: FontId, color: Color32, width: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
        ui.painter().layout_job(job)
    };
    let (left, width) = (r.min.x + 8.0, r.width() - 16.0);
    let keys = line(&s.keys, FontId::proportional(11.5), fg.gamma_multiply(0.7), width);
    let name = line(&s.name, FontId::proportional(13.5), fg, (width - keys.size().x - 8.0).max(0.0));
    ui.painter().galley(pos2(r.max.x - 8.0 - keys.size().x, r.min.y + 7.0), keys, fg);
    ui.painter().galley(pos2(left, r.min.y + 5.0), name, fg);
    if s.name != input {
        // Whether it runs at once has to show even when the rest doesn't fit
        let (body, end) = input.strip_suffix('↵').map_or((input.as_str(), ""), |b| (b, "↵"));
        let small = FontId::monospace(11.5);
        let end = line(end, small.clone(), fg.gamma_multiply(0.7), width);
        let body = line(body, small, fg.gamma_multiply(0.7), width - end.size().x);
        let at = pos2(left, r.min.y + 24.0);
        let next = at + vec2(body.size().x, 0.0);
        ui.painter().galley(at, body, fg);
        ui.painter().galley(next, end, fg);
    }
    resp.on_hover_ui(|ui| {
        ui.set_max_width(420.0);
        if !s.description.is_empty() {
            ui.label(&s.description);
        }
        ui.add(egui::Label::new(egui::RichText::new(input.replace('↵', "↵\n").trim_end()).monospace()).wrap());
        if input.ends_with('↵') {
            ui.weak("Runs as soon as you choose it");
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(l: &[Snippet]) -> Vec<String> {
        l.iter().map(|s| format!("{}|{}", s.group, s.name)).collect()
    }

    #[test]
    fn send_input_actions_are_snippets() {
        let s = Settings::from_text(
            "/x".into(),
            r#"{ "actions": [
                { "name": "Status", "description": "What changed", "command": { "action": "sendInput", "input": "git status\r" }, "keys": "ctrl+alt+s" },
                { "command": { "action": "sendInput", "input": "ls -la\r" } },
                { "command": "find" },
                { "name": "Docker", "commands": [
                    { "name": "Up", "command": { "action": "sendInput", "input": "docker compose up" } },
                    { "name": "More", "commands": [ { "name": "Down", "command": { "action": "sendInput", "input": "docker compose down" } } ] },
                    { "command": "closePane" } ] } ] }"#
                .into(),
        );
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
        let l = from_settings(&s);
        assert_eq!(names(&l), ["|Status", "|ls -la↵", "Docker|Up", "Docker › More|Down"]);
        assert_eq!((l[0].keys.as_str(), l[0].description.as_str()), ("Ctrl+Alt+S", "What changed"));
        let c = commands(&s, None);
        assert_eq!(c[2].name, "Docker › Up");
        assert!(matches!(&c[1].body, Body::Run(a) if a.str("input") == Some("ls -la\r")));
        assert!(from_settings(&Settings::from_text("/x".into(), "{}".into())).is_empty());
    }

    #[test]
    fn folders_have_their_own_snippets() {
        let tmp = tempfile::tempdir().unwrap();
        let (top, deep) = (tmp.path(), tmp.path().join("a/b"));
        std::fs::create_dir_all(&deep).unwrap();
        let put = |d: &Path, t: &str| std::fs::write(d.join(".wt.json"), t).unwrap();
        put(
            top,
            r#"{ "$version": "1.0.0", "snippets": [ { "name": "Build", "input": "make" }, { "name": "Test", "input": "make test" } ] }"#,
        );
        put(
            &deep,
            r#"{ "snippets": [ { "name": "Build", "input": "cargo build" }, { "input": "ls\n" }, { "name": "Empty" }, 7, ] } // mine"#,
        );
        let inputs = |l: Vec<Snippet>| l.into_iter().map(|s| s.input).collect::<Vec<_>>();
        assert_eq!(names(&from_folder(&deep)), ["|Build", "|ls↵", "|Test"]);
        assert_eq!(inputs(from_folder(&deep)), ["cargo build", "ls\n", "make test"]);
        for bad in ["", "{", "[]", r#"{ "snippets": {} }"#, r#"{ "snippets": [ null, { "input": 3 } ] }"#] {
            put(&deep, bad);
            assert_eq!(inputs(from_folder(&deep)), ["make", "make test"], "{bad:?}");
        }
        // Neither of these may hang
        std::fs::remove_file(deep.join(".wt.json")).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(deep.join(".wt.json")).status().unwrap().success());
        assert_eq!(from_folder(&deep).len(), 2);
        std::fs::remove_file(top.join(".wt.json")).unwrap();
        std::os::unix::fs::symlink("/dev/zero", top.join(".wt.json")).unwrap();
        assert!(from_folder(&deep).is_empty());
    }

    #[test]
    fn previews_hide_nothing() {
        assert_eq!(preview("echo \"it's\" C:\\\r"), "echo \"it's\" C:\\↵");
        assert_eq!(preview("a\r\nb\nc\t\u{1b}[A\u{202e}é🦀"), "a↵b↵c\\t\\u{1b}[A\\u{202e}é🦀");
    }
}
