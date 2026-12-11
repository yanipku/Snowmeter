/*  X11-only code: window positions, layers (AlwaysOnTop), and KWin's blur property.
    GTK4 has no way to read or set where a window is, and on Wayland no program may, so
    this asks the X server directly. Every function quietly does nothing on Wayland, or
    when libX11 can't be loaded. GTK has deprecated its X11 backend (4.18), so all of it
    is kept in this one file. */

use crate::position::ZPos;
use gdk4_x11::x11::xlib;
use gdk4_x11::{X11Display, X11Surface};
use gtk4::prelude::*;

thread_local! {
    /*  libX11, loaded the first time it's needed. GTK runs on one thread, so a
        thread_local is enough; None if the library isn't there. */
    static XLIB: Option<xlib::Xlib> = xlib::Xlib::open().ok();
}

// The X connection and X window behind a GTK window, if it is an X11 window
fn x11_handles(window: &impl IsA<gtk4::Window>) -> Option<(*mut xlib::Display, xlib::Window)> {
    surface_handles(&window.as_ref().surface()?)
}

// The same, starting from the window's GDK surface
fn surface_handles(surface: &gdk4_x11::gdk::Surface) -> Option<(*mut xlib::Display, xlib::Window)> {
    let surface = surface.clone().downcast::<X11Surface>().ok()?;
    let display = surface.display().downcast::<X11Display>().ok()?;
    /*  Safety: the pointer belongs to GTK's open X connection, which stays open while the
        window exists. We only pass it to Xlib, never free it. */
    let xdisplay = unsafe { display.xdisplay() };
    Some((xdisplay, surface.xid()))
}

/*  The screen position of the window's top-left corner, counted from the primary
    monitor's top-left as on Windows (see monitors::origin [monitors.rs#L68]) */
pub fn position(window: &impl IsA<gtk4::Window>) -> Option<(i32, i32)> {
    let (display, xwindow) = x11_handles(window)?;
    XLIB.with(|x| {
        let x = x.as_ref()?;
        let (mut sx, mut sy, mut child) = (0, 0, 0);
        /*  Safety: display and xwindow are valid (see x11_handles [x11.rs#L19]); the out-pointers are
            our own locals. Converts the window's (0, 0) into root-window (screen) coordinates. */
        let ok = unsafe {
            let root = (x.XDefaultRootWindow)(display);
            (x.XTranslateCoordinates)(display, xwindow, root, 0, 0, &mut sx, &mut sy, &mut child)
        };
        let (ox, oy) = crate::monitors::origin();
        (ok != 0).then_some((sx - ox, sy - oy))
    })
}

/*  Where the pointer is on the screen, counted from the primary monitor's top-left like
    position(). GTK4 only says where it is inside a window, so a drag asks the x server. */
pub fn pointer(window: &impl IsA<gtk4::Window>) -> Option<(i32, i32)> {
    let (display, xwindow) = x11_handles(window)?;
    XLIB.with(|x| {
        let x = x.as_ref()?;
        let (mut root, mut child) = (0, 0);
        let (mut rx, mut ry, mut wx, mut wy, mut buttons) = (0, 0, 0, 0, 0);
        /*  Safety: as in position(). The x server fills in the pointer's screen position
            (rx, ry); the rest it also returns, we don't need. */
        let ok = unsafe {
            (x.XQueryPointer)(display, xwindow, &mut root, &mut child, &mut rx, &mut ry, &mut wx, &mut wy, &mut buttons)
        };
        let (ox, oy) = crate::monitors::origin();
        (ok != 0).then_some((rx - ox, ry - oy))
    })
}

/*  Whether the window manager should do the dragging. Our own drag moves the window at each
    mouse step; GNOME's window manager (Mutter, through XWayland) gets so busy with those moves
    that the drag stutters (seen on a Pi 5), so on GNOME it moves the skin itself, and SnapEdges
    and KeepOnScreen are applied once the skin stops. False for other window managers and when
    not on X11. */
pub fn window_manager_drags(window: &impl IsA<gtk4::Window>) -> bool {
    let Ok(display) = WidgetExt::display(window.as_ref()).downcast::<X11Display>() else { return false };
    // the name the window manager gives itself, e.g. "GNOME Shell", "Xfwm4", "Openbox", "KWin"
    let name = display.screen().window_manager_name().to_lowercase();
    name.contains("gnome") || name.contains("mutter")
}

