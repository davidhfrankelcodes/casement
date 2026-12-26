//! Which workspace a window is on, so that it can be opened there again.
//!
//! Wayland doesn't tell windows, nor let them choose, so this asks Hyprland. Elsewhere it does nothing.

use crate::quake::{eval, on_hyprland};
use eframe::egui::{self, Vec2};
use serde_json::Value;
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How often to look when nothing suggests that the window was moved.
const LOOK: Duration = Duration::from_secs(10);

/// The workspace of process `pid`'s window, in the form that rules take.
fn find(clients: &Value, pid: u32) -> Option<String> {
    let w = &clients.as_array()?.iter().find(|c| c["pid"] == pid)?["workspace"];
    let name = w["name"].as_str().filter(|n| !n.is_empty())?;
    let plain = name.starts_with("special:") || name.parse::<u32>().is_ok();
    Some(if plain { name.into() } else { format!("name:{name}") })
}

fn ask() -> Option<String> {
    let o = Command::new("hyprctl").args(["clients", "-j"]).output().ok()?;
    find(&serde_json::from_slice(&o.stdout).ok()?, std::process::id())
}

#[derive(Default)]
pub struct Tracker {
    at: Arc<Mutex<Option<String>>>,
    seen: Option<(Option<bool>, Vec2, Instant)>,
}

impl Tracker {
    /// Look again in the background if the window may have moved. Moving it changes its focus or size, mostly.
    pub fn look(&mut self, ctx: &egui::Context) {
        let (focused, size) = ctx.input(|i| (i.viewport().focused, i.viewport_rect().size()));
        if !on_hyprland() || self.seen.is_some_and(|(f, s, t)| f == focused && s == size && t.elapsed() < LOOK) {
            return;
        }
        self.seen = Some((focused, size, Instant::now()));
        let (at, ctx) = (self.at.clone(), ctx.clone());
        std::thread::spawn(move || {
            // The focus can change before the window arrives
            std::thread::sleep(Duration::from_millis(200));
            if let Some(w) = ask() {
                let old = at.lock().unwrap().replace(w.clone());
                if old.as_ref() != Some(&w) {
                    // It gets saved when drawing
                    ctx.request_repaint();
                }
            }
        });
    }

    /// The workspace as last seen. `None` if it isn't known.
    pub fn get(&self) -> Option<String> {
        self.at.lock().unwrap().clone()
    }

    /// The workspace right now, unless Hyprland is too slow to say, as when it is shutting down.
    pub fn get_now(&self) -> Option<String> {
        let (tx, rx) = mpsc::channel();
        if on_hyprland() {
            std::thread::spawn(move || tx.send(ask()));
        }
        rx.recv_timeout(Duration::from_millis(300)).ok().flatten().or_else(|| self.get())
    }
}

/// The title a window has until it is on screen, for its rule to recognize it by.
pub fn title(id: &str) -> String {
    format!("Sashlight {id}")
}

fn rule(id: &str, workspace: &str, on: bool) -> String {
    // Rust's escapes in strings are also Lua's
    let ws = format!("{workspace} silent");
    let (name, title) = (format!("sashlight-{id}"), format!("^{}$", title(id)));
    format!(
        "hl.window_rule({{ name = {name:?}, enabled = {on}, match = {{ initial_title = {title:?} }}, workspace = {ws:?}, no_initial_focus = true }})"
    )
}

/// Have the window with this `id` open on `workspace`, without going there.
pub fn prepare(id: &str, workspace: &str) -> Result<(), String> {
    eval(&rule(id, workspace, true))
}

/// The window is there, so its rule has done its job.
pub fn done(id: &str, workspace: &str) {
    let rule = rule(id, workspace, false);
    std::thread::spawn(move || eval(&rule).inspect_err(|e| eprintln!("sashlight: {e}")));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workspaces_are_named_the_way_rules_want() {
        let on = |name: &str| find(&json!([{ "pid": 1, "workspace": { "name": "9" } }, { "pid": 2, "workspace": { "name": name } }]), 2);
        assert_eq!(on("3").unwrap(), "3");
        assert_eq!(on("web").unwrap(), "name:web");
        assert_eq!(on("special:notes").unwrap(), "special:notes");
        assert_eq!(on(""), None);
        assert_eq!(find(&json!([]), 2), None);
        assert_eq!(find(&json!("no"), 2), None);
    }

    #[test]
    fn a_workspace_name_cannot_add_code() {
        let r = rule("a1", "name:x\" }) os.exit() --\\", true);
        assert!(r.contains(r#"workspace = "name:x\" }) os.exit() --\\ silent""#), "{r}");
    }
}
