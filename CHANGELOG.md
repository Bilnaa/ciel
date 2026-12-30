# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow [semantic versioning](https://semver.org/).

## [Unreleased]

### Added

- Agents: the composer can talk to any profile of the Hermes installation. The list is read live from the hub (`GET /agents`); the setup assistant and Settings → Agents choose which ones appear.
- When Hermes asks before running a command, the session shows the command and its choices, and the sidebar marks the session. Update the hub too.
- Several sessions can work at once. Each has its own queue and Stop button, and the sidebar shows which ones are working.
- Ask, Plan and Build modes, chosen for each message. During an Ask or Plan round the hub refuses writes, patches and commands on shared folders. A finished plan can be carried out with one button.
- On Linux, `ciel init` warns when lingering is off for the user: systemd then stops the hub at logout and only starts it at the next login. The README gives the command to turn it on.

### Fixed

- The workspace menu of the composer opened with no height, so nothing showed.
- Going to another session while an answer was being written moved the rest of the answer, and the queued prompts, into that session.
- Stop only closed the stream: the agent kept working in Hermes. It is now interrupted there too.
- A tool call reported as timed out could still run later, and a command that timed out kept running.
- Ctrl-C on `ciel connect` now ends the command in progress on the shared folder.
- An answer cut short by a failure or a lost connection now says so.
- Folders announced again at launch no longer change the folder of the open session.

## [2.1.0] - 2026-12-30

### Added

- Guided first-run setup. On the Hermes machine, `ciel init` finds the Hermes profile, fills the configuration from it (API server key, `state.db`), mints the hub token and a pairing code, offers to install the hub as a per-user service (systemd `--user` or LaunchAgent) and to register the MCP server through `hermes mcp add` instead of a hand-written block. It ends with the hub address and the pairing code to type on the client.
- `POST /pair`: exchanges the pairing code for the hub token. Open without a token, rate limited (8 wrong codes per minute), `404` when no pairing file exists.
- The application shows a setup assistant instead of the chat on first launch, and until it has been completed or skipped once: connect to the hub (address + pairing code, tested before anything is saved), then choose a folder to share. When `ciel init` ran on the same machine the token is already in place and the assistant opens on the folder step. Installs that already share a folder go straight to the chat. Reachable again from Settings → Connection → Setup assistant, or with `--onboarding`.
- On macOS, the assistant advises against sharing a folder that syncs with iCloud Drive (Desktop, Documents).
- `ciel init` checks the listen address before writing it into a service unit, forwards `XDG_CONFIG_HOME` to the service when set, and keeps the hub token out of the `hermes mcp add` command line.
- `~/.config/ciel/config.toml` is written owner-only (`0600`).

### Changed

- `GET /workspaces` errors are surfaced by the client instead of an empty list, so a wrong token is reported as such.
- The setup assistant keeps 24 px side margins on narrow windows and the window refuses to shrink below 420×460, the height of its tallest screen.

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

[2.1.0]: https://github.com/Bilnaa/ciel/releases/tag/v2.1.0
[2.0.0]: https://github.com/Bilnaa/ciel/releases/tag/v2.0.0
