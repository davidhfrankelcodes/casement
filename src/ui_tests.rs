//! Drives the whole app without a window: real shells, real key events, real rendering.
//! Set SASHLIGHT_SHOTS to a directory to save what each test ends up looking like.

use crate::actions::{Action, Chord};
use crate::app::{App, Origin};
use crate::input::{Bridge, KeyEv};
use crate::settings::Settings;
use eframe::egui::{self, Modifiers, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::keyboard::{Key, NamedKey};

struct Ui {
    h: Harness<'static, Option<App>>,
    dir: tempfile::TempDir,
}

fn start_with(extra: Value, size: Vec2) -> Ui {
    let mut s = json!({
        "profiles": { "defaults": { "startingDirectory": "/", "bellStyle": "none" }, "list": [
            { "name": "Shell", "guid": "{1}", "commandline": "env -i TERM=xterm-256color LC_ALL=C.UTF-8 HISTFILE= PS1='$ ' bash --noprofile --norc", "icon": "🐚" },
            { "name": "Cat", "guid": "{2}", "commandline": "cat", "tabColor": "#B03060" } ] }
    });
    crate::settings::merge(&mut s, &extra);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let text = serde_json::to_string_pretty(&s).unwrap();
    std::fs::write(&path, &text).unwrap();
    let settings = Settings::from_text(path, text);
    assert!(settings.warnings.is_empty(), "{:?}", settings.warnings);
    let mut settings = Some(settings);
    let h = Harness::builder().with_size(size).with_pixels_per_point(1.5).allow_missing_glyphs().wgpu().build_ui_state(
        move |ui, app: &mut Option<App>| {
            let ctx = ui.ctx().clone();
            let app = app.get_or_insert_with(|| {
                App::new(
                    &ctx,
                    crate::text::Engine::new(),
                    settings.take().unwrap(),
                    Arc::new(Bridge::default()),
                    None,
                    vec![],
                    false,
                    Origin::Nothing,
                )
            });
            app.tick(&ctx);
            app.ui(ui);
        },
        None,
    );
    let mut u = Ui { h, dir };
    u.steps(4);
    u
}

fn start(extra: Value) -> Ui {
    start_with(extra, vec2(900.0, 560.0))
}

impl Ui {
    fn app(&mut self) -> &mut App {
        self.h.state_mut().as_mut().unwrap()
    }
    fn steps(&mut self, n: usize) {
        self.h.run_steps(n);
    }
    fn until(&mut self, what: &str, mut f: impl FnMut(&mut App) -> bool) {
        let t = Instant::now();
        while !f(self.app()) {
            assert!(t.elapsed() < Duration::from_secs(10), "timed out waiting for {what}. Screen:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(5));
            self.steps(1);
        }
        self.steps(2);
    }
    fn text(&mut self) -> String {
        self.app().pane().map_or(String::new(), |p| p.session.text())
    }
    fn see(&mut self, s: &str) {
        self.until(&format!("{s:?}"), |a| a.pane().is_some_and(|p| p.session.text().contains(s)));
    }
    /// Press a chord, written as in settings.json.
    fn press(&mut self, k: &str) {
        let c = Chord::parse(k).unwrap();
        let named = |n| Key::Named(n);
        let key = match c.key.as_str() {
            "enter" => named(NamedKey::Enter),
            "escape" => named(NamedKey::Escape),
            "tab" => named(NamedKey::Tab),
            "space" => named(NamedKey::Space),
            "left" => named(NamedKey::ArrowLeft),
            "right" => named(NamedKey::ArrowRight),
            "up" => named(NamedKey::ArrowUp),
            "down" => named(NamedKey::ArrowDown),
            "pgup" => named(NamedKey::PageUp),
            "home" => named(NamedKey::Home),
            "plus" => Key::Character("=".into()),
            "minus" => Key::Character("-".into()),
            k => Key::Character(if c.mods.shift { k.to_uppercase() } else { k.to_string() }.into()),
        };
        let mut e = KeyEv::press(key, c.mods);
        // As in the real event loop: egui only gets the key when no terminal has focus
        e.shared = !self.app().bridge.capture.load(std::sync::atomic::Ordering::Relaxed);
        self.app().bridge.push(e);
        self.steps(3);
    }
    fn type_line(&mut self, s: &str) {
        for c in s.chars() {
            self.app().bridge.push(KeyEv::press(Key::Character(c.to_string().into()), Default::default()));
        }
        self.press("enter");
    }
    fn egui_key(&mut self, k: egui::Key) {
        self.h.key_press(k);
        self.steps(3);
    }
    fn egui_text(&mut self, s: &str) {
        self.h.event(egui::Event::Text(s.into()));
        self.steps(3);
    }
    fn click(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.steps(4);
    }
    fn run(&mut self, name: &str, args: Value) {
        let ctx = self.h.ctx.clone();
        self.app().run(&ctx, &Action::new(name, args));
        self.steps(4);
    }
    fn shot(&mut self, name: &str) -> image::RgbaImage {
        self.steps(2);
        let img = self.h.render().unwrap();
        if let Some(d) = std::env::var_os("SASHLIGHT_SHOTS") {
            img.save(std::path::Path::new(&d).join(format!("{name}.png"))).unwrap();
        }
        img
    }
    fn panes(&mut self) -> usize {
        self.app().tab().map_or(0, |t| t.panes.len())
    }
}

const COLORS: &str = r"printf '\033[1;31mred\033[m \033[32mgreen\033[m \033[7minverse\033[m \033[4munder\033[m \033[4:3mcurl\033[m \033[3mitalic\033[m \033[9mstrike\033[m \033[48;5;25m 256 \033[m \033[38;2;255;120;0mtruecolor\033[m\n┌──┬──╖ ╔══╦══╗ ╭──╮ ▁▂▃▄▅▆▇█ ░▒▓ 日本語 🦀 é -> != === \n│  │  ║ ║  ║  ║ │  │\n├──┼──╢ ╠══╬══╣ ╰──╯ ┏━┓ ┄┄ ╱╲╳\n╘══╧══╝ ╚══╩══╝\n'";

/// Pieces of output to make a mess with.
pub const BITS: &[&str] = &[
    "hello world ",
    "\r\n",
    "\n",
    "\t",
    "\u{8}",
    "日本語",
    "🦀",
    "e\u{301}",
    "\x1bP0;1q\"1;1;60;30#1;2;90;50;0!60~-!60~\x1b\\",
    "\x1b[?80h",
    "\x1b[?80l",
    "https://a.b/c?d=(e) ",
    "┌─╖█▒",
    "\x1b[2J",
    "\x1b[3J",
    "\x1b[H",
    "\x1b[?1049h",
    "\x1b[?1049l",
    "\x1bc",
    "\x1b[5;10r",
    "\x1b[r",
    "\x1b[99;99H",
    "\x1b[7m",
    "\x1b[4:3;58:5:9m",
    "\x1b[m",
    "\x1b[9A",
    "\x1b[20L",
    "\x1b[20M",
    "\x1b[9P",
    "\x1b[9@",
    "\x1b[9X",
    "\x1b[?6h",
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b[?2026h",
    "\x1b[?2026l",
    "\x1b]133;A\x07",
    "\x1b]133;B\x07",
    "\x1b]133;C\x07",
    "\x1b]133;D;1\x07",
    "\x1b]7;file://h/%zz%\x07",
    "\x1b]9;4;3;200\x07",
    "\x1b]9;4\x07",
    "\x1b]9;9;\x07",
    "\x1b]8;;http://x\x07",
    "\x1b]8;;\x07",
    "\x1b]4;1;?\x07",
    "\x1b]11;#fff\x07",
    "\x1b]2;title\n\x07",
    "\x1b]52;c;aGk=\x07",
    "\x1bP",
    "\x1b\\",
    "\x1b",
    "\x1b]",
    "\x07",
    "\x1b(0",
    "\x1b(B",
    "\x1b[?1003h",
    "\x1b[?1006h",
    "\x1b[>31u",
    "\x1b[<u",
    "\x1b[?1004h",
    "\x1bM",
    "\x1b[3S",
    "\x1b[3T",
    "\x1b[4h",
    "\x1b[4l",
    "\x1b[8m",
    "\x1b[1000b",
    "\x1b[6 q",
    "\x1b[14t",
];

#[test]
fn shell_round_trip() {
    let mut u = start(json!({}));
    u.see("$");
    u.type_line("echo $((6*7))x");
    u.see("42x");
    u.app().pane().unwrap().session.write(format!("clear; {COLORS}\n"));
    u.see("╘══╧══╝ ╚══╩══╝\n");
    let img = u.shot("terminal");
    // The red "red" really got drawn
    assert!(img.pixels().filter(|p| p.0[0] > 180 && p.0[1] < 90 && p.0[2] < 100).count() > 30);
    u.type_line("exit 0");
    u.until("the tab to close", |a| a.tabs.is_empty());
}

#[test]
fn tabs_and_panes_by_keyboard() {
    let mut u = start(json!({}));
    u.press("ctrl+shift+2");
    assert_eq!((u.app().tabs.len(), u.app().active), (2, 1));
    u.press("ctrl+tab");
    assert_eq!(u.app().active, 0);
    u.press("alt+shift+plus");
    u.press("alt+shift+minus");
    assert_eq!(u.panes(), 3);
    u.see("$");
    u.type_line("echo here");
    u.see("here");
    let bottom_right = u.app().tab().unwrap().focus;
    u.press("alt+left");
    let left = u.app().tab().unwrap().focus;
    assert_ne!(left, bottom_right);
    assert!(!u.text().contains("here"));
    u.press("ctrl+alt+left");
    assert_eq!(u.app().tab().unwrap().focus, bottom_right);
    u.shot("panes");
    u.run("togglePaneZoom", json!({}));
    assert!(u.app().tab().unwrap().zoomed);
    u.run("togglePaneZoom", json!({}));
    u.press("ctrl+shift+w");
    assert_eq!(u.panes(), 2);
    u.run("movePane", json!({ "index": 4294967295u64 }));
    assert_eq!((u.app().tabs.len(), u.panes()), (3, 1));
    u.run("restoreLastClosed", json!({}));
    assert_eq!(u.app().tabs.len(), 4);
    u.press("ctrl+alt+1");
    assert_eq!(u.app().active, 0);
}

#[test]
fn broadcast_reaches_every_pane() {
    let mut u = start(json!({}));
    u.see("$");
    u.press("alt+shift+d");
    u.see("$");
    u.run("toggleBroadcastInput", json!({}));
    u.type_line("echo ab''cd");
    u.until("both panes", |a| a.tab().unwrap().panes.values().all(|p| p.session.text().contains("abcd")));
}

#[test]
fn copy_falls_through_without_a_selection() {
    let mut u = start(json!({}));
    u.see("$");
    u.type_line("sh -c 'echo $((40+2))ready; exec sleep 100'");
    u.see("42ready");
    u.press("ctrl+c");
    // The shell is back, so ctrl+c interrupted sleep
    u.until("a new prompt", |a| a.pane().is_some_and(|p| p.session.text().trim_end().ends_with("\n$")));
    u.type_line("echo ba''ck");
    u.see("back");
    u.press("ctrl+shift+a");
    assert!(u.app().pane().unwrap().has_selection());
    u.press("ctrl+c");
    assert!(!u.app().pane().unwrap().has_selection());
    assert!(crate::clip::get(&u.h.ctx).unwrap().contains("back"));
}

#[test]
fn multi_line_paste_asks_first() {
    // cat doesn't ask for bracketed paste, so newlines would act as Enter
    let mut u = start(json!({ "defaultProfile": "{2}" }));
    let ctx = u.h.ctx.clone();
    crate::clip::set(&ctx, "one1\ntwo2\n".into(), None);
    u.press("ctrl+shift+v");
    u.shot("paste-warning");
    assert!(!u.text().contains("one"));
    u.click("Paste anyway");
    u.see("two2");
    // The shell does ask, so there is nothing to warn about
    u.press("ctrl+shift+1");
    u.see("$");
    crate::clip::set(&ctx, "echo x1\necho x2".into(), None);
    u.press("ctrl+shift+v");
    u.see("echo x2");
    u.press("ctrl+c");
    // An escape sequence in the clipboard can't act as keys
    crate::clip::set(&ctx, "echo a\x1b[201~b".into(), None);
    u.press("ctrl+shift+v");
    u.see("echo a[201~b");
}

#[test]
fn mouse_selects_words_and_find_highlights() {
    let mut u = start(json!({}));
    u.see("$");
    u.type_line("clear; echo alpha beta-gamma; seq 1 60; echo alpha");
    u.see("60\nalpha");
    u.press("ctrl+shift+home");
    let p = u.app().pane().unwrap();
    assert!(p.session.term.lock().grid().display_offset() > 0);
    // Double-click "alpha" on the first row
    let at = p.rect.min + vec2(20.0, 14.0);
    for _ in 0..2 {
        for pressed in [true, false] {
            u.h.event(egui::Event::PointerMoved(at));
            u.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            u.steps(1);
        }
    }
    assert_eq!(u.app().pane().unwrap().selected_text().as_deref(), Some("alpha"));
    u.press("ctrl+shift+f");
    u.steps(4);
    let s = u.app().pane().unwrap().search.as_ref().unwrap();
    assert_eq!((s.query.as_str(), s.matches.len()), ("alpha", 2));
    u.shot("find");
    u.egui_key(egui::Key::Escape);
    assert!(u.app().pane().unwrap().search.is_none());
}

#[test]
fn palette_runs_actions_menus_and_command_lines() {
    let mut u = start(json!({}));
    u.press("ctrl+shift+p");
    assert!(u.app().palette.is_some());
    u.shot("palette");
    u.egui_text("split pane right");
    u.egui_key(egui::Key::Enter);
    assert!(u.app().palette.is_none());
    assert_eq!(u.panes(), 2);

    u.press("ctrl+shift+p");
    u.egui_text("select color sch");
    u.egui_key(egui::Key::Enter);
    u.egui_text("solarized light");
    u.egui_key(egui::Key::Enter);
    assert_eq!(u.app().pane().unwrap().profile.scheme_name(true), "Solarized Light");

    u.run("commandPalette", json!({ "launchMode": "commandLine" }));
    u.egui_text("nt -p Cat --title Meow ; sp -H");
    u.egui_key(egui::Key::Enter);
    assert_eq!((u.app().tabs.len(), u.panes()), (2, 2));
    u.shot("schemes-and-tabs");
    // Keys typed into the palette never reach the shell
    assert!(!u.text().contains("solarized"));
}

#[test]
fn new_tab_menu_lists_profiles() {
    let mut u = start(
        json!({ "newTabMenu": [ { "type": "remainingProfiles" }, { "type": "separator" }, { "type": "folder", "name": "More", "entries": [ { "type": "action", "id": "Terminal.FindText" } ] } ] }),
    );
    u.press("ctrl+shift+space");
    u.shot("new-tab-menu");
    u.h.get_by_label_contains("Cat").click();
    u.steps(4);
    assert_eq!(u.app().tabs.len(), 2);
    assert_eq!(u.app().tabs[1].title(), "Cat");
}

#[test]
fn settings_edit_save_and_apply() {
    let mut u = start(json!({}));
    u.press("ctrl+,");
    assert_eq!(u.app().tabs.len(), 2);
    u.shot("settings-startup");
    u.click("Interaction");
    u.h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Copy on select").click();
    u.steps(4);
    u.shot("settings-interaction");
    u.click("Defaults");
    u.h.get_all_by_label("Appearance").last().unwrap().click();
    u.steps(4);
    u.shot("settings-profile");
    u.click("Save");
    let text = std::fs::read_to_string(u.dir.path().join("settings.json")).unwrap();
    assert!(text.contains("\"copyOnSelect\": true"), "{text}");
    assert!(u.app().settings.globals.copy_on_select);
    for (page, shot) in [
        ("Color schemes", "settings-schemes"),
        ("Actions", "settings-actions"),
        ("New tab menu", "settings-menu"),
        ("Shell", "settings-shell"),
    ] {
        u.click(page);
        u.shot(shot);
    }
}

#[test]
fn bad_programs_and_exits_leave_a_message() {
    let mut u = start(json!({}));
    u.run("newTab", json!({ "commandline": "/no/such/thing" }));
    u.see("could not start");
    u.see("press Enter to restart");
    u.press("ctrl+d");
    assert_eq!(u.app().tabs.len(), 1);
    u.run("newTab", json!({ "commandline": "sh -c 'echo ran; exit 4'" }));
    u.see("exited with code 4");
    u.press("enter");
    // A fresh screen, not the old one with more on it
    u.see("exited with code 4");
    assert_eq!(u.text().matches("ran").count(), 1);
}

#[test]
fn light_theme_and_look() {
    let mut u = start(
        json!({ "theme": "light", "profiles": { "defaults": { "colorScheme": "One Half Light", "cursorShape": "filledBox", "opacity": 90 } } }),
    );
    u.see("$");
    u.run("newTab", json!({ "tabColor": "#1E90FF" }));
    u.run("switchToTab", json!({ "index": 0 }));
    u.run("addMark", json!({}));
    let img = u.shot("light");
    let p = img.get_pixel(img.width() / 2, img.height() - 40).0;
    assert!(p[0] > 180, "{p:?}");
}

#[test]
fn zoom_changes_the_grid_and_the_shell_hears_about_it() {
    let mut u = start(json!({}));
    u.see("$");
    let before = u.app().pane().unwrap().session.size;
    u.press("ctrl+plus");
    u.press("ctrl+plus");
    let after = u.app().pane().unwrap().session.size;
    assert!(after.cols < before.cols && after.rows < before.rows);
    u.type_line("stty size");
    u.see(&format!("{} {}", after.rows, after.cols));
    u.press("ctrl+0");
    assert_eq!(u.app().pane().unwrap().session.size, before);
}

#[test]
fn reloading_settings_keeps_what_a_pane_was_opened_with() {
    let mut u = start(json!({}));
    u.run("newTab", json!({ "commandline": "cat", "colorScheme": "Vintage" }));
    let ctx = u.h.ctx.clone();
    let mut user = u.app().settings.user.clone();
    user["profiles"]["defaults"]["colorScheme"] = json!("Tango Dark");
    user["profiles"]["defaults"]["font"] = json!({ "size": 9 });
    let s = Settings::resolve("/x".into(), user, vec![]);
    u.app().apply_settings(&ctx, s);
    let p = &u.app().pane().unwrap().profile;
    assert_eq!((p.scheme_name(true).as_str(), p.commandline.as_deref(), p.font.size), ("Vintage", Some("cat"), 9.0));
    u.run("duplicateTab", json!({}));
    assert_eq!(u.app().pane().unwrap().profile.scheme_name(true), "Vintage");
    u.run("switchToTab", json!({ "index": 0 }));
    assert_eq!(u.app().pane().unwrap().profile.scheme_name(true), "Tango Dark");
}

#[test]
fn untrimmed_block_selection_keeps_its_width() {
    let mut u = start(json!({ "trimBlockSelection": false }));
    u.see("$");
    u.type_line("clear; printf 'ab\\nabcdef\\n'");
    // Not just "abcdef", which the typed command also contains
    u.until("the output", |a| a.pane().is_some_and(|p| p.session.text().trim_end().starts_with("ab\nabcdef\n$")));
    let p = u.app().pane().unwrap();
    let a = p.rect.min + vec2(9.0, 14.0);
    let b = a + vec2(40.0, 20.0);
    for (at, pressed) in [(a, Some(true)), (b, None), (b, Some(false))] {
        u.h.event_modifiers(egui::Event::PointerMoved(at), Modifiers::ALT);
        if let Some(pressed) = pressed {
            u.h.event_modifiers(
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::ALT },
                Modifiers::ALT,
            );
        }
        u.steps(1);
    }
    u.press("ctrl+shift+c");
    let text = crate::clip::get(&u.h.ctx).unwrap();
    let lens: Vec<usize> = text.lines().map(|l| l.len()).collect();
    assert!(lens.len() == 2 && lens[0] == lens[1] && lens[0] > 2 && text.starts_with("ab "), "{text:?}");
}

#[test]
fn a_tab_moves_through_a_socket_with_its_panes() {
    let mut u = start(json!({}));
    u.see("$");
    u.type_line("X=kept; echo le''ft");
    u.see("left");
    u.run("splitPane", json!({ "split": "right", "commandline": "cat" }));
    u.type_line("typed");
    u.see("typed\ntyped");
    u.run("renameTab", json!({ "title": "moving" }));
    u.run("newTab", json!({}));
    let ctx = u.h.ctx.clone();
    let p = u.app().detach_tab(&ctx, 0).unwrap();
    assert_eq!(u.app().tabs.len(), 1);

    let (mut a, mut b) = std::os::unix::net::UnixStream::pair().unwrap();
    let receiver = std::thread::spawn(move || {
        assert_eq!(crate::transfer::read_line(&mut b).unwrap(), crate::transfer::hello().to_string());
        let p = crate::transfer::receive(&mut b).unwrap();
        std::io::Write::write_all(&mut b, b"ok\n").unwrap();
        p
    });
    crate::transfer::send(&mut a, &p).unwrap();
    drop(p);
    u.app().adopt(&ctx, receiver.join().unwrap(), Some(0));
    u.steps(3);

    assert_eq!((u.app().tabs.len(), u.app().active, u.app().tabs[0].title()), (2, 0, "moving".into()));
    assert_eq!(u.app().tabs[0].panes.len(), 2);
    // The focused pane is still cat, and the other is still the same shell
    u.type_line("again");
    u.see("again\nagain");
    u.press("alt+left");
    u.type_line("echo $X-$((40+2))");
    u.see("kept-42");
    u.type_line("exit");
    u.until("the pane to close", |a| a.tabs[0].panes.len() == 1);
}

#[test]
fn a_refused_tab_can_be_taken_back() {
    let mut u = start(json!({}));
    u.see("$");
    let ctx = u.h.ctx.clone();
    let p = u.app().detach_tab(&ctx, 0).unwrap();
    let (mut a, mut b) = std::os::unix::net::UnixStream::pair().unwrap();
    std::io::Write::write_all(&mut b, b"that window runs a different version of Sashlight\n").unwrap();
    assert!(crate::transfer::send(&mut a, &p).unwrap_err().to_string().contains("different version"));
    u.app().adopt(&ctx, p, Some(0));
    u.steps(2);
    u.type_line("echo ba''ck");
    u.see("back");
}

#[test]
fn a_window_comes_back_with_its_text() {
    let mut u = start(json!({}));
    u.see("$");
    u.type_line("echo le$((1+1))ft");
    u.see("le2ft");
    let run = |u: &mut Ui, name: &str, args: Value| {
        let ctx = u.h.ctx.clone();
        u.app().run(&ctx, &Action::new(name, args));
        u.steps(3);
    };
    run(&mut u, "splitPane", json!({ "split": "right", "profile": "Shell" }));
    u.see("$");
    u.type_line("echo ri$((1+1))ght");
    u.see("ri2ght");
    u.app().open_settings();
    run(&mut u, "newTab", json!({ "profile": "Shell" }));
    u.see("$");
    u.type_line("echo se$((1+1))cond");
    u.see("se2cond");

    let (layout, text) = (u.app().layout(), u.app().text_saver()());
    let mut u = start(json!({}));
    u.app().tabs.clear();
    let ctx = u.h.ctx.clone();
    u.app().restore_layout(&ctx, &layout, text);
    u.steps(3);
    assert_eq!((u.app().tabs.len(), u.app().active), (3, 2));
    for (tab, want) in [(2, vec!["se2cond"]), (0, vec!["le2ft", "ri2ght"])] {
        u.app().switch_to(tab);
        u.steps(3);
        let t = &u.app().tabs[tab];
        let texts: Vec<_> = t.root.as_ref().unwrap().leaves().iter().map(|i| t.panes[i].session.text()).collect();
        assert_eq!(texts.len(), want.len());
        for (t, w) in texts.iter().zip(want) {
            assert!(t.contains(w) && t.contains("[Restored "), "{w}: {t}");
        }
    }
    // The new shell works
    u.type_line("echo al$((1+1))ive");
    u.see("al2ive");
    u.shot("restored");
}

// ---- Bugs found by looking for them ----

impl Ui {
    /// A key going down or up, as the real event loop reports it.
    fn key(&mut self, key: Key, code: winit::keyboard::KeyCode, mods: &str, pressed: bool) {
        let mods = crate::actions::Mods { ctrl: mods.contains('c'), alt: mods.contains('a'), shift: mods.contains('s'), win: false };
        let mut e = KeyEv::press(key, mods);
        (e.pressed, e.code) = (pressed, Some(code));
        e.shared = !self.app().bridge.capture.load(std::sync::atomic::Ordering::Relaxed);
        self.app().bridge.push(e);
        self.steps(2);
    }
    fn button(&mut self, at: egui::Pos2, button: egui::PointerButton, pressed: bool, m: Modifiers) {
        self.h.event_modifiers(egui::Event::PointerMoved(at), m);
        self.h.event_modifiers(egui::Event::PointerButton { pos: at, button, pressed, modifiers: m }, m);
        self.steps(2);
    }
    /// Run a program that turns on `modes` and shows the bytes it gets.
    fn show_input(&mut self, modes: &str) {
        self.see("$");
        self.type_line(&format!("clear; printf '{modes}'; echo rea''dy; stty raw -echo; cat -v"));
        self.see("ready");
        std::thread::sleep(Duration::from_millis(100));
        self.steps(2);
    }
}

#[test]
fn odd_escape_sequences_do_not_stop_the_terminal() {
    let mut u = start(json!({}));
    u.see("$");
    u.type_line(r"printf '\033]7\007\033]9;9\007\033]9\007\033]133\007\033]777\007'; echo al$((1+1))ive");
    u.see("al2ive");
}

#[test]
fn color_queries_see_colors_that_programs_set() {
    let mut u = start(json!({}));
    u.see("$");
    u.type_line(r"clear; stty raw -echo; printf '\033]11;#123456\007\033]11;?\007\033]4;1;#abcdef\007\033]4;1;?\007'; cat -v");
    u.see("rgb:1212/3434/5656");
    u.see("rgb:abab/cdcd/efef");
}

#[test]
fn programs_hear_about_focus() {
    let mut u = start(json!({}));
    u.show_input(r"\033[?1004h");
    u.run("newTab", json!({}));
    u.run("switchToTab", json!({ "index": 0 }));
    u.see("^[[O^[[I");
    u.press("alt+shift+plus");
    u.until("the split to take focus", |a| a.tab().unwrap().panes.values().any(|p| p.session.text().contains("^[[O^[[I^[[O")));
}

#[test]
fn menus_open_in_focus_mode() {
    let mut u = start(json!({}));
    u.see("$");
    u.run("toggleFocusMode", json!({}));
    u.press("ctrl+shift+space");
    assert!(u.h.query_by_label_contains("Cat").is_some());
    u.egui_key(egui::Key::Escape);
    u.run("openTabRenamer", json!({}));
    u.egui_text("named");
    u.egui_key(egui::Key::Enter);
    assert_eq!(u.app().tabs[0].title(), "named");
    u.type_line("echo al$((1+1))ive");
    u.see("al2ive");
}

#[test]
fn a_tab_that_closes_while_being_renamed_lets_go_of_the_keyboard() {
    let mut u = start(json!({}));
    u.see("$");
    u.run("newTab", json!({ "commandline": "sleep 0.5" }));
    u.run("openTabRenamer", json!({}));
    u.until("the tab to close", |a| a.tabs.len() == 1);
    u.steps(3);
    u.press("a");
    u.see("$ a");
}

#[test]
fn closing_a_tab_returns_to_the_last_used_one() {
    let mut u = start(json!({ "tabSwitcherMode": "mru" }));
    u.run("newTab", json!({}));
    u.run("newTab", json!({}));
    let first = u.app().tabs[0].id;
    u.run("switchToTab", json!({ "index": 0 }));
    u.run("switchToTab", json!({ "index": 2 }));
    u.run("closeTab", json!({}));
    let at = u.app().active;
    assert_eq!(u.app().tabs[at].id, first);
}

#[test]
fn enter_on_cancel_cancels() {
    let mut u = start(json!({ "defaultProfile": "{2}" }));
    let ctx = u.h.ctx.clone();
    crate::clip::set(&ctx, "one1\ntwo2".into(), None);
    u.press("ctrl+shift+v");
    u.h.get_by_label("Cancel").focus();
    u.steps(2);
    u.egui_key(egui::Key::Enter);
    u.type_line("after");
    u.see("after\nafter");
    assert!(!u.text().contains("one1"), "{}", u.text());
}

#[test]
fn carriage_returns_count_as_lines_when_pasting() {
    let mut u = start(json!({ "defaultProfile": "{2}" }));
    let ctx = u.h.ctx.clone();
    crate::clip::set(&ctx, "one1\rtwo2".into(), None);
    u.press("ctrl+shift+v");
    assert!(u.h.query_by_label("Paste anyway").is_some());
}

#[test]
fn holding_ctrl_to_copy_keeps_the_selection() {
    use winit::keyboard::KeyCode;
    let mut u = start(json!({}));
    u.show_input(r"\033[>31u");
    u.run("selectAll", json!({}));
    u.key(Key::Named(NamedKey::Control), KeyCode::ControlLeft, "c", true);
    assert!(u.app().pane().unwrap().has_selection());
}

#[test]
fn programs_do_not_see_the_end_of_a_shortcut() {
    use winit::keyboard::KeyCode;
    let mut u = start(json!({}));
    u.show_input(r"\033[>3u");
    u.key(Key::Character("A".into()), KeyCode::KeyA, "cs", true);
    u.key(Key::Character("A".into()), KeyCode::KeyA, "cs", false);
    u.key(Key::Character("x".into()), KeyCode::KeyX, "c", true);
    u.key(Key::Character("x".into()), KeyCode::KeyX, "c", false);
    u.see("[120;5:3u");
    assert!(!u.text().contains("[97;"), "{}", u.text());
}

#[test]
fn a_reported_button_is_always_released() {
    use egui::PointerButton::{Primary, Secondary};
    let mut u = start(json!({}));
    u.show_input(r"\033[?1000h\033[?1006h");
    let at = u.app().pane().unwrap().rect.center();
    u.button(at, Primary, true, Modifiers::NONE);
    u.button(at, Primary, false, Modifiers::SHIFT);
    u.until("the release", |a| {
        a.pane().unwrap().session.text().contains("[<4;") || a.pane().unwrap().session.text().matches("[<0;").count() == 2
    });
    // And one that was kept from the program stays that way
    let before = u.text().matches("[<").count();
    u.button(at, Secondary, true, Modifiers::SHIFT);
    u.button(at, Secondary, false, Modifiers::NONE);
    std::thread::sleep(Duration::from_millis(100));
    u.steps(2);
    assert_eq!(u.text().matches("[<").count(), before, "{}", u.text());
}

#[test]
fn only_vertical_scrolling_zooms() {
    let mut u = start(json!({}));
    u.see("$");
    let at = u.app().pane().unwrap().rect.center();
    u.h.event(egui::Event::PointerMoved(at));
    let mut wheel = |x: f32, y: f32, n: usize| {
        for _ in 0..n {
            u.h.event_modifiers(
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(x, y),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::CTRL,
                },
                Modifiers::CTRL,
            );
            u.steps(1);
        }
        u.app().pane().unwrap().zoom
    };
    assert_eq!(wheel(10.0, 0.0, 3), 1.0);
    // A small movement on a touchpad arrives in many pieces
    let z = wheel(0.0, 2.0, 45);
    assert!(z > 1.0 && z < 1.5, "{z}");
}

#[test]
fn clearing_history_drops_a_selection_in_it() {
    let mut u = start(json!({}));
    u.see("$");
    u.type_line("seq 1 100; echo do''ne");
    u.see("done");
    u.run("selectAll", json!({}));
    u.run("clearBuffer", json!({ "clear": "scrollback" }));
    assert!(!u.app().pane().unwrap().has_selection());
}

#[test]
fn the_settings_sidebar_only_moves_when_dragged() {
    let long = "A profile whose name goes on and on, much further than anyone would want it to";
    let mut u = start(json!({}));
    u.press("ctrl+,");
    let width = |u: &Ui| u.h.get_by_role_and_label(egui::accesskit::Role::Button, "Startup").rect().width();
    let before = width(&u);
    u.click("Cat");
    // Typed a letter at a time, in the field for the name
    u.h.get_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().focus();
    u.steps(2);
    for c in long.chars() {
        u.egui_text(&c.to_string());
        assert_eq!(width(&u), before);
    }
    let name = u.app().settings_ui.draft["profiles"]["list"][1]["name"].as_str().unwrap().to_string();
    assert!(name.contains(long), "{name}");
    // The whole name shows when pointing at it
    let shown = |u: &Ui| u.h.query_all_by_label(&name).count();
    let count = shown(&u);
    let at = u.h.get_all_by_label(&name).next().unwrap().rect().center();
    u.h.event(egui::Event::PointerMoved(at));
    std::thread::sleep(Duration::from_millis(700));
    u.steps(6);
    assert_eq!(shown(&u), count + 1);
    u.shot("settings-long-name");
    // A name that fits needs no help
    let at = u.h.get_by_label("Interaction").rect().center();
    u.h.event(egui::Event::PointerMoved(at));
    std::thread::sleep(Duration::from_millis(700));
    u.steps(6);
    assert_eq!((u.h.query_all_by_label("Interaction").count(), shown(&u)), (1, count));

    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    // Past the margin of the sidebar. The window itself starts 8 points in
    let edge = |u: &Ui| egui::pos2(u.h.get_by_role_and_label(egui::accesskit::Role::Button, "Startup").rect().max.x + 10.0, 300.0);
    let drag = |u: &mut Ui, to: f32| {
        let from = edge(u);
        for e in [
            egui::Event::PointerMoved(from),
            button(from, true),
            egui::Event::PointerMoved(egui::pos2(to, 300.0)),
            egui::Event::PointerMoved(egui::pos2(to, 301.0)),
            button(egui::pos2(to, 301.0), false),
        ] {
            u.h.event(e);
            u.steps(1);
        }
        u.steps(2);
    };
    drag(&mut u, 420.0);
    assert!((width(&u) - 392.0).abs() < 1.0, "{}", width(&u));
    u.shot("settings-wide");
    // Neither side can be pushed out of the window
    drag(&mut u, 5000.0);
    assert!((width(&u) - 510.0).abs() < 1.0, "{}", width(&u));
    drag(&mut u, -50.0);
    assert!((width(&u) - 100.0).abs() < 1.0, "{}", width(&u));
    // It stays put when the settings are left, and when they are saved
    u.click("Save");
    u.app().close_tab(1);
    u.steps(2);
    u.press("ctrl+,");
    assert!((width(&u) - 100.0).abs() < 1.0, "{}", width(&u));
    // Two clicks make every name fit
    std::thread::sleep(Duration::from_millis(400));
    let at = edge(&u);
    u.h.event(egui::Event::PointerMoved(at));
    u.steps(1);
    // Every event takes a quarter of a second here
    u.h.ctx.options_mut(|o| o.input_options.max_double_click_delay = 1.0);
    for pressed in [true, false, true, false] {
        u.h.event(button(at, pressed));
    }
    u.steps(2);
    assert!(width(&u) > 350.0, "{}", width(&u));
}

#[test]
fn long_tab_titles_show_when_pointed_at() {
    let mut u = start(json!({}));
    let long = "a title that is far too long for any tab, even the widest one there could be";
    u.run("renameTab", json!({ "title": long }));
    u.run("renameWindow", json!({ "name": "" }));
    let shown = |u: &Ui| u.h.query_all_by_label(long).count();
    let count = shown(&u);
    u.h.event(egui::Event::PointerMoved(egui::pos2(110.0, 24.0)));
    std::thread::sleep(Duration::from_millis(700));
    u.steps(6);
    assert_eq!(shown(&u), count + 1);
    u.shot("tab-tooltip");
}

#[test]
fn a_shortcut_is_only_recorded_in_the_settings_tab() {
    let mut u = start(json!({}));
    u.see("$");
    u.press("ctrl+,");
    u.click("Actions");
    u.h.get_all_by_label("+").next().unwrap().click();
    u.steps(3);
    u.run("switchToTab", json!({ "index": 0 }));
    u.press("a");
    u.see("$ a");
}

#[test]
fn looking_at_settings_does_not_change_them() {
    let mut u = start(json!({ "initialCols": 5000, "profiles": { "defaults": { "font": { "size": 4.5 }, "historySize": 5000000 } } }));
    u.press("ctrl+,");
    u.click("Defaults");
    u.click("Advanced");
    u.h.get_all_by_label("Appearance").last().unwrap().click();
    u.steps(4);
    assert!(!u.app().settings_ui.dirty(), "{}", u.app().settings_ui.draft);
}

#[test]
fn a_mistake_in_settings_keeps_the_last_working_ones() {
    let mut u = start(json!({ "copyOnSelect": true }));
    let ctx = u.h.ctx.clone();
    let path = u.app().settings.path.clone();
    u.app().take_settings(&ctx, Settings::from_text(path.clone(), "{ \"copyOnSelect\": tr".into()));
    u.steps(3);
    assert!(u.app().settings.globals.copy_on_select);
    assert!(u.h.query_by_label_contains("last working settings").is_some());
    u.egui_key(egui::Key::Enter);
    u.app().take_settings(&ctx, Settings::from_text(path, "{}".into()));
    assert!(!u.app().settings.globals.copy_on_select);
}

#[test]
fn half_a_wide_character_does_not_crash() {
    let mut u = start(json!({ "defaultProfile": "{2}" }));
    // Delete one column of the emoji that the cursor is on
    u.app().pane().unwrap().session.print("\x1b[H🦀\x1b[H\x1b[P");
    u.steps(2);
}

#[test]
fn scrolling_below_a_header_keeps_the_view_in_history() {
    let mut u = start(json!({ "defaultProfile": "{2}" }));
    let s = &u.app().pane().unwrap().session;
    s.print(&"line\r\n".repeat(60));
    s.term.lock().scroll_display(alacritty_terminal::grid::Scroll::Top);
    s.print("\x1b[5;10r\x1b[3S");
    u.steps(2);
}

#[test]
fn a_huge_icon_does_not_hold_up_the_menu() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.png");
    image::RgbaImage::from_pixel(3000, 3000, image::Rgba([255, 0, 255, 255])).save(&path).unwrap();
    let mut u = start(json!({ "defaultProfile": "{2}", "profiles": { "defaults": { "icon": path } } }));
    let magenta = |u: &mut Ui| u.shot("icons").pixels().filter(|p| p.0[0] > 240 && p.0[1] < 20 && p.0[2] > 240).count();
    let t = Instant::now();
    while magenta(&mut u) < 24 * 24 {
        assert!(t.elapsed() < Duration::from_secs(10), "the icon never showed up");
        std::thread::sleep(Duration::from_millis(20));
    }
    // It stays on screen while settings are applied again
    let ctx = u.h.ctx.clone();
    let s = u.app().settings.clone();
    u.app().apply_settings(&ctx, s);
    assert!(magenta(&mut u) >= 24 * 24);
}

