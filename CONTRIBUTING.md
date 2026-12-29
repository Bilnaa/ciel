# Contributing

Thanks for considering a contribution.

## Before you start

- Open an issue first for anything larger than a bug fix: a new panel, a protocol change or a
  new dependency. The scope of this repository is deliberately small.
- The application targets macOS; the hub, the CLI and the MCP server are cross-platform.
  A change to the desktop app must build on macOS (the `macos` job of the CI does it).

## Checks

Run the same guardrails as the CI before opening a pull request:

```sh
bash scripts/guardrails.sh        # cargo fmt --check, then clippy with -D warnings
cargo test --workspace --locked
```

The terminal crate needs `zig` 0.17 (fetched automatically on a cold build) or a warm cache at
`~/.cache/seer/ghostty-vt`.

## Pull requests

- One topic per pull request; describe what changes and why, not only what files.
- Keep the existing style of the surrounding code; do not reformat files you do not otherwise
  touch.
- Copy the OpenCode values in `crates/app/src/opencode_style.rs` from upstream instead of tuning
  them locally.
- Do not edit `Cargo.lock` by hand.

## Licence

By contributing you agree that your changes are released under the MIT License (see
[`LICENSE`](LICENSE)) and that third-party notices in [`NOTICE.md`](NOTICE.md) stay accurate.
