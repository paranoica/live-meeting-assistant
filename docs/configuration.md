# Configuration

Almost everything is in the settings window (`Ctrl+Alt+,`). It saves your choices to `settings.toml`.
`config.toml` beside it is optional and is for the rest; its keys and defaults are in
[`config.example.toml`](../crates/lma-core/config.example.toml). What you set in the window wins.
[Where the files are](privacy.md#what-is-stored).

## Speech recognition

| Engine | Runs on | Good for |
|---|---|---|
| `hybrid` (default) | processor and graphics card | a draft in about 0.4 s, replaced by accurate text about 1.6 s after the phrase |
| `whisper` | graphics card | the most accurate text, no draft |
| `parakeet` | processor | computers without a suitable graphics card; more mistakes in technical terms |

Whisper is large-v3-turbo; Parakeet is NVIDIA's v3. The times are from a GTX 1060. Whisper uses
Vulkan on Linux and Metal on Apple silicon. On Windows and Intel Macs it runs on the processor.
On any x86_64 computer Whisper needs a processor with AVX2; without it Parakeet writes the text.

- **Memory.** Whisper takes about 950 MB of video memory, 1.5 GB with the language detector. When
  there is no room and the processor is too slow for it, the Parakeet draft stays as the text.
- **Built-in graphics.** Its speed is measured once, at the first start. When a phrase takes more than
  2 seconds, the Parakeet draft stays as the text. To measure again, delete `cpu-speed.toml` in the
  [data folder](privacy.md).
- **Language.** `auto` picks Russian or English for each phrase. A fixed language is a little faster.
- **Terms.** The `it` and `med` dictionaries help with words of the field. Add project names,
  surnames and abbreviations in **Custom words**.
- **Voices.** The people on the other side get numbers by voice. One person who speaks two
  languages may get two numbers.
- **Headphones** give the best result. Without them the microphone hears the call too; LMA drops
  such repeats, but not every one.

## Language models

The list in **Models** is an order of priority: LMA takes the first provider that is turned on and has a
key, and moves to the next when one fails before its first word. Each provider has a test button and
a speed test. **Add provider** takes any server with an OpenAI-compatible API.

| Provider | Variable, if you do not use the keyring |
|---|---|
| Claude | `ANTHROPIC_API_KEY` |
| OpenAI | `OPENAI_API_KEY` |
| Gemini | `GEMINI_API_KEY` |
| DeepSeek | `DEEPSEEK_API_KEY` |
| Grok | `XAI_API_KEY` |

### Local models

Install [Ollama](https://ollama.com). LMA starts it when needed and downloads models from the
settings. Measured beside Whisper on a GTX 1060 with 6 GB, on eight interview questions:

| Model | Whole answer | Right | Sees the screen |
|---|---|---|---|
| `gemma3:4b` (default) | 1.5 to 4 s | about 75% | yes |
| `qwen3-vl:4b-instruct` | 1 to 4 s | about 90% | yes |
| `qwen2.5:3b` | 0.5 to 2.5 s | about 60% | no |
| `qwen2.5:1.5b` | 0.5 to 2 s | about 35% | no |

Eight questions are few: the share moves by one answer from run to run. `qwen3-vl:4b-instruct` needs
about 4 GB of video memory, `gemma3:4b` about 3 GB. Models that think before they answer are too
slow for a live call.

Ollama gives a model 4096 tokens by default, and LMA shortens the prompt to fit. For longer
documents start Ollama with `OLLAMA_CONTEXT_LENGTH=8192`; this takes more video memory.

## Answers

**Answers & prompts** holds what the model knows about you and the call:

- **Call type**: technical interview, behavioural, system design, live coding, interview in
  English, work meeting, client and sales.
- **Résumé** and **Company & product**: PDF, Markdown or text, up to 20 000 characters each for
  a cloud model.
- **Who you are & how to answer** and **Notes for the call**: free text.
- **Answer language**, **Answer length** and **Answer tone**.

**What the AI receives** shows the exact text the model gets. Models take figures and names from your
documents, but they can invent a story when asked about something the documents do not say. Write
your real stories down.

A **profile** is a named set of all this. What a profile leaves empty comes from the main one.

## Commands

The Linux packages include `lma`, which talks to the running app. The same words work on every
system as `lma-desktop <command>`.

| Command | Action |
|---|---|
| `ask`, `solve`, `add-shot` | Hint, Solve, add a screenshot |
| `question` | open the field for a question |
| `summary` | sum up the call into its history folder |
| `record`, `clear` | start or pause listening, new conversation |
| `auto` | auto mode: answer each question from the others without a key press; off at each start |
| `toggle`, `focus`, `read-mode` | show or hide, focus, next reading mode |
| `zoom-in`, `zoom-out`, `opacity-up`, `opacity-down`, `reset-view` | look of the panel |
| `stealth-test` | check whether a capture sees the panel |
| `url` | print the link of the phone page |
| `settings`, `status`, `quit` | open the settings, one line of state, quit |

Only `lma` has these:

| Command | Action |
|---|---|
| `lma question TEXT` | ask the model TEXT |
| `lma retranscribe DIR` | recognise a saved recording again into a cleaner transcript |
| `lma init-config` | write `config.toml` from the example |
| `lma check-config` | check the file and list the providers that have keys |
| `lma setup` | download the models and set up the permissions from a terminal |
| `lma setup-keys`, `lma unset-keys` | put the hotkeys into GNOME's own shortcuts, or remove them |
