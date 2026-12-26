//! The settings model: `defaults.json` < `profiles.defaults` < each profile, all kept as raw JSON
//! so the settings UI can tell "set here" from "inherited", then resolved into typed structs.

use crate::actions::{self, Action, ActionMap, Body, Chord};
use alacritty_terminal::vte::ansi::Rgb;
use jsonc_parser::cst::{CstArray, CstInputValue, CstObject, CstRootNode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

pub const DEFAULTS_JSON: &str = include_str!("../assets/defaults.json");

/// `#rgb`, `#rrggbb` or `#rrggbbaa`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color(pub u8, pub u8, pub u8, pub u8);

impl Color {
    pub fn parse(s: &str) -> Option<Self> {
        let h = s.trim().strip_prefix('#')?;
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let long: String = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect() } else { h.into() };
        if long.len() != 6 && long.len() != 8 {
            return None;
        }
        let v = |i: usize| u8::from_str_radix(&long[i..i + 2], 16).ok();
        Some(Color(v(0)?, v(2)?, v(4)?, if long.len() == 8 { v(6)? } else { 255 }))
    }
    pub fn hex(self) -> String {
        if self.3 == 255 {
            format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.0, self.1, self.2, self.3)
        }
    }
    pub fn rgb(self) -> Rgb {
        Rgb { r: self.0, g: self.1, b: self.2 }
    }
    pub fn egui(self) -> eframe::egui::Color32 {
        eframe::egui::Color32::from_rgba_unmultiplied(self.0, self.1, self.2, self.3)
    }
    pub fn is_dark(self) -> bool {
        (self.0 as u32 * 299 + self.1 as u32 * 587 + self.2 as u32 * 114) < 128_000
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Color::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("\"{s}\" is not a color like #RRGGBB")))
    }
}

macro_rules! enum_default {
    ($name:ident { $first:ident = $fs:literal, $($variant:ident = $s:literal $(| $alias:literal)*),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Default)]
        pub enum $name { #[default] #[serde(rename = $fs)] $first, $( #[serde(rename = $s $(, alias = $alias)*)] $variant ),* }
    };
}

