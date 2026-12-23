# Security

Please do not open a public issue for a vulnerability. Use **Report a vulnerability** on the
[Security tab](https://github.com/paranoica/live-meeting-assistant/security), or write to
[@ogtype](https://t.me/ogtype) on Telegram.

Only the latest release gets fixes.

## What matters most

- The phone page: anything that reads or controls LMA from the local network without its token.
- The local command channel, if another user of the computer can reach it.
- API keys that end up in a file, a log or a request to the wrong provider.
- Text of a call that leaves the computer in a way [docs/privacy.md](docs/privacy.md) does not
  describe.
- The Mutter patches and the Hyprland plugin: a crash there ends the whole session.

A capture program that still sees the panel is a bug, not a vulnerability, unless
[docs/stealth.md](docs/stealth.md) already lists it. An issue is the right place for it.