#[test]
fn two_panes_opened_at_once_split_the_longer_side() {
    let mut u = start(json!({}));
    let ctx = u.h.ctx.clone();
    // Without a frame in between, as from a command line
    u.app().run(&ctx, &Action::simple("newTab"));
    u.app().run(&ctx, &Action::simple("splitPane"));
    u.steps(4);
    let r: Vec<_> = u.app().tab().unwrap().panes.values().map(|p| p.rect).collect();
    assert!((r[0].min.y - r[1].min.y).abs() < 1.0, "stacked: {r:?}");
}

#[test]
fn the_first_tab_is_shown_even_when_opened_in_the_background() {
    let mut u = start(json!({}));
    u.app().tabs.clear();
    u.app().active = 0;
    u.run("newTab", json!({ "background": true }));
    assert!(u.app().tab().is_some());
}

#[test]
fn closing_the_other_tabs_needs_a_tab_to_keep() {
    let mut u = start(json!({}));
    u.run("newTab", json!({}));
    u.run("closeOtherTabs", json!({ "index": 9 }));
    assert_eq!(u.app().tabs.len(), 2);
}

#[test]
fn panes_swap_in_order() {
    let mut u = start(json!({ "defaultProfile": "{2}" }));
    u.run("splitPane", json!({ "split": "right" }));
    u.run("splitPane", json!({ "split": "right" }));
    let leaves = |u: &mut Ui| u.app().tab().unwrap().root.as_ref().unwrap().leaves();
    let [a, b, c] = leaves(&mut u)[..] else { panic!() };
    u.run("swapPane", json!({ "direction": "nextInOrder" }));
    assert_eq!(leaves(&mut u), [c, b, a]);
    u.run("swapPane", json!({ "direction": "previousInOrder" }));
    assert_eq!(leaves(&mut u), [a, b, c]);
    u.run("moveFocus", json!({ "direction": "previousInOrder" }));
    u.run("swapPane", json!({ "direction": "first" }));
    assert_eq!(leaves(&mut u), [b, a, c]);
}

