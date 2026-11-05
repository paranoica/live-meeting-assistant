"""End-to-end check of the _LMA_HIDE_FROM_SCREENCAST mutter patch.

Runs inside a private D-Bus session (see run.sh). Starts a private PipeWire
and WirePlumber, a headless mutter with Xwayland, maps solid-colour X11
windows, records the virtual monitor through org.gnome.Mutter.ScreenCast and
counts the window colour in the received frames.

Expected with the patched mutter: the colour is present without the property,
absent with it, and present again once the property is removed. With stock
mutter the "absent" checks fail.
"""

from __future__ import annotations

import argparse
import ctypes
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("Gst", "1.0")
from gi.repository import Gio, GLib, Gst  # noqa: E402

SCREEN_W, SCREEN_H = 1280, 720
PROP_NAME = b"_LMA_HIDE_FROM_SCREENCAST"
XA_CARDINAL = 6
PROP_MODE_REPLACE = 0
CW_OVERRIDE_REDIRECT = 1 << 9

MAGENTA = (255, 0, 255)
CYAN = (0, 255, 255)
YELLOW = (255, 255, 0)
WINDOW_PIXELS = 320 * 240
# Every window is 320x240; a window counts as visible above this many pixels
# so that a few accidentally similar background pixels cannot pass for it.
PRESENT_MIN_PIXELS = WINDOW_PIXELS // 2
ABSENT_MAX_PIXELS = 0

WIREPLUMBER_CONF = """\
wireplumber.profiles = {
  main = {
    monitor.alsa = disabled
    monitor.alsa-midi = disabled
    monitor.bluez = disabled
    monitor.bluez.midi = disabled
    monitor.v4l2 = disabled
    monitor.libcamera = disabled
  }
}
"""


class XSetWindowAttributes(ctypes.Structure):
    _fields_ = [
        ("background_pixmap", ctypes.c_ulong),
        ("background_pixel", ctypes.c_ulong),
        ("border_pixmap", ctypes.c_ulong),
        ("border_pixel", ctypes.c_ulong),
        ("bit_gravity", ctypes.c_int),
        ("win_gravity", ctypes.c_int),
        ("backing_store", ctypes.c_int),
        ("backing_planes", ctypes.c_ulong),
        ("backing_pixel", ctypes.c_ulong),
        ("save_under", ctypes.c_int),
        ("event_mask", ctypes.c_long),
        ("do_not_propagate_mask", ctypes.c_long),
        ("override_redirect", ctypes.c_int),
        ("colormap", ctypes.c_ulong),
        ("cursor", ctypes.c_ulong),
    ]


