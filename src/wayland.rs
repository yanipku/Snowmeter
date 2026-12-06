/*  Wayland-only code. GTK covers most of Wayland itself; this holds what it doesn't:
    - Window positions on Wayland. Wayland doesn't let a normal window choose where it goes,
      but desktop widgets and panels can use the "layer shell" protocol: the window belongs
      to one monitor, is stuck to its top and left edges, and margins say how far from them.
      So a position here is a monitor plus two margins, and we always know it, because we set it.
      GNOME has no layer shell: there, and on X11, setup() returns false and nothing changes. 
    - Blur behind the window on KDE Plasma, through KDE's blur protocol
      (org_kde_kwin_blur_manager). Other Wayland desktops don't offer it; then nothing happens.
    - Marks: asking the compositor to tell us once it has done what we sent it (sush as a
      move), so a drag can count from where the window realy is. */
use crate::position::ZPos;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use gdk4_wayland::prelude::*;
use gdk4_wayland::{WaylandDisplay, WaylandSurface};
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use wayland_client::globals::{registry_queue_init, GlobalList, GlobalListContents};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::{wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry::WlRegistry};
use wayland_client::backend::ObjectId;
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_plasma::blur::client::org_kde_kwin_blur::OrgKdeKwinBlur;
use wayland_protocols_plasma::blur::client::org_kde_kwin_blur_manager::OrgKdeKwinBlurManager;

/*  ----------Position-----------------
    Makes `window` a layer-shell window at (x, y), counted from the primary monitor's
    top-left like WindowX/WindowY, on the layer that matches AlwaysOnTop.
    Must run before the window is shown.
    Returns false (and does nothing) when the desktop has no layer shell. */
pub fn setup(window: &impl IsA<gtk4::Window>, pos: (i32, i32), z: ZPos) -> bool {
    let window = window.as_ref();
    // is_supported() prints a CRITICAL warning when asked on X11, so don't ask there
    if WidgetExt::display(window).is::<gdk4_x11::X11Display>() || !gtk4_layer_shell::is_supported() {
        return false;
    }
    window.init_layer_shell();
    window.set_namespace(Some("snowmeter")); // a name the desktop can use in its own rules
    window.set_layer(layer(z));
    window.set_keyboard_mode(KeyboardMode::None); // skins don't take typing
    // -1: don't move out of the way of panels, so margins count from the monitor's real edge
    window.set_exclusive_zone(-1);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Left, true);
    move_to(window, pos, true);
    true
}

/*  Moves a shown layer-shell window to the layer for `z` (!ZPos). Returns false, doing
    nothing, for any other window. */
pub fn set_z_pos(window: &impl IsA<gtk4::Window>, z: ZPos) -> bool {
    let window = window.as_ref();
    if !window.is_layer_window() {
        return false;
    }
    window.set_layer(layer(z));
    true
}

/*  The layer for an AlwaysOnTop value. Layer windows are never mixed in with normal ones,
    only under them all (Bottom) or over them all (Top), so Normal has to be Bottom.
    The desktop values aren't Background: wallpaper programs draw there and would cover us. */
fn layer(z: ZPos) -> Layer {
    match z {
        ZPos::OnDesktop | ZPos::Bottom | ZPos::Normal => Layer::Bottom,
        ZPos::OnTop => Layer::Top,
        ZPos::Topmost => Layer::Overlay,
    }
}

/*  Moves a layer-shell window so its top-left corner is at (x, y), counted from the primary
    monitor's top-left. With 'pick_monitor' , it goes on the monitor that holds that point
    (else the primary). Without it (during a drag), it stays on its monitor, even past the 
    edge: changing monitor hides and shows the window again, which breaks a drag. */
