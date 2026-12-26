//! Quake mode: one window that drops down over the top half of the screen and hides again.
//!
//! Wayland doesn't let a window place, raise or hide itself, so the compositor has to do it. On
//! Hyprland the window lives on its own special workspace. Elsewhere it is minimized and restored
//! as well as the desktop allows.

use std::process::Command;

/// The window's name, as in Windows Terminal.
pub const NAME: &str = "_quake";
pub const APP_ID: &str = "sashlight-quake";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Show {
    Toggle,
    On,
    Off,
}

pub fn on_hyprland() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
}

/// Whether the quake window should go through X11 (XWayland). There it can place, show and hide
/// itself, which other compositors have no way to ask for on Wayland.
pub fn through_x11() -> bool {
    let set = |k| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    !on_hyprland() && set("WAYLAND_DISPLAY") && set("DISPLAY")
}

/// Rules that place the window. Sent on every use, because reloading Hyprland's config drops them
/// and the size depends on the monitor.
const RULES: &str = r#"
local WS, NAME = "special:sashlight-quake", "sashlight-quake"
local here, open = hl.get_active_monitor(), nil
for _, m in ipairs(hl.get_monitors()) do
  local s = m.active_special_workspace
  if s and s.name == WS then open = m end
end
local function place(m)
  if not m or not m.scale or m.scale <= 0 then return end
  local h = m.transform % 2 == 1 and m.width or m.height
  h = h / m.scale - m.reserved.top - m.reserved.bottom
  hl.workspace_rule({ workspace = WS, gaps_in = 0, gaps_out = { top = 0, right = 0, bottom = math.floor(h / 2), left = 0 }, no_border = true, no_rounding = true })
end
local function toggle() hl.dispatch(hl.dsp.workspace.toggle_special(NAME)) end
"#;

/// Lua that gets Hyprland ready for a quake window that is about to open.
fn prepare_script() -> String {
    format!("{RULES}place(here)\nhl.window_rule({{ name = NAME, match = {{ class = \"^{APP_ID}$\" }}, workspace = WS }})\n")
}

/// Lua that shows or hides the quake window belonging to process `pid`.
fn show_script(show: Show, pid: u32) -> String {
    let act = match show {
        // Open on another monitor: toggling brings it to this one
        Show::Toggle => "if not (open and open.name == here.name) then place(here) end\ntoggle()",
        Show::On => "if not (open and open.name == here.name) then place(here) toggle() end",
        // Only the focused monitor's special workspace can be toggled, so leave others alone
        Show::Off => "if open and open.name == here.name then toggle() end",
    };
    // Bring the window back if it was moved to another workspace
    let home = format!(
        "for _, w in ipairs(hl.get_windows()) do\n  if w.pid == {pid} and w.workspace and w.workspace.name ~= WS then\n    hl.dispatch(hl.dsp.window.move({{ window = \"pid:{pid}\", workspace = WS, follow = false }}))\n  end\nend\n"
    );
    format!("{RULES}{}{act}\n", if show == Show::Off { "" } else { &home })
}

pub fn eval(script: &str) -> Result<(), String> {
    let o = Command::new("hyprctl").args(["eval", script]).output().map_err(|e| format!("could not run hyprctl: {e}"))?;
    let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if o.status.success() && text == "ok" { Ok(()) } else { Err(format!("Hyprland refused: {text}")) }
}

/// Hyprland only tells a window that the pointer is over it once the pointer moves, so after a drag
/// ends, "move" it to where it already is.
pub fn nudge_pointer() -> Result<(), String> {
    eval("local p = hl.get_cursor_pos() hl.dispatch(hl.dsp.cursor.move({ x = p.x, y = p.y }))")
}

pub fn prepare() -> Result<(), String> {
    eval(&prepare_script())
}

pub fn show(show: Show, pid: u32) -> Result<(), String> {
    eval(&show_script(show, pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_use_one_workspace_and_app_id() {
        assert!(RULES.contains(&format!("\"{APP_ID}\"")) && RULES.contains(&format!("\"special:{APP_ID}\"")));
        assert!(prepare_script().contains("^sashlight-quake$"));
        assert!(show_script(Show::Toggle, 42).contains("pid:42"));
        // Hiding must not drag a window back that was deliberately moved away
        assert!(!show_script(Show::Off, 42).contains("window.move"));
    }
}
