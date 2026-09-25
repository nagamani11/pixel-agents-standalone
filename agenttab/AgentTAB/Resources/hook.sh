#!/bin/sh
# AgentTAB hook — forwards the hook payload to AgentTAB's local socket.
[ -t 0 ] && exit 0
INPUT=$(cat 2>/dev/null) || exit 0
PAYLOAD=$(printf '%s' "$INPUT" | jq -c \
  --arg pid "${ZELLIJ_PANE_ID:-}" \
  --arg term "${TERM_PROGRAM:-unknown}" \
  '
  select(.hook_event_name) | {
    pane_id:    (if $pid == "" then null else ($pid | tonumber) end),
    session_id: .session_id,
    hook_event: .hook_event_name,
    tool_name:  .tool_name,
    agent_id: .agent_id,
    background_tasks: .background_tasks,
    term_program: $term
  }' 2>/dev/null) || exit 0
[ -z "$PAYLOAD" ] && exit 0

printf '%s' "$PAYLOAD" | nc -U "$HOME/Library/Application Support/AgentTAB/hook.sock" -w 1 \
  >/dev/null 2>&1

# No zellij pipe here: claude-zj-hook.sh feeds the Zellij plugin. Every
# zellij CLI call makes the server re-broadcast full tab/pane state to every
# plugin, and nothing listens on the old "claude-tab-status" pipe name.
exit 0
