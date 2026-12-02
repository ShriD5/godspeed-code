# Changelog

All notable changes to Godspeed are listed here. Versions follow [Semantic Versioning](https://semver.org/).

## Unreleased

### Security

This release includes security fixes. Update all your Godspeed installs (desktop app, `godspeed
headless` daemons and servers) together: an older client can't talk to a newer engine and says so.

- **The local engine port needs a token.** Godspeed now writes a private token to
  `~/.godspeed/ipc-token` on first start, and the desktop app, the `godspeed` CLI and `godspeed mcp`
  use it automatically. Other users on the same machine and web pages can no longer talk to the
  engine, and Godspeed won't talk to a program pretending to be the engine.
- **Webhooks now have their own address.** Zoomie webhooks are served on a separate port (27655 by
  default, `GODSPEED_HOOKS_PORT` to change it) that answers webhooks and nothing else, so it's the
  one to put behind a tunnel. Copy the new URL from Settings → Zoomies. Old webhook URLs keep
  working for now and stop in a later release.
- **Webhook zoomies can check GitHub signatures.** Set a signing secret in the zoomie editor and
  Godspeed refuses deliveries without a valid `X-Hub-Signature-256`.
- **Webhook data is marked as untrusted.** The agent sees what a webhook sent fenced off as data,
  with an instruction not to follow anything inside it.
- **New webhook zoomies ask before acting.** They start in Supervised mode unless you pick another
  mode. Existing zoomies are unchanged.
- **Agents stay within their own chat's limits.** An agent's Godspeed tools are now checked by the
  engine, not only by the tool: chats an agent creates get at most its own access mode, it can't
  message or answer chats with more access, and it can approve another chat's file edits only inside
  that chat's folder.
- **Codex asks before using Godspeed's tools** unless the chat runs in Full access.
- **Visuals only accept plain script text.**
- **The approval inbox rates more commands as needing a second look:** git config overrides,
  environment variables that change which programs run, and search or sort commands with flags that
  run programs or write files.
- **Godspeed's data folder and logs are private to your user account.** Existing installs are
  tightened automatically on the next start.
- **Security docs match how Godspeed works.** `SECURITY.md` and the privacy page now cover the
  hosted sync server, the daily ping, how sync relays commands to your Mac, and what the new token
  does and doesn't protect against.

### Added

- **Chats with sub-sessions read well on the iPhone.** A conductor's sub-agents, side chats and
  chats an agent made with `create_chats` used to be unreachable on the phone. Now a chat with
  sub-sessions shows a strip of them under the title: a status dot, the name, one line of what it's
  doing, and a badge when it waits on you, waiting-on-you first. Tap one to open it; on a
  sub-session the strip leads back to its parent and over to its siblings, and "All" lists every
  one when there are more than four. The parent's transcript shows each sub-session as a card where
  it was started (status, time, latest activity; expand for host, model, run time and its last
  message). An approval from any sub-session shows above the composer with Approve and Decline,
  inbox rows name the parent a sub-agent belongs to, and a parent whose sub-session waits on you
  says "Needs you" in the sessions list and on Mission Control.

## 0.5.12 (2026-11-16)

### Added

- **Settings → Accounts says when Claude Code bills an API key.** If the Claude CLI reports that it
  signs in with an API key (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, an `apiKeyHelper` or a
  Console key from `/login`) instead of a Claude subscription, the Claude Code section says so, like
  T3 Code's "Claude API Key" label. Godspeed reads this from the CLI's own report and never reads
  the key.
- **Usage shows what each kind of token cost.** In Settings → Usage, the Input, Output, Cache read
  and Cache write totals now also show their cost at API prices and their share of the total (like
  T3 Code's "Cost by type"), so you can see whether output, cache writes or cache reads drive the
  bill.
- **Idle Claude chats compact before the cache expires.** When a long Claude chat (over 100K tokens
  on a 200K window, 200K on a 1M window) sits idle on a subscription login, Godspeed runs
  `/compact` about two minutes before Claude's one-hour prompt cache runs out. Coming back then
  costs a small turn instead of re-reading the whole history at full price. The transcript shows
  one quiet line, "Compacted while idle to keep the next turn cheap", with the size before and
  after; click it to read Claude's summary. A message sent during the compaction waits in the queue
  and goes out right after it. Chats that are archived, settled, snoozed, waiting on you or busy
  are left alone, and so are API-key logins, whose five-minute cache would make it fire on every
  pause. Turn it off in Settings → General → Compact idle Claude chats.
- **`/clear` starts a fresh session in the same chat.** Type `/clear` and a banner says the next
  message starts fresh; that message goes to a new agent session that doesn't see the earlier
  turns, and a "New session" divider marks where it began. Earlier messages and diffs stay where
  they are, and "Keep the current session" on the banner cancels it.
- **Regenerate a chat's title.** Right-click a chat and choose "Regenerate title" (or run
  "Regenerate thread title" from Cmd+K) to rename it from the whole conversation, using your title
  model and title instructions. If you rename the chat yourself while it runs, your name wins.
- **Delete one archived chat.** Settings → Archived has a Delete button on each row, so you no longer
  have to unarchive a chat just to delete it.
- **Pick a project from the keyboard.** On a new chat, Cmd+P (Ctrl+P on Windows and Linux) opens the
  project picker with the most recently used projects first. Hold the shortcut to see your four most
  recent projects numbered 1-4 and press a number to pick one; with the picker open and the search
  empty, 1-5 picks straight away. On iPhone and iPad the project chip opens a searchable list with
  the same numbered recents.
- **Scroll the transcript from the keyboard.** Click the transcript, then use Space and Shift+Space
  or Option+Down and Option+Up (Alt on Windows) to page through it, and Cmd+Down/End or Cmd+Up/Home to jump to the
  bottom or top. Typing in the composer is unaffected.
- **Choose each Zoomie's access mode.** The Zoomies editor has an Access picker with the four modes,
  each with a one-line note on what an unattended agent may do. Existing Zoomies keep their current
  mode until you pick one.
- **Agents can move a new chat to another project.** A chat's own agent can move itself into a
  different project with the `set_chat_project` tool, but only before its first turn.
- **Agents can work with long chats on other devices.** Reading, messaging and answering a long chat
  hosted on another device no longer fails on its size: agents read the part of the transcript
  they need, and large replies travel over the relay in pieces (from Zeron).

### Changed

- **New Opus 5.5 and Fable 5 chats start at Medium effort.** That is Claude Code's own default for
  these models (and T3 Code's), where Godspeed started every model at High. Sonnet and older Opus
  still start at High. Existing chats and any effort you picked yourself are kept.
- **Less background Git work.** Live diff checks now run only for chats you are looking at (an open
  transcript, a project's file tree, or another device's Changes pane). A chat nobody has open
  updates its diff stats when you open it again (from Zeron).
- **Steering Claude during a long tool call takes effect right away.** Godspeed stops the tool in
  place first instead of waiting for it to finish. Codex and Muse chats still steer at the next
  step (from Zeron).
- **Steering a queued message keeps its files.** A queued message sent early carries its attached
  files, and one whose files are still uploading says so (from Zeron).
- Windows lists microphones by their friendly names (from Zeron).

### Fixed

- Claude approval cards close by themselves when Claude withdraws the request (for example, when a
  `PermissionRequest` hook already answered it), instead of staying open and later sending a stale
  answer.
- Markdown file previews no longer show a leading YAML frontmatter block (as in SKILL.md files) as a
  rule and a giant heading. Checkbox toggles and line comments still land on the right lines.
- On macOS 27.2, playing a chime could hang the Mac; chimes now go through the system sound server
  instead of a separate player process (from Zeron).
- On Windows, diff checks no longer leave Git processes running after they finish (from Zeron).
- On iPhone and iPad, a new chat in a plain folder (not a Git repo) no longer asks for a worktree
  (from Zeron).
- An agent's `send_message` to another chat is delivered even when that chat's transcript can't be
  read back afterwards (from Zeron).

## 0.5.11 (2026-11-06)

### Added

- **Open a chat in its own window.** Right-click a session and choose "Open in New Window" for a
  composer-only window with its own scroll and selection. Reopening the same chat focuses its
  window, and the window closes if the chat is deleted.
- **Model and effort switches show in the chat.** A thin divider marks the turn where you changed
  model or effort, naming only what changed.
- **iPhone beta waitlist.** The website has a "Join the iPhone beta" form and a privacy page, and
  approved emails get cloud access within a minute, without a redeploy.

### Changed

- **Search keeps its index on disk.** Message search moved to SQLite full-text search: less memory,
  about half the indexing work while a reply streams, and the same results. The new index builds in
  the background on first launch; search keeps working meanwhile.
- **Less idle work, again.** Dev-server port detection for the preview ran `lsof` twice and `ps`
  once every two seconds, forever; it now checks every two seconds only while something could start
  a server (an agent running, a terminal or preview open, or you active) and once a minute
  otherwise. The Telegram delivery loop sleeps until a bot has work.
- **Fewer tokens per turn.** Godspeed's own tool instructions are shorter, preview tools are only
  offered when a window can show them, and tool results go to the model as compact JSON.
- **Claude's renamed Max and Ultra plans** show correctly in usage.
- **Streaming chats use less memory** (Loro 1.17, from Zeron), and PR watches no longer run git in
  every project (from Zeron).

### Fixed

- An agent that hits a usage limit and exits right away now shows the limit, instead of "exited
  unexpectedly".
- Claude chats no longer inherit the session of a Claude Code window that launched Godspeed (which
  could also override the chat's chosen effort).
- Antigravity turns that go silent for 15 minutes end with an error instead of staying "Working"
  forever.
- Worktree chats can start in repos that have a local branch named like the branch prefix.
- Agents can start Cursor chats with model ids the model list doesn't name (such as
  `grok-4.7-high`); Cursor's CLI checks them.
- If you open Godspeed from an account whose cloud refuses a second organization, it continues in
  the existing one.

## 0.5.10 (2026-10-30)

### Added

- **Usage in the session card.** The thread details card shows how much is left in each limit
  window of the chat's account (5-hour first, then weekly) and how full the context window is,
  with reset times on hover. It reuses the usage data the composer gauge already loads.
- **fx as a provider.** `fx acp` runs through the ACP driver like the other agents (from Zeron).

### Changed

- **Much less background work while you're away.** With 10 chats open in their own worktrees,
  Godspeed now starts about 25 `git` processes in 10 idle minutes instead of 375. Diffs refresh
  when you come back, when a turn ends or when files change, with a safety check every 15 minutes
  only while you're active; build output in `target/` and `node_modules/` no longer triggers
  refreshes. The PR watch backs off properly when you're away, and build-slot checks stop when
  nothing can build.
- **A calmer Dock buddy.** The speedster falls asleep on a still frame after 45 seconds of quiet
  instead of animating forever. While agents work it keeps running, capped at 4 fps on battery,
  in Low Power Mode or when every window is hidden. A waiting alert settles after a minute.
- **Lighter redraws.** A running zoomie animates only its own row instead of redrawing the whole
  window, and Mission Control repaints only the card that moves.
- **Quieter launch.** The empty-chat check at launch is cheaper, agent update checks wait 90
  seconds and are reused for 6 hours, and usage meters don't refresh while no window is visible.

### Fixed

- One slow agent CLI no longer stalls every other agent lookup while its version is checked, and a
  failed version check is retried instead of cached until restart (from Zeron).
- Direct device links over Tailscale (MTU 1280) now carry data: WebRTC packets may fragment (from Zeron).

## 0.5.9 (2026-10-29)

### Added

- **Review and merge from the PR pane.** Approve, request changes or comment; reply to review
  threads and resolve or unresolve them; merge with the methods the repository allows (after a
  confirmation that names the repository, PR, base, head and method, and only if the branch hasn't
  moved); enable or disable auto-merge; mark a draft ready; close or reopen. Each action shows
  progress and GitHub's reason when it refuses (for example "Review required by branch
  protection"). Uses your `gh` login; GitHub only for now.
- **PR watch that wakes the chat.** A watched pull request is polled every 90 seconds (backing off
  on errors and rate limits, pausing when the app is idle). Newly failed checks (with the failing
  log tail), new review comments and a new merge conflict are queued into the PR's chat and shown in
  Needs you. On by default for PRs a Godspeed chat opened, toggled per PR from the PR pane; the
  sidebar badge shows an eye on watched PRs. Each event is reported once, the agent's own comments
  never wake it, and wakes are capped per PR per hour. Optional per-PR "auto-merge when green"
  turns on GitHub auto-merge once checks pass and the PR is approved; nothing is ever approved for
  you.
- **More agents from the ACP registry.** Settings → Providers → More agents lists the public ACP
  agent registry (name, publisher, version, install size) and installs, updates or uninstalls an
  agent in one click, into Godspeed's own data folder. Factory Droid, GitHub Copilot CLI, Gemini
  CLI and Kimi CLI run through the ACP driver like any other provider. Registry data is treated as
  untrusted: nothing runs unless it is pinned to a checksum (SHA-256 for binaries; exact npm
  versions checked against npm's sha512, installed without lifecycle scripts).
- **Several instances of one agent.** Each provider can have named instances with their own
  binary, config dir (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, …), env vars, default and custom models
  and account. Secret-looking env values go to the OS keychain, never to settings or logs. Pick an
  instance in the model picker, where it lists under its provider; existing chats keep the default
  instance. Receipts name the instance; usage and telemetry still count by provider.
- **Run on a server.** Settings → Devices → "Run on a server…" installs the headless engine on a
  Linux machine over your own SSH (keys, agent and `~/.ssh/config`; never a password), or on a
  Tailscale machine picked from a list. It checks the connection (with clear host-key and auth
  errors), downloads the release for the server's arch from GitHub and verifies its sha256,
  installs into `~/.godspeed/app` without sudo, signs the server into your workspace (you sign in
  in the browser and paste the code) and starts it as a `systemd --user` service with lingering
  (or a `nohup` supervisor plus `@reboot` cron). The server then shows up as a device to start
  chats on, so agents keep running with the laptop closed. Saved servers show Online, version and
  uptime, with Update, Stop, Start and Uninstall; re-running setup or checking status never
  restarts a running engine. `godspeed login --stdin-code [--org ID]` is the sign-in it drives.
- **Linux release builds.** Every `v*` release gets `godspeed-<v>-linux-x86_64.tar.gz` and
  `-linux-aarch64.tar.gz` with sha256 files and a `manifest-linux.json`, built by GitHub Actions.
  Linux installs update from that manifest; a release whose Linux build isn't uploaded yet is
  skipped instead of downloaded unverified.
- **Sub-agents in their own worktree.** MCP `create_chat` and `create_chats` take `worktree`:
  `"new"` starts the chat in a fresh git worktree on its own branch, off the parent's branch or a
  named `base`, set up like the app's worktrees (copied .env files, ports, setup commands);
  `"parent"` (the default) shares the parent's checkout; or name an existing worktree by folder or
  branch. Conductor caps still apply, and a refused chat leaves no worktree behind. A side chat on
  its own branch shows it on the parent's card (ported from T3 Code).
- **Worktree cleanup and storage.** Settings → General → Worktrees can delete worktrees whose
  branch is merged, or that sat untouched for 7, 14 or 30 days (both off by default), running their
  teardown commands. Worktrees with uncommitted changes, unpushed commits or a running chat are
  always kept. A storage list shows every Godspeed worktree with its size on disk, branch, last
  activity, state and chat, with "Delete now" and "Delete all eligible" (ported from T3 Code).
- **Select several sessions at once.** Cmd-click or Shift-click sidebar rows (Cmd+A in the sidebar
  takes them all, Esc lets go) and settle, snooze, mark read or unread, pin, archive or delete them
  together from the bar at the foot of the sidebar. Cmd+Z undoes a whole batch (ported from T3 Code).
- **Prompt recall and stash.** Up in an empty composer brings back the prompts you sent in that chat
  (Down goes forward again). Cmd+S sets the draft aside, attachments included, and the "Stashed"
  chip brings it back or deletes it; stashes stay on this Mac across restarts. Rebind it in
  Settings → Shortcuts (ported from T3 Code).
- **Dock badge** with the number of chats waiting on an approval or an answer. Turn it off in
  Settings → Appearance → "Show badge on Dock icon".

### Changed

- **Parallel agents share build slots.** Agents and terminals run their cargo and make builds
  through one shared jobserver, so three or four agents building at once no longer start a rustc
  per core each (in testing, peak rustc processes went from 24 to 9 and memory from 4.7 GB to
  2.0 GB). Your own `CARGO_BUILD_JOBS`, `MAKEFLAGS` or `build.jobs` still win. sccache is used
  when it's installed. Settings → General → Builds shows the slots.

### Fixed

- A chat whose worktree folder was deleted gets it recreated before its next turn, instead of
  failing.

## 0.5.8 (2026-10-28)

### Added

- **Anonymous usage ping.** Once a day, on days you use it, Godspeed sends an anonymous ping:
  version, platform, and how much you used it (chats, turns, approvals, zoomie runs, harness mix,
  token totals, estimated spend at API prices). No prompts, code, paths, names or account details;
  the install id is random and separate from the device id. On by default with a one-time notice;
  turn it off in Settings → General → Privacy, or with `GODSPEED_TELEMETRY=0` or `DO_NOT_TRACK=1`.
  Field-by-field list: [docs/PRIVACY.md](docs/PRIVACY.md).
- A private admin dashboard on the edge (`/admin`) for the maintainers, over those pings.
- **Agents drive the preview browser.** In-chat agents get ten `preview_*` tools (open, navigate,
  snapshot with element refs, screenshot they can see, click, type, scroll, read-only eval, console,
  wait) on their chat's own preview tab, to check the UI they build. Local dev servers open freely;
  other sites need network access in the chat's mode or your approval. The tab shows "Agent is using
  the preview" with a Stop button. macOS for now; details in [docs/mcp.md](docs/mcp.md#agent-preview-tools).
- **Create zoomies from Home.** A ⚡ chip in the new-chat composer adds a "When" row: pick a preset
  or type a schedule in plain English ("weekdays at 6pm", "every 30 min", "tomorrow 9am"), see the
  next run live, and send. "Run this on a schedule…" turns any chat into a zoomie, the sidebar has a
  Zoomies section, and the palette has "New zoomie…".

### Fixed

- Cursor usage bars match the pools on Cursor's spending page. Contributed by @devnm21.
- The app icon is the gold Hermes again in every build.

## 0.5.7 (2026-10-27)

### Added

- **In-app updates.** Godspeed checks for new releases on launch and every few hours, downloads and
  verifies them (checksum, Apple signature from the same team, notarization; never a downgrade), and
  shows "Godspeed X is ready · Restart". Settings → General → Updates turns it off or checks now.
- **Dictation on iPhone.** A mic button in the chat composer types what you say, live, using Apple's
  on-device speech recognition. The keyboard's own dictation no longer cuts off mid-sentence.
- Side chats are titled from the conversation they branched from (ported from T3 Code).

### Changed

- Always-on agents are now called **Zoomies**.
- Caught up with Zeron through `3d2f1e64`.

### Fixed

- Sending a message from the iPhone no longer restarts the Mac's Claude session (and kills its
  background tasks): phone sends use the chat's access mode, and a session with background work is
  kept until that work finishes.

## 0.5.6 (2026-10-26)

### Added

- **Conductor (preview).** A long-lived main chat bound to a folder that plans and steers nested
  sub-agents across the repos inside it, with a live card per sub-agent and their approvals surfaced
  on the cards. Turn it on in Settings → General → Conductor (preview). Agents inside a conductor can
  only approve low-risk requests once; everything else waits for you. At most 8 sub-agents run at a
  time. Contributed by @devnm21.
- Thread title instructions: tell Godspeed how to title your chats (ported from T3 Code).
- Cloning a project onto another device retries over HTTPS when the SSH login is refused.

### Fixed

- Actions wait for the shell to be ready before typing their command, so rc-file prompts no longer
  swallow it.
- Terminals no longer inherit the tmux, screen or Zellij session Godspeed was launched from.
- Git commands run Xcode's git directly instead of the macOS `xcrun` shim (faster on macOS).

### Changed

- Caught up with Zeron through `325384d8`.

## 0.5.5 (2026-10-20)

### Added

- **Add a project to another device.** From the device picker or a project's menu, choose "Add to
  <device>…": the other machine clones the repo (SSH or HTTPS), then your git-ignored files such as
  `.env` are copied over through your own signed-in engines, and you land on the project there.
  Ported from T3 Code.

## 0.5.4 (2026-10-20)

### Added

- When several chats finish at once you hear one chime, not a burst (ported from T3 Code).

### Changed

- Hosted cloud sync is invite-only for now. Signing in with an account that isn't invited shows a
  clear notice on the Mac and the iPhone; Godspeed Code works fully without sync, and you can host
  your own server (`edge/DEPLOY.md`).
- Caught up with Zeron through `c526d6f7`, and updated dependencies.

## 0.5.3 (2026-10-19)

### Added

- Step the reasoning effort up or down from the keyboard (ported from T3 Code).

### Fixed

- Pi's Godspeed delegation tools are recognised again instead of showing as unknown tools.
- A quota or context error that arrives just before an ACP agent exits is reported as that error,
  not as "exited unexpectedly".
- The curl installer and Windows packaging no longer reference Zeron.

## 0.5.2 (2026-10-18)

### Changed

- New app icon: a gold marble Hermes, the Greek god of speed.

## 0.5.1 (2026-10-18)

### Added

- **Usage history and cost** on Settings → Usage: Today (hourly), 7, 30, 90 days or All; a stacked
  chart of tokens or estimated cost per day by provider or model; totals for input, output, cache
  read and write tokens and turns; breakdowns by model, provider and project; and your most
  expensive chats. Costs are estimates at list API prices (also shown for subscription accounts).
  History includes your earlier Claude Code and Codex sessions, read from their own local logs,
  without double counting chats run in Godspeed.

### Fixed

- A selected inbox row fills its card instead of drawing a box inside it.

## 0.5.0 (2026-10-18)

### Added

- **Mission Control** (Cmd+Shift+K, the palette, or the sidebar row under Inbox). A full-window board
  of every agent on every device, grouped by device and project: status, elapsed time, latest
  activity, branch, diff counts and subagents per card, with totals and the speedster up top.
  Working cards carry a moving electric edge and cards that need you pulse. Arrow keys or hjkl move,
  Return opens, `a` approves a low-risk request, `/` filters.
- **Receipts.** Every finished turn ends with a one-line receipt (time, tools, +/− lines) that opens
  into a printer-style slip: agent, model and effort, wall time, time spent waiting on you, tool
  calls by kind, files changed, tokens in/out/cached when the agent reports them, and an estimated
  cost on API-billed accounts. Copy it as text or as an image. Settings → General → Show receipts
  after turns.
- **Usage cockpit** (Settings → Usage): 5-hour, weekly and other usage windows for every signed-in
  account with reset countdowns, plans, and which chats are limited on each. Switching accounts
  moved here.
- **Tachometer.** The composer's usage ring is now a small gauge with a needle, a red zone from 90%
  and a kick when a turn starts. Hover for every window; click for the cockpit.
- **Continue on another account.** A limited chat's banner offers to continue on another signed-in
  account or provider. It opens a new linked chat with the context (Claude forks its own session;
  other agents get a summary built locally, no model call) and never touches the original.

### Changed

- Codex turns report token usage for the whole turn, and Claude reports cache reads and writes.

## 0.4.0 (2026-10-17)

### Added

- **Needs-you inbox.** One queue at the top of the sidebar for every chat and always-on agent that
  needs you: approvals, questions, finished and unseen, failed and limited chats, ordered by risk and
  age. Approvals show the exact command or diff with a risk colour (network, `git push`, deletes
  outside the worktree, publishing and secrets are high) and answer in place. Keyboard: j/k to move,
  a to approve, d to decline or mark seen, Return to open, Shift+A to approve every low-risk item.
  An optional question timeout (Settings → General, per-chat override in the row menu) answers an
  agent's question with its default so unattended runs don't stall; approvals never time out.
- **Telegram approval digests.** More than three agent approvals in a minute arrive as one message
  with an allow/deny row each, instead of a message per approval.
- **Worktree environments.** An `env` section in `godspeed.json` copies untracked files such as
  `.env*` into new worktrees (or symlinks big folders like `node_modules`), reserves a block of ports
  per worktree (`GODSPEED_PORT`, `PORT_<NAME>` in every terminal, action and agent run), runs setup
  and teardown commands with `{{worktree}}`, `{{branch}}`, `{{slug}}` and `{{port.web}}` templates,
  and sets a branch-name template. Edit it from the session card's Actions → Environment. See
  [WORKTREES.md](docs/godspeed/WORKTREES.md).
- **The speedster in your Dock.** The Dock icon is a small speedster that shows what your agents are
  doing: it jogs while one to three chats work, sprints at four or more, waves when something needs
  you, celebrates when a chat finishes, trips when one fails, pants when you hit a usage limit and
  naps after ten quiet minutes. It holds still with Reduce Motion or Low Power Mode on, uses no model
  tokens, and can be turned off in Settings → Appearance → Animated Dock icon.
- **Sleep a worktree.** Stops its terminals and dev servers to free memory and ports; opening or
  messaging the chat wakes it and runs the `wake` commands.

### Fixed

- The UI test suite no longer aborts on macOS 27 (parallel tests built gpui platforms at once).
- Cursor runs on a Plus plan fill implicit model parameters with the account's defaults, so a bare
  model id no longer resolves to a variant the account can't run.

## 0.3.0 (2026-10-16)

### Added

- **Cloud sync** on Godspeed's own edge (Cloudflare Workers + Durable Objects, `godspeed-edge.shrid5.workers.dev`) with WorkOS sign-in. Installs still start local-only; choose **Enable sync** in the account menu to sign in and move to a synced workspace that your other devices can follow. Local chats stay on the device unless you choose to import them. Self-hosters can point `GODSPEED_EDGE_URL` and `GODSPEED_WORKOS_CLIENT_ID` at their own deployment; an empty `GODSPEED_WORKOS_CLIENT_ID` turns sign-in off.
- **Godspeed for iOS** (in development): the iPhone app is rebranded and points at the same edge. Not on TestFlight yet.

## 0.2.0 (2026-10-16)

### Added

- **Telegram bot for always-on agents**, in the style of open-dots. Link your Telegram chat with a
  one-time code, then message the bot to run tasks in persistent threads (reply to a result to
  continue it, `/new` for a fresh one, `/stop` to interrupt). Pick the provider, model, project and
  access mode with `/provider`, `/model`, `/project` and `/access`. Schedule recurring prompts with
  `/schedule hourly|daily HH:MM|weekdays HH:MM|weekly <day> HH:MM|every 30m <prompt>` in your own
  time zone (`/tz`), and manage them with `/schedules`. Approvals arrive as Allow once / Allow for
  session / Deny buttons showing the exact command or files, and never auto-deny. Scheduled run
  results are sent to the chat. Set it up in Settings → Agents → Telegram. Runs in the engine, so it
  works on a headless server too.

### Fixed

- A local-only install no longer offers to restart into sync ("Sync needs a restart").

## 0.1.0 (2026-10-16)

First release of Godspeed, a fork of [Zeron](https://github.com/zeronsh/zeron) by Wing. The version
was reset from Zeron's 0.2.113. This entry lists what Godspeed adds or changes on top of Zeron.

### Added

- **Muse Code** support through a native driver over MSP (`muse serve`).
- **Access modes and approvals** for every agent: supervised, auto-accept edits (default), auto and
  full access, per chat, with an approval card and an access-mode picker (Cmd+Shift+M cycles).
  Cursor supports auto and full access only; Pi supports full access only.
- **Git actions**: commit, push, pull, sync, create PR and publish branch from the Changes pane and
  the command palette, with generated commit messages and PR descriptions. A "Remove agent credits"
  setting (on by default) strips agent trailers from generated text.
- **Always-on agents** (Settings → Agents): cron, interval, one-shot, webhook and file-watch
  triggers, a memory file injected into each run, and an inbox. Runs skip while the previous run is
  active, and three consecutive failures pause the agent.
- **Chat import** from T3 Code, Claude Code, Codex and Cursor (Settings → Import, `godspeed import`).
  Claude Code and Codex chats continue their original sessions; Cursor chats import as history.
- **Instant search**: Cmd+F find in the open chat and message-text search in the palette, backed by
  a local transcript index.
- **Usage limits**: a chat that hits a provider usage limit shows as Limited with its reset time and
  can resume automatically at the reset. Always-on agent runs wait for the reset instead of failing.
- **Delegation**: a parent chat wakes when a chat it created through the MCP server finishes, fails
  or needs approval.
- **Chat lifecycle**: settle, snooze (presets or a typed time), wake and mark unread from the
  sidebar, Snoozed and Settled shelves, optional auto-settle, and undo with Mod+Z.
- **Worktrees**: an editable branch prefix, a list of unused worktrees in Settings with a delete
  action, and an option to delete a chat's worktree along with the chat.
- Session rows show "Working · Nm", +/- diff stats, live background work and "Waiting on N tasks".
- Shortcuts: Mod+[ and Mod+] for back and forward, Mod+Shift+T to reopen a closed tab,
  Mod+Shift+G for the Changes pane, Mod+Shift+D to settle a chat.
- A confirmation before quitting while agents run in the embedded engine.
- Long pastes attach as a text file; dropped folders and oversized files are referenced by path.
- Headless benchmarks against T3 Code ([BENCHMARKS.md](docs/godspeed/BENCHMARKS.md)).

### Changed

- Rebranded to Godspeed: app name, bundle id `site.shrithan.godspeed`, data directory `~/.godspeed`,
  `GODSPEED_*` environment variables, and a new app icon. Internal crates keep their `zeron-*`
  names so upstream fixes can still be cherry-picked.
- Local-only by default: no baked-in sync service or sign-in client. Sync needs your own `edge/`
  deployment.
- The in-app updater no longer points at Zeron's release feed; auto-update is off for now.

### Fixed

About 45 upstream issues across the agent drivers, engine and UI, including:

- Claude Code: compaction shown in the transcript, full context windows reported as their own
  error, replies that stream no deltas, effort levels clamped to the CLI's maximum, MCP elicitations
  routed to the approval and question cards.
- OpenCode: questions answered through the 2.x form API, background subagents settled, `opencode
  serve` spawned in its own process group, user permission patterns kept in auto mode.
- Engine: agent processes left by an earlier engine are cleaned up at startup, a held queue is
  frozen on Stop before a usage limit lifts, background git never prompts for credentials, terminal
  output queues are bounded.
- Agent CLIs: login-shell PATH capture retries on timeout and supports nushell, terminal escapes are
  stripped from captured output, a single JSON-RPC line from an agent is size-capped, project skills
  are discovered first.
- Sync is never offered on a local-only install.
