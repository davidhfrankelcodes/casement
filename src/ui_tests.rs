//! Drives the whole app without a window: real shells, real key events, real rendering.
//! Set CASEMENT_SHOTS to a directory to save what each test ends up looking like.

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
            { "name": "Shell", "guid": "{1}", "commandline": "env -i TERM=xterm-256color PS1='$ ' bash --noprofile --norc", "icon": "🐚" },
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
                App::new(&ctx, settings.take().unwrap(), Arc::new(Bridge::default()), None, vec![], false, Origin::Nothing)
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
        if let Some(d) = std::env::var_os("CASEMENT_SHOTS") {
            img.save(std::path::Path::new(&d).join(format!("{name}.png"))).unwrap();
        }
        img
    }
    fn panes(&mut self) -> usize {
        self.app().tab().map_or(0, |t| t.panes.len())
    }
}

const COLORS: &str = r"printf '\033[1;31mred\033[m \033[32mgreen\033[m \033[7minverse\033[m \033[4munder\033[m \033[4:3mcurl\033[m \033[3mitalic\033[m \033[9mstrike\033[m \033[48;5;25m 256 \033[m \033[38;2;255;120;0mtruecolor\033[m\n┌──┬──╖ ╔══╦══╗ ╭──╮ ▁▂▃▄▅▆▇█ ░▒▓ 日本語 🦀 é -> != === \n│  │  ║ ║  ║  ║ │  │\n├──┼──╢ ╠══╬══╣ ╰──╯ ┏━┓ ┄┄ ╱╲╳\n╘══╧══╝ ╚══╩══╝\n'";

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
    std::io::Write::write_all(&mut b, b"that window runs a different version of Casement\n").unwrap();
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
