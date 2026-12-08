# AGENTS.md

## Architecture

- `crates/repoman-core` is the library crate. It holds the primary logic and functions of the app.
- `crates/repoman-cli` (CLI), `crates/repoman` (iced GUI) and `crates/repoman-mcp` (MCP server) are thin interfaces over `repoman-core`.
- `crates/repoman-service` is the daemon: it owns the socket, the SQLite database and the poll loop. It is a thin host around `repoman-core`.
- Put new logic in `repoman-core` so each interface can call it without repeating code. Interface crates should only handle input, presentation and wiring.
