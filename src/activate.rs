//! Coming to the front on Wayland, where a window can't just take the focus. The program the user
//! is using gets a token from the compositor and passes it on, and a window can trade that in.
//! winit only does this for windows that are new.

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::{wl_registry, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, backend};
use wayland_protocols::xdg::activation::v1::client::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::{self, XdgActivationV1},
};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

/// The token this process was started with, by a launcher or a keyboard shortcut.
pub fn given() -> Option<String> {
    ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"].iter().find_map(|k| std::env::var(k).ok()).filter(|t| !t.is_empty())
}

pub struct Activator {
    conn: Connection,
    protocol: XdgActivationV1,
    surface: WlSurface,
    seat: Option<WlSeat>,
    queue: EventQueue<Heard>,
    heard: Heard,
}

/// What the compositor told us.
#[derive(Default)]
struct Heard {
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    /// Of the last key or click in this window. It proves that the user is here, and winit keeps its
    /// own to itself.
    serial: Option<u32>,
    token: Option<String>,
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
        let (globals, queue) = registry_queue_init::<Heard>(&conn).ok()?;
        let protocol = globals.bind(&queue.handle(), 1..=1, ()).ok()?;
        let seat = globals.bind(&queue.handle(), 1..=5, ()).ok();
        let _ = conn.flush();
        Some(Activator { conn, protocol, surface, seat, queue, heard: Heard::default() })
    }

    /// Take in what arrived since the last time. Call this often, or it piles up.
    pub fn listen(&mut self) {
        let _ = self.queue.dispatch_pending(&mut self.heard);
        let _ = self.conn.flush();
    }

    pub fn activate(&self, token: String) {
        self.protocol.activate(token, &self.surface);
        let _ = self.conn.flush();
    }

    /// A token for another window to come forward with. The compositor decides what it's worth, which
    /// is usually nothing unless the user is in this window.
    pub fn request(&mut self) -> Option<String> {
        self.listen();
        self.heard.token = None;
        let token = self.protocol.get_activation_token(&self.queue.handle(), ());
        token.set_surface(&self.surface);
        if let (Some(serial), Some(seat)) = (self.heard.serial, &self.seat) {
            token.set_serial(serial, seat);
        }
        token.commit();
        let answered = self.queue.roundtrip(&mut self.heard);
        token.destroy();
        let _ = self.conn.flush();
        answered.ok()?;
        self.heard.token.take().filter(|t| !t.is_empty())
    }
}

impl Dispatch<WlSeat, ()> for Heard {
    fn event(h: &mut Self, seat: &WlSeat, e: wl_seat::Event, _: &(), _: &Connection, queue: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(has) } = e else { return };
        // Asking for one that was never there is an error that ends the program
        if !has.contains(wl_seat::Capability::Keyboard) {
            h.keyboard.take().filter(|k| k.version() >= 3).inspect(WlKeyboard::release);
        } else if h.keyboard.is_none() {
            h.keyboard = Some(seat.get_keyboard(queue, ()));
        }
        if !has.contains(wl_seat::Capability::Pointer) {
            h.pointer.take().filter(|p| p.version() >= 3).inspect(WlPointer::release);
        } else if h.pointer.is_none() {
            h.pointer = Some(seat.get_pointer(queue, ()));
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Heard {
    fn event(h: &mut Self, _: &WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_keyboard::Event::Enter { serial, .. } | wl_keyboard::Event::Key { serial, .. } = e {
            h.serial = Some(serial);
        }
    }
}

impl Dispatch<WlPointer, ()> for Heard {
    fn event(h: &mut Self, _: &WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_pointer::Event::Button { serial, .. } = e {
            h.serial = Some(serial);
        }
    }
}

impl Dispatch<XdgActivationTokenV1, ()> for Heard {
    fn event(h: &mut Self, _: &XdgActivationTokenV1, e: xdg_activation_token_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_activation_token_v1::Event::Done { token } = e {
            h.token = Some(token);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Heard {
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
impl Dispatch<XdgActivationV1, ()> for Heard {
    fn event(_: &mut Self, _: &XdgActivationV1, _: xdg_activation_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