#[test]
fn a_bell_is_forgotten_once_its_tab_is_seen() {
    let mut u = start(json!({ "defaultProfile": "{2}" }));
    u.run("newTab", json!({}));
    u.app().tabs[0].bell = true;
    u.run("closeTab", json!({}));
    assert!(!u.app().tabs[0].bell);
}

#[test]
fn restarting_in_mark_mode_starts_clean() {
    let mut u = start(json!({}));
    u.type_line("seq 1 500");
    u.see("500");
    u.run("markMode", json!({}));
    for _ in 0..12 {
        u.press("pgup");
    }
    u.run("restartConnection", json!({}));
    u.press("up");
    u.press("shift+left");
    u.run("switchSelectionEndpoint", json!({}));
    u.run("copy", json!({}));
    u.run("clearBuffer", json!({}));
    // The keys went to the new shell, so clear its line
    u.run("sendInput", json!({ "input": "\u{15}" }));
    u.type_line("echo al''ive");
    u.see("alive");
}

#[test]
fn a_folder_on_another_machine_is_not_ours() {
    let mut u = start(json!({}));
    u.type_line(r"cd /usr; printf '\e]7;file://%s/tmp\a' some-other-machine; echo do''ne");
    u.see("done");
    assert_eq!(u.app().pane().unwrap().session.cwd().as_deref(), Some("/usr"));
    u.type_line(r"printf '\e]7;file://%s/tmp\a' $HOSTNAME; echo ag''ain");
    u.see("again");
    assert_eq!(u.app().pane().unwrap().session.cwd().as_deref(), Some("/tmp"));
}

