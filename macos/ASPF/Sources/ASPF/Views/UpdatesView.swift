import SwiftUI

struct Updates: Decodable {
    struct Current: Decodable { let appVersion: String, sdkVersion: String? }
    struct Latest: Decodable {
        struct Runtime: Decodable { let sdkVersion: String, sha256: String }
        let version: String, releaseUrl: String, runtimeSdk: Runtime?
        let signed: Bool, notarized: Bool
    }
    let status: String, current: Current, latest: Latest?
}

struct UpdatesView: View {
    private struct Installation: Decodable { let path: String, sdkVersion: String }
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var result: Updates?
    @State private var failure: String?
    @State private var archive: URL?
    @State private var digest = ""
    @State private var busy = false
    @State private var installed: Installation?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("ASPF Updates").font(.title2.bold())
            if busy { ProgressView().controlSize(.small) }
            Notice(message: failure)
            if let result {
                Text(result.status.replacingOccurrences(of: "_", with: " ").capitalized)
                Text("Installed ASPF \(result.current.appVersion) · SDK \(result.current.sdkVersion ?? "none")")
                if let release = result.latest {
                    Text("Latest ASPF \(release.version) · SDK \(release.runtimeSdk?.sdkVersion ?? "none")")
                    if !release.signed || !release.notarized {
                        Text("This release lacks signing or notarization.").foregroundStyle(.orange)
                    }
                    if let url = URL(string: release.releaseUrl), url.scheme == "https", url.host != nil {
                        Link("Open Release Page", destination: url)
                    }
                }
            }
            Divider()
            if let installed {
                Text("Installed SDK \(installed.sdkVersion)").font(.headline)
                Text(installed.path).textSelection(.enabled)
                Button("Use This SDK") {
                    model.settings.value.custom = installed.path
                    model.refresh()
                    dismiss()
                }.disabled(model.queue.active != nil)
            } else {
                Button("Install Runtime SDK Archive…") {
                    let panel = NSOpenPanel()
                    panel.allowedContentTypes = [.gzip]
                    if panel.runModal() == .OK { archive = panel.url }
                }.disabled(busy)
                if let archive {
                    Text(archive.lastPathComponent)
                    Text("Paste the SHA-256 from a trusted release before installing.")
                    TextField("SHA-256", text: $digest).textFieldStyle(.roundedBorder)
                    Button("Verify and Install") {
                        let hash = digest.trimmingCharacters(in: .whitespacesAndNewlines)
                        busy = true
                        failure = nil
                        Task {
                            defer { busy = false }
                            do {
                                installed = try await model.read([
                                    "sdk-install-update", "--archive", archive.path, "--sha256", hash,
                                ])
                            } catch { failure = error.localizedDescription }
                        }
                    }.disabled(busy || digest.isEmpty)
                }
            }
            HStack {
                Spacer()
                Button("Done") { dismiss() }.keyboardShortcut(.cancelAction).disabled(busy)
            }
        }.padding(24).frame(width: 480).interactiveDismissDisabled(busy)
            .task {
                busy = true
                defer { busy = false }
                let info = Bundle.main.infoDictionary ?? [:]
                var args = ["check-updates"]
                if let version = (info["ASPFVersion"] ?? info["CFBundleShortVersionString"]) as? String {
                    args += ["--app-version", version]
                }
                if let url = info["ASPFUpdateURL"] as? String { args += ["--manifest-url", url] }
                do { result = try await model.read(args) } catch { failure = error.localizedDescription }
            }
    }
}
