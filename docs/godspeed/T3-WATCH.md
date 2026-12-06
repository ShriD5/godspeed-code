# T3 Code watch

A Godspeed always-on agent ("T3 watch") reviews new T3 Code commits and releases
(github.com/pingdotgg/t3code), decides which features are worth having in Godspeed, implements the
best one natively per run, and opens a pull request for review. It never merges.

Reviewed T3 through: pingdotgg/t3code@9865bccaa4 (2026-12-06)

## Rules

- Port the idea, not the code: T3 is TypeScript/Electron, Godspeed is Rust/GPUI. Fit Godspeed's
  architecture and style; keep the UI consistent with what exists.
- Out of scope (decided): plan mode, rewind/checkpoints, account fallback, mid-thread provider
  switching, T3 Connect relay and T3 mobile compatibility, SnapShots, browser cookie import, usage
  and cost page.
- Skip T3-internal work (Electron, React, its relay, its CI), and anything Godspeed already does as
  well or better (check `docs/godspeed/PARITY-T3.md` and the code).
- One feature per pull request, with tests for real behaviour.

## Ledger

Newest first. Status: `PR #n`, `queued` (worth doing, not yet built), `skipped (reason)`.

| Date | T3 change | Status |
|---|---|---|
| 2026-12-06 | Cmd+Enter in an idle thread sends and opens the next thread in the sidebar, or a new thread after the last (`874e0ee0c8`) | PR #140 (Shift+Cmd/Ctrl+Enter here: Cmd+Enter already sends, or runs the latest queued row when empty) |
| 2026-12-06 | Claude reliability: resume after stopping a steered turn (`756baf87ad`), long retry loops not failed at 10 min (`5dea97de40`), conversation-not-found starts no empty turn (`aadf2c577c`), retry after a pre-init exit starts fresh (`d76b2d7660`), idle cleanup keeps background work (`926a41f7f0`), task list survives `/clear` (`f276ed3af3`), a late launcher reply kills nothing (`e3cfabeaf9`) | queued (check each against `harness/src/claude`) |
| 2026-12-06 | Stop no longer waits behind a steer the provider holds (`4d0cf5061c`); a prompt stopped before the provider started can be edited and resent (`4f94f6b3cd`); a stopped turn shows its own diff (`15bea890fe`) | queued |
| 2026-12-06 | Antigravity: limits through `agy usage` with JSON reset times (`2674f6dcaa`, `b4b9059c0f`), user and `~/.gemini` MCP servers reach AGY threads and delegates (`bb7885f76d`, `300daeb7f3`, `faef9d96b1`), PATH `agy` preferred (`82a879acd9`) | queued (Theo's AGY usage item; check our AGY usage source and MCP config) |
| 2026-12-06 | Manage MCP servers in Settings → Tools, import them from agents, Labs MCP gateway (`be12c40832`, `a625014164`, `8532924644`) | queued (large; new T3-GAPS row) |
| 2026-12-06 | Previewed files join the draft (`5113a69098`); an over-limit attachment sends its local path in full access (`90306f3fa4`) | queued (new T3-GAPS row) |
| 2026-12-06 | Scroll to end button when returning to a scrolled-up thread (`aa15becbd5`); undoing an archive reopens the thread (`7e6956b312`) | queued (check transcript return position and archive undo) |
| 2026-12-06 | Load 2x more earlier turns and prefetch history on scroll (`0f624e48ad`, `db11a56cfa`) | queued (check transcript paging) |
| 2026-12-06 | Mid-turn skill mentions queue instead of steering (`365e82841a`); Ctrl+Enter Send now with inline keycaps (`1b9a7d73b9`) | skipped (a live-run send already queues; Mod+Enter on an empty composer already runs the latest queued row) |
| 2026-12-06 | Workflows workspace, environments (rename, pin, offline machines), Connect approvals, `t3code://new` host links, `.dmg` previews, voice model unload, docs site (`b338d3de25`, `8623a6c9c6`, `31eda1ce8a`, `56ac8dcc4a`, `370da66dec`, `8ae23c521d`, `d5fe438036`, `c5ba8711d7`, `26e8ab6fa9`) | skipped (T3-only surfaces, Connect out of scope, prompt links already a T3-GAPS row) |
| 2026-12-06 | ~1000 minor fixes (T3 v0.1.14 and nightlies): forge/PR worktree edge cases, search and title Unicode handling, attachment format readers, Markdown streaming, focus and keyboard polish, terminal, mobile, desktop, relay, usage pricing, lint and CI | skipped (internal/minor) |
| 2026-11-28 | Snooze a thread indefinitely: a Snooze preset that keeps it snoozed until woken by hand or new activity (`f875d2ab53`) | PR #121 |
| 2026-11-28 | Warn when a machine is short on memory or disk, or overloaded, per machine and per thread, and tell agents its load through MCP (`70709c4d4d`, `9f887c5a39` shows CPU/memory/disk in thread details) | queued (large: needs a host sampler in the engine, a sidebar warning and an MCP field; Theo's memory-pressure item) |
| 2026-11-28 | A composer send right after Stop queues instead of failing to steer (`9e385083d6`); Codex and OpenCode recover prompts an early Stop dropped (`1d015a3794`, `cc61cdb1e4`); agent auto-sends steer past an explicit queue (`5fda4f7bff`) | queued (check `DocHost::steer_queued_now` and the Codex stop path) |
| 2026-11-28 | Copy a chat table as aligned text or a PNG (`a91808a108`, `e18c8fc2e5`); preview Markdown code blocks in replies (`7cce01a1ca`) | queued (transcript tables have no copy action) |
| 2026-11-28 | Save or download files from the Files panel and chat file links (`15c42f7a67`, `685b40de12`); draw on image attachments before sending (`ee961f64c8`); attach a folder from the attach button (`a23b8bb92c`) | queued (no Save-as in `ui/src/files`) |
| 2026-11-28 | Login-shell re-reads no longer pile up fnm multishell folders in PATH (`0180628cf7`) | queued (check `harness/src/shell_env.rs` PATH merge) |
| 2026-11-28 | Copy paths from the file sidebar (`65fc371bd8`) | skipped (already in `files/context_menu.rs` Copy path/Copy paths) |
| 2026-11-28 | Claude shows Auto as unavailable where its settings turn it off (`8468c7af68`), Claude in Auto asks about tools it sends back (`923fe897d6`), forked Claude skills show work in the subagent thread (`30a7aae9a3`) | queued (check the Claude permission-mode picker) |
| 2026-11-28 | Jira and Jira Service Management issue trackers, Simlock device pools, side-panel tab multi-select, Agent tasks section, mobile fonts and inspector, Polish locale, EPUB narration, password-protected previews, stop devices from the Device panel, rename saved environments, usage sign-in consent (`5340fcfc5f`, `dcac7cfed6`, `6e2164ac88`, `ddcc48f21e`, `95c949c963`, `c959fac84c`, `1d2248cf01`, `f22ff0003b`, `0404f700e8`, `8515b31c8d`, `8777bfbea0`, `7fd04118be`) | skipped (no issue trackers or device pools, mobile/i18n out of scope, minor) |
| 2026-11-28 | ~950 minor fixes: file-link and citation parsing, PR panel polish, archive/RTF/EPUB previews, terminal attach history, Cursor/Antigravity/OpenCode edge cases, mobile, desktop, relay, perf benchmarks, translations, CI | skipped (internal/minor) |
| 2026-11-25 | Keybindings cycle through terminals: Cmd+Shift+] / [ on macOS, Ctrl+Alt+] / [ elsewhere, while a terminal is focused; wraps through the drawer's or right panel's terminals; rebindable (`b6869fad67`) | PR #118 |
| 2026-11-25 | Settle, pin, snooze and more for the current thread from Cmd+K (`95411e3cd7`) | queued (our palette has Archive and Regenerate title, not Settle or Pin) |
| 2026-11-25 | Option and Cmd arrows reach full-screen terminal apps (`89047261b1`) | queued (check `terminal/view.rs` `route_key` for alt/cmd arrows in the alternate screen) |
| 2026-11-25 | A query in double quotes finds its words together, in thread search and the palette (`62e8042b21`) | queued |
| 2026-11-25 | Default branch found and branch names kept when the primary remote isn't `origin` or contains slashes (`e5dfa6ee0c`, `53294d5a4f`, `6c0621f78a`) | queued (`engine/src/repos.rs` reads `origin` directly in places) |
| 2026-11-25 | A Codex command whose shell exited stops showing Running after its turn (`fdce61c022`) | queued (check `harness/src/codex` item completion on turn end) |
| 2026-11-25 | Worktree layout commands from a project file run only after a person approves them (`924d9c1fff`) | queued (trust prompt for `launch_setup` from a repo's config) |
| 2026-11-25 | `/clear` boundary respected in fork handoffs and merge-back (`854f02bc2d`) | queued (check side-chat fork copies only messages after a fresh-session marker) |
| 2026-11-25 | Claude asks to sign in to each MCP server once per thread (`1a01d7ee6f`); Claude no longer shows Connecting on every turn (`38adba87b3`) | queued (with the MCP sign-in item from 2026-11-21) |
| 2026-11-25 | Hide and restore the sidebar by dragging its edge (`801b32f3a6`) | queued (low; Cmd+B already toggles) |
| 2026-11-25 | Deleting a thread removes its history (`91f0b32e2d`); unreadable sessions don't block older history (`79be5ad616`) | skipped (T3 orchestration store; our delete drops the doc) |
| 2026-11-25 | Workflows: question kinds and tags, described choices, withdraw a question, named concurrency pools (`5ac27b4007`, `7be3a767cc`, `3b5033a28c`, `462596a0f7`) | skipped (T3 Workflows product; no Godspeed equivalent planned) |
| 2026-11-25 | User-hosted HTTP quota sources (`16742ca802`), Connect device sign-in notice (`ece5f21b17`), relay/telemetry/analytics fixes | skipped (niche or out of scope) |
| 2026-11-25 | ~200 minor fixes: Esc handling in web dialogs, emoji/surrogate truncation, office/notebook previews, Pi/Antigravity/Cursor provider fixes, mobile, CLI trace, checkpoint perf | skipped (internal/minor or React-specific) |
| 2026-11-24 | Run the project's setup when a removed worktree is restored for its thread (`e65b19d15e`) | PR #117 |
| 2026-11-24 | Claude context is measured from the last main-model pass, so an advisor call no longer double-counts it (`e632155b3a`) | queued (check `usage.iterations` handling in `harness/src/claude` context usage) |
| 2026-11-24 | An accepted Stop no longer ends the run as completed (`3f09ad9127`); a parent parked on subagents no longer reads as Thinking (`a6c69be8df`) | queued (check turn status after Stop and the parent row while children run) |
| 2026-11-24 | Multi-select questions can be answered with nothing checked (`72e7e8b044`) | queued (check the input card's submit gate for multi-select) |
| 2026-11-24 | Model picker search finds a model by its ID (`2ced06ef4a`); editing a queued message keeps its model choice (`d572ce9afe`) | queued (minor; check our picker filter and queued-message edit) |
| 2026-11-24 | Opening a thread lands at its end (`4508c70681`); a run finishing in a background window stays unread (`0a7864c887`) | queued (joins the 2026-11-20 finished-while-away item) |
| 2026-11-24 | Providers find a shell PATH that arrives after startup (`9563012455`); terminal copy with no selection no longer types escape codes (`b4345bf904`); unfinished control sequences no longer delay terminal output (`28c58b19b5`) | queued (check `shell_env.rs` reprobe and terminal key handling) |
| 2026-11-24 | Starting providers show their real startup step and logo (`ff6b10e0a0`); HTML preview width setting (`14ea095b0a`); GitHub issue statuses and stacked auto-merge (`f46fa62d59`, `69d8f4217f`) | skipped (minor or no matching Godspeed surface yet) |
| 2026-11-24 | ~270 minor fixes: Esc/IME handling in T3's React dialogs, mobile, desktop/Electron, SSH, relay, Office/EPUB/RTF previews, workflows, scripts and benchmarks, CI, security scoping of T3's server, half-emoji truncations | skipped (internal/minor) |
| 2026-11-23 | A slash command promoted during a turn waits for the turn end instead of steering, since a provider runs a steered command in place of the turn's task (`c385377544`) | PR #116 |
| 2026-11-23 | Git commands the app runs itself never start Git's auto maintenance (`maintenance.auto=false`, `gc.auto=0`): a failing `gc --auto` reruns after each fetch and strands a full-size `tmp_pack_*` (`58aa80dcdf`) | queued (9 `git_program()` spawn sites in the engine; add the env in one helper) |
| 2026-11-23 | Refuse branch switches while a thread works in the shared checkout (`571b8697da`) | queued (check our branch picker against a running chat in the same folder) |
| 2026-11-23 | Claude turns no longer stall on empty or partial stream usage frames (`66ca7cdbb1`); a Claude turn reads messages added in a terminal (`350b05ac3c`); steer replies written as thinking show (`6ba17d97a1`); wake the agent when Claude exits while awaiting background work (`03920ad8aa`) | queued (check `harness/src/claude` usage parsing and exit path) |
| 2026-11-23 | Limits shows why a provider's usage is unavailable (`ba4f99ae43`, `9c25b71395`) | queued (our usage rows go blank on a probe error) |
| 2026-11-23 | Agents file T3 problems when feedback is on (`fe9c98c98f`) | skipped (needs an upstream tracker; noted in T3-GAPS with Theo's triage idea) |
| 2026-11-23 | Durable workflows on server, web and mobile (`e414cfd4be`, `69c1d53826`) | skipped (large; overlaps always-on agents and conductors, added to T3-GAPS) |
| 2026-11-23 | ACP handshake bound (`2f19cec079`), queued message on the thread's current pick (`08804b2170`), commands verbatim with pending context (`ecdd8e2c21`), image uploads before send (`3b3f8808f4`), Queue for sessions that can't steer (`c3a330d834`) | skipped (Godspeed already does these) |
| 2026-11-23 | Sidebar rows show the environment instead of the branch (`cd3a57ac72`), sidebar folder button picks a project (`dbb5bdb582`), multiple Linear accounts, outside-agent MCP events, server metrics scripts | skipped (design choice, covered by #96, no Linear integration, T3-internal) |
| 2026-11-23 | ~300 minor fixes: git status perf, Office/RTF/ODT previews and attachments, Antigravity/Cursor/Pi/OpenCode, Windows, mobile, i18n, relay, issues, CI | skipped (internal/minor) |
| 2026-11-21 | Copy a previewed file's contents from a header button (`07fe456146`) | PR #115 |
| 2026-11-21 | Sign in to an agent's MCP server from its auth warning (`669d8941e2`) | queued (check how Godspeed surfaces MCP auth failures) |
| 2026-11-21 | Claude's answer before a late-read steer stays visible (`0b02be3d5f`) | queued (with the 2026-11-12 Claude steer row) |
| 2026-11-21 | Tell threads when a provider runtime exit kills their background work (`87707319cf`) | queued (check Claude background-task rows on process exit) |
| 2026-11-21 | Explain checkout failures caused by local changes (`6f94a06384`) | queued (check the branch picker's checkout error text) |
| 2026-11-21 | Sidebar New starts the thread in the scoped project (`46ee2fc7ff`); numbered jumps include unsent drafts (`5093d11490`) | queued (check the sidebar New button with a filtered project) |
| 2026-11-21 | PR tools: create pushes an unpushed branch and keeps drafts as drafts; watch on a merged PR reports it; merge accepts a short SHA (`3e837d0bdb`, `f08272f965`, `b076d8c8bf`, `fe9baf8cbb`, `5e59fc677f`) | queued (with the agent PR/CI MCP tools item) |
| 2026-11-21 | Auto-settle waits while the thread's terminal runs a program (`6cbda0cd0a`) | skipped (Godspeed terminals aren't owned by a chat in the engine, and settling is days-scale idle in `chat_lifecycle.rs`) |
| 2026-11-21 | Option + a letter records the letter in the shortcut recorder (`e97e360cfc`) | skipped (GPUI's `Keystroke.key` is already the unmodified letter; the glyph is in `key_char`) |
| 2026-11-21 | A project covers several repositories (`60863edc41`); linked environments read each other's threads (`1cb3a8c753`, `d7f6b3efca`, `6f644f6e91`); environments map (`ccabed086a`) | skipped (large model change / T3 Connect relay, out of scope) |
| 2026-11-21 | Copy a chat table as HTML (`b9879ede83`); click the Tab hint to use the suggested prompt (`1d975f53ea`); thread chip hover cards (`bac0508e08`); browser Reload and Duplicate tab menu items (`a6e81f3002`, `e8b28328da`); Verilog/VHDL highlighting (`f8f4a0b057`); Apple Speech dictation (`285558eb10`); typed turn results (`2770bf3c61`) | skipped (minor or no Godspeed counterpart yet) |
| 2026-11-21 | ~200 minor fixes: Antigravity, mobile, SSH, Linear/GitLab/Azure, launch videos, evals, perf in T3's git/diff server, a11y, i18n, desktop update capsule | skipped (internal/minor) |
| 2026-11-20 | Usage limit rows show your pace (ahead, on or under) and a mark for the time left in the window (`669e2ea8e7`) | PR #114 |
| 2026-11-20 | Agents read, open, update, respond to and merge PRs, read failing CI logs and re-run checks, and land a GitHub stack, through MCP tools (`5d05902ddd`, `f7041fabc8`, `37f8a5325c`) | queued (our MCP server has chat and preview tools only; agents use `gh` directly) |
| 2026-11-20 | Reference a side chat from its main thread with Add to chat and @ (`bb1a66a3a4`) | queued (check the composer @ picker in `ui/src/composer`) |
| 2026-11-20 | Archiving a thread also archives its side chats (`ae3c7a68b4`) | queued (check the archive path in `doc_host.rs`; delete already cascades) |
| 2026-11-20 | A thread that finished while you were away opens at its end (`284d3de3cc`) | queued (check transcript scroll restore on reopen) |
| 2026-11-20 | Closing a terminal also stops its background jobs (`207fc2c48b`) | queued (check the PTY close kills the whole process group) |
| 2026-11-20 | Agents on hosts without swap are OOM-killed instead of throttled for hours (`f9e45e4363`) | queued (with the memory-pressure guard idea from Theo's notes; Linux only) |
| 2026-11-20 | Agents can tell another agent's message from the user's (`b0b2c4f952`) | skipped (MCP `send_message` already attributes the sending chat) |
| 2026-11-20 | Issues page polish (hover cards, project filter, linked threads, fork upstream issues), preview tunnels and port forwarding between environments, pairing-link DPoP renewal, fx backends (`378584a760`, `cbae97f620`, `420d1b5900`, `dd512d86c5`, `00c6adbdce` and follow-ups) | skipped (Issues page is still queued as a whole; environment links and fx are T3 relay or CLI specific) |
| 2026-11-20 | ~360 minor fixes: mobile, Cursor/Pi/Hermes/Antigravity/OpenCode/ACP providers, RTF and notebook attachments, SSH, perf in T3's server and client runtime, i18n, themes, release feed, docs | skipped (internal/minor) |
| 2026-11-18 | Keep the computer awake while agents work, on by default with a setting; released a minute after the last run (`587deab7d3`, `8a6342e761`) | PR #112 |
| 2026-11-18 | Resume a stopped Claude, Codex, OpenCode or Cursor thread natively, without sending a new user message (`9e19b7f7e1`) | queued (check how our Continue after a stop resumes; with the 2026-11-12 context-handoff row) |
| 2026-11-18 | Issue tracking: an Issues page for GitHub, GitLab, Azure DevOps, Forgejo and Linear issues, linked to threads, with issue tools for agents (`20501a0221`, `85dcfa61ca`, `adffb3623f`, `0597b9edcd`, `86863beede`, `60f7e5d9b1`) | queued (new T3-GAPS row; large, not a one-run port) |
| 2026-11-18 | `t3.json` names sparse-checkout patterns for new worktrees (`4f781196e1`) | queued (new T3-GAPS row; `repos.rs` worktree creation) |
| 2026-11-18 | Drop folders on the sidebar to add them as projects (`f419698aea`); add-project folder search matches substrings and fuzzy subsequences (`752bdaeb70`) | queued (new T3-GAPS row; our drop zone only attaches files to the composer) |
| 2026-11-18 | Choose the terminal's interactive shell (`9795f45f23`); terminal close confirmation becomes optional (`48a64a8b68`) | queued (check `engine/src/terminals.rs` shell choice) |
| 2026-11-18 | Unassign default shortcuts (`d27002bf99`) | queued (Godspeed shortcuts have no unbound state; see PR #106 notes) |
| 2026-11-18 | Sidebar titles glimmer while they regenerate (`ccf96b2f65`) | queued (small follow-up to PR #106) |
| 2026-11-18 | Agents restyle T3 with theme colors, CSS and full-size background images (`42057b82d0`, `7d32075e37`, `e82050b8b9`, `9d28fc921b`) | skipped (CSS theming is web-only; Godspeed themes are JSON plus wallpapers) |
| 2026-11-18 | Edit earlier messages for Antigravity and Cursor by rewinding (`a99faf5a62`, `13ecf5b22e`) | skipped (rewind is out of scope) |
| 2026-11-18 | Usage history retention, OpenCode usage limits, Codex cyber access program, CLI model options, PR filter views, spreadsheet column resize, copy snapshots, issue-closing for denounced authors, check-suite PR watch, T3 Connect device approval, Windows service updates, voice streaming and local speech model picks (`428d365932`, `63d5c6dfe4`, `359daaf367`, `84d34d40f8`, `2d265dc410`, `5cff012416`, `750e492ed6`, `88621ac593`, `e0d6aadb88`, `a2edd281df`, `4247b5aa1a`, `bfd37b2b53`) | skipped (usage page and Connect out of scope; minor or host-specific) |
| 2026-11-18 | ~1,600 other commits: server/web perf (long-thread reads, git status, terminal batching), mobile, desktop/Electron, SSH, relay, Pi/Cursor/Grok/ACP fixes, GitLab/Azure DevOps/Forgejo, settings i18n, CI and docs | skipped (internal/minor) |
| 2026-11-12 | Regenerate a thread's title from the thread menu, now also from a bindable shortcut; the regenerate prompt reads the whole conversation and the previous title (`cfb7cae2b9`, `ThreadTitleRegenerationService`) | PR #106 |
| 2026-11-12 | Reply to an assistant response from its hover actions, quoting it into the composer (`c0f85e7f79`); a quote in a sent message shows as an inset card (`1a8ecc64b7`) | queued (we quote a text selection with Ask; no whole-response Reply, and sent quotes render as plain blockquotes) |
| 2026-11-12 | A steer that cuts off a streaming Claude reply marks it interrupted (`c7618f6c10`); final replies stay visible after steering (`836b86a5d6`); a model change sent with a Claude steer applies to the running turn (`5984bbb36e`) | queued (check `harness/src/claude` steer path) |
| 2026-11-12 | A killed Claude process names its signal on the failed turn (`cdbfae86cd`) | queued (`harness/src/lib.rs` already says "killed by signal N"; check the Claude failure path uses it) |
| 2026-11-12 | Show a context handoff when a provider conversation can't be resumed (`7d8f6c9481`, `9f1e97de60`) | queued (we start fresh silently when resume fails) |
| 2026-11-12 | OpenCode native goals, todos, shell and image jobs mirrored into T3 (`0e2841d5a7`, `71a1c49b75`, `ed52af3a47`, `3a8c250cb0`) | queued (OpenCode todo updates into our checklist; check `harness/src/opencode`) |
| 2026-11-12 | Idle compaction no longer runs during delegated work (`e8afdb0624`) | skipped (`engine/src/idle_compaction.rs` already blocks on live subagents and a running parent) |
| 2026-11-12 | Switch the UI language, with eight translations (`2a6b2c8298` and translation commits) | skipped (Godspeed's UI is English-only; a large i18n layer for little gain now) |
| 2026-11-12 | Screen readers hear the agent's messages during a turn (`40c3682543`) | skipped (GPUI accessibility APIs are limited; revisit with GPUI a11y support) |
| 2026-11-12 | Composer strip names the worktree folder (`b6d3097379`); label chip descriptions on hover (`dea8472438`) | skipped (minor) |
| 2026-11-12 | GitLab MR revert and thread resolve, GitHub unvouched-PR rules, Muse/xAI/Antigravity usage via CLIProxyAPI, Fable resets, Windows `t3 service`, scenario e2e scripts (`362ef9a88a`, `f3da8ff63b`, `1e25ef9e57`, `44ebb2fe57`, `9e1f81c788`, `93c10239b4`, `ae142932d0`) | skipped (no GitLab host, account fallback/usage page out of scope, T3-internal) |
| 2026-11-12 | ~640 minor fixes: mobile, desktop, SSH, Pi, Cursor, relay, usage pricing, storage cleanup, sidebar and terminal polish, perf in T3's server/web, copy edits, docs, CI | skipped (internal/minor) |
| 2026-11-10 | Markdown previews hide a leading YAML frontmatter block (`f81c4cd79f`, queued 2026-10-27) | PR #105 |
| 2026-11-10 | Background commands and subagents get a Details action (`16a6c1c41f`) | queued (check what the Claude background-task row shows) |
| 2026-11-10 | Deleting a thread clears its draft, staged uploads and its side chats' drafts (`a3cd0aa823`, `b8c2cfad6b`); deleting the open thread doesn't open a side chat (`915676ee6a`) | queued (check composer draft cleanup on chat delete, PR #99 path) |
| 2026-11-10 | A new side chat focuses its message input (`b10cdded50`) | queued (with the composer-focus-after-card item, 69dd6956d5) |
| 2026-11-10 | Provider status probes set `MISE_OFFLINE=1` so mise shims don't download missing CLIs; failed `--version` runs report no version (`5dcf69ebfa`) | queued (`harness/src/executable.rs` `probe_version` already rejects non-zero exits; only the env var is missing) |
| 2026-11-10 | Claude Fable 5.2 in the model list (`12f3244e05`) | skipped for now (local Claude Code 2.1.319 has no `claude-fable-5-2`; Godspeed lists Fable 5.1, revisit when Claude Code ships it) |
| 2026-11-10 | Claude turns whose CLI exits before its first frame fail (`bcee0f5d28`) | skipped (`claude/mod.rs` already sends an Errored Done with the crash message on stdout EOF) |
| 2026-11-10 | Commit, push & PR refuses to push the default branch into itself (`ad91636f0b`) | skipped (`git_actions.rs` `create_pull_request` already returns `OnBaseBranch`) |
| 2026-11-10 | Use T3 Code from another app over MCP, approved with T3 Connect (`965ddc1d6c`, `dd0737d3e2`, `9a0d02723c`) | skipped (T3-GAPS already tracks the HTTP MCP endpoint; T3 Connect is out of scope) |
| 2026-11-10 | ~105 other commits: mobile (Expo, Android, iOS), desktop Electron fixes, web re-render perf, Welcome page, keybinding `when` conditions, IME fixes, relay/SSH/updater, forge fixes, pricing tables, server segment reads, CI | skipped (internal/minor) |
| 2026-11-09 | Approval, question and MCP form cards close when Claude withdraws the request, e.g. a PermissionRequest hook answered it (`41588d4520`, reviewed 2026-11-02) | PR #101 |
| 2026-11-09 | Steering during a Claude compaction reads as stopped, not failed (`2b65ffb641`) | queued (with the 2026-10-27 steer-during-compaction row) |
| 2026-11-09 | Focus returns to the composer after answering an approval or question in the timeline (`69dd6956d5`) | queued (check composer focus after answering a card) |
| 2026-11-09 | Idle parents wake for a delegated result that lands after they settled (`36d0dcbf55`) | queued (with the 2026-10-26 delegated-run row) |
| 2026-11-09 | Labs: suggest your next prompt after Claude and Codex turns (`b24959d579`) | queued (new T3-GAPS row) |
| 2026-11-09 | Chat links to `cursor://` and `vscode://` open the editor (`ea9fbc1a07`); terminal types macOS Option-layer characters (`4549bee918`) | queued (check our link opener and the terminal's Option key) |
| 2026-11-09 | Side chats start with the parent's permission mode and reasoning level (`e455200077`) | skipped (`FORK_SIDE_CHAT` copies the source chat's config: model, effort, access) |
| 2026-11-09 | macOS Bash terminals start as login shells (`f92daf1fcf`) | skipped (`engine/src/terminals.rs` already launches every shell with `-l`) |
| 2026-11-09 | Settings reclaims freed database space in one click (`8969e1d8d0`) | skipped (`workspace_host.rs` already vacuums on its own thresholds) |
| 2026-11-09 | Text generators: model APIs write titles, commits and transcript cleanup (`eb97d82156`); @-mention a model to name it for the agent (`88109cea46`) | skipped (Godspeed writes generated text through the installed harness CLIs; agents already pick models with `list_models` / `create_chat`) |
| 2026-11-09 | Move a scheduled task to another thread (`8e6a732305`); sudo passwords and sign-in links on the secret card (`743bb8cf3d`, `3bb4544f90`) | skipped (no thread-bound scheduled tasks; secret card is the existing T3-GAPS row) |
| 2026-11-09 | ~105 other commits: mobile/Android/iOS, desktop startup and CLI shim, release CI, forge shell-merge aliases, Antigravity/Cursor/Pi/Muse fixes, worktree perf, search ranking, marketing localisation | skipped (internal/minor) |
| 2026-11-07 | Delete a single archived thread from the archive page, next to Unarchive (`c864b1c1e1`) | PR #99 |
| 2026-11-07 | ACP subagent tool output streamed before the tool call is known is kept (`fd1adc888a`) | queued (check `harness/src/acp/normalize.rs` for updates that arrive before their tool call) |
| 2026-11-07 | Theme files saved with a UTF-8 BOM load instead of being rejected (`ce9b80671b`) | queued (check theme JSON loading in `theme_library.rs`) |
| 2026-11-07 | Git failures read in English when macOS git follows the system language (`f901c37e7f`) | skipped (`engine/src/git_actions.rs` already runs git with `LC_ALL=C` where stderr is classified) |
| 2026-11-07 | PRs stay "review required" until required reviewers approve (`95e7dbfdaf`) | skipped (`source_control.rs` uses GitHub's `reviewDecision` directly) |
| 2026-11-07 | Usage-limit auto-resume survives a server restart (`240446e2d9`) | skipped (limit-recovery timers already persist across engine restarts) |
| 2026-11-06 | Auto-settle inactive threads after 7 days by default (`d4247a5a19`) | skipped (Godspeed's auto-settle stays opt-in; 1 week is one of its spans) |
| 2026-11-07 | Active thread rows show the latest reply's age (`08a3909406`) | skipped (sidebar ages already use `last_message_at`) |
| 2026-11-06 | Cloud dictation, transcription model picker and first-run voice setup (`fe901ac7ba`, `c09060b62b`, `4bd82b2177`, `15b7275595`) | skipped (no dictation in Godspeed; tracked as a larger gap, not a one-run port) |
| 2026-11-07 | ~45 minor: Azure DevOps PR lookups, server tracing/perf, Pi thinking controls, Grok titles, mobile, Electron/desktop, marketing, release CI, Teams in preview, sidebar collapse persistence, citation comment box | skipped (internal/minor or hosts Godspeed lacks) |
| 2026-11-06 | `/clear` starts a fresh provider session in the same chat; the send carries the request and the thread marks "New session" (`99e361e415`, `e139768a7e`) | PR #94 |
| 2026-11-06 | Scheduled tasks can run in one thread with a fresh session each run (`4aab23cd72`); tasks link to their thread (`4a087861d0`) | queued (always-on agents could set `FRESH_SESSION_OPTION` per run once `/clear` lands) |
| 2026-11-06 | Project actions a user opted in stop when their thread settles (`dd059b40bc`) | queued (Godspeed project actions keep running after the turn) |
| 2026-11-06 | Command output keeps text after an unterminated OSC, drops escape bytes with intermediates, and keeps colours past underline styles (`e4ff8433ee`, `cd890ba346`, `a7f6c68fe9`) | queued (check the tool-output ANSI parser against the same inputs) |
| 2026-11-06 | A branch tracking another local branch no longer shows that branch's PR (`9bf7dcd92d`); threads follow their worktree's branch changes (`02cb2fc465`) | queued (check the PR lookup and branch label for both cases) |
| 2026-11-06 | Terminal links keep route and pnpm paths whole (`1b14cb3d8c`); shortened `/tmp/...` agent paths no longer become broken file chips (`47a89f2ee7`) | queued (check `terminal` link detection and transcript file chips) |
| 2026-11-06 | Side chats inherit the parent's permissions by default (`725cfc9c3d`) | skipped (Godspeed already freezes the parent's sandbox into a new side chat's config: `composer.rs` `send`) |
| 2026-11-06 | Labs setting hides tool calls so threads read like a chat (`3d78e915e3`) | skipped (Godspeed's compact mode folds tool work into one header) |
| 2026-11-06 | Ultracode on any effort and on Sonnet/Haiku 5.5 (`2d0efd3584`, `4bfb896d00`); Claude turns use the downloaded catalog (`43cf364dd2`) | skipped (Claude catalog details; Godspeed reads its catalog from Claude Code) |
| 2026-11-06 | Snooze pending input requests (`e66c3168a4`); one usage-limit recovery notice (`c7537d0264`); PR comments into the chat and @/# completion in PR composers (`f08d8dd0a5`, `7bc2a40ced`, `e4ff5da0d3`) | skipped (minor; PR-comment chips added to T3-GAPS) |
| 2026-11-06 | Secret providers for agent credentials and secret requests (`4a94658ab4`, `7462b16f36`, `187781e9a0`); dictation on a chosen environment (`b8dce83214`, `a9a1b8c4be`, `aabd5629c9`) | skipped (secrets are a T3 Labs flag; Godspeed dictates on the local device with Parakeet) |
| 2026-11-06 | ~170 other commits: GitLab/Forgejo/GitCafe fixes, mobile and Android, server perf (PR cache, live events, shutdown), Windows git, Antigravity installs, CI and release, tests | skipped (internal/minor) |
| 2026-11-01 | Worktree chats get a branch when a plain branch named like the prefix exists (`t3` blocks `t3/...`), and names with a nested branch under them count as taken (`1917c8a33a`) | PR #85 |
| 2026-11-01 | Child-thread approvals show in the parent with Approve/Decline, so you answer without switching threads; Claude dangerous-rm checks in bypass mode deny with the warning (`70f475f511`) | queued (lanes card shows a child's Needs approval status and opens it in the right pane; no inline card in the parent) |
| 2026-11-01 | Stopping a Claude turn no longer hangs when interrupt is never acknowledged (`7195b69954`) | queued (with the force-stop item: time-box Claude interrupt in `harness/src/claude`) |
| 2026-11-01 | `preview_open` takes a dev-server port directly (`6328c84722`) | queued (our `preview_open` takes a URL only) |
| 2026-11-01 | Branch names fold accented letters to plain ones (Café → cafe) (`0743ba5524`) | queued (`branch_from_title` drops non-ASCII; needs Unicode decomposition, no crate in the tree yet) |
| 2026-11-01 | Terminal URLs like `redis://host/0` no longer become file links (`f513369612`) | queued (check terminal link detection) |
| 2026-11-01 | Queued messages editable during Compact (`bfd37b774b`); Steer on a queued message keeps its model (`a732caa7d2`) | queued (check our queue during compaction) |
| 2026-11-01 | Run a scheduled task once at a date and time (`4ac97be2b6`) | skipped (always-on agents already have a `Once` trigger) |
| 2026-11-01 | Generated commit/PR text reads source diffs, not textconv output (`655165d5f8`, `0671305178`) | skipped (already `--no-textconv` in `engine/src/git_actions.rs`) |
| 2026-11-01 | Noisy shell probes no longer block PATH capture (`0b75a852d8`) | skipped (`harness/src/shell_env.rs` already discards stderr) |
| 2026-11-01 | MCP links/unlinks several PRs per call (`78aa0d5ca5`, `01bd0a2702`); `run_scheduled_task_now` says why (`7370b92c3e`); scheduled tasks start from the default branch (`4773ab7a71`) | skipped (no PR-link or scheduled-task MCP tools in Godspeed) |
| 2026-11-01 | Subagent rows and cards show the account each runs on (`0343c83aa6`, `2c59bf66c7`) | skipped (account fallback is out of scope; one account per harness instance) |
| 2026-11-01 | ~170 minor fixes: model/effort picker layout, sidebar shelves, mobile, Electron, relay, SnapShots, ACP provider quirks (Copilot, Kimi, Cursor, Pi), perf in T3's server/web, copy edits, docs, CI | skipped (internal/minor) |
| 2026-11-05 | Antigravity prompts that go silent mid-turn time out after 15 minutes instead of staying Working; open tools and approvals pause the clock (`3f905cac2e`) | PR #91 |
| 2026-11-05 | Agents ask for secrets with `request_secret` instead of in chat (`9e85538535`, `7f782b4d6d`) | queued (T3-GAPS secret card row; needs an MCP tool, a private input card and a keychain-held reference) |
| 2026-11-05 | MCP Apps render from Claude tool calls (`a21d788752`) | queued (new T3-GAPS row; Godspeed renders `show_visual` but not MCP App UI resources) |
| 2026-11-05 | Optionally clone repos into ghq-style `<host>/<owner>/<repo>` folders (`707dcdaa16`) | queued (new T3-GAPS row; `project_transfer.rs` clones into one flat folder) |
| 2026-11-05 | Older pending questions stay answerable when history pages (`c15e49a77c`); Codex shared usage limits offer the recovery options (`935818e422`) | skipped (T3's history paging; Godspeed keeps every pending input card and already maps Codex limits through `limits::event_from_text`) |
| 2026-11-05 | Sidebar shows Setting up during worktree setup (`b3041a8cb9`); Changes totals name the comparison base (`199cb5b6a9`) | queued (check the session row during worktree creation and the diff header's base label) |
| 2026-11-05 | ~40 other commits: Effect/crypto refactors, relay and tunnel restarts, mobile iOS/Android fixes, browser tab limit, sibling wakeups, stopped-run history, evals, CI | skipped (internal/minor) |
| 2026-11-04 | Threads show a divider when you switch model or effort between turns (`c65f8d552b`) | PR #88 |
| 2026-11-04 | Claude model list comes from what Claude Code reports (`dd69b31665`); the context meter knows the window for models outside the catalog (`7fd859aeef`) | queued (Godspeed's Claude catalog is static in `harness/src/claude/catalog.rs`) |
| 2026-11-04 | Generated commit/PR text and turn diffs survive user git config: colour, `log.showSignature`, `diff.suppressBlankEmpty`, `diff.submodule=log`, `diff.relative` (`50106efdd9`, `5815442128`, `4a09502b38`, `35af84977d`, `0673e7e610`, `e86dc78d62`) | queued (Godspeed passes `--no-color` but no `-c` overrides for the rest; one change covering the engine's git helper) |
| 2026-11-04 | ACP final agent message without a trailing newline is no longer dropped (`6d80df55bb`); ACP Always allow no longer cancels when only allow-once is offered (`21e4f980ca`) | queued (check `harness/src/acp` framing and permission option mapping) |
| 2026-11-04 | Refresh button on provider status banners (`e27e12d9b4`); copied code blocks keep blank lines (`b7ab02e0f6`); images from MCP tool outputs shown (`d51bc58f5e`) | queued (small UI checks) |
| 2026-11-04 | A failed or cancelled worktree add deletes its new branch (`48c8cf787e`, `c3c15f7d36`) | skipped (Godspeed keeps the branch on purpose, like `git worktree add`, and picks a free name on retry) |
| 2026-11-04 | Kiro as an ACP provider (`55e2538561`, `8c9945d44d`, `8198b2ed5e`) | skipped (ACP registry agents already cover new ACP CLIs) |
| 2026-11-04 | GitHub star prompt and confetti (`5d3d78ab93`, `cefb544af3`) | skipped (growth tactic) |
| 2026-11-04 | ~310 other commits: server recovery perf, Pi/Codex/OpenCode/Cursor/Antigravity fixes, forge (GitLab/Forgejo/Azure) fixes, Tailscale, managed policy, secret providers, emoji-safe truncation, mobile, marketing, evals and CI | skipped (internal/minor) |
| 2026-11-02 | Claude threads no longer join the Claude Code session that launched T3: its session id, messaging socket and token, and effort are dropped from the agent's environment (`47f2c8d29e`) | PR #87 |
| 2026-11-02 | Threads show a divider when you switch model or effort between messages (`c65f8d552b`) | queued (Godspeed keeps only the chat's current config; needs the model and effort recorded per turn) |
| 2026-11-02 | Approval cards close when Claude withdraws the request, e.g. a PermissionRequest hook answered it (`41588d4520`) | PR #101 |
| 2026-11-02 | Managed policy file for organization-wide configuration (`d897d3f3f0`) | queued (T3-GAPS row; Theo hyped it) |
| 2026-11-02 | Turn diffs keep the agent's files when git's `diff.relative` is on (`f2527c2c00`) | queued (`diff_sync.rs` runs `git diff` without `-c diff.relative=false`) |
| 2026-11-02 | Show why Codex hooks stopped a turn (`9b7208832e`) | queued (Codex normalizer has no hook stop reason) |
| 2026-11-02 | Tag threads and hide tagged ones while screen recording (`30654b3e91`) | skipped (niche; Godspeed has no tags) |
| 2026-11-02 | Usage totals filtered by provider and model (`e6e2ab05cc`); usage pricing fixes (`a51164c52b`, `b92c8f4739`) | skipped (usage and cost page is out of scope) |
| 2026-11-02 | ~170 other commits: mobile, Electron, web perf, Antigravity/OpenCode/Cursor, GitLab/Forgejo/Azure, PR list polish, settings search, preview browser, CLI startup, completion sounds, branch search Enter, login-shell probe force-stop (Godspeed's `shell_env.rs` already kills on timeout) | skipped (internal/minor) |
| 2026-10-31 | Claude accounts show the new plan names: Max 5x is Max, Max 20x is Ultra (`bf270e74e4`) | PR #84 |
| 2026-10-31 | The context meter marks where Claude actually auto-compacts (window minus 33k) and fills against the limit (`159a914d6b`, `961026c6c9`) | queued (Godspeed's meter has no auto-compact mark; needs the threshold from the Claude driver) |
| 2026-10-31 | Pin favourite projects and archive old ones (`ffaa1dba76`) | queued (Godspeed pins chats within a project, not projects) |
| 2026-10-31 | Commands that exit 0 no longer show as failed (`469afd8b53`); cancelled ACP tool calls stop showing as running (`076aacca16`); Claude NotebookEdit names the notebook (`3a9640c3eb`) | queued (check our command and ACP tool rows for the same cases) |
| 2026-10-31 | Pick the model and its effort from one control (`c96c1b69f5`); picker Show more row (`2359643cff`); hide Ultrathink from Claude effort (`85bd3f2a2a`) | skipped (Godspeed's compact picker already shows model, effort and fast traits together) |
| 2026-10-31 | Side chats beside the main thread (`50c1c5dc53`) | skipped (Godspeed has side chats) |
| 2026-10-31 | Claude MCP elicitations on the approval card (`ff55c19baa`) | skipped (Godspeed already answers Claude elicitations from an input card: `answer_elicitation`) |
| 2026-10-31 | Message bubble shapes for media, files, pasted text and stacked bursts (`b8397e5caf`, `1da41f9499`, `e57ae5a0bf`, `f012fa210d`, `d6d2433609`); GitHub star prompt (`d92c437baa`) | skipped (T3's web look) |
| 2026-10-31 | ~370 other commits: Pi/Codex/OpenCode/Antigravity/Cursor fixes, Markdown and timeline perf, Bitbucket/GitLab/Forgejo/Azure fixes, SSH, preview browser, usage pricing, mobile, CI and release | skipped (internal/minor) |
| 2026-10-30 | The thread details card shows 5-hour, weekly and context limits (`310c128552`, `d7935f135f`) | PR #68 |
| 2026-10-30 | Stop always completes, and an agent that ignores it can be force stopped (`6b1245cced`, `36d4d711b7`, `6d12bb1e9f`) | queued (check Stop on a Claude/Codex run that ignores the interrupt; Godspeed has no force-stop) |
| 2026-10-30 | See and stop the dev servers a thread started (`a27ec88bfa`) | queued (with the T3-GAPS process-list row) |
| 2026-10-30 | Claude command approvals show the command, not Claude's description (`5eebf77b37`); Open diff shows Claude edits as a diff (`eb565e13ab`, `441a4ebd65`) | queued (check the Bash approval card and edit tool rows) |
| 2026-10-30 | Turn a No project thread into a project (`58e60bf5e8`) | queued (no move-to-project action in `crates/ui`) |
| 2026-10-30 | Review local commits in the Diff pane (`5ef56853ef`); PR diff hide-tests filter (`a5448f4c50`); shift-click marks PR files viewed (`ff424802ed`) | queued (see T3-GAPS diff and PR rows) |
| 2026-10-30 | Compaction row reads "Compacting for 12s" (`3ef1610079`) | queued (check the Claude compaction row's wording) |
| 2026-10-30 | Parallel worktree launches no longer fail on the `.git/config` lock (`3b22620a5c`) | skipped (Godspeed already serializes creation and its config marks per repository: `Repos::worktree_lock`) |
| 2026-10-30 | Fleet switch between Stable and Nightly (`f2943ee90e`); release notes in the update popover (`b5fc7bedfe`) | skipped (needs a second release feed; T3-GAPS "Update track" and "Release notes" rows cover it) |
| 2026-10-30 | Linked environments, @-mention a machine, remote delegate wake-back (`4005759adf`…`5e9d56416f`, `4ab7084aa7`, `0affd28db2`, `96a330c957`) | skipped (T3's peer links; Godspeed delegates across devices with `create_chat` `device`; wake-back is the existing T3-GAPS row) |
| 2026-10-30 | Simlock simulator leasing and EAS sessions (`be6ff17f51`, `be7d86fa66`, `812c0a71c7`, `d07c0a7c7b`) | skipped (Godspeed has no device panel yet; T3-GAPS Devices row) |
| 2026-10-30 | Provider fallback when out of usage (`861a51a6c4`); 1Password secret providers (`7a4f5b6188`, `97e35bcf23`, `ee81ea4ce8`) | skipped (account fallback out of scope; secrets are a Labs flag in T3) |
| 2026-10-30 | Boring sidebar folders (`4e4d4ba395`, `001d16e969`, `80fcb7f58f`, `5211acfe95`); multi-project filter (`c38b265adc`); custom snooze options (`93a9e079b1`, `c3858bf1f7`); F6 focus cycle (`2525252c96`); back/forward swipe (`476590d0ad`) | skipped (Godspeed has a project filter, snooze presets and back/forward; F6 is the existing T3-GAPS row) |
| 2026-10-30 | ~300 other commits: streaming and timeline perf, server query/startup perf, React effect removal, mobile/Android, GitCafe/GitLab/Forgejo, guest links, Antigravity/Cursor/OpenCode/Copilot fixes, `t3 service protect`, Electron bump, credential redaction, CI and release fixes | skipped (internal/minor) |
| 2026-10-27 | A thread whose worktree was deleted recovers on the next message (`0604547a3a`) | PR #41 |
| 2026-10-27 | Markdown previews hide a leading YAML frontmatter block (`f81c4cd79f`) | PR #105 |
| 2026-10-27 | ACP session notices show as notices, not reply text (`323d9611ff`) | queued (`acp/normalize.rs` drops `notice` updates; needs a notice event and row) |
| 2026-10-27 | Steer works while a compaction runs (`ad068d7c93`) | queued (check steering during a Claude /compact) |
| 2026-10-27 | Stopped runs read as muted, not errors (`f3b058cd6a`) | skipped (T3 web row styling; Godspeed run receipts already show "Stopped" in the normal tone) |
| 2026-10-27 | Claude MCP registration timeouts keep the native session (`fe867b86c8`) | skipped (T3 error tagging; see the 2026-10-26 MCP retry row) |
| 2026-10-27 | T3 MCP tool schemas cut by a third, 18 tools merged (`ed44f251d8`, `bc813670d9`) | skipped (T3's own orchestrator tools) |
| 2026-10-27 | Thread state at the end of the timeline (`bd3287b640`); spoken model labels (`56695ae3ec`); new-model badges expire (`0790e3891b`); Cmd+W closes sidebar tabs (`a86c05f977`) | skipped (T3's web look and model catalog) |
| 2026-10-27 | Warn before a second Claude/Codex account (`560ddb14d9`); Vercel fx provider (`6df241d23a`); inline charts prompt (`d2c440312e`, `c294d63b21`); PDF search (`becf853def`) | skipped (account fallback out of scope; T3 providers and viewers; Godspeed has `show_visual`) |
| 2026-10-27 | ~120 other commits: React effect removal, mobile/Android, PR screens, evals, telemetry, cloudflared pin, settings pages, CI | skipped (internal/minor) |
| 2026-10-26 | Forked threads get titles from the history they inherit (`a6aca345d5`) | PR #34 |
| 2026-10-26 | Terminal drag selection scrolls faster the farther past the edge (`313ca2715f`) | queued (`selection_scroll_lines` in `terminal/panel.rs` tops out at 3 lines inside the grid edge) |
| 2026-10-26 | Resumed Claude turns retry a stalled MCP registration (`572cf74275`) | queued (check the Godspeed MCP tools after resuming a Claude chat) |
| 2026-10-26 | Parents hear when a delegated background run ends; running delegates tell the agent to end its turn (`0504c99205`, `557db6cb4e`) | queued (check a side chat finishing while its parent is parked) |
| 2026-10-26 | The branch picker refreshes the current branch when it opens (`5b35402623`) | queued (check the picker after `git switch` in a terminal) |
| 2026-10-26 | PDF attachments go to Claude as document blocks (`532023a241`); document text extraction for agents (`888a3d47d3`) | skipped (Claude reads attached PDF paths with its Read tool; inlining needs a session-wide 100-page budget) |
| 2026-10-26 | SVG attachments (`efea68679f`); audio playback and office/archive/sqlite/notebook file previews (`34e9c56b9b`, `d69810a97a`, `73afb57097`, `9d17a02782`, `34ead566d4`) | skipped (web viewer; Godspeed sends other files as path refs) |
| 2026-10-26 | Background compactions no longer flip threads to Working (`b6c326d12f`) | skipped (Godspeed has no idle compaction yet) |
| 2026-10-26 | New design on by default, Settings and Usage as modals (`3816296021`, `f40c7c6435`, `c3888da8b4`, `3faeb9e6f9`) | skipped (T3's web look; Godspeed keeps its own UI) |
| 2026-10-26 | Goals stop the running turn (`cc0b86ddf1`); T3 agent instruction cuts (`5f64c5eb29`, `3ed0688c10`) | skipped (T3's goals and orchestrator prompts) |
| 2026-10-26 | ~200 other commits: lint rules, React effect removal, mobile/Duo, task cache, observability, thread-open payloads, queued-edit fixes, crash screens, usage banner, CI | skipped (internal/minor) |
| 2026-10-25 | Worktree setup waits for the shell before typing, so a startup prompt cannot eat the command (`5d5b6e025c`) | PR #31 |
| 2026-10-25 | ACP terminal commands that ignore SIGTERM are force-killed (`c4fa4629eb`) | skipped (Godspeed's ACP client offers no terminal capability) |
| 2026-10-25 | ACP idle agent errors fail their turns (`5a969c17e7`) | queued (check an ACP agent that errors between turns) |
| 2026-10-25 | Codex pending requests are bounded after app-server stdout closes (`7769d709ce`) | queued (check a Codex crash mid-request ends the turn) |
| 2026-10-25 | Working holds only background work the agent waits on (`91ea0e18eb`) | queued (with the Agents-pill row) |
| 2026-10-25 | `ENABLE_TOOL_SEARCH=auto` no longer costs 10x cache writes (`24c80f34a1`) | skipped (only when a user sets auto; Godspeed adds few MCP tools) |
| 2026-10-25 | Command palette search finds options inside submenus (`e9d61252f6`) | skipped (Godspeed's palette has no submenus) |
| 2026-10-25 | Follow-ups steer the running turn by default (`b808f7fc6d`) | skipped (default send behaviour is the owner's call) |
| 2026-10-25 | Compactions T3 starts read as one quiet working row (`0345e852ed`) | skipped (Godspeed has no idle compaction yet; see the 2026-10-20 row) |
| 2026-10-25 | Share a thread with a guest who watches live (`fb76594d7b`) | skipped (T3 Connect relay, out of scope) |
| 2026-10-25 | Agents' shell-created PRs get linked (`dca46e2b24`); PR-watch, delegated-review and thread-tool fixes (`2da177c2a6`, `909e4c9482`, `003b64dfa5`, `a96cf0818e`, `e641761e2a`, `639dc20e43`, `3eb836664e`) | skipped (T3's forge watch and orchestrator tools) |
| 2026-10-25 | Thread-open and cold-connect payload cuts (`553203c57b`, `e19fe0837b`, `80455376f0`, `67c3afbd58`, `e57c093cdd`) | skipped (T3 projection store and wire format) |
| 2026-10-25 | ~70 other commits: mobile/Duo, Shiki to @pierre/highlights, screen readers, GitCafe, LAN devices, request_secret, Cursor/Grok/Antigravity fixes, analytics, comment trims, CI | skipped (internal/minor) |
| 2026-10-24 | Stop stops a thread's subagents again (`fbc6a08159`) | queued (check Stop while a Claude background subagent runs, with the steering rows) |
| 2026-10-24 | Interrupts an agent started no longer read "by user" (`7d87be3596`) | queued (check a chat interrupted through `interrupt_chat`) |
| 2026-10-24 | A fork's first /compact compacts its inherited history (`5b55036f8c`) | queued (check /compact right after a fork) |
| 2026-10-24 | Pasted images show their upload tile instantly (`4dcc244fe1`) | queued (check pasting a large screenshot into the composer) |
| 2026-10-24 | An instructed /compact no longer runs a bare compaction first (`16aaf5ba7d`) | skipped (Godspeed has no compact-before-send yet, PARITY-T3 §4) |
| 2026-10-24 | Cmd+K finds the right thread first, with indexed message search (`bb7783e295`) | skipped (`shell/thread_search.rs` already ranks message hits) |
| 2026-10-24 | Deleted threads' worktrees are cleaned up with their subagents (`171f8d880f`) | skipped (T3's subagent worktree model) |
| 2026-10-24 | Faster large terminal clipboard sequences (`9f660d3845`); streaming coalescing and allocation perf (`27e0c684c5`, `f7f02d779e`, `7de9535a6c`) | skipped (T3 history sanitizer and web runtime internals) |
| 2026-10-24 | Screen readers hear thread state changes (`eb1510d249`); readable blockquotes (`1df9c32943`) | skipped (web-only) |
| 2026-10-24 | ~55 other commits: forge refactors, PR list filters, Bitbucket, mobile/Duo, desktop quit and preview, usage, observability, relay, CI | skipped (internal/minor) |
| 2026-10-23 | Thread title instructions in settings (`51273020db`) | PR #27 |
| 2026-10-23 | Messages from other agents fold into one-line rows (`f054d1b801`) | queued (`agent_message_display` in `transcript.rs` keeps the full bubble) |
| 2026-10-23 | Claude approval feedback reaches the subagent that asked (`b7e802bdec`) | queued (check a decline-with-message on a subagent approval) |
| 2026-10-23 | agent-browser and Chrome no longer outlive the agent that started them (`1aa7179670`) | queued (with the helper-processes row) |
| 2026-10-23 | New threads no longer hang when a project's machine is offline (`56c365cc29`) | queued (check a new chat in an offline device's project) |
| 2026-10-23 | The sidebar follows the active thread after back/forward (`044f07257c`) | queued (check `NavigateBack` reveals the row) |
| 2026-10-23 | Cmd+K search hides subagents and favors recent whole-word matches (`4812dcad02`) | skipped (`shell/thread_search.rs` already scores word starts and breaks ties by recency) |
| 2026-10-23 | Cmd+B toggles the sidebar unless text is selected (`7d6b5bec87`) | skipped (the composer has no bold; `mod-b` always toggles) |
| 2026-10-23 | ~53 other commits: GitCafe/Forgejo PR watches, managed Codex auth, mobile, SQLite contention, usage, toasts, test cleanup, CI | skipped (internal/minor) |
| 2026-10-22 | Clones retry over HTTPS when the SSH key is refused (`a49d18cf3b`) | PR #29 |
| 2026-10-22 | The background service picks up JAVA_HOME from the login shell (`a7c22f12b7`) | queued (`shell_env.rs` hydrates PATH only) |
| 2026-10-22 | Pushes the remote refuses say why (`fb7f08782b`) | queued (check the push error text in `git_actions.rs`) |
| 2026-10-22 | Codex multi-file patches keep every path (`aacd1ee337`) | queued (check Codex file changes with several paths) |
| 2026-10-22 | A Claude agent stops when the server that started it dies (`5ffe045931`) | queued (with the helper-processes row) |
| 2026-10-22 | Idle compaction gets a global default and per-instance overrides (`d13fc84670`, `43879d9702`) | queued (with the idle-compaction row) |
| 2026-10-22 | Status refreshes skip expensive diff minimization (`370b9ae793`) | queued (check `diff_sync.rs` refresh cost) |
| 2026-10-22 | Mentions like `posts.$postId.tsx` or `[id].tsx` stay chips (`5c3721e20a`); typing a price no longer opens the skill menu (`1ee0241730`) | queued (check composer mention and `$` parsing) |
| 2026-10-22 | `../` links outside the workspace open as host files; folder links with a trailing slash resolve (`edce5f0e53`, `6de7da548d`) | queued (check transcript link resolution) |
| 2026-10-22 | Generated merge messages drop Claude Code's claude.com footer; commit prompts don't repeat CLAUDE.md (`b5a226e49c`, `1d9060b9af`) | queued (check generated commit messages) |
| 2026-10-22 | Approvals in full access say why Claude asked (`e749245387`) | skipped (the approval card already shows `decision_reason` and `blocked_path`) |
| 2026-10-22 | ~115 other commits: web refactors and render perf, iPhone Duo/mobile, GitLab/GitCafe/Forgejo/Azure, T3 Connect, OpenCode/Pi/Cursor/Antigravity fixes, MCP thread tooling, webhooks, telemetry, RTL text | skipped (internal/minor) |
| 2026-10-21 | git skips the macOS xcrun shim (`efdda5e521`) | PR #22 |
| 2026-10-21 | A stalled clone says "Stalled" instead of a frozen speed (`8fe4206dec`) | queued (`project_transfer.rs` clone progress has no stall timer) |
| 2026-10-21 | Composer stays usable during approvals; sending declines and redirects (`a93b03c8a5`) | queued (check the composer while an approval is pending) |
| 2026-10-21 | Stop on a stuck delegate always clears it (`6a6c84f990`, `163bdeaa11`) | queued (check Stop on a delegated chat that hangs) |
| 2026-10-21 | Steers split a finished turn's work instead of stacking under it (`a8bb769d65`) | queued (check transcript grouping after a steer) |
| 2026-10-21 | Selected held messages send when a thread is stopped (`96f09c6558`); idle orphaned follow-ups can be cancelled (`849b3f8948`) | queued (with the held-queue rows) |
| 2026-10-21 | Mermaid diagrams render natively (`fcb20e49aa`) | skipped (Godspeed already renders Mermaid, `markdown/mermaid.rs`) |
| 2026-10-21 | `t3 thread` CLI starts, messages and reads threads (`955b4cc801`) | skipped (Godspeed's MCP tools cover it) |
| 2026-10-21 | ~140 other commits: web refactors and test pruning, mobile, release/CI, scheduled-task webhooks, thread chips, Limits bars, storage cleanup | skipped (internal/minor) |
| 2026-10-20 | Add a project to another machine from Run on, .env files included (`effb4337`); it takes you there, no toasts (`54346a61`) | ported ("Add to <device>…" in the device picker and project menu; engine clone + ignored-file relay) |
| 2026-10-20 | Login-shell environment probes no longer take over the launching terminal (`7f63b10275`) | PR #19 |
| 2026-10-20 | Idle Claude threads compact before the prompt cache expires, beta (`5d3875d703`) | queued (larger; pairs with the compact-on-return gap in PARITY-T3 §4) |
| 2026-10-20 | Context meter marks the configured auto-compact threshold (`15c927899d`) | queued |
| 2026-10-20 | A message promoted into a stopping run stays queued (`10f7db7e38`) | queued (with the held-queue rows) |
| 2026-10-20 | Terminal history replay resets the modes a dead shell left on (`1125b40995`) | queued (check mouse/alt-screen after a shell dies, then reattach) |
| 2026-10-20 | Powerline separators render flush to cell edges (`3982f20ce4`) | queued (Godspeed draws them with the font; check by eye) |
| 2026-10-20 | Completions in threads you haven't opened are marked unread (`818c71d67d`) | queued (Godspeed has no unread state yet, PARITY-T3 §6) |
| 2026-10-20 | Running banner shows the full command when truncated (`060ac670a9`) | queued |
| 2026-10-20 | Composer continues and renumbers Markdown numbered lists (`d407f5443b`, `bac96aa3b2`) | queued (check the composer's list handling) |
| 2026-10-20 | PR +/- split into code, tests and docs (`92a6f6d731`, `962428df10`) | queued |
| 2026-10-20 | Helper processes no longer outlive the backend (`e85539ab59`) | queued (check engine shutdown leaves no agent children) |
| 2026-10-20 | Synchronized terminal updates paint atomically (`26338ea544`) | skipped (alacritty_terminal 0.26 already buffers DEC 2026) |
| 2026-10-20 | Claude shows automatic compaction while it runs (`fc21184afb`) | skipped (Godspeed handles `status: compacting` and notes the result) |
| 2026-10-20 | Nushell environments hydrate (`2fcefc9abf`); bounded slow terminal output (`3284143b45`) | skipped (Godspeed already has both) |
| 2026-10-20 | Idle terminals stop scanning the process table (`d1cac663a7`) | skipped (Godspeed never scans it) |
| 2026-10-20 | ~600 other commits: mobile, desktop/Electron, T3 Connect, EAS/device hosts, usage page, rewind/edit-from-here, provider-specific (OpenCode, Pi, Cursor, Grok, Antigravity, Muse) and React fixes, reverts | skipped (internal/minor or out of scope) |
| 2026-10-19 | Threads finishing together play one completion sound (`c1f9d20263`) | PR #9 |
| 2026-10-19 | Terminals no longer inherit the launching tmux/screen/Zellij session (`88d104a35f`) | PR #23 |
| 2026-10-19 | A message you send resumes a held queue; queued messages land after a resume (`62d98096ca`, `529d8063cc`) | queued (Godspeed has no held-queue state yet, see PARITY-T3 §4) |
| 2026-10-19 | A steered send no longer leaves a subagent task running (`afc12ab70a`) | queued (same as the `0b68a4a9c3` row) |
| 2026-10-19 | Failed attachment uploads no longer block sending (`073734c1e9`) | queued (check a failed attachment in the composer) |
| 2026-10-19 | Up-arrow recall skips automation and agent messages (`5569a42bff`) | skipped (Godspeed has no up-arrow prompt recall yet) |
| 2026-10-19 | Paths such as `/tmp/build.sh` no longer open the slash menu (`deb5b3941d`) | skipped (`invocation_token` in `composer.rs` already rejects them) |
| 2026-10-19 | A full Claude context window no longer shows as a usage limit (`fb9af9e57d`) | skipped (`harness/src/limits.rs` and `claude/normalize.rs` already handle it) |
| 2026-10-19 | fish no longer stalls 10s on startup (`45ad47df22`) | skipped (the terminal emulator answers DA1 itself) |
| 2026-10-19 | A failed run shows Failed, not Completed (`25dff68e01`) | skipped (rows already show Failed) |
| 2026-10-19 | Find, terminal output, file tree and code block render perf (`f3bb914efb`, `c6dfda8e56`, `1ea378c6f4`, `f36dadb782`, `219b3c2820`) | skipped (web renderer specifics) |
| 2026-10-19 | Provider fixes for Cursor, OpenCode, Grok, Antigravity, Muse, ACP and Codex (~25 commits) | skipped (minor; Godspeed drivers differ) |
| 2026-10-19 | Forge/PR watch, preview browser, devices, SSH, Tailscale, telemetry, mobile, Windows, web styling (~290 commits) | skipped (internal/minor) |
| 2026-10-18 | Step reasoning effort from the keyboard (`2993dfc069`) | PR #6 |
| 2026-10-18 | Model picker search lists newest models first (`ede3f2d6ba`) | queued |
| 2026-10-18 | Steering no longer ends running subagents (`0b68a4a9c3`) | queued (check Claude steer while a background subagent runs) |
| 2026-10-18 | Follow-ups sent while a thread compacts are queued (`a54a44c669`) | queued |
| 2026-10-18 | Command output streams live while it runs (`a5d97921f6`) | queued |
| 2026-10-18 | Agents pill counts background agents from earlier turns (`b7e376e96e`) | queued |
| 2026-10-18 | A slow but healthy Codex no longer shows as Unavailable (`cfafb4bb54`) | queued (check probe timeout) |
| 2026-10-18 | A snoozed thread wakes in the open chat view (`07cb902866`) | queued (check open-chat wake) |
| 2026-10-18 | Fail runs whose provider stream ends without a terminal (`e77a48e81a`) | skipped (unexpected exits already end the turn with a crash message, `harness/src/lib.rs`) |
| 2026-10-18 | One malformed ACP session update no longer ends the session (`559c4b1f21`) | skipped (`acp/normalize.rs` maps updates leniently from JSON values) |
| 2026-10-18 | Text generation no longer falls back to the flagship model (`45b5993a52`) | skipped (titles already use the cheapest model) |
| 2026-10-18 | PR links: open-on-GitHub setting, middle-click, drag into composer (`cd34df59a1`, `00cdceb196`, `b67ac65b74`, `8f026485df`) | skipped (minor) |
| 2026-10-18 | Subagent worktree, restart-wake and tool fixes (`e733a40295`, `fa1184d29e`, `4e85a93b20`, `1550058056`, `11ce406d2c`, `7111501be3`, `edc703b60a`) | skipped (T3's subagent worktree and workflow model) |
| 2026-10-18 | `t3 doctor` database reclaim and history compaction (`5752253818`, `2b6611ca01`, `65d390fc52`, `13aa882c22`, `eb1d80c667`) | skipped (T3 SQLite store) |
| 2026-10-18 | React Compiler and re-render work, web refactors, mobile design system, Windows, CI, relay/pairing, release (~490 commits) | skipped (internal/minor) |