#[test]
fn any_text_can_be_searched_for() {
    for c in (' '..='~').chain("é漢🐚".chars()) {
        let re = crate::pane::escape_regex(&c.to_string());
        assert!(alacritty_terminal::term::search::RegexSearch::new(&format!("(?i){re}")).is_ok(), "{c:?}");
    }
}

fn with_snippets() -> Value {
    json!({ "actions": [
        { "name": "Say hi", "command": { "action": "sendInput", "input": "echo hi$((1+1))\r" }, "keys": "ctrl+alt+h" },
        { "name": "Half", "command": { "action": "sendInput", "input": "echo half" } },
        { "name": "Docker", "commands": [ { "name": "Up", "command": { "action": "sendInput", "input": "echo docker compose up --detach --build --remove-orphans\r" } } ] } ] })
}

#[test]
fn snippets_pane() {
    let mut u = start(with_snippets());
    u.see("$");
    let full = u.app().pane().unwrap().rect.width();
    u.run("splitPane", json!({ "type": "snippets" }));
    assert_eq!(u.app().tab().unwrap().panes.len(), 1);
    assert!(u.app().pane().unwrap().rect.width() < full - 150.0);
    u.shot("snippets");
    // Typing filters, and Enter sends to the terminal and goes back to it
    u.egui_text("sayhi");
    assert!(u.h.query_by_label("Half").is_none());
    u.egui_key(egui::Key::Enter);
    u.see("hi2");
    u.type_line("echo typed$((2+2))");
    u.see("typed4");
    // Found by what they do, too
    u.run("splitPane", json!({ "type": "snippets" }));
    u.h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    u.egui_text("--detach");
    assert!(u.h.query_by_label("Say hi").is_none() && u.h.query_by_label("Up").is_some());
    u.h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    u.egui_key(egui::Key::Backspace);
    // Escape leaves it open
    u.egui_key(egui::Key::Escape);
    assert!(u.app().snippets.is_some());
    u.click("Half");
    u.see("$ echo half");
    u.press("enter");
    u.see("half\n$");
    // It is part of the window, and comes back with it
    let ctx = u.h.ctx.clone();
    let layout = u.app().layout();
    u.click("Close the snippets pane");
    assert!(u.app().snippets.is_none());
    assert_eq!(u.app().pane().unwrap().rect.width(), full);
    u.app().restore_layout(&ctx, &layout, vec![]);
    u.steps(4);
    assert!(u.app().snippets.is_some());
    u.type_line("echo back$((3+3))");
    u.see("back6");
    // The shortcut closes it from inside
    u.run("splitPane", json!({ "type": "snippets" }));
    u.run("splitPane", json!({ "type": "snippets" }));
    assert!(u.app().snippets.is_none());
}

