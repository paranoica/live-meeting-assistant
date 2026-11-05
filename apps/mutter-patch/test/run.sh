#!/usr/bin/env bash
# Usage: run.sh [MUTTER_BINARY]   (default: /usr/bin/mutter)
# Runs the screencast hiding checks in a private D-Bus session with a private
# PipeWire, WirePlumber and headless mutter; nothing of the running desktop
# session is touched. Exit status 0 means every check passed.
set -euo pipefail

mutter_bin=${1:-/usr/bin/mutter}
here=$(cd "$(dirname "$0")" && pwd)
workdir=$(mktemp -d "${TMPDIR:-/tmp}/lma-mutter-test.XXXXXX")

for tool in dbus-run-session pipewire wireplumber python3; do
  command -v "$tool" >/dev/null || { echo "missing: $tool" >&2; exit 2; }
done

# A bus without service directories: no portals, keyrings or other user
# services get activated into the test session.
cat > "$workdir/session.conf" <<CONF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <keep_umask/>
  <listen>unix:tmpdir=$workdir</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
CONF

echo "mutter: $mutter_bin"
echo "workdir: $workdir"
# Everything runs in its own process group. libX11 calls exit() when the X
# server goes away, which skips the harness cleanup, so the group is killed
# here as well to never leave mutter, PipeWire or WirePlumber behind.
cleanup() {
  if [[ -s "$workdir/pgid" ]]; then
    kill -TERM -- "-$(cat "$workdir/pgid")" 2>/dev/null || true
  fi
}
trap cleanup EXIT INT TERM

setsid bash -c 'echo $$ > "$0/pgid"; exec "$@"' "$workdir" \
  dbus-run-session --config-file="$workdir/session.conf" -- \
  python3 -I "$here/harness.py" --mutter "$mutter_bin" --workdir "$workdir" "${@:2}" &
set +e
wait $!
rc=$?
set -e
exit $rc
