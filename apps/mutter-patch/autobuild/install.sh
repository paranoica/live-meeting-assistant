#!/usr/bin/env bash
set -euo pipefail

[ "$(id -u)" -eq 0 ] || { echo "run as root: sudo $0" >&2; exit 1; }

d=$(cd "$(dirname "$0")" && pwd)
user=${SUDO_USER:-}
[ -n "$user" ] && [ "$user" != root ] || { echo "run with sudo from your own account: it builds the package" >&2; exit 1; }

install -Dm755 "$d/mutter-lma-autobuild" /usr/local/bin/mutter-lma-autobuild
install -Dm755 "$d/check-patched-gnome-packages" /usr/local/bin/check-patched-gnome-packages
install -Dm644 "$d/mutter-lma-autobuild.service" /etc/systemd/system/mutter-lma-autobuild.service
install -Dm644 "$d/patched-gnome-packages.hook" /etc/pacman.d/hooks/patched-gnome-packages.hook

printf 'user=%q\npatchdir=%q\n' "$user" "$(dirname "$d")" | install -Dm644 /dev/stdin /etc/mutter-lma-autobuild.conf

systemctl daemon-reload

echo "installed:"
echo "  /usr/local/bin/mutter-lma-autobuild"
echo "  /usr/local/bin/check-patched-gnome-packages"
echo "  /etc/systemd/system/mutter-lma-autobuild.service"
echo "  /etc/mutter-lma-autobuild.conf (builds as $user)"
echo "  /etc/pacman.d/hooks/patched-gnome-packages.hook"
echo
echo "pacman now runs the check after every transaction and starts a rebuild when"
echo "the repos ship a newer mutter."
