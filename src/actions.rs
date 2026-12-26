//! Commands: everything a key, menu, palette entry or CLI subcommand can do is an `Action`,
//! a name plus JSON arguments, exactly as written in settings.json.

use crate::settings::{Profile, Scheme, arr};
use serde_json::{Map, Value, json};

/// Action name, and the label the palette shows when a command has no name of its own.
pub const ACTIONS: &[(&str, &str)] = &[
    ("addMark", "Add a scroll mark"),
    ("adjustFontSize", "Adjust font size"),
    ("adjustOpacity", "Adjust background opacity"),
    ("clearAllMarks", "Clear all scroll marks"),
    ("clearBuffer", "Clear buffer"),
    ("clearMark", "Clear mark"),
    ("closeOtherPanes", "Close all other panes"),
    ("closeOtherTabs", "Close all other tabs"),
    ("closePane", "Close pane"),
    ("closeTab", "Close tab"),
    ("closeTabsAfter", "Close all tabs after the current tab"),
    ("closeWindow", "Close window"),
    ("commandPalette", "Toggle command palette"),
    ("copy", "Copy text"),
    ("duplicateTab", "Duplicate tab"),
    ("experimental.colorSelection", "Color selection"),
    ("exportBuffer", "Export text"),
    ("find", "Find"),
    ("findMatch", "Find next search match"),
    ("focusPane", "Focus pane"),
    ("identifyWindow", "Identify window"),
    ("markMode", "Toggle mark mode"),
    ("moveFocus", "Move focus"),
    ("movePane", "Move pane"),
    ("moveTab", "Move tab"),
    ("multipleActions", "Run multiple actions"),
    ("newTab", "New tab"),
    ("newWindow", "New window"),
    ("nextTab", "Next tab"),
    ("openAbout", "Open about dialog"),
    ("openNewTabDropdown", "Open new tab dropdown"),
    ("openSettings", "Open settings"),
    ("openTabColorPicker", "Set the tab color..."),
    ("openTabRenamer", "Rename tab"),
    ("openWindowRenamer", "Rename window..."),
    ("paste", "Paste"),
    ("prevTab", "Previous tab"),
    ("quakeMode", "Show or hide the quake window"),
    ("quit", "Quit"),
    ("renameTab", "Rename tab"),
    ("renameWindow", "Rename window"),
    ("resetFontSize", "Reset font size"),
    ("resizePane", "Resize pane"),
    ("restartConnection", "Restart connection"),
    ("restoreLastClosed", "Reopen the last closed pane or tab"),
    ("saveSnippet", "Save snippet..."),
    ("scrollDown", "Scroll down"),
    ("scrollDownPage", "Scroll down one page"),
    ("scrollToBottom", "Scroll to the bottom of history"),
    ("scrollToMark", "Scroll to mark"),
    ("scrollToTop", "Scroll to the top of history"),
    ("scrollUp", "Scroll up"),
    ("scrollUpPage", "Scroll up one page"),
    ("searchWeb", "Search the web for selected text"),
    ("selectAll", "Select all text"),
    ("selectCommand", "Select command"),
    ("selectOutput", "Select command output"),
    ("sendInput", "Send input"),
    ("setColorScheme", "Set color scheme"),
    ("setFocusMode", "Set focus mode"),
    ("setFullScreen", "Set fullscreen"),
    ("setMaximized", "Set maximized"),
    ("setTabColor", "Set tab color"),
    ("showContextMenu", "Show context menu"),
    ("showSuggestions", "Run snippet..."),
    ("splitPane", "Split pane"),
    ("swapPane", "Swap pane"),
    ("switchSelectionEndpoint", "Switch selection endpoint"),
    ("switchToTab", "Switch to tab"),
    ("tabSearch", "Search for tab..."),
    ("toggleAlwaysOnTop", "Toggle always on top"),
    ("toggleBlockSelection", "Toggle block selection"),
    ("toggleBroadcastInput", "Toggle broadcast input to all panes"),
    ("toggleFocusMode", "Toggle focus mode"),
    ("toggleFullscreen", "Toggle fullscreen"),
    ("togglePaneZoom", "Toggle pane zoom"),
    ("toggleReadOnlyMode", "Toggle pane read-only mode"),
    ("toggleShaderEffects", "Toggle terminal visual effects"),
    ("toggleSplitOrientation", "Toggle split orientation"),
    ("unbound", "Unbound"),
    ("wt", "Run a command line in this window"),
];

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Action {
    pub name: String,
    pub args: Map<String, Value>,
}

