//! The icon in the tray, from which windows can be found and brought back.
//!
//! There is one icon for all windows, and each window is a process. They all wait for the same lock,
//! and the one that gets it shows the icon until it closes. Then the next one gets the lock.

use crate::{icon, ipc, quake};
use ksni::blocking::TrayMethods;
use ksni::menu::StandardItem;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Condvar, Mutex, Once};

/// Where windows are while they're hidden. Only Hyprland can do that.
pub const WORKSPACE: &str = "special:sashlight-tray";

static WANTED: Mutex<bool> = Mutex::new(false);
static CHANGED: Condvar = Condvar::new();

fn wait_until(wanted: bool) {
    let guard = WANTED.lock().unwrap();
    drop(CHANGED.wait_while(guard, |w| *w != wanted).unwrap());
}

/// Say whether there should be an icon. Every window has to, so that another one can take over.
pub fn want(on: bool) {
    static START: Once = Once::new();
    if cfg!(test) {
        return;
    }
    *WANTED.lock().unwrap() = on;
    CHANGED.notify_all();
    if on {
        START.call_once(|| {
            std::thread::spawn(|| {
                if let Err(e) = take_turns() {
                    eprintln!("sashlight: no tray icon: {e}");
                }
            });
        });
    }
}

fn take_turns() -> Result<(), Box<dyn std::error::Error>> {
    loop {
        wait_until(true);
        let lock = std::fs::File::options().write(true).create(true).truncate(false).open(ipc::dir().join("tray.lock"))?;
        lock.lock()?;
        // That may have taken days
        if !*WANTED.lock().unwrap() {
            continue;
        }
        set_shown(true);
        // The bar may start later than we do, or start again
        let icon = Icon { windows: vec![] }.assume_sni_available(true).spawn().inspect_err(|_| set_shown(false))?;
        wait_until(false);
        set_shown(false);
        icon.shutdown().wait();
    }
}

fn marker() -> PathBuf {
    ipc::dir().join("tray.shown")
}

/// Let the other windows know whether there is an icon to come back from.
fn set_shown(on: bool) {
    let _ = if on { std::fs::write(marker(), "") } else { std::fs::remove_file(marker()) };
}

struct Icon {
    windows: Vec<ipc::Window>,
}

impl ksni::Tray for Icon {
    fn id(&self) -> String {
        "sashlight".into()
    }
    fn title(&self) -> String {
        "Sashlight".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [16, 24, 32, 48, 64].into_iter().filter_map(pixmap).collect()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "Sashlight".into(), ..Default::default() }
    }
    fn activate(&mut self, _: i32, _: i32, token: Option<String>) {
        let all = ipc::windows();
        match all.iter().find(|w| !w.is_quake()).or(all.first()) {
            Some(w) => show(w, token),
            None => new_window(token),
        }
    }
    fn menu_about_to_show(&mut self) {
        self.windows = ipc::windows();
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let mut out: Vec<ksni::MenuItem<Self>> = vec![];
        let labels: Vec<_> = self.windows.iter().map(label).collect();
        for (w, l) in self.windows.iter().zip(&labels) {
            let to = w.clone();
            let twins = labels.iter().filter(|o| *o == l).count() > 1;
            let label = if twins { format!("{l} ({})", w.id) } else { l.clone() };
            out.push(StandardItem { label, activate: Box::new(move |_, token| show(&to, token)), ..Default::default() }.into());
        }
        if !out.is_empty() {
            out.push(ksni::MenuItem::Separator);
        }
        out.push(
            StandardItem { label: "New window".into(), activate: Box::new(|_, token| new_window(token)), ..Default::default() }.into(),
        );
        out
    }
    fn tray_available(&self) {
        set_shown(true);
    }
    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        set_shown(false);
        true
    }
}

fn pixmap(side: u32) -> Option<ksni::Icon> {
    let img = icon::draw_svg(include_bytes!("../assets/sashlight.svg"), side)?;
    let data = img.pixels().iter().flat_map(|p| p.to_srgba_unmultiplied()).collect::<Vec<u8>>();
    let data = data.as_chunks::<4>().0.iter().flat_map(|[r, g, b, a]| [*a, *r, *g, *b]).collect();
    Some(ksni::Icon { width: img.resolution()[0] as i32, height: img.resolution()[1] as i32, data })
}

