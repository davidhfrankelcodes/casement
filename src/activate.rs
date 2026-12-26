//! Coming to the front on Wayland, where a window can't just take the focus. The program the user
//! is using gets a token from the compositor and passes it on, and a window can trade that in.
//! winit only does this for windows that are new.

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, backend};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::{self, XdgActivationV1};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

/// The token this process was started with, by a launcher or a keyboard shortcut.
pub fn given() -> Option<String> {
    ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"].iter().find_map(|k| std::env::var(k).ok()).filter(|t| !t.is_empty())
}

pub struct Activator {
    conn: Connection,
    protocol: XdgActivationV1,
    surface: WlSurface,
}

impl Activator {
    /// `None` when not on Wayland, or if the compositor has nothing for this.
    ///
    /// # Safety
    /// The window has to outlive this.
    pub unsafe fn new(window: &(impl HasWindowHandle + HasDisplayHandle)) -> Option<Self> {
        let (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(w)) =
            (window.display_handle().ok()?.as_raw(), window.window_handle().ok()?.as_raw())
        else {
            return None;
        };
        let conn = Connection::from_backend(unsafe { backend::Backend::from_foreign_display(d.display.as_ptr().cast()) });
        let id = unsafe { backend::ObjectId::from_ptr(WlSurface::interface(), w.surface.as_ptr().cast()) }.ok()?;
        let surface = WlSurface::from_id(&conn, id).ok()?;
        let (globals, queue) = registry_queue_init::<Quiet>(&conn).ok()?;
        let protocol = globals.bind(&queue.handle(), 1..=1, ()).ok()?;
        Some(Activator { conn, protocol, surface })
    }

    pub fn activate(&self, token: String) {
        self.protocol.activate(token, &self.surface);
        let _ = self.conn.flush();
    }
}

/// Nothing we use here has events.
struct Quiet;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Quiet {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<XdgActivationV1, ()> for Quiet {
    fn event(_: &mut Self, _: &XdgActivationV1, _: xdg_activation_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
