# LMA — Live Meeting Assistant

Live subtitles of a meeting on Linux, from your microphone **and** from what the other people
say (the system audio going to your headphones), plus an on-demand answer from an LLM: press a
key and the transcript so far, with a screenshot of your screen, goes to Claude (or OpenAI,
Gemini, DeepSeek, a local Ollama — whichever has a key), and the answer streams in word by word.

The answer and the subtitles show up in two places:

- an **overlay** at the top centre of the screen, next to the webcam: always on top, never
  takes focus, clicks pass through it;
- a **page on your phone or tablet** on the same network, which can never appear in a screen
  share because it is not on your screen.

Written in Rust. Built for GNOME on Wayland (tested on GNOME 51, PipeWire 1.6); the parts are
standard (PipeWire, xdg-desktop-portal, XWayland), so other desktops mostly work too.

## What it can and cannot hide

On GNOME, **the overlay is visible when you share your whole screen.** GNOME's screen cast
copies the finished frame of the monitor (`meta-stream-source-monitor.c`, a framebuffer blit),
so no window flag or extension can keep a window out of it. What works:

| Situation | Stays private |
|---|---|
| Phone/tablet page (`lma url`) | always |
| Sharing a single window, not the screen | yes |
| Overlay on a monitor you do not share | yes |
| KDE Plasma 6.6+ ("Hide from ScreenCast") or Hyprland 0.50+ (`noscreenshare` rule) | yes, with the compositor's own setting |
| GNOME with the patched Mutter from [`apps/mutter-patch`](apps/mutter-patch) | yes, the overlay sets `_LMA_HIDE_FROM_SCREENCAST` |
| GNOME, stock Mutter, whole screen shared | **no** |

## Install

Build dependencies (Arch): `rust`, `clang`, `pipewire` (headers included), `libx11`, and for
speech recognition `cmake`, `vulkan-headers`, `shaderc`.

```sh
cd apps/lma
cargo build --release
install -Dm755 target/release/lma ~/.local/bin/lma
install -Dm644 -t ~/.local/lib/lma target/release/libsherpa-onnx-c-api.so target/release/libonnxruntime.so
```

The tao + wry shell (overlay + settings windows) is `apps/lma-desktop`; build it with
`cargo build --release -p lma-desktop` and install the `lma-desktop` binary the same way. It
carries the same rpath (`$ORIGIN:$ORIGIN/../lib/lma`), so the two shared libraries beside it (or
in `../lib/lma`) are found without `LD_LIBRARY_PATH`.

Packages are built in Docker: `apps/lma-desktop/packaging/linux/build.sh deb` makes one `.deb`
on Ubuntu 24.04 that installs on Ubuntu 24.04 and 26.04 and Debian 13, and `build.sh rpm` makes
the Fedora `.rpm`. Both land in `target/packages`. The Windows installer comes from
`apps/lma-desktop/packaging/windows/build.sh`: it cross-builds with `cargo xwin` and packs a
per-user NSIS setup (no admin rights, WebView2 installed if missing) into the same folder. It is
not code-signed, so SmartScreen warns on first run.

Then, once per user:

```sh
lma init-config          # writes ~/.config/lma/config.toml from the example
lma setup                # desktop entry for the portals + screenshot permission for LMA
export ANTHROPIC_API_KEY=...   # or paste the key in the settings window, Models section
lma check-config         # shows which providers have keys
```

### Speech recognition

The default build runs two recognisers on every phrase (`stt.engine = "hybrid"`): Parakeet v3
on the CPU gives a draft in ~0.4 s, shown fainter in the subtitles, and Whisper large-v3-turbo
on the GPU through Vulkan replaces it with accurate text ~1.6 s after the phrase ends. A Hint
goes with Whisper's text by default (`llm.wait_for`, see the example config). Build
dependencies: `cmake`, `vulkan-headers`, `shaderc`. The models go in
`~/.local/share/lma/models`; when one is missing the other works alone and the panel says so.
Whisper runs in a process of its own (`lma stt-worker`, started by LMA): whisper.cpp ends the
whole process on a failed assertion or a GPU out of memory, and then only the worker goes. LMA
starts it again once; if it dies again, the drafts stay as the text and the panel says so.