enum_default!(LaunchMode { Default = "default", Maximized = "maximized", Fullscreen = "fullscreen", Focus = "focus", MaximizedFocus = "maximizedFocus" });
enum_default!(FirstWindow { DefaultProfile = "defaultProfile", Persisted = "persistedWindowLayout" | "persistedLayout", PersistedContent = "persistedLayoutAndContent" });
enum_default!(Windowing { UseNew = "useNew", AnyExisting = "useAnyExisting", Existing = "useExisting" });
enum_default!(TabPosition { AfterLast = "afterLastTab", AfterCurrent = "afterCurrentTab" });
enum_default!(TabSwitcher { InOrder = "inOrder", Mru = "mru", Disabled = "disabled" });
enum_default!(TabWidth { Equal = "equal", TitleLength = "titleLength", Compact = "compact" });
enum_default!(WindowButtons { Automatic = "automatic", Always = "always", Never = "never" });
enum_default!(CursorShape { Bar = "bar", Vintage = "vintage", Underscore = "underscore", DoubleUnderscore = "doubleUnderscore", FilledBox = "filledBox", EmptyBox = "emptyBox" });
enum_default!(ScrollbarState { Visible = "visible", Hidden = "hidden", Always = "always" });
enum_default!(CloseOnExit { Automatic = "automatic", Graceful = "graceful", Always = "always", Never = "never" });
enum_default!(IntenseText { Bright = "bright", Bold = "bold", All = "all", None = "none" });
enum_default!(AdjustColors { Never = "never", Indexed = "indexed", Always = "always", Automatic = "automatic" });
enum_default!(Stretch { UniformToFill = "uniformToFill", None = "none", Fill = "fill", Uniform = "uniform" });
enum_default!(CloseButton { Always = "always", Hover = "hover", Never = "never", ActiveOnly = "activeOnly" });

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Globals {
    pub default_profile: String,
    pub startup_actions: String,
    pub launch_mode: LaunchMode,
    pub initial_cols: usize,
    pub initial_rows: usize,
    pub initial_position: String,
    pub first_window_preference: FirstWindow,
    pub windowing_behavior: Windowing,
    pub new_tab_position: TabPosition,
    pub copy_on_select: bool,
    pub copy_formatting: Value,
    pub trim_block_selection: bool,
    pub trim_paste: bool,
    pub word_delimiters: String,
    #[serde(alias = "useTabSwitcher")]
    pub tab_switcher_mode: TabSwitcher,
    pub focus_follow_mouse: bool,
    pub scroll_to_zoom: bool,
    pub scroll_to_change_opacity: bool,
    #[serde(rename = "experimental.detectURLs")]
    pub detect_urls: bool,
    pub search_web_default_query_url: String,
    #[serde(rename = "warning.confirmCloseAllTabs")]
    pub confirm_close_all_tabs: bool,
    #[serde(rename = "warning.largePaste")]
    pub large_paste_warning: bool,
    #[serde(rename = "warning.multiLinePaste")]
    pub multi_line_paste_warning: Value,
    pub theme: Value,
    pub always_show_tabs: bool,
    pub show_tabs_in_titlebar: bool,
    pub show_terminal_title_in_titlebar: bool,
    pub window_buttons: WindowButtons,
    pub tab_width_mode: TabWidth,
    pub always_on_top: bool,
    pub auto_hide_window: bool,
    pub minimize_to_notification_area: bool,
    pub always_show_notification_icon: bool,
    pub disable_animations: bool,
    pub disabled_profile_sources: Vec<String>,
    pub new_tab_menu: Vec<Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Font {
    pub face: String,
    pub size: f32,
    pub weight: Value,
    pub cell_height: Option<Value>,
    pub cell_width: Option<Value>,
    pub features: BTreeMap<String, u32>,
    pub builtin_glyphs: bool,
}

impl Default for Font {
    fn default() -> Self {
        Font {
            face: "monospace".into(),
            size: 12.0,
            weight: Value::Null,
            cell_height: None,
            cell_width: None,
            features: BTreeMap::new(),
            builtin_glyphs: true,
        }
    }
}

impl Font {
    pub fn weight_number(&self) -> u16 {
        match &self.weight {
            Value::Number(n) => n.as_u64().unwrap_or(400).clamp(100, 990) as u16,
            Value::String(s) => match s.as_str() {
                "thin" => 100,
                "extra-light" => 200,
                "light" => 300,
                "semi-light" => 350,
                "medium" => 500,
                "semi-bold" => 600,
                "bold" => 700,
                "extra-bold" => 800,
                "black" => 900,
                "extra-black" => 950,
                _ => 400,
            },
            _ => 400,
        }
    }
}

/// Appearance keys that `unfocusedAppearance` may override live on the profile itself.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    pub name: String,
    pub guid: String,
    pub source: Option<String>,
    pub icon: Option<String>,
    pub hidden: bool,
    pub commandline: Option<String>,
    pub starting_directory: Option<String>,
    pub tab_title: Option<String>,
    pub tab_color: Option<Color>,
    pub suppress_application_title: bool,
    pub environment: BTreeMap<String, String>,
    pub font: Font,
    pub color_scheme: Value,
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    pub selection_background: Option<Color>,
    pub cursor_color: Option<Color>,
    pub intense_text_style: IntenseText,
    pub adjust_indistinguishable_colors: AdjustColors,
    pub cursor_shape: CursorShape,
    pub cursor_height: u32,
    pub padding: Value,
    pub scrollbar_state: ScrollbarState,
    pub opacity: f32,
    pub use_acrylic: bool,
    pub background_image: Option<String>,
    pub background_image_opacity: f32,
    pub background_image_stretch_mode: Stretch,
    pub background_image_alignment: String,
    pub history_size: i64,
    pub snap_on_input: bool,
    pub close_on_exit: CloseOnExit,
    pub bell_style: Value,
    pub show_marks_on_scrollbar: bool,
    pub auto_mark_prompts: bool,
    #[serde(rename = "experimental.rightClickContextMenu")]
    pub right_click_context_menu: bool,
    #[serde(rename = "experimental.retroTerminalEffect")]
    pub retro_terminal_effect: bool,
    pub unfocused_appearance: Option<Value>,
    /// The merged JSON this was resolved from.
    #[serde(skip)]
    pub raw: Value,
    /// What was asked for when this pane was opened, kept across settings reloads.
    #[serde(skip)]
    pub launch: Map<String, Value>,
}

impl Profile {
    /// Padding as left, top, right, bottom.
    pub fn padding_ltrb(&self) -> [f32; 4] {
        let v: Vec<f32> = match &self.padding {
            Value::Number(n) => vec![n.as_f64().unwrap_or(8.0) as f32],
            Value::String(s) => s.split(',').filter_map(|p| p.trim().parse().ok()).filter(|x: &f32| x.is_finite()).collect(),
            _ => vec![],
        };
        let p = match v[..] {
            [a] => [a; 4],
            [h, w] => [h, w, h, w],
            [l, t, r, b] => [l, t, r, b],
            _ => [8.0; 4],
        };
        p.map(|x| x.clamp(0.0, 400.0))
    }
    pub fn bell(&self, kind: &str) -> bool {
        match &self.bell_style {
            Value::String(s) => s == "all" || s == kind,
            Value::Array(a) => a.iter().any(|v| v == kind || v == "all"),
            Value::Bool(b) => *b,
            _ => kind == "audible",
        }
    }
    pub fn scheme_name(&self, dark: bool) -> String {
        match &self.color_scheme {
            Value::String(s) => s.clone(),
            Value::Object(o) => o.get(if dark { "dark" } else { "light" }).and_then(Value::as_str).unwrap_or("Campbell").into(),
            _ => "Campbell".into(),
        }
    }
    /// This profile as it should look when its pane isn't focused.
    pub fn unfocused(&self) -> Option<Profile> {
        let over = self.unfocused_appearance.as_ref()?;
        let mut raw = self.raw.clone();
        raw.as_object_mut()?.remove("unfocusedAppearance");
        merge(&mut raw, over);
        Some(resolve_profile(raw, &mut vec![]))
    }
}

pub const SCHEME_COLORS: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "purple",
    "cyan",
    "white",
    "brightBlack",
    "brightRed",
    "brightGreen",
    "brightYellow",
    "brightBlue",
    "brightPurple",
    "brightCyan",
    "brightWhite",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    pub name: String,
    pub foreground: Color,
    pub background: Color,
    pub cursor: Color,
    pub selection: Color,
    pub table: [Color; 16],
}

