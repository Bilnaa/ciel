# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow [semantic versioning](https://semver.org/).

## [2.0.0] - 2026-12-30

The project is renamed **Ciel**; it was called Hermes Desk. The 1.0.0 release was withdrawn.

### Changed

- Every name follows: crates `ciel-core`, `ciel-cli`, `ciel-app`, `ciel-terminal`; binaries `ciel` and `ciel-app`; the application bundle `Ciel.app` (identifier `com.nabil.ciel.app`); the configuration directory `~/.config/ciel`; environment variables `CIEL_URL` and `CIEL_TOKEN`; release asset names `Ciel-<version>-macos-arm64.zip`, `ciel-<version>-macos-arm64`, `ciel-<version>-linux-x86_64`.
- No transition: the old `~/.config/hermes-desk` directory, the old environment variables and the old MCP server name are no longer read.

## [1.0.0] - 2026-12-30

First public release, published as Hermes Desk and since withdrawn.

### Added

- `hermes-desk serve`: the hub, next to Hermes — relays chat turns to Hermes' API server (SSE), serves `MEDIA:` attachments, session list and titles, and routes tool calls to mounted workspaces.
- `hermes-desk mcp`: a stdio MCP server exposing the mounted workspaces to Hermes.
- `hermes-desk connect <folder>`: mounts a client folder; `read`, `write`, `patch`, `search`, `ls`, `git_status`, `git_diff` and `exec` are confined to the workspace root and the folders linked to it.
- `hermes-desk-app`: desktop application (Rune, macOS) — streaming chat, session tabs and history, tool-call trail, image attachments, interactive terminal (`libghostty-vt`).
- Workspaces: persistent rename, linked folders (`PUT /workspaces/{id}/folders`, applied by the mount on its next heartbeat), repository discovery under the root (`repos` operation).
- SSE stream resume on the client, heartbeat-driven mount liveness.
- Guardrails: `scripts/guardrails.sh` (rustfmt, clippy `-D warnings`), unit and end-to-end tests, GitHub Actions workflow.

[2.0.0]: https://github.com/Bilnaa/ciel/releases/tag/v2.0.0
