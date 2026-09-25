# AgentTAB Native Zellij Tracker Implementation Plan

> **For Claude:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Remove all agent-tracking code from inside Zellij (the `claude-tab-status` WASM plugin) and run it natively in AgentTAB, plus give AgentTAB a clickable list of every Zellij tab.

**Architecture:** Keep the existing contract `/tmp/claude-tab-status/<session>.json` and replace only its producer. A new Swift `ZellijTracker` drains the hook spool that the hook scripts already write (`/tmp/claude-tab-status/spool/<session>.jsonl`). It runs a Swift port of the plugin's per-pane state machine and learns pane→tab mapping from `zellij action list-panes --json`. It applies the `●` working marker with `zellij action rename-tab --tab-id` only when a tab's working state changes, and writes the status file. The existing `ZellijStatusReader` → `ActivityEngine` path consumes that file unchanged. The file gains a `tabs` array that feeds a new tab strip in `ExpandedView`.

**Why:** Zellij 0.45 runs plugins in the Wasmi interpreter and re-broadcasts full state to every plugin on every change. With a status plugin plus a bar in 13 tabs, this saturated the server (600–800% CPU, stale bars, lost clicks). The measured compact-bar layout idles at 0.1–0.2% CPU. Zellij should run zero agent logic.

**Tech Stack:** Swift 5 / SwiftUI (AgentTAB, xcodegen `project.yml`), XCTest, zellij 0.45 CLI (`list-panes --json`, `list-tabs --json`, `rename-tab --tab-id`, `go-to-tab`).

**Reference implementation (port source):** `claude-tab-status/src/event_handler.rs` (`handle_hook_event`, `cleanup_stale_sessions`), `claude-tab-status/src/tab_manager.rs` (`refresh_base_names`, `update_tab_indicator` with `requested_tab_names`, Devin discovery), `claude-tab-status/src/status_writer.rs` (JSON shape). Its Rust tests are the behavioural spec.

**Cost rules (must hold):** at most one `list-panes` and one `list-tabs` call per 3 s per Zellij session, and only while that session has tracked panes or the tab strip is visible. Renames happen only on working↔idle transitions. Every zellij CLI call makes the server re-broadcast state, so keep calls rare.

---

### Task 1: Port the per-pane agent state machine

**Files:**
- Create: `agenttab/AgentTAB/Engine/Zellij/ZellijAgentState.swift`
- Test: `agenttab/AgentTABTests/ZellijAgentStateTests.swift`

Port `SessionInfo`, `Activity`, `HookPayload` (spool line), `BackgroundTask`, `handle_hook_event`, `clear_done_on_tab`, `cleanup_stale_sessions` from the Rust plugin into a value type:

```swift
struct SpoolEvent: Decodable {           // one spool line
    let paneId: Int; let sessionId: String?; let hookEvent: String
    let toolName: String?; let agentId: String?
    let backgroundTasks: [BackgroundTask]?; let agentKind: String?
    let cwd: String?; let restore: PaneAgent?
    // CodingKeys: pane_id, session_id, hook_event, tool_name, agent_id,
    // background_tasks, agent_kind, cwd, restore
}
enum AgentActivity: Equatable, Codable { case initial, thinking, tool(String), waiting, done, idle }
struct PaneAgent: Codable, Equatable { sessionId, runId, agentKind, agentTitle, paneId,
    activity, parentStopped, activeSubagents: Set<String>, lastEventTs, lastToolName, cwd }
struct ZellijAgentState {
    var panes: [Int: PaneAgent] = [:]
    var runSeq: UInt64 = 0
    mutating func apply(_ e: SpoolEvent, now: TimeInterval)     // = handle_hook_event minus side effects
    mutating func clearDone(inTab tab: Int, paneToTab: [Int: Int]) -> Bool
    mutating func cleanup(now: TimeInterval, livePanes: Set<Int>) -> Bool  // DONE_TIMEOUT 30, GHOST_TIMEOUT 60
    func isWorking(tab: Int, paneToTab: [Int: Int]) -> Bool      // Thinking or Tool
}
```

Drop `Focus`, `Dismiss` and `ManualInterrupt` handling. Those came from Hammerspoon via `zellij pipe`, and Hammerspoon isn't running. Keep `Restore` handling (used for handoff).

