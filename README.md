# hermes-desk

Unified Rust workspace (hub, MCP server, remote executor, CLI, and upcoming Rune desktop app) for using a central [Hermes Agent](https://hermes-agent.nousresearch.com/) instance as if it were installed locally on another machine.

## Architecture

- `crates/core` (`hermes-desk-core`): shared protocol, confined local executor (`ls`, `read`, `write`, `patch`, `search`, `exec`, `git_diff`, `git_status`), Axum HTTP/SSE hub, HTTP/SSE client, and stdio MCP server.
- `crates/cli` (`hermes-desk`): single binary with `serve`, `mcp`, `connect`, `workspaces`, and `config`.

## Quick Start

1. Start the hub alongside Hermes:
   ```sh
   HERMES_API_KEY=... HERMES_DESK_TOKEN=... hermes-desk serve --host 127.0.0.1 --port 7790
   ```
2. Expose the MCP server to Hermes (`config.yaml`):
   ```yaml
   mcp_servers:
     hermes_desk:
       command: hermes-desk
       args: ["mcp"]
       env:
         HERMES_DESK_URL: "http://127.0.0.1:7790"
         HERMES_DESK_TOKEN: "..."
   ```
3. On your laptop / Mac, mount a project and chat:
   ```sh
   hermes-desk config --set-server https://<your-hub> --set-token <token>
   hermes-desk connect .
   ```
