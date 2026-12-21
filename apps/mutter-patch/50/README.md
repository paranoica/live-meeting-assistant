# mutter-lma for Mutter 50 (Ubuntu 26.04)

The patch set from the parent directory, ported to Ubuntu's `mutter 50.1-0ubuntu2.6`.
The behaviour is the same as on 51. The screencast parts are rewritten for 50's
`meta-screen-cast-*-stream-src.c` backend, which 51 replaced with `meta-stream-source-*`.

`ubuntu-debian.diff` is the packaging delta: a changelog entry, two new exported symbols
in `libmutter-18-0.symbols`, and the patches added to `debian/patches/series` under `lma/`.

## Build the packages

In an `ubuntu:26.04` container with `deb-src` enabled:

```sh
apt-get build-dep -y mutter && apt-get install -y devscripts
apt-get source mutter=50.1-0ubuntu2.6
cd mutter-50.1
patch -p1 < ubuntu-debian.diff
mkdir -p debian/patches/lma && cp 00*.patch debian/patches/lma/
DEB_BUILD_OPTIONS="parallel=3 nocheck" dpkg-buildpackage -b -us -uc
```

Install `libmutter-18-0`, `gir1.2-mutter-18`, `mutter-common` and `mutter-common-bin`, then log in again.

## Fedora 44

Fedora 44 ships mutter 50.6. `%autosetup -S git` applies patches without fuzz, and two of
them only apply to 50.6 with fuzz, so `fedora/` holds 0001 and 0008 with their context
regenerated from the 50.6 tree. The added and removed lines are the same as in the Ubuntu
versions. `../copr.sh 44` uses them in place of the files here.

## Checked

- `screencast-hidden-tests` and `cursor-tests` pass in a development build.
- In a GNOME 50.1 session the overlay is on screen but missing from monitor and area screencasts
  and from portal screenshots; with the marker off the same streams show it.
- The DMA-BUF recording path is checked by reading only: the virtual machine records through memory buffers.