impl Action {
    pub fn new(name: &str, args: Value) -> Self {
        Action { name: name.into(), args: args.as_object().cloned().unwrap_or_default() }
    }
    pub fn simple(name: &str) -> Self {
        Self::new(name, Value::Null)
    }
    /// `"copy"` or `{ "action": "copy", ... }`.
    pub fn from_json(v: &Value) -> Result<Self, String> {
        let (name, args) = match v {
            Value::String(s) => (s.clone(), Map::new()),
            Value::Object(o) => {
                let mut o = o.clone();
                let n = o.remove("action").and_then(|a| a.as_str().map(String::from)).ok_or("a command is missing \"action\"")?;
                (n, o)
            }
            Value::Null => ("unbound".into(), Map::new()),
            _ => return Err("a command must be a string or an object".into()),
        };
        // Pre-1.0 aliases Windows Terminal still accepts
        let name = match name.as_str() {
            "openSettingsUI" => "openSettings".into(),
            "closeTabs" => "closeOtherTabs".into(),
            _ => name,
        };
        if !ACTIONS.iter().any(|(n, _)| *n == name) {
            return Err(format!("there is no action called \"{name}\""));
        }
        if name == "multipleActions" {
            for a in args.get("actions").and_then(Value::as_array).ok_or("multipleActions needs an \"actions\" list")? {
                Action::from_json(a)?;
            }
        }
        Ok(Action { name, args })
    }
    pub fn to_json(&self) -> Value {
        if self.args.is_empty() {
            return json!(self.name);
        }
        let mut o = Map::new();
        o.insert("action".into(), json!(self.name));
        o.extend(self.args.clone());
        Value::Object(o)
    }
    pub fn str(&self, k: &str) -> Option<&str> {
        self.args.get(k).and_then(Value::as_str)
    }
    pub fn bool(&self, k: &str) -> Option<bool> {
        self.args.get(k).and_then(Value::as_bool)
    }
    pub fn f64(&self, k: &str) -> Option<f64> {
        self.args.get(k).and_then(Value::as_f64)
    }
    pub fn label(&self) -> String {
        let base = ACTIONS.iter().find(|(n, _)| *n == self.name).map_or(self.name.as_str(), |(_, l)| l);
        let s = |k| self.str(k).unwrap_or("");
        match self.name.as_str() {
            "openSettings" => {
                return match self.str("target") {
                    Some("defaultsFile") => "Open default settings file (JSON)",
                    Some("settingsFile") | None => "Open settings file (JSON)",
                    Some("allFiles") => "Open all settings files (JSON)",
                    Some("directory") => "Open settings folder",
                    _ => "Open settings",
                }
                .into();
            }
            "adjustFontSize" => {
                return if self.f64("delta").unwrap_or(1.0) < 0.0 { "Decrease font size" } else { "Increase font size" }.into();
            }
            "adjustOpacity" if self.bool("relative") != Some(false) => {
                let n = self.f64("opacity").unwrap_or(0.0);
                return if n < 0.0 {
                    format!("Decrease background opacity by {}%", -n)
                } else {
                    format!("Increase background opacity by {n}%")
                };
            }
            "adjustOpacity" => return format!("Set background opacity to {}%", self.f64("opacity").unwrap_or(100.0)),
            "switchToTab" => {
                let i = self.f64("index").unwrap_or(0.0);
                return if i > 1e6 { "Switch to the last tab".into() } else { format!("Switch to tab {}", i + 1.0) };
            }
            "movePane" if self.f64("index").unwrap_or(0.0) > 1e6 => return "Move pane to new tab".into(),
            "splitPane" if s("type") == "snippets" => return "Open snippets pane".into(),
            "splitPane" if s("splitMode") == "duplicate" => {
                return match s("split") {
                    "auto" | "" => "Duplicate pane".into(),
                    d => format!("Split pane {d}"),
                };
            }
            "moveFocus" => {
                return match s("direction") {
                    "previous" => "Move focus to the last used pane".into(),
                    "nextInOrder" => "Move focus to the next pane in order".into(),
                    "previousInOrder" => "Move focus to the previous pane in order".into(),
                    d => format!("Move focus {d}"),
                };
            }
            "moveTab" if s("window") == "new" => return "Move tab to a new window".into(),
            "moveTab" if !s("window").is_empty() => return format!("Move tab to window {}", s("window")),
            "resizePane" | "swapPane" | "moveTab" => return format!("{base} {}", s("direction")),
            "findMatch" if s("direction") == "prev" => return "Find previous search match".into(),
            "copy" if self.args.len() == 1 && self.bool("singleLine").is_some() => {
                return if self.bool("singleLine") == Some(true) { "Copy text as a single line" } else { "Copy text" }.into();
            }
            "commandPalette" if s("launchMode") == "commandLine" => return "Toggle command palette in command line mode".into(),
            "selectCommand" | "selectOutput" | "scrollToMark" if !s("direction").is_empty() => {
                return format!("{base}: {}", if s("direction").starts_with("prev") { "previous" } else { s("direction") });
            }
            _ => {}
        }
        let detail: Vec<String> = self
            .args
            .iter()
            .map(|(k, v)| match v {
                Value::String(s) => format!("{k}: {}", s.escape_debug()),
                v => format!("{k}: {v}"),
            })
            .collect();
        if detail.is_empty() { base.into() } else { format!("{base}, {}", detail.join(", ")) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub mods: Mods,
    pub key: String,
}

/// One spelling for each key, whatever settings.json or the keyboard calls it.
pub fn canonical_key(k: &str) -> String {
    let k = k.to_lowercase();
    match k.as_str() {
        "=" | "+" => "plus",
        "-" | "_" => "minus",
        "<" | "comma" => ",",
        ">" | "period" => ".",
        "?" => "/",
        ":" => ";",
        "\"" => "'",
        "{" => "[",
        "}" => "]",
        "|" => "\\",
        "~" => "`",
        " " | "spacebar" => "space",
        "esc" => "escape",
        "return" => "enter",
        "back" => "backspace",
        "del" => "delete",
        "ins" => "insert",
        "pageup" => "pgup",
        "pagedown" => "pgdn",
        "app" | "contextmenu" => "menu",
        "numpad0" | "numpad1" | "numpad2" | "numpad3" | "numpad4" | "numpad5" | "numpad6" | "numpad7" | "numpad8" | "numpad9" => {
            return format!("numpad_{}", &k[6..]);
        }
        "numpad_add" => "numpad_plus",
        "numpad_subtract" => "numpad_minus",
        _ => return k,
    }
    .into()
}

impl Chord {
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut mods = Mods::default();
        let mut key = None;
        let text = s.trim();
        // "ctrl++" means ctrl and the plus key
        let (body, plus) = match text.strip_suffix('+') {
            Some("") => (None, true),
            Some(b) if b.ends_with('+') => (b.strip_suffix('+'), true),
            _ => (Some(text), false),
        };
        for part in body.into_iter().flat_map(|b| b.split('+')).map(str::trim) {
            match part.to_lowercase().as_str() {
                "ctrl" => mods.ctrl = true,
                "alt" => mods.alt = true,
                "shift" => mods.shift = true,
                "win" | "super" => mods.win = true,
                "" => return Err(format!("\"{s}\" doesn't name a key")),
                _ if key.is_some() || plus => return Err(format!("\"{s}\" names more than one key")),
                k => key = Some(canonical_key(k)),
            }
        }
        if plus {
            key = Some("plus".into());
        }
        let key = key.ok_or_else(|| format!("\"{s}\" doesn't name a key"))?;
        let named = [
            "plus",
            "minus",
            "space",
            "escape",
            "enter",
            "backspace",
            "delete",
            "insert",
            "pgup",
            "pgdn",
            "home",
            "end",
            "up",
            "down",
            "left",
            "right",
            "tab",
            "menu",
            "numpad_plus",
            "numpad_minus",
            "numpad_multiply",
            "numpad_divide",
            "numpad_decimal",
            "numpad_enter",
        ];
        let fkey = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n));
        let pad = key.strip_prefix("numpad_").is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
        if key.chars().count() != 1 && !fkey && !pad && !named.contains(&key.as_str()) {
            return Err(format!("\"{s}\": unknown key \"{key}\""));
        }
        Ok(Chord { mods, key })
    }
    pub fn display(&self) -> String {
        let mut v = vec![];
        for (on, n) in [(self.mods.win, "Super"), (self.mods.ctrl, "Ctrl"), (self.mods.alt, "Alt"), (self.mods.shift, "Shift")] {
            if on {
                v.push(n.to_string());
            }
        }
        v.push(match self.key.as_str() {
            "plus" => "+".into(),
            "minus" => "-".into(),
            k if k.chars().count() == 1 => k.to_uppercase(),
            k => k[..1].to_uppercase() + &k[1..],
        });
        v.join("+")
    }
    /// The settings.json spelling.
    pub fn to_setting(&self) -> String {
        let mut s = String::new();
        for (on, n) in [(self.mods.win, "win+"), (self.mods.ctrl, "ctrl+"), (self.mods.alt, "alt+"), (self.mods.shift, "shift+")] {
            if on {
                s += n;
            }
        }
        s + &self.key
    }
}

