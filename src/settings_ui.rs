//! The settings tab. It edits a draft of settings.json and shows, for every value,
//! whether it's set at this level or inherited, with a button to reset it.

use crate::actions::Chord;
use crate::input::KeyEv;
use crate::session::{GridSize, Session};
use crate::settings::{Color, Profile, SCHEME_COLORS, Settings, merge};
use crate::text::{Draw, Engine, Look};
use eframe::egui::{self, Color32, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub enum Outcome {
    Save(Value),
    OpenJson,
}

#[derive(Clone, PartialEq, Default)]
enum Page {
    #[default]
    Startup,
    Interaction,
    Appearance,
    Schemes,
    NewTabMenu,
    Actions,
    Defaults,
    Profile(usize),
    AddProfile,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Section {
    #[default]
    General,
    Appearance,
    Advanced,
}

#[derive(Clone, PartialEq)]
enum Layer {
    Global,
    Defaults,
    Profile(usize),
}

enum Kind {
    Bool,
    Text(&'static str),
    Int(i64, i64),
    /// Minimum, maximum, and the factor between what's shown and what's stored
    Slider(f64, f64, f64, &'static str),
    Enum(&'static [(&'static str, &'static str)]),
    Swatch,
    Scheme,
    Font,
    Profile,
    Theme,
}
use Kind::*;

/// `path` separates nested keys with '/', because setting names contain dots.
struct Field(&'static str, &'static str, &'static str, Kind);

const STARTUP: &[Field] = &[
    Field("defaultProfile", "Default profile", "Opens when you click the + button or press the new tab shortcut.", Profile),
    Field(
        "firstWindowPreference",
        "When Sashlight starts",
        "What to show when the first window opens.",
        Enum(&[
            ("defaultProfile", "Open a tab with the default profile"),
            ("persistedWindowLayout", "Open the tabs from last time"),
            ("persistedLayoutAndContent", "Open the tabs from last time, with their text"),
        ]),
    ),
    Field("startupActions", "Startup actions", "Commands to run at launch, for example: nt ; split-pane -V htop", Text("")),
    Field(
        "windowingBehavior",
        "New instance behavior",
        "What running sashlight does when a window is already open.",
        Enum(&[
            ("useNew", "Open a new window"),
            ("useAnyExisting", "Attach to the last used window"),
            ("useExisting", "Attach to the last used window on this desktop"),
        ]),
    ),
    Field(
        "launchMode",
        "Launch mode",
        "How the window first appears.",
        Enum(&[
            ("default", "Default"),
            ("maximized", "Maximized"),
            ("fullscreen", "Fullscreen"),
            ("focus", "Focus (no tabs)"),
            ("maximizedFocus", "Maximized focus"),
        ]),
    ),
    Field("initialCols", "Columns at launch", "Width of a new window. Tiling compositors ignore it.", Int(10, 1000)),
    Field("initialRows", "Rows at launch", "Height of a new window. Tiling compositors ignore it.", Int(3, 500)),
    Field(
        "initialPosition",
        "Launch position",
        "\"x,y\" in pixels. Only X11 lets windows choose their position.",
        Text("Let the system decide"),
    ),
];

const INTERACTION: &[Field] = &[
    Field("copyOnSelect", "Copy on select", "Copy text to the clipboard as soon as you select it.", Bool),
    Field(
        "copyFormatting",
        "Text format when copying",
        "Whether pasted text keeps its colors.",
        Enum(&[("false", "Plain text only"), ("html", "HTML")]),
    ),
    Field("trimBlockSelection", "Remove trailing white-space in rectangular selection", "", Bool),
    Field("trimPaste", "Remove trailing white-space when pasting", "", Bool),
    Field("wordDelimiters", "Word delimiters", "Characters that end a word when you double-click.", Text("")),
    Field("experimental.detectURLs", "Detect links", "Underline web addresses under the pointer. Ctrl+click opens them.", Bool),
    Field("focusFollowMouse", "Focus pane on hover", "Focus a pane when the pointer moves over it.", Bool),
    Field("scrollToZoom", "Change font size with Ctrl+scroll", "", Bool),
    Field("scrollToChangeOpacity", "Change opacity with Ctrl+Shift+scroll", "", Bool),
    Field(
        "tabSwitcherMode",
        "Tab switching order",
        "How Ctrl+Tab moves between tabs.",
        Enum(&[("inOrder", "In tab strip order"), ("mru", "Most recently used")]),
    ),
    Field("searchWebDefaultQueryUrl", "Web search URL", "%s is replaced with the selected text.", Text("")),
    Field("warning.confirmCloseAllTabs", "Warn when closing more than one tab", "", Bool),
    Field("warning.largePaste", "Warn when pasting more than 5 KiB", "", Bool),
    Field(
        "warning.multiLinePaste",
        "Warn when pasting multiple lines",
        "",
        Enum(&[("automatic", "Unless the program supports bracketed paste"), ("always", "Always"), ("never", "Never")]),
    ),
];

const APPEARANCE: &[Field] = &[
    Field("theme", "Application theme", "Colors of the window, tabs and menus.", Theme),
    Field("alwaysShowTabs", "Always show tabs", "Otherwise the tab bar hides when there is only one tab.", Bool),
    Field("showTabsInTitlebar", "Hide the system title bar", "Draw tabs where the title bar would be. Takes effect in new windows.", Bool),
    Field(
        "windowButtons",
        "Minimize, maximize and close buttons",
        "",
        Enum(&[("automatic", "Hide in tiling compositors"), ("always", "Always show"), ("never", "Never show")]),
    ),
    Field("showTerminalTitleInTitlebar", "Use the active terminal's title as the window title", "", Bool),
    Field("tabWidthMode", "Tab width", "", Enum(&[("equal", "Equal"), ("titleLength", "Title length"), ("compact", "Compact")])),
    Field(
        "newTabPosition",
        "Position of new tabs",
        "",
        Enum(&[("afterLastTab", "After the last tab"), ("afterCurrentTab", "After the current tab")]),
    ),
    Field("alwaysOnTop", "Always on top", "Not every Wayland compositor supports this.", Bool),
    Field("autoHideWindow", "Hide the window when it loses focus", "", Bool),
    Field("alwaysShowNotificationIcon", "Always show an icon in the tray", "One for all windows. Its menu lists them.", Bool),
    Field(
        "minimizeToNotificationArea",
        "Hide the window in the tray when it is minimized",
        "Hiding needs Hyprland. Elsewhere it is minimized as usual.",
        Bool,
    ),
    Field("disableAnimations", "Disable animations", "Also stops the cursor from blinking.", Bool),
];

const P_GENERAL: &[Field] = &[
    Field("name", "Name", "Shown in the new tab menu.", Text("")),
    Field("commandline", "Command line", "The program this profile runs.", Text("Your login shell")),
    Field("startingDirectory", "Starting directory", "~ and environment variables work here.", Text("~")),
    Field("icon", "Icon", "An emoji, or the path of an image or SVG.", Text("None")),
    Field("tabTitle", "Tab title", "Replaces the profile name as the title.", Text("")),
    Field("tabColor", "Tab color", "", Swatch),
    Field("hidden", "Hide from the new tab menu", "", Bool),
];
const D_GENERAL: &[Field] = &[
    Field("startingDirectory", "Starting directory", "~ and environment variables work here.", Text("~")),
    Field("icon", "Icon", "An emoji, or the path of an image or SVG.", Text("None")),
    Field("tabTitle", "Tab title", "Replaces the profile name as the title.", Text("")),
    Field("tabColor", "Tab color", "", Swatch),
];
const P_APPEARANCE: &[Field] = &[
    Field("colorScheme", "Color scheme", "", Scheme),
    Field("font/face", "Font face", "Separate fallbacks with commas.", Font),
    Field("font/size", "Font size", "In points.", Slider(6.0, 48.0, 1.0, " pt")),
    Field(
        "font/weight",
        "Font weight",
        "",
        Enum(&[
            ("thin", "Thin"),
            ("light", "Light"),
            ("normal", "Normal"),
            ("medium", "Medium"),
            ("semi-bold", "Semi-bold"),
            ("bold", "Bold"),
            ("black", "Black"),
        ]),
    ),
    Field("font/cellHeight", "Line height", "Relative to the font size, for example 1.2.", Text("From the font")),
    Field("font/cellWidth", "Cell width", "Relative to the font size, for example 0.6.", Text("From the font")),
    Field("font/builtinGlyphs", "Draw box characters without the font", "Keeps lines and blocks free of gaps.", Bool),
    Field(
        "intenseTextStyle",
        "Intense text style",
        "How programs' bold text looks.",
        Enum(&[("bright", "Bright colors"), ("bold", "Bold font"), ("all", "Bold font with bright colors"), ("none", "None")]),
    ),
    Field(
        "adjustIndistinguishableColors",
        "Adjust lightness of hard to read text",
        "",
        Enum(&[("never", "Never"), ("indexed", "Only for colors in the scheme"), ("always", "Always")]),
    ),
    Field(
        "cursorShape",
        "Cursor shape",
        "Programs can still choose their own.",
        Enum(&[
            ("bar", "Bar ( | )"),
            ("vintage", "Vintage ( ▃ )"),
            ("underscore", "Underscore ( _ )"),
            ("doubleUnderscore", "Double underscore ( ‗ )"),
            ("filledBox", "Filled box ( █ )"),
            ("emptyBox", "Empty box ( ▯ )"),
        ]),
    ),
    Field("cursorHeight", "Vintage cursor height", "", Slider(1.0, 100.0, 1.0, "%")),
    Field("foreground", "Text color", "Overrides the color scheme.", Swatch),
    Field("background", "Background color", "Overrides the color scheme.", Swatch),
    Field("cursorColor", "Cursor color", "Overrides the color scheme.", Swatch),
    Field("selectionBackground", "Selection color", "Overrides the color scheme.", Swatch),
    Field("opacity", "Background opacity", "Blur, if any, comes from your compositor.", Slider(0.0, 100.0, 1.0, "%")),
    Field("backgroundImage", "Background image", "Path of a PNG, JPEG, WebP, BMP or GIF.", Text("None")),
    Field(
        "backgroundImageStretchMode",
        "Background image size",
        "",
        Enum(&[
            ("uniformToFill", "Fill, keeping shape"),
            ("uniform", "Fit, keeping shape"),
            ("fill", "Stretch to fill"),
            ("none", "Original size"),
        ]),
    ),
    Field(
        "backgroundImageAlignment",
        "Background image alignment",
        "",
        Enum(&[
            ("center", "Center"),
            ("left", "Left"),
            ("right", "Right"),
            ("top", "Top"),
            ("bottom", "Bottom"),
            ("topLeft", "Top left"),
            ("topRight", "Top right"),
            ("bottomLeft", "Bottom left"),
            ("bottomRight", "Bottom right"),
        ]),
    ),
    Field("backgroundImageOpacity", "Background image opacity", "", Slider(0.0, 100.0, 0.01, "%")),
    Field("padding", "Padding", "One number, \"horizontal, vertical\", or \"left, top, right, bottom\".", Text("")),
    Field("scrollbarState", "Scrollbar", "", Enum(&[("visible", "Visible"), ("always", "Always expanded"), ("hidden", "Hidden")])),
    Field("experimental.retroTerminalEffect", "Retro terminal effects", "Scan lines.", Bool),
];
const P_ADVANCED: &[Field] = &[
    Field("suppressApplicationTitle", "Ignore title changes from programs", "", Bool),
    Field("historySize", "History size", "Lines to keep above the window. -1 keeps up to a million.", Int(-1, 1_000_000)),
    Field(
        "closeOnExit",
        "When the program exits",
        "",
        Enum(&[
            ("automatic", "Close, unless it crashed or failed to start"),
            ("graceful", "Close only if it succeeded"),
            ("always", "Always close"),
            ("never", "Never close"),
        ]),
    ),
    Field(
        "bellStyle",
        "Bell",
        "What happens when a program rings the bell.",
        Enum(&[
            ("audible", "Play a sound"),
            ("window", "Flash the pane"),
            ("taskbar", "Ask for attention"),
            ("all", "All of these"),
            ("none", "Nothing"),
        ]),
    ),
    Field("snapOnInput", "Scroll to input when typing", "", Bool),
    Field(
        "experimental.rightClickContextMenu",
        "Show a menu on right-click",
        "Otherwise right-click copies the selection, or pastes.",
        Bool,
    ),
    Field("showMarksOnScrollbar", "Show marks on the scrollbar", "One for each prompt, colored by whether the command succeeded.", Bool),
    Field("autoMarkPrompts", "Mark prompts on Enter", "For shells without integration sequences.", Bool),
];

pub fn get<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('/').try_fold(v, |v, k| v.get(k))
}

pub fn set(v: &mut Value, path: &str, new: Value) {
    let mut at = v;
    let mut keys = path.split('/').peekable();
    while let Some(k) = keys.next() {
        if !at.is_object() {
            *at = json!({});
        }
        let o = at.as_object_mut().unwrap();
        if keys.peek().is_none() {
            o.insert(k.into(), new);
            return;
        }
        at = o.entry(k).or_insert(json!({}));
    }
}

/// Remove a key, and any objects left empty by that.
pub fn unset(v: &mut Value, path: &str) {
    let Some(o) = v.as_object_mut() else { return };
    match path.split_once('/') {
        None => {
            o.shift_remove(path);
        }
        Some((k, rest)) => {
            if let Some(c) = o.get_mut(k) {
                unset(c, rest);
                if c.as_object().is_some_and(Map::is_empty) {
                    o.shift_remove(k);
                }
            }
        }
    }
}

#[derive(Default)]
pub struct SettingsUi {
    /// How wide the list of pages is. Only changes when its border is dragged.
    sidebar: Option<f32>,
    page: Page,
    section: Section,
    base: Value,
    pub draft: Value,
    /// The draft, resolved, for previews and for names of profiles and schemes.
    resolved: Option<Settings>,
    recording: Option<String>,
    note: Option<String>,
    filter: String,
    scheme: String,
    rename_scheme: Option<String>,
    confirm_delete: bool,
    conflict: bool,
    fonts: Vec<String>,
    preview: Option<Session>,
    images: HashMap<String, Option<egui::TextureHandle>>,
}

impl SettingsUi {
    pub fn with_sidebar(width: Option<f32>) -> Self {
        SettingsUi { sidebar: width, ..Default::default() }
    }
    pub fn reset(&mut self, s: &Settings) {
        self.base = s.user.clone();
        self.draft = s.user.clone();
        self.resolved = None;
        self.conflict = false;
        self.recording = None;
        self.confirm_delete = false;
        if let Page::Profile(i) = self.page
            && i >= profile_list(&self.draft).len()
        {
            self.page = Page::default();
        }
    }

    pub fn dirty(&self) -> bool {
        self.draft != self.base
    }

    pub fn saved(&mut self) {
        self.base = self.draft.clone();
        self.note = None;
    }

    /// The file changed. Pick it up, unless that would throw away unsaved edits.
    pub fn settings_reloaded(&mut self, s: &Settings) {
        if !self.dirty() {
            self.reset(s);
        } else if self.base != s.user {
            self.conflict = true;
        }
    }

    /// Forget about recording a shortcut, because the settings are out of sight.
    pub fn stop_recording(&mut self) {
        self.recording = None;
    }

    /// Take a key press while a shortcut is being recorded.
    pub fn capture_key(&mut self, k: &KeyEv) -> bool {
        let Some(id) = &self.recording else { return false };
        let names = k.names();
        let Some(name) = names.first() else { return true };
        if ["shift", "control", "alt", "super", "altgraph", "capslock"].contains(&name.as_str()) {
            return true;
        }
        if name == "escape" && k.mods == Default::default() {
            self.recording = None;
            return true;
        }
        // With shift held, a symbol key's position names it better than the symbol typed
        let mut chord = Chord { mods: k.mods, key: name.clone() };
        if Chord::parse(&chord.to_setting()).is_err() {
            match names.iter().find(|n| Chord::parse(n).is_ok()) {
                Some(n) => chord.key = n.clone(),
                None => return true,
            }
        }
        let entry = json!({ "id": id, "keys": chord.to_setting() });
        let old = self
            .resolved
            .as_ref()
            .and_then(|r| r.actions.lookup(chord.mods, std::slice::from_ref(&chord.key)).map(|c| (c.id.clone(), c.name.clone())));
        self.note =
            old.filter(|(i, _)| i != id).map(|(_, n)| format!("{} was used for \"{n}\" and now belongs to this command.", chord.display()));
        push(&mut self.draft, "keybindings", entry);
        self.recording = None;
        self.resolved = None;
        true
    }

    fn remove_binding(&mut self, chord: &Chord) {
        let mut found = false;
        for list in ["keybindings", "actions"] {
            let Some(a) = self.draft.get_mut(list).and_then(Value::as_array_mut) else { continue };
            for v in a.iter_mut() {
                let same = |k: &Value| k.as_str().and_then(|k| Chord::parse(k).ok()).as_ref() == Some(chord);
                match v.get_mut("keys") {
                    Some(k @ Value::String(_)) if same(k) => {
                        v.as_object_mut().unwrap().shift_remove("keys");
                        found = true;
                    }
                    Some(Value::Array(ks)) => {
                        let n = ks.len();
                        ks.retain(|k| !same(k));
                        found |= ks.len() != n;
                    }
                    _ => {}
                }
            }
            // An entry that only existed to bind keys has no purpose without them
            a.retain(|v| v.get("command").is_some() || v.get("commands").is_some() || v.get("keys").is_some_and(|k| k != &json!([])));
        }
        self.resolved = None;
        // Still bound by the defaults? Then unbind it explicitly.
        let r = Settings::resolve(Default::default(), self.draft.clone(), vec![]);
        if !found || r.actions.lookup(chord.mods, std::slice::from_ref(&chord.key)).is_some() {
            push(&mut self.draft, "keybindings", json!({ "id": null, "keys": chord.to_setting() }));
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        current: &Settings,
        engine: &mut Engine,
        _images: &mut HashMap<String, Option<egui::TextureHandle>>,
        dark: bool,
    ) -> Option<Outcome> {
        let mut out = None;
        if self.resolved.as_ref().is_none_or(|r| r.user != self.draft) {
            self.resolved = Some(Settings::resolve(current.path.clone(), self.draft.clone(), vec![]));
        }
        let resolved = self.resolved.clone().unwrap();
        if self.fonts.is_empty() {
            self.fonts = engine.families(true);
        }
        ui.painter().rect_filled(ui.max_rect(), 0.0, ui.visuals().panel_fill);

        egui::Panel::bottom("settings_bar").frame(egui::Frame::new().inner_margin(12.0).fill(ui.visuals().window_fill)).show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(self.dirty(), egui::Button::new("Discard changes")).clicked() {
                    self.reset(current);
                }
                let save = egui::Button::new(RichText::new("Save").color(Color32::WHITE))
                    .fill(ui.visuals().selection.bg_fill)
                    .min_size(vec2(90.0, 0.0));
                if ui.add_enabled(self.dirty() && !self.conflict, save).clicked() {
                    out = Some(Outcome::Save(self.draft.clone()));
                }
                let warn = Color32::from_rgb(0xE0, 0x80, 0x30);
                if self.conflict {
                    ui.colored_label(warn, "settings.json changed on disk. Discard your changes here to load it.");
                } else if let Some(n) = &self.note {
                    ui.colored_label(warn, n);
                } else if let Some(w) = resolved.warnings.first() {
                    ui.colored_label(warn, w);
                } else if self.dirty() {
                    ui.weak("You have unsaved changes.");
                }
            });
        });

        let names: Vec<String> = profile_list(&self.draft).iter().map(|p| p["name"].as_str().unwrap_or("Unnamed").to_string()).collect();
        let full = ui.available_rect_before_wrap();
        let room = |ui: &Ui| {
            let width = |n: &String| ui.painter().layout_no_wrap(n.clone(), egui::FontId::proportional(13.5), Color32::WHITE).size().x;
            (NAV_LEFT + crate::app::ICON_STEP + names.iter().map(width).fold(0.0, f32::max) + NAV_RIGHT + 20.0).ceil()
        };
        // Until told otherwise, wide enough for every name there is now, within reason
        let wanted = *self.sidebar.get_or_insert_with(|| room(ui).clamp(230.0, 340.0));
        let most = (full.width() * 0.6).round();

        egui::Panel::left("settings_nav")
            .exact_size(wanted.max(120.0).min(most))
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(10.0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (p, l) in [
                        (Page::Startup, "Startup"),
                        (Page::Interaction, "Interaction"),
                        (Page::Appearance, "Appearance"),
                        (Page::Schemes, "Color schemes"),
                        (Page::NewTabMenu, "New tab menu"),
                        (Page::Actions, "Actions"),
                    ] {
                        self.nav(ui, p, l, l, 0.0);
                    }
                    ui.add_space(8.0);
                    ui.weak("Profiles");
                    self.nav(ui, Page::Defaults, "Defaults", "Defaults", 0.0);
                    for (i, n) in names.iter().enumerate() {
                        let r = self.nav(ui, Page::Profile(i), n, n, crate::app::ICON_STEP);
                        let icon = resolved.profiles.get(i).and_then(|p| p.icon.clone());
                        let at = Rect::from_center_size(r.left_center() + vec2(22.0, 0.0), vec2(16.0, 16.0));
                        crate::app::paint_profile_icon(ui.painter(), engine, at, icon.as_deref(), ui.visuals().text_color());
                    }
                    self.nav(ui, Page::AddProfile, "+  Add a new profile", "Add a new profile", 0.0);
                    ui.add_space(8.0);
                    ui.separator();
                    if nav_item(ui, false, "Open JSON file", "Open JSON file", 0.0).clicked() {
                        out = Some(Outcome::OpenJson);
                    }
                });
            });

        egui::CentralPanel::no_frame().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("page", format!("{:?}", std::mem::discriminant(&self.page))))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 24, top: 16, bottom: 24 }).show(ui, |ui| {
                        ui.set_max_width(ui.available_width().min(860.0));
                        match self.page.clone() {
                            Page::Startup => self.fields_page(ui, "Startup", STARTUP, &resolved),
                            Page::Interaction => self.fields_page(ui, "Interaction", INTERACTION, &resolved),
                            Page::Appearance => self.fields_page(ui, "Appearance", APPEARANCE, &resolved),
                            Page::Schemes => self.schemes_page(ui, &resolved),
                            Page::NewTabMenu => self.menu_page(ui, &resolved),
                            Page::Actions => self.actions_page(ui, &resolved),
                            Page::Defaults => self.profile_page(ui, None, &resolved, engine, dark),
                            Page::Profile(i) => self.profile_page(ui, Some(i), &resolved, engine, dark),
                            Page::AddProfile => self.add_page(ui),
                        }
                    });
                });
        });

        // After the panels, so that it wins where they overlap
        let x = full.min.x + wanted.max(120.0).min(most);
        let edge = Rect::from_x_y_ranges(egui::Rangef::point(x).expand(4.0), full.y_range());
        let drag = ui.interact(edge, egui::Id::unique("settings_nav_edge"), Sense::click_and_drag());
        let v = ui.visuals();
        let active = drag.hovered() || drag.dragged();
        let line = if active { Stroke::new(2.0, v.selection.bg_fill) } else { v.widgets.noninteractive.bg_stroke };
        ui.painter().vline(x, full.y_range(), line);
        if active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if drag.dragged()
            && let Some(p) = drag.interact_pointer_pos()
        {
            self.sidebar = Some((p.x - full.min.x).max(120.0).min(most));
        }
        if drag.double_clicked() {
            self.sidebar = Some(room(ui).clamp(120.0, most.max(120.0)));
        }
        if (drag.drag_stopped() || drag.double_clicked()) && !cfg!(test) {
            crate::state::update(|s| s.settings_sidebar = self.sidebar);
        }
        out
    }

    fn nav(&mut self, ui: &mut Ui, p: Page, text: &str, label: &str, indent: f32) -> Rect {
        let resp = nav_item(ui, self.page == p, text, label, indent);
        if resp.clicked() {
            self.page = p;
            self.section = Section::General;
            self.confirm_delete = false;
            self.recording = None;
            self.note = None;
        }
        resp.rect
    }

    fn fields_page(&mut self, ui: &mut Ui, title: &str, fields: &[Field], r: &Settings) {
        ui.heading(title);
        ui.add_space(8.0);
        for f in fields {
            self.field(ui, Layer::Global, f, r);
        }
    }

    fn layer(&mut self, l: &Layer) -> &mut Value {
        let d = &mut self.draft;
        if *l == Layer::Global {
            return d;
        }
        // Old files may have a bare list of profiles
        if let Some(a) = d.get("profiles").filter(|p| p.is_array()).cloned() {
            set(d, "profiles", json!({ "defaults": {}, "list": a }));
        }
        match l {
            Layer::Profile(i) => &mut d["profiles"]["list"][*i],
            _ => {
                if get(d, "profiles/defaults").is_none() {
                    set(d, "profiles/defaults", json!({}));
                }
                &mut d["profiles"]["defaults"]
            }
        }
    }

    /// What this layer's value would be if it weren't set here.
    fn inherited(&self, l: &Layer, path: &str, r: &Settings) -> Value {
        let mut base = r.defaults.clone();
        if *l != Layer::Global {
            base = base["profiles"]["defaults"].take();
        }
        if matches!(l, Layer::Profile(_))
            && let Some(d) = get(&self.draft, "profiles/defaults")
        {
            merge(&mut base, d);
        }
        get(&base, path).cloned().unwrap_or(Value::Null)
    }

    fn field(&mut self, ui: &mut Ui, l: Layer, f: &Field, r: &Settings) {
        let Field(path, label, desc, kind) = f;
        let own = get(self.layer(&l), path).filter(|v| !v.is_null()).cloned();
        let value = own.clone().unwrap_or_else(|| self.inherited(&l, path, r));
        let mut new = None;
        let mut reset = false;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 290.0).max(140.0));
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(*label).wrap());
                        if own.is_some() && *path != "name" {
                            let what = if matches!(l, Layer::Profile(_)) { "Reset to the inherited value" } else { "Reset to the default" };
                            reset = ui.add(egui::Button::new("↺").small().frame(false)).on_hover_text(what).clicked();
                        }
                    });
                    if !desc.is_empty() {
                        ui.add(egui::Label::new(RichText::new(*desc).small().weak()).wrap());
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    new = control(ui, path, label, kind, &value, r, &self.fonts);
                });
            });
        });
        if let Some(v) = &new
            && *path == "icon"
        {
            crate::icon::forget(ui.ctx(), v.as_str().unwrap_or(""));
        }
        if reset {
            unset(self.layer(&l), path);
        } else if let Some(v) = new {
            if v.is_null() {
                unset(self.layer(&l), path);
            } else {
                set(self.layer(&l), path, v);
            }
        }
    }

    fn profile_page(&mut self, ui: &mut Ui, index: Option<usize>, r: &Settings, engine: &mut Engine, dark: bool) {
        let layer = index.map_or(Layer::Defaults, Layer::Profile);
        let mut raw = r.defaults["profiles"]["defaults"].clone();
        if let Some(d) = get(&self.draft, "profiles/defaults") {
            merge(&mut raw, d);
        }
        let title = match index {
            None => "Profile defaults".to_string(),
            Some(i) => {
                let Some(p) = profile_list(&self.draft).get(i).cloned() else {
                    self.page = Page::Startup;
                    return;
                };
                merge(&mut raw, &p);
                p["name"].as_str().unwrap_or("Unnamed").into()
            }
        };
        ui.heading(title);
        if index.is_none() {
            ui.weak("These settings apply to every profile that doesn't set its own.");
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for (s, l) in [(Section::General, "General"), (Section::Appearance, "Appearance"), (Section::Advanced, "Advanced")] {
                ui.selectable_value(&mut self.section, s, l);
            }
        });
        ui.add_space(6.0);
        match self.section {
            Section::General => {
                for f in if index.is_some() { P_GENERAL } else { D_GENERAL } {
                    self.field(ui, layer.clone(), f, r);
                }
                if let Some(i) = index {
                    self.profile_buttons(ui, i);
                }
            }
            Section::Appearance => {
                let p: Profile = {
                    let user = json!({ "profiles": { "list": [raw] }, "schemes": self.draft.get("schemes").cloned().unwrap_or(json!([])) });
                    Settings::resolve(Default::default(), user, vec![]).profiles.remove(0)
                };
                self.preview(ui, &p, r, engine, dark);
                for f in P_APPEARANCE {
                    self.field(ui, layer.clone(), f, r);
                }
            }
            Section::Advanced => {
                for f in P_ADVANCED {
                    self.field(ui, layer.clone(), f, r);
                }
            }
        }
    }

    fn profile_buttons(&mut self, ui: &mut Ui, i: usize) {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button("Duplicate").clicked() {
                let mut p = profile_list(&self.draft)[i].clone();
                p["name"] = format!("{} (copy)", p["name"].as_str().unwrap_or("Profile")).into();
                p["guid"] = new_guid();
                p.as_object_mut().unwrap().shift_remove("source");
                self.add_profile(p);
            }
            let red = Color32::from_rgb(0xC4, 0x2B, 0x1C);
            if !self.confirm_delete {
                self.confirm_delete = ui
                    .add_enabled(profile_list(&self.draft).len() > 1, egui::Button::new(RichText::new("Delete profile").color(red)))
                    .clicked();
            } else {
                if ui.add(egui::Button::new(RichText::new("Yes, delete it").color(Color32::WHITE)).fill(red)).clicked() {
                    let gone = self.layer(&Layer::Profile(i))["guid"].clone();
                    self.draft["profiles"]["list"].as_array_mut().unwrap().remove(i);
                    if self.draft.get("defaultProfile") == Some(&gone) {
                        unset(&mut self.draft, "defaultProfile");
                    }
                    self.page = Page::Defaults;
                    self.confirm_delete = false;
                }
                if ui.button("Keep it").clicked() {
                    self.confirm_delete = false;
                }
            }
        });
    }

    fn add_profile(&mut self, p: Value) {
        self.layer(&Layer::Defaults);
        if get(&self.draft, "profiles/list").is_none_or(|l| !l.is_array()) {
            set(&mut self.draft, "profiles/list", json!([]));
        }
        let list = self.draft["profiles"]["list"].as_array_mut().unwrap();
        list.push(p);
        self.page = Page::Profile(list.len() - 1);
        self.section = Section::General;
    }

    fn add_page(&mut self, ui: &mut Ui) {
        ui.heading("Add a new profile");
        ui.add_space(8.0);
        if ui.button("+  New empty profile").clicked() {
            self.add_profile(json!({ "guid": new_guid(), "name": "New profile" }));
            return;
        }
        ui.add_space(8.0);
        ui.label("Or start from a copy of an existing one:");
        for p in profile_list(&self.draft).to_vec() {
            let name = p["name"].as_str().unwrap_or("Unnamed").to_string();
            if ui.button(format!("Duplicate {name}")).clicked() {
                let mut p = p;
                p["name"] = format!("{name} (copy)").into();
                p["guid"] = new_guid();
                p.as_object_mut().unwrap().shift_remove("source");
                self.add_profile(p);
                return;
            }
        }
    }

    fn preview(&mut self, ui: &mut Ui, p: &Profile, r: &Settings, engine: &mut Engine, dark: bool) {
        let size = GridSize { cols: 46, rows: 6 };
        let s = self.preview.get_or_insert_with(|| {
            let (s, _) = Session::blank(p, " ", size, (8, 16), ui.ctx());
            s.print("Sashlight\r\n\x1b[32muser@linux\x1b[m:\x1b[94m~/src\x1b[m$ \x1b[1mls\x1b[m -> \u{256d}\u{2500}\u{2500}\u{256e} != \u{2588}\u{2593}\u{2592}\u{2591} \u{1f980}\r\n\x1b[30m\u{2588}\u{2588}\x1b[31m\u{2588}\u{2588}\x1b[32m\u{2588}\u{2588}\x1b[33m\u{2588}\u{2588}\x1b[34m\u{2588}\u{2588}\x1b[35m\u{2588}\u{2588}\x1b[36m\u{2588}\u{2588}\x1b[37m\u{2588}\u{2588}\r\n\x1b[90m\u{2588}\u{2588}\x1b[91m\u{2588}\u{2588}\x1b[92m\u{2588}\u{2588}\x1b[93m\u{2588}\u{2588}\x1b[94m\u{2588}\u{2588}\x1b[95m\u{2588}\u{2588}\x1b[96m\u{2588}\u{2588}\x1b[97m\u{2588}\u{2588}\x1b[m\r\n\x1b[32muser@linux\x1b[m:\x1b[94m~/src\x1b[m$ ");
            s
        });
        let look = Look::for_profile(p, r, dark);
        let face = engine.face(&p.font, 1.0, ui.ctx().pixels_per_point());
        let m = engine.metrics(face);
        let h = (m.h * size.rows as f32 / ui.ctx().pixels_per_point() + 20.0).min(260.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        painter.rect_filled(rect, 6.0, crate::text::rgb32(look.bg).gamma_multiply(p.opacity / 100.0));
        if let Some(img) = p.background_image.as_deref().filter(|i| !i.is_empty()) {
            crate::pane::paint_image(&painter, rect, img, p, &mut self.images);
        }
        let d = Draw { cursor: true, focused: true, builtin_glyphs: p.font.builtin_glyphs, ..Default::default() };
        engine.paint_term(&painter, rect.min + vec2(12.0, 10.0), face, &s.term.lock(), &look, &d);
        ui.add_space(8.0);
    }

    fn schemes_page(&mut self, ui: &mut Ui, r: &Settings) {
        ui.heading("Color schemes");
        ui.add_space(8.0);
        if !r.schemes.iter().any(|s| s.name == self.scheme) {
            self.scheme = r.default_profile().scheme_name(true);
        }
        let s = r.scheme(&self.scheme).clone();
        self.scheme = s.name.clone();
        let user_index =
            self.draft.get("schemes").and_then(Value::as_array).and_then(|a| a.iter().position(|v| v["name"] == s.name.as_str()));
        let builtin = crate::settings::arr(&r.defaults, "schemes").any(|v| v["name"] == s.name.as_str());

        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("scheme").selected_text(&s.name).width(240.0).height(400.0).show_ui(ui, |ui| {
                for o in &r.schemes {
                    if ui.selectable_label(o.name == s.name, &o.name).clicked() {
                        self.scheme = o.name.clone();
                        self.rename_scheme = None;
                    }
                }
            });
            if ui.button("Set as default").on_hover_text("Use this scheme for every profile that doesn't set its own").clicked() {
                set(self.layer(&Layer::Defaults), "colorScheme", s.name.clone().into());
            }
            if ui.button("Duplicate").clicked() {
                let name = (1..)
                    .map(|i| if i == 1 { format!("{} (copy)", s.name) } else { format!("{} (copy {i})", s.name) })
                    .find(|n| !r.schemes.iter().any(|s| s.name == *n))
                    .unwrap();
                let mut v = scheme_json(&s);
                v["name"] = name.clone().into();
                push(&mut self.draft, "schemes", v);
                self.scheme = name;
            }
            if let Some(i) = user_index {
                if !builtin && ui.button("Rename").clicked() {
                    self.rename_scheme = Some(s.name.clone());
                }
                if ui.button(if builtin { "Restore original" } else { "Delete" }).clicked() {
                    self.draft["schemes"].as_array_mut().unwrap().remove(i);
                }
            }
        });
        if let Some(mut name) = self.rename_scheme.take() {
            ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut name);
                let taken = name.trim().is_empty() || r.schemes.iter().any(|o| o.name == name);
                let ok = ui.add_enabled(!taken, egui::Button::new("Rename")).clicked();
                let cancel = ui.button("Cancel").clicked();
                if ok && let Some(i) = user_index {
                    self.draft["schemes"][i]["name"] = name.clone().into();
                    replace_scheme(&mut self.draft, &s.name, &name);
                    self.scheme = name;
                } else if !cancel {
                    self.rename_scheme = Some(name);
                }
            });
        }
        ui.add_space(10.0);

        let mut change: Option<(&str, Color)> = None;
        let mut swatch = |ui: &mut Ui, key: &'static str, c: Color| {
            let mut rgb = [c.0, c.1, c.2];
            let resp = ui.color_edit_button_srgb(&mut rgb).on_hover_text(format!("{key}  {}", c.hex()));
            if resp.changed() {
                change = Some((key, crate::settings::Color(rgb[0], rgb[1], rgb[2], 255)));
            }
        };
        ui.columns(2, |cols| {
            egui::Grid::new("terminal_colors").spacing([14.0, 8.0]).show(&mut cols[0], |ui| {
                for (i, n) in ["Black", "Red", "Green", "Yellow", "Blue", "Purple", "Cyan", "White"].iter().enumerate() {
                    ui.label(*n);
                    swatch(ui, SCHEME_COLORS[i], s.table[i]);
                    swatch(ui, SCHEME_COLORS[i + 8], s.table[i + 8]);
                    ui.end_row();
                }
            });
            egui::Grid::new("system_colors").spacing([14.0, 8.0]).show(&mut cols[1], |ui| {
                for (k, n, c) in [
                    ("foreground", "Foreground", s.foreground),
                    ("background", "Background", s.background),
                    ("cursorColor", "Cursor color", s.cursor),
                    ("selectionBackground", "Selection background", s.selection),
                ] {
                    ui.label(n);
                    swatch(ui, k, c);
                    ui.end_row();
                }
            });
        });
        ui.add_space(12.0);
        egui::Frame::new().fill(s.background.egui()).corner_radius(6).inner_margin(12.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("The quick brown fox jumps over the lazy dog").monospace().color(s.foreground.egui()));
            ui.horizontal_wrapped(|ui| {
                for (i, k) in SCHEME_COLORS.iter().enumerate() {
                    ui.label(RichText::new(*k).monospace().color(s.table[i].egui()));
                }
            });
        });
        if let Some((k, c)) = change {
            let i = user_index.unwrap_or_else(|| {
                // Editing a built-in scheme makes your own version of it
                push(&mut self.draft, "schemes", scheme_json(&s));
                self.draft["schemes"].as_array().unwrap().len() - 1
            });
            self.draft["schemes"][i][k] = c.hex().into();
        }
    }

    fn menu_page(&mut self, ui: &mut Ui, r: &Settings) {
        ui.heading("New tab menu");
        ui.weak("The order of entries in the menu next to the + button.");
        ui.add_space(8.0);
        let mut list: Vec<Value> =
            self.draft.get("newTabMenu").or(r.defaults.get("newTabMenu")).and_then(Value::as_array).cloned().unwrap_or_default();
        let before = list.clone();
        let mut act: Option<(usize, i32)> = None;
        for (i, v) in list.iter().enumerate() {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
                    ui.label(match v["type"].as_str().unwrap_or("") {
                        "separator" => "Separator".into(),
                        "remainingProfiles" => "All remaining profiles".into(),
                        "profile" => format!("Profile: {}", r.find_profile(&s("profile")).map_or(s("profile"), |p| p.name.clone())),
                        "folder" => format!(
                            "Folder: {} ({} entries, edit these in settings.json)",
                            s("name"),
                            v["entries"].as_array().map_or(0, Vec::len)
                        ),
                        "action" => format!(
                            "Action: {}",
                            r.actions.commands.iter().find(|c| v["id"] == c.id.as_str()).map_or(s("id"), |c| c.name.clone())
                        ),
                        t => format!("{t} (edit this in settings.json)"),
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        for (l, d, on) in [("Remove", 0, true), ("Down", 1, i + 1 < before.len()), ("Up", -1, i > 0)] {
                            if ui.add_enabled(on, egui::Button::new(l)).clicked() {
                                act = Some((i, d));
                            }
                        }
                    });
                });
            });
        }
        match act {
            Some((i, 0)) => {
                list.remove(i);
            }
            Some((i, d)) => list.swap(i, (i as i32 + d) as usize),
            None => {}
        }
        ui.horizontal(|ui| {
            ui.menu_button("Add profile", |ui| {
                for p in r.visible_profiles() {
                    if ui.button(&p.name).clicked() {
                        list.push(json!({ "type": "profile", "profile": p.guid }));
                    }
                }
            });
            if ui.button("Add separator").clicked() {
                list.push(json!({ "type": "separator" }));
            }
            if !list.iter().any(|v| v["type"] == "remainingProfiles") && ui.button("Add remaining profiles").clicked() {
                list.push(json!({ "type": "remainingProfiles" }));
            }
        });
        if list != before {
            self.draft["newTabMenu"] = list.into();
        }
    }

    fn actions_page(&mut self, ui: &mut Ui, r: &Settings) {
        ui.heading("Actions");
        ui.weak("Click + and press the keys you want. To add commands of your own, edit \"actions\" in settings.json.");
        ui.add_space(8.0);
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Search actions").desired_width(300.0));
        ui.add_space(8.0);
        let f = self.filter.to_lowercase();
        let mut remove = None;
        for c in &r.actions.commands {
            let chords = r.actions.chords_for(&c.id);
            if !f.is_empty() && !c.name.to_lowercase().contains(&f) && !chords.iter().any(|k| k.display().to_lowercase().contains(&f)) {
                continue;
            }
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(&c.name).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.recording.as_deref() == Some(&c.id) {
                            ui.colored_label(ui.visuals().selection.bg_fill, "Press keys... (Esc cancels)");
                        } else if ui.button("+").on_hover_text("Add a shortcut").clicked() {
                            self.recording = Some(c.id.clone());
                            self.note = None;
                            // Don't let the focused widget react to the keys
                            ui.memory_mut(|m| m.stop_text_input());
                        }
                        for k in chords {
                            if ui.button(format!("{}  ✕", k.display())).on_hover_text("Remove this shortcut").clicked() {
                                remove = Some(k.clone());
                            }
                        }
                    });
                });
            });
        }
        if let Some(c) = remove {
            self.remove_binding(&c);
        }
    }
}

