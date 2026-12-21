import SwiftUI
import UniformTypeIdentifiers

enum Page: String, CaseIterable, Identifiable {
    case library = "Library"
    case installed = "Installed"
    case jobs = "Downloads & Builds"
    case devices = "Devices"
    case storage = "Storage"
    case settings = "Settings"
    var id: Self { self }
    var icon: String {
        switch self {
        case .library: "books.vertical"
        case .installed: "square.stack.3d.up"
        case .jobs: "arrow.down.circle"
        case .devices: "iphone.and.ipad"
        case .storage: "internaldrive"
        case .settings: "gearshape"
        }
    }
}
@MainActor @Observable final class Model {
    var page: Page = .library
    var revision = 0
    let settings: AppSettings
    let queue: JobManager
    var setup: Setup?
    var sdk: SDK?
    var setupError: String?
    var onboarding = false
    var showUpdates = false
    var local: [Game] = []
    var products: [Product] = []
    var devices: [Devices.Device] = []
    var identities: [Identities.Identity] = []
    var deviceError: String?
    var identityError: String?
    var productsError: String?
    var login: ProcessGroupRunner?
    var prefs: Preferences { settings.value }
    var teams: [String] { Array(Set(identities.flatMap(\.teamIds))).sorted() }
    init() {
        let settings = AppSettings()
        self.settings = settings
        queue = JobManager(settings: settings)
    }
    func read<T: Decodable & Sendable>(_ args: [String]) async throws -> T {
        try await prefs.client().read(args)
    }
    func refresh() { revision += 1 }
    func inventory() async {
        async let setupResult: Setup = read(["setup-check"])
        async let sdkResult: SDK = read(["sdk-info"])
        async let productsResult: Products = read(
            ["bundles"] + ([prefs.apps] + prefs.extraFolders).flatMap { ["--dir", $0] })
        async let deviceResult: Devices = read(["ios-devices"])
        async let signing: Identities = read(["ios-identities"])
        do {
            setup = try await setupResult
            setupError = nil
        } catch {
            setup = nil
            setupError = error.localizedDescription
        }
        do { sdk = try await sdkResult } catch {
            sdk = nil
            setupError = error.localizedDescription
        }
        if !UserDefaults.standard.bool(forKey: "didShowSetup") && !Task.isCancelled {
            onboarding =
                setup == nil
                || setup?.prerequisitesForSetup.contains { $0.status != "ok" && !$0.requiredFor.isEmpty } == true
            UserDefaults.standard.set(true, forKey: "didShowSetup")
        }
        do {
            products = try await productsResult.bundles.filter { $0.runtime != "unknown" }
            productsError = nil
        } catch {
            products = []
            productsError = error.localizedDescription
        }
        do {
            devices = try await deviceResult.devices.filter {
                $0.fidelity == "physical" && ["iOS", "iPadOS"].contains($0.platform)
            }
            deviceError = nil
        } catch {
            devices = []
            deviceError = error.localizedDescription
        }
        do {
            identities = try await signing.identities
            identityError = nil
        } catch {
            identities = []
            identityError = error.localizedDescription
        }
    }
    func submit(_ kind: Job.Kind, _ target: String, _ args: [String]) {
        queue.enqueue(kind, target, args)
        page = .jobs
    }
}

@MainActor final class Delegate: NSObject, NSApplicationDelegate {
    let model = Model()
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if model.queue.active != nil || model.login != nil {
            let alert = NSAlert()
            alert.messageText = "Cancel active work and quit ASPF?"
            alert.informativeText = "Queued jobs will resume when you reopen ASPF."
            alert.addButton(withTitle: "Keep Working")
            alert.addButton(withTitle: "Cancel and Quit")
            if alert.runModal() != .alertSecondButtonReturn { return .terminateCancel }
        }
        Task {
            model.login?.cancel()
            await model.queue.shutdown()
            while model.login != nil { try? await Task.sleep(for: .milliseconds(50)) }
            sender.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }
}

