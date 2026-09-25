#!/usr/bin/env bash
# codex-zj-hook.sh — Codex CLI hook → claude-tab-status plugin spool
# Forwards Codex hook events to the claude-tab-status Zellij plugin.
#
# Codex CLI hook payload uses the same field names as Claude Code
# (hook_event_name, session_id, tool_name), so the reshape is identical.
# Codex emits: PreToolUse, PostToolUse, UserPromptSubmit, Stop,
# SessionStart, PermissionRequest. There is no SessionEnd or SubagentStop —
# use codex-wrapper.sh to synthesise a SessionEnd on process exit.

[ -z "$ZELLIJ_SESSION_NAME" ] && exit 0
[ -z "$ZELLIJ_PANE_ID" ] && exit 0

INPUT=$(cat 2>/dev/null) || exit 0
[ -z "$INPUT" ] && exit 0

PAYLOAD=$(echo "$INPUT" | jq -c --arg pid "$ZELLIJ_PANE_ID" --arg zsession "$ZELLIJ_SESSION_NAME" '
  select(.hook_event_name != null and .hook_event_name != "") |
  {
    pane_id: ($pid | tonumber),
    session_id: .session_id,
    hook_event: .hook_event_name,
    tool_name: .tool_name,
    agent_kind: "codex",
    zellij_session_name: $zsession,
    cwd: .cwd
  }
' 2>/dev/null) || exit 0
[ -z "$PAYLOAD" ] && exit 0

# Append to the spool the status plugin drains every second. No zellij CLI
# call here: each one makes the server re-broadcast the full tab/pane state
# to every plugin (one zjstatus per tab), which is what made Zellij lag.
SPOOL_DIR=/tmp/claude-tab-status/spool
STEM=$(printf '%s' "$ZELLIJ_SESSION_NAME" | tr -cd 'A-Za-z0-9_-')
SPOOL="$SPOOL_DIR/${STEM:-default}.jsonl"
mkdir -p "$SPOOL_DIR" 2>/dev/null || exit 0
# ponytail: a spool nobody drains is dropped at 1 MB instead of growing forever.
[ "$(stat -f %z "$SPOOL" 2>/dev/null || echo 0)" -gt 1048576 ] && : > "$SPOOL"
# One write() per event so concurrent hooks never interleave lines.
perl -e 'open(my $f, ">>", $ARGV[0]) or exit 0; syswrite($f, "$ARGV[1]\n")' "$SPOOL" "$PAYLOAD"
exit 0
