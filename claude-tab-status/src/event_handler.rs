use crate::state::{unix_now, Activity, HookPayload, PluginState, SessionInfo};
use crate::status_writer;
use crate::tab_manager;
use std::collections::BTreeMap;
use zellij_tile::prelude::focus_terminal_pane;
use zellij_tile::prelude::run_command;

const SPOOL_CONTEXT: &str = "agenttab-hook-spool";

/// Hooks append events to a spool file instead of running `zellij pipe`:
/// every zellij CLI connection makes the server re-broadcast the full tab and
/// pane state to every plugin (one zjstatus per tab), which saturated the
/// plugin threads. `run_command` opens no client, so polling is cheap.
pub fn request_spool_poll(state: &mut PluginState) {
    if state.spool_poll_in_flight || state.zellij_session_name.is_empty() {
        return;
    }
    state.spool_poll_in_flight = true;
    let path = format!(
        "/tmp/claude-tab-status/spool/{}.jsonl",
        status_writer::session_file_stem(state)
    );
    let mut context = BTreeMap::new();
    context.insert("kind".into(), SPOOL_CONTEXT.into());
    // Take the spool by renaming it; the short sleep lets a hook that opened
    // the file just before the rename finish its single-write append.
    run_command(
        &[
            "/bin/sh",
            "-c",
            r#"t="$1.take"; [ -e "$t" ] || { [ -s "$1" ] && mv "$1" "$t"; } || exit 0; sleep 0.05; cat "$t" && rm -f "$t""#,
            "sh",
            &path,
        ],
        context,
    );
}

pub fn is_spool_result(context: &BTreeMap<String, String>) -> bool {
    context.get("kind").map(String::as_str) == Some(SPOOL_CONTEXT)
}

pub fn apply_spool_result(state: &mut PluginState, stdout: &[u8]) {
    state.spool_poll_in_flight = false;
    for line in String::from_utf8_lossy(stdout).lines() {
        if let Ok(payload) = serde_json::from_str::<HookPayload>(line) {
            handle_hook_event(state, payload);
        }
    }
}

fn next_run_id(
    state: &mut PluginState,
    pane_id: u32,
    session_id: Option<&str>,
    now: u64,
) -> String {
    state.run_seq = state.run_seq.saturating_add(1);
    format!(
        "{}:{}:{}:{}",
        session_id.unwrap_or(""),
        pane_id,
        now,
        state.run_seq
    )
}