impl Scheme {
    fn from_json(v: &Value) -> Result<Self, String> {
        let name = v.get("name").and_then(Value::as_str).ok_or("a color scheme has no \"name\"")?.to_string();
        let get = |k: &str, default: Option<Color>| match v.get(k).and_then(Value::as_str) {
            Some(s) => Color::parse(s).ok_or_else(|| format!("color scheme \"{name}\": \"{k}\" is not a valid color")),
            None => default.ok_or_else(|| format!("color scheme \"{name}\" is missing \"{k}\"")),
        };
        let mut table = [Color(0, 0, 0, 255); 16];
        for (slot, key) in table.iter_mut().zip(SCHEME_COLORS) {
            *slot = get(key, None)?;
        }
        Ok(Scheme {
            foreground: get("foreground", Some(table[7]))?,
            background: get("background", Some(table[0]))?,
            cursor: get("cursorColor", Some(Color(255, 255, 255, 255)))?,
            selection: get("selectionBackground", Some(Color(255, 255, 255, 255)))?,
            table,
            name,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Theme {
    pub app: String,
    pub tab_background: Option<String>,
    pub tab_unfocused_background: Option<String>,
    pub tab_row_background: Option<String>,
    pub tab_row_unfocused_background: Option<String>,
    pub close_button: CloseButton,
    pub icon_hidden: bool,
    pub frame: Option<String>,
    pub unfocused_frame: Option<String>,
}

#[derive(Clone)]
pub struct Settings {
    pub path: PathBuf,
    /// The settings.json text the `user` layer was parsed from.
    pub text: String,
    pub user: Value,
    pub defaults: Value,
    pub globals: Globals,
    pub profiles: Vec<Profile>,
    pub schemes: Vec<Scheme>,
    pub actions: ActionMap,
    pub warnings: Vec<String>,
    /// settings.json is unreadable, so none of this is what the user asked for.
    pub broken: bool,
}

pub fn parse_jsonc(text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    match jsonc_parser::parse_to_serde_value::<Value>(text, &Default::default()) {
        // Nothing but comments
        Ok(Value::Null) => Ok(json!({})),
        r => r.map_err(|e| e.to_string()),
    }
}

/// Overlay `over` onto `base`; objects merge key by key, everything else replaces.
pub fn merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                match b.get_mut(k) {
                    // Sub-objects that name one thing rather than a bag of settings replace whole.
                    Some(slot) if k != "colorScheme" && k != "theme" => merge(slot, v),
                    _ => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
}

/// Deserialize, dropping (and reporting) only the keys that have bad values.
fn lenient<T: DeserializeOwned + Default>(v: Value, what: &str, warnings: &mut Vec<String>) -> T {
    if let Ok(t) = serde_json::from_value(v.clone()) {
        return t;
    }
    let Value::Object(mut map) = v else { return T::default() };
    drop_bad::<T>(&mut map, what, "", warnings);
    serde_json::from_value(Value::Object(map)).unwrap_or_default()
}

fn drop_bad<T: DeserializeOwned>(map: &mut Map<String, Value>, what: &str, within: &str, warnings: &mut Vec<String>) {
    map.retain(|k, v| {
        let r = serde_json::from_value::<T>(json!({ k.clone(): v.clone() }));
        r.inspect_err(|e| warnings.push(format!("{what}: ignoring \"{within}{k}\": {e}"))).is_ok()
    });
}

fn resolve_profile(raw: Value, warnings: &mut Vec<String>) -> Profile {
    let name = raw.get("name").and_then(Value::as_str).unwrap_or("profile").to_string();
    let what = format!("Profile \"{name}\"");
    // Explicit null means "unset", as in Windows Terminal.
    let mut clean = raw.clone();
    if let Some(o) = clean.as_object_mut() {
        o.retain(|_, v| !v.is_null());
        if let Some(Value::Object(font)) = o.get_mut("font") {
            font.retain(|_, v| !v.is_null());
            drop_bad::<Font>(font, &what, "font.", warnings);
        }
    }
    let mut p: Profile = lenient(clean, &what, warnings);
    p.raw = raw;
    p.opacity = p.opacity.clamp(0.0, 100.0);
    p.font.size = p.font.size.clamp(1.0, 128.0);
    p
}

pub fn config_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("SASHLIGHT_CONFIG_DIR") {
        return d.into();
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("sashlight")
}

pub fn state_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("SASHLIGHT_CONFIG_DIR") {
        return d.into();
    }
    std::env::var_os("XDG_STATE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/state"))
        .join("sashlight")
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

/// `~`, `$VAR` and `${VAR}` expansion.
pub fn expand(s: &str) -> String {
    let mut out = String::new();
    let s = match s.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            out.push_str(&home().to_string_lossy());
            rest
        }
        _ => s,
    };
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let rest = &s[i + 1..];
        let (name, len) = if let Some(r) = rest.strip_prefix('{') {
            match r.find('}') {
                Some(e) => (&r[..e], e + 2),
                None => ("", 0),
            }
        } else {
            let e = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(rest.len());
            (&rest[..e], e)
        };
        if name.is_empty() {
            out.push('$');
            continue;
        }
        out.push_str(&std::env::var(name).unwrap_or_default());
        while it.peek().is_some_and(|(j, _)| *j < i + 1 + len) {
            it.next();
        }
    }
    out
}

