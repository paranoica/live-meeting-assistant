# mutter-lma

Patches for mutter 51.1, plus an Arch package for them. With them, an X11
(XWayland) window that has the CARDINAL property `_LMA_HIDE_FROM_SCREENCAST`
set to a non-zero value does not appear in monitor or area screencasts, nor in
screenshots of the screen. The window still shows on the physical screen. The LMA overlay uses this so that
it never ends up in a shared screen.

```sh
xprop -id <window> -f _LMA_HIDE_FROM_SCREENCAST 32c -set _LMA_HIDE_FROM_SCREENCAST 1
```

## What the patch changes

- `x11/window-props.c`: the property is read when a window first appears and
  on every `PropertyNotify`, override-redirect windows included
  (`LOAD_INIT | INCLUDE_OR`). The result is stored in
  `MetaWindow::hide_from_screencast`. When the value changes, mutter queues a
  redraw of the window actor, so a running stream picks up the change straight
  away.
- `clutter-paint-context.h`: adds a paint flag,
  `CLUTTER_PAINT_FLAG_NO_HIDDEN_FROM_SCREENCAST`.
- `meta-window-group.c`: if a paint carries that flag, the window group skips
  the window actors marked hidden. It also skips occlusion culling for that
  paint, because otherwise an opaque hidden window would cut a hole into the
  windows below it.
- `meta-stream-source-monitor.c` / `-area.c`: while a mapped hidden window
  overlaps the recorded area, these sources skip the view-framebuffer blit
  and the direct-scanout copy, since both buffers contain the window. Instead
  they repaint the whole area through the stage with the new flag set. The
  stream area is also marked fully damaged while such a window exists, and
  once more after the last one goes away, so that buffers reused by PipeWire
  never keep stale pixels. When no hidden window exists, the recording path
  is the same as in stock mutter.
- Window streams (sharing a single window) and virtual-monitor streams are not
  changed.
- `clutter-stage.c` (second patch): `clutter_stage_paint_to_buffer()` and
  `clutter_stage_paint_to_content()` add the same paint flag. GNOME Shell takes
  every screenshot of the screen through these two (`org.gnome.Shell.Screenshot`,
  so the Screenshot portal too, and the interactive screenshot UI), while
  screencasts paint through `clutter_stage_paint_to_framebuffer_clipped()`, so
  screenshots leave the hidden windows out and screencasts are unaffected.

## App-id patches (native Wayland overlay)

The overlay is a native Wayland window, so the `_LMA_HIDE_FROM_SCREENCAST`
property above does not reach it. Two further patches key on the Wayland
`app_id` (window `res_class`) containing the substring `io.github.sidepanel`, which the
LMA overlay sets:

- `core/window.c` (0003): such a window is placed on `META_LAYER_TOP`
  (always-on-top) by the normal stacking path, so no manual raise and no
  gnome-shell crash.
- `wayland/meta-wayland-actor-surface.c` (0004): overlay click-through. On
  Wayland a WebKitGTK webview is a child subsurface that keeps its own input
  region, so the client's input region on the toplevel never reaches it and the
  pointer still lands on the overlay. When such a window's toplevel surface has
  an input region set, this patch mirrors that region onto *every* surface of
  the window (the webview subsurface included). The client then drives one
  region on the toplevel to get any of: empty region → full pass-through;
  the panels' rectangles → clicks land on the panels and pass through
  everywhere else; no region → fully clickable. The settings window shares the
  app id but sets no such region, so it is untouched.
- `core/window.c` (0005): `meta_window_find_monitor_from_id` returns the primary
  logical monitor for such a window. That function answers which monitor a
  window belongs to on initial placement (empty frame rect) and on monitor
  reconfiguration, so the overlay lands on the primary monitor; once it has
  geometry its monitor follows that geometry, so it stays movable.