fn profile_list(v: &Value) -> &[Value] {
    let p = v.get("profiles");
    p.and_then(Value::as_array).or_else(|| p?.get("list")?.as_array()).map_or(&[], |a| a.as_slice())
}

fn new_guid() -> Value {
    format!("{{{}}}", uuid::Uuid::new_v4()).into()
}

fn push(v: &mut Value, key: &str, item: Value) {
    if !v.get(key).is_some_and(Value::is_array) {
        set(v, key, json!([]));
    }
    v[key].as_array_mut().unwrap().push(item);
}

fn scheme_json(s: &crate::settings::Scheme) -> Value {
    let mut v = json!({ "name": s.name, "foreground": s.foreground.hex(), "background": s.background.hex(), "cursorColor": s.cursor.hex(), "selectionBackground": s.selection.hex() });
    for (k, c) in SCHEME_COLORS.iter().zip(s.table) {
        v[*k] = c.hex().into();
    }
    v
}

/// Point profiles at a scheme's new name.
fn replace_scheme(v: &mut Value, old: &str, new: &str) {
    match v {
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                if k == "colorScheme" {
                    match x {
                        Value::String(s) if s == old => *s = new.into(),
                        Value::Object(m) => m.values_mut().filter(|v| *v == old).for_each(|v| *v = new.into()),
                        _ => {}
                    }
                } else {
                    replace_scheme(x, old, new);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| replace_scheme(x, old, new)),
        _ => {}
    }
}