Before Whisper loads, the worker checks the free video memory of each GPU (`lma check-config`
lists them) and takes a card of its own before one built into the processor, then the one with
the most room (~950 MB with turbo, ~1.5 GB with the language detector). With no room anywhere
it measures once how fast this computer's CPU runs the model (cached in
`~/.local/share/lma/cpu-speed.toml`): within ~2 s a phrase Whisper runs on the CPU, otherwise
the drafts stay as the text, or with `engine = "whisper"` Parakeet recognises instead. On an
i7-7700K turbo takes ~35 s a phrase on the CPU; with Whisper loaded, filling the rest of the
video memory did not stop it.

| `stt.engine` | Model | Runs on |
|---|---|---|
| `hybrid` (default) | both below | Parakeet ~1.2 GB RAM and ~3% CPU on top of Whisper |
| `whisper` | `ggml-large-v3-turbo-q5_0.bin`, optionally `ggml-small-q5_1.bin` | GPU (Vulkan); ~1.7 s per utterance on a GTX 1060 |
| `parakeet` | `sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8` | CPU; ru, en and more; ~0.5 s, more mistakes |

With `stt.language = "auto"` the language of each utterance has to be detected first. Whisper
small (`ggml-small-q5_1.bin`, 190 MB) does that in ~0.3 s when it is in the models directory;
without it the main model does, which costs a second pass of its encoder (~2.6 s per utterance
in all). A fixed `ru` or `en` skips detection: ~1.4 s.

On our recordings (Russian and English IT and medical text) Whisper made the fewest
mistakes by far, and the only readable Russian-with-English-terms transcript; Parakeet is
close on plain speech and loses terms (`Redis` as «Рейдис», `Argo CD` as «Аргу Сиди»).
sherpa-onnx comes as shared libraries, which the binary looks for beside itself or in
`../lib/lma` (the second `install` above); `--no-default-features --features whisper` builds
Whisper alone without them.

The models download by themselves: on a first start the settings window opens at Setup with a
button for them, and `lma setup` does the same in a terminal (it also adds the desktop entry,
allows LMA screenshots and checks PipeWire, the GPU, pdftotext, Ollama and the portal). A
broken download goes on from where it stopped; each file is checked against its size and
SHA-256. Each step stands alone: one that fails says why, and LMA runs with what is there. By
hand, the same:

```sh
cd ~/.local/share/lma/models   # mkdir -p first
curl -L https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2 | tar xj
curl -LO https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin
curl -LO https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin
curl -LO https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx
curl -LO https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/nemo_en_titanet_small.onnx
```

Phrases are cut by Silero VAD (`stt.vad`), which on our nine recordings gave Whisper
13.5% WER against 14.6% when cutting by loudness, and takes no tone or noise for speech. The
call's side may hold several people: each phrase gets a voice print (`stt.voices`, NeMo
TitaNet small, ~50 ms on the CPU) and a voice number, shown as «Собеседник 2» once a second
voice has spoken. On labelled test voices it kept 28 of 28 phrases with their speaker; one
person speaking two languages may still get two numbers. Without headphones the microphone
also hears the call; a "Me" phrase that repeats a "Them" phrase at the same time is dropped as
that echo.

`lma bench-stt DIR` measures error rates and latency on recordings with known text (see
`apps/lma/bench/texts/README.md`); `--dicts it,med`, `--prompt TEXT` and `--no-vocab` change
Whisper's term hint, `--detect PATH` and `--no-detect` the language detector.

### API keys

A key pasted in the settings window (Models) goes to the GNOME keyring through the Secret
Service, labelled `LMA: ANTHROPIC_API_KEY` and so on, and is read from there at start; LMA
writes it to no file of its own. An environment variable of the same name wins over it. The
window never shows a saved key again, only that one is saved, with a button to remove it.