class X11:
    """Minimal libX11 binding, enough to map solid windows and set a property."""

    def __init__(self, display: str) -> None:
        lib = ctypes.CDLL("libX11.so.6")
        lib.XOpenDisplay.restype = ctypes.c_void_p
        lib.XOpenDisplay.argtypes = [ctypes.c_char_p]
        lib.XDefaultScreen.argtypes = [ctypes.c_void_p]
        lib.XRootWindow.restype = ctypes.c_ulong
        lib.XRootWindow.argtypes = [ctypes.c_void_p, ctypes.c_int]
        lib.XCreateSimpleWindow.restype = ctypes.c_ulong
        lib.XCreateSimpleWindow.argtypes = [
            ctypes.c_void_p,
            ctypes.c_ulong,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_uint,
            ctypes.c_uint,
            ctypes.c_uint,
            ctypes.c_ulong,
            ctypes.c_ulong,
        ]
        lib.XChangeWindowAttributes.argtypes = [
            ctypes.c_void_p,
            ctypes.c_ulong,
            ctypes.c_ulong,
            ctypes.POINTER(XSetWindowAttributes),
        ]
        lib.XInternAtom.restype = ctypes.c_ulong
        lib.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
        lib.XChangeProperty.argtypes = [
            ctypes.c_void_p,
            ctypes.c_ulong,
            ctypes.c_ulong,
            ctypes.c_ulong,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_void_p,
            ctypes.c_int,
        ]
        lib.XDeleteProperty.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong]
        lib.XMapRaised.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        lib.XMoveWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int]
        lib.XUnmapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        lib.XDestroyWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        lib.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
        lib.XCloseDisplay.argtypes = [ctypes.c_void_p]
        lib.XGetWindowProperty.argtypes = [
            ctypes.c_void_p,
            ctypes.c_ulong,
            ctypes.c_ulong,
            ctypes.c_long,
            ctypes.c_long,
            ctypes.c_int,
            ctypes.c_ulong,
            ctypes.POINTER(ctypes.c_ulong),
            ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_ulong),
            ctypes.POINTER(ctypes.c_ulong),
            ctypes.POINTER(ctypes.c_void_p),
        ]
        lib.XFree.argtypes = [ctypes.c_void_p]
        self.lib = lib
        self.dpy = lib.XOpenDisplay(display.encode())
        if not self.dpy:
            raise RuntimeError(f"cannot open X display {display!r}")
        self.root = lib.XRootWindow(self.dpy, lib.XDefaultScreen(self.dpy))
        self.atom = lib.XInternAtom(self.dpy, PROP_NAME, 0)

    def wait_for_wm(self, timeout: float) -> None:
        """Waits until mutter's X11 window manager has taken over the root.

        Windows mapped while Xwayland is still being set up are not composited.
        """
        check = self.lib.XInternAtom(self.dpy, b"_NET_SUPPORTING_WM_CHECK", 0)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            actual_type = ctypes.c_ulong()
            actual_format = ctypes.c_int()
            nitems = ctypes.c_ulong()
            after = ctypes.c_ulong()
            data = ctypes.c_void_p()
            self.lib.XGetWindowProperty(
                self.dpy,
                self.root,
                check,
                0,
                1,
                0,
                0,
                ctypes.byref(actual_type),
                ctypes.byref(actual_format),
                ctypes.byref(nitems),
                ctypes.byref(after),
                ctypes.byref(data),
            )
            if data.value:
                self.lib.XFree(data)
            if nitems.value:
                return
            time.sleep(0.1)
        raise TimeoutError("mutter did not become the X11 window manager")

    def create_window(
        self,
        x: int,
        y: int,
        rgb: tuple[int, int, int],
        override_redirect: bool,
        hide: int | None,
    ) -> int:
        pixel = (rgb[0] << 16) | (rgb[1] << 8) | rgb[2]
        win = self.lib.XCreateSimpleWindow(self.dpy, self.root, x, y, 320, 240, 0, 0, pixel)
        if override_redirect:
            attrs = XSetWindowAttributes()
            attrs.override_redirect = 1
            self.lib.XChangeWindowAttributes(
                self.dpy, win, CW_OVERRIDE_REDIRECT, ctypes.byref(attrs)
            )
        if hide is not None:
            self.set_hide(win, hide, sync=False)
        self.lib.XMapRaised(self.dpy, win)
        self.lib.XSync(self.dpy, 0)
        return win

    def set_hide(self, win: int, value: int, sync: bool = True) -> None:
        data = (ctypes.c_long * 1)(value)
        self.lib.XChangeProperty(
            self.dpy, win, self.atom, XA_CARDINAL, 32, PROP_MODE_REPLACE, data, 1
        )
        if sync:
            self.lib.XSync(self.dpy, 0)

    def delete_hide(self, win: int) -> None:
        self.lib.XDeleteProperty(self.dpy, win, self.atom)
        self.lib.XSync(self.dpy, 0)

    def move(self, win: int, x: int, y: int) -> None:
        self.lib.XMoveWindow(self.dpy, win, x, y)
        self.lib.XSync(self.dpy, 0)

    def destroy(self, win: int) -> None:
        self.lib.XDestroyWindow(self.dpy, win)
        self.lib.XSync(self.dpy, 0)


