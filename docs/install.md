# Install

The files are on the [Releases page](https://github.com/paranoica/live-meeting-assistant/releases).
The [guide on the website](https://livemeetingassistant.vercel.app/guide) shows the same steps in pictures.
The installed app is called **sidepanel**; the README says why.

## Windows 10 and 11

1. Run `sidepanel-<version>-setup.exe`. It installs for your user only and needs no administrator
   rights. WebView2 is added if Windows does not have it.
2. SmartScreen warns about an unknown publisher, because the installer has no paid certificate.
   Choose **More info**, then **Run anyway**.
3. Allow the microphone if Windows asks: **Settings, Privacy & security, Microphone**.

Whisper runs on the processor on Windows and can be slow there. The **Recognition** tab of the
settings offers Parakeet alone, which is much lighter.

## macOS 14.4 and newer

1. Open `sidepanel-<version>-arm64.dmg` (Apple silicon) or `sidepanel-<version>-x86_64.dmg` (Intel)
   and drag the app to **Applications**.
2. The app is not notarised, so macOS blocks the first start. Open **System Settings, Privacy &
   Security**, find the message about sidepanel and press **Open Anyway**.
3. Grant what it asks for: the microphone (your side), system audio (the other side) and screen
   recording (screenshots for Solve).

macOS asks for sound when you first start listening (`Ctrl+Option+O`), so do that once before a call.
The permission windows belong to macOS, name the app and are visible to
people who watch your screen.

On Intel Macs Whisper runs on the processor. When that is too slow, Parakeet writes the text.

## Linux

| System | Command |
|---|---|
| Ubuntu 24.04 and 26.04 | [the two commands below](#ubuntu) |
| Debian 13 | `sudo apt install ./sidepanel_<version>_amd64.deb` |
| Fedora 44 and 45 | `sudo dnf install ./sidepanel-<version>.x86_64.rpm` |
| Arch, CachyOS | `yay -S sidepanel-git` |

### Ubuntu

```sh
sudo add-apt-repository ppa:paranoica/sidepanel
sudo apt install sidepanel mutter
```

This installs the app and the patched Mutter that hides the panel on GNOME. Both update with the
system. Log out and in again after installing. On another desktop leave out `mutter`.

To remove both and bring the ordinary Mutter back:

```sh
sudo apt install ppa-purge
sudo ppa-purge ppa:paranoica/sidepanel
```

The `.deb` from the releases page works on Ubuntu too, without updates.

### First start

Start **sidepanel** from the app list. To start it with the desktop session:

```sh
systemctl --user enable --now sidepanel
```

The first start asks for a few things:

- **Hotkeys.** GNOME shows **Add Keyboard Shortcuts**; press **Add**. On Ubuntu 24.04 GNOME has no
  such window, and the app adds the keys to **Settings, Keyboard** itself.
- **Screenshots.** The desktop asks once for permission. The **Setup** tab has a button for it.
- **PDF documents** are read best with `pdftotext`, from the `poppler-utils` package (`poppler` on
  Arch). Without it a simpler built-in reader is used.

### Hide the panel on GNOME

Stock GNOME puts every window into a shared screen. LMA needs a patched Mutter, the program that
draws GNOME.

On Ubuntu it comes with the [two commands above](#ubuntu).

Debian 13, and Ubuntu without the PPA:

```sh
. /etc/os-release && cd "$(mktemp -d)" && wget -nv -O- "https://github.com/paranoica/live-meeting-assistant/releases/latest/download/mutter-lma-$ID-$VERSION_ID.tar" | tar -x && ./install.sh
```

`mutter-lma-remove` brings the ordinary Mutter back.

Fedora 44 and 45:

```sh
sudo dnf copr enable paranoica/sidepanel
sudo dnf upgrade --refresh mutter
```

Arch and CachyOS:

```sh
yay -S mutter-lma
```

Read the [risks and the way back](../apps/mutter-patch/README.md#risk-and-rollback) first: when
Mutter crashes, the whole session ends. Log out and in again after installing.

A system update can bring a newer Mutter without the patch. LMA warns about it when it starts, and
**Check** on the **General** tab tests it at any time.

### Hide the microphone icon on GNOME

While LMA listens, GNOME 51 shows a microphone in the top bar. An optional extension hides it, and
also turns off the flash and the sound of a screenshot. From the repository folder:

```sh
mkdir -p ~/.local/share/gnome-shell/extensions
cp -r apps/gnome-extension/lma-stealth@paranoica ~/.local/share/gnome-shell/extensions/
```

Log out and in again, then turn it on:

```sh
gnome-extensions enable lma-stealth@paranoica
```

It hides the icon for every program, so GNOME no longer shows when another one uses the
microphone. The same command with `disable` brings the icon back.

### Hide the panel on Hyprland

Install `sidepanel-hyprland-stealth-git` from the AUR and load it in `hyprland.lua`:

```lua
hl.plugin.load("/usr/lib/sidepanel/sidepanel-stealth.so")
```

The plugin has to be rebuilt after every Hyprland update.
[More about the plugin](../apps/hyprland-plugin/README.md).

### KDE Plasma

Nothing to install. LMA loads a small KWin script on Plasma 6.6 and newer and removes it when it
quits. On an older Plasma the panel says that it is visible.

## Phone page

<img src="../assets/brand/phone.webp" width="260" align="right" alt="The phone page: subtitles, the last question and the answer">

Turn on **Settings, General, Page on your phone** and point the phone camera at the QR code. On the
first visit the phone warns about the certificate, because your computer made it. Compare the
fingerprint in the phone's certificate details with the one in the settings, then continue.

When the page does not open, check that the phone is on the same network and that the firewall lets
TCP port 47615 in. Windows asks about this itself: allow private networks. On Linux:

```sh
sudo ufw allow 47615/tcp                  # Ubuntu with ufw
sudo firewall-cmd --add-port=47615/tcp    # Fedora, until the next restart
```

Guest Wi-Fi often keeps devices apart; the page cannot work there.

## Build from source

You need Rust 1.96 or newer, `clang` and `cmake`. On Arch the rest is:

```sh
sudo pacman -S --needed gtk3 webkit2gtk-4.1 libsoup3 libpipewire libxkbcommon-x11 pkgconf shaderc vulkan-headers
cargo build --release -p lma-desktop -p lma
target/release/lma-desktop
```

`lma-desktop` is the app. `lma` is the command-line tool for Linux.

Packages, each into `target/packages`:

| Package | Command | Needs |
|---|---|---|
| deb | `apps/lma-desktop/packaging/linux/build.sh deb` | Docker |
| rpm | `apps/lma-desktop/packaging/linux/build.sh rpm` | Docker |
| Windows installer | `apps/lma-desktop/packaging/windows/build.sh` | `cargo-xwin`, Docker |
| macOS image | `SIDEPANEL_ARCHS="arm64 x86_64" apps/lma-desktop/packaging/macos/build.sh` | a Mac, `rustup target add` for the other architecture |
