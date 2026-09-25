// agenttab/AgentTAB/Engine/Zellij/ZellijStatusReader.swift
import Foundation

final class ZellijStatusReader {
    /// Where the Zellij plugin publishes its status files. Injectable so tests
    /// can drive the engine without picking up the developer's own live panes.
    static let defaultStatusDir = URL(fileURLWithPath: "/tmp/claude-tab-status")

    private let statusDir: URL
    private var dirSource: DispatchSourceFileSystemObject?
    private var pollTimer: DispatchSourceTimer?
    private let queue = DispatchQueue(label: "agenttab.zellij")

    /// Cadence of the safety-net poll. The plugin rewrites its status file
    /// every 5s while it lives, so this only does real work once Zellij is
    /// gone — which is exactly the case the filesystem source can't report.
    private let pollInterval: TimeInterval = 5

    var onUpdate: (([URL: ZellijStatusFile]) -> Void)?

    init(statusDir: URL = ZellijStatusReader.defaultStatusDir) {
        self.statusDir = statusDir
    }

    func start() {
        guard FileManager.default.fileExists(atPath: statusDir.path) else { return }
        let fd = open(statusDir.path, O_EVTONLY)
        guard fd >= 0 else { return }

        dirSource = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: fd,
            eventMask: [.write, .extend, .rename],
            queue: queue
        )
        dirSource?.setEventHandler { [weak self] in self?.scan() }
        dirSource?.setCancelHandler { close(fd) }
        dirSource?.resume()

        // The filesystem source only fires when someone *writes*. When Zellij
        // exits, the status files stop being touched and simply rot past the
        // staleness cutoff below — an event that, by definition, produces no
        // write and therefore no callback. Without a poll the engine would
        // keep rendering the last snapshot Zellij ever published, forever.
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + pollInterval, repeating: pollInterval)
        timer.setEventHandler { [weak self] in self?.scan() }
        timer.resume()
        pollTimer = timer

        scan()
    }

    func stop() {
        dirSource?.cancel()
        dirSource = nil
        pollTimer?.cancel()
        pollTimer = nil
    }

    private func scan() {
        guard let files = try? FileManager.default.contentsOfDirectory(
            at: statusDir, includingPropertiesForKeys: nil) else { return }
        let now = Date()
        var result: [URL: ZellijStatusFile] = [:]
        for fileURL in files where fileURL.pathExtension == "json" {
            guard let data = try? Data(contentsOf: fileURL),
                  let parsed = try? JSONDecoder().decode(ZellijStatusFile.self, from: data),
                  // Skip stale (>120s old)
                  now.timeIntervalSince1970 - parsed.updatedAt < 120
            else { continue }
            // The status plugin publishes Devin panes itself. Do not poll
            // `zellij action list-panes` here: every zellij CLI call makes the
            // server re-broadcast full tab state to every plugin.
            result[fileURL] = Self.withDisplayTabNames(parsed)
        }
        onUpdate?(result)
    }

    /// `●` belongs to Zellij's tab bar. Keep it out of AgentTAB row titles.
    nonisolated static func displayTabName(_ name: String) -> String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasSuffix(" ●") else { return trimmed }
        return String(trimmed.dropLast(2)).trimmingCharacters(in: .whitespaces)
    }

    private static func withDisplayTabNames(_ status: ZellijStatusFile) -> ZellijStatusFile {
        let sessions = status.sessions.map { session in
            ZellijSession(
                paneId: session.paneId,
                runId: session.runId,
                tabNum: session.tabNum,
                tabName: displayTabName(session.tabName),
                icon: session.icon,
                detail: session.detail,
                activity: session.activity,
                cwd: session.cwd,
                agentKind: session.agentKind,
                agentTitle: session.agentTitle,
                activeSubagents: session.activeSubagents,
                parentStopped: session.parentStopped
            )
        }
        return ZellijStatusFile(
            sessions: sessions,
            counts: status.counts,
            updatedAt: status.updatedAt
        )
    }


    /// Use the matching client embedded by source/release builds. A local
    /// Zellij symlink may point into Desktop, Documents, or Downloads; spawning
    /// that target from AgentTAB makes macOS ask for folder permission on every
    /// poll. Never execute a fallback resolved inside those protected folders.
    static var zellijExecutableURL: URL? {
        #if arch(arm64)
        if let resources = Bundle.main.resourceURL {
            let bundled = resources.appendingPathComponent("agenttab-zellij")
            if FileManager.default.isExecutableFile(atPath: bundled.path) {
                return bundled
            }
        }
        #endif

        let home = FileManager.default.homeDirectoryForCurrentUser
        let candidates = [
            home.appendingPathComponent(".local/bin/zellij"),
            URL(fileURLWithPath: "/opt/homebrew/bin/zellij"),
            URL(fileURLWithPath: "/usr/local/bin/zellij"),
        ]
        for candidate in candidates {
            let resolved = candidate.resolvingSymlinksInPath()
            guard isSafeZellijLocation(resolved, homeDirectory: home),
                  FileManager.default.isExecutableFile(atPath: resolved.path)
            else { continue }
            return resolved
        }
        return nil
    }

    nonisolated static func isSafeZellijLocation(_ url: URL, homeDirectory: URL) -> Bool {
        let path = url.standardizedFileURL.path
        for folder in ["Desktop", "Documents", "Downloads"] {
            let protected = homeDirectory.appendingPathComponent(folder).standardizedFileURL.path
            if path == protected || path.hasPrefix(protected + "/") {
                return false
            }
        }
        return true
    }
}
