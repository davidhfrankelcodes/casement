//! Which workspace and monitor a window is on, so that it can be opened there again.
//!
//! Wayland doesn't tell windows, nor let them choose, so this asks Hyprland. Elsewhere it does nothing.

use crate::quake::{eval, on_hyprland};
use eframe::egui::{self, Vec2};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How often to look when nothing suggests that the window was moved.
const LOOK: Duration = Duration::from_secs(10);

/// The port a monitor is on, and its make, model and serial, which stay the same on another port.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Monitor {
    name: String,
    description: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// In the form that rules take.
    pub workspace: String,
    pub monitor: Option<Monitor>,
}

fn in_rules(name: &str) -> String {
    let plain = name.starts_with("special:") || name.parse::<u32>().is_ok();
    if plain { name.into() } else { format!("name:{name}") }
}

/// Where the window of process `pid` is.
fn find(clients: &Value, monitors: &Value, pid: u32) -> Option<Place> {
    let w = clients.as_array()?.iter().find(|c| c["pid"] == pid)?;
    let name = w["workspace"]["name"].as_str().filter(|n| !n.is_empty() && *n != crate::tray::WORKSPACE)?;
    let m = monitors.as_array().and_then(|l| l.iter().find(|m| m["id"].is_u64() && m["id"] == w["monitor"]));
    Some(Place { workspace: in_rules(name), monitor: m.and_then(|m| Monitor::deserialize(m).ok()) })
}

fn query(what: &str) -> Option<Value> {
    let o = Command::new("hyprctl").args([what, "-j"]).output().ok()?;
    serde_json::from_slice(&o.stdout).ok()
}

fn ask() -> Option<Place> {
    find(&query("clients")?, &query("monitors").unwrap_or_default(), std::process::id())
}

#[derive(Default)]
pub struct Tracker {
    at: Arc<Mutex<Option<Place>>>,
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

    /// Where the window was last seen. `None` if that isn't known.
    pub fn get(&self) -> Option<Place> {
        self.at.lock().unwrap().clone()
    }

    /// Where the window is right now, unless Hyprland is too slow to say, as when it is shutting down.
    pub fn get_now(&self) -> Option<Place> {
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

/// Lua that puts a workspace on a monitor, if that is connected. What is on screen stays the same.
fn move_script(workspace: &str, m: &Monitor) -> String {
    let Monitor { name, description } = m;
    format!(
        r#"
local best, score = nil, 0
for _, m in ipairs(hl.get_monitors()) do
  local s = ({description:?} ~= "" and m.description == {description:?} and 2 or 0) + (m.name == {name:?} and 1 or 0)
  if s > score then best, score = m, s end
end
local w = hl.get_workspace({workspace:?})
if best and w and w.monitor and w.monitor.name ~= best.name and not w.visible then
  hl.dispatch(hl.dsp.workspace.move({{ workspace = {workspace:?}, monitor = best.name }}))
end
"#
    )
}

/// A window on its way to where it was.
pub struct Placing {
    id: String,
    workspace: String,
    /// Where the workspace has to go, if it is a new one.
    monitor: Option<Monitor>,
}

impl Placing {
    /// Have the window with this `id` open on its old workspace, without going there.
    pub fn prepare(id: &str, place: Place) -> Result<Self, String> {
        let Place { workspace, monitor } = place;
        // One that is there already stays where it is. Special ones show up on any monitor
        let there = workspace.starts_with("special:")
            || query("workspaces").is_none_or(|l| {
                l.as_array().is_none_or(|l| l.iter().any(|w| w["name"].as_str().map(in_rules).as_ref() == Some(&workspace)))
            });
        eval(&rule(id, &workspace, true))?;
        Ok(Placing { id: id.into(), workspace, monitor: monitor.filter(|_| !there) })
    }

    /// The window is there, so its rule has done its job.
    pub fn done(self) {
        let mut script = rule(&self.id, &self.workspace, false);
        if let Some(m) = &self.monitor {
            script += &move_script(&self.workspace, m);
        }
        std::thread::spawn(move || eval(&script).inspect_err(|e| eprintln!("sashlight: {e}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workspaces_are_named_the_way_rules_want() {
        let none = json!([]);
        let on = |name: &str| {
            let clients = json!([{ "pid": 1, "workspace": { "name": "9" } }, { "pid": 2, "workspace": { "name": name } }]);
            find(&clients, &none, 2).map(|p| p.workspace)
        };
        assert_eq!(on("3").unwrap(), "3");
        assert_eq!(on("web").unwrap(), "name:web");
        assert_eq!(on("special:notes").unwrap(), "special:notes");
        assert_eq!(on(""), None);
        // It isn't where the window belongs
        assert_eq!(on(crate::tray::WORKSPACE), None);
        assert_eq!(find(&json!([]), &none, 2), None);
        assert_eq!(find(&json!("no"), &none, 2), None);
    }

    #[test]
    fn the_monitor_is_found_when_there_is_one() {
        let monitors = json!([{ "id": 0, "name": "eDP-1", "description": "Panel", "scale": 1.5 }, { "id": 1, "name": "DP-2" }]);
        let on = |id: Value| find(&json!([{ "pid": 2, "monitor": id, "workspace": { "name": "3" } }]), &monitors, 2).unwrap().monitor;
        let m = |name: &str, description: &str| Some(Monitor { name: name.into(), description: description.into() });
        assert_eq!(on(json!(0)), m("eDP-1", "Panel"));
        assert_eq!(on(json!(1)), m("DP-2", ""));
        for gone in [json!(-1), json!(7), Value::Null] {
            assert_eq!(on(gone), None);
        }
    }

    #[test]
    fn a_workspace_name_cannot_add_code() {
        let r = rule("a1", "name:x\" }) os.exit() --\\", true);
        assert!(r.contains(r#"workspace = "name:x\" }) os.exit() --\\ silent""#), "{r}");
        let bad = Monitor { name: "a\"b".into(), description: "c\" os.exit() --".into() };
        let r = move_script("1", &bad);
        assert!(r.contains(r#"m.name == "a\"b""#) && r.contains(r#"m.description == "c\" os.exit() --""#), "{r}");
    }
}
