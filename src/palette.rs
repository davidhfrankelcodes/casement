//! The command palette: actions, nested menus, tab search and command line mode.

use crate::actions::{Body, Command};
use crate::settings::Settings;
use crate::snippets::preview;
use eframe::egui::{self, Align2, Color32, FontId, Key, Sense, vec2};

enum Mode {
    /// Text starting with `>` filters actions; without it, the text is a command line, as in WT.
    Root,
    Menu(String, Vec<Command>),
    Tabs,
}

pub enum Pick {
    Open,
    Closed,
    Command(Command),
    Tab(usize),
    Line(String),
}

pub struct Palette {
    mode: Mode,
    pub text: String,
    selected: usize,
    fresh: bool,
}

/// Subsequence match, scored so that word starts and unbroken runs rank first.
pub fn fuzzy(needle: &str, hay: &str) -> Option<(i32, Vec<usize>)> {
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let n: Vec<char> = needle.chars().filter(|c| !c.is_whitespace()).map(fold).collect();
    let h: Vec<char> = hay.chars().map(fold).collect();
    if n.is_empty() {
        return Some((0, vec![]));
    }
    // For each character of the needle, the best score with it at each place, and where the one before it is
    let mut rows: Vec<Vec<Option<(i32, usize)>>> = vec![];
    for (i, c) in n.iter().enumerate() {
        let mut row = vec![None; h.len()];
        let mut before: Option<(i32, usize)> = None;
        for j in 0..h.len() {
            let last = |k: usize| rows.last().and_then(|r| r[k]).map(|(s, _)| s);
            let mut from = if i == 0 { Some((0, 0)) } else { before };
            if i > 0 && j > 0 {
                let run = last(j - 1).map(|s| (s + 6, j - 1));
                from = if run.map(|r| r.0) >= from.map(|f| f.0) { run } else { from };
                before = if last(j - 1) > before.map(|b| b.0) { last(j - 1).map(|s| (s, j - 1)) } else { before };
            }
            if h[j] == *c {
                let score = if j == 0 || !h[j - 1].is_alphanumeric() { 8 } else { 1 };
                row[j] = from.map(|(s, k)| (s + score, k));
            }
        }
        rows.push(row);
    }
    let end = (0..h.len()).rev().filter(|j| rows[n.len() - 1][*j].is_some()).max_by_key(|j| rows[n.len() - 1][*j])?;
    let (mut at, mut j) = (vec![end], end);
    for row in rows[1..].iter().rev() {
        j = row[j]?.1;
        at.insert(0, j);
    }
    Some((rows[n.len() - 1][end]?.0 - h.len() as i32 / 8, at))
}

/// What a snippet with a name of its own sends, cut short.
fn input_of(c: &Command) -> String {
    let Body::Run(a) = &c.body else { return String::new() };
    let Some(input) = a.str("input").filter(|_| a.name == "sendInput").map(preview) else { return String::new() };
    if input == c.name {
        return String::new();
    }
    // The end says whether it runs at once
    let n = input.chars().count();
    let skipped = |from: usize| input.chars().skip(from).collect::<String>();
    if n > 40 { format!("{}…{}", input.chars().take(36).collect::<String>(), skipped(n - 3)) } else { input }
}

impl Palette {
    fn new(mode: Mode, text: &str) -> Self {
        Palette { mode, text: text.into(), selected: 0, fresh: true }
    }
    pub fn commands(command_line: bool) -> Self {
        Self::new(Mode::Root, if command_line { "" } else { ">" })
    }
    pub fn menu(name: &str, items: Vec<Command>) -> Self {
        Self::new(Mode::Menu(name.into(), items), "")
    }
    pub fn tabs() -> Self {
        Self::new(Mode::Tabs, "")
    }
    pub fn is_root(&self) -> bool {
        matches!(self.mode, Mode::Root)
    }

