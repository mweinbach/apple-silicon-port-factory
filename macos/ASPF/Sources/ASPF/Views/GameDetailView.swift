import SwiftUI

extension Game {
    var filename: String {
        let label = name.replacingOccurrences(of: "/", with: "-").replacingOccurrences(of: ":", with: "-")
        return store == "local" ? label : "\(label) (\(store) \(appId.replacingOccurrences(of:"/",with:"-")))"
    }
    func output(_ folder: String, ios: Bool) -> String {
        URL(filePath: folder).appending(path: filename + (ios ? " iOS.app" : ".app")).path
    }
}
struct GameDetailView: View {
    let game: Game
    @Environment(Model.self) var model
    @State private var report: Platforms?
    @State private var failure: String?
    @State private var sheet: String?
    @State private var update: String?
    @State private var uninstall = false
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                HStack(spacing: 14) {
                    AsyncImage(url: game.art) { phase in
                        if let image = phase.image {
                            image.resizable().scaledToFill()
                        } else {
                            Image(systemName: "gamecontroller.fill").font(.largeTitle).foregroundStyle(.tint)
                        }
                    }.frame(width: 80, height: 80).background(.quaternary, in: RoundedRectangle(cornerRadius: 16))
                        .clipShape(RoundedRectangle(cornerRadius: 16))
                    VStack(alignment: .leading) {
                        Text(game.name).font(.title.bold())
                        Text(
                            [game.store.capitalized, game.appId, game.version, game.buildId].compactMap { $0 }
                                .joined(separator: " · ")
                        ).foregroundStyle(.secondary)
                    }
                }
                if let path = game.installPath {
                    Text(path).font(.callout.monospaced()).textSelection(.enabled)
                    if game.store != "local" {
                        HStack {
                            Button("Verify") { transfer(.verify) }
                            Button("Check Update") { check() }
                            Button("Apply Update") { transfer(.update) }
                            Button("Uninstall", role: .destructive) { uninstall = true }
                        }
                        if let update { Text(update) }
                    }
                    GroupBox("Build") {
                        VStack(alignment: .leading, spacing: 10) {
                            HStack {
                                Button("Build macOS .app…") { sheet = "macOS" }.buttonStyle(.borderedProminent)
                                Button("Build for iOS…") { sheet = "iOS" }
                            }
                            Button("Capture Shaders on Mac…") { sheet = "capture" }
                            Text("Record gameplay in an unsealed Mac app before building for iOS.")
                                .foregroundStyle(.secondary)
                        }.frame(maxWidth: .infinity, alignment: .leading).padding(8)
                    }
                } else {
                    Button("Download…") { sheet = "download" }.buttonStyle(.borderedProminent)
                }
                Divider()
                Text("Compatibility").font(.title2.bold())
                Notice(message: failure)
                if report == nil && failure == nil { ProgressView("Inspecting game…").controlSize(.small) }
                if let ratings = report ?? game.compatibility {
                    rating("macOS", ratings.macos)
                    rating("iOS", ratings.ios)
                }
            }.padding(24).frame(maxWidth: .infinity, alignment: .leading)
        }.task(id: model.revision) {
            do {
                report = try await model.read(
                    ["compatibility", game.source] + (game.store == "local" ? [] : ["--store", game.store]))
                failure = nil
            } catch { failure = error.localizedDescription }
        }.confirmationDialog("Uninstall \(game.name)?", isPresented: $uninstall) {
            Button("Uninstall", role: .destructive) { transfer(.uninstall) }
        } message: {
            Text("The store installation will be removed. Saves under PortFactory/Containers/ are preserved.")
        }
        .sheet(isPresented: Binding(get: { sheet != nil }, set: { if !$0 { sheet = nil } })) {
            if sheet == "download" {
                DownloadSheet(game: game)
            } else if sheet == "capture" {
                CaptureSheet(game: game)
            } else {
                BuildSheet(
                    game: game, ios: sheet == "iOS",
                    vulkan: report?.ios.graphicsApis.contains(where: { $0.lowercased().contains("vulkan") })
                        == true)
            }
        }
    }
    func transfer(_ kind: Job.Kind) {
        model.submit(kind, game.id, ["store", kind.rawValue] + game.maintenance + ["--progress-json"])
    }
    func check() {
        update = "Checking…"
        Task {
            do {
                let result: Update = try await model.read(
                    ["store", "update"] + game.maintenance + ["--check-only"])
                update = result.updateAvailable ? "Update available" : "Up to date"
            } catch { update = error.localizedDescription }
        }
    }
    func rating(_ label: String, _ r: Rating) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(label).font(.headline)
                Pill(name: r.tier)
            }
            ForEach(r.reasons, id: \.self) { Text($0) }
            if !r.blockers.isEmpty {
                Text("Blockers · " + r.blockers.joined(separator: ", ")).foregroundStyle(.red)
            }
            if !r.graphicsApis.isEmpty { Text("Graphics · " + r.graphicsApis.joined(separator: ", ")) }
            if let c = r.importCoverage {
                Text("Imports resolved · \(c.resolved) / \(c.total)").foregroundStyle(.secondary)
            }
            if let e = r.evidence {
                Text(
                    [
                        e.source, e.hardware, "ASPF " + e.aspfVersion, e.gameVersion, e.buildId,
                        e.unimplementedInstructionCount.map { "\($0) skipped" },
                    ].compactMap { $0 }.joined(separator: " · ")
                ).font(.caption).textSelection(.enabled)
            }
        }
    }
}