/*  Moves a window that is already on screen to (x, y), counted from the primary monitor's
    top-left. Does nothing on Wayland. */
pub fn move_to(window: &impl IsA<gtk4::Window>, (x, y): (i32, i32)) {
    let Some((display, xwindow)) = x11_handles(window) else { return };
    let (ox, oy) = crate::monitors::origin();
    move_xwindow(display, xwindow, x + ox, y + oy);
}

/*  Calls `moved` each time the window is moved or resized. X sends a ConfigureNotify event
    for that; during a drag many arrive each second, so the caller should wait for them to stop. */
pub fn on_moved(window: &impl IsA<gtk4::Window>, moved: impl Fn() + 'static) {
    let moved = std::rc::Rc::new(moved);
    window.as_ref().connect_realize(move |w| {
        let Some(surface) = w.surface() else { return };
        let Some((_, xwindow)) = surface_handles(&surface) else { return };
        let Ok(display) = surface.display().downcast::<X11Display>() else { return };
        let moved = moved.clone();
        /*  Safety: GTK passes a valid event for the length of the call, and we only read it.
            XEvent is a C union: the `type_` field says which of its members is filled in. */
        let id = unsafe {
            display.connect_xevent(move |_, event| {
                let event = &*event;
                if event.type_ == xlib::ConfigureNotify && event.configure.window == xwindow {
                    moved();
                }
                gtk4::glib::Propagation::Proceed // let GTK handle the event as usual
            })
        };
        // The listener is on the display, which outlives the window: remove it with the window
        let id = std::cell::Cell::new(Some(id));
        w.connect_unrealize(move |_| {
            if let Some(id) = id.take() {
                display.disconnect(id);
            }
        });
    });
}

/*  Moves the window to (x, y) once it is really on screen, and again once the window
    manager has taken it over: some window managers, such as GNOME's Mutter, place a 
    new window themselves after it is shown and undo the first move. With no window
    manager (a bare Xephyr), only the first move happens.
    (x, y) count from the primary monitor's top-left, as position() returns them. */
pub fn move_when_shown(window: &impl IsA<gtk4::Window>, x: i32, y: i32) {
    let go = move |display: *mut xlib::Display, xwindow: xlib::Window| {
        let (ox, oy) = crate::monitors::origin();
        move_xwindow(display, xwindow, x + ox, y + oy);
    };
    when_shown(window, go);
    when_managed(window, go);
}

/* Once the window manager has the window, asks it to keep it above or below other
    windows (AlwaysOnTop), and to leave it out of the taskbar and the workspace switcher,
    as Rainmeter skins are on Windows. X11 has no "topmost" or "on desktop" level of its
    own, so Topmost is the same as OnTop, and OnDesktop the same as Bottom. */
pub fn set_z_pos_when_managed(window: &impl IsA<gtk4::Window>, z: ZPos) {
    when_managed(window, move |display, xwindow| send_states(display, xwindow, z));
}

// The states set_z_pos_when_managed asks for, sent again by restore_when_shown
fn send_states(display: *mut xlib::Display, xwindow: xlib::Window, z: ZPos) {
    if let Some(level) = level_state(z) {
        change_states(display, xwindow, ADD, level, None);
    }
    change_states(display, xwindow, ADD, "_NET_WM_STATE_SKIP_TASKBAR", Some("_NET_WM_STATE_SKIP_PAGER"));
}

/*  Hiding way B (no compositor): a window shown again after set_visible(false) is new to
    the window manager, which may place it elsewhere and forgets its states. So once the
    window manager has it again (WM_STATE, as in when_managed), it goes back to (x, y) and
    its states are sent again. Call it just before showing the window. With no window
    manager nothing moves it (the X server keeps its place) and WM_STATE never comes, so
    we stop listening after 5 seconds. */
