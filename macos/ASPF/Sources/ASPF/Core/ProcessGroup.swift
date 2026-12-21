import Darwin
import Foundation

/// A single-use process. All state shared by cancel, spawn, input and wait is locked.
final class ProcessGroupRunner: @unchecked Sendable {
    private let lock = NSLock()
    private var pid: pid_t = 0
    private var cancelled = false
    private var writer: FileHandle?
    private let escalation = DispatchGroup()

    func cancel() {
        lock.withLock {
            guard !cancelled else { return }
            cancelled = true
            guard pid > 0 else { return }
            let group = -pid
            kill(group, SIGTERM)
            escalation.enter()
            DispatchQueue.global().asyncAfter(deadline: .now() + 2) { [escalation] in
                if kill(group, 0) == 0 { kill(group, SIGKILL) }
                escalation.leave()
            }
        }
    }
    func send(_ input: Data) async throws {
        let handle = lock.withLock {
            let h = writer
            writer = nil
            return h
        }
        guard let handle else { throw Problem("Input pipe is closed") }
        defer { try? handle.close() }
        try handle.write(contentsOf: input)
    }
    typealias Reader = @Sendable (FileHandle) -> Void

    func run(
        binary: URL, args: [String], environment: [String: String], input: Data? = nil,
        interactive: Bool = false, stdout: @escaping Reader, stderr: @escaping Reader
    ) async throws -> Int32 {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                DispatchQueue.global(qos: .userInitiated).async {
                    do {
                        let pipes = (Pipe(), Pipe(), Pipe())
                        let child = try self.start(binary.path, args, environment, pipes)
                        let readers = DispatchGroup()
                        for (pipe, consume) in [(pipes.1, stdout), (pipes.2, stderr)] {
                            readers.enter()
                            DispatchQueue.global().async {
                                consume(pipe.fileHandleForReading)
                                readers.leave()
                            }
                        }
                        if !interactive {
                            let handle = pipes.0.fileHandleForWriting
                            if let input { try? handle.write(contentsOf: input) }
                            try? handle.close()
                        }
                        var status: Int32 = 0
                        var waited: pid_t
                        repeat { waited = waitpid(child, &status, 0) } while waited == -1 && errno == EINTR
                        readers.wait()
                        self.lock.withLock {
                            self.pid = 0
                            self.writer = nil
                        }
                        self.escalation.wait()
                        if self.lock.withLock({ self.cancelled }) { throw CancellationError() }
                        guard waited == child else { throw Problem("Cannot wait for port-factory") }
                        continuation.resume(
                            returning: status == 0 ? 0 : (status & 127 == 0 ? status >> 8 : 128 + (status & 127)))
                    } catch { continuation.resume(throwing: error) }
                }
            }
        } onCancel: {
            self.cancel()
        }
    }

    private func start(
        _ exe: String, _ args: [String], _ environment: [String: String], _ pipes: (Pipe, Pipe, Pipe)
    ) throws -> pid_t {
        func check(_ result: Int32) throws {
            if result != 0 { throw NSError(domain: NSPOSIXErrorDomain, code: Int(result)) }
        }
        var actions: posix_spawn_file_actions_t?
        var attr: posix_spawnattr_t?
        try check(posix_spawn_file_actions_init(&actions))
        defer { posix_spawn_file_actions_destroy(&actions) }
        try check(posix_spawnattr_init(&attr))
        defer { posix_spawnattr_destroy(&attr) }
        try check(posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_SETPGROUP | POSIX_SPAWN_CLOEXEC_DEFAULT)))
        try check(posix_spawnattr_setpgroup(&attr, 0))
        let ends = [pipes.0.fileHandleForReading, pipes.1.fileHandleForWriting, pipes.2.fileHandleForWriting]
        for (fd, end) in ends.enumerated() {
            try check(posix_spawn_file_actions_adddup2(&actions, end.fileDescriptor, Int32(fd)))
        }
        let stdin = pipes.0.fileHandleForWriting
        _ = fcntl(stdin.fileDescriptor, F_SETNOSIGPIPE, 1)
        var argv = ([exe] + args).map { strdup($0) } + [nil]
        var envp = environment.map { strdup("\($0.key)=\($0.value)") } + [nil]
        defer { for item in argv + envp { free(item) } }
        return try lock.withLock {
            if cancelled { throw CancellationError() }
            var child: pid_t = 0
            try check(posix_spawn(&child, exe, &actions, &attr, &argv, &envp))
            pid = child
            writer = stdin
            for end in ends { try? end.close() }
            return child
        }
    }
}
