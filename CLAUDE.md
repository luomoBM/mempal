# mempal

Rust CLI and MCP server for project memory (`cargo build`, `cargo test --workspace`).

## Safety & Verification

- Write commands default to `$HOME/.mempal/palace.db`. Never run write commands against the real `$HOME`; isolate `HOME` in tests and manual runs.
- Before finishing, run:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
