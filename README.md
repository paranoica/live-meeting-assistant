![LMA: live subtitles of a call and an answer to the last question in a dark panel](assets/brand/banner.webp)

# LMA, Live Meeting Assistant

LMA listens to your call, shows live subtitles of both sides and, when you press a key, answers
the question just asked. The answer streams into a small panel at the top of the screen, next to
the camera. The panel stays out of the shared screen on the systems [listed below](#where-the-panel-is-hidden).

It runs on Linux, Windows and macOS. Speech is recognised on your computer. The text
goes to a language model when you want an answer: Claude, OpenAI, Gemini, DeepSeek, Grok, any OpenAI-compatible server,
or a local model through [Ollama](https://ollama.com), with no key at all.

The interface is in English and Russian, and so is the speech recognition.

> The installed app is called **sidepanel**: in the app list, window titles, permission prompts and
> file names. That is a neutral name for the places other people may see. Same program.

## What it does

- **Hint** (`Ctrl+Alt+Space`) finds the last question in the conversation and answers it in your
  voice, using your CV, your documents and what was said before.
- **Solve** (`Ctrl+Alt+S`) takes a screenshot and solves the task on it: code, a test question, an
  error.
- **Subtitles** separate you from the others and number their voices.
- **Reading modes**: the usual panel, a narrow column under the camera, and a prompter that follows
  your speech.
- **Profiles** keep a CV, documents and the kind of call apart, for example one per company.
- **Phone page**: the same subtitles and answers on a phone or tablet in your network, opened with a
  QR code. A phone cannot show up in a screen share.
- **History** keeps the transcript and the answers of each call on your disk.

<p>
  <img src="assets/brand/solve.webp" width="49%" alt="A solved coding task in the panel">
  <img src="assets/brand/models.webp" width="49%" alt="Settings: providers in order of priority and local models">
</p>

## Where the panel is hidden

| System | When you share the whole screen |
|---|---|
| Windows 10 (2004) and 11 | hidden |
| macOS 14.4 and newer | hidden |
| KDE Plasma 6.6 and newer | hidden |
| GNOME with the [patched Mutter](apps/mutter-patch) | hidden |
| Hyprland with the [sidepanel-stealth plugin](apps/hyprland-plugin) | hidden |
| GNOME without the patch, older Plasma, other desktops | **visible**; use the phone page |

**This is not invisibility.** Programs that read the picture below the desktop, such as GPU Screen
Recorder, OBS with KMS capture and some proctoring tools, still see the panel. The system's
microphone indicator also stays on. Press **Check stealth** in the settings before a call that
matters, and read [what was tested and what was not](docs/stealth.md).

## Install

Take the file for your system from [Releases](https://github.com/paranoica/live-meeting-assistant/releases):

| System | File |
|---|---|
| Windows | `sidepanel-<version>-setup.exe` |
| macOS, Apple silicon | `sidepanel-<version>-arm64.dmg` |
| macOS, Intel | `sidepanel-<version>-x86_64.dmg` |
| Ubuntu 24.04 and 26.04, Debian 13 | `sidepanel_<version>_amd64.deb` |
| Fedora 44 and newer | `sidepanel-<version>.x86_64.rpm` |
| Arch, CachyOS | `sidepanel-git` from the AUR |

The Windows and macOS builds are not signed with a paid certificate, so the system warns on the
first start. [docs/install.md](docs/install.md) shows what to click, how to install the GNOME and
Hyprland parts, and how to build from source.

## First start

1. The settings open at **Setup**. Download the speech models there, about 1.3 GB in all.
2. In **Models**, paste a key for one provider and turn it on, or do the same with a local model.
   Every provider is off until you turn it on.
3. In **Answers & prompts**, choose the call type and add your résumé.
4. Press `Ctrl+Alt+O` to start listening. Subtitles appear, and `Ctrl+Alt+Space` gives a hint.

An hour of interview on DeepSeek costs about $0.02 to $0.05. Speech recognition and local models
cost nothing.

## Hotkeys

| Keys | Action |
|---|---|
| `Ctrl+Alt+Space` (macOS: `Ctrl+Option+/`) | Hint |
| `Ctrl+Alt+S` | Solve the task on the screen |
| `Ctrl+Alt+D` | Add a screenshot to the next Solve |
| `Ctrl+Alt+I` | Type a question |
| `Ctrl+Alt+V` | Show or hide the panel |
| `Ctrl+Alt+G` | Focus: click, drag and resize the panel |
| `Ctrl+Alt+J` | Next reading mode |
| `Ctrl+Alt+O` | Start or pause listening |
| `Ctrl+Alt+N` | New conversation |
| `Ctrl+Alt+=` / `Ctrl+Alt+-` | Bigger, smaller |
| `Ctrl+Alt+]` / `Ctrl+Alt+[` | More opaque, more transparent |
| `Ctrl+Alt+,` | Settings |

Every key can be changed in the settings.

## Privacy

Sound is recognised on your computer and is not saved unless you turn that on. The transcript goes
to a provider only when you ask for an answer, or at each question if you switch auto mode on. Keys live in the system keyring. There is no
account, no server of ours and no telemetry. Details: [docs/privacy.md](docs/privacy.md).

Recording or transcribing a call may need the consent of the others where you live, and some
interviews and exams forbid any help. Checking that is up to you.

## Documentation

- [Install](docs/install.md): every system, permissions, building packages
- [Stealth](docs/stealth.md): how the panel is hidden, the test results, the limits
- [Configuration](docs/configuration.md): speech, models, documents, the config file, commands
- [Privacy](docs/privacy.md): what is stored, what is sent and where
- [Development](docs/development.md): layout of the code, tests, benchmarks

## Licence

AGPL-3.0-or-later, see [LICENSE](LICENSE). The Mutter patches are under GPL-2.0-or-later, as Mutter is. The Inter
and IBM Plex Mono fonts are under the SIL Open Font License.
