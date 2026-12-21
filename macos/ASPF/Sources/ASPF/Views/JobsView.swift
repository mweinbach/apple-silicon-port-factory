import SwiftUI

struct JobsView: View {
    let queue: JobManager
    var body: some View {
        List {
            ForEach(queue.jobs.sorted { a, b in a.pending && !b.pending }) { job in
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        Pill(name: job.state.rawValue)
                        Text(job.kind.title).bold()
                        Text(job.target).lineLimit(1).truncationMode(.middle).help(job.target)
                        Spacer()
                        if job.pending {
                            Button("Cancel") { queue.cancel(job.id) }
                        } else if job.state != .completed {
                            Button("Retry") { queue.enqueue(job.kind, job.target, job.args) }
                        }
                    }
                    if job.state == .running {
                        let e = queue.progress
                        ProgressView(value: e?.percent, total: 100)
                        HStack {
                            Text([e?.phase, e?.message].compactMap { $0 }.joined(separator: " · "))
                            Spacer()
                            if let n = e?.percent { Text("\(n,specifier:"%.1f")%") }
                            if let n = e?.bytesDone { Text(bytes(n) + " / " + (e?.bytesTotal.map(bytes) ?? "—")) }
                        }.font(.caption)
                    }
                    Notice(message: job.error)
                    if job.state != .queued { JobLog(job: job, tail: queue.lines[job.id], queue: queue) }
                }.padding(.vertical, 10)
            }
        }.overlay {
            if queue.jobs.isEmpty {
                ContentUnavailableView(
                    "No jobs", systemImage: "arrow.down.circle",
                    description: Text("Start a download or build from your library."))
            }
        }
        .toolbar { Button("Clear Finished") { queue.clear() }.disabled(!queue.ready) }
    }
}
struct JobLog: View {
    let job: Job, tail: [String]?, queue: JobManager
    @State private var expanded = false
    @State private var history = ""
    nonisolated func readLog(full: Bool) async throws -> String {
        let file = try FileHandle(forReadingFrom: job.log)
        defer { try? file.close() }
        if !full {
            let size = try file.seekToEnd()
            if size > 128 * 1024 { try file.seek(toOffset: size - 128 * 1024) }
        }
        return String(decoding: try file.readToEnd() ?? Data(), as: UTF8.self)
    }
    var body: some View {
        DisclosureGroup(job.kind == .verifyBundle ? "Verification report" : "Log", isExpanded: $expanded) {
            HStack {
                Button("Copy Log") {
                    Task {
                        do {
                            let text = try await readLog(full: true)
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(text, forType: .string)
                        } catch { queue.problem = error.localizedDescription }
                    }
                }
                Button("Reveal Log") { reveal(job.log.path) }
                Spacer()
            }
            ScrollView([.horizontal, .vertical]) {
                Text(verbatim: history.isEmpty ? (tail?.joined(separator: "\n") ?? "") : history).font(
                    .caption.monospaced()
                ).textSelection(
                    .enabled)
            }.frame(height: 210)
        }.task(id: "\(expanded)-\(job.state)") {
            if expanded && !job.pending {
                history = (try? await readLog(full: job.kind == .verifyBundle)) ?? "No log available"
            }
        }
    }
}

extension Job.Kind {
    var title: String {
        switch self {
        case .download, .verify, .update, .uninstall: rawValue.capitalized
        case .installTool: "Install tool"
        case .installMsc: "Install Metal Shader Converter"
        case .captureShaders: "Capture shaders"
        case .buildMacOS: "Build for macOS"
        case .buildIOS: "Build for iOS"
        case .installIOS: "Install on device"
        case .exportBundle: "Export bundle"
        case .verifyBundle: "Verify bundle"
        }
    }
}