class FrameSink:
    """Keeps the latest RGB frame from a PipeWire node."""

    def __init__(self, node_id: int, dmabuf: bool) -> None:
        self.lock = threading.Lock()
        self.frame: bytes | None = None
        self.size = (0, 0)
        self.serial = 0
        if dmabuf:
            # DMA-BUF buffers make mutter use its blit and scanout-copy paths.
            source = (
                f"pipewiresrc path={node_id} do-timestamp=true "
                "! video/x-raw(memory:DMABuf) ! glupload ! glcolorconvert "
                "! gldownload ! videoconvert"
            )
        else:
            source = (
                f"pipewiresrc path={node_id} always-copy=true do-timestamp=true " "! videoconvert"
            )
        self.pipeline = Gst.parse_launch(
            f"{source} ! video/x-raw,format=RGB "
            "! appsink name=sink emit-signals=true max-buffers=1 drop=true sync=false"
        )
        sink = self.pipeline.get_by_name("sink")
        sink.connect("new-sample", self._on_sample)
        self.pipeline.set_state(Gst.State.PLAYING)

    def _on_sample(self, sink: Gst.Element) -> Gst.FlowReturn:
        sample = sink.emit("pull-sample")
        caps = sample.get_caps().get_structure(0)
        width, height = caps.get_value("width"), caps.get_value("height")
        buf = sample.get_buffer()
        ok, info = buf.map(Gst.MapFlags.READ)
        if ok:
            try:
                data = bytes(info.data)
            finally:
                buf.unmap(info)
            with self.lock:
                self.frame, self.size = data, (width, height)
                self.serial += 1
            if os.environ.get("LMA_TEST_DEBUG"):
                print(f"[{time.monotonic():.2f}] frame {self.serial}", flush=True)
        return Gst.FlowReturn.OK

    def latest(self) -> tuple[int, bytes | None, tuple[int, int]]:
        with self.lock:
            return self.serial, self.frame, self.size

    def stop(self) -> None:
        self.pipeline.set_state(Gst.State.NULL)


def count_colour(frame: bytes, size: tuple[int, int], rgb: tuple[int, int, int]) -> int:
    """Counts pixels within a small tolerance of rgb in a packed RGB frame.

    The frame rows are padded to 4 bytes by GStreamer's RGB layout.
    """
    width, height = size
    stride = (width * 3 + 3) & ~3
    tol = 8
    count = 0
    r0, g0, b0 = rgb
    for y in range(height):
        row = frame[y * stride : y * stride + width * 3]
        for i in range(0, len(row), 3):
            if (
                abs(row[i] - r0) <= tol
                and abs(row[i + 1] - g0) <= tol
                and abs(row[i + 2] - b0) <= tol
            ):
                count += 1
    return count


@dataclass
class Check:
    name: str
    rgb: tuple[int, int, int]
    expect_present: bool
    min_pixels: int = PRESENT_MIN_PIXELS


def wait_for(sink: FrameSink, check: Check, timeout: float, after_serial: int) -> tuple[bool, int]:
    """Waits for a frame newer than after_serial that satisfies the check.

    Returns whether it was satisfied and the pixel count of the last frame seen.
    """
    deadline = time.monotonic() + timeout
    last_count = -1
    seen = after_serial
    while time.monotonic() < deadline:
        serial, frame, size = sink.latest()
        if frame is not None and serial > seen:
            seen = serial
            last_count = count_colour(frame, size, check.rgb)
            if check.expect_present and last_count >= check.min_pixels:
                return True, last_count
            if not check.expect_present and last_count <= ABSENT_MAX_PIXELS:
                return True, last_count
        time.sleep(0.05)
    return False, last_count


def wait_path(path: Path, timeout: float) -> None:
    deadline = time.monotonic() + timeout
    while not path.exists():
        if time.monotonic() > deadline:
            raise TimeoutError(f"{path} did not appear")
        time.sleep(0.05)


def start_screencast(bus: Gio.DBusConnection) -> int:
    """Records the primary monitor (cursor hidden) and returns the PipeWire node id."""
    deadline = time.monotonic() + 20
    while True:
        try:
            (session_path,) = bus.call_sync(
                "org.gnome.Mutter.ScreenCast",
                "/org/gnome/Mutter/ScreenCast",
                "org.gnome.Mutter.ScreenCast",
                "CreateSession",
                GLib.Variant("(a{sv})", ({},)),
                GLib.VariantType("(o)"),
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            ).unpack()
            break
        except GLib.Error:
            if time.monotonic() > deadline:
                raise
            time.sleep(0.2)

    (stream_path,) = bus.call_sync(
        "org.gnome.Mutter.ScreenCast",
        session_path,
        "org.gnome.Mutter.ScreenCast.Session",
        "RecordMonitor",
        GLib.Variant("(sa{sv})", ("", {"cursor-mode": GLib.Variant("u", 0)})),
        GLib.VariantType("(o)"),
        Gio.DBusCallFlags.NONE,
        5000,
        None,
    ).unpack()

    node: list[int] = []
    loop = GLib.MainLoop()

    def on_added(*args: object) -> None:
        params = args[5]
        node.append(params.unpack()[0])
        loop.quit()

    bus.signal_subscribe(
        "org.gnome.Mutter.ScreenCast",
        "org.gnome.Mutter.ScreenCast.Stream",
        "PipeWireStreamAdded",
        stream_path,
        None,
        Gio.DBusSignalFlags.NONE,
        on_added,
    )
    bus.call_sync(
        "org.gnome.Mutter.ScreenCast",
        session_path,
        "org.gnome.Mutter.ScreenCast.Session",
        "Start",
        None,
        None,
        Gio.DBusCallFlags.NONE,
        5000,
        None,
    )
    GLib.timeout_add_seconds(10, loop.quit)
    loop.run()
    if not node:
        raise TimeoutError("PipeWireStreamAdded not received")
    return node[0]