#[test]
fn snippets_of_the_current_folder() {
    let mut u = start(json!({}));
    let sub = u.dir.path().join("project/src");
    std::fs::create_dir_all(&sub).unwrap();
    let file = r#"{ "snippets": [ { "name": "Build it", "input": "echo building$((4+4))\r" } ] }"#;
    std::fs::write(u.dir.path().join("project/.wt.json"), file).unwrap();
    u.see("$");
    u.run("showSuggestions", json!({ "source": "tasks" }));
    assert!(u.app().palette.is_none());
    u.run("splitPane", json!({ "type": "snippets" }));
    assert!(u.h.query_by_label("Build it").is_none());
    u.egui_key(egui::Key::Escape);
    u.type_line(&format!("cd {}; echo there$((5+5))", sub.display()));
    u.see("there10");
    u.steps(4);
    u.shot("snippets-folder");
    u.click("Build it");
    u.see("building8");
    u.run("showSuggestions", json!({ "source": ["recentCommands", "tasks"] }));
    u.shot("snippets-menu");
    u.egui_text("build");
    u.egui_key(egui::Key::Enter);
    u.until("a second build", |a| a.pane().unwrap().session.text().matches("building8").count() == 2);
}

#[test]
fn saving_snippets() {
    let mut u = start(with_snippets());
    u.see("$");
    u.type_line("clear; echo 'make love'");
    u.see("make love\n");
    u.run("selectAll", json!({}));
    u.run("saveSnippet", json!({}));
    u.shot("snippets-save");
    u.egui_text("Everything");
    u.click("Save");
    let last = |u: &mut Ui| {
        let t = std::fs::read_to_string(u.dir.path().join("settings.json")).unwrap();
        crate::settings::parse_jsonc(&t).unwrap()["actions"].as_array().unwrap().last().unwrap().clone()
    };
    let v = last(&mut u);
    assert_eq!(v["name"], "Everything");
    let input = v["command"]["input"].as_str().unwrap();
    assert!(input.contains("make love\r") && input.ends_with('\r') && !input.contains('\n'), "{input:?}");
    // The same input under another name, with a key
    u.run("saveSnippet", json!({ "name": "Again", "commandline": "echo half", "keyChord": "ctrl+alt+g" }));
    assert_eq!((last(&mut u)["name"].as_str(), last(&mut u)["keys"].as_str()), (Some("Again"), Some("ctrl+alt+g")));
    let names: Vec<_> = u.app().settings.actions.commands.iter().map(|c| c.name.clone()).collect();
    assert!(names.contains(&"Half".into()) && names.contains(&"Again".into()));
    // Nothing to save
    u.run("saveSnippet", json!({ "commandline": "" }));
    assert_eq!(last(&mut u)["name"], "Again");
}

