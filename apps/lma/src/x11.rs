//! Low-level X11 properties the windowing library does not expose.

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{AtomEnum, ClipOrdering, ConnectionExt as _, PropMode};
use x11rb::wrapper::ConnectionExt as _;

/// Atom read by the patched Mutter in `apps/mutter-patch`.
pub const HIDE_ATOM: &str = "_LMA_HIDE_FROM_SCREENCAST";

/// Empties the window's input shape (pointer events fall through to whatever is below) and,
/// when asked, marks it for exclusion from screen casts.
///
/// # Errors
/// When the X server lacks the SHAPE extension or the requests fail.
pub fn make_click_through(xid: u32, hide_from_screencast: bool) -> anyhow::Result<()> {
    let (conn, _) = x11rb::connect(None)?;
    conn.extension_information(shape::X11_EXTENSION_NAME)?
        .ok_or_else(|| anyhow::anyhow!("X server has no SHAPE extension"))?;
    conn.shape_rectangles(
        shape::SO::SET,
        shape::SK::INPUT,
        ClipOrdering::UNSORTED,
        xid,
        0,
        0,
        &[],
    )?
    .check()?;
    if hide_from_screencast {
        let atom = conn.intern_atom(false, HIDE_ATOM.as_bytes())?.reply()?.atom;
        conn.change_property32(PropMode::REPLACE, xid, atom, AtomEnum::CARDINAL, &[1])?.check()?;
    }
    conn.flush()?;
    Ok(())
}
