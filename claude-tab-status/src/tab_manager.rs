use std::collections::HashSet;

use crate::state::{unix_now, Activity, PluginState, SessionInfo};
use zellij_tile::prelude::*;

const WORKING_MARKER: &str = "●";
const DEVIN_POLL_CONTEXT: &str = "agenttab-devin-activity";

fn is_rename_mode(state: &PluginState) -> bool {
    matches!(
        state.input_mode,
        InputMode::RenameTab | InputMode::RenamePane
    )
}

fn strip_working_marker(name: &str) -> String {
    name.trim_end()
        .strip_suffix(WORKING_MARKER)
        .unwrap_or(name.trim_end())
        .trim_end()
        .to_string()
}

pub fn refresh_base_names(state: &mut PluginState) {
    if is_rename_mode(state) {
        return;
    }
    let ids: HashSet<usize> = state.tabs.iter().map(|tab| tab.tab_id).collect();
    state.tab_base_names.retain(|id, _| ids.contains(id));
    state.requested_tab_names.retain(|id, _| ids.contains(id));
    for tab in &state.tabs {
        if state.requested_tab_names.get(&tab.tab_id) == Some(&tab.name) {
            state.requested_tab_names.remove(&tab.tab_id);
        }
        // Renaming clears the name before the user types (TabNameInput 0).
        // Adopting that empty name is how tabs ended up called " ●".
        let base = strip_working_marker(&tab.name);
        if !base.is_empty() {
            state.tab_base_names.insert(tab.tab_id, base);
        }
    }
}

fn tab_is_working(state: &PluginState, tab_position: usize) -> bool {
    state.sessions.values().any(|session| {
        state.pane_to_tab.get(&session.pane_id) == Some(&tab_position)
            && matches!(session.activity, Activity::Thinking | Activity::Tool(_))
    })
}

pub fn update_tab_indicator(state: &mut PluginState, tab_position: usize) {
    if is_rename_mode(state) {
        return;
    }
    let Some(tab_index) = state
        .tabs
        .iter()
        .position(|tab| tab.position == tab_position)
    else {
        return;
    };
    let tab_id = state.tabs[tab_index].tab_id;
    let Some(base) = state.tab_base_names.get(&tab_id) else {
        return;
    };
    // An empty name means the user is typing a new one; never write over it.
    if state.tabs[tab_index].name.is_empty() {
        return;
    }
    let desired = if tab_is_working(state, tab_position) {
        format!("{} {}", base, WORKING_MARKER)
    } else {
        base.clone()
    };
    // Every rename makes Zellij re-broadcast all tab state to every plugin,
    // so compare against the name the tab will have once our in-flight
    // rename lands, not the possibly stale name from the last TabUpdate.
    let will_be = state
        .requested_tab_names
        .get(&tab_id)
        .unwrap_or(&state.tabs[tab_index].name);
    if *will_be != desired {
        rename_tab_with_id(tab_id as u64, &desired);
        state.requested_tab_names.insert(tab_id, desired);
    }
}

pub fn update_all_tab_indicators(state: &mut PluginState) {
    let positions: Vec<usize> = state.tabs.iter().map(|tab| tab.position).collect();
    for position in positions {
        update_tab_indicator(state, position);
    }
}

#[derive(serde::Deserialize)]
struct DevinActivityRow {
    title: String,
    last_activity_at: u64,
    active_tools: u32,
    active_subagents: u32,
}

fn normalized_title(title: &str) -> String {
    title.trim().to_lowercase()
}

fn devin_activity_from_json(output: &[u8], title: &str, now: u64) -> Activity {
    let rows: Vec<DevinActivityRow> = serde_json::from_slice(output).unwrap_or_default();
    let wanted = normalized_title(title);
    let Some(row) = rows
        .iter()
        .find(|row| normalized_title(&row.title) == wanted)
    else {
        return Activity::Idle;
    };
    if row.active_subagents > 0 {
        Activity::Tool("Subagent".into())
    } else if row.active_tools > 0 {
        Activity::Tool("Working".into())
    } else if now.saturating_sub(row.last_activity_at) < 30 {
        Activity::Thinking
    } else {
        Activity::Idle
    }
}

