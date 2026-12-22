# Privacy

LMA has no account, no server of its own and no telemetry.

## What leaves your computer

| When | What | Where |
|---|---|---|
| You press Hint or Solve, type a question here or on the phone page, or ask for a summary | the transcript, earlier questions and answers of this call, your CV and documents, what you wrote about yourself and in the notes | the first provider in your list that answers |
| You press Solve and **Attach a screenshot** is on, as it is by default | also a picture of the screen and the screenshots you added with `Ctrl+Alt+D` | the same |
| You ask for a hint or type a question and **Screenshot for hints too** is on; it is off by default | also a picture of the screen | the same |
| Auto mode is on (`lma-desktop auto`, off at each start) | the same as a hint, each time someone asks a question | the same |
| The app starts, or you press **Test connection** | your key and nothing about the call, to warm up the connection | every provider that is on and has a key |
| You run the speed test | seven built-in sample questions | the provider you test |
| **Smart retrieval from documents** is on; it is off by default | the question, your CV and the document about the company, when they are too long to send whole | the first Ollama in your list that is on |
| You download models | nothing about you | GitHub and Hugging Face for speech, the Ollama library for local models |

A provider that fails before its first word hands over to the next one in the list, which then gets
the same text. Turn off the providers that should never get it. With only a
model that runs in Ollama on this computer turned on, nothing about the call leaves it. An Ollama on
another computer, or one of its cloud models, does get the text.

Sound is never sent anywhere.

## What is stored

| System | Settings | Data |
|---|---|---|
| Linux | `~/.config/sidepanel` | `~/.local/share/sidepanel`, `~/.local/state/sidepanel` |
| Windows | `%APPDATA%\sidepanel` | `%LOCALAPPDATA%\sidepanel` |
| macOS | `~/Library/Application Support/sidepanel` | the same folder |

- **Call history** is on by default: a folder in `sessions` for each call with the transcript and the
  answers. Turn it off in **General**, or delete calls in **History**.
- **Sound** is off by default. When on, both sides are saved as WAV files, about 115 MB an hour each.
- **CV and documents** are stored as text in `context`. Deleting a profile leaves its documents in
  `context/profiles`; delete them by hand.
- **Keys** are in the system keyring: GNOME Keyring or another Secret Service on Linux, Credential
  Manager on Windows, Keychain on macOS. An environment variable with the same name wins. Keys are
  never written to LMA's files or its log, and the settings never show a saved key again.

None of these files is encrypted by LMA.

## The phone page

It is off until you turn it on. Then the computer listens on your local network, port 47615.

- The link holds a random 256-bit secret. Without it the page does not open. Whoever has the link
  can read the call and send questions, so treat it as a password.
- The link changes each time you turn the page on. Turning it off closes the pages already open.
- The connection is encrypted with a certificate your computer made. Compare the fingerprint on the
  first visit. With `tls = false` in the config anyone on the network can read the page.
- The page picks a home or office network address by itself and skips the VPN and virtual machine
  networks it recognises. If you run an unusual VPN, check the address in the link.

## Other programs on your computer

Commands reach the running app through a local socket (a named pipe on Windows) that only your user
can open. A local Ollama has no password: on a computer shared with other people, whoever takes its
port could receive the transcript.

## Other people

Transcribing or recording a call may need everyone's consent where you or they live. Check it before
you start.
