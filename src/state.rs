//! Machine-written state (not settings): remembered profiles, and the last window's tabs and text.

use crate::place::{Monitor, Place};
use crate::session::Saved;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::File;
use std::io::{Result, Write};
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub generated_profiles: Vec<String>,
    windows: Vec<Window>,
    /// The only window, as remembered by version 0.2.
    #[serde(skip_serializing)]
    layout: Option<Value>,
    pub recent_commands: Vec<String>,
    /// How wide the list of pages in the settings tab was last made.
    pub settings_sidebar: Option<f32>,
}

/// A window to open again.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Window {
    pub id: String,
    pub name: String,
    pub layout: Value,
    /// Where it was, if that is known.
    pub workspace: Option<String>,
    pub monitor: Option<Monitor>,
    /// The file with the text of the panes in `layout`, in the order they appear there.
    text: Option<String>,
    /// When it was closed, in milliseconds. Windows that were killed never get to say.
    closed: Option<u64>,
}

impl Window {
    pub fn new(id: String, name: String, layout: Value, place: Option<Place>) -> Self {
        let (workspace, monitor) = place.map(|p| (p.workspace, p.monitor)).unzip();
        Window { id, name, layout, workspace, monitor: monitor.flatten(), text: None, closed: None }
    }
    pub fn place(&self) -> Option<Place> {
        Some(Place { workspace: self.workspace.clone()?, monitor: self.monitor.clone() })
    }
}

/// Windows closed this close to the last one count as closed together, as when logging out.
const TOGETHER: u64 = 10_000;

/// Raise this when `Saved` changes, so that older files are ignored rather than misread.
pub const FORMAT: &str = "sashlight text 1\n";
/// The same format from before the program was renamed. Drop it when raising `FORMAT`.
const OLD_FORMAT: &str = "casement text 1\n";

fn dir() -> PathBuf {
    crate::settings::state_dir()
}

