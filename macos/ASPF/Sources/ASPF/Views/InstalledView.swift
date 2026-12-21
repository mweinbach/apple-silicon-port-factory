import SwiftUI

struct InstalledView: View {
    @Environment(Model.self) var model
    @State private var deleting: Product?
    @State private var install: Product?
    var body: some View {
        List {
            Notice(message: model.productsError)
            ForEach(model.products) { app in
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        Image(systemName: app.mac ? "macwindow" : "iphone")
                        Text(app.name).font(.title3.bold())
                        Text(app.platform).foregroundStyle(.tint)
                        Spacer()
                        Text(app.signing).foregroundStyle(.secondary)
                    }
                    Text([app.bundleId, bytes(app.sizeBytes), app.runtime].joined(separator: " · "))
                    Text(app.path).font(.caption.monospaced()).textSelection(.enabled)
                    if let job = model.queue.jobs.last(where: { $0.target == app.path && $0.kind == .verifyBundle }
                    ) {
                        VerificationSummary(job: job, mac: app.mac)
                    }
                    HStack {
                        if app.mac {
                            Button("Launch") {
                                NSWorkspace.shared.openApplication(
                                    at: URL(filePath: app.path), configuration: .init()
                                ) { _, error in
                                    if let error {
                                        Task { @MainActor in model.queue.problem = error.localizedDescription }
                                    }
                                }
                            }.buttonStyle(.borderedProminent)
                        } else if app.deployable {
                            Button("Install on Device…") { install = app }
                        }
                        Button("Verify") {
                            model.submit(
                                .verifyBundle, app.path, [app.mac ? "bundle-verify" : "ios-verify", app.path])
                        }
                        Button("Reveal in Finder") { reveal(app.path) }
                        Button("Export to SSD…") {
                            if let dest = choose("Export to folder") {
                                Task {
                                    let name = URL(filePath: app.path).lastPathComponent
                                    let copy = URL(filePath: dest).appending(component: name)
                                    guard !dest.lowercased().hasSuffix(".app"), !(await Self.exists(copy)) else {
                                        model.queue.problem =
                                            "Choose a folder without an existing copy of this bundle."
                                        return
                                    }
                                    model.submit(.exportBundle, app.path, ["bundle-export", app.path, dest])
                                }
                            }
                        }
                        Spacer()
                        Button("Delete Bundle", role: .destructive) { deleting = app }.disabled(
                            model.queue.jobs.contains(where: \.pending))
                    }
                }.padding(.vertical, 12)
            }
        }.overlay {
            if model.products.isEmpty && model.productsError == nil {
                ContentUnavailableView("No built apps", systemImage: "square.stack.3d.up")
            }
        }.sheet(item: $install) { product in
            InstallView(initial: product.path).frame(width: 500).padding()
        }.confirmationDialog(
            "Move this bundle to the Trash?",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            presenting: deleting
        ) { app in
            Button("Move to Trash", role: .destructive) {
                Task {
                    do {
                        try await Self.trash(app.path)
                        model.refresh()
                    } catch { model.queue.problem = error.localizedDescription }
                }
            }
        } message: { app in
            Text(app.path)
        }
    }
    nonisolated static func exists(_ url: URL) async -> Bool {
        FileManager.default.fileExists(atPath: url.path)
    }
    nonisolated static func trash(_ path: String) async throws {
        try FileManager.default.trashItem(at: URL(filePath: path), resultingItemURL: nil)
    }
}
struct VerificationSummary: View {
    let job: Job, mac: Bool
    @State private var summary = ""
    var body: some View {
        Text(summary).font(.callout).foregroundStyle(.secondary)
            .task(id: job.state) { summary = await Self.read(job, mac) }
    }
    nonisolated static func read(_ job: Job, _ mac: Bool) async -> String {
        guard let data = try? Data(contentsOf: job.log) else { return "" }
        if mac, let r = try? Envelope<Verification>.parse(data).data?.bundles.first {
            return ["Steam IPC · " + r.steamIpc, r.gpuFamily, r.checks.first { $0.name == "msc_mode" }?.detail]
                .compactMap { $0 }.joined(separator: "   ")
        }
        struct IOS: Decodable { let gpuFamily: String? }
        return (try? Envelope<IOS>.parse(data).data?.gpuFamily) ?? ""
    }
}
