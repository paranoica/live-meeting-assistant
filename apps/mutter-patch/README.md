# Patched Mutter

Patches for Mutter, the compositor of GNOME, that keep the windows of LMA out of screen casts and
screenshots. You still see the windows on your own screen; everyone else sees what is under them.

| Mutter | System | Folder |
|---|---|---|
| 51 | Arch, Fedora 45 | this one |
| 50 | Ubuntu 26.04, Fedora 44 | [`50`](50) |
| 48 | Debian 13 | [`48`](48) |
| 46 | Ubuntu 24.04 | [`46`](46) |

Each was checked in a live session: Arch, Ubuntu 26.04, Debian 13 and Ubuntu 24.04.

A window is hidden in one of two ways: its Wayland `app_id` contains `io.github.sidepanel`, which is
what LMA uses, or it is an X11 window with a property, which any program can set:

```sh
xprop -id <window> -f _LMA_HIDE_FROM_SCREENCAST 32c -set _LMA_HIDE_FROM_SCREENCAST 1
```

## What the patches change

### Screen casts and screenshots (0001, 0002, 0008, 0009)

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
- `clutter-stage.c` (0002): `clutter_stage_paint_to_buffer()` and
  `clutter_stage_paint_to_content()` add the same paint flag. GNOME Shell takes
  every screenshot of the screen through these two (`org.gnome.Shell.Screenshot`,
  so the Screenshot portal too, and the interactive screenshot UI), while
  screencasts paint through `clutter_stage_paint_to_framebuffer_clipped()`, so
  screenshots leave the hidden windows out and screencasts are unaffected.
- 0008 records the ordinary arrow while the pointer is over a hidden window, so a text or hand
  cursor does not give it away.
- 0009 keeps hidden windows out of culling and of window clones, such as the thumbnails of the
  overview.

### The app id (0003 to 0007)

The panel is a native Wayland window, so the X11 property does not reach it. These patches look
for `io.github.sidepanel` in the `app_id`:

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
- 0006 finds the window under the pointer again when the panel changes its input region, so hover
  and clicks are right without moving the mouse.
- 0007 keeps the panel on every workspace.

The soname stays the same and no exported symbol goes away; two are added. gnome-shell links
against libmutter, so it keeps working without a rebuild.

### Known limits

- A screenshot or a cast of one window is not changed: it shows only that window anyway.
- Capture that reads the finished picture below Mutter (KMS, NvFBC) still sees the windows.
- While a hidden window is mapped, each stream frame is a full stage repaint
  of the monitor instead of a GPU blit. This costs more GPU time during
  screen sharing.

## Build

```sh
cd apps/mutter-patch
makepkg -s          # -s installs makedepends with pacman (asks for sudo)
```

The package is called `mutter-lma`. It has `provides=(mutter libmutter-51.so)`
and `conflicts=(mutter)`, so installing it replaces `mutter`. `mutter-devkit`
stays installed and keeps working. To build it, the PKGBUILD clones mutter and
gvdb from their GitHub mirrors, because gitlab.gnome.org rejects some HTTP
clients with 406. The checksums are the ones from Arch's PKGBUILD.

`deb.sh` builds the packages for Ubuntu and Debian that every release carries, and tries them on a
clean system. `ppa.sh` makes a source package for a PPA and `copr.sh` one for Fedora's COPR.

## Risk and rollback

mutter is the compositor. If it crashes, the whole GNOME session ends and
every open window is lost. Before installing:

1. Keep the stock package at hand. On Arch, look for `mutter-<version>` in
   `/var/cache/pacman/pkg/`; if it is missing, run `sudo pacman -Sw mutter`.
2. Save your work, install with `sudo pacman -U mutter-lma-<version>.pkg.tar.zst`, log out and in
   again. GNOME Shell loads the new libmutter only when it starts.
3. To go back, for example from a text console (Ctrl+Alt+F3) when the session does not come up:
   `sudo pacman -U /var/cache/pacman/pkg/mutter-<version>.pkg.tar.zst`. On Ubuntu with the PPA
   run `sudo ppa-purge ppa:paranoica/sidepanel` from the `ppa-purge` package; it removes the app
   too. With the packages from a release, on Ubuntu or Debian, run `mutter-lma-remove`. On Fedora
   run `sudo dnf copr disable paranoica/sidepanel`, then
   `sudo dnf distro-sync mutter mutter-common`.

When Arch releases a newer mutter, `pacman -Syu` will not replace
`mutter-lma` on its own. Rebuild the package against the new version, go back to the stock one, or
set up [`autobuild`](autobuild), which rebuilds, tests and installs it after an update.

## Verify

Automated test, against any mutter binary (it does not touch the running
session):

```sh
test/run.sh /usr/bin/mutter            # stock: the hiding checks FAIL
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
`wireplumber`.

Manual check after installing: start a screen share in a browser or OBS
(entire screen), run `xprop` as shown above on an X11 window, and confirm the
window disappears from the shared picture but stays on screen.

## Licence

GPL-2.0-or-later, as Mutter itself.
