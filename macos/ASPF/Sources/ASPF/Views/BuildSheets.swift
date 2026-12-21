import SwiftUI

struct DownloadSheet: View {
    let game: Game
    @Environment(Model.self) var model
    @Environment(\.dismiss) var dismiss
    @State private var dlcs: [DLCs.DLC] = []
    @State private var selected: Set<String> = []
    @State private var branch = "public"
    @State private var overlay = false
    @State private var failure: String?
    var body: some View {
        VStack {
            Text("Download \(game.name)").font(.title2)
            Form {
                if game.store == "steam" {
                    TextField("Branch", text: $branch)
                } else {
                    Toggle("Include EOS overlay", isOn: $overlay)
                }
                Section("Optional DLC") {
                    Notice(message: failure)
                    ForEach(dlcs, id: \.appId) { item in
                        Toggle(
                            item.title ?? item.appId,
                            isOn: Binding(
                                get: { selected.contains(item.appId) },
                                set: { on in
                                    if on { selected.insert(item.appId) } else { selected.remove(item.appId) }
                                }))
                    }
                }
            }.formStyle(.grouped)
            HStack {
                Button("Cancel") { dismiss() }
                Spacer()
                Button("Download") {
                    var args =
                        ["store", "download"] + game.storeArgs + [
                            "--progress-json", "--out",
                            URL(filePath: model.prefs.games).appending(path: game.store).appending(
                                component: game.appId
                            ).path,
                        ]
                    if game.store == "steam" { args += ["--branch", branch] }
                    if overlay { args += ["--with-eos-overlay"] }
                    args += selected.sorted().flatMap { ["--dlc", $0] }
                    dismiss()
                    model.submit(.download, game.id, args)
                }.keyboardShortcut(.defaultAction)
            }
        }.padding().frame(width: 480, height: 390)
            .task {
                do {
                    let result: DLCs = try await model.read(["store", "dlc"] + game.storeArgs)
                    dlcs = result.dlcs ?? []
                } catch { failure = error.localizedDescription }
            }
    }
}
struct CaptureSheet: View {
    let game: Game
    @Environment(Model.self) var model
    @Environment(\.dismiss) var dismiss
    @State private var source = ""
    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Capture shaders").font(.title2.bold())
            Text(
                "Launch an unsealed build or a game manifest. Play through representative scenes, then quit to finish recording."
            )
            Text(source).font(.callout.monospaced())
            HStack {
                Button("Choose Mac App…") { if let p = choose("Unsealed app", type: "app") { source = p } }
                Button("Choose game.toml…") { if let p = choose("Game manifest", type: "toml") { source = p } }
            }
            HStack {
                Button("Cancel") { dismiss() }
                Spacer()
                Button("Capture Shaders on Mac") {
                    dismiss()
                    model.submit(
                        .captureShaders, source,
                        ["capture-shaders", source]
                            + (source.hasSuffix(".app") ? [] : ["--out", game.source + "/ShaderCache"]))
                }.keyboardShortcut(.defaultAction)
            }
        }.padding(24).frame(width: 520).onAppear { source = model.macApp(game) ?? game.source + "/game.toml" }
    }
}
extension Model {
    func macApp(_ game: Game) -> String? {
        products.first { $0.mac && URL(filePath: $0.path).lastPathComponent == game.filename + ".app" }?.path
    }
}
struct BuildSheet: View {
    let game: Game, ios: Bool, vulkan: Bool
    @Environment(Model.self) var model
    @Environment(\.dismiss) var dismiss
    @State private var folder = ""
    @State private var gpu = ""
    @State private var profile = ""
    @State private var team = ""
    @State private var device = ""
    @State private var molten = ""
    @State private var capture = ""
    @State private var sealed = false
    @State private var ipc = false
    @State private var memory = false
    @State private var estimate: Estimate?
    @State private var inspection: Capture?
    @State private var planError: String?
    @State private var captureError: String?
    @State private var replace = false
    var output: String { game.output(folder, ios: ios) }
    var args: [String] {
        var a = [ios ? "ios-bundle" : "steam-convert", game.source, "--out", output]
        if ios {
            a += [
                "--target", "device", "--release", "--profile", profile, "--gpu-family", gpu, "--from-mac-capture",
                capture,
            ]
            if !team.isEmpty { a += ["--team", team] }
            if !molten.isEmpty { a += ["--moltenvk", molten] }
            if memory { a += ["--memory-entitlements"] }
            if !device.isEmpty { a += ["--device", device, "--install"] }
        } else if sealed {
            a += ["--precompiled-shaders", "--gpu-family", gpu]
            if let dir = inspection?.sources.pipelines.first { a += ["--pso-manifest", dir] }
            if let dir = inspection?.sources.shaders.first { a += ["--shader-manifest", dir] }
        } else if ipc && game.store == "steam" {
            a += ["--allow-steam-ipc"]
        }
        return a
    }
    var body: some View {
        VStack {
            Text("Build \(game.name) for \(ios ? "iOS" : "macOS")").font(.title2.bold())
            Form {
                Section("Destination") {
                    FolderField(label: "Output folder", path: $folder)
                    Text(output).font(.caption).textSelection(.enabled)
                    if !ios {
                        Toggle("Sealed build with precompiled shaders", isOn: $sealed)
                        if !sealed {
                            Text("The built-in shader converter uses Xcode’s Metal tools as you play.")
                                .foregroundStyle(.secondary)
                        }
                        if !sealed && game.store == "steam" {
                            Toggle("Allow Steam IPC", isOn: $ipc)
                            Text(
                                "Disables Hardened Runtime library validation for the runner. Other third-party libraries can also load."
                            ).foregroundStyle(.orange)
                        }
                    }
                }
                if ios || sealed { captureOptions }
                if ios { iosOptions }
                Section("Estimated storage") {
                    Notice(message: planError)
                    if let e = estimate {
                        LabeledContent("Payload", value: bytes(e.optimizedOutputBytes))
                        LabeledContent(
                            "Peak extra space · \(bytes(e.destinationFreeBytes)) free",
                            value: bytes(e.peakAdditionalBytes))
                        if !e.fitsEstimate { Notice(message: "Insufficient estimated space") }
                        Text(e.scope).font(.caption)
                    } else if planError == nil {
                        ProgressView().controlSize(.small)
                    }
                }
            }.formStyle(.grouped)
            HStack {
                Button("Cancel") { dismiss() }
                Spacer()
                Button(device.isEmpty ? "Build" : "Build & Install on Device") {
                    let path = output
                    Task {
                        let exists = await Self.exists(path)
                        guard output == path else { return }
                        if exists { replace = true } else { submit() }
                    }
                }.keyboardShortcut(.defaultAction)
                    .disabled(
                        estimate == nil
                            || (ios && (inspection?.iosSupported ?? 0 == 0 || inspection?.issues.isEmpty != true))
                            || (sealed
                                && (inspection?.sources.pipelines.count != 1
                                    || (inspection?.sources.shaders.count ?? 0) > 1))
                    )
            }
        }.frame(width: 620, height: 625).padding()
            .confirmationDialog("Replace the existing bundle at \(output)?", isPresented: $replace) {
                Button("Replace", role: .destructive) { submit() }
            }
            .onAppear {
                let defaults = model.prefs
                folder = defaults.apps
                gpu = defaults.gpu
                profile = defaults.profile
                team = defaults.team
                capture = model.macApp(game) ?? game.source
            }
            .task(id: "\(ios || sealed)\(capture)") {
                inspection = nil
                captureError = nil
                guard (ios || sealed) && !capture.isEmpty else { return }
                do { inspection = try await model.read(["shader-capture-inspect", capture]) } catch {
                    if !Task.isCancelled { captureError = error.localizedDescription }
                }
            }
            .task(id: args) {
                estimate = nil
                planError = nil
                guard !folder.isEmpty else { return }
                do {
                    try await Task.sleep(for: .milliseconds(220))
                    estimate = try await model.read(
                        ios ? args + ["--plan"] : ["estimate-storage", game.source, "--out", output])
                } catch { if !Task.isCancelled { planError = error.localizedDescription } }
            }
    }
    var captureOptions: some View {
        Section("Shader capture") {
            GPU(value: $gpu)
            FolderField(label: "Mac capture", path: $capture)
            Button("Use Mac App…") { if let p = choose("Mac app", type: "app") { capture = p } }
            Notice(message: captureError)
            if let c = inspection {
                Text("\(c.psoRecipes) pipeline recipes · \(c.standaloneRequests) standalone requests")
                Text("iOS · \(c.iosSupported) supported · \(c.iosUnsupported) unsupported")
                if !ios && (c.sources.pipelines.count != 1 || c.sources.shaders.count > 1) {
                    Notice(message: "Choose a single pipeline manifest and at most one shader manifest.")
                }
                ForEach(c.issues.keys.sorted(), id: \.self) { Text($0).foregroundStyle(.orange) }
            }
        }
    }
    var iosOptions: some View {
        Section("iOS deployment") {
            ProfilePicker(value: $profile)
            if vulkan { Notice(message: "Vulkan detected. Choose an iOS MoltenVK library.") }
            HStack {
                Button("Choose MoltenVK…") { if let p = choose("iOS MoltenVK", type: "dylib") { molten = p } }
                Text(molten).lineLimit(1).truncationMode(.middle)
                if !molten.isEmpty { Button("Clear") { molten = "" } }
            }
            Notice(message: model.identityError)
            Picker("Development team", selection: $team) {
                Text("Automatic").tag("")
                ForEach(Array(Set(model.teams + [team])).filter { !$0.isEmpty }.sorted(), id: \.self) { Text($0) }
            }
            Toggle("Extended memory entitlements", isOn: $memory)
            Text("Personal Teams cannot use extended memory entitlements.").foregroundStyle(.orange)
            DevicePicker(device: $device, empty: "Build only")
        }
    }
    nonisolated static func exists(_ path: String) async -> Bool {
        FileManager.default.fileExists(atPath: path)
    }
    func submit() {
        if folder != model.prefs.apps && !model.prefs.extraFolders.contains(folder) {
            model.settings.value.extraFolders.append(folder)
        }
        dismiss()
        model.submit(ios ? .buildIOS : .buildMacOS, output, args)
    }
}