#[test]
fn snippets_pane_fits_any_window() {
    for size in [vec2(240.0, 120.0), vec2(320.0, 700.0), vec2(1600.0, 200.0)] {
        let mut u = start_with(with_snippets(), size);
        u.run("splitPane", json!({ "type": "snippets" }));
        let r = u.app().pane().unwrap().rect;
        assert!(r.width() >= size.x * 0.35, "{size}: {r}");
        // Pulled far too wide, then far too narrow
        for x in [-500.0, size.x + 500.0] {
            let edge = egui::pos2(u.app().pane().unwrap().rect.max.x, size.y - 20.0);
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            u.h.event(egui::Event::PointerMoved(edge));
            u.steps(1);
            u.h.event(button(edge, true));
            u.steps(1);
            let to = egui::pos2(x, edge.y);
            u.h.event(egui::Event::PointerMoved(to));
            u.steps(2);
            u.h.event(button(to, false));
            u.steps(2);
            let r = u.app().pane().unwrap().rect;
            assert!(r.width() >= size.x * 0.35 && r.max.x <= size.x - size.x.min(300.0) * 0.55, "{size} dragged to {x}: {r}");
        }
    }
}

#[test]
fn snippets_go_where_typing_would() {
    let mut u = start(with_snippets());
    u.see("$");
    u.run("splitPane", json!({ "split": "right" }));
    u.see("$");
    u.run("splitPane", json!({ "type": "snippets" }));
    let hits = |a: &mut App| a.tab().unwrap().panes.values().filter(|p| p.session.text().contains("hi2")).count();
    u.run("toggleReadOnlyMode", json!({}));
    u.click("Say hi");
    std::thread::sleep(Duration::from_millis(150));
    u.steps(2);
    assert_eq!(hits(u.app()), 0);
    u.run("toggleReadOnlyMode", json!({}));
    u.click("Say hi");
    u.until("one pane to say hi", |a| hits(a) == 1);
    u.run("toggleBroadcastInput", json!({}));
    u.click("Say hi");
    u.until("both panes to say hi", |a| hits(a) == 2);
    // The settings tab has no terminal to send anything to
    let ctx = u.h.ctx.clone();
    u.run("openSettings", json!({ "target": "settingsUI" }));
    assert!(u.h.query_by_label("Say hi").is_none());
    for a in ["splitPane", "newTab"] {
        u.run(a, json!({ "type": "snippets" }));
        assert_eq!((u.app().tabs.len(), u.app().snippets.is_some()), (2, true));
    }
    u.run("showSuggestions", json!({}));
    u.egui_key(egui::Key::Enter);
    u.app().close_tab(1);
    u.steps(3);
    u.egui_key(egui::Key::Escape);
    u.app().run(&ctx, &Action::simple("closePane"));
    u.steps(3);
    assert!(u.app().check().is_ok());
    u.type_line("echo fine$((3+3))");
    u.see("fine6");
}

#[test]
fn the_snippets_list_keeps_up() {
    let mut u = start(with_snippets());
    u.see("$");
    u.run("splitPane", json!({ "type": "snippets" }));
    // Around the end of the list and back
    u.egui_key(egui::Key::ArrowUp);
    u.egui_key(egui::Key::ArrowUp);
    // The selected one is gone by the time it is chosen
    let ctx = u.h.ctx.clone();
    let mut s = u.app().settings.clone();
    let mut v = s.user.clone();
    v["actions"] = json!([{ "name": "Only", "command": { "action": "sendInput", "input": "echo only$((7+1))\r" } }]);
    s.save(v).unwrap();
    u.app().apply_settings(&ctx, s);
    u.steps(2);
    assert!(u.h.query_by_label("Say hi").is_none());
    u.egui_key(egui::Key::Enter);
    u.see("only8");
    // Nothing to choose from
    let mut s = u.app().settings.clone();
    let mut v = s.user.clone();
    v["actions"] = json!([]);
    s.save(v).unwrap();
    u.app().apply_settings(&ctx, s);
    u.run("splitPane", json!({ "type": "snippets" }));
    for k in [egui::Key::ArrowDown, egui::Key::Enter, egui::Key::ArrowUp] {
        u.egui_key(k);
    }
    // Made with the keyboard alone
    u.click("New snippet");
    u.egui_text("Quick \"one\" 🦀");
    u.egui_key(egui::Key::Enter);
    assert!(u.app().settings.actions.commands.iter().all(|c| !c.name.starts_with("Quick")), "saved without a command");
    u.h.get_by_label("Command").focus();
    u.steps(2);
    u.egui_text("echo quick$((4+5))");
    u.h.get_by_label("Name").focus();
    u.steps(2);
    u.egui_key(egui::Key::Enter);
    u.click("Quick \"one\" 🦀");
    u.see("quick9");
    let text = u.text();
    assert_eq!((text.matches("only8").count(), text.matches("quick9").count()), (1, 1), "{text}");
}

#[test]
fn restarting_ends_mark_mode() {
    let mut u = start(json!({}));
    u.see("$");
    u.run("markMode", json!({}));
    assert!(u.app().pane().unwrap().has_selection());
    u.run("restartConnection", json!({}));
    u.see("$");
    u.type_line("echo fir''st");
    u.see("first");
    // Up belongs to the shell again, and brings back the last line
    u.press("up");
    u.until("the last line", |a| a.pane().unwrap().session.text().matches("echo fir''st").count() == 2);
    assert!(!u.app().pane().unwrap().has_selection());
}

#[test]
fn renaming_to_the_same_title_changes_nothing() {
    let mut u = start(json!({}));
    for (typed, want) in [("", None), ("mine", Some("mine")), ("", Some("mine"))] {
        u.run("openTabRenamer", json!({}));
        if !typed.is_empty() {
            u.egui_text(typed);
        }
        u.egui_key(egui::Key::Enter);
        assert_eq!(u.app().tab().unwrap().title.as_deref(), want);
    }
}

