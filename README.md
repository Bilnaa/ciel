# Ciel

[![check](https://github.com/Bilnaa/ciel/actions/workflows/check.yml/badge.svg)](https://github.com/Bilnaa/ciel/actions/workflows/check.yml)

<p align="center"><img src="assets/icon.png" width="128" alt="Ciel icon"></p>

Use a central [Hermes Agent](https://hermes-agent.nousresearch.com/) instance as if it were installed on another machine: a remote workspace mounted on the Hermes side, and a desktop application (Rune) that talks to the same instance it would locally.

The repository is a Rust workspace of four crates:

| Crate | Role |
| --- | --- |
| `crates/core` (`ciel-core`) | Shared protocol, confined local executor, HTTP/SSE hub (Axum), HTTP/SSE client, stdio MCP server. |
| `crates/cli` (`ciel`) | A single binary: `init`, `serve`, `mcp`, `connect`, `workspaces`, `config`. |
| `crates/app` (`ciel-app`) | Desktop application: interface, streaming chat, attachments, interactive terminal. Built on Rune and on OpenCode's components (`rune_kit`, `rune_theme_opencode`). |
| `crates/terminal` (`ciel-terminal`) | VT terminal core (`libghostty-vt` v1.4.0, commit `83fb95624b`) and screen rendering, taken from OpenCode's terminal package. |

## How it fits together

```
machine Hermes (WSL, server…)                Mac / PC
┌──────────────────────────────────┐        ┌──────────────────────────┐
│ ciel serve  (hub 7790)    │ ◄────► │ ciel-app          │
│   ├─ /chat  → Hermes API server  │  HTTP  │   chat, terminal, image  │
│   ├─ /media, /sessions, …        │  + SSE │   config ~/.config/      │
│   └─ /agent/* → MCP mounts       │        └──────────────────────────┘
│ ciel mcp (stdio)          │
│   └─ Hermes : mcp_servers.ciel
└──────────────────────────────────┘
```

- **The hub** (`serve`) runs next to Hermes. It relays the application's messages to Hermes' API server, serves the `MEDIA:` attachments the agent emits, and provides session titles and the session list.
- **The MCP server** (`mcp`) exposes to Hermes the folders mounted by client machines (`connect`), so the agent can read, write, edit and run on them.
- **The application** (`ciel-app`) is the client: one tab per session, history, the tool-call trail, images (click to enlarge) and a terminal.

### Hub routes

Every route requires `Authorization: Bearer <token>` except `/health` and `/pair`.

| Method | Route | Effect |
| --- | --- | --- |
| GET | `/health` | Hub status. |
| POST | `/pair` | Exchanges the pairing code printed by `ciel init` (`{"code": "XXXX-XXXX"}`) for the hub token. Unlike the other routes, it is open without a token: it is the only door a fresh client may knock on. Eight wrong attempts in a minute get a `429`, and the route answers `404` when no `pairing.json` exists. |
| GET | `/workspaces` | Mounted folders. |
| PUT | `/workspaces/{id}/name` | Rename a workspace (its label, stored on the hub; the workspace id never changes). |
| PUT | `/workspaces/{id}/folders` | Folder linked to a workspace besides its root. The mount's executor picks it up on its next heartbeat and lets the agent read, write and run there by absolute path. |
| POST | `/workspaces/{id}/call` | Call an executor tool on a mount. |
| POST | `/agent/register`, `/agent/unregister` | A client machine announces a mount. |
| GET | `/agent/poll` | A mount waits for a tool call from Hermes. |
| POST | `/agent/heartbeat` | A mount says it is alive while a tool call runs; entries silent for 60 s are dropped. |
| POST | `/agent/reply` | Reply from the remote executor. |
| POST | `/chat` | Conversation turn to Hermes, SSE stream (`ChatEvent`). `stream: false` for a plain response (Build mode only). |
| POST | `/chat/stop` | Interrupts the round of a session (`session_key`) in Hermes. |
| GET | `/agents` | Profiles of the Hermes installation, with their description and whether each one can be used. |
| GET | `/sessions` | Hermes `api_server` sessions (id, title, date, message count). `?agent=<profile>` for another profile. |
| GET | `/session-title?id=<sid>` | A session's title, as named by Hermes. Takes `agent` too. |
| GET | `/media?path=<absolute>` | Contents of a `MEDIA:` attachment (absolute path, regular file, under `$HOME` or `/tmp`, 64 MB max). |

## Requirements

- Recent stable Rust (edition 2021 for `core`, `cli`, `app`; **edition 2024** for `terminal`).
- For `ciel-terminal`: `zig` 0.17 or a warm cache; `build.rs` downloads and builds `libghostty-vt` once, or uses `GHOSTTY_VT_LIB=/path/libghostty-vt.a`.
- For the application: macOS (the client targets macOS; Windows and Linux are untested).

## Downloads

Prebuilt files are attached to each [release](https://github.com/Bilnaa/ciel/releases). They are built on GitHub-hosted runners by [`.github/workflows/release.yml`](.github/workflows/release.yml) (ubuntu-24.04, macos-15) on every `v*` tag: each artifact carries a build provenance attestation from `actions/attest`, and the release is published as an immutable release, so GitHub also signs a release attestation and the tag and assets can no longer be changed.

- `Ciel-<version>-macos-arm64.zip` — the application bundle (`Ciel.app`). Signed ad hoc, not notarised: on another Mac, right-click it and choose **Open** on first launch, or run `xattr -dr com.apple.quarantine "Ciel.app"`.
- `ciel-<version>-macos-arm64` and `ciel-<version>-linux-x86_64` — the CLI (`init`, `serve`, `mcp`, `connect`, `config`).
- `SHA256SUMS` — checksums of the three files above, for convenience.

Verify a download with the GitHub CLI:

```sh
gh release verify v2.1.0 --repo Bilnaa/ciel                      # the release and its assets
gh release verify-asset v2.1.0 ./Ciel-2.1.0-macos-arm64.zip --repo Bilnaa/ciel
gh attestation verify ./Ciel-2.1.0-macos-arm64.zip --repo Bilnaa/ciel  # built by this repo's workflow
```

## Building

```sh
cargo build --release                 # all four crates
cargo build --release -p ciel-cli
cargo build --release -p ciel-app
cargo test --workspace

scripts/build_macos_app.sh            # macOS: assemble build/macos/Ciel.app (version from Cargo.toml)
scripts/build_macos_app.sh --install  # ... and copy it to /Applications, then open it
```

## Configuration

File: `~/.config/ciel/config.toml` (or `$XDG_CONFIG_HOME/ciel/config.toml`), written
owner-only (`0600`) since it holds the hub token.

| Key | Environment variable | Default | Role |
| --- | --- | --- | --- |
| `server_url` | `CIEL_URL` | `http://127.0.0.1:7790` | Hub address. |
| `token` | `CIEL_TOKEN` | — | Shared token between the hub and clients. |
| `hermes_url` | `HERMES_API_URL` | `http://127.0.0.1:8642/v1/chat/completions` | Hermes API server. |
| `hermes_key` | `HERMES_API_KEY` then `API_SERVER_KEY` | — | API server key. |
| `hermes_db` | `HERMES_STATE_DB` | — | The Hermes profile's `state.db`, for titles and the session list. |

Environment variables override the file.

## Running: the guided setup

Two steps, one per machine. Nothing has to be typed into YAML by hand.

### 1. On the machine that runs Hermes: `ciel init`

```sh
ciel init
```

The assistant finds the Hermes installation (`~/.hermes`, or `profiles/<name>`), reads the
API server key and the profile's `state.db` from it, writes `~/.config/ciel/config.toml`
(owner-only), mints the hub token and a pairing code (`~/.config/ciel/pairing.json`), then
offers to:

- install the hub as a per-user service (systemd `--user` on Linux, LaunchAgent on macOS) on
  the address you choose (`127.0.0.1` for this machine only, `0.0.0.0` to let Tailscale or
  the LAN reach it);
- register the MCP server in Hermes through its own CLI, `hermes mcp add ciel --command ciel
  --args mcp`, in the profile you chose — Hermes validates the connection and writes its
  configuration itself. Nothing is passed with `--env`: `ciel mcp` reads the hub address and
  token from `config.toml`, so the token stays out of the command line. The option is only
  offered once the hub answers, since Hermes checks the connection before registering.

On Linux, systemd stops per-user services when you log out and only starts them at the next
login, unless lingering is on. `ciel init` warns when it is off. To keep the hub running
without an open session, and start it at boot:

```sh
sudo loginctl enable-linger "$(id -un)"
```

`ciel init` ends with the two values the client needs:

```
  Hub address  http://100.64.0.1:7790
  Pairing code ABCD-EFGH
```

Options: `--profile <name>`, `--host`, `--port`, `--rotate-pair`, `--no-service`,
`--no-mcp`, `--yes`.

The pairing code is a door, not the key: the client sends it to `POST /pair` and receives the
hub token, so it can be typed on a new device and never read out of a config file. Wrong
codes are rate limited (8 per minute), and `ciel init --rotate-pair` replaces it.

### 2. On the Mac or PC: open Ciel

On first launch the application opens on the setup assistant instead of the chat, when
there is no token in the configuration, or when no folder is shared yet and the assistant
has not been completed or skipped once.
When `ciel init` ran on this same machine, the token is already there and the assistant
opens directly on step 2:

1. **Connect to your hub** — enter the hub address and the pairing code (or the token
   itself). *Connect* tests the hub (`/health`), exchanges the code (`/pair`), checks the
   token on an authenticated route, and only then writes the configuration.
2. **Share a folder with Hermes** — pick a folder on this machine; it is mounted through the
   hub and a first chat opens in it. *Skip for now* leaves the chat without a workspace. On
   macOS the assistant warns against folders synced with iCloud Drive (Desktop, Documents):
   two programs writing the same files is how work gets duplicated or lost. A plain path such
   as `~/dev` or `~/code` is the safe choice.

3. **Choose your agents** — only when the Hermes installation has several profiles: turn on
   the ones you want in the composer.

Nothing else is needed. A configured installation can run the assistant again from
**Settings → Connection → Setup assistant**, or by starting the application with
`ciel-app --onboarding`.

### Manual paths

The assistant is a convenience, not a requirement:

- hub by hand: `ciel serve --host 127.0.0.1 --port 7790` (the token lives in
  `~/.config/ciel/config.toml`);
- a client machine without the application: `ciel config --set-server http://<host>:7790
  --set-token <token>` then `ciel connect .`;
- the MCP server entry can also be written by hand: `mcp_servers.ciel` with
  `command: ciel` and `args: ["mcp"]`; add `env: { CIEL_URL, CIEL_TOKEN }` only to point it
  at another hub than `config.toml` describes.

## Agents and modes

An agent is a Hermes profile: its own model, instructions, memory and history. The hub reads
the list from the Hermes installation on every request, so a new profile appears without a
restart. **Settings → Agents** chooses which ones the composer offers, and says what is missing
when one cannot be used. For a profile other than the hub's own, that means:

- Hermes serves it (`gateway.multiplex_profiles`) and its `.env` sets `API_SERVER_KEY`;
- to reach shared folders, it has the MCP server too:
  `hermes -p <profile> mcp add ciel --command ciel --args mcp`.

A session keeps its agent. Picking another one in a session that has messages opens a new one.

The mode is chosen for each message:

| Mode | Effect |
| --- | --- |
| Ask | Answers; changes nothing. |
| Plan | Replies with a plan; changes nothing. *Carry out this plan* then runs it in Build. |
| Build | Edits files and runs commands. |

During an Ask or Plan round the hub refuses every write, patch and command on shared folders,
except from a Build round running at the same time. The lock lasts until Hermes reports the run
as over; the Stop button interrupts the run in Hermes too. Its limits:

- It covers shared folders only. For the tools Hermes runs on its own machine, the mode is an
  instruction to the agent, not a barrier.
- The agent is told not to delegate in Ask and Plan. A background subagent it starts anyway can
  outlive the round, and the lock with it.
- A command already running when the round starts goes on.
- If Hermes refuses the agent's key for a minute during a round, the hub can no longer follow the
  run and releases the lock.
- The lock lives in the hub's memory: restarting the hub during a round ends it.

Profiles are listed only when `hermes_url` points at the hub's own machine: their keys are never
sent to another one.

## Workspaces

A workspace is a folder on a client machine, announced to the hub by `ciel connect <folder>`. Its id (`host-dir`) stays internal; the application shows its label.

- **Rename.** Right-click a workspace, *Rename…*: the label is stored on the hub (`workspace-names.json`) and survives reconnections and restarts.
- **Linked folders.** Right-click a workspace, *Linked folders…*: besides its root, a workspace can declare extra folders the agent may read, write and run in (by absolute path). They are set from the application, kept on the hub (`workspace-folders.json`), and the mount's executor picks them up on its next heartbeat. `ciel connect --folder <path>` declares one at start.
- **Repositories.** The same dialog lists the repositories the mount finds under the workspace root (one level, folders with a `.git`) — the agent already reaches them through the root, the list is there to see them.

## Attachments

The agent announces an image at the end of a reply with a `MEDIA:<absolute path>` line, on the machine running Hermes. The application strips that line from the text, requests the file from the hub (`GET /media`), and displays it in the conversation. A click opens it full screen: zoom, pan, Escape or clicking the backdrop to close.

## Terminal

`ciel-terminal` embeds `libghostty-vt` and its rendering. It powers the application's interactive terminal: a real shell, typed directly into the grid, with no separate input box.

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
