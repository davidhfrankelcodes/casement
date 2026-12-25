//! Keyboard input: raw winit keys captured ahead of egui, and their terminal encodings.

use crate::actions::{Mods, canonical_key};
use alacritty_terminal::term::TermMode;
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use winit::event::{ElementState, WindowEvent};
use winit::keyboard::{Key, KeyCode, KeyLocation, ModifiersState, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

#[derive(Clone, Debug)]
pub struct KeyEv {
    pub key: Key,
    /// The key as if no modifiers were held.
    pub base: Key,
    pub code: Option<KeyCode>,
    pub text: Option<String>,
    pub mods: Mods,
    pub pressed: bool,
    pub repeat: bool,
    pub numpad: bool,
    /// egui received this key too, because a text field or dialog had focus.
    pub shared: bool,
}

/// Hands raw key events from the event loop to the app, bypassing egui when a terminal has focus.
#[derive(Default)]
pub struct Bridge {
    pub capture: AtomicBool,
    pub keys: Mutex<Vec<KeyEv>>,
    pub ctx: Mutex<Option<egui::Context>>,
}

impl Bridge {
    pub fn push(&self, k: KeyEv) {
        self.keys.lock().unwrap().push(k);
        if let Some(c) = &*self.ctx.lock().unwrap() {
            c.request_repaint();
        }
    }
    pub fn take(&self) -> Vec<KeyEv> {
        std::mem::take(&mut *self.keys.lock().unwrap())
    }
}

pub struct Wrapper<A> {
    pub inner: A,
    pub bridge: Arc<Bridge>,
    pub mods: ModifiersState,
}

impl<A: winit::application::ApplicationHandler<eframe::UserEvent>> winit::application::ApplicationHandler<eframe::UserEvent>
    for Wrapper<A>
{
    fn new_events(&mut self, el: &winit::event_loop::ActiveEventLoop, c: winit::event::StartCause) {
        self.inner.new_events(el, c)
    }
    fn resumed(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        self.inner.resumed(el)
    }
    fn user_event(&mut self, el: &winit::event_loop::ActiveEventLoop, e: eframe::UserEvent) {
        self.inner.user_event(el, e)
    }
    fn device_event(&mut self, el: &winit::event_loop::ActiveEventLoop, id: winit::event::DeviceId, e: winit::event::DeviceEvent) {
        self.inner.device_event(el, id, e)
    }
    fn about_to_wait(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        self.inner.about_to_wait(el)
    }
    fn suspended(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        self.inner.suspended(el)
    }
    fn exiting(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        self.inner.exiting(el)
    }
    fn window_event(&mut self, el: &winit::event_loop::ActiveEventLoop, id: winit::window::WindowId, e: WindowEvent) {
        match &e {
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            // Synthetic presses replay keys held while focus moved here. They weren't typed at us.
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                let capture = self.bridge.capture.load(Ordering::Relaxed);
                self.bridge.push(KeyEv {
                    key: event.logical_key.clone(),
                    base: event.key_without_modifiers(),
                    code: match event.physical_key {
                        PhysicalKey::Code(c) => Some(c),
                        _ => None,
                    },
                    text: event.text_with_all_modifiers().map(String::from),
                    mods: Mods {
                        ctrl: self.mods.control_key(),
                        alt: self.mods.alt_key(),
                        shift: self.mods.shift_key(),
                        win: self.mods.super_key(),
                    },
                    pressed: event.state == ElementState::Pressed,
                    repeat: event.repeat,
                    numpad: event.location == KeyLocation::Numpad,
                    shared: !capture,
                });
                if capture {
                    return;
                }
            }
            _ => {}
        }
        self.inner.window_event(el, id, e)
    }
}

impl KeyEv {
    pub fn is_modifier(&self) -> bool {
        use NamedKey::*;
        matches!(self.key, Key::Named(Shift | Control | Alt | Super | AltGraph | CapsLock | NumLock | ScrollLock))
    }

    /// The letter a US keyboard has here, when this layout has one from another alphabet.
    fn latin(&self) -> Option<char> {
        let Key::Character(c) = &self.base else { return None };
        if c.is_ascii() || !c.chars().all(char::is_alphabetic) {
            return None;
        }
        format!("{:?}", self.code?).strip_prefix("Key")?.to_lowercase().chars().next()
    }

