# Security policy

## Scope

Hermes Desk moves conversations, files and terminal input between a machine running Hermes and
a client machine:

- the hub (`hermes-desk serve`) listens on a loopback address by default and requires a bearer
  token on every route except `/health`;
- the client mounts a folder on the remote machine through `hermes-desk connect` — the executor
  only reads, writes and runs inside that mounted root;
- the MCP server (`hermes-desk mcp`) exposes those mounts to the Hermes agent.

Reports of particular interest: an executor escape from its mounted root, a hub route that
answers without a token, a token or secret written to disk or to a log, a path traversal in
`GET /media`, or a command injection in a terminal or tool call.

## Reporting

Do **not** open a public issue for a vulnerability. Contact the maintainer privately (GitHub
security advisory on this repository, or the e-mail address in the commit history) with:

- the affected version or commit;
- what an attacker can do, and the preconditions;
- the smallest reproduction you have.

You will get an acknowledgement, then a fix or an explanation. Please leave time for a release
before publishing details.