pub fn move_to(window: &impl IsA<gtk4::Window>, (x, y): (i32, i32), pick_monitor: bool) {
    let window = window.as_ref();
    let (ox, oy) = crate::monitors::origin();
    // Back into GTK's coordinates, where the monitors' rectangles are
    let (gx, gy) = (x + ox, y + oy);
    let monitors = crate::monitors::gtk_monitors();
    let current = window.monitor().filter(|_| !pick_monitor);
    let monitor = current.or_else(|| {
        monitors.iter().find(|m| m.geometry().contains_point(gx, gy)).or(monitors.first()).cloned()
    });
    let Some(monitor) = monitor else { return };
    let r = monitor.geometry();
    // only when it changes: each change hides and shows the window again
    if window.monitor().as_ref() != Some(&monitor) {
        window.set_monitor(Some(&monitor));
    }
    window.set_margin(Edge::Left, gx - r.x());
    window.set_margin(Edge::Top, gy - r.y());
}

/*  Where a layer-shell window's top-left corner is, counted from the primary monitor's
    top-left. None for any other window. */
pub fn position(window: &impl IsA<gtk4::Window>) -> Option<(i32, i32)> {
    let window = window.as_ref();
    if !window.is_layer_window() {
        return None;
    }
    let r = window.monitor()?.geometry();
    let (ox, oy) = crate::monitors::origin();
    Some((r.x() + window.margin(Edge::Left) - ox, r.y() + window.margin(Edge::Top) - oy))
}

/*  -----------Our onw line to the compositor-------------------
    GTK talks to the compositor for us, but has no call for KDE's blur or for marks. For 
    those we share GTK's connection, with our onw queue for the answers. Made once, on first
    use. Fields that are None: this compositor doesn't offer that.*/
struct Wl {
    conn: Connection,
    queue: RefCell<EventQueue<Replies>>,
    qh: QueueHandle<Replies>,
    // What the answers have told us so far (filled in when the queue is read)
    replies: RefCell<Replies>,
    // The number of the last mark sent
    last_mark: Cell<u32>,
    globals: GlobalList,
    compositor: Option<WlCompositor>,
    blur_manager: RefCell<Option<(u32, OrgKdeKwinBlurManager)>>,
    // Each window's blur object, by its Wayland surface
    blurs: RefCell<HashMap<ObjectId, OrgKdeKwinBlur>>,
}

thread_local! {
    // None: not on Wayland. GTK Runs on one thread, so thread_local is enough.
    static WL: OnceCell<Option<Wl>> = const {OnceCell::new() };
}

// Runs f with our connection, made the first time. None (f isn't run) when not on Wayland.
fn with_wl<T>(f: impl FnOnce(&Wl) -> T) -> Option<T> {
    WL.with(|wl| wl.get_or_init(connect).as_ref().map(f))
}

fn connect () -> Option<Wl> {
    let display = gtk4::gdk::Display::default()?.downcast::<WaylandDisplay>().ok()?;
    // GTK'S own connection to the compositor, shared with it
    let conn = Connection::from_backend(display.wl_display()?.backend().upgrade()?);
    let (globals, queue) = registry_queue_init::<Replies>(&conn).ok()?;
    let qh = queue.handle();
    Some(Wl {
        compositor: globals.bind(&qh, 1..=4, ()).ok(),
        blur_manager: RefCell::default(),
        globals,
        conn,
        queue: RefCell::new(queue),
        qh,
        replies: RefCell::default(),
        last_mark: Cell::new(0),
        blurs: RefCell::default(),
    })
}

/*  -----------Marks-----------------
    Asks the compositor to answer once it has handled everything sent before (by us and by 
    GTK, such as a move). the compositor handles requests in order, so once a mark is 
    answered, every move sent before it is on screen. Returns the mark's number, or None
    when not on Wayland. */
pub fn mark() -> Option<u32> {
    with_wl(|wl| {
        let n = wl.last_mark.get() + 1;
        wl.last_mark.set(n);
        wl.conn.display().sync(&wl.qh, n);
        let _ = wl.conn.flush();
        n
    })
}

