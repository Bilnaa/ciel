# hermes-desk

[![check](https://github.com/Bilnaa/hermes-desk/actions/workflows/check.yml/badge.svg)](https://github.com/Bilnaa/hermes-desk/actions/workflows/check.yml)

<p align="center"><img src="assets/icon.png" width="128" alt="hermes-desk icon"></p>

Use a central [Hermes Agent](https://hermes-agent.nousresearch.com/) instance as if it were installed on another machine: a remote workspace mounted on the Hermes side, and a desktop application (Rune) that talks to the same instance it would locally.

The repository is a Rust workspace of four crates:

| Crate | Role |
| --- | --- |
| `crates/core` (`hermes-desk-core`) | Shared protocol, confined local executor, HTTP/SSE hub (Axum), HTTP/SSE client, stdio MCP server. |
| `crates/cli` (`hermes-desk`) | A single binary: `serve`, `mcp`, `connect`, `workspaces`, `config`. |
| `crates/app` (`hermes-desk-app`) | Desktop application: interface, streaming chat, attachments, interactive terminal. Built on Rune and on OpenCode's components (`rune_kit`, `rune_theme_opencode`). |
| `crates/terminal` (`hermes-desk-terminal`) | VT terminal core (`libghostty-vt` v1.4.0, commit `83fb95624b`) and screen rendering, taken from OpenCode's terminal package. |

## How it fits together

```
machine Hermes (WSL, server…)                Mac / PC
┌──────────────────────────────────┐        ┌──────────────────────────┐
│ hermes-desk serve  (hub 7790)    │ ◄────► │ hermes-desk-app          │
│   ├─ /chat  → Hermes API server  │  HTTP  │   chat, terminal, image  │
│   ├─ /media, /sessions, …        │  + SSE │   config ~/.config/      │
│   └─ /agent/* → MCP mounts       │        └──────────────────────────┘
│ hermes-desk mcp (stdio)          │
│   └─ Hermes : mcp_servers.hermes_desk
└──────────────────────────────────┘
```

- **The hub** (`serve`) runs next to Hermes. It relays the application's messages to Hermes' API server, serves the `MEDIA:` attachments the agent emits, and provides session titles and the session list.
- **The MCP server** (`mcp`) exposes to Hermes the folders mounted by client machines (`connect`), so the agent can read, write, edit and run on them.
- **The application** (`hermes-desk-app`) is the client: one tab per session, history, the tool-call trail, images (click to enlarge) and a terminal.

### Hub routes

Every route requires `Authorization: Bearer <token>` except `/health`.

| Method | Route | Effect |
| --- | --- | --- |
| GET | `/health` | Hub status. |
| GET | `/workspaces` | Mounted folders. |
| PUT | `/workspaces/{id}/name` | Rename a workspace (its label, stored on the hub; the workspace id never changes). |
| PUT | `/workspaces/{id}/folders` | Folder linked to a workspace besides its root. The mount's executor picks it up on its next heartbeat and lets the agent read, write and run there by absolute path. |
| POST | `/workspaces/{id}/call` | Call an executor tool on a mount. |
| POST | `/agent/register`, `/agent/unregister` | A client machine announces a mount. |
| GET | `/agent/poll` | A mount waits for a tool call from Hermes. |
| POST | `/agent/heartbeat` | A mount says it is alive while a tool call runs; entries silent for 60 s are dropped. |
| POST | `/agent/reply` | Reply from the remote executor. |
| POST | `/chat` | Conversation turn to Hermes, SSE stream (`ChatEvent`). `stream: false` for a plain response. |
| GET | `/sessions` | Hermes `api_server` sessions (id, title, date, message count). |
| GET | `/session-title?id=<sid>` | A session's title, as named by Hermes. |
| GET | `/media?path=<absolute>` | Contents of a `MEDIA:` attachment (absolute path, regular file, under `$HOME` or `/tmp`, 64 MB max). |

## Requirements

- Recent stable Rust (edition 2021 for `core`, `cli`, `app`; **edition 2024** for `terminal`).
- For `hermes-desk-terminal`: `zig` 0.17 or a warm cache; `build.rs` downloads and builds `libghostty-vt` once, or uses `GHOSTTY_VT_LIB=/path/libghostty-vt.a`.
- For the application: macOS (the client targets macOS; Windows and Linux are untested).

## Downloads

Prebuilt files are attached to each [release](https://github.com/Bilnaa/hermes-desk/releases). They are built on GitHub-hosted runners by [`.github/workflows/release.yml`](.github/workflows/release.yml) (ubuntu-24.04, macos-15) on every `v*` tag: each artifact carries a build provenance attestation from `actions/attest`, and the release is published as an immutable release, so GitHub also signs a release attestation and the tag and assets can no longer be changed.

- `Hermes-Desk-<version>-macos-arm64.zip` — the application bundle (`Hermes Desk.app`). Signed ad hoc, not notarised: on another Mac, right-click it and choose **Open** on first launch, or run `xattr -dr com.apple.quarantine "Hermes Desk.app"`.
- `hermes-desk-<version>-macos-arm64` and `hermes-desk-<version>-linux-x86_64` — the CLI (`serve`, `mcp`, `connect`, `config`).
- `SHA256SUMS` — checksums of the three files above, for convenience.

Verify a download with the GitHub CLI:

```sh
gh release verify v1.0.0 --repo Bilnaa/hermes-desk                      # the release and its assets
gh release verify-asset v1.0.0 ./Hermes-Desk-1.0.0-macos-arm64.zip --repo Bilnaa/hermes-desk
gh attestation verify ./Hermes-Desk-1.0.0-macos-arm64.zip --repo Bilnaa/hermes-desk  # built by this repo's workflow
```

## Building

```sh
cargo build --release                 # all four crates
cargo build --release -p hermes-desk-cli
cargo build --release -p hermes-desk-app
cargo test --workspace

scripts/build_macos_app.sh            # macOS: assemble build/macos/Hermes Desk.app (version from Cargo.toml)
scripts/build_macos_app.sh --install  # ... and copy it to /Applications, then open it
```

## Configuration

File: `~/.config/hermes-desk/config.toml` (or `$XDG_CONFIG_HOME/hermes-desk/config.toml`).

| Key | Environment variable | Default | Role |
| --- | --- | --- | --- |
| `server_url` | `HERMES_DESK_URL` | `http://127.0.0.1:7790` | Hub address. |
| `token` | `HERMES_DESK_TOKEN` | — | Shared token between the hub and clients. |
| `hermes_url` | `HERMES_API_URL` | `http://127.0.0.1:8642/v1/chat/completions` | Hermes API server. |
| `hermes_key` | `HERMES_API_KEY` then `API_SERVER_KEY` | — | API server key. |
| `hermes_db` | `HERMES_STATE_DB` | — | The Hermes profile's `state.db`, for titles and the session list. |

Environment variables override the file.

## Running

1. The hub, next to Hermes:

   ```sh
   HERMES_API_KEY=... HERMES_DESK_TOKEN=... HERMES_STATE_DB=~/.hermes/profiles/<profile>/state.db \
     hermes-desk serve --host 127.0.0.1 --port 7790
   ```

2. The MCP server in Hermes' configuration:

   ```yaml
   mcp_servers:
     hermes_desk:
       command: hermes-desk
       args: ["mcp"]
       env:
         HERMES_DESK_URL: "http://127.0.0.1:7790"
         HERMES_DESK_TOKEN: "..."
   ```

3. On the client machine, mount a folder and talk:

   ```sh
   hermes-desk config --set-server http://<host>:7790 --set-token <token>
   hermes-desk connect .
   ```

   Or open the application, enter the hub address and token in **Settings**, and start chatting.

## Workspaces

A workspace is a folder on a client machine, announced to the hub by `hermes-desk connect <folder>`. Its id (`host-dir`) stays internal; the application shows its label.

- **Rename.** Right-click a workspace, *Rename…*: the label is stored on the hub (`workspace-names.json`) and survives reconnections and restarts.
- **Linked folders.** Right-click a workspace, *Linked folders…*: besides its root, a workspace can declare extra folders the agent may read, write and run in (by absolute path). They are set from the application, kept on the hub (`workspace-folders.json`), and the mount's executor picks them up on its next heartbeat. `hermes-desk connect --folder <path>` declares one at start.
- **Repositories.** The same dialog lists the repositories the mount finds under the workspace root (one level, folders with a `.git`) — the agent already reaches them through the root, the list is there to see them.

## Attachments

The agent announces an image at the end of a reply with a `MEDIA:<absolute path>` line, on the machine running Hermes. The application strips that line from the text, requests the file from the hub (`GET /media`), and displays it in the conversation. A click opens it full screen: zoom, pan, Escape or clicking the backdrop to close.

## Terminal

`hermes-desk-terminal` embeds `libghostty-vt` and its rendering. It powers the application's interactive terminal: a real shell, typed directly into the grid, with no separate input box.

## Application icon

The icon is vector geometry, not an image file: `scripts/gen_macos_icon.swift` draws it with CoreGraphics (a four-point star between two rising wings, ice blue on a midnight squircle) and `scripts/build_icns.sh [--install]` turns it into `AppIcon.icns` — and installs it into the bundle with `--install`.

## Checks

The same guardrails as OpenCode's CI, only lighter:

```sh
bash scripts/guardrails.sh         # cargo fmt --check then clippy -D warnings
cargo test --workspace
```

`.github/workflows/check.yml` replays them on every pull request and on `main` (Ubuntu 24.04, Cargo cache and `libghostty-vt` cache). `rust-toolchain.toml` pins the repository's Rust version.

## Credits

The interface follows [OpenCode](https://github.com/anomalyco/opencode) and is built on
[Rune](https://github.com/anomalyco/rune); the terminal keeps OpenCode's Ghostty-based VT core.
Third-party licences are in [`NOTICE.md`](NOTICE.md).

## License

MIT — see [`LICENSE`](LICENSE).