#[test]
fn always_on_top_survives_other_changes() {
    let mut u = start(json!({}));
    u.run("toggleAlwaysOnTop", json!({}));
    u.run("saveSnippet", json!({ "name": "x", "commandline": "ls" }));
    assert!(u.app().on_top);
    // The setting itself still counts
    let ctx = u.h.ctx.clone();
    for on in [true, false] {
        let mut s = u.app().settings.clone();
        s.globals.always_on_top = on;
        u.app().apply_settings(&ctx, s);
        assert_eq!(u.app().on_top, on);
    }
}

#[test]
fn the_palette_fits_tiny_windows() {
    for size in [vec2(40.0, 300.0), vec2(900.0, 30.0), vec2(8.0, 8.0)] {
        let mut u = start_with(json!({}), size);
        u.run("commandPalette", json!({}));
        assert!(u.app().palette.is_some());
    }
}

/// egui's test harness refuses to draw characters that no font has.
#[test]
fn titles_can_be_in_any_script() {
    let title = |text: &'static str| {
        let settings = Settings::from_text("/x".into(), json!({ "profiles": [{ "commandline": "cat", "name": text }] }).to_string());
        let mut settings = Some(settings);
        let mut h = Harness::builder().with_size(vec2(600.0, 200.0)).build_ui_state(
            move |ui, app: &mut Option<App>| {
                let ctx = ui.ctx().clone();
                let app = app.get_or_insert_with(|| {
                    App::new(
                        &ctx,
                        crate::text::Engine::new(),
                        settings.take().unwrap(),
                        Arc::new(Bridge::default()),
                        None,
                        vec![],
                        false,
                        Origin::Nothing,
                    )
                });
                app.tick(&ctx);
                app.ui(ui);
            },
            None,
        );
        h.run_steps(3);
    };
    title("日本語 中文 한국어");
    // Also emoji, and symbols that are both text and emoji, as Claude Code has in its title
    for c in "✳⠂✢✶✻✽·◐⏸⏺⚠🟢🤖✅❌⏳→".chars() {
        title(c.to_string().leak());
    }
}

fn set_shell(u: &mut Ui, over: Value) {
    let mut v: Value = serde_json::from_str(&u.app().settings.text).unwrap();
    crate::settings::merge(&mut v["profiles"]["list"][0], &over);
    let s = Settings::from_text(u.app().settings.path.clone(), v.to_string());
    let ctx = u.h.ctx.clone();
    u.app().apply_settings(&ctx, s);
    u.steps(1);
}

#[test]
fn titles_follow_programs_unless_told_not_to() {
    let mut u = start(json!({}));
    let title = |u: &mut Ui| u.app().tab().unwrap().title();
    assert_eq!(title(&mut u), "Shell");
    u.type_line(r"printf '\e]0;✳ first\a'");
    u.until("the program's title", |a| a.tab().unwrap().title() == "✳ first");
    // Changing the settings works on open tabs, and loses nothing
    set_shell(&mut u, json!({ "suppressApplicationTitle": true, "tabTitle": "fixed" }));
    assert_eq!(title(&mut u), "fixed");
    u.type_line(r"printf '\e]2;🤖 second\a'; echo se''nt");
    u.see("sent");
    assert_eq!(title(&mut u), "fixed");
    set_shell(&mut u, json!({ "suppressApplicationTitle": false }));
    assert_eq!(title(&mut u), "🤖 second");
    // An empty title goes back to the profile's
    u.type_line(r"printf '\e]0;\a'");
    u.until("the profile's title", |a| a.tab().unwrap().title() == "fixed");
    // The user has the last word
    u.run("renameTab", json!({ "title": "✅ mine" }));
    u.type_line(r"printf '\e]0;third\a'; echo la''ter");
    u.see("later");
    assert_eq!(title(&mut u), "✅ mine");
    u.run("renameTab", json!({}));
    assert_eq!(title(&mut u), "third");
}

#[test]
fn a_title_that_keeps_changing_is_kept_up_with() {
    let mut u = start(json!({}));
    u.type_line(r"for i in $(seq 200); do printf '\e]0;⠂ %s\a\e]0;⠐ %s\a' $i $i; done; printf '\e]0;✳ done\a'");
    u.until("the last title", |a| a.tab().unwrap().title() == "✳ done");
    let long = "🦀".repeat(3000);
    u.app().tab().unwrap().pane().unwrap().app_title = Some(format!("a\nb\t\u{1b}[31m{long}"));
    u.steps(3);
    assert!(u.app().check().is_ok());
}

/// The part of the tab bar that the first tab is in.
fn tab_pixels(u: &mut Ui) -> Vec<[u8; 3]> {
    let img = u.shot("tab_title");
    // Its icon is a shell, which has colors of its own
    (0..48)
        .flat_map(|y| (48..240).map(move |x| (x, y)))
        .map(|(x, y)| {
            let p = img.get_pixel(x, y).0;
            [p[0], p[1], p[2]]
        })
        .collect()
}

#[test]
fn titles_have_emoji_in_color_and_symbols_in_the_color_of_text() {
    let colorful = |p: &[u8; 3]| p.iter().max().unwrap() - p.iter().min().unwrap() > 60;
    let mut u = start(json!({}));
    for (title, color) in [("✳ x", false), ("🟢 x", true), ("✳ 🟢", true), ("✻ ⚠", false)] {
        u.app().tabs[0].title = Some(title.into());
        let n = tab_pixels(&mut u).iter().filter(|p| colorful(p)).count();
        assert_eq!(n > 30, color, "{title}: {n} pixels");
    }
}

#[test]
fn state_icons_are_shown_in_tabs() {
    let mut u = start(json!({}));
    u.app().tabs[0].title = Some(" ".into());
    let mut seen = vec![tab_pixels(&mut u)];
    let mut look = |u: &mut Ui, what: &str| {
        let p = tab_pixels(u);
        assert!(!seen.contains(&p), "{what} looks like another");
        seen.push(p);
    };
    u.app().tabs[0].zoomed = true;
    look(&mut u, "zoomed");
    u.app().tabs[0].zoomed = false;
    u.app().tabs[0].broadcast = true;
    look(&mut u, "broadcast");
    u.app().tabs[0].broadcast = false;
    u.run("toggleReadOnlyMode", json!({}));
    look(&mut u, "read-only");
}

#[test]
fn commands_close_when_they_end_unless_told_not_to() {
    let mut u = start(json!({}));
    let tabs = |u: &mut Ui| u.app().tabs.len();
    u.run("newTab", json!({ "commandline": "sh -c 'exit 3'", "closeOnExit": "always" }));
    u.until("the tab to close", |a| a.tabs.len() == 1);
    u.run("newTab", json!({ "commandline": "true", "closeOnExit": "never" }));
    u.until("the end", |a| a.pane().unwrap().session.exited);
    assert_eq!(tabs(&mut u), 2);
    // Or nobody would know why nothing happened
    u.run("newTab", json!({ "commandline": "no-such-program", "closeOnExit": "always" }));
    u.see("could not start");
    assert_eq!(tabs(&mut u), 3);
}

#[test]
fn draws_images() {
    let mut u = start(json!({}));
    u.see("$");
    // Red above blue, each 24 dots high, then a transparent part
    let image = "\\033P9;1q#1;2;100;0;0!90~-!90~-!90~-!90~-#2;2;0;0;100!90~-!90~-!90~-!90~-!90?-\\033\\134";
    u.type_line(&format!("clear; printf '{image}\\r\\n\\n\\n\\nbe\\154ow\\n'"));
    // Written differently above, so this isn't the command itself
    u.see("below");
    let count = |i: &image::RgbaImage, c: [u8; 3]| i.pixels().filter(|p| p.0[..3] == c).count();
    let img = u.shot("image");
    // Dot for pixel, whatever the scale of the monitor
    assert_eq!((count(&img, [255, 0, 0]), count(&img, [0, 0, 255])), (90 * 24, 90 * 24));
    // Larger text makes for larger images
    u.run("adjustFontSize", json!({ "delta": 6 }));
    let img = u.shot("image-zoomed");
    let (red, blue) = (count(&img, [255, 0, 0]), count(&img, [0, 0, 255]));
    assert!(red > 90 * 24 * 3 / 2 && blue > 90 * 24 * 3 / 2, "{red} {blue}");
    // What is selected can be told apart
    u.run("selectAll", json!({}));
    let img = u.shot("image-selected");
    assert_eq!(count(&img, [255, 0, 0]), 0);
}

#[test]
fn a_hidden_window_asks_before_closing_many_tabs() {
    let mut u = start(json!({ "defaultProfile": "{2}" }));
    let ctx = u.h.ctx.clone();
    // Hidden windows aren't drawn: all they get is this
    let close = |u: &mut Ui| {
        let mut input = egui::RawInput::default();
        input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        let out = ctx.run_logic(&input, |ctx| u.app().tick(ctx));
        let commands = out.viewport_commands.get(&egui::ViewportId::ROOT).cloned().unwrap_or_default();
        !commands.contains(&egui::ViewportCommand::CancelClose)
    };
    assert!(close(&mut u));
    u.app().run(&ctx, &Action::simple("newTab"));
    assert!(!close(&mut u));
    // The question is there once the window is
    u.steps(3);
    assert!(u.h.query_by_label("Close all").is_some());
    u.click("Cancel");
    assert_eq!(u.app().tabs.len(), 2);
}