/*  The newest mark the compositor has answered (0: none yet). GTK reads everything the 
    compositor send, ours included; this only handles the answers already read, without
    waiting for more. */
pub fn answered() -> u32 {
    with_wl(|wl| {
        read_replies(wl);
        wl.replies.borrow().answered
    })
    .unwrap_or(0)
}

// Handles what the compositor has sent us so far, without waiting for more
fn read_replies(wl: &Wl) {
    let _ = wl.queue.borrow_mut().dispatch_pending(&mut wl.replies.borrow_mut());
}

/*  ------------Blur-----------------
    The rectangles [x, y, w, h], in window pixels, as for x11::set_blur: an empty list
    means the whole window, and None turns blur off. For Wayland windows only. */
pub fn set_blur(window: &impl IsA<gtk4::Window>, rects: Option<&[[i32; 4]]>) {
    let window = window.as_ref();
    let Some(surface) = window.surface().and_then(|s| s.downcast::<WaylandSurface>().ok()) else { return };
    let Some(wl_surface) = surface.wl_surface() else { return };
    with_wl(|wl| {
        let (Some(manager), Some(compositor)) = (blur_manager(wl), &wl.compositor) else { return };
        match rects {
            None => {
                manager.unset(&wl_surface);
                if let Some(blur) = wl.blurs.borrow_mut().remove(&wl_surface.id()) {
                    blur.release();
                }
            }
            Some(rects) => {
                // This window's blur object, made the first time
                let mut blurs = wl.blurs.borrow_mut();
                let blur = blurs
                    .entry(wl_surface.id())
                    .or_insert_with(|| manager.create(&wl_surface, &wl.qh, ()));
                if rects.is_empty() {
                    blur.set_region(None); // no region: the whole window
                } else {
                    let region = compositor.create_region(&wl.qh, ());
                    for &[x, y, w, h] in rects {
                        region.add(x, y, w, h);
                    }
                    blur.set_region(Some(&region));
                    region.destroy(); // done with it; the blur keeps its own copy
                }
                blur.commit();
            }
        }
        let _ = wl.conn.flush();
    });
    // The compositor applies it with the window's next frame
    window.queue_draw();
}

/*  KDE's blur manager, if the compositor offers it right now. KWin offers it only while
    its Blur effect is turned on, so the list is checked each time: the manager is taken
    when it shows up and dropped when it goes. */
fn blur_manager(wl: &Wl) -> Option<OrgKdeKwinBlurManager> {
    read_replies(wl); // brings the list up to date
    let interface = OrgKdeKwinBlurManager::interface().name;
    let name = wl.globals.contents().with_list(|list| {
        list.iter().find(|g| g.interface == interface).map(|g| g.name)
    });
    let mut current = wl.blur_manager.borrow_mut();
    if current.as_ref().map(|(n, _)| *n) != name {
        /*  Gone, or a new one: the old blur objects died with the old manager. only forget
            them; asking a dead object to do anything would be an error. */
        wl.blurs.borrow_mut().clear();
        *current = name.map(|n| (n, wl.globals.registry().bind(n, 1, &wl.qh, ())));
    }
    current.as_ref().map(|(_, manager)| manager.clone())
}

/*  Wayland asks for a handler for each kind of object we create. Only the answers to marks
    matter to us; the rest ignore what they get. */
#[derive(Default)]
struct Replies {
    answered: u32, // the newest mark answered
}

impl Dispatch<WlCallback, u32> for Replies {
    fn event(replies: &mut Self, _: &WlCallback, event: wl_callback::Event, mark: &u32, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event {
            replies.answered = replies.answered.max(*mark);
        }
    }
}
impl Dispatch<WlRegistry, GlobalListContents> for Replies {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>,) {}
}
delegate_noop!(Replies: ignore WlCompositor);
delegate_noop!(Replies: ignore WlRegion);
delegate_noop!(Replies: ignore OrgKdeKwinBlurManager);
delegate_noop!(Replies: ignore OrgKdeKwinBlur);