pub fn handle_hook_event(state: &mut PluginState, payload: HookPayload) {
    // The session name comes from Zellij itself (ModeUpdate / session list),
    // never from payloads: a payload naming another session made this
    // plugin overwrite that session's status file.
    let event = payload.hook_event.as_str();

    // Restore only absent panes: a fresh hook arriving during hot reload wins
    // over the saved snapshot, and existing run IDs/timestamps stay intact.
    if event == "Restore" {
        if let Some(session) = payload.restore {
            if session.pane_id == payload.pane_id && !state.sessions.contains_key(&payload.pane_id) {
                state.sessions.insert(payload.pane_id, session);
                tab_manager::rebuild_pane_map(state);
                tab_manager::update_all_tab_indicators(state);
                status_writer::write_status_file(state);
            }
        }
        return;
    }

    // Focus → switch the current client to the tracked terminal pane. This is
    // driven by clicking a row in the Hammerspoon widget and must not mutate
    // status state.
    if event == "Focus" {
        focus_terminal_pane(payload.pane_id, false, false);
        return;
    }

    // Dismiss → remove session + block this pane_id from re-creation.
    // Sent by the overlay's long-press handler. Distinct from SessionEnd so
    // legitimate session restarts within the same pane still work.
    if event == "Dismiss" {
        let tab_to_update = state.pane_to_tab.get(&payload.pane_id).copied();
        state.sessions.remove(&payload.pane_id);
        state.dismissed_until.insert(
            payload.pane_id,
            unix_now() + crate::state::DISMISS_BLOCK_SECS,
        );
        if let Some(tab) = tab_to_update {
            tab_manager::update_tab_indicator(state, tab);
        }
        status_writer::write_status_file(state);
        return;
    }

    if event == "ManualInterrupt" {
        let now = unix_now();
        let payload_run_id = payload.run_id.as_deref().unwrap_or("");
        let mut changed = false;

        if let Some(session) = state.sessions.get_mut(&payload.pane_id) {
            if payload_run_id.is_empty() || payload_run_id == session.run_id {
                if session.activity != Activity::Done {
                    session.activity = Activity::Done;
                    changed = true;
                }
                session.last_event_ts = now;
                session.parent_stopped = true;
                session.active_subagents.clear();
            }
        }

        if changed {
            if let Some(&tab) = state.pane_to_tab.get(&payload.pane_id) {
                tab_manager::update_tab_indicator(state, tab);
            }
            status_writer::write_status_file(state);
        }
        return;
    }

    // Drop any other hook event for a pane_id currently blocked.
    if let Some(&until) = state.dismissed_until.get(&payload.pane_id) {
        if unix_now() < until {
            return;
        }
    }

    // SessionEnd → remove session from the status overlay.
    if event == "SessionEnd" {
        let tab_to_update = state.pane_to_tab.get(&payload.pane_id).copied();
        state.sessions.remove(&payload.pane_id);
        if let Some(tab) = tab_to_update {
            tab_manager::update_tab_indicator(state, tab);
        }
        status_writer::write_status_file(state);
        return;
    }

    let mut activity = match event {
        "SessionStart" => Activity::Init,
        "UserPromptSubmit" => Activity::Thinking,
        "PreToolUse" => Activity::Tool(payload.tool_name.clone().unwrap_or_default()),
        "PostToolUse" | "PostToolUseFailure" => Activity::Thinking,
        "PermissionRequest" => Activity::Waiting,
        "Stop" => Activity::Done,
        "SubagentStop" => Activity::Done,
        _ => Activity::Idle,
    };

    let now = unix_now();
    let session_exists = state.sessions.contains_key(&payload.pane_id);
    let assigned_run_id = if event == "UserPromptSubmit" || !session_exists {
        Some(next_run_id(
            state,
            payload.pane_id,
            payload.session_id.as_deref(),
            now,
        ))
    } else {
        None
    };

    let session = state
        .sessions
        .entry(payload.pane_id)
        .or_insert_with(|| SessionInfo {
            session_id: payload.session_id.clone().unwrap_or_default(),
            run_id: assigned_run_id.clone().unwrap_or_default(),
            agent_kind: payload
                .agent_kind
                .clone()
                .unwrap_or_else(|| "unknown".into()),
            agent_title: None,
            pane_id: payload.pane_id,
            activity: Activity::Init,
            parent_stopped: false,
            active_subagents: Default::default(),
            last_event_ts: 0,
            last_tool_name: None,
            cwd: payload.cwd.clone(),
        });
    let previous_subagent_count = session.active_subagents.len();
    let parent_was_stopped = session.parent_stopped;
    if event == "SessionStart"
        || payload.session_id.as_ref().is_some_and(|sid| sid != &session.session_id)
    {
        session.active_subagents.clear();
        session.parent_stopped = false;
    }
    if let Some(id) = &payload.agent_id {
        match event {
            "SubagentStart" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => {
                session.active_subagents.insert(id.clone());
            }
            "SubagentStop" => { session.active_subagents.remove(id); }
            _ => {}
        }
    }
    if matches!(event, "Stop" | "SubagentStop") {
        if let Some(tasks) = &payload.background_tasks {
            session.active_subagents = tasks.iter()
                .filter(|task| task.is_active_subagent())
                .filter(|task| event != "SubagentStop" || Some(&task.id) != payload.agent_id.as_ref())
                .map(|task| task.id.clone()).collect();
        }
    }
    if event == "SubagentStart" || event == "SubagentStop" || payload.agent_id.is_some() {
        // A child finishing does not finish the parent; child tool gaps are
        // still active until that child's lifecycle ends.
        activity = if session.parent_stopped { Activity::Done } else { session.activity.clone() };
        if activity == Activity::Tool("Subagent".into()) && session.active_subagents.is_empty() {
            activity = Activity::Thinking;
        }
        if activity == Activity::Waiting && matches!(event, "PreToolUse" | "PostToolUse" | "PostToolUseFailure") {
            activity = Activity::Thinking;
        }
        if event == "PermissionRequest" { activity = Activity::Waiting; }
    } else {
        match event {
            "Stop" => session.parent_stopped = true,
            "SessionStart" | "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => {
                session.parent_stopped = false;
            }
            _ => {}
        }
    }
    if !session.active_subagents.is_empty() && matches!(activity, Activity::Done | Activity::Idle | Activity::Init) {
        activity = Activity::Tool("Subagent".into());
    }
    if let Some(agent_kind) = &payload.agent_kind {
        session.agent_kind = agent_kind.clone();
    }
    if let Some(run_id) = assigned_run_id {
        session.run_id = run_id;
    }
    // Keep cwd fresh — the hook sends it on every event, and an agent
    // can `cd` mid-session.
    if let Some(cwd) = &payload.cwd {
        if !cwd.is_empty() {
            session.cwd = Some(cwd.clone());
        }
    }

    // Track last tool name across transitions.
    match &activity {
        Activity::Tool(name) => session.last_tool_name = Some(name.clone()),
        Activity::Init => session.last_tool_name = None,
        _ => {} // Thinking/Done/Waiting/Idle preserve last_tool_name
    }
    // UserPromptSubmit → Thinking resets tool context (new turn).
    if event == "UserPromptSubmit" {
        session.last_tool_name = None;
    }

    let activity_changed = session.activity != activity;
    let subagents_changed = previous_subagent_count != session.active_subagents.len()
        || parent_was_stopped != session.parent_stopped;
    session.activity = activity;
    session.last_event_ts = now;
    if let Some(sid) = &payload.session_id {
        session.session_id = sid.clone();
    }

    // If pane_id is unknown, rebuild map — handles new panes that
    // sent a hook event before PaneUpdate arrived.
    if !state.pane_to_tab.contains_key(&payload.pane_id) {
        tab_manager::rebuild_pane_map(state);
    }

    if activity_changed {
        if let Some(&tab) = state.pane_to_tab.get(&payload.pane_id) {
            tab_manager::update_tab_indicator(state, tab);
        }
    }

    // Write status file on activity transitions (real-time updates).
    if activity_changed || subagents_changed {
        status_writer::write_status_file(state);
    }
}

