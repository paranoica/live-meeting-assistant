# mutter-lma for Mutter 48 (Debian 13)

The patch set from the parent directory, ported to Debian's `mutter 48.7-0+deb13u1`.
The behaviour is the same as on 51. The screencast parts follow the 50 port, adapted to 48:
`clutter_stage_paint_to_framebuffer` has no colour state, stream damage is the `redraw_clip`
region, and the cursor is a `MetaCursorSprite`, so the default cursor shown over hidden windows
is a `META_CURSOR_DEFAULT` xcursor sprite prepared at the scale of the monitor under the pointer.

`debian-debian.diff` is the packaging delta: a changelog entry, two new exported symbols
in `libmutter-16-0.symbols`, and the patches added to `debian/patches/series` under `lma/`.

## Build the packages

In a `debian:13` container with `deb-src` enabled:

```sh
apt-get build-dep -y mutter && apt-get install -y devscripts
apt-get source mutter=48.7-0+deb13u1
cd mutter-48.7
patch -p1 < debian-debian.diff
mkdir -p debian/patches/lma && cp 00*.patch debian/patches/lma/
DEB_BUILD_OPTIONS="parallel=3 nocheck" dpkg-buildpackage -b -us -uc
```

Install `libmutter-16-0`, `gir1.2-mutter-16`, `mutter-common` and `mutter-common-bin`, then log in again.

## Checked

- `screencast-hidden-tests`, `cursor-tests`, `native-screen-cast` and `remote-desktop-tests` pass
  in a development build.
- In a live Debian 13 session the panel is on screen but missing from the screencast.
