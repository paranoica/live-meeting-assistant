#!/usr/bin/env bash
set -euo pipefail

[ "$(id -u)" -eq 0 ] || { echo "run as root: sudo $0" >&2; exit 1; }

d=$(cd "$(dirname "$0")" && pwd)

install -Dm755 "$d/mutter-lma-autobuild" /usr/local/bin/mutter-lma-autobuild
install -Dm755 "$d/check-patched-gnome-packages" /usr/local/bin/check-patched-gnome-packages
install -Dm644 "$d/mutter-lma-autobuild.service" /etc/systemd/system/mutter-lma-autobuild.service

systemctl daemon-reload

echo "installed:"
echo "  /usr/local/bin/mutter-lma-autobuild"
echo "  /usr/local/bin/check-patched-gnome-packages (replaces the warn-only version)"
echo "  /etc/systemd/system/mutter-lma-autobuild.service"
echo
echo "the existing /etc/pacman.d/hooks/patched-gnome-packages.hook already runs the"
echo "check script after every pacman transaction; it now also triggers a rebuild"
echo "when the repos ship a newer mutter. nothing to enable."
