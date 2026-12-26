//! Whether the desktop is set to light or dark, which winit can't tell on Wayland.

use std::future::poll_fn;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use zbus::export::futures_core::Stream;
use zbus::{Connection, OwnedVariant, Proxy, Variant};

static LIGHT: AtomicBool = AtomicBool::new(false);
const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";

pub fn light() -> bool {
    LIGHT.load(Relaxed)
}

/// Keep up with the desktop's setting from now on.
pub fn watch(changed: impl Fn() + Send + 'static) {
    static START: Once = Once::new();
    if cfg!(test) {
        return;
    }
    START.call_once(|| {
        std::thread::spawn(move || {
            if let Ok(r) = tokio::runtime::Builder::new_current_thread().enable_io().build() {
                // Without a portal there is nothing to follow
                let _ = r.block_on(follow(changed));
            }
        });
    });
}

async fn follow(changed: impl Fn()) -> zbus::Result<()> {
    let set = |v: OwnedVariant| {
        if let Some(n) = number(v) {
            let gnome = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d == "GNOME"));
            if LIGHT.swap(is_light(n, gnome), Relaxed) != is_light(n, gnome) {
                changed();
            }
        }
    };
    let bus = Connection::session().await?;
    let portal =
        Proxy::new(&bus, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings").await?;
    let mut signals = Box::pin(portal.receive_signal("SettingChanged").await?);
    set(portal.call("Read", &(NAMESPACE, KEY)).await?);
    while let Some(m) = poll_fn(|cx| signals.as_mut().poll_next(cx)).await {
        if let Ok((namespace, key, v)) = m.body().deserialize::<(String, String, OwnedVariant)>()
            && namespace == NAMESPACE
            && key == KEY
        {
            set(v);
        }
    }
    Ok(())
}

/// The portal wraps the answer to `Read` once more than it should.
fn number(v: OwnedVariant) -> Option<u32> {
    match &*v {
        Variant::Variant(inner) => inner.downcast_ref().ok(),
        v => v.downcast_ref().ok(),
    }
}

/// 1 is dark and 2 is light. 0 means no preference, which is what GNOME calls its light style.
fn is_light(n: u32, gnome: bool) -> bool {
    n == 2 || (n == 0 && gnome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_setting() {
        let one = |v: Variant| number(v.try_into().unwrap());
        assert_eq!(one(Variant::U32(2)), Some(2));
        assert_eq!(one(Variant::Variant(Box::new(Variant::U32(1)))), Some(1));
        assert_eq!(one(Variant::from("dark")), None);
        assert!(is_light(2, false) && is_light(0, true) && !is_light(0, false) && !is_light(1, true));
    }
}
