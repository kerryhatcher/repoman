# List available recipes
default:
    @just --list

# Start the GUI (builds repoman-service first so the GUI can auto-start it)
run:
    cargo build -p repoman-service && cargo run -p repoman

# Run the background service in the foreground
service:
    cargo run -p repoman-service

# Run the CLI with arguments
cli *args:
    cargo run -p repoman-cli -- {{args}}

# Lint and test the whole workspace
check:
    cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