pub fn guid_for(name: &str) -> String {
    // From before the program was renamed. Changing it would give every generated profile a twin
    format!("{{{}}}", uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, format!("casement:{name}").as_bytes()))
}

/// Profiles discovered on this machine, the counterpart of WT's dynamic profile generators.
fn generated_profiles() -> Vec<Value> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    let login = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let shells = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    for line in std::iter::once(login.as_str()).chain(shells.lines()) {
        let line = line.trim();
        let Some(base) = Path::new(line).file_name().and_then(|f| f.to_str()) else { continue };
        let known = ["bash", "zsh", "fish", "nu", "pwsh", "elvish", "xonsh", "ksh", "tcsh"];
        let wanted = line == login || known.contains(&base);
        if line.starts_with('#') || !wanted || !Path::new(line).exists() || !seen.insert(base.to_string()) {
            continue;
        }
        let name = match base {
            "nu" => "Nushell".into(),
            "pwsh" => "PowerShell".into(),
            b => b[..1].to_uppercase() + &b[1..],
        };
        out.push(json!({ "guid": guid_for(base), "name": name, "commandline": line, "source": "Sashlight.Shells", "hidden": false }));
    }
    out
}

fn first_run_text(profiles: &[Value]) -> String {
    let list = serde_json::to_string_pretty(profiles).unwrap().replace('\n', "\n        ");
    format!(
        r#"// Sashlight settings. Changes are picked up as soon as you save.
// Anything you leave out comes from the built-in defaults (ctrl+alt+, to view them).
{{
    "defaultProfile": {},

    "profiles": {{
        // Settings here apply to every profile
        "defaults": {{}},
        "list": {}
    }},

    // Add your own color schemes, themes, commands and key bindings
    "schemes": [],
    "themes": [],
    "actions": [],
    "keybindings": []
}}
"#,
        profiles[0]["guid"], list
    )
}

