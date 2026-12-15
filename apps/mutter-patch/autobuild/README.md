# mutter-lma autobuild

Rebuilds and reinstalls `mutter-lma` automatically when the repos ship a newer
upstream GNOME `mutter`, so the stealth patches keep working across GNOME
updates without a manual rebuild. Fails safe: a bad build or a failed self-test
never replaces the working compositor.

## Files

- `mutter-lma-autobuild` → `/usr/local/bin/`. The orchestrator: detects a newer
  `mutter` in the repos, bumps `pkgver` in the PKGBUILD, runs `makepkg`, gates on
  the self-test, then installs and desktop-notifies you to log out and back in.
- `self-test.sh` → run from the patch dir. Light gate before install: the package
  unpacks, `libmutter` keeps its soname and exported symbols (so gnome-shell still
  starts), has no unresolved deps, and still provides `mutter`. A failure blocks
  the install.
- `check-patched-gnome-packages` → `/usr/local/bin/`. Replaces the warn-only
  version. Still warns for every patched package; for `mutter-lma` it also starts
  `mutter-lma-autobuild.service`.
- `mutter-lma-autobuild.service` → `/etc/systemd/system/`. Runs the orchestrator
  as root (outside the pacman transaction), so `makepkg` and `pacman -U` do not
  block the triggering `pacman` run.
- `install.sh` — copies the three files into place (run as root).

The existing `/etc/pacman.d/hooks/patched-gnome-packages.hook` already runs the
check script after every transaction, so there is nothing to enable.

## Behaviour

- The behavioural check (`../test/run.sh` against the candidate package,
  headless, in a private D-Bus + PipeWire session) gates the install: if it
  fails, the package is not installed. `../test/candidate-env.sh` preloads the
  package's own `mutter-NN` libraries, because libmutter's RPATH points at the
  installed ones and would otherwise win over `LD_LIBRARY_PATH`;
  `../test/candidate-env-test.sh` checks that before the run. The log is
  `/tmp/mutter-lma-autobuild-behaviour.log`.
- `makepkg` runs as `paranoica`; only `pacman -U` runs as root.
- A rebuild leaves the bumped `pkgver`/`pkgrel` uncommitted in the PKGBUILD;
  commit it when convenient.

## Caveats

- Paths and user (`paranoica`, uid `1000`, the patch dir) are hard-coded in
  `mutter-lma-autobuild` for this machine; edit them for another.
- If upstream refactors the code a patch touches, `makepkg` fails to apply it;
  the orchestrator keeps the working compositor and notifies. That patch then
  needs a manual rebase.

## Install

```sh
sudo apps/mutter-patch/autobuild/install.sh
```
