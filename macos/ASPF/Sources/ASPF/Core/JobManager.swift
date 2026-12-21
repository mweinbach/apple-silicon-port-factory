import Foundation
import Observation

struct Job: Codable, Identifiable, Sendable {
    enum Kind: String, Codable {
        case download, verify, update, uninstall, installTool, installMsc, captureShaders, buildMacOS, buildIOS,
            installIOS, exportBundle, verifyBundle
    }
    enum State: String, Codable { case queued, running, interrupted, failed, cancelled, completed }
    var id = UUID()
    let kind: Kind, target: String, args: [String]
    var state: State = .queued
    var error: String?
    var pending: Bool { state == .queued || state == .running }
    var log: URL { URL.homeDirectory.appending(path: "Library/Logs/PortFactory/jobs/\(id).log") }
    var allowed: Bool {
        let commands: [Kind: [String]] = [
            .download: ["store", "download"], .verify: ["store", "verify"], .update: ["store", "update"],
            .uninstall: ["store", "uninstall"], .installTool: ["store", "install-tool"],
            .installMsc: ["install-msc"],
            .captureShaders: ["capture-shaders"], .buildMacOS: ["steam-convert"], .buildIOS: ["ios-bundle"],
            .installIOS: ["ios-install"], .exportBundle: ["bundle-export"],
            .verifyBundle: [args.first == "ios-verify" ? "ios-verify" : "bundle-verify"],
        ]
        guard let prefix = commands[kind] else { return false }
        return args.starts(with: prefix)
            && !args.contains(where: { ["--fresh-auth", "--password-stdin", "--code-stdin", "--qr"].contains($0) })
    }
}
actor History {
    let url: URL
    init(_ url: URL) { self.url = url }
    func read() throws -> [Job] {
        if !FileManager.default.fileExists(atPath: url.path) { return [] }
        return try JSONDecoder().decode([Job].self, from: Data(contentsOf: url)).filter(\.allowed)
    }
    func save(_ jobs: [Job]) throws {
        let fm = FileManager.default
        try fm.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let data = try JSONEncoder().encode(jobs)
        try data.write(to: url, options: .atomic)
        try fm.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }
}

@MainActor @Observable final class JobManager {
    private(set) var jobs: [Job] = []
    var lines: [UUID: [String]] = [:]
    var progress: Event?
    var problem: String?
    var finished = 0
    private let disk: History
    private var writer: Task<Void, Never>?
    private var worker: Task<Void, Never>?
    private var stopping = false
    private(set) var ready = false
    var active: Job? { jobs.first { $0.state == .running } }
    var settings: AppSettings
    typealias Run = @Sendable (Job, Preferences, @escaping @Sendable (String, Event?) -> Void) async throws -> Void
    private let run: Run

    init(
        settings: AppSettings, url: URL = Preferences.support.appending(path: "jobs.json"),
        run: @escaping Run = { job, prefs, update in
            let client = try await prefs.client()
            try await client.execute(job.args, log: job.log, update: update)
        }
    ) {
        self.settings = settings
        self.disk = History(url)
        self.run = run
    }
    func load() async {
        do {
            jobs = try await disk.read()
            for i in jobs.indices where jobs[i].state == .running { jobs[i].state = .interrupted }
            ready = true
            persist()
            start()
        } catch { problem = "Cannot load job history. \(error.localizedDescription)" }
    }
    private func persist() {
        let snapshot = jobs
        let previous = writer
        writer = Task {
            await previous?.value
            do { try await disk.save(snapshot) } catch {
                problem = "Cannot save job history. \(error.localizedDescription)"
            }
        }
    }
    func enqueue(_ kind: Job.Kind, _ target: String, _ args: [String]) {
        let next = Job(kind: kind, target: target, args: args)
        guard ready, !stopping, next.allowed else {
            problem = "Job queue unavailable"
            return
        }
        do { try PortFactoryClient.validate(args) } catch {
            problem = error.localizedDescription
            return
        }
        guard !jobs.contains(where: { $0.pending && $0.kind == kind && $0.target == target }) else { return }
        jobs.append(next)
        persist()
        start()
    }
    private func start() {
        guard worker == nil, !stopping else { return }
        worker = Task { [self] in
            while !stopping, let i = jobs.firstIndex(where: { $0.state == .queued }) {
                jobs[i].state = .running
                let job = jobs[i]
                progress = nil
                persist()
                await writer?.value
                var result = Job.State.completed
                var message: String?
                do {
                    try Task.checkCancellation()
                    let (events, sink) = AsyncStream<(String, Event?)>.makeStream(
                        bufferingPolicy: .bufferingNewest(300))
                    let reader = Task { @MainActor in
                        for await (line, event) in events { receive(job.id, line, event) }
                    }
                    do {
                        try await run(job, settings.value) { line, event in sink.yield((line, event)) }
                    } catch {
                        sink.finish()
                        await reader.value
                        throw error
                    }
                    sink.finish()
                    await reader.value
                } catch {
                    result = Task.isCancelled ? .cancelled : .failed
                    if result == .failed { message = error.localizedDescription }
                }
                if let index = jobs.firstIndex(where: { $0.id == job.id }) {
                    jobs[index].state = result
                    jobs[index].error = message
                    if let message {
                        receive(job.id, message, nil)
                        if job.kind != .verifyBundle { await Self.append(message, to: job.log) }
                    }
                }
                finished += 1
                persist()
                if Task.isCancelled { break }
            }
            worker = nil
            if jobs.contains(where: { $0.state == .queued }) { start() }
        }
    }
    nonisolated static func append(_ error: String, to url: URL) async {
        guard let file = try? FileHandle(forWritingTo: url) else { return }
        defer { try? file.close() }
        do {
            try file.seekToEnd()
            try file.write(contentsOf: Data((error + "\n").utf8))
        } catch {}
    }
    private func receive(_ id: UUID, _ line: String, _ event: Event?) {
        guard jobs.contains(where: { $0.id == id }) else { return }
        if active?.id == id, let event { progress = event }
        let incoming = line.split(separator: "\n", omittingEmptySubsequences: false).suffix(300)
        lines[id, default: []].append(contentsOf: incoming.map { String($0.suffix(8192)) })
        if let count = lines[id]?.count, count > 300 { lines[id]?.removeFirst(count - 300) }
    }
    func cancel(_ id: UUID) {
        guard let i = jobs.firstIndex(where: { $0.id == id && $0.pending }) else { return }
        if jobs[i].state == .running {
            worker?.cancel()
        } else {
            jobs[i].state = .cancelled
            persist()
        }
    }
    func clear() {
        jobs.removeAll { !$0.pending }
        lines = lines.filter { key, _ in jobs.contains { $0.id == key } }
        persist()
    }
    func idle() async {
        await worker?.value
        await writer?.value
    }
    func shutdown() async {
        stopping = true
        worker?.cancel()
        await idle()
    }
}