    /// (index into the source list, label, shortcut, matched characters, opens a submenu)
    fn rows(&self, s: &Settings, tabs: &[String], recent: &[String]) -> Vec<(usize, String, String, Vec<usize>, bool)> {
        let (query, list): (&str, Vec<(String, String, bool)>) = match &self.mode {
            Mode::Root => {
                let Some(q) = self.text.trim_start().strip_prefix('>') else { return vec![] };
                let item = |c: &Command| {
                    (
                        c.name.clone(),
                        s.actions.chords_for(&c.id).first().map(|c| c.display()).unwrap_or_default(),
                        matches!(c.body, Body::Menu(_)),
                    )
                };
                (q, s.actions.commands.iter().map(item).collect())
            }
            Mode::Menu(_, items) => {
                (&self.text, items.iter().map(|c| (c.name.clone(), input_of(c), matches!(c.body, Body::Menu(_)))).collect())
            }
            Mode::Tabs => (&self.text, tabs.iter().map(|t| (t.clone(), String::new(), false)).collect()),
        };
        let empty = query.trim().is_empty();
        let mut out: Vec<(i32, _)> = list
            .into_iter()
            .enumerate()
            .filter_map(|(i, (name, keys, sub))| {
                // By what it sends, all of it and not only the part that is shown
                let typed = matches!(&self.mode, Mode::Menu(_, items) if matches!(&items[i].body, Body::Run(a)
                    if a.str("input").is_some_and(|t| t.to_lowercase().contains(&query.to_lowercase()))));
                let (mut score, at) = fuzzy(query, &name).or(typed.then_some((0, vec![])))?;
                if empty && self.is_root() {
                    score = recent.iter().position(|r| *r == s.actions.commands[i].id).map_or(0, |p| 100 - p as i32);
                }
                Some((score, (i, name, keys, at, sub)))
            })
            .collect();
        if !empty || self.is_root() {
            out.sort_by(|a, b| {
                b.0.cmp(&a.0).then_with(|| if self.is_root() { a.1.1.to_lowercase().cmp(&b.1.1.to_lowercase()) } else { a.1.0.cmp(&b.1.0) })
            });
        }
        out.into_iter().map(|(_, r)| r).collect()
    }