#[derive(Clone, Debug)]
pub enum Body {
    Run(Action),
    Menu(Vec<Command>),
}

#[derive(Clone, Debug)]
pub struct Command {
    pub id: String,
    pub name: String,
    pub description: String,
    pub body: Body,
}

#[derive(Clone, Default)]
pub struct ActionMap {
    pub commands: Vec<Command>,
    /// Later entries win; `None` means explicitly unbound.
    pub bindings: Vec<(Chord, Option<Command>)>,
}

impl ActionMap {
    pub fn lookup(&self, mods: Mods, keys: &[String]) -> Option<&Command> {
        self.bindings.iter().rev().find(|(c, _)| c.mods == mods && keys.contains(&c.key)).and_then(|(_, c)| c.as_ref())
    }
    pub fn chords_for(&self, id: &str) -> Vec<&Chord> {
        let live =
            |c: &Chord| self.bindings.iter().rev().find(|(o, _)| o == c).and_then(|(_, cmd)| cmd.as_ref()).is_some_and(|cmd| cmd.id == id);
        let mut out: Vec<&Chord> = vec![];
        for (c, _) in &self.bindings {
            if live(c) && !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }
    pub fn chord_text(&self, action: &Action) -> String {
        self.commands
            .iter()
            .filter(|c| matches!(&c.body, Body::Run(a) if a == action))
            .find_map(|c| self.chords_for(&c.id).first().map(|c| c.display()))
            .unwrap_or_default()
    }
}

fn keys_of(v: &Value) -> Vec<&str> {
    match v.get("keys") {
        Some(Value::String(s)) => vec![s],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    }
}

fn subst(v: &Value, vars: &[(&str, &str)]) -> Value {
    match v {
        Value::String(s) => Value::String(vars.iter().fold(s.clone(), |s, (k, r)| s.replace(k, r))),
        Value::Array(a) => a.iter().map(|x| subst(x, vars)).collect(),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), subst(x, vars))).collect()),
        v => v.clone(),
    }
}

