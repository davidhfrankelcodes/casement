//! Clipboard access. Tests use an in-memory one so they never touch the real desktop clipboard.

use eframe::egui;
use std::cell::RefCell;

#[cfg(not(test))]
thread_local!(static CLIP: RefCell<Option<arboard::Clipboard>> = RefCell::new(arboard::Clipboard::new().ok()));
#[cfg(test)]
thread_local!(static CLIP: RefCell<String> = const { RefCell::new(String::new()) });

#[cfg(test)]
pub fn set(_: &egui::Context, text: String, _html: Option<String>) {
    CLIP.with(|c| *c.borrow_mut() = text);
}
#[cfg(test)]
pub fn get(_: &egui::Context) -> Option<String> {
    CLIP.with(|c| Some(c.borrow().clone()))
}
#[cfg(test)]
pub fn set_primary(_: String) {}
#[cfg(test)]
pub fn get_primary() -> Option<String> {
    None
}

#[cfg(not(test))]
pub fn set(ctx: &egui::Context, text: String, html: Option<String>) {
    let ok = CLIP.with(|c| {
        c.borrow_mut().as_mut().is_some_and(|c| match html {
            Some(h) => c.set_html(h, Some(text.clone())).is_ok(),
            None => c.set_text(text.clone()).is_ok(),
        })
    });
    if !ok {
        ctx.copy_text(text);
    }
}

/// `None` means the text will arrive later as an egui paste event.
#[cfg(not(test))]
pub fn get(ctx: &egui::Context) -> Option<String> {
    let r = CLIP.with(|c| c.borrow_mut().as_mut().map(|c| c.get_text().unwrap_or_default()));
    if r.is_none() {
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }
    r
}

#[cfg(not(test))]
pub fn set_primary(text: String) {
    use arboard::{LinuxClipboardKind, SetExtLinux};
    CLIP.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            let _ = c.set().clipboard(LinuxClipboardKind::Primary).text(text);
        }
    });
}

#[cfg(not(test))]
pub fn get_primary() -> Option<String> {
    use arboard::{GetExtLinux, LinuxClipboardKind};
    CLIP.with(|c| c.borrow_mut().as_mut()?.get().clipboard(LinuxClipboardKind::Primary).text().ok())
}