    pub fn show(&mut self, ctx: &egui::Context, s: &Settings, tabs: &[String], recent: &[String]) -> Pick {
        let mut pick = Pick::Open;
        let screen = ctx.content_rect();
        let width = 620.0f32.min(screen.width() - 32.0).max(80.0);
        let line_mode = self.is_root() && !self.text.trim_start().starts_with('>');
        let mut rows = self.rows(s, tabs, recent);
        let before = self.text.clone();
        let id = egui::Id::unique("palette_text");

        let (up, down, enter, esc, back) = ctx.input_mut(|i| {
            let k = |i: &mut egui::InputState, k| i.consume_key(egui::Modifiers::NONE, k);
            let page_up = k(i, Key::PageUp);
            let page_down = k(i, Key::PageDown);
            (
                k(i, Key::ArrowUp) as usize + 8 * page_up as usize,
                k(i, Key::ArrowDown) as usize + 8 * page_down as usize,
                k(i, Key::Enter),
                k(i, Key::Escape),
                i.key_pressed(Key::Backspace) && before.is_empty(),
            )
        });
        let moved = up + down > 0;
        if !rows.is_empty() {
            let n = rows.len();
            self.selected =
                if up + down > 1 { (self.selected + down).saturating_sub(up).min(n - 1) } else { (self.selected + n + down - up) % n };
        }

        let area = egui::Area::new(egui::Id::unique("palette"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(screen.center().x - width / 2.0, screen.min.y + 48.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).inner_margin(8.0).show(ui, |ui| {
                    ui.set_width(width - 16.0);
                    if let Mode::Menu(name, _) = &self.mode {
                        ui.strong(name);
                    }
                    let hint = match &self.mode {
                        Mode::Root => "Type > for commands, or a sashlight command line",
                        Mode::Menu(..) => "Type to filter",
                        Mode::Tabs => "Type a tab name...",
                    };
                    let e = ui.add(
                        egui::TextEdit::singleline(&mut self.text)
                            .id(id)
                            .hint_text(hint)
                            .desired_width(f32::INFINITY)
                            .margin(egui::Margin::symmetric(10, 7)),
                    );
                    if std::mem::take(&mut self.fresh) || !e.has_focus() {
                        e.request_focus();
                        let mut st = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(self.text.chars().count()))));
                        st.store(ctx, id);
                    }
                    if self.text != before {
                        self.selected = 0;
                        rows = self.rows(s, tabs, recent);
                    }
                    if line_mode {
                        ui.weak("Command line mode. For example: split-pane -V htop ; new-tab -d ~/src");
                        return;
                    }
                    if rows.is_empty() {
                        ui.weak("No matching commands");
                    }
                    ui.spacing_mut().item_spacing.y = 1.0;
                    egui::ScrollArea::vertical().max_height((screen.height() - 160.0).clamp(80.0, 420.0)).auto_shrink([false, true]).show(
                        ui,
                        |ui| {
                            for (k, (i, name, keys, at, sub)) in rows.iter().enumerate() {
                                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                                let on = k == self.selected;
                                let v = ui.visuals();
                                if on || resp.hovered() {
                                    ui.painter().rect_filled(r, 4.0, if on { v.selection.bg_fill } else { v.widgets.hovered.weak_bg_fill });
                                }
                                let fg = if on { Color32::WHITE } else { v.text_color() };
                                let mut job = egui::text::LayoutJob::default();
                                for (ci, c) in name.chars().enumerate() {
                                    let hit = at.contains(&ci);
                                    let mut f = egui::TextFormat::simple(
                                        FontId::proportional(13.5),
                                        if hit || on { fg } else { fg.gamma_multiply(0.85) },
                                    );
                                    if hit {
                                        f.underline = egui::Stroke::new(1.0, fg);
                                    }
                                    job.append(c.encode_utf8(&mut [0; 4]), 0.0, f);
                                }
                                let g = ui.painter().layout_job(job);
                                ui.painter().with_clip_rect(r).galley(egui::pos2(r.min.x + 10.0, r.center().y - g.size().y / 2.0), g, fg);
                                let tail = if *sub { "›" } else { keys };
                                ui.painter().text(
                                    r.right_center() - vec2(10.0, 0.0),
                                    Align2::RIGHT_CENTER,
                                    tail,
                                    FontId::proportional(12.0),
                                    fg.gamma_multiply(0.7),
                                );
                                if on && moved {
                                    resp.scroll_to_me(None);
                                }
                                if resp.clicked() || (enter && on) {
                                    pick = self.choose(s, *i);
                                }
                            }
                        },
                    );
                });
            });
        if line_mode && enter && !self.text.trim().is_empty() {
            pick = Pick::Line(self.text.clone());
        }
        let outside = ctx.input(|i| i.pointer.any_pressed())
            && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p));
        if matches!(pick, Pick::Open) {
            if back && matches!(self.mode, Mode::Menu(..)) {
                *self = Palette::commands(false);
            } else if esc || outside {
                pick = Pick::Closed;
            }
        }
        pick
    }

    fn choose(&self, s: &Settings, i: usize) -> Pick {
        match &self.mode {
            Mode::Root => Pick::Command(s.actions.commands[i].clone()),
            Mode::Menu(_, items) => Pick::Command(items[i].clone()),
            Mode::Tabs => Pick::Tab(i),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_ranking() {
        assert!(fuzzy("xyz", "New tab").is_none());
        assert_eq!(fuzzy("nt", "New tab").unwrap().1, [0, 4]);
        let s = |n, h| fuzzy(n, h).unwrap().0;
        assert!(s("tab", "New tab") > s("tab", "Toggle always on top... b"));
        assert!(s("split r", "Split pane right") > s("split r", "Split pane up, or"));
    }

    #[test]
    fn snippets_are_found_by_what_they_do() {
        let long = "docker compose up --detach --build --remove-orphans && echo done\\r";
        let text = format!(
            r#"{{ "actions": [ {{ "name": "Start", "command": {{ "action": "sendInput", "input": "{long}" }} }}, {{ "command": {{ "action": "sendInput", "input": "ls -la" }} }} ] }}"#
        );
        let s = Settings::from_text("/x".into(), text);
        let mut p = Palette::menu("Snippets", crate::snippets::commands(&s, None));
        let mut find = |q: &str| {
            p.text = q.into();
            p.rows(&s, &[], &[]).into_iter().map(|r| (r.1, r.2)).collect::<Vec<_>>()
        };
        let all = find("");
        assert_eq!(all.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["Start", "ls -la"]);
        // Cut short, but not where it says that it runs at once
        assert!(all[0].1.starts_with("docker compose up") && all[0].1.ends_with('↵') && all[0].1.chars().count() == 40, "{}", all[0].1);
        assert_eq!(all[1].1, "");
        assert_eq!(find("start").len(), 1);
        assert_eq!(find("COMPOSE")[0].0, "Start");
        assert_eq!(find("remove-orphans").len(), 1);
        assert!(find("nothing like it").is_empty());
    }

    #[test]
    fn any_part_of_a_name_finds_it() {
        let s = crate::settings::Settings::from_text("/x".into(), "{}".into());
        let mut missed = vec![];
        for c in &s.actions.commands {
            let name: Vec<char> = c.name.chars().collect();
            for a in 0..name.len() {
                for b in a + 1..=name.len() {
                    let part: String = name[a..b].iter().collect();
                    if fuzzy(&part, &c.name).is_none() {
                        missed.push(format!("{part:?} in {:?}", c.name));
                    }
                }
            }
        }
        assert!(missed.is_empty(), "{} missed, such as {:?}", missed.len(), &missed[..missed.len().min(5)]);
        assert!(fuzzy("İstanbul", "İstanbul").is_some());
    }
}