pub fn restore_when_shown(window: &impl IsA<gtk4::Window>, (x, y): (i32, i32), z: ZPos) {
    let Some(surface) = window.as_ref().surface() else { return };
    let Some((xdisplay, xwindow)) = surface_handles(&surface) else { return };
    let Ok(display) = surface.display().downcast::<X11Display>() else { return };
    let Some(wm_state) = intern_atom(xdisplay, "WM_STATE") else { return };
    // the listener's ticket, shared so that it can remove itself, or the timer can
    let ticket = std::rc::Rc::new(std::cell::Cell::new(None));
    let (own, done) = (display.clone(), ticket.clone());
    // Safety: as in when_managed
    let id = unsafe {
        display.connect_xevent(move |_, event| {
            let event = &*event;
            if event.type_ == xlib::PropertyNotify
                && event.property.window == xwindow
                && event.property.atom == wm_state
                && event.property.state == xlib::PropertyNewValue
            {
                let (ox, oy) = crate::monitors::origin();
                move_xwindow(xdisplay, xwindow, x + ox, y + oy);
                send_states(xdisplay, xwindow, z);
                if let Some(id) = done.take() {
                    own.disconnect(id);
                }
            }
            gtk4::glib::Propagation::Proceed
        })
    };
    ticket.set(Some(id));
    gtk4::glib::timeout_add_local_once(std::time::Duration::from_secs(5), move || {
        if let Some(id) = ticket.take() {
            display.disconnect(id);
        }
    });
}

/*  Moves a shown window from AlwaysOnTop `old` to `new` (!ZPos): takes the old state off,
    then puts the new one on */
pub fn change_z_pos(window: &impl IsA<gtk4::Window>, old: ZPos, new: ZPos) {
    let Some((display, xwindow)) = x11_handles(window) else { return };
    if let Some(state) = level_state(old) {
        change_states(display, xwindow, REMOVE, state, None);
    }
    if let Some(state) = level_state(new) {
        change_states(display, xwindow, ADD, state, None);
    }
}

// The _NET_WM_STATE for an AlwaysOnTop value, if any
fn level_state(z: ZPos) -> Option<&'static str> {
    match z {
        ZPos::OnTop | ZPos::Topmost => Some("_NET_WM_STATE_ABOVE"),
        ZPos::Bottom | ZPos::OnDesktop => Some("_NET_WM_STATE_BELOW"),
        ZPos::Normal => None,
    }
}

// What change_states asks for (EWMH's _NET_WM_STATE_REMOVE and _NET_WM_STATE_ADD)
const REMOVE: std::ffi::c_long = 0;
const ADD: std::ffi::c_long = 1;

/*  KWin's blur behind the window (Blur=1). The rectangles [x, y, w, h], in window pixels,
    go into the window's _KDE_NET_WM_BLUR_BEHIND_REGION property: an empty list means the 
    whole window, and None deletes the property, which turns blur off. window managers
    without blur ignore it. For x11 windows only. */
pub fn set_blur(window: &impl IsA<gtk4::Window>, rects: Option<&[[i32; 4]]>) {
    let Some((display, xwindow)) = x11_handles(window) else { return };
    let Some(atom) = intern_atom(display, "_KDE_NET_WM_BLUR_BEHIND_REGION") else { return };
    XLIB.with(|lib| {
        let Some(lib) = lib.as_ref() else { return };
        /*  Safety: as in position(). Xlib reads 'data' during the call only, and wants
            32-bit property data as c longs, one per number. */
        unsafe {
            match rects {
                Some(rects) => {
                    let data: Vec<std::ffi::c_long> = rects.iter().flatten().map(|&n| n.into()).collect();
                    let mode = xlib::PropModeReplace;
                    (lib.XChangeProperty)(display, xwindow, atom, xlib::XA_CARDINAL, 32, mode, data.as_ptr().cast(), data.len() as i32);
                }
                None => {
                    (lib.XDeleteProperty)(display, xwindow, atom);
                }
            }
            (lib.XFlush)(display);
        }
    });
}

/*  Runs `f` once, when the window is really on screen. The window manager sets a new
    window up as it appears, so a move made before that can be undone;
    GTK sets the surface's "mapped" property when it asks for the window to be shown. */
fn when_shown(window: &impl IsA<gtk4::Window>, f: impl Fn(*mut xlib::Display, xlib::Window) + 'static) {
    let f = std::rc::Rc::new(f);
    // The surface exists from "realize" on, which comes just before the window is shown
    window.as_ref().connect_realize(move |w| {
        let Some(surface) = w.surface() else { return };
        let done = std::cell::Cell::new(false);
        let f = f.clone();
        surface.connect_mapped_notify(move |s| {
            // Only the first time: later the user may have dragged it elsewhere
            if s.is_mapped() && !done.replace(true) {
                if let Some((display, xwindow)) = surface_handles(s) {
                    f(display, xwindow);
                }
            }
        });
    });
}