fn expand_iter(v: &Value, profiles: &[Profile], schemes: &[Scheme]) -> Vec<Value> {
    let mut body = v.clone();
    let iter = body.as_object_mut().and_then(|o| o.remove("iterateOn"));
    match iter.as_ref().and_then(Value::as_str) {
        Some("profiles") => profiles
            .iter()
            .filter(|p| !p.hidden)
            .map(|p| {
                subst(
                    &body,
                    &[("${profile.name}", &p.name), ("${profile.guid}", &p.guid), ("${profile.icon}", p.icon.as_deref().unwrap_or(""))],
                )
            })
            .collect(),
        Some("schemes") => schemes.iter().map(|s| subst(&body, &[("${scheme.name}", &s.name)])).collect(),
        _ => vec![body],
    }
}

fn parse_command(v: &Value, profiles: &[Profile], schemes: &[Scheme]) -> Result<Command, String> {
    let name = match v.get("name") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let body = if let Some(subs) = v.get("commands").and_then(Value::as_array) {
        let mut list = vec![];
        for s in subs {
            for e in expand_iter(s, profiles, schemes) {
                list.push(parse_command(&e, profiles, schemes)?);
            }
        }
        Body::Menu(list)
    } else {
        Body::Run(Action::from_json(v.get("command").ok_or("an action is missing \"command\"")?)?)
    };
    let name = if name.is_empty() { if let Body::Run(a) = &body { a.label() } else { "Unnamed menu".into() } } else { name };
    let id = v.get("id").and_then(Value::as_str).map(String::from).unwrap_or_else(|| match &body {
        Body::Run(a) => format!("User.{}", a.to_json()),
        Body::Menu(_) => format!("User.menu.{name}"),
    });
    let description = v.get("description").and_then(Value::as_str).unwrap_or("").into();
    Ok(Command { id, name, description, body })
}