fn load_from(dir: &Path) -> State {
    let mut s: State = std::fs::read_to_string(dir.join("state.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if let Some(layout) = s.layout.take().filter(|_| s.windows.is_empty()) {
        s.windows.push(Window { id: new_id(), layout, ..Default::default() });
    }
    s
}

pub fn load() -> State {
    load_from(&dir())
}

/// Change the state, and delete text that it no longer refers to.
fn update_in<R>(dir: &Path, f: impl FnOnce(&mut State) -> Result<R>) -> Result<R> {
    std::fs::create_dir_all(dir)?;
    let _lock = lock(dir)?;
    let mut st = load_from(dir);
    let r = f(&mut st)?;
    crate::settings::write_atomic(&dir.join("state.json"), &serde_json::to_string_pretty(&st)?)?;
    clean(dir, &st);
    Ok(r)
}

pub fn update(f: impl FnOnce(&mut State)) {
    let r = update_in(&dir(), |s| {
        f(s);
        Ok(())
    });
    if let Err(e) = r {
        eprintln!("sashlight: could not update {}: {e}", dir().join("state.json").display());
    }
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Remember a window by its `id`, and the text of its panes when `text` is given.
pub fn save_window(w: Window, text: Option<Vec<Saved>>, closing: bool) {
    if let Err(e) = save_window_in(&dir(), w, text, closing.then(now)) {
        eprintln!("sashlight: could not save the window: {e}");
    }
}

fn save_window_in(dir: &Path, mut w: Window, text: Option<Vec<Saved>>, closed: Option<u64>) -> Result<()> {
    let data = text.map(|t| postcard::to_extend(&t, FORMAT.as_bytes().to_vec())).transpose().map_err(std::io::Error::other)?;
    w.text = None;
    update_in(dir, |st| {
        if let Some(data) = data {
            // A new name each time: until state.json refers to it, the old pair stays valid
            let name = format!("text-{}.bin", new_id());
            use std::os::unix::fs::OpenOptionsExt;
            // Terminals show secrets now and then
            let mut f = File::options().write(true).create_new(true).mode(0o600).open(dir.join(&name))?;
            f.write_all(&data).inspect_err(|_| drop(std::fs::remove_file(dir.join(&name))))?;
            w.text = Some(name);
        }
        w.closed = closed;
        if w.workspace.is_none()
            && let Some(old) = st.windows.iter().find(|o| o.id == w.id)
        {
            (w.workspace, w.monitor) = (old.workspace.clone(), old.monitor.clone());
        }
        // This window outlived those closed a while ago, so they were closed for good
        let recent = now().saturating_sub(TOGETHER);
        st.windows.retain(|o| o.id != w.id && o.closed.is_none_or(|c| c >= recent));
        st.windows.push(w);
        Ok(())
    })
}

/// The windows that were open last time, the last one closed first. The rest are forgotten.
pub fn reopen() -> Vec<Window> {
    reopen_in(&dir()).unwrap_or_else(|e| {
        eprintln!("sashlight: could not restore the last windows: {e}");
        vec![]
    })
}

fn reopen_in(dir: &Path) -> Result<Vec<Window>> {
    if load_from(dir).windows.is_empty() {
        return Ok(vec![]);
    }
    update_in(dir, |st| {
        let end = st.windows.iter().filter_map(|w| w.closed).max().unwrap_or(0);
        st.windows.retain(|w| w.closed.is_none_or(|c| c + TOGETHER >= end) && w.layout["tabs"].as_array().is_some_and(|t| !t.is_empty()));
        st.windows.sort_by_key(|w| std::cmp::Reverse(w.closed));
        // Until they are open again, they are as good as killed
        st.windows.iter_mut().for_each(|w| w.closed = None);
        Ok(st.windows.clone())
    })
}

pub fn window(id: &str) -> Option<Window> {
    load().windows.into_iter().find(|w| w.id == id)
}

/// Keeps windows from saving at the same time, until dropped.
fn lock(dir: &Path) -> Result<File> {
    let f = File::options().write(true).create(true).truncate(false).open(dir.join("state.lock"))?;
    f.lock()?;
    Ok(f)
}

fn clean(dir: &Path, st: &State) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        if let Some(n) = name.to_str().filter(|n| !st.windows.iter().any(|w| w.text.as_deref() == Some(n)))
            && n.strip_prefix("text-").and_then(|n| n.strip_suffix(".bin")).is_some_and(|n| uuid::Uuid::try_parse(n).is_ok())
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

pub fn load_text(w: &Window) -> Vec<Saved> {
    load_text_from(&dir(), w)
}

fn load_text_from(dir: &Path, w: &Window) -> Vec<Saved> {
    let Some(data) = w.text.as_ref().and_then(|n| std::fs::read(dir.join(n)).ok()) else { return vec![] };
    let data = data.strip_prefix(FORMAT.as_bytes()).or_else(|| data.strip_prefix(OLD_FORMAT.as_bytes()));
    data.and_then(|d| postcard::from_bytes(d).ok()).unwrap_or_default()
}

/// Forget what the settings no longer ask to be kept.
pub fn forget(windows: bool, text: bool) {
    let st = load();
    if windows && !st.windows.is_empty() {
        update(|s| s.windows.clear());
    } else if text && st.windows.iter().any(|w| w.text.is_some()) {
        update(|s| s.windows.iter_mut().for_each(|w| w.text = None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn files(d: &Path) -> Vec<PathBuf> {
        let all = std::fs::read_dir(d).unwrap().flatten().map(|e| e.path());
        all.filter(|p| p.extension().is_some_and(|e| e == "bin")).collect()
    }
    fn win(id: &str, tabs: usize) -> Window {
        Window { id: id.into(), layout: json!({ "tabs": vec![0; tabs] }), ..Default::default() }
    }

    #[test]
    fn text_and_layout_stay_together() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        update_in(d, |s| {
            s.recent_commands.push("x".into());
            s.settings_sidebar = Some(312.0);
            Ok(())
        })
        .unwrap();
        std::fs::write(d.join("text-notes.bin"), "not ours").unwrap();
        // Several windows saving at once
        std::thread::scope(|s| {
            for i in 0..8 {
                s.spawn(move || (1..10).for_each(|j| save_window_in(d, win(&i.to_string(), j), Some(vec![]), None).unwrap()));
            }
        });
        let st = load_from(d);
        assert_eq!(st.recent_commands, ["x"]);
        assert_eq!(st.settings_sidebar, Some(312.0));
        assert_eq!((st.windows.len(), files(d).len()), (8, 9));
        assert!(st.windows.iter().all(|w| w.layout == win("", 9).layout));
        let w = &st.windows[0];
        let ours = d.join(w.text.as_ref().unwrap());
        assert_eq!(std::fs::metadata(&ours).unwrap().permissions().mode() & 0o777, 0o600);
        // Damaged or foreign files are ignored
        for bad in ["", "sashlight text 0\n\x01", "sashlight text 1\n\x05\x05"] {
            std::fs::write(&ours, bad).unwrap();
            assert!(load_text_from(d, w).is_empty());
        }
        save_window_in(d, w.clone(), None, None).unwrap();
        assert!(!ours.exists() && files(d).len() == 8);
        update_in(d, |s| {
            s.windows.clear();
            Ok(())
        })
        .unwrap();
        assert_eq!(files(d), [d.join("text-notes.bin")]);
    }

    #[test]
    fn windows_that_were_open_together_come_back() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let ids = |v: Vec<Window>| v.into_iter().map(|w| w.id).collect::<Vec<_>>();
        assert!(reopen_in(d).unwrap().is_empty() && !d.join("state.json").exists());
        let t = now();
        // Closed by hand, then a logout, with one window killed and one left empty
        for (id, tabs, closed) in [
            ("killed", 1, None),
            ("early", 1, Some(t - 9_000)),
            ("a", 2, Some(t + 4_000)),
            ("empty", 0, Some(t + 5_000)),
            ("b", 1, Some(t + 6_000)),
        ] {
            save_window_in(d, win(id, tabs), Some(vec![]), closed).unwrap();
        }
        assert_eq!(ids(reopen_in(d).unwrap()), ["b", "a", "killed"]);
        assert_eq!(files(d).len(), 3);
        // Going down before they have all opened loses nothing
        assert_eq!(reopen_in(d).unwrap().len(), 3);
        // A window closed while others stay is dropped by their next save
        save_window_in(d, win("a", 2), None, Some(t - 60_000)).unwrap();
        save_window_in(d, win("b", 1), None, None).unwrap();
        assert_eq!(ids(load_from(d).windows), ["killed", "b"]);
        // When the last window was emptied, older ones stay closed
        let tmp = tempfile::tempdir().unwrap();
        save_window_in(tmp.path(), win("a", 1), None, Some(t - 5_000)).unwrap();
        save_window_in(tmp.path(), win("b", 0), None, Some(t + 60_000)).unwrap();
        assert!(reopen_in(tmp.path()).unwrap().is_empty());
    }

    #[test]
    fn a_workspace_is_kept_until_another_is_known() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        for (now, kept) in [(None, None), (Some("3"), Some("3")), (None, Some("3")), (Some("name:web"), Some("name:web"))] {
            let place =
                |w: Option<&str>| w.map(|w| Place { workspace: w.into(), monitor: serde_json::from_value(json!({ "name": w })).ok() });
            save_window_in(d, Window::new("a".into(), String::new(), json!({ "tabs": [0] }), place(now)), None, None).unwrap();
            assert_eq!(load_from(d).windows[0].place(), place(kept));
        }
    }

    #[test]
    fn the_window_from_an_older_version_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("state.json"), r#"{ "layout": { "tabs": [1] }, "recentCommands": ["x"] }"#).unwrap();
        let w = reopen_in(tmp.path()).unwrap();
        assert_eq!((w.len(), &w[0].layout), (1, &json!({ "tabs": [1] })));
        assert_eq!(load_from(tmp.path()).windows[0].id, w[0].id);
    }
}