def isolated_env(work: Path) -> dict[str, str]:
    env = dict(os.environ)
    for key in ("WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY", "PIPEWIRE_REMOTE"):
        env.pop(key, None)
    run = work / "run"
    run.mkdir(mode=0o700, parents=True, exist_ok=True)
    env.update(
        XDG_RUNTIME_DIR=str(run),
        XDG_CONFIG_HOME=str(work / "config"),
        XDG_STATE_HOME=str(work / "state"),
        XDG_CACHE_HOME=str(work / "cache"),
        XDG_DATA_HOME=str(work / "data"),
        GSETTINGS_BACKEND="memory",
    )
    conf = work / "config" / "wireplumber" / "wireplumber.conf.d"
    conf.mkdir(parents=True, exist_ok=True)
    (conf / "99-lma-test.conf").write_text(WIREPLUMBER_CONF)
    return env


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--mutter", required=True)
    parser.add_argument("--workdir", required=True)
    parser.add_argument("--timeout", type=float, default=5.0)
    parser.add_argument(
        "--dmabuf",
        action="store_true",
        help="receive DMA-BUF frames (needs a working GL stack for gldownload)",
    )
    args = parser.parse_args()

    work = Path(args.workdir)
    env = isolated_env(work)
    os.environ.update(env)
    for key in ("WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY", "PIPEWIRE_REMOTE"):
        os.environ.pop(key, None)

    procs: list[subprocess.Popen[bytes]] = []
    logs = work / "logs"
    logs.mkdir(exist_ok=True)

    def spawn(name: str, argv: list[str], cwd: Path | None = None) -> subprocess.Popen[bytes]:
        out = (logs / f"{name}.log").open("wb")
        proc = subprocess.Popen(argv, env=env, stdout=out, stderr=subprocess.STDOUT, cwd=cwd)
        procs.append(proc)
        return proc

    sink: FrameSink | None = None
    failures: list[str] = []
    try:
        spawn("pipewire", ["pipewire"])
        wait_path(Path(env["XDG_RUNTIME_DIR"]) / "pipewire-0", 10)
        spawn("wireplumber", ["wireplumber"])

        env_dump = work / "mutter-child.env"
        # An uninstalled mutter from a meson build dir launches
        # ./src/frames/mutter-x11-frames relative to its working directory and
        # crashes when it is missing, so run it from the build dir.
        build_dir = Path(args.mutter).resolve().parent.parent
        mutter_cwd = (
            build_dir if (build_dir / "src" / "frames" / "mutter-x11-frames").exists() else None
        )
        spawn(
            "mutter",
            [
                args.mutter,
                "--headless",
                "--virtual-monitor",
                f"{SCREEN_W}x{SCREEN_H}",
                "--wayland-display",
                "lma-test-wayland",
                "--",
                "sh",
                "-c",
                f'env > "{env_dump}.tmp" && mv "{env_dump}.tmp" "{env_dump}" '
                "&& exec sleep infinity",
            ],
            cwd=mutter_cwd,
        )
        wait_path(env_dump, 30)
        child_env = dict(
            line.split("=", 1) for line in env_dump.read_text().splitlines() if "=" in line
        )
        display = child_env.get("DISPLAY")
        if not display:
            raise RuntimeError("mutter did not export DISPLAY; is Xwayland enabled?")
        os.environ["XAUTHORITY"] = child_env.get("XAUTHORITY", "")
        print(f"mutter up, DISPLAY={display}", flush=True)

        Gst.init(None)
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        node_id = start_screencast(bus)
        print(f"screencast node {node_id}", flush=True)
        sink = FrameSink(node_id, args.dmabuf)

        x11 = X11(display)
        x11.wait_for_wm(30)
        # The first override-redirect window mapped after Xwayland starts is
        # not composited (seen with stock mutter 51.1 too), so burn one.
        warmup = x11.create_window(0, 0, (1, 2, 3), override_redirect=True, hide=None)
        time.sleep(1)
        x11.destroy(warmup)
        time.sleep(1)

        deadline = time.monotonic() + 30
        while sink.latest()[1] is None:
            if time.monotonic() > deadline:
                raise TimeoutError("no frame received from the screencast")
            time.sleep(0.05)

        def step(check: Check, action) -> None:
            serial, _, _ = sink.latest()
            # "Absent" must be seen in a frame produced after the action, or a
            # frame from before the window was mapped would satisfy it.
            # "Present" can never be satisfied by a stale frame here, and a
            # stream that never hid the window rightly passes it.
            if check.expect_present:
                serial -= 1
            if os.environ.get("LMA_TEST_DEBUG"):
                print(f"[{time.monotonic():.2f}] step: {check.name}", flush=True)
            action()
            ok, count = wait_for(sink, check, args.timeout, serial)
            verdict = "PASS" if ok else "FAIL"
            want = "present" if check.expect_present else "absent"
            print(
                f"{verdict}: {check.name}: expected {want}, last frame had {count} px",
                flush=True,
            )
            if not ok:
                failures.append(check.name)

        holder: dict[str, int] = {}

        step(
            Check("OR window without property is recorded", MAGENTA, True),
            lambda: holder.update(
                orw=x11.create_window(100, 100, MAGENTA, override_redirect=True, hide=None)
            ),
        )
        step(
            Check("OR window hidden after setting property=1", MAGENTA, False),
            lambda: x11.set_hide(holder["orw"], 1),
        )
        step(
            Check("OR window recorded again after deleting the property", MAGENTA, True),
            lambda: x11.delete_hide(holder["orw"]),
        )
        step(
            Check("property=0 does not hide", MAGENTA, True),
            lambda: x11.set_hide(holder["orw"], 0),
        )
        step(
            Check("OR window gone after destroy", MAGENTA, False),
            lambda: x11.destroy(holder["orw"]),
        )
        step(
            Check("OR window with property set before map is never recorded", CYAN, False),
            lambda: holder.update(
                orw2=x11.create_window(600, 300, CYAN, override_redirect=True, hide=1)
            ),
        )
        # The hidden window must not have been culled away from the screen
        # path: removing the property brings it into the stream, which only
        # works if it kept being composited normally.
        step(
            Check("pre-hidden OR window appears once the property is removed", CYAN, True),
            lambda: x11.delete_hide(holder["orw2"]),
        )
        step(
            Check("OR window destroyed again", CYAN, False),
            lambda: x11.destroy(holder["orw2"]),
        )

        def map_managed_cyan() -> None:
            holder["cyan"] = x11.create_window(500, 250, CYAN, override_redirect=False, hide=None)
            time.sleep(0.5)
            x11.move(holder["cyan"], 500, 250)

        step(
            Check(
                "managed window without property is recorded",
                CYAN,
                True,
                WINDOW_PIXELS * 95 // 100,
            ),
            map_managed_cyan,
        )

        def map_managed_yellow_hidden() -> None:
            holder["yellow"] = x11.create_window(560, 280, YELLOW, override_redirect=False, hide=1)
            time.sleep(0.5)
            x11.move(holder["yellow"], 560, 280)

        step(
            Check("managed window with property is hidden", YELLOW, False),
            map_managed_yellow_hidden,
        )
        # The hidden yellow window is opaque and stacked above the cyan one in
        # the same window group; without disabling occlusion culling the
        # covered part of the cyan window would be missing from the stream.
        step(
            Check(
                "hidden window does not cut a hole into the window below",
                CYAN,
                True,
                WINDOW_PIXELS * 95 // 100,
            ),
            lambda: None,
        )
    except Exception as exc:
        print(f"ERROR: {exc!r}", flush=True)
        failures.append(f"error: {exc!r}")
    finally:
        if sink is not None:
            sink.stop()
        for proc in reversed(procs):
            if proc.poll() is None:
                proc.send_signal(signal.SIGTERM)
        for proc in reversed(procs):
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()

    if failures:
        print(f"{len(failures)} check(s) failed; logs in {logs}", flush=True)
        return 1
    print("all checks passed", flush=True)
    return 0


if __name__ == "__main__":
    if shutil.which("pipewire") is None or shutil.which("wireplumber") is None:
        print("pipewire and wireplumber are required", file=sys.stderr)
        sys.exit(2)
    sys.exit(main())
