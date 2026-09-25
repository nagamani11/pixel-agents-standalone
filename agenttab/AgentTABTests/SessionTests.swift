import XCTest
@testable import AgentTAB

final class SessionTests: XCTestCase {
    func testHookLifecycleKeepsBackgroundChildrenActiveUntilLastCompletion() throws {
        var session = Session(claudeSessionId: "parent", projectName: "p", projectPath: "/p")
        func send(_ event: String, _ extra: [String: Any] = [:]) throws {
            var json: [String: Any] = ["session_id": "parent", "hook_event": event]
            json.merge(extra) { _, new in new }
            let payload = try JSONDecoder().decode(HookPayload.self, from: JSONSerialization.data(withJSONObject: json))
            session.applyHookActivity(payload)
        }
        try send("UserPromptSubmit")
        try send("SubagentStart", ["agent_id": "a"])
        try send("SubagentStart", ["agent_id": "a"])
        XCTAssertEqual(session.activeSubagentCount, 1, "duplicate starts are idempotent")
        try send("SubagentStart", ["agent_id": "b"])
        try send("Stop", ["background_tasks": [
            ["id": "a", "type": "subagent", "status": "running"],
            ["id": "b", "type": "subagent", "status": "running"]
        ]])
        XCTAssertEqual(session.activity, .tool("Subagent"))
        XCTAssertEqual(session.activeSubagentCount, 2)
        try send("SubagentStop", ["agent_id": "a", "background_tasks": [
            ["id": "b", "type": "subagent", "status": "running"]
        ]])
        XCTAssertEqual(session.activity, .tool("Subagent"))
        XCTAssertEqual(session.activeSubagentCount, 1)
        try send("PostToolUse", ["agent_id": "b", "tool_name": "Read"])
        XCTAssertEqual(session.activity, .tool("Subagent"), "thinking between child tools is still busy")
        try send("SubagentStop", ["agent_id": "b", "background_tasks": []])
        XCTAssertEqual(session.activity, .done)
        XCTAssertEqual(session.activeSubagentCount, 0)

        try send("UserPromptSubmit")
        try send("SubagentStart", ["agent_id": "c"])
        try send("PermissionRequest", ["agent_id": "c"])
        XCTAssertEqual(session.activity, .waiting)
        try send("PreToolUse", ["agent_id": "c", "tool_name": "Bash"])
        XCTAssertEqual(session.activity, .thinking, "child approval clears when its tool begins")
        try send("SubagentStop", ["agent_id": "c", "background_tasks": []])
        XCTAssertEqual(session.activity, .thinking, "a child cannot finish an active parent")
        try send("Stop")
        XCTAssertEqual(session.activity, .done, "legacy payloads still finish ordinary turns")
    }

    func testSessionInitializesWithDefaults() {
        let session = Session(
            claudeSessionId: "abc-123",
            projectName: "my-repo",
            projectPath: "/Users/me/my-repo"
        )
        XCTAssertEqual(session.claudeSessionId, "abc-123")
        XCTAssertEqual(session.agentKind, .claude)
        XCTAssertEqual(session.activity, .idle)
        XCTAssertTrue(session.activeToolIds.isEmpty)
    }

    func testNativeAndTranscriptSubagentsAreCombined() {
        var session = Session(
            claudeSessionId: "abc-123",
            projectName: "my-repo",
            projectPath: "/Users/me/my-repo",
            agentKind: .codex
        )
        session.subagentTools["task"] = ["tool"]
        session.nativeSubagentCount = 2

        XCTAssertEqual(session.activeSubagentCount, 3)
        XCTAssertEqual(session.agentKind.displayName, "Codex")
    }
}