**Step 1:** Write tests ported 1:1 from the Rust tests in `event_handler.rs` (`parent_stop_waits_for_all_background_children`, `child_stop_does_not_finish_a_working_parent`, `legacy_hooks_track_child_lifetimes_idempotently`, `reload_restores_old_state_without_overwriting_new_hooks`). Add `done_becomes_idle_after_30s` and `ghost_pane_removed_after_60s_when_not_live`.
**Step 2:** Run `xcodebuild … -only-testing:AgentTABTests/ZellijAgentStateTests test`. Expected: FAIL (types missing).
**Step 3:** Implement by translating the Rust line by line (same event → activity table, subagent set rules, run-id format `"<sid>:<pane>:<now>:<seq>"`).
**Step 4:** Run the tests. Expected: PASS.
**Step 5:** Commit `feat(agenttab): port zellij agent state machine to Swift`.

### Task 2: Spool drain

**Files:**
- Create: `agenttab/AgentTAB/Engine/Zellij/HookSpool.swift`
- Test: `agenttab/AgentTABTests/HookSpoolTests.swift`

```swift
enum HookSpool {
    static let dir = URL(fileURLWithPath: "/tmp/claude-tab-status/spool")
    /// Atomically takes <session>.jsonl (rename to .take, short grace for
    /// in-flight single-write appends, read, delete) and returns decoded lines.
    static func drain(session: String, in dir: URL = dir) -> [SpoolEvent]
    static func sessionsWithPendingEvents(in dir: URL = dir) -> [String]
}
```

The rename protocol matches the hook scripts' single `syswrite` append. Skip malformed lines. A leftover `.take` from a crash is consumed first.

**Steps:** A test writes 3 lines (one malformed) into a temp dir, then `drain` returns 2 events and both files are gone. A second test checks that a leftover `.take` is read before the live file. Run, see it fail, implement, pass, commit `feat(agenttab): drain hook spool`.

### Task 3: Zellij CLI client and layout snapshot

**Files:**
- Create: `agenttab/AgentTAB/Engine/Zellij/ZellijCLI.swift`
- Test: `agenttab/AgentTABTests/ZellijCLITests.swift`

```swift
struct ZellijTabInfo: Equatable { let tabId: Int; let position: Int; var name: String; let active: Bool }
struct ZellijPaneInfo: Equatable { let id: Int; let tabId: Int; let tabPosition: Int
    let isPlugin: Bool; let exited: Bool; let title: String; let command: String? }
struct ZellijSnapshot { let tabs: [ZellijTabInfo]; let panes: [ZellijPaneInfo]
    var paneToTab: [Int: Int] { /* terminal panes only → tab position */ } }
protocol ZellijRunning { func run(_ args: [String]) -> Data? }   // injectable for tests
struct ZellijCLI {
    let session: String; let runner: ZellijRunning
    func snapshot() -> ZellijSnapshot?              // list-tabs --json + list-panes --json
    func renameTab(id: Int, to name: String)
    func goToTab(position: Int)                      // go-to-tab position+1
    static func parseTabs(_ d: Data) -> [ZellijTabInfo]
    static func parsePanes(_ d: Data) -> [ZellijPaneInfo]
}
```

The real runner uses `ZellijStatusReader.zellijExecutableURL` (the bundled `agenttab-zellij`) with a 5 s timeout. It never blocks the main actor; it's called on the tracker's queue.

**Steps:** Test the parsers against JSON captured from `zellij action list-tabs --json` / `list-panes --json` (fixtures inline: `tab_id`, `position`, `name`, `active`; `id`, `tab_id`, `tab_position`, `is_plugin`, `exited`, `title`, `terminal_command`). Run to fail, implement, pass, commit.

### Task 4: Tab marker planner (pure)

**Files:**
- Create: `agenttab/AgentTAB/Engine/Zellij/TabMarkerPlanner.swift`
- Test: `agenttab/AgentTABTests/TabMarkerPlannerTests.swift`

```swift
struct TabMarkerPlanner {
    static let marker = "●"
    var baseNames: [Int: String] = [:]        // tab id → user-owned name
    var requested: [Int: String] = [:]        // tab id → name we asked for, not yet observed
    var lastObserved: [Int: (name: String, at: TimeInterval)] = [:]
    /// Learns base names, then returns renames to issue. Rules (ported from the plugin):
    /// - empty observed name → user is mid-rename: never adopt, never touch
    /// - an observed name that changed within the last 5 s and isn't ours → user typing: defer
    /// - compare desired against requested ?? observed, so stale snapshots never repeat a rename
    mutating func plan(tabs: [ZellijTabInfo], working: (Int) -> Bool, now: TimeInterval) -> [(tabId: Int, name: String)]
    static func stripMarker(_ s: String) -> String
}
```