pub fn request_devin_activity(state: &mut PluginState) {
    let has_devin = state.sessions.values().any(|s| s.agent_kind == "devin");
    let now = unix_now();
    if !has_devin
        || state.devin_poll_in_flight
        || now.saturating_sub(state.last_devin_poll) < crate::state::DEVIN_POLL_INTERVAL
    {
        return;
    }
    state.last_devin_poll = now;
    state.devin_poll_in_flight = true;
    let mut context = std::collections::BTreeMap::new();
    context.insert("kind".into(), DEVIN_POLL_CONTEXT.into());
    run_command(
        &[
            "/bin/sh",
            "-c",
            r#"/usr/bin/sqlite3 -readonly -json "$HOME/.local/share/devin/cli/sessions.db" "SELECT COALESCE(s.title, '') AS title, s.last_activity_at, (SELECT COUNT(*) FROM tool_call_state AS t WHERE t.session_id = s.id AND (t.tool_call_update_json IS NULL OR json_extract(t.tool_call_update_json, '$.status') NOT IN ('completed','failed'))) AS active_tools, (SELECT COUNT(*) FROM tool_call_state AS t WHERE t.session_id = s.id AND t.tool_call_json LIKE '%inferenceToolName%run_subagent%' AND (t.tool_call_update_json IS NULL OR json_extract(t.tool_call_update_json, '$.status') NOT IN ('completed','failed'))) AS active_subagents FROM sessions AS s WHERE COALESCE(s.hidden, 0) = 0;""#,
        ],
        context,
    );
}

pub fn apply_devin_activity_result(
    state: &mut PluginState,
    exit_code: Option<i32>,
    stdout: &[u8],
) -> bool {
    state.devin_poll_in_flight = false;
    let now = unix_now();
    let mut changed = false;
    for session in state
        .sessions
        .values_mut()
        .filter(|s| s.agent_kind == "devin")
    {
        let activity = if exit_code == Some(0) {
            devin_activity_from_json(stdout, session.agent_title.as_deref().unwrap_or(""), now)
        } else {
            Activity::Idle
        };
        if session.activity != activity {
            session.activity = activity;
            session.last_event_ts = now;
            changed = true;
        }
    }
    changed
}

pub fn is_devin_activity_result(context: &std::collections::BTreeMap<String, String>) -> bool {
    context.get("kind").map(String::as_str) == Some(DEVIN_POLL_CONTEXT)
}

/// Count total non-plugin panes across all tabs.
pub fn count_terminal_panes(manifest: &PaneManifest) -> usize {
    manifest
        .panes
        .values()
        .flat_map(|panes| panes.iter())
        .filter(|p| !p.is_plugin)
        .count()
}

/// Rebuild pane_id → tab_index mapping from the pane manifest, and discover
/// agent panes that have not sent a hook yet (idle or finished before this
/// plugin started). Walks the manifest itself rather than joining it with the
/// tab list: TabUpdate and PaneUpdate arrive separately, and while they
/// disagree the join hid live panes.
pub fn rebuild_pane_map(state: &mut PluginState) {
    state.pane_to_tab.clear();

    let manifest = match &state.pane_manifest {
        Some(m) => m,
        None => return,
    };

    let mut recognized = Vec::new();
    for (&position, panes) in &manifest.panes {
        for pane in panes.iter().filter(|p| !p.is_plugin) {
            state.pane_to_tab.insert(pane.id, position);
            if !pane.exited {
                if let Some(kind) = agent_kind(pane) {
                    recognized.push((pane.id, kind.to_string(), pane.title.clone()));
                }
            }
        }
    }

    let now = unix_now();
    let live_agents: HashSet<u32> = recognized.iter().map(|(pane_id, _, _)| *pane_id).collect();

    for (pane_id, kind, title) in recognized {
        if let Some(session) = state.sessions.get_mut(&pane_id) {
            if session.agent_kind == "unknown" || session.agent_kind.is_empty() {
                session.agent_kind = kind;
            }
            if session.agent_kind == "devin" {
                session.agent_title = Some(trim_devin_title(&title).to_string());
            }
        } else if !state.dismissed_until.contains_key(&pane_id) {
            let session_id = discovered_session_id(&kind, pane_id);
            state.sessions.insert(
                pane_id,
                SessionInfo {
                    run_id: format!("{}:{}:{}:auto", session_id, pane_id, now),
                    session_id,
                    agent_title: (kind == "devin").then(|| trim_devin_title(&title).to_string()),
                    agent_kind: kind,
                    pane_id,
                    activity: Activity::Idle,
                    parent_stopped: true,
                    active_subagents: Default::default(),
                    last_event_ts: now,
                    last_tool_name: None,
                    cwd: None,
                },
            );
        }
    }

    // A discovered session never got a hook; drop it once its pane stops
    // looking like an agent. Hook-owned sessions end via SessionEnd instead.
    state.sessions.retain(|pane_id, session| {
        session.session_id != discovered_session_id(&session.agent_kind, *pane_id)
            || live_agents.contains(pane_id)
    });
}

fn discovered_session_id(kind: &str, pane_id: u32) -> String {
    format!("{}-pane-{}", kind, pane_id)
}

