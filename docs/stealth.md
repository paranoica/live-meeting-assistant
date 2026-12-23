# Stealth

How the panel stays out of a shared screen, what was tested, and where it does not work.

## How it works

A call app does not photograph the screen. It asks the operating system for the picture. LMA marks
its windows so that the system leaves them out of that picture; you still see them.

| System | What hides the windows |
|---|---|
| Windows | `SetWindowDisplayAffinity` with `WDA_EXCLUDEFROMCAPTURE`, from Windows 10 2004 |
| macOS | `NSWindow.sharingType = .none` |
| KDE Plasma 6.6+ | a KWin script that sets `excludeFromCapture`, loaded while LMA runs |
| GNOME | patches for Mutter in [`apps/mutter-patch`](../apps/mutter-patch) |
| Hyprland | the plugin in [`apps/hyprland-plugin`](../apps/hyprland-plugin) |

What is under the panel shows in the shared picture, not a black box. The settings window is hidden
the same way. File dialogs belong to the system and are not hidden: choose files before the call.

## What was tested

In each test one computer shared its whole screen and a second participant recorded the picture
that arrived. Each run was repeated with hiding switched off, to be sure the panel would have been
seen.

| Shared from | Google Meet | Zoom | Microsoft Teams |
|---|---|---|---|
| Linux, GNOME with the patch | hidden, in Chrome | hidden, in Chrome | hidden, in Chrome |
| Windows 11 | hidden, in Edge | hidden, app | hidden, app |
| macOS 27.2 | not tested | hidden, app | not tested |

On macOS, Chrome's own screen capture was tested as well: hidden. KDE Plasma and Hyprland were
tested with screen capture, not in a call. macOS was tested on a virtual machine only.

## What still sees the panel

- **Programs that read the picture below the desktop**: GPU Screen Recorder, OBS with KMS capture,
  NvFBC. No window mark reaches that level.
- **Proctoring and monitoring software**, which may use the same methods, list running programs or
  watch the keyboard. LMA does not hide from it and is not meant to.
- **A camera** pointed at the screen, and a capture card on the cable.

## What others may notice anyway

- The system shows that the microphone is in use: an icon in the GNOME bar, a dot on macOS.
  On GNOME 51 an optional extension [hides the icon](install.md#hide-the-microphone-icon-on-gnome).
- Permission windows of the system name the app. Grant everything before the call.
- If Settings is open, Zoom on macOS lists it with an empty picture in its share window. Only the
  person who shares sees that list.
- The app is in the list of running programs, as `lma-desktop`.
- Your eyes. The panel sits under the camera for that reason, and the reading modes make it
  narrower.

## Check it yourself

1. **Settings, General, Check stealth** takes a screenshot through the system, looks for the panel in
   it and shows the result on the panel. Call apps record video, which can take another path, so a
   pass here is a good sign and not a proof.
2. For a real check, start a call with your second device, share the whole screen and look there.

The panel warns by itself when it finds that the system cannot hide it. No warning is not a proof
either. If hiding is not possible on your
system, share a single window instead of the whole screen, or use the
[phone page](install.md#phone-page).