#[test]
fn tabs_and_panes_stay_consistent() {
    let mut u = start(json!({ "defaultProfile": "{2}", "newTabPosition": "afterCurrentTab" }));
    let ctx = u.h.ctx.clone();
    let mut seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(5);
    let mut rnd = move |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) % n as u64) as usize
    };
    let dirs = ["left", "right", "up", "down", "previous", "nextInOrder", "previousInOrder", "first", "nonsense"];
    let mut done = vec![];
    for _ in 0..600 {
        let (d, i) = (dirs[rnd(dirs.len())], [0.0, 1.0, 2.0, 7.0, -1.0, 4294967295.0][rnd(6)]);
        let (name, args) = match rnd(25) {
            24 => ("splitPane", json!({ "type": "snippets" })),
            0..=1 => ("newTab", json!({ "background": rnd(2) == 0 })),
            2..=5 => ("splitPane", json!({ "split": d, "size": ([0.0, 0.3, 1.0, 9.0][rnd(4)]) })),
            6 => ("closeTab", if rnd(2) == 0 { json!({}) } else { json!({ "index": i }) }),
            7..=8 => ("closePane", json!({})),
            9 => ("closeOtherPanes", json!({})),
            10 if rnd(4) == 0 => ("closeOtherTabs", json!({ "index": i })),
            10 => ("closeTabsAfter", json!({ "index": i })),
            11..=12 => ("movePane", json!({ "index": i })),
            13 => ("swapPane", json!({ "direction": d })),
            14..=15 => ("moveFocus", json!({ "direction": d })),
            16 => ("togglePaneZoom", json!({})),
            17 => ("moveTab", json!({ "direction": (["forward", "backward"][rnd(2)]) })),
            18 => ("switchToTab", json!({ "index": i })),
            19 => (["nextTab", "prevTab"][rnd(2)], json!({ "tabSwitcherMode": (["mru", "inOrder"][rnd(2)]) })),
            20 => ("restoreLastClosed", json!({})),
            21 => ("duplicateTab", json!({})),
            22 => ("openSettings", json!({ "target": "settingsUI" })),
            _ => ("resizePane", json!({ "direction": d })),
        };
        if u.app().tabs.len() > 6 {
            u.app().close_tab(rnd(6));
        } else if u.app().tab().is_some_and(|t| t.panes.len() > 6) {
            u.app().run(&ctx, &Action::simple("closeOtherPanes"));
        }
        done.push(format!("{name} {args}"));
        u.app().run(&ctx, &Action::new(name, args));
        let r = u.app().check();
        assert!(r.is_ok(), "{r:?} after {:#?}", &done[done.len().saturating_sub(8)..]);
        // What gets saved describes what comes back
        if rnd(40) == 0 {
            let before = u.app().layout();
            u.app().tabs.clear();
            u.app().restore_layout(&ctx, &before, vec![]);
            let (r, after) = (u.app().check(), u.app().layout());
            assert!(r.is_ok(), "{r:?} after restoring {before}");
            assert_eq!(shape(&after), shape(&before));
        }
        if rnd(10) == 0 {
            u.steps(1);
            assert!(u.app().check().is_ok(), "after drawing");
        }
    }
}

/// A saved layout without the folders, which programs may still be on their way to.
fn shape(v: &Value) -> Value {
    match v {
        Value::Object(o) => o.iter().filter(|(k, _)| *k != "startingDirectory").map(|(k, v)| (k.clone(), shape(v))).collect(),
        Value::Array(a) => a.iter().map(shape).collect(),
        v => v.clone(),
    }
}

#[test]
#[ignore = "takes as long as FUZZ_SECS says"]
fn random_input_never_panics() {
    let secs: u64 = std::env::var("FUZZ_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
    let mut seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    println!("FUZZ_SEED={seed}");
    let mut rnd = move |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) % n as u64) as usize
    };
    const ACTIONS: &[(&str, &str)] = &[
        ("splitPane", "{}"),
        ("closePane", "{}"),
        ("selectAll", "{}"),
        ("markMode", "{}"),
        ("copy", "{}"),
        ("find", "{}"),
        ("findMatch", "{}"),
        ("findMatch", r#"{"direction":"prev"}"#),
        ("clearBuffer", "{}"),
        ("clearBuffer", r#"{"clear":"screen"}"#),
        ("scrollUp", "{}"),
        ("scrollToTop", "{}"),
        ("scrollToBottom", "{}"),
        ("scrollToMark", "{}"),
        ("selectCommand", "{}"),
        ("selectOutput", "{}"),
        ("addMark", "{}"),
        ("clearAllMarks", "{}"),
        ("adjustFontSize", r#"{"delta":3}"#),
        ("adjustFontSize", r#"{"delta":-3}"#),
        ("togglePaneZoom", "{}"),
        ("toggleSplitOrientation", "{}"),
        ("movePane", r#"{"index":4294967295}"#),
        ("movePane", r#"{"index":0}"#),
        ("nextTab", "{}"),
        ("moveTab", r#"{"direction":"forward"}"#),
        ("swapPane", r#"{"direction":"left"}"#),
        ("restoreLastClosed", "{}"),
        ("toggleBlockSelection", "{}"),
        ("switchSelectionEndpoint", "{}"),
        ("resizePane", r#"{"direction":"left"}"#),
        ("toggleFocusMode", "{}"),
        ("openSettings", "{}"),
        ("closeTab", "{}"),
        ("toggleBroadcastInput", "{}"),
    ];
    let mut u = start(
        json!({ "defaultProfile": "{2}", "copyFormatting": "html", "profiles": { "defaults": { "historySize": 60, "showMarksOnScrollbar": true } } }),
    );
    let ctx = u.h.ctx.clone();
    let t = Instant::now();
    let mut last = String::new();
    while t.elapsed() < Duration::from_secs(secs) {
        if u.app().tabs.is_empty() {
            u.run("newTab", json!({}));
        }
        while u.app().tabs.len() > 4 || u.panes() > 5 {
            u.run("closeTab", json!({}));
        }
        let bad = |u: &mut Ui| {
            u.app().tabs.iter().flat_map(|t| t.panes.values()).any(|p| {
                use alacritty_terminal::grid::Dimensions;
                let t = p.session.term.lock();
                t.grid().display_offset() > t.history_size()
            })
        };
        let step = rnd(20);
        match step {
            0..=9 => {
                let s: String = (0..rnd(60)).map(|_| BITS[rnd(BITS.len())]).collect();
                last = format!("{s:?}");
                if let Some(p) = u.app().pane() {
                    // Half goes the long way: to a program that sends it back
                    if s.len() % 2 == 0 {
                        p.session.write(s);
                        continue;
                    }
                    p.session.print(&s);
                }
            }
            10..=12 => {
                let (n, a) = ACTIONS[rnd(ACTIONS.len())];
                last = format!("{n} {a}");
                u.run(n, serde_json::from_str(a).unwrap());
            }
            13 => {
                u.h.set_size(vec2(60.0 + rnd(1200) as f32, 50.0 + rnd(700) as f32));
            }
            14..=15 => {
                let m = Modifiers { shift: rnd(3) == 0, alt: rnd(3) == 0, ctrl: false, ..Default::default() };
                let b = [egui::PointerButton::Primary, egui::PointerButton::Middle][rnd(2)];
                let at = egui::pos2(rnd(1000) as f32, rnd(600) as f32);
                u.button(at, b, rnd(2) == 0, m);
            }
            16 => {
                let k = [
                    "left",
                    "right",
                    "up",
                    "down",
                    "home",
                    "ctrl+left",
                    "ctrl+right",
                    "shift+down",
                    "shift+right",
                    "pgup",
                    "escape",
                    "a",
                    "ctrl+home",
                ][rnd(13)];
                u.press(k);
            }
            17 => {
                let layout = u.app().layout();
                let text = u.app().text_saver()();
                let bytes = postcard::to_stdvec(&text).unwrap();
                u.app().tabs.clear();
                u.app().restore_layout(&ctx, &layout, postcard::from_bytes(&bytes).unwrap());
            }
            18 => {
                let i = u.app().active;
                if let Ok(p) = u.app().detach_tab(&ctx, i) {
                    u.app().adopt(&ctx, p, None);
                }
            }
            _ => {
                let delta = vec2(0.0, rnd(9) as f32 - 4.0);
                let source = egui::MouseWheelSource::Unknown;
                u.h.event(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta,
                    phase: egui::TouchPhase::Move,
                    source,
                    modifiers: Modifiers::NONE,
                });
            }
        }
        assert!(!bad(&mut u), "scrolled past the history by {step}: {last}");
        u.steps(1);
        assert!(!bad(&mut u), "scrolled past the history after drawing {step}: {last}");
    }
}
