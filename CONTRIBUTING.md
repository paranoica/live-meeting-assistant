# Contributing

Bug reports and pull requests are welcome. For a larger change open an issue first, so that nobody
does work that will not be merged.

## Reporting a bug

Say which system, desktop and version of LMA you use, what you did, what you expected and what
happened. If the panel was visible in a screen share, name the program that captured the screen.

The log helps: start the app from a terminal and copy what it prints. On Windows run
`cmd /c "lma-desktop.exe 2> lma.log"` in the program's folder and attach the file. Read the log
before you post it, and remove what others said on the call.

## Sending a change

[docs/development.md](docs/development.md) explains the layout of the code, the build and the tests.

1. Add a test that fails without your change.
2. Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and
   `cargo fmt --all`.
3. Name the commit `type(scope): description`, with a type from `feat`, `fix`, `refactor`, `docs`,
   `test`, `chore` and `ci`.

Text in the interface needs both languages: `apps/lma-desktop/ui/i18n/en.json` and `ru.json`.

By sending a change you agree that it is published under AGPL-3.0-or-later, or under
GPL-2.0-or-later for `apps/mutter-patch`.
