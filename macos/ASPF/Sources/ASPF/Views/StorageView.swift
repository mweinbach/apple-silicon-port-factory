import SwiftUI

struct StorageRow: Identifiable, Sendable {
    let name: String, url: URL, usage: String
    var id: String { name }
    static func scan(_ prefs: Preferences) async -> [Self] {
        let base = URL(filePath: prefs.games)
        var folders = [
            ("Steam", base.appending(path: "steam")), ("Epic", base.appending(path: "epic")),
            ("Built apps", URL(filePath: prefs.apps)), ("App containers", Preferences.containers),
        ]
        for extra in prefs.extraFolders where extra != prefs.apps { folders.append((extra, URL(filePath: extra))) }
        if let root = try? await RuntimeLocator.resolve(custom: prefs.custom).root {
            folders.append(("Runtime SDK", root))
        }
        var rows: [Self] = []
        for (name, folder) in folders {
            if Task.isCancelled { return [] }
            let fm = FileManager.default
            var size: Int64 = 0
            var partial = false
            let keys: Set<URLResourceKey> = [.totalFileAllocatedSizeKey, .isRegularFileKey]
            let walker = fm.enumerator(
                at: folder, includingPropertiesForKeys: Array(keys),
                errorHandler: { _, _ in
                    partial = true
                    return true
                })
            while let file = walker?.nextObject() as? URL {
                if Task.isCancelled { return [] }
                if let values = try? file.resourceValues(forKeys: keys), values.isRegularFile == true {
                    size += Int64(values.totalFileAllocatedSize ?? 0)
                }
            }
            var parent = folder
            while !fm.fileExists(atPath: parent.path) && parent.path != "/" { parent.deleteLastPathComponent() }
            let free = try? parent.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
                .volumeAvailableCapacityForImportantUsage
            let usage =
                fm.fileExists(atPath: folder.path) ? bytes(size) + (partial ? " (partial)" : "") : "Not created"
            rows.append(
                Self(name: name, url: folder, usage: usage + (free.map { " · " + bytes($0) + " available" } ?? ""))
            )
        }
        return rows
    }
    static func clear(_ root: URL = Preferences.containers) async throws {
        let fm = FileManager.default
        func directory(_ url: URL) throws -> Bool {
            let values = try url.resourceValues(forKeys: [.isSymbolicLinkKey, .isDirectoryKey])
            return values.isDirectory == true && values.isSymbolicLink != true
        }
        guard fm.fileExists(atPath: root.path), try directory(root) else { return }
        for container in try fm.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)
        where try directory(container) {
            for name in ["AotCache", "ShaderCache"] {
                let url = container.appending(path: name)
                if fm.fileExists(atPath: url.path), try directory(url) { try fm.removeItem(at: url) }
            }
        }
    }
}
struct StorageView: View {
    @Environment(Model.self) var model
    @State private var rows: [StorageRow] = []
    @State private var confirm = false
    @State private var working = false
    var body: some View {
        Form {
            Section("Allocated storage") {
                if rows.isEmpty { ProgressView("Measuring disk usage…") }
                ForEach(rows) { r in
                    HStack {
                        VStack(alignment: .leading) {
                            Text(r.name).bold()
                            Text(r.url.path).foregroundStyle(.secondary).textSelection(.enabled)
                        }
                        Spacer()
                        Text(r.usage)
                        Button("Reveal in Finder") { reveal(r.url.path) }
                    }
                }
                Text("APFS clones may share space. Folder totals can overlap.").font(.caption)
            }
            Section("Container caches") {
                Text(
                    "Close running games first. Clearing shader caches also removes recorded shader captures. Saves and drive_c are preserved."
                )
                Button("Clear Caches…", role: .destructive) { confirm = true }.disabled(
                    working || model.queue.jobs.contains(where: \.pending))
            }
        }.formStyle(.grouped)
            .task(id: model.revision) { rows = await StorageRow.scan(model.prefs) }
            .confirmationDialog("Remove AOT and shader caches, including captures?", isPresented: $confirm) {
                Button("Clear Caches", role: .destructive) {
                    working = true
                    Task {
                        defer { working = false }
                        do {
                            try await StorageRow.clear()
                            model.refresh()
                        } catch { model.queue.problem = error.localizedDescription }
                    }
                }
            }
    }
}