/// Space around the text of a navigation item.
const NAV_LEFT: f32 = 14.0;
const NAV_RIGHT: f32 = 8.0;

/// `indent` leaves room for an icon before the text.
fn nav_item(ui: &mut Ui, on: bool, text: &str, label: &str, indent: f32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let fg = ui.visuals().text_color();
    if on || resp.hovered() {
        ui.painter().rect_filled(r, 4.0, fg.gamma_multiply(if on { 0.10 } else { 0.05 }));
    }
    if on {
        ui.painter().rect_filled(Rect::from_min_size(pos2(r.min.x, r.min.y + 8.0), vec2(3.0, 16.0)), 1.5, ui.visuals().selection.bg_fill);
    }
    let left = r.min.x + NAV_LEFT + indent;
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), egui::FontId::proportional(13.5), fg);
    job.wrap = egui::text::TextWrapping::truncate_at_width((r.max.x - NAV_RIGHT - left).max(0.0));
    let g = ui.painter().layout_job(job);
    let cut = g.elided;
    ui.painter().galley(pos2(left, r.center().y - g.size().y / 2.0), g, fg);
    if cut { resp.on_hover_text(text) } else { resp }
}

fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let v = ui.visuals();
    let (fill, line) = (v.window_fill, v.text_color().gamma_multiply(0.08));
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, line))
        .corner_radius(5)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .outer_margin(egui::Margin { bottom: 3, ..Default::default() })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn show_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