/*  Runs `f` once, when the window manager has taken the window over. "Mapped" (above) is
    too early for that: the window manager then rewrites the window's states and drops
    what we asked for. The X11 rules (ICCCM) say a window manager puts a WM_STATE property
    on each window it takes over, and X tells us when a property changes, so we wait for that.
    With no window manager, WM_STATE never comes and `f` never runs. */
fn when_managed(window: &impl IsA<gtk4::Window>, f: impl Fn(*mut xlib::Display, xlib::Window) + 'static) {
    let f = std::rc::Rc::new(f);
    window.as_ref().connect_realize(move |w| {
        let Some(surface) = w.surface() else { return };
        let Some((xdisplay, xwindow)) = surface_handles(&surface) else { return };
        let Ok(display) = surface.display().downcast::<X11Display>() else { return };
        let Some(wm_state) = intern_atom(xdisplay, "WM_STATE") else { return };
        let f = f.clone();
        let done = std::cell::Cell::new(false);
        // Safety: as in on_moved. `property` is the member filled in for PropertyNotify.
        let id = unsafe {
            display.connect_xevent(move |_, event| {
                let event = &*event;
                if event.type_ == xlib::PropertyNotify
                    && event.property.window == xwindow
                    && event.property.atom == wm_state
                    && event.property.state == xlib::PropertyNewValue
                    && !done.replace(true)
                {
                    f(xdisplay, xwindow);
                }
                gtk4::glib::Propagation::Proceed
            })
        };
        let id = std::cell::Cell::new(Some(id));
        w.connect_unrealize(move |_| {
            if let Some(id) = id.take() {
                display.disconnect(id);
            }
        });
    });
}

// The X server's number (atom) for a name. None if libX11 couldn't be loaded.
fn intern_atom(display: *mut xlib::Display, name: &str) -> Option<xlib::Atom> {
    XLIB.with(|lib| {
        let lib = lib.as_ref()?;
        // Our names are constants with no NUL in them, so CString::new can't fail
        let name = std::ffi::CString::new(name).unwrap();
        /*  Safety: display is valid (see x11_handles [x11.rs#L19]); name is a NUL-terminated string
            that lives until the call returns. 0 = create the atom if it doesn't exist yet. */
        Some(unsafe { (lib.XInternAtom)(display, name.as_ptr(), 0) })
    })
}

/*  Asks the window manager to add (ADD) or take off (REMOVE) one or two states of a managed window.
    A program may not change that property itself once the window is managed: the
    standard (EWMH) says to send the window manager a ClientMessage on the root window. */
fn change_states(display: *mut xlib::Display, xwindow: xlib::Window, how: std::ffi::c_long, first: &str, second: Option<&str>) {
    let atom = |name: &str| intern_atom(display, name).unwrap_or(0) as std::ffi::c_long;
    let mut message = xlib::XClientMessageEvent {
        type_: xlib::ClientMessage,
        serial: 0,
        send_event: 1,
        display,
        window: xwindow,
        message_type: atom("_NET_WM_STATE") as xlib::Atom,
        format: 32, // the data is five 32-bit numbers ("longs")
        data: xlib::ClientMessageData::new(),
    };
    let data = message.data.as_longs_mut();
    data[0] = how;
    data[1] = atom(first);
    data[2] = second.map_or(0, atom);
    data[3] = 1; // the request comes from a normal program
    let mut event = xlib::XEvent::from(message);
    XLIB.with(|lib| {
        let Some(lib) = lib.as_ref() else { return };
        // Safety: as in position(); the event is our own local, which XSendEvent only reads.
        unsafe {
            let root = (lib.XDefaultRootWindow)(display);
            let mask = xlib::SubstructureRedirectMask | xlib::SubstructureNotifyMask;
            (lib.XSendEvent)(display, root, 0, mask, &mut event);
            (lib.XFlush)(display);
        }
    });
}

fn move_xwindow(display: *mut xlib::Display, xwindow: xlib::Window, x: i32, y: i32) {
    XLIB.with(|lib| {
        let Some(lib) = lib.as_ref() else { return };
        // Safety: as in position(). XFlush sends the request now instead of waiting.
        unsafe {
            (lib.XMoveWindow)(display, xwindow, x, y);
            (lib.XFlush)(display);
        }
    });
}