The soname and the exported symbols do not change. `nm -D` of the patched
`libmutter-51.so.0` matches the stock one exactly. gnome-shell links against
libmutter, so it keeps working without a rebuild. One enum gains a value, and
`MetaWindow`, whose struct is private, gains a bitfield.

### Known limits

- Only X11 windows are covered. Native Wayland clients have no equivalent
  property.
- A screenshot of one window (`meta_window_actor_paint_to_bitmap`) is not
  changed; it shows only that window anyway. Window clones painted outside the
  window groups, such as the GNOME Shell overview, still show hidden windows;
  the override-redirect overlay is not shown in the overview anyway.
- While a hidden window is mapped, each stream frame is a full stage repaint
  of the monitor instead of a GPU blit. This costs more GPU time during
  screen sharing.

## Build

```sh
cd apps/mutter-patch
makepkg -s          # -s installs makedepends with pacman (asks for sudo)
```

The build needs `glib2-devel`, `gobject-introspection` and `meson`, which
are not installed on this machine yet:

```sh
sudo pacman -S --needed glib2-devel gobject-introspection meson
```

The package is called `mutter-lma`. It has `provides=(mutter=51.1 libmutter-51.so)`
and `conflicts=(mutter)`, so installing it replaces `mutter`. `mutter-devkit`
stays installed and keeps working. To build it, the PKGBUILD clones mutter and
gvdb from their GitHub mirrors, because gitlab.gnome.org rejects some HTTP
clients with 406. The checksums are the ones from Arch's PKGBUILD. If makepkg
reports a mismatch for the git sources, check the tag with
`git -C src/mutter rev-parse 51.1^{}` (it should be
`9134e3a5869ce232bf95b77519005865747ba603`) before running `updpkgsums`.

## Risk and rollback

mutter is the compositor. If it crashes, the whole GNOME session ends and
every open window is lost. Before installing:

1. Keep the stock package: `ls /var/cache/pacman/pkg/mutter-51.1-1-x86_64.pkg.tar.zst`.
   If it is missing, run `sudo pacman -Sw mutter`.
2. Close unsaved work. Then install with `sudo pacman -U mutter-lma-51.1-2-x86_64.pkg.tar.zst`
   and log out and back in. GNOME Shell loads the new libmutter only when it
   starts.
3. To roll back, for example from a text console (Ctrl+Alt+F3) if the
   session does not come up:
   `sudo pacman -U /var/cache/pacman/pkg/mutter-51.1-1-x86_64.pkg.tar.zst`.

When Arch releases a newer mutter, `pacman -Syu` will not replace
`mutter-lma` on its own. Rebuild the package against the new version (and
re-check the patch), or roll back to stock mutter first.

## Verify

Automated test, against any mutter binary (it does not touch the running
session):

```sh
test/run.sh /usr/bin/mutter            # stock: the 4 hiding checks FAIL
test/run.sh /path/to/build/src/mutter  # patched: all checks pass
test/run.sh /usr/bin/mutter --dmabuf   # same, with DMA-BUF frames (blit path)
```

`run.sh` starts a private D-Bus session with no service activation, a private
PipeWire and WirePlumber (with the ALSA, Bluetooth and camera monitors
disabled), and `mutter --headless --virtual-monitor 1280x720` with Xwayland.
All of their runtime and config directories live in a fresh
`/tmp/lma-mutter-test.*` directory, which is kept afterwards for its logs. The
test maps solid-colour X11 windows with libX11 through ctypes, records the
primary monitor through `org.gnome.Mutter.ScreenCast`, and counts the window
colour in frames received via `pipewiresrc`. It needs `python-gobject`,
`gstreamer`, `gst-plugin-pipewire`, `gst-plugins-base`, `pipewire` and
`wireplumber`. All of these are already installed here.

Manual check after installing: start a screen share in a browser or OBS
(entire screen), run `xprop` as shown above on an X11 window, and confirm the
window disappears from the shared picture but stays on screen.
