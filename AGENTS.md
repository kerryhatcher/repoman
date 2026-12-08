# AGENTS.md

## Architecture

- `crates/repoman-core` is the library crate. It holds the primary logic and functions of the app.
- `crates/repoman-cli` (CLI) and `crates/repoman` (iced GUI) are thin interfaces over `repoman-core`.
- Put new logic in `repoman-core` so each interface can call it without repeating code. Interface crates should only handle input, presentation and wiring.