impl Settings {
    /// Load settings.json, creating it on first run.
    pub fn load() -> Self {
        let path = config_dir().join("settings.json");
        let generated = generated_profiles();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let t = first_run_text(&generated);
                let _ = std::fs::create_dir_all(config_dir());
                let mut s = Self::from_text(path.clone(), t.clone());
                if let Err(e) = std::fs::write(&path, &t) {
                    s.warnings.push(format!("Could not create {}: {e}", path.display()));
                }
                remember_generated(&generated);
                return s;
            }
            Err(e) => {
                let mut s = Self::from_text(path.clone(), String::new());
                s.warnings.push(format!("Could not read {}: {e}", path.display()));
                s.broken = true;
                return s;
            }
        };
        let mut s = Self::from_text(path, text);
        s.add_new_generated(&generated);
        s
    }

    /// Append shells installed since last time. Ones the user deleted stay deleted.
    fn add_new_generated(&mut self, generated: &[Value]) {
        if !self.warnings.is_empty()
            || self.globals.disabled_profile_sources.iter().any(|s| s == "Sashlight.Shells" || s == "Casement.Shells")
        {
            return;
        }
        let known = crate::state::load().generated_profiles;
        let fresh: Vec<&Value> = generated
            .iter()
            .filter(|g| {
                let id = g["guid"].as_str().unwrap();
                !known.iter().any(|k| k == id) && !self.profiles.iter().any(|p| p.guid == id)
            })
            .collect();
        if !fresh.is_empty() && self.user.pointer("/profiles/list").is_some_and(Value::is_array) {
            let mut user = self.user.clone();
            user["profiles"]["list"].as_array_mut().unwrap().extend(fresh.into_iter().cloned());
            if let Err(e) = self.save(user) {
                self.warnings.push(e);
            }
            remember_generated(generated);
        }
    }

    pub fn from_text(path: PathBuf, text: String) -> Self {
        let mut warnings = vec![];
        let mut broken = true;
        let user = match parse_jsonc(&text) {
            Ok(v) if v.is_object() => {
                broken = false;
                v
            }
            Ok(_) => {
                warnings.push("settings.json must contain a JSON object, so the defaults are in use".into());
                json!({})
            }
            Err(e) => {
                warnings.push(format!("settings.json could not be parsed, so the defaults are in use: {e}"));
                json!({})
            }
        };
        let mut s = Self::resolve(path, user, warnings);
        s.text = text;
        s.broken = broken;
        s
    }

    pub fn resolve(path: PathBuf, user: Value, mut warnings: Vec<String>) -> Self {
        let defaults = parse_jsonc(DEFAULTS_JSON).expect("built-in defaults.json is valid");
        let mut g = defaults.clone();
        if let (Some(g), Some(u)) = (g.as_object_mut(), user.as_object()) {
            for k in ["profiles", "schemes", "themes", "actions", "keybindings"] {
                g.remove(k);
            }
            for (k, v) in u {
                if !v.is_null() {
                    g.insert(k.clone(), v.clone());
                }
            }
        }
        let mut globals: Globals = lenient(g, "Settings", &mut warnings);
        globals.initial_cols = globals.initial_cols.clamp(10, 1000);
        globals.initial_rows = globals.initial_rows.clamp(3, 500);

        let mut base = defaults["profiles"]["defaults"].clone();
        let (user_defaults, list) = match user.get("profiles") {
            Some(Value::Array(a)) => (json!({}), a.clone()),
            Some(o) => {
                (o.get("defaults").cloned().unwrap_or(json!({})), o.get("list").and_then(Value::as_array).cloned().unwrap_or_default())
            }
            None => (json!({}), vec![]),
        };
        merge(&mut base, &user_defaults);
        let mut ids = HashSet::new();
        let mut profiles = vec![];
        for (i, item) in list.iter().enumerate() {
            if !item.is_object() {
                warnings.push(format!("profiles.list[{i}] is not an object"));
                continue;
            }
            let mut raw = base.clone();
            merge(&mut raw, item);
            let mut p = resolve_profile(raw, &mut warnings);
            if p.name.is_empty() {
                p.name = format!("Profile {}", i + 1);
            }
            if p.guid.is_empty() {
                p.guid = guid_for(&p.name);
            }
            if !ids.insert(p.guid.to_lowercase()) {
                warnings.push(format!("Profile \"{}\" repeats a guid already in use, so it was skipped", p.name));
                continue;
            }
            profiles.push(p);
        }
        if profiles.iter().all(|p| p.hidden) {
            if !profiles.is_empty() {
                warnings.push("Every profile is hidden, so a default shell profile was added".into());
            }
            let mut raw = base.clone();
            merge(&mut raw, &json!({ "name": "Shell", "guid": guid_for("fallback") }));
            profiles.push(resolve_profile(raw, &mut warnings));
        }

        let mut schemes: Vec<Scheme> = vec![];
        for v in arr(&defaults, "schemes").chain(arr(&user, "schemes")) {
            match Scheme::from_json(v) {
                Ok(s) => match schemes.iter_mut().find(|e| e.name == s.name) {
                    Some(e) => *e = s,
                    None => schemes.push(s),
                },
                Err(e) => warnings.push(e),
            }
        }
        for p in &profiles {
            for dark in [true, false] {
                let n = p.scheme_name(dark);
                if !schemes.iter().any(|s| s.name == n) {
                    let w = format!("Profile \"{}\": there is no color scheme named \"{n}\"", p.name);
                    if !warnings.contains(&w) {
                        warnings.push(w);
                    }
                }
            }
        }
        if !globals.default_profile.is_empty() && !profiles.iter().any(|p| matches(p, &globals.default_profile)) {
            warnings.push("\"defaultProfile\" doesn't match any profile, so the first one is used".into());
        }
        let actions = actions::build(&defaults, &user, &profiles, &schemes, &mut warnings);
        Settings { path, text: String::new(), user, defaults, globals, profiles, schemes, actions, warnings, broken: false }
    }

    pub fn default_profile(&self) -> &Profile {
        self.find_profile(&self.globals.default_profile).or_else(|| self.profiles.iter().find(|p| !p.hidden)).unwrap_or(&self.profiles[0])
    }

    /// By guid or by name.
    pub fn find_profile(&self, key: &str) -> Option<&Profile> {
        if key.is_empty() {
            return None;
        }
        self.profiles.iter().find(|p| p.guid.eq_ignore_ascii_case(key)).or_else(|| self.profiles.iter().find(|p| p.name == key))
    }

    pub fn visible_profiles(&self) -> impl Iterator<Item = &Profile> {
        self.profiles.iter().filter(|p| !p.hidden)
    }

    pub fn scheme(&self, name: &str) -> &Scheme {
        self.schemes.iter().find(|s| s.name == name).unwrap_or(&self.schemes[0])
    }

    pub fn theme(&self, system_dark: bool) -> Theme {
        let name = match &self.globals.theme {
            Value::String(s) => s.clone(),
            Value::Object(o) => o.get(if system_dark { "dark" } else { "light" }).and_then(Value::as_str).unwrap_or("dark").into(),
            _ => "dark".into(),
        };
        let v = arr(&self.user, "themes")
            .chain(arr(&self.defaults, "themes"))
            .find(|t| t["name"] == name.as_str())
            .cloned()
            .unwrap_or(json!({}));
        let s = |p: &str| v.pointer(p).and_then(Value::as_str).map(String::from);
        let app = s("/window/applicationTheme").unwrap_or("dark".into());
        Theme {
            app: if app == "system" { if system_dark { "dark".into() } else { "light".into() } } else { app },
            tab_background: s("/tab/background"),
            tab_unfocused_background: s("/tab/unfocusedBackground"),
            tab_row_background: s("/tabRow/background"),
            tab_row_unfocused_background: s("/tabRow/unfocusedBackground"),
            close_button: v.pointer("/tab/showCloseButton").and_then(|b| serde_json::from_value(b.clone()).ok()).unwrap_or_default(),
            icon_hidden: s("/tab/iconStyle").as_deref() == Some("hidden"),
            frame: s("/window/frame"),
            unfocused_frame: s("/window/unfocusedFrame"),
        }
    }

    /// Write a changed user layer, touching only what differs so comments and layout survive.
    /// Add a `sendInput` action to the user's settings.
    pub fn add_snippet(&mut self, name: &str, input: &str, keys: Option<&str>) -> Result<(), String> {
        if self.broken {
            return Err("There is a mistake in settings.json. Fix that first.".into());
        }
        if input.is_empty() {
            return Err("There is nothing to save".into());
        }
        let command = Action::new("sendInput", json!({ "input": input }));
        let mut item = json!({ "command": command.to_json() });
        // Without ids, two snippets with the same input would be one and the same
        if self.actions.commands.iter().any(|c| matches!(&c.body, Body::Run(a) if *a == command)) {
            item["id"] = format!("User.snippet.{}", uuid::Uuid::new_v4().simple()).into();
        }
        if !name.is_empty() {
            item["name"] = name.into();
        }
        if let Some(k) = keys {
            item["keys"] = Chord::parse(k)?.to_setting().into();
        }
        let mut user = self.user.clone();
        match user.as_object_mut().map(|o| o.entry("actions").or_insert(json!([]))) {
            Some(Value::Array(a)) => a.push(item),
            _ => return Err("\"actions\" in settings.json is not a list".into()),
        }
        self.save(user)
    }

    pub fn save(&mut self, new_user: Value) -> Result<(), String> {
        // Someone may have edited the file since we read it. Never clobber that.
        if let Ok(disk) = std::fs::read_to_string(&self.path)
            && disk != self.text
        {
            return Err("settings.json changed on disk. Your changes weren't saved. Reload and try again.".into());
        }
        let text = patch_text(&self.text, &self.user, &new_user)?;
        write_atomic(&self.path, &text).map_err(|e| format!("Could not save {}: {e}", self.path.display()))?;
        *self = Self::from_text(self.path.clone(), text);
        Ok(())
    }
}

