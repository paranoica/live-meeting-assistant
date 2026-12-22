# mutter-lma for Mutter 46 (Ubuntu 24.04)

The patch set from the parent directory, ported to Ubuntu's `mutter 46.2-1ubuntu0.24.04.18`.
The behaviour is the same as on 51. The screencast parts follow the 48 port, adapted to 46:
window actors come from `meta_get_window_actors`, and a fresh xcursor sprite has no prepare
function, so the default cursor shown over hidden windows gets the theme and texture scale of
the monitor under the pointer set directly. 46 has no cursor metadata validity check, so a stale
stream cursor is caught in `set_cursor_metadata`.

46 has no `cursor-tests`, so the cursor case is a test in `screencast-hidden-tests`. The tests
start their own screencast client, because 46 has no remote desktop test helpers.

`ubuntu-debian.diff` is the packaging delta: a changelog entry, two new exported symbols
in `libmutter-14-0.symbols`, and the patches added to `debian/patches/series` under `lma/`.

## Build the packages

In an `ubuntu:24.04` container with `deb-src` enabled:

```sh
apt-get build-dep -y mutter && apt-get install -y devscripts
apt-get source mutter=46.2-1ubuntu0.24.04.18
cd mutter-46.2
patch -p1 < ubuntu-debian.diff
mkdir -p debian/patches/lma && cp 00*.patch debian/patches/lma/
DEB_BUILD_OPTIONS="parallel=3 nocheck" dpkg-buildpackage -b -us -uc
```

Install `libmutter-14-0`, `gir1.2-mutter-14`, `mutter-common` and `mutter-common-bin`, then log in again.

## Checked

- `screencast-hidden-tests` and `native-unit` (with the screencast tests Ubuntu turns off)
  pass in a development build; the test runner needs `pipewire` and `wireplumber` running.
- In a live Ubuntu 24.04 session the panel is on screen but missing from the screencast.