    /// Names this key could have in a binding: by layout first, then by US position for digits and symbols.
    pub fn names(&self) -> Vec<String> {
        let mut out = vec![];
        let mut add = |s: String| {
            if !s.is_empty() && !out.contains(&s) {
                out.push(s)
            }
        };
        if self.numpad {
            let n = match (&self.base, self.code) {
                (_, Some(KeyCode::NumpadAdd)) => "plus".into(),
                (_, Some(KeyCode::NumpadSubtract)) => "minus".into(),
                (_, Some(KeyCode::NumpadMultiply)) => "multiply".into(),
                (_, Some(KeyCode::NumpadDivide)) => "divide".into(),
                (_, Some(KeyCode::NumpadEnter)) => "enter".into(),
                (_, Some(KeyCode::NumpadDecimal)) => "decimal".into(),
                (Key::Character(c), _) => c.to_string(),
                _ => String::new(),
            };
            if !n.is_empty() {
                add(format!("numpad_{n}"));
            }
            if let Key::Named(NamedKey::Enter) = self.key {
                add("enter".into());
            }
            return out;
        }
        for k in [&self.base, &self.key] {
            match k {
                Key::Character(c) => add(canonical_key(c)),
                Key::Named(n) => add(match n {
                    NamedKey::ArrowUp => "up".into(),
                    NamedKey::ArrowDown => "down".into(),
                    NamedKey::ArrowLeft => "left".into(),
                    NamedKey::ArrowRight => "right".into(),
                    n => canonical_key(&format!("{n:?}")),
                }),
                _ => {}
            }
        }
        add(self.latin().map_or(String::new(), String::from));
        if let Some(c) = self.code {
            let s = format!("{c:?}");
            if let Some(d) = s.strip_prefix("Digit") {
                add(d.into());
            } else {
                add(match c {
                    KeyCode::Equal => "plus",
                    KeyCode::Minus => "minus",
                    KeyCode::Comma => ",",
                    KeyCode::Period => ".",
                    KeyCode::Backquote => "`",
                    KeyCode::Slash => "/",
                    KeyCode::Semicolon => ";",
                    KeyCode::BracketLeft => "[",
                    KeyCode::BracketRight => "]",
                    KeyCode::Backslash => "\\",
                    KeyCode::Quote => "'",
                    _ => "",
                }
                .into());
            }
        }
        out
    }

    /// A press built from its parts, for tests and `sendKeys`-style driving.
    #[cfg(test)]
    pub fn press(key: Key, mods: Mods) -> Self {
        let text = match &key {
            Key::Character(c) => Some(c.to_string()),
            Key::Named(NamedKey::Enter) => Some("\r".into()),
            Key::Named(NamedKey::Space) => Some(" ".into()),
            _ => None,
        };
        let base = match &key {
            Key::Character(c) => Key::Character(c.to_lowercase().into()),
            k => k.clone(),
        };
        KeyEv { base, key, code: None, text, mods, pressed: true, repeat: false, numpad: false, shared: false }
    }
}

fn mod_param(m: Mods) -> u8 {
    1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8 + 8 * m.win as u8
}

/// (number, final byte) for keys with CSI encodings. SS3-capable ones have number 1.
fn functional(n: &NamedKey) -> Option<(u32, char)> {
    Some(match n {
        NamedKey::ArrowUp => (1, 'A'),
        NamedKey::ArrowDown => (1, 'B'),
        NamedKey::ArrowRight => (1, 'C'),
        NamedKey::ArrowLeft => (1, 'D'),
        NamedKey::Home => (1, 'H'),
        NamedKey::End => (1, 'F'),
        NamedKey::F1 => (1, 'P'),
        NamedKey::F2 => (1, 'Q'),
        NamedKey::F3 => (1, 'R'),
        NamedKey::F4 => (1, 'S'),
        NamedKey::Insert => (2, '~'),
        NamedKey::Delete => (3, '~'),
        NamedKey::PageUp => (5, '~'),
        NamedKey::PageDown => (6, '~'),
        NamedKey::F5 => (15, '~'),
        NamedKey::F6 => (17, '~'),
        NamedKey::F7 => (18, '~'),
        NamedKey::F8 => (19, '~'),
        NamedKey::F9 => (20, '~'),
        NamedKey::F10 => (21, '~'),
        NamedKey::F11 => (23, '~'),
        NamedKey::F12 => (24, '~'),
        NamedKey::F13 => (25, '~'),
        NamedKey::F14 => (26, '~'),
        NamedKey::F15 => (28, '~'),
        NamedKey::F16 => (29, '~'),
        NamedKey::F17 => (31, '~'),
        NamedKey::F18 => (32, '~'),
        NamedKey::F19 => (33, '~'),
        NamedKey::F20 => (34, '~'),
        _ => return None,
    })
}

