# Development

## Layout

| Path | What |
|---|---|
| `crates/lma-core` | everything without a window: speech, language models, history, hotkeys, phone page |
| `crates/lma-platform` | what differs between systems: sound, keyring, paths, screenshots, local socket |
| `apps/lma-desktop` | the app: `tao` windows with `wry` web views, the interface in `ui/`, packaging |
| `apps/lma` | the command-line tool for Linux, with an older `egui` panel (`lma run`) |
| `apps/mutter-patch` | patches that hide the panel on GNOME |
| `apps/hyprland-plugin` | the plugin that hides it on Hyprland |
| `apps/gnome-extension` | an optional extension that hides the microphone icon on GNOME |
| `apps/lma-diar` | an offline tool that separates voices in a recording |

## How it works

```
microphone ──┐                                                   ┌─► panel
             ├─► phrases ─► speech recognition ─► transcript ────┤
system sound ┘                                        │          └─► phone page
                                                      ▼
                        hotkey ─► question + CV + screenshot ─► language model ─► answer
```

- The microphone and the system sound are two separate streams, which is how LMA tells you from the
  others.
- Silero VAD cuts phrases. Whisper runs in a process of its own (`stt-worker`), because a failure of
  the graphics driver ends the whole process; the app starts it again.
- The panel is a transparent window over the whole monitor. Clicks go through everything but the
  visible parts.
- The panel, the phone page and the command line get their state from one hub in `lma-core`.

## Build and test

```sh
cargo build -p lma-desktop
apps/lma-desktop/run.sh --config test.toml

cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all

cd apps/lma-desktop/ui && npm install
for t in *.test.mjs; do node "$t"; done
```

The tests need no screen, sound or network; on Linux they need `pdftotext` from `poppler-utils`. For
a test config on GNOME set this, or each start opens a dialog about shortcuts:

```toml
[hotkeys]
portal = false

[overlay]
stealth = false   # lets you take screenshots of the panel
```

## Benchmarks

- `lma bench-stt DIR` measures errors and delay on recordings with known text; see
  [`apps/lma/bench/texts`](../apps/lma/bench/texts/README.md).
- `cargo test --release -p lma-core -- --ignored bench_hints --nocapture` asks local models the
  questions from `apps/lma/bench/hints.toml`.
- A debug build started with `LMA_UI_BENCH=1` plays scenes on the panel, prints frame times and
  quits. On a 60 Hz screen p95 should stay under 33 ms.

## Security-sensitive files

Changes here need a careful review: `crates/lma-core/src/web.rs` and `page.rs` (open to the local
network), `control.rs` (local commands), `portal.rs` (deletes the screenshot file it was given) and
the Mutter patches (a crash ends the GNOME session).
