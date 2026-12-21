import Foundation
import Testing

@testable import ASPF

private func temporary() throws -> URL {
    let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir
}

@Test func runtimePriority() async throws {
    let root = try temporary()
    defer { try? FileManager.default.removeItem(at: root) }
    let resources = root.appending(path: "Contents/Resources")
    let bundle = resources.appending(path: "Runtime")
    let custom = root.appending(path: "custom")
    let env = ["PORT_RUNTIME_SDK": custom.path, "PORT_FACTORY_BIN": "/bin/echo"]
    for url in [bundle, custom] {
        try FileManager.default.createDirectory(at: url.appending(path: "bin"), withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(
            atPath: url.appending(path: "bin/port-factory").path, withDestinationPath: "/bin/echo")
        try Data().write(to: url.appending(path: "sdk-manifest.json"))
    }
    let first = try await RuntimeLocator.resolve(resources: resources, custom: custom.path, environment: env)
    #expect(first.root?.path == custom.path)
    let reset = try await RuntimeLocator.resolve(resources: resources, custom: "", environment: env)
    #expect(reset.root?.path == bundle.path)
    let second = try await RuntimeLocator.resolve(
        resources: nil, custom: custom.path, environment: ["PORT_RUNTIME_SDK": bundle.path])
    #expect(second.root?.path == custom.path)
    let third = try await RuntimeLocator.resolve(resources: nil, custom: "", environment: env)
    #expect(third.root?.path == custom.path)
    let last = try await RuntimeLocator.resolve(
        resources: nil, custom: "", environment: ["PORT_FACTORY_BIN": "/bin/echo"])
    #expect(last.root == nil)
}
@Test func killProcessTree() async throws {
    let root = try temporary()
    defer { try? FileManager.default.removeItem(at: root) }
    let ids = root.appending(path: "ids")
    let script = root.appending(path: "child")
    try Data(
        """
        trap '' TERM
        /bin/sleep 30 &
        echo "$$ $!" > "$1"
        wait
        """.utf8
    ).write(to: script)
    let runner = ProcessGroupRunner()
    let task = Task {
        try await runner.run(
            binary: URL(filePath: "/bin/sh"), args: [script.path, ids.path], environment: [:], stdout: { _ in },
            stderr: { _ in })
    }
    defer { runner.cancel() }
    for _ in 0..<100 {
        if FileManager.default.fileExists(atPath: ids.path) { break }
        try await Task.sleep(for: .milliseconds(20))
    }
    let pids = try String(contentsOf: ids, encoding: .utf8).split(whereSeparator: \.isWhitespace).compactMap {
        Int32($0)
    }
    #expect(pids.count == 2)
    for pid in pids { #expect(kill(pid, 0) == 0) }
    runner.cancel()
    do {
        _ = try await task.value
        Issue.record("Expected cancellation")
    } catch is CancellationError {}
    for pid in pids {
        for _ in 0..<50 where kill(pid, 0) == 0 { try await Task.sleep(for: .milliseconds(20)) }
        #expect(kill(pid, 0) == -1 && errno == ESRCH)
    }
}
private final class Messages: @unchecked Sendable {
    let lock = NSLock()
    var values: [String] = []
    func add(_ value: String) { lock.withLock { values.append(value) } }
}
@Test func privateInput() async throws {
    let root = try temporary()
    defer { try? FileManager.default.removeItem(at: root) }
    let bin = root.appending(path: "helper")
    let log = root.appending(path: "log")
    try Data(
        #"""
        #!/bin/sh
        read -r a
        read -r b
        test "$a" = "sample-password" && test "$b" = "1234" || exit 1
        echo "$a $b" >&2
        echo '{"event":"qr_challenge","line":"  private QR  ","schema_version":1}'
        echo '{"event":"complete","command":"store","schema_version":1,"ok":true,"exit_code":0,"data":{},"error":null}'
        """#.utf8
    ).write(to: bin)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: bin.path)
    let client = PortFactoryClient(runtime: .init(binary: bin, root: nil))
    let received = Messages()
    let result = try await client.execute(
        ["store", "login", "--store", "steam", "--password-stdin", "--progress-json"],
        input: Data("sample-password\n1234\n".utf8), log: log
    ) { line, event in
        received.add(line)
        #expect(event?.line == "  private QR  ")
    }
    #expect(result.isEmpty)
    #expect(received.values == [""])
    #expect(!FileManager.default.fileExists(atPath: log.path))
}
@Test @MainActor func serializedHistory() async throws {
    let root = try temporary()
    defer { try? FileManager.default.removeItem(at: root) }
    let file = root.appending(path: "jobs.json")
    let disk = History(file)
    try await disk.save([Job(kind: .verify, target: "crashed", args: ["store", "verify", "42"], state: .running)])
    let events = Messages()
    let queue = JobManager(settings: AppSettings(), url: file) { job, _, _ in
        events.add("start " + job.target)
        try await Task.sleep(for: .milliseconds(30))
        events.add("finish " + job.target)
    }
    await queue.load()
    #expect(queue.jobs.first?.state == .interrupted)
    for name in ["1", "2", "2"] { queue.enqueue(.download, name, ["store", "download", name]) }
    queue.enqueue(.download, "private", ["store", "login", "--code-stdin"])
    await queue.idle()
    #expect(events.values == ["start 1", "finish 1", "start 2", "finish 2"])
    let saved = try await disk.read()
    #expect(saved.map(\.state) == [.interrupted, .completed, .completed])
    #expect(try FileManager.default.attributesOfItem(atPath: file.path)[.posixPermissions] as? Int == 0o600)
}
@Test func safeCacheRemoval() async throws {
    let root = try temporary()
    defer { try? FileManager.default.removeItem(at: root) }
    let fm = FileManager.default
    for name in ["game/drive_c", "game/ShaderCache", "game/AotCache", "outside/ShaderCache"] {
        try fm.createDirectory(at: root.appending(path: name), withIntermediateDirectories: true)
    }
    let containers = root.appending(path: "Containers")
    try fm.createDirectory(at: containers, withIntermediateDirectories: true)
    try fm.moveItem(at: root.appending(path: "game"), to: containers.appending(path: "game"))
    try fm.createSymbolicLink(
        at: containers.appending(path: "linked"), withDestinationURL: root.appending(path: "outside"))
    try await StorageRow.clear(containers)
    #expect(fm.fileExists(atPath: containers.appending(path: "game/drive_c").path))
    #expect(fm.fileExists(atPath: root.appending(path: "outside/ShaderCache").path))
    #expect(!fm.fileExists(atPath: containers.appending(path: "game/ShaderCache").path))
    #expect(!fm.fileExists(atPath: containers.appending(path: "game/AotCache").path))
}

@Test func deferredEpicInput() async throws {
    let root = try temporary()
    defer { try? FileManager.default.removeItem(at: root) }
    let bin = root.appending(path: "helper")
    try Data(
        #"""
        #!/bin/sh
        echo '{"event":"login_url","schema_version":1,"url":"https://example.org"}'
        read -r a
        test "$a" = "sample-code" || exit 1
        if read -r b; then exit 2; fi
        echo '{"event":"complete","command":"store","schema_version":1,"ok":true,"exit_code":0,"data":{},"error":null}'
        """#.utf8
    ).write(to: bin)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: bin.path)
    let client = PortFactoryClient(runtime: .init(binary: bin, root: nil))
    let runner = ProcessGroupRunner()
    let result = try await client.execute(
        ["store", "login", "--store", "epic", "--code-stdin", "--progress-json"], runner: runner
    ) { line, event in
        #expect(line.isEmpty)
        #expect(event?.url == "https://example.org")
        Task {
            do { try await runner.send(Data("sample-code\n".utf8)) } catch {
                runner.cancel()
                Issue.record(error)
            }
        }
    }
    #expect(result.isEmpty)
}
