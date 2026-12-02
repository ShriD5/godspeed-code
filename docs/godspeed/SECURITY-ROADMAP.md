# Security roadmap

What the 0.5.13 security pass left for 0.5.14 and later. The current model and its known limits are
in [SECURITY.md](../../SECURITY.md).

## 0.5.14

- **Edge WebSocket tickets.** Replace long-lived bearer tokens on edge WebSocket upgrades with
  single-use, short-lived tickets, and close sockets when the session token they were opened with
  expires.
- **Device approval and signed relayed RPC.** A new device must be approved from one you already
  trust before it can reach your Macs, and every relayed request is signed by the sending device and
  checked by the receiving engine, so the edge can no longer issue commands on its own.
- **Real deletion of synced data.** Deleting a chat, a device or an account removes it from the edge
  (Durable Object state and R2 objects), not only from the clients.
- **Preview browser isolation.** Check the origin of pages the preview browser drives before
  `preview_*` actions run, and give agent previews an ephemeral browser store instead of a shared
  profile.
- **Preview proxy token.** Require a per-install token on the local preview proxy (`:7331`).
- **Signed update manifest for Linux and Windows.** Sign the update feed and verify the signature
  before applying an update.
- **Admin origin separation.** Serve the maintainers' dashboard from a separate origin from the
  public edge API.
- **Retire webhooks on the IPC port.** Stop accepting `/hooks/*` deliveries on the IPC port now that
  webhooks have their own listener (kept in 0.5.13 so existing webhook URLs keep working).

## Later

- Per-run capabilities that expire with the run (0.5.13 derives one per chat, so a bridge survives
  an engine restart).
- An OS-level boundary between agents and the IPC token (a separate user or a sandbox profile
  that can't read `~/.godspeed`), which is what it takes to stop an agent with shell access from
  reading the token.