### Answers without an API key

When no provider has a key, answers come from a local model through
[Ollama](https://ollama.com) on 127.0.0.1:11434. When a local model is the one that would answer,
at start or after switching to it in the settings, LMA starts `ollama serve` itself if nothing
answers there (log in `~/.local/state/lma/ollama.log`) and stops it when LMA ends; a server
that was already running is left alone. The settings window's Models
section lists the measured models, downloads one and takes any other name from the Ollama
library. Measured beside Whisper on a GTX 1060 6 GB, warm, on the eight interview cases of
`apps/lma/bench/hints.toml` (a CV and a client document, questions in Russian and English):

| Model | Whole answer | Right | Sees the screen |
|---|---|---|---|
| `gemma3:4b` (default) | 1.5–4 s | ~75% | yes |
| `qwen2.5:3b` | 0.5–2.5 s | ~60% | no |
| `qwen2.5:1.5b` | 0.5–2 s | ~35% | no |
| `qwen3-vl:4b-instruct` | 1–4 s | ~90% | yes |

The share right moves by about one case in eight from run to run; the typical misses are a
wrong count of years, a garbled number, a thin technical answer. `qwen3-vl:4b-instruct` takes
~4 GB of video memory against ~3 GB for `gemma3:4b`, so on a 6 GB card it runs partly on the
CPU beside Whisper; on a smaller card `gemma3:4b` is the safer pick. `cargo test --release --
--ignored bench_hints --nocapture` runs the cases again.

The Hint names the question it is about and its language, found in the last lines, and the
model answers in the participant's own voice, with facts about them only from the CV. When no
question was found the default task gives way to two lines of notes on what was said.

LMA loads the local model once Whisper is on the GPU and keeps it loaded while it is the
provider that would answer, so the first Hint does not wait ~10 s for it. Loaded the other way
round, a 4B model can leave Whisper no video memory, and recognition falls back to Parakeet.
"Thinking" models (`qwen3-vl:4b`, `qwen3:*`) reason for half a minute before the first word and
do not suit a live call.

Ollama gives a model a window of 4096 tokens and silently drops the middle of a longer prompt,
the system prompt and the question with it. For a local model LMA fits the whole prompt into
the window Ollama reports: ~7900 characters at 4096 tokens, of which up to ~2000 for each
document and the newest part of the meeting for the rest. A bigger window
(`OLLAMA_CONTEXT_LENGTH=8192` for `ollama serve`, or `PARAMETER num_ctx` in a model's own
Modelfile) gives more room and takes more video memory; LMA reads each model's window from
Ollama. When a cloud model is first in line and a local one may take over, LMA builds the
prompt for both, and the local model gets the one that fits it.

### Meeting history

Each meeting is kept in `~/.local/share/lma/sessions/<date_time>/` (`[session] save = true`):
`transcript.md` is written line by line as the words become final, so a crash loses nothing
said before it; `hints.md` holds every hint and solution; `lma summary` writes `summary.md`. New
conversation starts the next folder. With `sound = true` both channels are kept as
`mic.wav` and `system.wav` (~115 MB an hour each); recording a call needs the other side's
consent in many countries. The settings window lists the meetings under History, where a
recording can be re-transcribed: `lma retranscribe DIR` (or the button) reruns Whisper over the
saved sound into a cleaner `transcript.md`, keeping the live one as `transcript.live.md`.

### Kinds of call and profiles

The settings window (Answers and prompts) picks the kind of call, which sets what a Hint and
Solve ask for (`llm.preset`): technical interview (default), behavioural and HR, system design,
live coding, interview in English, work meeting (decisions and next steps), client and sales. A
task written in the config (`llm.task`, `llm.solve_task`) wins over the preset's. On the cases in
`apps/lma/bench/hints.toml` the local models keep to the CV and documents for numbers (pay,
prices) but still make up a story when asked about a conflict the CV does not describe; write
your real stories into the CV or About.

A profile is a named set on top of the default one: its own kind of call, About, languages and
documents, for example one per company. What a profile leaves unset comes from the default
profile, documents included (a CV usually serves every interview); its documents live in
`~/.local/share/lma/context/profiles/`.

### Documents for hints

The settings window (Answers and prompts) takes a CV and a document about the client and its
product: PDF (through `pdftotext` from poppler), Markdown or plain text. LMA keeps their text in
`~/.local/share/lma/context/` and adds it to the system prompt of every ask, so a question about
your experience is answered from the CV. A cloud model gets up to 20 000 characters of each.

## Use

```sh
lma run                  # start; prints the phone page URL
lma ask                  # Hint: answer the question just asked, or sum up
lma solve                # Solve the task on the screen (code, a test question, an error)
lma summary              # sum up the meeting so far, also into the session's summary.md
lma retranscribe DIR     # re-recognise a session's recording into a cleaner transcript
lma question [TEXT]      # ask the model TEXT, or open a window to type it (Ctrl+Alt+I);
                         # the phone page has the same field. The meeting goes along as context
lma toggle               # hide/show the overlay
lma focus                # make the overlay clickable and draggable, or click-through again
lma read-mode            # next reading mode: normal, column, prompter
lma record               # pause/resume listening; paused, the microphone is released
lma clear                # new conversation: the model forgets earlier answers
lma zoom-in / zoom-out   # overlay size; opacity-up / opacity-down for transparency
lma settings             # open the config file
lma reset-view           # overlay back to its configured size and place
lma url                  # print the phone page URL again
lma status
lma quit                 # or Ctrl+C
```

| Hotkey | Does |
|---|---|
| Ctrl+Alt+Space | Hint |
| Ctrl+Alt+S | Solve |
| Ctrl+Alt+V | Show/Hide |
| Ctrl+Alt+G | Focus: clickable and draggable panel |
| Ctrl+Alt+J | Reading mode: normal, narrow column under the camera, prompter that follows your speech |
| Ctrl+Alt+O | Pause/resume recording |
| Ctrl+Alt+N | New conversation |
| Ctrl+Alt+= / Ctrl+Alt+- | Overlay bigger / smaller |
| Ctrl+Alt+] / Ctrl+Alt+[ | More opaque / more transparent |
| Ctrl+Alt+, | Settings |

Hotkeys come from the GlobalShortcuts portal: on the first `lma run` GNOME shows an
**Add Keyboard Shortcuts** dialog; press **Add** (you can change the keys there, and the panel
shows the keys GNOME actually bound). GNOME remembers the choice and asks again only when the
list changes. While that dialog waits, the panel says so. Where GNOME has no such portal
(Ubuntu 24.04), the app adds the keys to GNOME's own custom shortcuts (Settings → Keyboard), each
running one of the commands above; once a portal holds the keys, those entries are removed.

To start with the desktop session instead of by hand, install the user units from
`apps/lma-desktop/systemd/` (they assume the repository in `~/projects/live-meeting-assistant`):

```sh
cp apps/lma-desktop/systemd/sidepanel.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now sidepanel.service
journalctl --user -u sidepanel -f      # the app's log
```

The app restarts after a crash but not after you quit it. It starts `ollama serve` by itself
when the local model needs it, so Ollama needs no unit of its own.

The panel: a bar with Show/Hide, Scale, Focus, Opacity, RU/EN and Reset; the recording clock;
Hint (with Auto), Solve; the question being answered; the answer card with headings, lists and
code. Clicks pass through the panel until **Focus** is on; then its buttons work and it can be
dragged. Scale, opacity, language and position are remembered in
`~/.local/state/lma/overlay.toml`; Reset goes back to the config. **Auto** (answer by itself when
someone asks a question) needs real speech recognition and stays off with the placeholder.

`lma run --no-overlay` runs with the phone page only; `--no-web` without the page.

## How it works

```
mic ──────────────┐  PipeWire capture streams, 16 kHz mono f32
system output ────┘  (monitor of the default sink)
        │  mixed in-process (audio/mix.rs)
        ▼
  2 s windows ──► Transcriber::transcribe_chunk ──► transcript (memory only)
                                                        │
  hotkey / `lma ask` ──► screenshot (portal) + transcript ──► LLM router ──► overlay + phone page
```

- **Audio.** Two PipeWire capture streams, the microphone ("me") and the system output
  ("them"), kept apart; nothing in the system audio graph changes. `audio.source = "system"`
  never opens the microphone.
- **Speech to text.** Each stream is cut into utterances by loudness (`audio/utter.rs`: 600 ms
  of quiet ends one, 15 s at most) and recognised one at a time on a thread of its own
  (`stt.rs`: Whisper, Parakeet or the placeholder). The transcript the model gets marks
  each line `Me:` or `Them:`.
- **LLM.** `llm/` speaks three wire dialects — Anthropic Messages, OpenAI Chat Completions (also
  DeepSeek, OpenRouter, Ollama, LM Studio, vLLM) and Gemini — with streaming. Providers are
  tried in `llm.order`; one without a key is skipped, one that fails before its first token
  hands over to the next. Text-only providers get the transcript without the screenshot.
  Claude defaults to `claude-opus-5-5` at `effort = "low"` with server-side refusal fallbacks.
- **Overlay.** An override-redirect XWayland window (GNOME has no layer-shell for native Wayland
  windows to stay on top), type `NOTIFICATION`, empty XShape input region (click-through; focus
  mode restores it), rendered with egui/wgpu. Opacity is `_NET_WM_WINDOW_OPACITY`, applied by the
  compositor, so it works on NVIDIA too, where the XWayland surface has no alpha channel.
- **Screenshot.** xdg-desktop-portal Screenshot, non-interactive; the overlay hides itself for
  the shot. GNOME saves the file to `~/Pictures`; LMA reads it and deletes that one file.
- **Phone page.** axum over HTTPS on the LAN address (`web.bind = "auto"` skips VPN, Docker
  and CGNAT interfaces), port 47615, a 256-bit token in the URL, read-only Server-Sent Events.
  The self-signed certificate is made once and kept in `~/.local/share/lma/tls`; the phone asks
  to accept it the first time — compare the SHA-256 that `lma run` prints.

## Privacy and security

- The transcript lives in memory only and is sent only when you ask, to the provider that
  answers. Nothing is written to disk.
- API keys are read from environment variables named in the config; the config file never
  holds a key, and keys are never logged.
- The phone page is HTTPS with a self-signed certificate plus the token. Check the
  fingerprint once when the phone asks; with `web.tls = false` the page is plain HTTP and
  readable by anyone sniffing the network.
- The control socket is `$XDG_RUNTIME_DIR/lma/control.sock`, mode 0600, and checks the peer's uid.
- Recording other people may need their consent where you live.

## Layout

| Path | What |
|---|---|
| `apps/lma/` | the Rust application (`cargo test`, `cargo clippy`) |
| `apps/lma/config.example.toml` | every setting with its default |
| `apps/mutter-patch/` | optional GNOME Mutter 51.1 patch that keeps marked windows out of screen casts |

## Development

```sh
cd apps/lma
cargo test           # unit and local-server tests; no display or audio needed
cargo clippy --all-targets -- -D warnings
cargo fmt
```

Overlay smoothness: a debug build started with `LMA_UI_BENCH=1` (for example
`LMA_UI_BENCH=1 apps/lma-desktop/run.sh --config test.toml`, with `[hotkeys] portal = false` in
the test config) plays scripted scenes in the real overlay, prints frame-time p50, p95 and the
longest frame per scene as JSON lines and quits. On a 60 Hz screen every scene should keep p95
under 33 ms.

## Licence

MIT, see `LICENSE`.