pub fn matches(p: &Profile, key: &str) -> bool {
    p.guid.eq_ignore_ascii_case(key) || p.name == key
}

pub fn arr<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    v.get(key).and_then(Value::as_array).map(|a| a.as_slice()).unwrap_or(&[]).iter()
}

fn remember_generated(generated: &[Value]) {
    crate::state::update(|st| {
        for g in generated {
            let id = g["guid"].as_str().unwrap().to_string();
            if !st.generated_profiles.contains(&id) {
                st.generated_profiles.push(id);
            }
        }
    });
}

/// Replace via rename, following symlinks so dotfile setups keep working.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(d) = real.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = real.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    if let Ok(m) = std::fs::metadata(&real) {
        let _ = std::fs::set_permissions(&tmp, m.permissions());
    }
    std::fs::rename(&tmp, &real)
}

pub fn patch_text(text: &str, old: &Value, new: &Value) -> Result<String, String> {
    let root = CstRootNode::parse(text, &Default::default()).map_err(|e| format!("settings.json has a syntax error, fix it first: {e}"))?;
    let (Some(o), Some(n)) = (old.as_object(), new.as_object()) else { return Err("settings must be an object".into()) };
    sync_object(&root.object_value_or_set(), o, n);
    let out = root.to_string();
    if parse_jsonc(&out).as_ref() == Ok(new) {
        return Ok(out);
    }
    // Shouldn't happen, but a correct file beats a pretty one.
    serde_json::to_string_pretty(new).map_err(|e| e.to_string())
}

fn sync_object(obj: &CstObject, old: &Map<String, Value>, new: &Map<String, Value>) {
    for k in old.keys().filter(|k| !new.contains_key(*k)) {
        if let Some(p) = obj.get(k) {
            p.remove();
        }
    }
    for (k, v) in new {
        let Some(prop) = obj.get(k) else {
            obj.append(k, to_cst(v));
            continue;
        };
        match (old.get(k), v) {
            (Some(o), n) if o == n => {}
            (Some(Value::Object(o)), Value::Object(n)) if prop.object_value().is_some() => sync_object(&prop.object_value().unwrap(), o, n),
            (Some(Value::Array(o)), Value::Array(n)) if prop.array_value().is_some() => sync_array(&prop.array_value().unwrap(), o, n),
            _ => prop.set_value(to_cst(v)),
        }
    }
}

fn sync_array(arr: &CstArray, old: &[Value], new: &[Value]) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old.iter().rev().zip(new.iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    let (o, n) = (&old[prefix..old.len() - suffix], &new[prefix..new.len() - suffix]);
    let paired = if o.len() == n.len() { o.len() } else { 0 };
    let els = arr.elements();
    for i in 0..paired {
        match (els.get(prefix + i).and_then(|e| e.as_object()), &o[i], &n[i]) {
            (_, a, b) if a == b => {}
            (Some(e), Value::Object(a), Value::Object(b)) => sync_object(&e, a, b),
            _ => {
                els[prefix + i].clone().remove();
                arr.insert(prefix + i, to_cst(&n[i]));
            }
        }
    }
    if paired == 0 {
        for e in els.into_iter().skip(prefix).take(o.len()) {
            e.remove();
        }
        for (i, v) in n.iter().enumerate() {
            arr.insert(prefix + i, to_cst(v));
        }
    }
}

fn to_cst(v: &Value) -> CstInputValue {
    match v {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(a) => CstInputValue::Array(a.iter().map(to_cst).collect()),
        Value::Object(o) => CstInputValue::Object(o.iter().map(|(k, v)| (k.clone(), to_cst(v))).collect()),
    }
}

