# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow [semantic versioning](https://semver.org/).

## [1.0.0] - 2026-12-30

First public release.

### Added

- `hermes-desk serve`: the hub, next to Hermes — relays chat turns to Hermes' API server (SSE), serves `MEDIA:` attachments, session list and titles, and routes tool calls to mounted workspaces.
- `hermes-desk mcp`: a stdio MCP server exposing the mounted workspaces to Hermes.
- `hermes-desk connect <folder>`: mounts a client folder; `read`, `write`, `patch`, `search`, `ls`, `git_status`, `git_diff` and `exec` are confined to the workspace root and the folders linked to it.
- `hermes-desk-app`: desktop application (Rune, macOS) — streaming chat, session tabs and history, tool-call trail, image attachments, interactive terminal (`libghostty-vt`).
- Workspaces: persistent rename, linked folders (`PUT /workspaces/{id}/folders`, applied by the mount on its next heartbeat), repository discovery under the root (`repos` operation).
- SSE stream resume on the client, heartbeat-driven mount liveness.
- Guardrails: `scripts/guardrails.sh` (rustfmt, clippy `-D warnings`), unit and end-to-end tests, GitHub Actions workflow.

[1.0.0]: https://github.com/Bilnaa/hermes-desk/releases/tag/v1.0.0