/// Clear "Done" sessions on the given tab (called when user focuses a tab).
pub fn clear_done_on_tab(state: &mut PluginState, tab_index: usize) -> bool {
    let mut changed = false;
    for session in state.sessions.values_mut() {
        if session.activity == Activity::Done {
            if state.pane_to_tab.get(&session.pane_id) == Some(&tab_index) {
                session.activity = Activity::Idle;
                changed = true;
            }
        }
    }
    changed
}

/// Clean up stale sessions. Returns true if any state changed.
pub fn cleanup_stale_sessions(state: &mut PluginState) -> bool {
    let now = unix_now();
    let mut changed = false;

    for (_pane_id, session) in state.sessions.iter_mut() {
        let elapsed = now.saturating_sub(session.last_event_ts);
        if matches!(session.activity, Activity::Done) && elapsed >= crate::state::DONE_TIMEOUT {
            session.activity = Activity::Idle;
            changed = true;
        }
    }

    state.dismissed_until.retain(|_, until| now < *until);

    // A ghost is a session whose pane is gone from the manifest. Never judge
    // that before the first PaneUpdate.
    let live = match tab_manager::live_pane_ids(state) {
        Some(live) => live,
        None => return changed,
    };
    let ghost_ids: Vec<u32> = state
        .sessions
        .iter()
        .filter(|(pane_id, session)| {
            !live.contains(pane_id)
                && now.saturating_sub(session.last_event_ts) >= crate::state::GHOST_TIMEOUT
        })
        .map(|(pid, _)| *pid)
        .collect();

    for pid in ghost_ids {
        state.sessions.remove(&pid);
        changed = true;
    }

    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn send(state: &mut PluginState, event: &str, extra: serde_json::Value) {
        let mut payload = json!({"pane_id": 69, "session_id": "parent", "hook_event": event, "agent_kind": "claude"});
        payload.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        handle_hook_event(state, serde_json::from_value(payload).unwrap());
    }

    #[test]
    fn parent_stop_waits_for_all_background_children() {
        let mut state = PluginState::default();
        send(&mut state, "UserPromptSubmit", json!({}));
        send(&mut state, "Stop", json!({"background_tasks": [
            {"id": "a", "type": "subagent", "status": "running"},
            {"id": "b", "type": "subagent", "status": "running"}
        ]}));
        assert_eq!(state.sessions[&69].activity, Activity::Tool("Subagent".into()));
        send(&mut state, "SubagentStop", json!({"agent_id": "a", "background_tasks": [
            {"id": "b", "type": "subagent", "status": "running"}
        ]}));
        assert_eq!(state.sessions[&69].activity, Activity::Tool("Subagent".into()));
        send(&mut state, "SubagentStop", json!({"agent_id": "b", "background_tasks": []}));
        assert_eq!(state.sessions[&69].activity, Activity::Done);
    }

    #[test]
    fn child_stop_does_not_finish_a_working_parent() {
        let mut state = PluginState::default();
        send(&mut state, "UserPromptSubmit", json!({}));
        send(&mut state, "SubagentStart", json!({"agent_id": "a"}));
        send(&mut state, "PermissionRequest", json!({"agent_id": "a"}));
        assert_eq!(state.sessions[&69].activity, Activity::Waiting);
        send(&mut state, "PreToolUse", json!({"agent_id": "a", "tool_name": "Bash"}));
        assert_eq!(state.sessions[&69].activity, Activity::Thinking);
        send(&mut state, "SubagentStop", json!({"agent_id": "a", "background_tasks": []}));
        assert_eq!(state.sessions[&69].activity, Activity::Thinking);
    }

    #[test]
    fn legacy_hooks_track_child_lifetimes_idempotently() {
        let mut state = PluginState::default();
        send(&mut state, "UserPromptSubmit", json!({}));
        send(&mut state, "SubagentStart", json!({"agent_id": "a"}));
        send(&mut state, "SubagentStart", json!({"agent_id": "a"}));
        assert_eq!(state.sessions[&69].active_subagents.len(), 1);
        send(&mut state, "Stop", json!({}));
        send(&mut state, "PostToolUse", json!({"agent_id": "a", "tool_name": "Bash"}));
        assert_eq!(state.sessions[&69].activity, Activity::Tool("Subagent".into()));
        send(&mut state, "SubagentStop", json!({"agent_id": "a"}));
        assert_eq!(state.sessions[&69].activity, Activity::Done);
        send(&mut state, "UserPromptSubmit", json!({}));
        send(&mut state, "Stop", json!({}));
        assert_eq!(state.sessions[&69].activity, Activity::Done);
    }

    #[test]
    fn reload_restores_old_state_without_overwriting_new_hooks() {
        let mut state = PluginState::default();
        let saved = json!({"restore": {
            "session_id": "parent", "run_id": "original-run", "agent_kind": "claude",
            "agent_title": null, "pane_id": 69, "activity": {"Tool": "Subagent"},
            "parent_stopped": true, "active_subagents": ["a"],
            "last_event_ts": 1234, "last_tool_name": "Subagent", "cwd": null
        }});
        send(&mut state, "Restore", saved.clone());
        assert_eq!(state.sessions[&69].run_id, "original-run");
        assert_eq!(state.sessions[&69].last_event_ts, 1234);
        send(&mut state, "Stop", json!({"background_tasks": []}));
        send(&mut state, "Restore", saved);
        assert_eq!(state.sessions[&69].activity, Activity::Done);
    }

    #[test]
    fn idle_agents_survive_while_tab_and_pane_updates_disagree() {
        use zellij_tile::prelude::{PaneInfo, PaneManifest};
        let mut state = PluginState::default();
        send(&mut state, "Stop", json!({}));
        let mut other = state.sessions[&69].clone();
        other.pane_id = 70;
        state.sessions.insert(70, other);
        for s in state.sessions.values_mut() {
            s.last_event_ts = 0;
        }
        // Pane 69 is live, under a tab position the (stale) tab list lacks.
        let mut m = PaneManifest::default();
        m.panes.insert(4, vec![PaneInfo { id: 69, ..Default::default() }]);
        state.pane_manifest = Some(m);
        state.pane_to_tab.clear();
        cleanup_stale_sessions(&mut state);
        assert!(state.sessions.contains_key(&69));
        assert!(!state.sessions.contains_key(&70));
    }
}