pub fn build(defaults: &Value, user: &Value, profiles: &[Profile], schemes: &[Scheme], warnings: &mut Vec<String>) -> ActionMap {
    let mut m = ActionMap::default();
    for layer in [defaults, user] {
        // `actions` entries may carry their own keys, and old files put whole commands in `keybindings`.
        for v in arr(layer, "actions").chain(arr(layer, "keybindings")) {
            let is_ref = v.get("command").is_none() && v.get("commands").is_none();
            let cmd = if is_ref || v.get("command") == Some(&Value::Null) {
                None
            } else {
                let mut parsed = vec![];
                for e in expand_iter(v, profiles, schemes) {
                    match parse_command(&e, profiles, schemes) {
                        Ok(c) => parsed.push(c),
                        Err(e) => warnings.push(format!("Actions: {e}")),
                    }
                }
                if parsed.is_empty() {
                    continue;
                }
                for c in &parsed {
                    if matches!(&c.body, Body::Run(a) if a.name == "unbound") {
                        continue;
                    }
                    match m.commands.iter_mut().find(|o| o.id == c.id) {
                        Some(o) => *o = c.clone(),
                        None => m.commands.push(c.clone()),
                    }
                }
                parsed.into_iter().next()
            };
            let cmd = match (cmd, v.get("id").and_then(Value::as_str)) {
                (None, Some(id)) if is_ref => {
                    let found = m.commands.iter().find(|c| c.id == id).cloned();
                    if found.is_none() && !id.is_empty() {
                        warnings.push(format!("Key bindings: there is no action with id \"{id}\""));
                        continue;
                    }
                    found
                }
                (c, _) => c.filter(|c| !matches!(&c.body, Body::Run(a) if a.name == "unbound")),
            };
            for k in keys_of(v) {
                match Chord::parse(k) {
                    Ok(c) => m.bindings.push((c, cmd.clone())),
                    Err(e) => warnings.push(format!("Key bindings: {e}")),
                }
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn load(t: &str) -> Settings {
        Settings::from_text("/x".into(), t.into())
    }
    fn find(s: &Settings, k: &str) -> Option<Action> {
        let c = Chord::parse(k).unwrap();
        match &s.actions.lookup(c.mods, &[c.key])?.body {
            Body::Run(a) => Some(a.clone()),
            Body::Menu(_) => None,
        }
    }

    #[test]
    fn chords() {
        let c = Chord::parse("Ctrl+Shift+P").unwrap();
        assert!(c.mods.ctrl && c.mods.shift && !c.mods.alt && c.key == "p");
        for (a, b) in [("ctrl+=", "ctrl+plus"), ("ctrl++", "ctrl+plus"), ("ctrl+-", "ctrl+minus"), ("ctrl+pagedown", "ctrl+pgdn")] {
            assert_eq!(Chord::parse(a), Chord::parse(b), "{a}");
        }
        for bad in ["ctrl", "ctrl+a+b", "ctrl+wat", ""] {
            assert!(Chord::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Chord::parse("alt+shift+plus").unwrap().display(), "Alt+Shift++");
    }

    #[test]
    fn user_bindings_override_and_unbind() {
        let s = load(
            r#"{ "actions": [ { "command": { "action": "sendInput", "input": "hi" }, "id": "User.hi", "keys": "ctrl+shift+t" }, { "command": "find", "keys": ["ctrl+f"] } ],
                 "keybindings": [ { "id": null, "keys": "ctrl+shift+p" }, { "command": "unbound", "keys": "ctrl+shift+n" }, { "id": "Terminal.PasteFromClipboard", "keys": "ctrl+v" } ] }"#,
        );
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
        assert_eq!(find(&s, "ctrl+shift+t").unwrap().name, "sendInput");
        assert_eq!(find(&s, "ctrl+f").unwrap().name, "find");
        assert_eq!(find(&s, "ctrl+v").unwrap().name, "paste");
        assert!(find(&s, "ctrl+shift+p").is_none());
        assert!(find(&s, "ctrl+shift+n").is_none());
        assert_eq!(find(&s, "ctrl+shift+f").unwrap().name, "find");
    }

    #[test]
    fn bad_actions_warn() {
        let s = load(
            r#"{ "actions": [ { "command": "flyToMoon", "keys": "ctrl+q" }, { "command": "find", "keys": "ctrl+bogus" } ], "keybindings": [ { "id": "Nope", "keys": "ctrl+w" } ] }"#,
        );
        assert_eq!(s.warnings.len(), 3, "{:?}", s.warnings);
    }

    #[test]
    fn menus_iterate_profiles_and_schemes() {
        let s = load(r#"{ "profiles": { "list": [ { "name": "A" }, { "name": "B" }, { "name": "H", "hidden": true } ] } }"#);
        let menu = |id: &str| match &s.actions.commands.iter().find(|c| c.id == id).unwrap().body {
            Body::Menu(m) => m.clone(),
            _ => panic!(),
        };
        let tabs = menu("Terminal.NewTabWithProfile");
        assert_eq!(tabs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(menu("Terminal.SelectColorScheme").len(), s.schemes.len());
        assert!(matches!(&menu("Terminal.SplitPaneWithProfile")[1].body, Body::Menu(m) if m.len() == 3));
    }

    #[test]
    fn every_default_action_has_a_label() {
        let s = load("{}");
        assert!(s.actions.commands.len() > 80);
        assert!(s.actions.commands.iter().all(|c| !c.name.is_empty()));
        assert_eq!(s.actions.chord_text(&Action::simple("find")), "Ctrl+Shift+F");
    }

    #[test]
    fn default_chords_survive_a_round_trip() {
        let s = crate::settings::Settings::from_text("/x".into(), "{}".into());
        for (c, _) in &s.actions.bindings {
            assert_eq!(&Chord::parse(&c.to_setting()).unwrap(), c);
        }
        for bad in ["ctrl+a+", "a++", "ctrl+a+b", "ctrl+", "", "ctrl+f25", "ctrl+f0"] {
            assert!(Chord::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(Chord::parse("ctrl++").unwrap().key, "plus");
        assert_eq!(Chord::parse("+").unwrap().key, "plus");
    }
}
