# Security policy

## Reporting a vulnerability

Please report vulnerabilities privately. Don't open a public issue.

- Use **Report a vulnerability** under this repository's **Security** tab (GitHub Security
  Advisories). This opens a private advisory that only the maintainer can see.
- If that option isn't available to you, contact the maintainer,
  [@ShriD5](https://github.com/ShriD5), privately through GitHub.

Include the Godspeed version (Godspeed menu → About, or `godspeed --version`), your OS version, the
steps to reproduce, and what an attacker could do. You should get a reply within a week. Godspeed is
maintained by one person, so fixes ship in the next release rather than on a fixed schedule.

## Supported versions

Only the latest release gets fixes.

## How Godspeed runs

Godspeed runs on your computer. Out of the box it needs no account and keeps your chats on your
machine, but it does talk to our server: it sends an anonymous daily usage ping to the hosted edge
(`godspeed-edge.shrid5.workers.dev`), which you can turn off (see [docs/PRIVACY.md](docs/PRIVACY.md)).

- **The engine** listens on two loopback ports:
  - `127.0.0.1:27654` (`GODSPEED_IPC_PORT`) for the desktop UI, the `godspeed` CLI subcommands and
    `godspeed mcp`. Every connection must prove it holds the install's IPC token (below), and
    handshakes that carry a browser `Origin` header are refused.
  - `127.0.0.1:27655` (`GODSPEED_HOOKS_PORT`, default the IPC port + 1) for zoomie webhooks
    (`POST /hooks/agents/{id}/{token}`). It serves nothing else: no WebSocket and no RPC, so it is
    the only port that is safe to expose through a tunnel. Webhook URLs from before 0.5.13 still
    work on the IPC port for now; that fallback goes away in a later release.
- **Data** (chats, settings, agent memory, zoomie webhook tokens, the IPC token, logs) lives in
  `~/.godspeed` (or `GODSPEED_DATA_DIR`). The folder is private to your user (0700) and its
  databases and logs are 0600; Godspeed tightens an older, looser folder on start.
- **Agents** run as local processes under your user account, with the permissions the chat's access
  mode allows. Full access lets an agent run any command your user can.
- **Sync is optional and runs through our hosted server.** It is invite-only on the hosted edge
  (`godspeed-edge.shrid5.workers.dev`), or you can deploy `edge/` yourself and set
  `GODSPEED_EDGE_URL`. Sync is what the iPhone app and your other devices use.

### When sync is on, the edge can send commands to your Mac

With sync on, your other signed-in devices (your iPhone, another Mac) reach this Mac's engine
through the edge, not through the local port. Requests relayed that way can do most of what the
desktop app can: start, steer and stop agents, answer approvals, open and type into terminals,
install agents, run git actions and change settings. The edge checks that a device belongs to your
signed-in account before it joins your rooms, but relayed requests are not yet signed end to end.
That means anyone who controls your account or the edge (including us, as its operators) could send
your Mac commands while sync is on. If that isn't acceptable, keep sync off or run your own edge.
Signed relayed requests and device approval are planned
([docs/godspeed/SECURITY-ROADMAP.md](docs/godspeed/SECURITY-ROADMAP.md)).

### The local IPC token

- On first start the engine writes a random 256-bit token to `~/.godspeed/ipc-token` (mode 0600).
  The desktop app, the `godspeed` CLI subcommands and a `godspeed mcp` you start yourself read it
  from there. Nothing to configure.
- Connections authenticate with a challenge/response: the token itself never crosses the socket,
  a captured exchange can't be replayed, and responses are compared in constant time. The engine
  also proves it holds the token, so a client refuses to talk to another program (or another user)
  that grabbed the port first. Plain HTTP requests to the IPC port need the token as a bearer.
- Older clients get a clear "update Godspeed" error instead of hanging.
- **Agents get less than the token.** The `godspeed mcp` server that Godspeed injects into an agent
  run authenticates with a capability for that one chat (derived from the token, kept in a 0600
  file under `~/.godspeed/ipc-capabilities/`), never with the token itself. The engine works out
  which chat is calling from that capability and enforces its limits itself: agents reach only the
  methods the MCP tools use (no terminals, settings or sign-in), a chat an agent creates gets at
  most the creator's access mode, an agent can't message or answer a chat that has more access
  than its own (or its own chat), runs it queues are capped at its mode, and it can approve another
  chat's request only when its own mode would have allowed it (file edits only inside that chat's
  folder).

### What the token does not protect against

The defense is the OS user boundary. The token stops other users on the machine, web pages and
remote parties. It does not stop a program that already runs as your user, because such a program
can read `~/.godspeed/ipc-token`. That includes an agent: an agent with shell access (any access
mode that lets it run commands, or a command you approve) runs as you and could read the token and
connect with full access, sidestepping the per-chat limits above. Those limits protect against an
agent misusing Godspeed's own tools in-band; they are not a sandbox. Treat a chat that can run
commands as able to do anything your user can, and use Supervised mode for work you don't trust.

## Zoomie webhooks

- Anyone who can reach a zoomie's webhook URL can write part of its prompt. Keep the URL secret,
  and expose only the webhook port (27655), never the IPC port.
- Set a **signing secret** in the zoomie editor to have Godspeed check GitHub's
  `X-Hub-Signature-256` on every delivery and refuse unsigned or wrongly signed ones.
- Webhook data reaches the agent fenced as untrusted data, and the agent is told not to follow
  instructions inside it. That lowers the risk of prompt injection but cannot rule it out.
- New webhook zoomies run in Supervised mode (they ask before acting) unless you pick another mode.

## In scope

- Anything that lets a web page, another user or a remote party reach the engine's IPC port without
  the token, or reach anything but webhooks on the webhook port.
- A zoomie webhook delivery that runs without the URL's token, or without a valid signature when a
  signing secret is set.
- An agent going past its chat's limits through Godspeed's own tools (`godspeed mcp`) without
  reading the IPC token from disk.
- An agent action that runs without approval when the chat's access mode should have asked.
- Credentials or tokens leaking into logs, transcripts, error messages or exported data.
- Path traversal or code execution through chat import, file attachments, previews, visuals or
  markdown rendering.
- The `edge/` sync service, hosted or deployed as documented.

## Out of scope

- What an agent does under full access, or actions you approved.
- A program (or an agent) running as your user that reads `~/.godspeed/ipc-token`; see above.
- Commands relayed by the edge while sync is on, until signed relayed requests ship; see above.
- Vulnerabilities in the agent CLIs themselves (Claude Code, Codex, Cursor and others). Report those
  to their vendors.
- Gatekeeper warnings caused by the app not being notarized yet.
- Attacks that need an attacker who already runs code as your user.