/// Terminal panes present anywhere in the last manifest.
pub fn live_pane_ids(state: &PluginState) -> Option<HashSet<u32>> {
    let manifest = state.pane_manifest.as_ref()?;
    Some(
        manifest
            .panes
            .values()
            .flatten()
            .filter(|p| !p.is_plugin)
            .map(|p| p.id)
            .collect(),
    )
}

fn trim_devin_title(title: &str) -> &str {
    title
        .strip_prefix("devin:")
        .or_else(|| title.strip_prefix("Devin:"))
        .map(str::trim)
        .unwrap_or(title)
}

fn agent_kind(pane: &PaneInfo) -> Option<&'static str> {
    let command = pane
        .terminal_command
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let title = pane.title.to_ascii_lowercase();
    // The title is live; terminal_command is launch metadata that can be stale
    // (it came back swapped between panes in a restored session), so titles win.
    // Claude Code titles its pane "✳ <task>" when idle and with a braille
    // spinner glyph while working.
    let claude_title = pane
        .title
        .chars()
        .next()
        .is_some_and(|c| c == '\u{2733}' || ('\u{2800}'..='\u{28FF}').contains(&c));
    if command
        .split_whitespace()
        .any(|part| part.ends_with("devin"))
        || title.starts_with("devin:")
    {
        Some("devin")
    } else if claude_title {
        Some("claude")
    } else if title.starts_with("codex") || command.contains("codex") {
        Some("codex")
    } else if command.contains("teamclaude")
        || command
            .split_whitespace()
            .any(|part| part.ends_with("claude"))
    {
        Some("claude")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_devin_command_panes() {
        let mut state = PluginState::default();
        state.tabs = vec![TabInfo {
            position: 0,
            name: "Tab Pandora".into(),
            ..Default::default()
        }];
        state.pane_manifest = Some(PaneManifest {
            panes: [(
                0,
                vec![PaneInfo {
                    id: 7,
                    title: "devin: fix the dashboard".into(),
                    terminal_command: Some("devin".into()),
                    ..Default::default()
                }],
            )]
            .into_iter()
            .collect(),
        });

        rebuild_pane_map(&mut state);

        let session = state
            .sessions
            .get(&7)
            .expect("Devin pane should become an agent session");
        assert_eq!(session.session_id, "devin-pane-7");
        assert_eq!(session.agent_kind, "devin");
        assert_eq!(session.agent_title.as_deref(), Some("fix the dashboard"));
        assert_eq!(session.activity, crate::state::Activity::Idle);
    }

    fn working_tab(name: &str) -> PluginState {
        let mut state = PluginState::default();
        state.tabs = vec![TabInfo {
            position: 0,
            tab_id: 5,
            name: name.into(),
            ..Default::default()
        }];
        state.pane_to_tab.insert(7, 0);
        state.sessions.insert(
            7,
            SessionInfo {
                session_id: "s".into(),
                run_id: "r".into(),
                agent_kind: "claude".into(),
                agent_title: None,
                pane_id: 7,
                activity: Activity::Thinking,
                parent_stopped: false,
                active_subagents: Default::default(),
                last_event_ts: 1,
                last_tool_name: None,
                cwd: None,
            },
        );
        refresh_base_names(&mut state);
        state
    }

    #[test]
    fn rename_in_progress_never_becomes_a_bare_marker() {
        let mut state = working_tab("Tab #18");
        // TabNameInput 0 cleared the name; the plugin saw it before ModeUpdate.
        state.tabs[0].name.clear();
        refresh_base_names(&mut state);
        update_all_tab_indicators(&mut state);
        assert_eq!(state.tab_base_names[&5], "Tab #18");
        assert!(state.requested_tab_names.is_empty());
    }

    #[test]
    fn stale_tab_updates_do_not_repeat_or_strand_renames() {
        let mut state = working_tab("Agents");
        update_all_tab_indicators(&mut state);
        assert_eq!(state.requested_tab_names[&5], "Agents ●");
        // A TabUpdate from before the rename landed must not re-request it.
        update_all_tab_indicators(&mut state);
        assert_eq!(state.requested_tab_names[&5], "Agents ●");
        // Agent stops while the "●" rename is still in flight: the old name
        // looks right, but the pending rename would strand the marker.
        state.sessions.get_mut(&7).unwrap().activity = Activity::Done;
        update_all_tab_indicators(&mut state);
        assert_eq!(state.requested_tab_names[&5], "Agents");
        // Our rename lands; the request is forgotten.
        state.tabs[0].name = "Agents".into();
        refresh_base_names(&mut state);
        assert!(state.requested_tab_names.is_empty());
    }

    #[test]
    fn strips_only_the_plugin_working_marker() {
        assert_eq!(strip_working_marker("Agenttab ●"), "Agenttab");
        assert_eq!(strip_working_marker("User ✓"), "User ✓");
    }

    #[test]
    fn aggregates_working_state_across_every_pane_in_a_tab() {
        let mut state = PluginState::default();
        state.pane_to_tab.insert(7, 2);
        state.pane_to_tab.insert(8, 2);
        state.sessions.insert(
            7,
            SessionInfo {
                session_id: "done".into(),
                run_id: "done:7".into(),
                agent_kind: "codex".into(),
                agent_title: None,
                pane_id: 7,
                activity: Activity::Done,
                parent_stopped: true,
                active_subagents: Default::default(),
                last_event_ts: 1,
                last_tool_name: None,
                cwd: None,
            },
        );
        state.sessions.insert(
            8,
            SessionInfo {
                session_id: "working".into(),
                run_id: "working:8".into(),
                agent_kind: "claude".into(),
                agent_title: None,
                pane_id: 8,
                activity: Activity::Tool("Bash".into()),
                parent_stopped: false,
                active_subagents: Default::default(),
                last_event_ts: 1,
                last_tool_name: Some("Bash".into()),
                cwd: None,
            },
        );

        assert!(tab_is_working(&state, 2));
        assert!(!tab_is_working(&state, 1));
    }

    #[test]
    fn devin_requires_database_activity_evidence() {
        let active = br#"[{"title":"Fix dashboard","last_activity_at":100,"active_tools":1,"active_subagents":0}]"#;
        assert_eq!(
            devin_activity_from_json(active, "fix dashboard", 200),
            Activity::Tool("Working".into())
        );

        let recent = br#"[{"title":"Fix dashboard","last_activity_at":190,"active_tools":0,"active_subagents":0}]"#;
        assert_eq!(
            devin_activity_from_json(recent, "Fix dashboard", 200),
            Activity::Thinking
        );

        assert_eq!(
            devin_activity_from_json(recent, "Different session", 200),
            Activity::Idle
        );
    }

    fn manifest(panes: Vec<(usize, u32, &str)>) -> PaneManifest {
        let mut m = PaneManifest::default();
        for (position, id, title) in panes {
            m.panes.entry(position).or_default().push(PaneInfo {
                id,
                title: title.into(),
                ..Default::default()
            });
        }
        m
    }

    #[test]
    fn discovers_idle_claude_and_codex_panes_without_hooks() {
        // No tab list yet (or a stale one): discovery must not depend on it.
        let mut state = PluginState::default();
        state.pane_manifest = Some(manifest(vec![
            (0, 3, "\u{2733} northstart-impl"),
            (0, 2, "codex-yolo"),
            (1, 9, "\u{2810} Refinity invites"),
            (1, 4, "adrian@mac:~"),
        ]));
        rebuild_pane_map(&mut state);
        assert_eq!(state.sessions[&3].agent_kind, "claude");
        assert_eq!(state.sessions[&9].agent_kind, "claude");
        assert_eq!(state.sessions[&2].agent_kind, "codex");
        assert_eq!(state.sessions[&3].activity, Activity::Idle);
        assert!(!state.sessions.contains_key(&4));
    }

    #[test]
    fn discovered_sessions_go_when_the_agent_exits_but_hook_sessions_stay() {
        let mut state = PluginState::default();
        state.pane_manifest = Some(manifest(vec![(0, 3, "\u{2733} a"), (0, 5, "\u{2733} b")]));
        rebuild_pane_map(&mut state);
        state.sessions.get_mut(&5).unwrap().session_id = "real-claude-session".into();
        state.pane_manifest = Some(manifest(vec![(0, 3, "zsh"), (0, 5, "zsh")]));
        rebuild_pane_map(&mut state);
        assert!(!state.sessions.contains_key(&3));
        assert!(state.sessions.contains_key(&5));
    }

    #[test]
    fn live_title_beats_stale_launch_command() {
        let mut state = PluginState::default();
        let mut m = manifest(vec![(0, 13, "\u{2733} TypeSafe skill installation"), (0, 12, "codex-yolo")]);
        m.panes.get_mut(&0).unwrap()[0].terminal_command = Some("bash codex-wrapper.sh".into());
        m.panes.get_mut(&0).unwrap()[1].terminal_command = Some("node teamclaude run".into());
        state.pane_manifest = Some(m);
        rebuild_pane_map(&mut state);
        assert_eq!(state.sessions[&13].agent_kind, "claude");
        assert_eq!(state.sessions[&12].agent_kind, "codex");
    }

    #[test]
    fn dismissed_panes_are_not_rediscovered() {
        let mut state = PluginState::default();
        state.dismissed_until.insert(3, unix_now() + 100);
        state.pane_manifest = Some(manifest(vec![(0, 3, "\u{2733} a")]));
        rebuild_pane_map(&mut state);
        assert!(!state.sessions.contains_key(&3));
    }
}