**Steps:** Port the v3 plugin tests (`rename_in_progress_never_becomes_a_bare_marker`, `stale_tab_updates_do_not_repeat_or_strand_renames`, `strips_only_the_plugin_working_marker`) and add `recent_user_rename_defers_marker`. Run to fail, implement, pass, commit.

### Task 5: ZellijTracker orchestration and status writer

**Files:**
- Create: `agenttab/AgentTAB/Engine/Zellij/ZellijTracker.swift`
- Modify: `agenttab/AgentTAB/Engine/Zellij/ZellijStatus.swift` (add `tabs: [ZellijStatusTab]?`, decodeIfPresent)
- Test: `agenttab/AgentTABTests/ZellijTrackerTests.swift`

One tracker per Zellij session name (sessions discovered from spool file names plus `zellij list-sessions` at start). It runs a 1 s tick on a private serial queue:
1. `drain` the spool, then `state.apply` each event. Mark `needsSnapshot` if any pane is unknown.
2. Take a snapshot if `needsSnapshot`, or if the last one is older than 3 s while `state.panes` is non-empty or the tab strip is visible.
3. Devin: discover panes from the snapshot (title `devin:` or command basename `devin`), as in `tab_manager.rs`. Poll activity from sqlite every 15 s via `/usr/bin/sqlite3 -readonly -json` (same query as the plugin).
4. `cleanup(now:livePanes:)` every 5 ticks.
5. Run `planner.plan(...)` and call `cli.renameTab` for each result.
6. If anything changed, or every 5 s, encode `ZellijStatusFile` (same fields as `status_writer.rs` plus `tabs`) and write it atomically to `/tmp/claude-tab-status/<session>.json`.

**Steps:** Use a fake `ZellijRunning` that serves canned snapshots and records renames. Test: a `UserPromptSubmit` spool event for pane 7 in tab 2 yields a status file with pane 7 `Thinking`, `tab_num` 3, `tab_name` without the marker, and one rename to `"<name> ●"`; a later `Stop` yields rename back to `"<name>"`. Run to fail, implement, pass, commit `feat(agenttab): native zellij tracker`.

### Task 6: Wire into ActivityEngine, retire the plugin

**Files:**
- Modify: `agenttab/AgentTAB/Engine/ActivityEngine.swift:533-541` (start the tracker when `probe.zellijState != .notInstalled`, then always start `ZellijStatusReader`)
- Modify: `agenttab/AgentTAB/Engine/EnvironmentProbe.swift` (`detectPlugin` no longer gates reading)
- Modify: `dotfiles/zellij/config.kdl` (remove the `load_plugins` entry) and `~/.config/zellij/config.kdl` (same)
- Modify: `claude-tab-status/install.sh` (stop building/registering the wasm; keep hook scripts)

Commit `refactor: move zellij agent tracking into AgentTAB`.

### Task 7: Clickable tab strip

**Files:**
- Modify: `agenttab/AgentTAB/Engine/ActivityEngine.swift` (publish `zellijTabs: [String: [ZellijStatusTab]]` from `applyZellijStatus`; add `goToZellijTab(session:position:)` reusing `focusAttachedZellij`'s terminal activation plus `go-to-tab`)
- Modify: `agenttab/AgentTAB/UI/ExpandedView.swift` (a strip above ACTIVE with one chip per tab: `N name`, `●` if working, highlight if active; tap → `goToZellijTab`)

Tests: extend `AgentTABTests` for `ZellijStatusFile` decoding with `tabs` and without it (older files). Commit `feat(agenttab): clickable zellij tab strip`.

### Task 8: Live cutover (outstanding-aardvark, no restart)

1. Build and test: `xcodebuild … test`, then `make install` (it relaunches AgentTAB).
2. **Before** AgentTAB drains the spool, close the v3 plugin in the live session (`zellij action close-pane --pane-id plugin_<v3 id>`); two consumers would split events.
3. Verify: the spool empties within 1–2 s of a hook; the status file refreshes; `●` toggles on working tabs; the tab strip click switches tabs; the server has no plugins other than compact-bar.