/// What one pane needs to start: a profile plus per-launch overrides (WT's `NewTerminalArgs`).
pub fn profile_for_args(s: &Settings, a: &Action, fallback: Option<&Profile>) -> Profile {
    let by_index = a.args.get("index").and_then(Value::as_u64).and_then(|i| s.visible_profiles().nth(i as usize));
    let base = a.str("profile").and_then(|k| s.find_profile(k)).or(by_index).or(fallback).unwrap_or_else(|| s.default_profile());
    let mut over = base.launch.clone();
    for k in ["commandline", "startingDirectory", "tabTitle", "tabColor", "colorScheme", "suppressApplicationTitle"] {
        if let Some(v) = a.args.get(k) {
            over.insert(k.into(), v.clone());
        }
    }
    if over.is_empty() {
        return base.clone();
    }
    let mut raw = base.raw.clone();
    merge(&mut raw, &Value::Object(over.clone()));
    let mut p = resolve_profile(raw, &mut vec![]);
    p.guid = base.guid.clone();
    p.name = base.name.clone();
    p.launch = over;
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> Settings {
        Settings::from_text("/nonexistent/settings.json".into(), text.into())
    }

    #[test]
    fn defaults_are_clean() {
        let s = load("{}");
        assert_eq!(s.warnings, Vec::<String>::new());
        assert_eq!(s.globals.initial_cols, 120);
        assert_eq!(s.schemes.len(), 11);
        assert_eq!(s.default_profile().font.size, 12.0);
    }

    #[test]
    fn profiles_layer_over_profile_defaults() {
        let s = load(
            r##"{ "profiles": { "defaults": { "font": { "size": 15 }, "opacity": 80 },
                 "list": [ { "name": "a" }, { "name": "b", "opacity": 50, "font": { "face": "X" }, "tabColor": "#f00" } ] } }"##,
        );
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
        assert_eq!((s.profiles[0].opacity, s.profiles[1].opacity), (80.0, 50.0));
        assert_eq!((s.profiles[1].font.size, s.profiles[1].font.face.as_str()), (15.0, "X"));
        assert_eq!(s.profiles[1].tab_color, Some(Color(255, 0, 0, 255)));
    }

    #[test]
    fn one_bad_value_only_loses_that_key() {
        let s = load(
            r#"{ "initialCols": "wide", "copyOnSelect": true, "profiles": { "list": [ { "name": "a", "cursorShape": "blob", "historySize": 5 } ] } }"#,
        );
        assert_eq!(s.warnings.len(), 2, "{:?}", s.warnings);
        assert!(s.globals.copy_on_select);
        assert_eq!(s.profiles[0].history_size, 5);
        let broken = load("{ nope");
        assert_eq!(broken.warnings.len(), 1);
        assert!(!broken.profiles.is_empty());
    }

    #[test]
    fn saving_keeps_comments() {
        let text = "// top\n{\n    // why\n    \"copyOnSelect\": false, // trailing\n    \"profiles\": {\n        \"defaults\": {},\n        \"list\": [\n            // mine\n            { \"name\": \"a\", \"opacity\": 90 },\n            { \"name\": \"b\" }\n        ]\n    }\n}\n";
        let old = parse_jsonc(text).unwrap();
        let mut new = old.clone();
        new["copyOnSelect"] = json!(true);
        new["profiles"]["defaults"]["font"] = json!({ "size": 14 });
        new["profiles"]["list"][0].as_object_mut().unwrap().remove("opacity");
        new["profiles"]["list"].as_array_mut().unwrap().push(json!({ "name": "c" }));
        new["theme"] = json!("light");
        let out = patch_text(text, &old, &new).unwrap();
        for c in ["// top", "// why", "// trailing", "// mine"] {
            assert!(out.contains(c), "lost {c}:\n{out}");
        }
        assert_eq!(parse_jsonc(&out).unwrap(), new);
        // Deleting from the middle keeps the rest
        let mut fewer = new.clone();
        fewer["profiles"]["list"].as_array_mut().unwrap().remove(1);
        let out2 = patch_text(&out, &new, &fewer).unwrap();
        assert_eq!(parse_jsonc(&out2).unwrap(), fewer);
        assert!(out2.contains("// mine"));
    }

    #[test]
    fn save_refuses_to_clobber_outside_edits() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        std::fs::write(&p, "{}").unwrap();
        let mut s = Settings::from_text(p.clone(), "{}".into());
        std::fs::write(&p, "{ \"theme\": \"light\" }").unwrap();
        assert!(s.save(json!({ "copyOnSelect": true })).is_err());
        assert!(std::fs::read_to_string(&p).unwrap().contains("light"));
    }

    #[test]
    fn snippets_are_added_to_any_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let add = |text: &str, name: &str, keys| {
            std::fs::write(&path, text).unwrap();
            let r = Settings::from_text(path.clone(), text.into()).add_snippet(name, "echo \"hé\" \\ \u{1b}[A\r", keys);
            (r, std::fs::read_to_string(&path).unwrap())
        };
        for text in
            ["", "{}", "// only a comment\n", "{ \"actions\": [] }", "{ \"actions\": [ /* none */ ], }", "{ \"theme\": \"dark\" // last\n}"]
        {
            let (r, now) = add(text, "A \"name\"", Some("Ctrl+Alt+K"));
            assert_eq!(r, Ok(()), "{text:?}");
            for c in ["// only a comment", "/* none */", "// last"].iter().filter(|c| text.contains(**c)) {
                assert!(now.contains(c), "lost {c} in {now}");
            }
            let s = Settings::from_text(path.clone(), now);
            assert!(s.warnings.is_empty(), "{:?}", s.warnings);
            let c = Chord::parse("ctrl+alt+k").unwrap();
            let found = s.actions.lookup(c.mods, &[c.key]).unwrap();
            assert_eq!(found.name, "A \"name\"");
            assert!(matches!(&found.body, Body::Run(a) if a.str("input") == Some("echo \"hé\" \\ \u{1b}[A\r")));
        }
        for (text, keys) in [("{", None), ("{ \"actions\": {} }", None), ("{ \"actions\": 3 }", None), ("{}", Some("ctrl+nope"))] {
            let (r, now) = add(text, "x", keys);
            assert!(r.is_err() && now == text, "{text:?}: {r:?} {now:?}");
        }
        // Edited by someone else since it was read
        let mut s = Settings::from_text(path.clone(), "{}".into());
        std::fs::write(&path, "{ \"theme\": \"light\" }").unwrap();
        assert!(s.add_snippet("x", "ls", None).is_err());
        assert!(!std::fs::read_to_string(&path).unwrap().contains("ls"));
    }

    #[test]
    fn generated_profiles_keep_their_ids() {
        assert_eq!(guid_for("bash"), "{2a848fba-174c-5c18-8835-f4b7c4b4697e}");
    }

    #[test]
    fn first_run_file_parses() {
        let g = generated_profiles();
        assert!(!g.is_empty());
        let s = load(&first_run_text(&g));
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
        assert_eq!(s.profiles.len(), g.len());
    }

    #[test]
    fn expansion_and_padding() {
        let h = home().to_string_lossy().into_owned();
        assert_eq!(expand("~/x"), format!("{h}/x"));
        assert_eq!(expand("$HOME/a${HOME}b$"), format!("{h}/a{h}b$"));
        let s = load(r#"{"profiles":{"list":[{"name":"a","padding":"1, 2"},{"name":"b","padding":5}]}}"#);
        assert_eq!(s.profiles[0].padding_ltrb(), [1.0, 2.0, 1.0, 2.0]);
        assert_eq!(s.profiles[1].padding_ltrb(), [5.0; 4]);
    }

    #[test]
    fn strange_colors_are_refused() {
        for bad in ["", "#", "#12", "#ééé", "#12é45", "é", "#gggggg", "#+12345", "#1234567890"] {
            assert!(Color::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn one_bad_font_setting_leaves_the_others() {
        for bad in [json!(null), json!(["x"])] {
            let t = json!({ "profiles": { "list": [{ "name": "A", "font": { "face": bad, "size": 20 } }] } }).to_string();
            let s = Settings::from_text("/x".into(), t);
            assert_eq!(s.profiles[0].font.size, 20.0, "face: {bad}, {:?}", s.warnings);
            assert_eq!(s.warnings.is_empty(), bad.is_null(), "{:?}", s.warnings);
        }
    }

    #[test]
    fn padding_is_always_a_number() {
        for bad in ["nan", "inf, 1", "-5"] {
            let t = json!({ "profiles": { "list": [{ "name": "A", "padding": bad }] } }).to_string();
            let p = Settings::from_text("/x".into(), t).profiles[0].padding_ltrb();
            assert!(p.iter().all(|x| (0.0..=400.0).contains(x)), "{bad}: {p:?}");
        }
    }

    /// Changes a random part of `v`.
    fn mutate(v: &mut Value, next: &mut impl FnMut(usize) -> usize) {
        let fresh =
            |n: usize| [json!(1), json!("a \"b\" // c"), json!(null), json!([1, { "k": 2 }]), json!({ "n": [] }), json!(-0.5)][n].clone();
        match v {
            Value::Object(o) if !o.is_empty() && next(4) > 0 => {
                let k = o.keys().nth(next(o.len())).unwrap().clone();
                match next(5) {
                    0 => drop(o.remove(&k)),
                    1 => drop(o.insert(format!("new{}", next(9)), fresh(next(6)))),
                    _ => mutate(&mut o[&k], next),
                }
            }
            Value::Array(a) if !a.is_empty() && next(4) > 0 => {
                let i = next(a.len());
                match next(5) {
                    0 => drop(a.remove(i)),
                    1 => a.insert(i, fresh(next(6))),
                    2 => a.swap(0, i),
                    _ => mutate(&mut a[i], next),
                }
            }
            v => *v = fresh(next(6)),
        }
    }

    #[test]
    fn saving_any_change_keeps_the_comments() {
        let text = r#"// top
{
  "a": 1, // one
  /* two */ "list": [
    { "name": "x", "v": [1, 2, 3,], }, // first
    // second
    { "name": "y" },
    3
  ],
  "o": { "p": { "q": "r" }, "s": [] },
  // last
}
// end
"#;
        let mut seed = 7u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for _ in 0..3000 {
            let (mut t, mut v) = (text.to_string(), parse_jsonc(text).unwrap());
            for _ in 0..1 + next(4) {
                let mut new = v.clone();
                mutate(&mut new, &mut next);
                if !new.is_object() {
                    continue;
                }
                let out = patch_text(&t, &v, &new).unwrap();
                assert_eq!(parse_jsonc(&out).unwrap(), new);
                assert!(out.contains("// top") && out.contains("// end"), "lost comments going from\n{t}\nto {new}:\n{out}");
                (t, v) = (out, new);
            }
        }
    }
}
