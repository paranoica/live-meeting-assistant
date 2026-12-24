<picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/banner-dark.svg"><img alt="LMA: Live Meeting Assistant" src="assets/readme/banner-light.svg"></picture>

<p align="center">Live subtitles of a call and answers on one key, in a panel the shared screen does not show.</p>

<p align="center">
  <a href="https://github.com/paranoica/live-meeting-assistant/releases"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/button-0-en-dark.svg"><img alt="Download" src="assets/readme/button-0-en-light.svg"></picture></a>
  <a href="docs/stealth.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/button-1-en-dark.svg"><img alt="What was tested" src="assets/readme/button-1-en-light.svg"></picture></a>
  <a href="docs/privacy.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/button-2-en-dark.svg"><img alt="Privacy" src="assets/readme/button-2-en-light.svg"></picture></a>
  <a href="https://livemeetingassistant.vercel.app"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/button-3-en-dark.svg"><img alt="Website" src="assets/readme/button-3-en-light.svg"></picture></a>
</p>

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/lang-en-on-dark.svg"><img alt="English" src="assets/readme/lang-en-on-light.svg"></picture>
  <a href="README.ru.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/lang-ru-off-dark.svg"><img alt="Русский" src="assets/readme/lang-ru-off-light.svg"></picture></a>
</p>

<p align="center"><picture><source media="(prefers-reduced-motion: reduce)" srcset="assets/readme/panel.webp"><img src="assets/readme/live.webp" width="760" alt="A question appears in the subtitles, then the answer is written under it."></picture></p>

