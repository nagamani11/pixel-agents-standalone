import Foundation

struct HookPayload: Codable, Equatable {
    let paneId: Int?
    let sessionId: String
    let hookEvent: String
    let toolName: String?
    let termProgram: String?
    let agentId: String?
    let backgroundTasks: [BackgroundTask]?

    enum CodingKeys: String, CodingKey {
        case paneId = "pane_id"
        case sessionId = "session_id"
        case hookEvent = "hook_event"
        case toolName = "tool_name"
        case termProgram = "term_program"
        case agentId = "agent_id"
        case backgroundTasks = "background_tasks"
    }
}

struct BackgroundTask: Codable, Equatable {
    let id: String
    let type: String
    let status: String

    var isActiveSubagent: Bool {
        type == "subagent" && !["completed", "failed", "killed", "cancelled"].contains(status)
    }
}
