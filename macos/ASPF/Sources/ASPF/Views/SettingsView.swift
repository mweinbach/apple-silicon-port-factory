import SwiftUI

struct SettingsView: View {
    @Environment(Model.self) var model
    @Bindable var settings: AppSettings
    @State private var statuses: [Store] = []
    @State private var profiles: [Store] = []
    @State private var login: String?
    @State private var failure: String?
    @State private var key = ""
    @State private var keyMessage = ""
    @State private var logout: String?
    @State private var busy = false
    var body: some View {
        Form {
            Section("Store Accounts") {
                Notice(message: failure)
                ForEach(["steam", "epic"], id: \.self) { store in
                    let status = statuses.first { $0.store == store }
                    let profile = profiles.first { $0.store == store }
                    VStack(alignment: .leading) {
                        HStack {
                            Text(store.capitalized).font(.headline)
                            Text(status?.username ?? status?.displayName ?? status?.account ?? "")
                            Spacer()
                            Text(status?.state?.replacingOccurrences(of: "_", with: " ") ?? "Unknown")
                                .foregroundStyle(.secondary)
                            Button("Sign In…") { login = store }
                            Button("Sign Out") { logout = store }
                        }
                        Notice(message: status?.warning ?? status?.warnings?.first ?? profile?.warnings?.first)
                        if let names = profile?.accounts, !names.isEmpty {
                            Menu("Active profile · \(profile?.active ?? "Unknown")") {
                                ForEach(names, id: \.self) { name in
                                    Button(name) { action(["store", "switch-account", name, "--store", store]) }
                                }
                            }.fixedSize()
                        }
                    }.disabled(busy || model.queue.active != nil || model.login != nil)
                }
                HStack {
                    SecureField("Optional Steam Web API key", text: $key)
                    Button("Save in Keychain") { save(key) }.disabled(key.isEmpty)
                    Button("Remove") { save("") }
                }
                if !keyMessage.isEmpty { Text(keyMessage) }
            }
            Section("Paths & Defaults") {
                FolderField(label: "Managed games", path: $settings.value.games)
                FolderField(label: "Built apps", path: $settings.value.apps)
                GPU(value: $settings.value.gpu)
                ProfilePicker(value: $settings.value.profile)
                TextField("Apple Development team ID", text: $settings.value.team)
                TextField("Steam username", text: $settings.value.steamUser)
                TextField("SteamID64", text: $settings.value.steamID)
            }
            Section("Dependencies & SDK") {
                Button("Check for Updates…") { model.showUpdates = true }
            }
            SetupView()
        }.formStyle(.grouped)
            .onChange(of: settings.value.apps) { model.refresh() }
            .task(id: model.revision) {
                do {
                    async let a: Stores = model.read(["store", "status", "--store", "all", "--offline"])
                    async let b: Stores = model.read(["store", "accounts", "--store", "all"])
                    (statuses, profiles) = try await (a.stores, b.stores)
                    failure = nil
                } catch { failure = error.localizedDescription }
            }
            .sheet(isPresented: Binding(get: { login != nil }, set: { if !$0 { login = nil } })) {
                if let login { SignIn(store: login) }
            }
            .confirmationDialog(
                "Remove this profile’s local credentials?",
                isPresented: Binding(get: { logout != nil }, set: { if !$0 { logout = nil } }), presenting: logout
            ) { store in
                Button("Sign Out of \(store.capitalized)", role: .destructive) {
                    action(["store", "logout", "--store", store])
                }
            }
    }
    func save(_ value: String) {
        key = ""
        Task {
            do {
                try await SteamKey.save(value)
                keyMessage = value.isEmpty ? "Key removed" : "Key saved"
            } catch { keyMessage = error.localizedDescription }
        }
    }
    func action(_ args: [String]) {
        busy = true
        Task {
            defer { busy = false }
            do {
                try await model.prefs.client().execute(args)
                if args.last == "steam" {
                    settings.value.steamUser = args[1] == "switch-account" ? args[2] : ""
                    settings.value.steamID = ""
                }
                model.refresh()
            } catch { failure = error.localizedDescription }
        }
    }
}
struct SignIn: View {
    let store: String
    @Environment(Model.self) var model
    @Environment(\.dismiss) var dismiss
    @State private var passwordMode = false
    @State private var user = ""
    @State private var password = ""
    @State private var guardCode = ""
    @State private var steamID = ""
    @State private var code = ""
    @State private var qr = ""
    @State private var url: URL?
    @State private var failure: String?
    @State private var session: ProcessGroupRunner?
    var steam: Bool { store == "steam" }
    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Sign in to \(store.capitalized)").font(.title2.bold())
            Group {
                if steam {
                    Picker("Method", selection: $passwordMode) {
                        Text("QR Code").tag(false)
                        Text("Password").tag(true)
                    }.pickerStyle(.segmented)
                    if passwordMode {
                        TextField("Username", text: $user)
                        SecureField("Password", text: $password)
                        SecureField("Steam Guard code (optional)", text: $guardCode)
                    }
                    TextField("SteamID64 (optional)", text: $steamID)
                } else {
                    TextField("Epic profile (optional)", text: $user)
                }
            }.disabled(session != nil)
            if !qr.isEmpty {
                ScrollView([.horizontal, .vertical]) {
                    Text(verbatim: qr).font(.system(size: 12, design: .monospaced)).fixedSize().padding()
                        .foregroundStyle(.black).background(.white)
                }.frame(height: 360)
            }
            if let url {
                Text(url.absoluteString).font(.caption).textSelection(.enabled)
                Button("Open in Browser") { NSWorkspace.shared.open(url) }
                SecureField("Authorization code or JSON", text: $code)
                Button("Submit Code") {
                    let input = Data((code.replacingOccurrences(of: "\n", with: " ") + "\n").utf8)
                    code = ""
                    Task { do { try await session?.send(input) } catch { failure = error.localizedDescription } }
                }.disabled(code.isEmpty)
            }
            Notice(message: failure)
            HStack {
                Button("Cancel") {
                    session?.cancel()
                    dismiss()
                }.keyboardShortcut(.cancelAction)
                Spacer()
                if session == nil {
                    Button(steam && !passwordMode ? "Show QR Code" : "Sign In") { start() }.keyboardShortcut(
                        .defaultAction
                    )
                    .disabled(steam && passwordMode && (user.isEmpty || password.isEmpty))
                } else {
                    ProgressView().controlSize(.small)
                }
            }
        }.padding(24).frame(width: 520)
            .onAppear {
                if steam {
                    user = model.prefs.steamUser
                    steamID = model.prefs.steamID
                }
            }
            .onDisappear {
                session?.cancel()
                qr = ""
                password = ""
                guardCode = ""
                code = ""
            }
    }
    func start() {
        let runner = ProcessGroupRunner()
        session = runner
        model.login = runner
        failure = nil
        var args = ["store", "login", "--store", store, "--progress-json"]
        var input: Data?
        if steam {
            if passwordMode {
                args += ["--user", user, "--password-stdin"]
                input = Data((password + "\n" + guardCode + "\n").utf8)
                password = ""
                guardCode = ""
            } else {
                args += ["--qr"]
            }
            if !steamID.isEmpty { args += ["--steam-id", steamID] }
        } else {
            if !user.isEmpty { args += ["--account", user] }
            args += ["--code-stdin"]
        }
        Task {
            let (events, sink) = AsyncStream<Event>.makeStream()
            let display = Task { @MainActor in
                for await event in events {
                    guard session === runner else { return }
                    if event.event == "qr_challenge" {
                        if event.reset == true { qr = "" }
                        if let line = event.line { qr += line + "\n" }
                    }
                    if event.event == "login_url", let raw = event.url, let link = URL(string: raw),
                        link.scheme == "https"
                    {
                        url = link
                    }
                }
            }
            defer {
                sink.finish()
                display.cancel()
                model.login = nil
                session = nil
                url = nil
                qr = ""
            }
            do {
                try await model.prefs.client().execute(args, runner: runner, input: input) { _, event in
                    if let event { sink.yield(event) }
                }
                if steam {
                    model.settings.value.steamUser = passwordMode ? user : model.prefs.steamUser
                    model.settings.value.steamID = steamID
                }
                model.refresh()
                dismiss()
            } catch { failure = error.localizedDescription }
        }
    }
}