@main struct ASPFApp: App {
    @NSApplicationDelegateAdaptor(Delegate.self) var delegate
    var body: some Scene {
        Window("ASPF", id: "main") {
            Root(model: delegate.model).environment(delegate.model)
        }.defaultSize(width: 1210, height: 790)
            .commands {
                CommandGroup(after: .appInfo) {
                    Button("Check for Updates…") { delegate.model.showUpdates = true }
                }
                CommandGroup(replacing: .appSettings) {
                    Button("Settings…") { delegate.model.page = .settings }.keyboardShortcut(",")
                }
            }
    }
}
struct Root: View {
    @Bindable var model: Model
    var body: some View {
        NavigationSplitView {
            List(Page.allCases, selection: $model.page) { page in
                Label(page.rawValue, systemImage: page.icon)
                    .badge(page == .jobs ? model.queue.jobs.filter(\.pending).count : 0)
            }.navigationSplitViewColumnWidth(min: 195, ideal: 215)
                .safeAreaInset(edge: .bottom) {
                    if let job = model.queue.active {
                        Button {
                            model.page = .jobs
                        } label: {
                            VStack(alignment: .leading) {
                                Text(job.target).lineLimit(1).font(.caption)
                                ProgressView(value: model.queue.progress?.percent, total: 100).controlSize(.small)
                            }.padding()
                        }.buttonStyle(.plain)
                    }
                }
        } detail: {
            VStack(spacing: 0) {
                if let reason = model.setupError, model.page != .settings {
                    HStack {
                        Label(reason, systemImage: "exclamationmark.triangle")
                        Spacer()
                        Button("Setup…") { model.onboarding = true }
                    }.padding().background(.orange.opacity(0.12))
                }
                switch model.page {
                case .library: LibraryView()
                case .installed: InstalledView()
                case .jobs: JobsView(queue: model.queue)
                case .devices: DevicesView()
                case .storage: StorageView()
                case .settings: SettingsView(settings: model.settings)
                }
            }.navigationTitle(model.page.rawValue)
                .toolbar {
                    Button("Refresh", systemImage: "arrow.clockwise") { model.refresh() }.keyboardShortcut("r")
                }
        }
        .frame(minWidth: 1100, minHeight: 700)
        .task { if !model.queue.ready { await model.queue.load() } }
        .task(id: model.revision) { await model.inventory() }
        .onChange(of: model.queue.finished) { model.refresh() }
        .sheet(isPresented: $model.showUpdates) { UpdatesView().environment(model) }
        .sheet(isPresented: $model.onboarding) {
            VStack {
                HStack {
                    Text("Set up ASPF").font(.title.bold())
                    Spacer()
                    Button("Done") { model.onboarding = false }.keyboardShortcut(.defaultAction)
                }
                Form { SetupView() }.formStyle(.grouped)
            }.padding().frame(width: 700, height: 630)
        }
        .alert(
            "ASPF",
            isPresented: Binding(
                get: { model.queue.problem != nil }, set: { if !$0 { model.queue.problem = nil } })
        ) {
            Button("OK") {}
        } message: {
            Text(model.queue.problem ?? "")
        }
    }
}

@MainActor func choose(_ title: String, type: String? = nil) -> String? {
    let panel = NSOpenPanel()
    panel.title = title
    panel.canChooseFiles = type != nil
    panel.canChooseDirectories = type == nil
    panel.canCreateDirectories = type == nil
    if let type, let allowed = UTType(filenameExtension: type) { panel.allowedContentTypes = [allowed] }
    return panel.runModal() == .OK ? panel.url?.path : nil
}
@MainActor func reveal(_ path: String) {
    NSWorkspace.shared.activateFileViewerSelecting([URL(filePath: path)])
}
func bytes(_ n: Int64) -> String { ByteCountFormatter.string(fromByteCount: n, countStyle: .file) }

struct Pill: View {
    let name: String
    var color: Color {
        switch name.lowercased() {
        case "ok", "verified", "completed": .green
        case "playable": .teal
        case "boots", "running": .blue
        case "experimental", "interrupted", "missing": .orange
        case "blocked", "failed", "incompatible": .red
        default: .secondary
        }
    }
    var body: some View {
        Text(name.capitalized).font(.caption.bold()).foregroundStyle(color).padding(.horizontal, 8).padding(
            .vertical, 4
        ).background(color.opacity(0.12), in: Capsule())
    }
}
struct Notice: View {
    let message: String?
    var body: some View {
        if let message {
            Label(message, systemImage: "exclamationmark.triangle").foregroundStyle(.orange).textSelection(
                .enabled)
        }
    }
}
struct FolderField: View {
    let label: String
    @Binding var path: String
    var body: some View {
        LabeledContent(label) {
            Text(path).lineLimit(1).truncationMode(.middle).help(path)
            Button("Choose…") { if let value = choose(label) { path = value } }
        }
    }
}
struct GPU: View {
    @Binding var value: String
    var body: some View {
        Picker("GPU family", selection: $value) {
            ForEach(["apple7", "apple8", "apple9"], id: \.self) { Text($0) }
        }
    }
}
struct ProfilePicker: View {
    @Binding var value: String
    var body: some View {
        Picker("iOS profile", selection: $value) {
            ForEach(["full", "balanced", "compact"], id: \.self) { Text($0.capitalized) }
        }
    }
}