/// How a window is called in the menu.
fn label(w: &ipc::Window) -> String {
    let title = if w.title.trim().is_empty() { format!("Window {}", w.id) } else { w.title.replace(char::is_control, " ") };
    let all = match w.name.as_str() {
        "" => title,
        quake::NAME => format!("Quake: {title}"),
        n => format!("{n}: {title}"),
    };
    let short = if all.chars().count() > 60 { all.chars().take(59).chain(['…']).collect() } else { all };
    // A single one marks a shortcut
    short.replace('_', "__")
}

fn new_window(token: Option<String>) {
    match std::env::current_exe()
        .and_then(|exe| Command::new(exe).args(["-w", "new"]).envs(token.map(|t| ("XDG_ACTIVATION_TOKEN", t))).spawn())
    {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => eprintln!("sashlight: could not open a window: {e}"),
    }
}

/// Bring a window to the front.
fn show(w: &ipc::Window, token: Option<String>) {
    ipc::pass_token(w, token);
    let r = match w.pid() {
        Some(pid) if quake::on_hyprland() && w.is_quake() => quake::show(quake::Show::On, pid),
        Some(pid) if quake::on_hyprland() => quake::eval(&show_script(pid, true)),
        _ => ipc::show(w).map_err(|e| e.to_string()),
    };
    if let Err(e) = r {
        eprintln!("sashlight: could not show window {}: {e}", w.id);
    }
}

/// Lua that takes a window out of hiding, to the workspace in front of the user.
fn show_script(pid: u32, focus: bool) -> String {
    let mut s = format!(
        r#"
local here = hl.get_active_workspace()
for _, w in ipairs(hl.get_windows()) do
  if here and w.pid == {pid} and w.workspace and w.workspace.name == "{WORKSPACE}" then
    hl.dispatch(hl.dsp.window.move({{ window = "pid:{pid}", workspace = here.addressable_name, follow = false }}))
  end
end
"#
    );
    if focus {
        s += &format!("hl.dispatch(hl.dsp.focus({{ window = \"pid:{pid}\" }}))\n");
    }
    s
}

/// Hide this window until it is chosen from the icon. False if it couldn't come back from there.
pub fn hide() -> bool {
    if cfg!(test) || !quake::on_hyprland() || !marker().exists() {
        return false;
    }
    let pid = std::process::id();
    in_background(format!("hl.dispatch(hl.dsp.window.move({{ window = \"pid:{pid}\", workspace = \"{WORKSPACE}\", follow = false }}))"));
    true
}

/// Bring this window back if it is hidden.
pub fn unhide() {
    if !cfg!(test) && quake::on_hyprland() {
        in_background(show_script(std::process::id(), false));
    }
}

fn in_background(script: String) {
    std::thread::spawn(move || quake::eval(&script).inspect_err(|e| eprintln!("sashlight: {e}")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_have_readable_labels() {
        let l = |name: &str, title: &str| label(&ipc::Window::example(3, name, title));
        assert_eq!(l("", "~/src"), "~/src");
        assert_eq!(l("", " "), "Window 3");
        assert_eq!(l("work", "vim"), "work: vim");
        assert_eq!(l("_quake", "my_file"), "Quake: my__file");
        assert_eq!(l("", "a\nb"), "a b");
        assert_eq!(l("", "✳ Claude Code"), "✳ Claude Code");
        assert_eq!(l("", &"é".repeat(80)).chars().count(), 60);
    }

    #[test]
    fn the_icon_is_drawn_in_every_size() {
        let icons = ksni::Tray::icon_pixmap(&Icon { windows: vec![] });
        assert_eq!(icons.len(), 5);
        for i in icons {
            assert_eq!(i.data.len() as i32, i.width * i.height * 4);
            // Alpha comes first
            assert!(i.data.iter().step_by(4).any(|a| *a == 255));
        }
    }

    #[test]
    fn the_menu_lists_windows() {
        let menu = |titles: &[&str]| -> Vec<String> {
            let windows = titles.iter().zip(1..).map(|(t, id)| ipc::Window::example(id, "", t)).collect();
            let label = |m| if let ksni::MenuItem::Standard(i) = m { i.label } else { "-".into() };
            ksni::Tray::menu(&Icon { windows }).into_iter().map(label).collect()
        };
        assert_eq!(menu(&[]), ["New window"]);
        assert_eq!(menu(&["Bash", "vim", "Bash"]), ["Bash (1)", "vim", "Bash (3)", "-", "New window"]);
    }

    #[test]
    fn only_a_hidden_window_is_moved() {
        assert!(show_script(42, true).contains("w.pid == 42") && show_script(42, true).contains("dsp.focus"));
        assert!(!show_script(42, false).contains("dsp.focus"));
    }
}