The panel stays out of the shared screen on Windows, macOS and [some Linux desktops](#where-the-panel-is-hidden).

## What you get

<table>
<tr>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/solve-dark.webp"><img src="assets/readme/solve-light.webp" alt="A task from the screen solved with SQL in the panel."></picture></td>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/models-dark.webp"><img src="assets/readme/models-light.webp" alt="The settings: providers in order of priority and a local model."></picture></td>
</tr>
<tr>
<td valign="top">

**Tasks from the screen.** Solve takes a screenshot and works out the code, the test question or the error on it.

</td>
<td valign="top">

**Any model.** Claude, OpenAI, Gemini, DeepSeek, Grok, your own server, or a local one through [Ollama](https://ollama.com).

</td>
</tr>
</table>

- Answers use your CV, your documents and what was said before.
- Each company can have its own profile.
- The panel can be a narrow column under the camera or a prompter that follows your speech.
- Every call stays in the history on your disk.

## On a phone or a tablet

The same subtitles and answers open on any device in your network. Turn the page on in the settings and
scan the QR code.

<p align="center"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/dev-dark.webp"><img src="assets/readme/dev-light.webp" width="838" alt="A laptop with the meeting on its screen, and the subtitles with the answer on a tablet and a phone beside it."></picture></p>

Another device cannot show up in a screen share. Use it on the desktops where the panel is visible.

## Where the panel is hidden

| System | The panel when you share the whole screen |
|---|---|
| Windows 10 (2004) and 11 | hidden |
| macOS 14.4 and newer | hidden |
| KDE Plasma 6.6 and newer | hidden |
| GNOME with the [patched Mutter](apps/mutter-patch) | hidden |
| Hyprland with the [plugin](apps/hyprland-plugin) | hidden |
| GNOME without the patch, older Plasma, other desktops | **visible**, use the phone page |

Press **Check stealth** in the settings before a call that matters.

## Install

| System | Download |
|---|---|
| Windows 10 and 11 | [`.exe`](https://github.com/paranoica/live-meeting-assistant/releases) |
| macOS 14.4 and newer, Apple silicon | [`arm64.dmg`](https://github.com/paranoica/live-meeting-assistant/releases) |
| macOS 14.4 and newer, Intel | [`x86_64.dmg`](https://github.com/paranoica/live-meeting-assistant/releases) |
| Debian 13 | [`.deb`](https://github.com/paranoica/live-meeting-assistant/releases) |
| Fedora 44 and newer | [`.rpm`](https://github.com/paranoica/live-meeting-assistant/releases) |

On Ubuntu 24.04 and 26.04:

```sh
sudo add-apt-repository ppa:paranoica/sidepanel
sudo apt install sidepanel mutter
```

On Arch and CachyOS it comes from the AUR:

```sh
yay -S sidepanel-git
```

Windows and macOS warn on the first start, because the builds have no paid certificate. The
[install guide](docs/install.md) shows what to click, and the [guide on the website](https://livemeetingassistant.vercel.app/guide) shows every
step in pictures.

The installed app is called **sidepanel** in the app list, window titles and permission prompts. That is a
neutral name for the places other people may see.

## First call

1. The settings open at **Setup**. Download the speech models, about 1.3 GB.
2. In **Models**, paste a key for one provider or choose a local model, and turn it on.
3. In **Answers & prompts**, choose the kind of call and add your CV.
4. Press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>O</kbd> to start listening.
5. Press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Space</kbd> when you want an answer.

An hour of interview on DeepSeek costs about $0.02 to $0.05. Speech recognition and local models are free.

## Hotkeys

| Keys | Action |
|---|---|
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>O</kbd> | Start or pause listening |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Space</kbd> | Answer the last question |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>S</kbd> | Solve the task on the screen |

On macOS the answer is on <kbd>Ctrl</kbd>+<kbd>Option</kbd>+<kbd>/</kbd>.

<details>
<summary>All 12 keys</summary>
<br>

| Keys | Action |
|---|---|
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Space</kbd> | Hint: answer the last question |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>S</kbd> | Solve the task on the screen |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>D</kbd> | Add a screenshot to the next Solve |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>I</kbd> | Type a question |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>V</kbd> | Show or hide the panel |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>G</kbd> | Focus: click, drag and resize the panel |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>J</kbd> | Next reading mode |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>O</kbd> | Start or pause listening |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>N</kbd> | New conversation |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>=</kbd> / <kbd>-</kbd> | Bigger, smaller |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>]</kbd> / <kbd>[</kbd> | More opaque, more transparent |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>,</kbd> | Settings |

Every key can be changed in the settings.

</details>

## Privacy

<picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/flow-en-dark.svg"><img src="assets/readme/flow-en-light.svg" alt="The microphone and the call sound become text on your computer. The text goes to a language model only when you ask."></picture>

Speech becomes text on your computer, and sound is never sent anywhere. The transcript goes to a provider
when you ask for an answer, or at each question if you switch auto mode on. Solve also sends a screenshot,
unless you turn that off.

There is no account, no server of ours and no telemetry. Keys live in the system keyring. The
[privacy page](docs/privacy.md) lists everything that is stored and sent.

## Limitations

- This is not invisibility. GPU Screen Recorder, OBS with KMS capture and some proctoring tools read the
  picture below the desktop and still see the panel.
- The system shows that the microphone is in use. On GNOME 51 you can [hide that icon](docs/install.md#hide-the-microphone-icon-on-gnome)
  if you want to.
- Speech recognition knows English and Russian.
- KDE Plasma and Hyprland were tested with screen capture, not in a call. macOS was tested on a virtual
  machine.
- Recording or transcribing a call may need the consent of the others, and some interviews and exams forbid
  any help. Checking that is up to you.

## Documentation

<p align="center">
  <a href="docs/install.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-install-en-dark.svg"><img src="assets/readme/doc-install-en-light.svg" alt="Install: every system and permissions"></picture></a>
  <a href="docs/stealth.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-stealth-en-dark.svg"><img src="assets/readme/doc-stealth-en-light.svg" alt="Stealth: how it hides, tests and limits"></picture></a>
  <a href="docs/configuration.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-configuration-en-dark.svg"><img src="assets/readme/doc-configuration-en-light.svg" alt="Configuration: models, documents, files, commands"></picture></a>
  <a href="docs/privacy.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-privacy-en-dark.svg"><img src="assets/readme/doc-privacy-en-light.svg" alt="Privacy: what is stored and what is sent"></picture></a>
  <a href="docs/development.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-development-en-dark.svg"><img src="assets/readme/doc-development-en-light.svg" alt="Development: code layout, tests, benchmarks"></picture></a>
</p>

## Licence

AGPL-3.0-or-later, see [LICENSE](LICENSE). The Mutter patches are under GPL-2.0-or-later, as Mutter is.
The Inter and IBM Plex Mono fonts are under the SIL Open Font License.
