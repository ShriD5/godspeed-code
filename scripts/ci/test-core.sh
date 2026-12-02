#!/usr/bin/env bash
# The Linux Rust tests that used to run as separate `cargo test` invocations in
# session-sync-regressions, cursor-compatibility and preview-tests, as ONE
# build and ONE nextest run (separate invocations recompiled the same
# dependency graph with different feature sets).
#
# Same coverage as the old invocations:
#   zeron-harness  every test binary (cursor-compatibility ran `-p zeron-harness`
#                  plus `--test pi_rpc` with native-fixture; native-fixture only
#                  adds the pi_rpc fixture binaries, so it is on for the whole build)
#   zeron-preview  every test binary (preview-tests)
#   zeron-doc      lib + persistence and memory regressions + attachments_roundtrip
#   zeron-sync, zeron-update   lib only (session-sync-regressions)
#   zeron-remote   lib ("Run on a server": ssh/tailscale parsing, remote scripts)
#   zeron-rpc, zeron-mcp   lib (IPC authentication, the MCP tools' own checks)
#   zeron-engine   lib + the integration tests named below. Engine has many other
#                  integration binaries (live agents etc.) that no workflow ran, so
#                  they are listed instead of globbed to avoid compiling them.
# local_first runs for its headless IPC tests; its release-checker test waits on a
# 2 s timer that a loaded runner misses, so it stays out of this run.
# nextest does not run doctests; these crates have none (their doc comments
# contain no Rust code blocks).
# Extra arguments are passed to nextest (the nightly job adds `--release`).
set -euo pipefail
cd "$(dirname "$0")/../.."

tests=()
for f in crates/harness/tests/*.rs crates/preview/tests/*.rs crates/doc/tests/*.rs; do
  tests+=(--test "$(basename "$f" .rs)")
done
for t in session_publication restart_resume side_chats codex_subagents claude_subagents local_profiles message_queue pi_resume always_on_agents local_first agent_limits; do
  tests+=(--test "$t")
done

exec cargo nextest run --config-file scripts/ci/nextest.toml --locked --no-fail-fast \
  -p zeron-harness -p zeron-engine -p zeron-sync -p zeron-update -p zeron-remote -p zeron-doc -p zeron-preview \
  -p zeron-rpc -p zeron-mcp \
  --features zeron-harness/native-fixture \
  --lib --bins "${tests[@]}" \
  -E 'not (binary(local_first) & test(local_runtime_checks_public_releases_without_starting_edge_links))' \
  "$@"
