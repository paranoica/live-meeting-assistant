//! Low-level X11 window properties the windowing library does not expose.

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, PropMode,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// Atom read by the patched Mutter in `apps/mutter-patch`.
pub const HIDE_ATOM: &str = "_LMA_HIDE_FROM_SCREENCAST";

/// The overlay window as X sees it.
pub struct XWindow {
    conn: RustConnection,
    xid: u32,
    root: u32,
    opacity_atom: Atom,
}

impl XWindow {
    /// Opens a connection for the window and, when asked, marks it for exclusion from screen
    /// casts.
    ///
    /// # Errors
    /// When the X server lacks the SHAPE extension or the requests fail.
    pub fn new(xid: u32, hide_from_screencast: bool) -> anyhow::Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        conn.extension_information(shape::X11_EXTENSION_NAME)?
            .ok_or_else(|| anyhow::anyhow!("X server has no SHAPE extension"))?;
        let root = conn.setup().roots[screen].root;
        if hide_from_screencast {
            let atom = conn.intern_atom(false, HIDE_ATOM.as_bytes())?.reply()?.atom;
            conn.change_property32(PropMode::REPLACE, xid, atom, AtomEnum::CARDINAL, &[1])?
                .check()?;
        }
        let opacity_atom = conn.intern_atom(false, b"_NET_WM_WINDOW_OPACITY")?.reply()?.atom;
        conn.flush()?;
        Ok(Self { conn, xid, root, opacity_atom })
    }

    /// Click-through empties the input shape, so pointer events fall through to the window
    /// below; turning it off restores the default shape (the whole window).
    ///
    /// # Errors
    /// When the request fails.
    pub fn set_click_through(&self, on: bool) -> anyhow::Result<()> {
        if on {
            self.conn
                .shape_rectangles(
                    shape::SO::SET,
                    shape::SK::INPUT,
                    ClipOrdering::UNSORTED,
                    self.xid,
                    0,
                    0,
                    &[],
                )?
                .check()?;
        } else {
            self.conn
                .shape_mask(shape::SO::SET, shape::SK::INPUT, self.xid, 0, 0, x11rb::NONE)?
                .check()?;
        }
        Ok(())
    }

    /// Whole-window opacity applied by the compositor; it works where the GPU surface has no
    /// alpha channel. Mutter reads it for override-redirect windows too.
    ///
    /// # Errors
    /// When the request fails.
    pub fn set_opacity(&self, opacity: f32) -> anyhow::Result<()> {
        if opacity >= 1.0 {
            self.conn.delete_property(self.xid, self.opacity_atom)?.check()?;
        } else {
            let value = (f64::from(opacity.clamp(0.0, 1.0)) * f64::from(u32::MAX)) as u32;
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    self.xid,
                    self.opacity_atom,
                    AtomEnum::CARDINAL,
                    &[value],
                )?
                .check()?;
        }
        Ok(())
    }

    /// Pointer position on the screen; window-relative positions jump while the window moves.
    ///
    /// # Errors
    /// When the request fails.
    pub fn pointer(&self) -> anyhow::Result<(i32, i32)> {
        let r = self.conn.query_pointer(self.root)?.reply()?;
        Ok((i32::from(r.root_x), i32::from(r.root_y)))
    }

    /// # Errors
    /// When the request fails.
    pub fn move_to(&self, x: i32, y: i32) -> anyhow::Result<()> {
        self.conn.configure_window(self.xid, &ConfigureWindowAux::new().x(x).y(y))?;
        self.conn.flush()?;
        Ok(())
    }
}
