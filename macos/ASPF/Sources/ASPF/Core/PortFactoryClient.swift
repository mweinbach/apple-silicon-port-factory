import Foundation

private final class Output: @unchecked Sendable {
    // One stdout reader writes the result, consumed only after both readers join.
    var data = Data()
    var failure: Error?
    private let lock = NSLock()
    private let file: FileHandle?
    let update: @Sendable (String, Event?) -> Void

    init(log: URL?, update: @escaping @Sendable (String, Event?) -> Void) throws {
        self.update = update
        if let log {
            try FileManager.default.createDirectory(
                at: log.deletingLastPathComponent(), withIntermediateDirectories: true)
            guard
                FileManager.default.createFile(
                    atPath: log.path, contents: nil, attributes: [.posixPermissions: 0o600])
            else { throw Problem("Cannot create job log") }
            file = try FileHandle(forWritingTo: log)
        } else {
            file = nil
        }
    }
    func log(_ line: String, _ event: Event? = nil) {
        lock.withLock {
            try? file?.write(contentsOf: Data((line + "\n").utf8))
            update(line, event)
        }
    }
    func lines(_ handle: FileHandle, _ consume: (Data) -> Void) {
        var pending = Data()
        while true {
            let bytes = handle.availableData
            if bytes.isEmpty { break }
            pending.append(bytes)
            while let i = pending.firstIndex(of: 10) {
                consume(pending.prefix(upTo: i))
                pending.removeSubrange(...i)
            }
        }
        if !pending.isEmpty { consume(pending) }
    }
}

struct PortFactoryClient: Sendable {
    let runtime: RuntimeLocator
    var environment = ProcessInfo.processInfo.environment

    static func validate(_ args: [String]) throws {
        func identifier(_ s: String) throws {
            guard !s.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                !s.trimmingCharacters(in: .whitespacesAndNewlines).hasPrefix("-"), !s.contains("\0")
            else { throw Problem("Invalid identifier or path") }
        }
        guard let op = args.first, !args.contains("--fresh-auth") else { throw Problem("Unsupported command") }
        if op == "store" {
            guard args.count > 1 else { throw Problem("Missing operation") }
            if ["switch-account", "download", "update", "verify", "uninstall", "info", "dlc", "install-tool"]
                .contains(args[1])
            {
                try identifier(args.dropFirst(2).first ?? "")
            }
        } else if !["check-updates", "sdk-install-update", "setup-check", "sdk-info", "ios-devices", "ios-identities", "bundles"].contains(op) {
            try identifier(args.dropFirst().first ?? "")
        }
        if op == "bundle-export" { try identifier(args.dropFirst(2).first ?? "") }
        for (index, arg) in args.enumerated()
        where [
            "--archive", "--sha256", "--manifest-url", "--app-version", "--device", "--account", "--user", "--steam-id", "--dlc", "--branch", "--team", "--dir", "--out",
            "--store", "--from-mac-capture", "--moltenvk",
        ].contains(arg) {
            try identifier(args.dropFirst(index + 1).first ?? "")
        }
    }

    func read<T: Decodable & Sendable>(_ args: [String]) async throws -> T {
        let data = try await execute(args)
        let result = try Envelope<T>.parse(data)
        guard let value = result.data else { throw Problem(result.error ?? "Empty CLI response") }
        return value
    }

    @discardableResult
    func execute(
        _ args: [String], runner: ProcessGroupRunner = ProcessGroupRunner(), input: Data? = nil,
        log: URL? = nil, update: @escaping @Sendable (String, Event?) -> Void = { _, _ in }
    ) async throws -> Data {
        try Self.validate(args)
        var env = environment
        if args.contains("--precompiled-shaders") { env["PORT_SHADER_COMPILER"] = "native" }
        env["PORT_RUNTIME_SDK"] = runtime.root?.path
        let auth = args.starts(with: ["store", "login"])
        let store = args.first == "store"
        let stream = args.contains("--progress-json")
        let verification = args.first == "bundle-verify" || args.first == "ios-verify"
        if args.starts(with: ["store", "list-owned"]), let key = try SteamKey.load() {
            env["PORT_STEAM_WEB_API_KEY"] = key
        }
        let output = try Output(log: auth ? nil : log, update: update)
        let flags = stream ? [] : ["--json"]
        let root = runtime.root.map { ["--runtime-sdk", $0.path] } ?? []
        let arguments = args + flags + root
        let status: Int32
        // Only local, read-only profile queries lack a cancellable job lifetime.
        if args.starts(with: ["store", "accounts"])
            || (args.starts(with: ["store", "status"]) && args.contains("--offline"))
        {
            let process = Process()
            process.executableURL = runtime.binary
            process.arguments = arguments
            process.environment = env
            let pipe = Pipe()
            process.standardOutput = pipe
            process.standardInput = FileHandle.nullDevice
            process.standardError = FileHandle.nullDevice
            try process.run()
            output.data = pipe.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            status = process.terminationStatus
        } else {
            status = try await runner.run(
                binary: runtime.binary, args: arguments, environment: env, input: input,
                interactive: auth && args.contains("--code-stdin"),
                stdout: { handle in
                    if !stream {
                        output.data = handle.readDataToEndOfFile()
                        return
                    }
                    output.lines(handle) { bytes in
                        do {
                            let event = try Event.parse(bytes)
                            switch event.event {
                            case "complete", "error": output.data = bytes
                            case "progress" where !auth:
                                output.log(
                                    [event.phase, event.message, event.percent.map { "\($0)%" }].compactMap { $0 }
                                        .joined(separator: " "), event)
                            default: if auth { update("", event) }
                            }
                        } catch { output.failure = Problem("Invalid progress event") }
                    }
                },
                stderr: { handle in
                    output.lines(handle) { bytes in
                        if !store && !verification && log != nil {
                            output.log(String(decoding: bytes, as: UTF8.self))
                        }
                    }
                })
        }
        if let failure = output.failure { throw failure }
        struct ResultHeader: Decodable {
            let schemaVersion: Int, command: String, ok: Bool, exitCode: Int, error: String?
        }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        guard let header = try? decoder.decode(ResultHeader.self, from: output.data),
            header.schemaVersion == 1, header.command == args.first
        else {
            throw Problem("Invalid schema-v1 response from \(args[0]) (exit \(status))")
        }
        if !store && log != nil {
            output.log(String(decoding: output.data, as: UTF8.self))
        }
        if stream && (try? Event.parse(output.data).event) != (header.ok ? "complete" : "error") {
            throw Problem("Missing terminal store event")
        }
        guard header.ok, status == 0, header.exitCode == 0 else {
            throw Problem(
                auth
                    ? "Sign-in failed. Check your credentials and installed store tool."
                    : header.error ?? "Command failed (\(status))")
        }
        if stream && !auth { output.log("Completed") }
        return auth ? Data() : output.data
    }
}
