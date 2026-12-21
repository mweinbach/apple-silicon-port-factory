import SwiftUI

struct SetupView: View {
    @Environment(Model.self) private var model
    var body: some View {
        Section("Runtime SDK") {
            Notice(message: model.setupError)
            if let sdk = model.sdk {
                LabeledContent("Version \(sdk.sdkVersion)", value: sdk.verified ? "Verified" : sdk.mode)
                Text([sdk.gitCommit, sdk.shaderNamespace].compactMap { $0 }.joined(separator: "\n")).font(
                    .callout.monospaced()
                ).textSelection(.enabled)
                LabeledContent("Targets", value: sdk.targets.joined(separator: ", "))
            }
            Button("Choose Runtime SDK…") {
                if let path = choose("Choose a trusted Runtime SDK") {
                    model.settings.value.custom = path
                    model.refresh()
                }
            }
            if !model.prefs.custom.isEmpty {
                Text("Custom SDK · \(model.prefs.custom)").textSelection(.enabled)
                Button("Reset Custom SDK") {
                    model.settings.value.custom = ""
                    model.refresh()
                }
            }
            Text("A selected SDK overrides the bundled Runtime. Choose only trusted SDKs.").foregroundStyle(.secondary)
            Button("Choose Storage Folder…") {
                if let path = choose("Managed games") {
                    model.settings.value.games = path
                    model.refresh()
                }
            }
            Text(model.prefs.games).font(.caption)
        }
        Section("Prerequisites") {
            ForEach(model.setup?.prerequisites ?? []) { row in
                HStack {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(row.name).bold()
                        Text(row.requiredFor.joined(separator: ", ")).font(.caption).foregroundStyle(.secondary)
                        if let version = row.version { Text(version).font(.caption) }
                        if row.status != "ok" {
                            Text([row.detail, row.remediation].filter { !$0.isEmpty }.joined(separator: "\n"))
                                .textSelection(.enabled)
                        }
                    }
                    Spacer()
                    Pill(name: row.status)
                    if ["depot_downloader", "legendary"].contains(row.id), row.status != "ok" {
                        Button("Install") {
                            model.queue.enqueue(
                                .installTool, row.name,
                                [
                                    "store", "install-tool", row.id.replacingOccurrences(of: "_", with: "-"),
                                    "--progress-json",
                                ])
                        }.disabled(model.queue.jobs.contains { $0.pending && $0.target == row.name })
                    }
                }
            }
            if let job = model.queue.active {
                Text(job.target)
                ProgressView(value: model.queue.progress?.percent, total: 100)
            }
            Button("Install Apple MSC .pkg…") {
                if let path = choose("Apple Metal Shader Converter", type: "pkg") {
                    model.queue.enqueue(.installMsc, path, ["install-msc", path])
                }
            }
            Button("Check Again") { model.refresh() }
        }
    }
}