/// Draw the editor for one value. Returns the new value, or null to clear it.
fn control(ui: &mut Ui, path: &str, label: &str, kind: &Kind, v: &Value, r: &Settings, fonts: &[String]) -> Option<Value> {
    let mut new = None;
    let ctx = ui.ctx().clone();
    let name = |resp: &egui::Response| {
        ctx.accesskit_node_builder(resp.id, |b| b.set_label(label));
    };
    match kind {
        Bool => {
            let mut b = v.as_bool().unwrap_or(false);
            let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 20.0), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, b, label));
            if resp.clicked() {
                b = !b;
                new = Some(b.into());
            }
            let t = ui.ctx().animate_bool(resp.id, b);
            let vis = ui.visuals();
            let (off, on) = (vis.text_color().gamma_multiply(0.6), vis.selection.bg_fill);
            if b {
                ui.painter().rect_filled(rect, 10.0, on);
            } else {
                ui.painter().rect_stroke(rect, 10.0, Stroke::new(1.0, off), egui::StrokeKind::Inside);
            }
            let c = pos2(egui::lerp(rect.min.x + 10.0..=rect.max.x - 10.0, t), rect.center().y);
            ui.painter().circle_filled(c, 6.0, if b { Color32::WHITE } else { off });
            ui.add_space(4.0);
            ui.weak(if b { "On" } else { "Off" });
        }
        Text(hint) => {
            let mut s = show_value(v);
            let e = ui.add(egui::TextEdit::singleline(&mut s).hint_text(*hint).desired_width(250.0));
            name(&e);
            if e.changed() {
                new = Some(if s.is_empty() && !["name", "wordDelimiters"].contains(&path) { Value::Null } else { s.into() });
            }
        }
        Int(lo, hi) => {
            let mut n = v.as_i64().unwrap_or(0);
            let e = ui.add(egui::DragValue::new(&mut n).range(*lo..=*hi).clamp_existing_to_range(false));
            name(&e);
            if e.changed() {
                new = Some(n.into());
            }
        }
        Slider(lo, hi, scale, suffix) => {
            // Whatever is in settings.json is shown as it is, up to the noise of the division
            let mut f = (v.as_f64().unwrap_or(0.0) / scale * 100.0).round() / 100.0;
            let e = ui.add(egui::Slider::new(&mut f, *lo..=*hi).step_by(1.0).clamping(egui::SliderClamping::Edits).suffix(*suffix));
            name(&e);
            if e.changed() {
                new = Some(if *scale == 1.0 && f.fract() == 0.0 { json!(f as i64) } else { json!((f * scale * 100.0).round() / 100.0) });
            }
        }
        Enum(options) => {
            let cur = show_value(v);
            let shown = options.iter().find(|o| o.0 == cur).map_or(cur.as_str(), |o| o.1);
            let e = egui::ComboBox::from_id_salt(path).selected_text(shown).width(250.0).show_ui(ui, |ui| {
                for (k, l) in *options {
                    if ui.selectable_label(*k == cur, *l).clicked() {
                        new = Some(match *k {
                            "false" => Value::Bool(false),
                            k => k.into(),
                        });
                    }
                }
            });
            name(&e.response);
        }
        Swatch => {
            let c = v.as_str().and_then(crate::settings::Color::parse);
            let mut rgb = c.map_or([128, 128, 128], |c| [c.0, c.1, c.2]);
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                new = Some(crate::settings::Color(rgb[0], rgb[1], rgb[2], 255).hex().into());
            }
            ui.weak(c.map_or("Not set".into(), |c| c.hex()));
        }
        Scheme => {
            let cur = match v {
                Value::Object(o) => format!("{} / {}", show_value(&o["dark"]), show_value(o.get("light").unwrap_or(&Value::Null))),
                v => show_value(v),
            };
            let e = egui::ComboBox::from_id_salt(path).selected_text(&cur).width(250.0).height(420.0).show_ui(ui, |ui| {
                for s in &r.schemes {
                    let (rect, resp) = ui.allocate_exact_size(vec2(236.0, 26.0), Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &s.name));
                    ui.painter().rect_filled(rect, 4.0, s.background.egui());
                    if resp.hovered() || s.name == cur {
                        ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.5, ui.visuals().selection.bg_fill), egui::StrokeKind::Inside);
                    }
                    ui.painter().text(
                        rect.left_center() + vec2(8.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        &s.name,
                        egui::FontId::proportional(13.0),
                        s.foreground.egui(),
                    );
                    for (i, color) in s.table.iter().enumerate().take(7).skip(1) {
                        ui.painter().rect_filled(
                            Rect::from_center_size(rect.right_center() - vec2(12.0 * (7 - i) as f32, 0.0), vec2(9.0, 9.0)),
                            2.0,
                            color.egui(),
                        );
                    }
                    if resp.clicked() {
                        new = Some(s.name.clone().into());
                        ui.close();
                    }
                }
            });
            name(&e.response);
        }
        Font => {
            let mut s = show_value(v);
            egui::ComboBox::from_id_salt(path).selected_text("").width(24.0).height(420.0).show_ui(ui, |ui| {
                ui.set_min_width(240.0);
                for f in std::iter::once("monospace").chain(fonts.iter().map(String::as_str)) {
                    if ui.selectable_label(s == f, f).clicked() {
                        new = Some(f.into());
                    }
                }
            });
            let e = ui.add(egui::TextEdit::singleline(&mut s).desired_width(208.0));
            name(&e);
            if e.changed() {
                new = Some(if s.is_empty() { Value::Null } else { s.into() });
            }
        }
        Kind::Profile => {
            let cur = r.default_profile();
            let e = egui::ComboBox::from_id_salt(path).selected_text(&cur.name).width(250.0).show_ui(ui, |ui| {
                for p in r.visible_profiles() {
                    if ui.selectable_label(p.guid == cur.guid, &p.name).clicked() {
                        new = Some(p.guid.clone().into());
                    }
                }
            });
            name(&e.response);
        }
        Theme => {
            let cur = show_value(v);
            let mut names: Vec<&str> = vec![];
            for t in crate::settings::arr(&r.defaults, "themes").chain(crate::settings::arr(&r.user, "themes")) {
                names.extend(t["name"].as_str().filter(|n| !names.contains(n)));
            }
            let e = egui::ComboBox::from_id_salt(path).selected_text(&cur).width(250.0).show_ui(ui, |ui| {
                for n in names {
                    if ui.selectable_label(n == cur, n).clicked() {
                        new = Some(n.into());
                    }
                }
            });
            name(&e.response);
        }
    }
    new
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::Mods;
    use winit::keyboard::Key;

    #[test]
    fn paths() {
        let mut v = json!({ "a": 1 });
        set(&mut v, "font/size", json!(3));
        set(&mut v, "x.y", json!(true));
        assert_eq!(v, json!({ "a": 1, "font": { "size": 3 }, "x.y": true }));
        assert_eq!(get(&v, "font/size"), Some(&json!(3)));
        unset(&mut v, "font/size");
        unset(&mut v, "nope/nope");
        assert_eq!(v, json!({ "a": 1, "x.y": true }));
    }

    #[test]
    fn every_field_is_a_real_setting() {
        // A key serde doesn't know would silently do nothing, so prove each one is type checked:
        // no setting accepts an object with a nonsense key as its value... except free-form ones.
        let free = [
            "theme",
            "copyFormatting",
            "warning.multiLinePaste",
            "colorScheme",
            "padding",
            "bellStyle",
            "font/weight",
            "font/cellHeight",
            "font/cellWidth",
        ];
        let f = |l: &'static [Field], g: bool| l.iter().map(move |f| (f.0, g)).collect::<Vec<_>>();
        let all = [
            f(STARTUP, true),
            f(INTERACTION, true),
            f(APPEARANCE, true),
            f(P_GENERAL, false),
            f(P_APPEARANCE, false),
            f(P_ADVANCED, false),
        ]
        .concat();
        for (path, global) in all {
            if free.contains(&path) {
                continue;
            }
            let mut o = json!({ "name": "t" });
            let mut g = json!({});
            set(if global { &mut g } else { &mut o }, path, json!({ "nonsense": 1 }));
            if path == "name" {
                continue;
            }
            g["profiles"] = json!({ "list": [o] });
            let s = Settings::resolve("/x".into(), g, vec![]);
            assert!(!s.warnings.is_empty(), "\"{path}\" isn't a setting that's read");
        }
    }

    fn ui_for(text: &str) -> SettingsUi {
        let s = Settings::from_text("/x".into(), text.into());
        let mut u = SettingsUi::default();
        u.reset(&s);
        u.resolved = Some(s);
        u
    }
    fn bound(u: &SettingsUi, k: &str) -> Option<String> {
        let c = Chord::parse(k).unwrap();
        Settings::resolve("/x".into(), u.draft.clone(), vec![]).actions.lookup(c.mods, &[c.key]).map(|c| c.id.clone())
    }

    #[test]
    fn recording_and_removing_shortcuts() {
        let mut u = ui_for("{}");
        u.recording = Some("Terminal.FindText".into());
        assert!(u.capture_key(&KeyEv::press(Key::Character("T".into()), Mods { ctrl: true, shift: true, ..Default::default() })));
        assert_eq!(bound(&u, "ctrl+shift+t").as_deref(), Some("Terminal.FindText"));
        assert!(u.note.is_some());
        // Removing it must not bring the default back
        u.remove_binding(&Chord::parse("ctrl+shift+t").unwrap());
        assert_eq!(bound(&u, "ctrl+shift+t"), None);
        u.remove_binding(&Chord::parse("ctrl+shift+f").unwrap());
        assert_eq!(bound(&u, "ctrl+shift+f"), None);
        assert_eq!(bound(&u, "ctrl+shift+p").as_deref(), Some("Terminal.ToggleCommandPalette"));
    }

    #[test]
    fn outside_edits_never_discard_a_draft() {
        let mut u = ui_for("{}");
        let other = Settings::from_text("/x".into(), r#"{ "theme": "light" }"#.into());
        u.draft["copyOnSelect"] = json!(true);
        u.settings_reloaded(&other);
        assert!(u.conflict && u.dirty());
        u.reset(&other);
        assert_eq!(u.draft["theme"], "light");
    }
}