fn control_byte(c: char) -> Option<u8> {
    Some(match c.to_ascii_lowercase() {
        c @ 'a'..='z' => c as u8 - b'a' + 1,
        ' ' | '@' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '/' | '7' | '-' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

/// The bytes to send for a key, or `None` if it has none.
pub fn encode(k: &KeyEv, mode: TermMode) -> Option<Vec<u8>> {
    if mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL)
        && let Some(r) = encode_kitty(k, mode)
    {
        return r;
    }
    if !k.pressed {
        return None;
    }
    let m = k.mods;
    let p = mod_param(m);
    let alt = |bytes: &[u8]| {
        let mut v = if m.alt { vec![0x1b] } else { vec![] };
        v.extend_from_slice(bytes);
        Some(v)
    };
    match &k.key {
        Key::Named(NamedKey::Enter) => return alt(b"\r"),
        Key::Named(NamedKey::Escape) => return alt(b"\x1b"),
        Key::Named(NamedKey::Backspace) => return alt(if m.ctrl { b"\x08" } else { b"\x7f" }),
        Key::Named(NamedKey::Tab) if m.shift => return alt(b"\x1b[Z"),
        Key::Named(NamedKey::Tab) => return alt(b"\t"),
        Key::Named(NamedKey::Space) if m.ctrl => return alt(b"\0"),
        Key::Named(n) => {
            if let Some((num, fin)) = functional(n) {
                let cursor_key = "ABCDHF".contains(fin);
                return Some(
                    match (p, num) {
                        (1, 1) if !cursor_key || mode.contains(TermMode::APP_CURSOR) => format!("\x1bO{fin}"),
                        (1, 1) => format!("\x1b[{fin}"),
                        (1, _) => format!("\x1b[{num}~"),
                        _ => format!("\x1b[{num};{p}{fin}"),
                    }
                    .into_bytes(),
                );
            }
        }
        _ => {}
    }
    if m.ctrl {
        let from = |key: &Key| match key {
            Key::Character(c) => c.chars().next().and_then(control_byte),
            _ => None,
        };
        if let Some(b) = from(&k.key).or_else(|| from(&k.base)).or_else(|| k.latin().and_then(control_byte)) {
            return alt(&[b]);
        }
    }
    // Text already includes the effects of AltGr, dead keys and compose.
    let text = match &k.key {
        Key::Character(c) => c.to_string(),
        _ => k.text.clone().unwrap_or_default(),
    };
    if text.is_empty() || m.win { None } else { alt(text.as_bytes()) }
}

/// The kitty keyboard protocol. Outer `None` means "use the legacy encoding".
fn encode_kitty(k: &KeyEv, mode: TermMode) -> Option<Option<Vec<u8>>> {
    let all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let events = mode.contains(TermMode::REPORT_EVENT_TYPES);
    if !k.pressed && !events {
        return Some(None);
    }
    let kind = if !k.pressed {
        3
    } else if k.repeat {
        2
    } else {
        1
    };
    let p = mod_param(k.mods);
    let suffix = |code: String, fin: char, alt_text: Option<String>| {
        let mut s = format!("\x1b[{code}");
        let ev = events && kind != 1;
        if p > 1 || ev || alt_text.is_some() {
            s += &format!(";{}", if p > 1 || ev { p.to_string() } else { String::new() });
            if ev {
                s += &format!(":{kind}");
            }
        }
        if let Some(t) = alt_text {
            s += &format!(";{t}");
        }
        s.push(fin);
        Some(Some(s.into_bytes()))
    };
    let special = match &k.key {
        Key::Named(NamedKey::Escape) => Some(27),
        Key::Named(NamedKey::Enter) => Some(13),
        Key::Named(NamedKey::Tab) => Some(9),
        Key::Named(NamedKey::Backspace) => Some(127),
        _ => None,
    };
    if let Some(c) = special {
        // Enter, Tab and Backspace stay legacy unless asked, so a crashed app leaves a usable shell.
        if c != 27 && !all && p == 1 {
            return if k.pressed { None } else { Some(None) };
        }
        return suffix(c.to_string(), 'u', None);
    }
    if let Key::Named(n) = &k.key {
        if let Some((num, fin)) = functional(n) {
            if *n == NamedKey::F3 {
                return suffix("13".into(), '~', None);
            }
            if num == 1 && p == 1 && !(events && kind != 1) {
                let app = mode.contains(TermMode::APP_CURSOR) && "ABCDHF".contains(fin);
                return Some(Some(format!("\x1b{}{fin}", if app { 'O' } else { '[' }).into_bytes()));
            }
            let code = if num == 1 && p == 1 { "1".into() } else { num.to_string() };
            return suffix(code, fin, None);
        }
        let left = !matches!(k.code, Some(KeyCode::ShiftRight | KeyCode::ControlRight | KeyCode::AltRight | KeyCode::SuperRight));
        let code = match n {
            NamedKey::CapsLock => 57358,
            NamedKey::ScrollLock => 57359,
            NamedKey::NumLock => 57360,
            NamedKey::PrintScreen => 57361,
            NamedKey::Pause => 57362,
            NamedKey::ContextMenu => 57363,
            NamedKey::Shift => {
                if left {
                    57441
                } else {
                    57447
                }
            }
            NamedKey::Control => {
                if left {
                    57442
                } else {
                    57448
                }
            }
            NamedKey::Alt => {
                if left {
                    57443
                } else {
                    57449
                }
            }
            NamedKey::Super => {
                if left {
                    57444
                } else {
                    57450
                }
            }
            NamedKey::Space => 32,
            _ => return Some(None),
        };
        if code > 57440 || (57358..=57360).contains(&code) {
            return if all { suffix(code.to_string(), 'u', None) } else { Some(None) };
        }
        if code != 32 {
            return suffix(code.to_string(), 'u', None);
        }
        if !all && !k.mods.ctrl && !k.mods.alt && !k.mods.win {
            return if k.pressed { None } else { Some(None) };
        }
        return suffix("32".into(), 'u', (all && mode.contains(TermMode::REPORT_ASSOCIATED_TEXT) && k.pressed).then(|| "32".into()));
    }
    let Key::Character(shown) = &k.key else { return None };
    if !all && !k.mods.ctrl && !k.mods.alt && !k.mods.win {
        return if k.pressed { None } else { Some(None) };
    }
    let base = match &k.base {
        Key::Character(c) => c.chars().next()?,
        _ => shown.chars().next()?,
    };
    let base: char = base.to_lowercase().next()?;
    let shifted = shown.chars().next()?;
    let mut code = (base as u32).to_string();
    if mode.contains(TermMode::REPORT_ALTERNATE_KEYS) {
        if k.mods.shift && shifted != base {
            code += &format!(":{}", shifted as u32);
        }
        if let Some(l) = k.latin() {
            code += &format!("{}:{}", if code.contains(':') { "" } else { ":" }, l as u32);
        }
    }
    let text = (all && mode.contains(TermMode::REPORT_ASSOCIATED_TEXT) && k.pressed && !k.mods.ctrl && !k.mods.alt)
        .then(|| shown.chars().map(|c| (c as u32).to_string()).collect::<Vec<_>>().join(":"));
    suffix(code, 'u', text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(s: &str) -> Mods {
        Mods { ctrl: s.contains('c'), alt: s.contains('a'), shift: s.contains('s'), win: false }
    }
    fn ch(c: &str, mods: &str) -> KeyEv {
        KeyEv::press(Key::Character(c.into()), m(mods))
    }
    fn nk(n: NamedKey, mods: &str) -> KeyEv {
        KeyEv::press(Key::Named(n), m(mods))
    }
    fn enc(k: &KeyEv, mode: TermMode) -> String {
        String::from_utf8(encode(k, mode).unwrap_or_default()).unwrap()
    }

    #[test]
    fn legacy() {
        let n = TermMode::NONE;
        for (k, want) in [
            (ch("a", ""), "a"),
            (ch("A", "s"), "A"),
            (ch("é", ""), "é"),
            (ch("c", "c"), "\x03"),
            (ch("x", "a"), "\x1bx"),
            (ch("d", "ca"), "\x1b\x04"),
            (ch("_", "cs"), "\x1f"),
            (nk(NamedKey::Enter, ""), "\r"),
            (nk(NamedKey::Backspace, ""), "\x7f"),
            (nk(NamedKey::Backspace, "c"), "\x08"),
            (nk(NamedKey::Tab, "s"), "\x1b[Z"),
            (nk(NamedKey::Space, "c"), "\0"),
            (nk(NamedKey::Space, ""), " "),
            (nk(NamedKey::ArrowUp, ""), "\x1b[A"),
            (nk(NamedKey::ArrowLeft, "c"), "\x1b[1;5D"),
            (nk(NamedKey::Delete, ""), "\x1b[3~"),
            (nk(NamedKey::Delete, "s"), "\x1b[3;2~"),
            (nk(NamedKey::F1, ""), "\x1bOP"),
            (nk(NamedKey::F5, "c"), "\x1b[15;5~"),
            (nk(NamedKey::Shift, "s"), ""),
        ] {
            assert_eq!(enc(&k, n), want, "{k:?}");
        }
        assert_eq!(enc(&nk(NamedKey::ArrowUp, ""), TermMode::APP_CURSOR), "\x1bOA");
    }

    #[test]
    fn kitty() {
        let d = TermMode::DISAMBIGUATE_ESC_CODES;
        assert_eq!(enc(&ch("a", ""), d), "a");
        assert_eq!(enc(&ch("i", "c"), d), "\x1b[105;5u");
        assert_eq!(enc(&nk(NamedKey::Escape, ""), d), "\x1b[27u");
        assert_eq!(enc(&nk(NamedKey::Enter, ""), d), "\r");
        assert_eq!(enc(&nk(NamedKey::Enter, "s"), d), "\x1b[13;2u");
        assert_eq!(enc(&nk(NamedKey::ArrowUp, ""), d), "\x1b[A");
        assert_eq!(enc(&nk(NamedKey::ArrowUp, "c"), d), "\x1b[1;5A");
        let mut up = ch("a", "c");
        up.pressed = false;
        assert_eq!(enc(&up, d), "");
        assert_eq!(enc(&up, d | TermMode::REPORT_EVENT_TYPES), "\x1b[97;5:3u");
        let all = d | TermMode::REPORT_ALL_KEYS_AS_ESC | TermMode::REPORT_ASSOCIATED_TEXT;
        assert_eq!(enc(&ch("a", ""), all), "\x1b[97;;97u");
    }

    #[test]
    fn shortcuts_work_in_other_alphabets() {
        // Ctrl+C on a Russian layout
        let mut k = ch("с", "c");
        k.code = Some(KeyCode::KeyC);
        assert_eq!(enc(&k, TermMode::NONE), "\x03");
        assert_eq!(enc(&k, TermMode::DISAMBIGUATE_ESC_CODES), "\x1b[1089;5u");
        assert_eq!(enc(&k, TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALTERNATE_KEYS), "\x1b[1089::99;5u");
        assert!(k.names().contains(&"c".to_string()));
        // Dvorak's letters are where it says they are
        let mut k = ch("j", "c");
        k.code = Some(KeyCode::KeyC);
        assert_eq!(enc(&k, TermMode::NONE), "\x0a");
        assert_eq!(k.names(), ["j"]);
    }

    #[test]
    fn binding_names_follow_position_for_symbols() {
        let mut k = ch("!", "cs");
        k.base = Key::Character("1".into());
        k.code = Some(KeyCode::Digit1);
        assert!(k.names().contains(&"1".to_string()));
        assert_eq!(ch("=", "c").names(), ["plus"]);
        assert_eq!(nk(NamedKey::ArrowUp, "").names(), ["up"]);
        assert_eq!(nk(NamedKey::PageUp, "").names(), ["pgup"]);
        assert_eq!(nk(NamedKey::Escape, "").names(), ["escape"]);
    }
}
