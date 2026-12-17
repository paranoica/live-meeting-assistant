# sidepanel-stealth

A Hyprland plugin, the Hyprland counterpart of `apps/mutter-patch`. Windows of
the app stay on the physical screen but are left out of screen captures.

Built and tested against Hyprland 0.57.2 (commit
`11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947`, the Arch and CachyOS package
`hyprland 0.57.2-4`).

## What it does

A window is hidden when its class (Wayland `app_id`) contains
`io.github.sidepanel`. No window rule is needed, so a config reload, which drops
rules added with `hyprctl eval`, does not expose it. A development build with
another app id (`io.github.dev.PanelDev`) is not hidden.

For such windows:

- Monitor captures and region captures (the xdg-desktop-portal-hyprland
  ScreenCast portal, `grim`, `wf-recorder -g`) do not contain the window, its popups,
  subsurfaces, border or shadow. What is beneath the window shows in the
  capture instead of a black box.
- Workspace captures (the portal's workspace source) do not contain the window
  either.
- Sharing the window itself is denied only while the window has the
  `no_screen_share` rule, as in stock Hyprland. The plugin does not change
  window shares.

Other `no_screen_share` windows and layers keep the stock behaviour: a black
box in monitor and region captures.

### How

Stock Hyprland builds a monitor or region capture by copying the frame that is
already on screen, then paints black boxes over `no_screen_share` windows.
The plugin hooks `Screenshare::CScreenshareFrame::renderMonitor`.
While a hidden window is visible on the captured monitor (or a `no_screen_share`
window is fading out there), the hook renders the monitor scene again into the
capture buffer. For that render it marks the hidden windows as not shown, and it
sets the capture flag that makes Hyprland's renderer skip `no_screen_share`
content. It then paints the stock black boxes over the other `no_screen_share`
windows and layers, and the cursor if the client asked for it. When no hidden window is
on that monitor, or the session is locked, the stock function runs unchanged.

A DMA-BUF capture buffer has no texture to blur from, so in that case the
re-render draws windows and layers without blur. If something else on the
monitor needs blur in that case (an open special workspace with
`decoration:blur:special`, a layer with `blur_popups`, a fading window that had
blur), that frame takes the stock path instead.

Workspace captures already render the workspace scene and skip
`no_screen_share` content. The plugin also hooks
`Screenshare::CScreenshareFrame::renderWorkspace` and marks the hidden windows
as not shown while it runs.

The cost is one extra scene render per captured frame, only while a hidden
window is on the captured monitor. Nothing runs per output frame.

## Build

Needs the Hyprland headers that match the running Hyprland (on Arch and
CachyOS they come with the `hyprland` package), `pkgconf` and a C++23 compiler.

```sh
cd apps/hyprland-plugin
make
```

The result is `sidepanel-stealth.so`.

## Load

```sh
hyprctl plugin load "$PWD/sidepanel-stealth.so"
hyprctl plugin list
hyprctl plugin unload "$PWD/sidepanel-stealth.so"
```

`hyprctl plugin load` takes an absolute path. Loading and unloading make
Hyprland reload its config.

To load it at login, add to `hyprland.lua` (the AUR package installs it to
`/usr/lib/sidepanel/sidepanel-stealth.so`):

```lua
hl.plugin.load("/absolute/path/to/sidepanel-stealth.so")
```

A config reload keeps it loaded once.

The plugin refuses to load when the Hyprland it runs in is not the one whose
headers it was built against (commit and library versions differ). Loading then
fails with `built for a different Hyprland (...)`, a red notification shows,
and nothing is hooked. Rebuild after every Hyprland update.

### hyprpm

Until the plugin is published, build it locally and load it with
`hyprctl plugin load` as above.

`hyprpm` reads `hyprpm.toml` from the root of a git repository, so for hyprpm the
plugin has to live at the root of its own repository (for example one made with
`git subtree split --prefix apps/hyprland-plugin`). `hyprpm.toml` has no
`commit_pins` yet, so hyprpm builds the repository's current commit. Add a pin
(Hyprland commit, plugin commit) once a published plugin commit exists.

On Arch and CachyOS `hyprpm` is a separate package (`pacman -S hyprpm`).

```sh
hyprpm update
hyprpm add https://example.invalid/sidepanel-stealth.git
hyprpm enable sidepanel-stealth
hyprpm reload
```

`hyprpm update` and `hyprpm reload` unload plugins that were loaded by hand
with `hyprctl plugin load`. Use one way or the other, not both.

## How the app sees it

Request `j/plugin list` on Hyprland's command socket,
`$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock`. The reply is
a JSON array; the plugin is loaded when it has an entry whose `"name"` is
exactly `"sidepanel-stealth"`:

```json
[
{
    "name": "sidepanel-stealth",
    "author": "sidepanel maintainers",
    "handle": "561b1ca85c40",
    "version": "0.1.0",
    "description": "Leaves io.github.sidepanel windows out of monitor, region and workspace captures"
}]
```

With no plugins loaded the reply is `[]`.

Hyprland emits no event for plugin load or unload, but both reload the config,
which emits `configreloaded>>` on the event socket (`.socket2.sock`). A config
reload also drops every rule added with `hyprctl eval`. The plugin does not need
them for hiding, but rules the app relies on otherwise (overlay placement,
window-share denial through `no_screen_share`) have to be added again. So the
app should, on start and on every `configreloaded>>`, check `j/plugin list` and
add its rules again.

## Verify

1. Load the plugin.

2. Open a stand-in window with visible content, a control window of another
   class with `no_screen_share`, and a window with the development app id:

   ```sh
   kitty -o background=#ff0000 --class io.github.sidepanel.App --title settings &
   kitty -o background=#00ff00 --class lma.control --title control &
   kitty -o background=#0000ff --class io.github.dev.PanelDev --title dev &
   hyprctl eval 'hl.window_rule({ name = "ctl", match = { class = "lma\\.control" }, no_screen_share = true })'
   ```

3. Capture: `grim full.png`, `grim -g "100,100 640x480" region.png`,
   `wf-recorder -g "100,100 640x480" -f region.mkv`, or a portal screencast of
   the monitor (OBS, a browser).

Expected: the red window is on the screen but not in any capture, and what is
beneath it shows. The green window is a black box in captures, as in stock
Hyprland. The blue window shows in captures normally. `hyprctl reload` changes
none of this. With the plugin unloaded the red window shows in captures (or is a
black box if it has `no_screen_share`; a monitor-sized overlay with the rule
turns the whole capture black).

## Known limits

- The plugin depends on Hyprland internals (the hooked function's name and
  signature, private members of the screenshare classes). It must be rebuilt
  for every Hyprland release, and it can need changes when Hyprland changes
  that code.
- A window that is fading out after it closed carries no class. A hidden
  window's close animation is left out of captures only if the window had
  `no_screen_share`; without the rule the animation (a few hundred
  milliseconds) is captured. While any `no_screen_share` window fades out on the
  captured monitor, the plugin takes the re-render path, and that fading window
  is left out of the capture rather than shown, as stock does.
- Mirrored monitors fall back to the stock path.
- While the session is locked, captures take the stock path: a hidden window
  with `no_screen_share` is a black box, one without it shows.
- DMA-BUF captures (most GPU screencasts) show no blur, no `dim_around` and no
  window transform effects while a hidden window is on the captured monitor. While an open special workspace
  with `decoration:blur:special`, a layer with `blur_popups` or a blurred
  window's close animation is on that monitor, DMA-BUF frames take the stock
  path: a hidden window with `no_screen_share` is a black box, one without it
  shows.
- An input method popup is left out of monitor and region captures while one of
  the hidden windows has keyboard focus. Popups of other windows still show. In
  DMA-BUF captures with `decoration:blur:input_methods` on, an input method
  popup gets a wrong blur background.
- The drag icon of a drag started in a hidden window is captured.
- Tested with `grim` (full and `-g`), `wf-recorder -g`, a portal monitor and
  workspace screencast through xdg-desktop-portal-hyprland 1.5.0 (shm buffers)
  and an `ext-image-copy-capture` client with DMA-BUF buffers, at scale 1 and
  1.25. Rotated monitors, the locked-session path and the input method case
  were not tested live. Captures that bypass the compositor (KMS/DRM readback)
  are not covered.
