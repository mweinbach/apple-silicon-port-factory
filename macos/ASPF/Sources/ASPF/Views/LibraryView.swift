import SwiftUI

struct LibraryView: View {
    @Environment(Model.self) var model
    @State private var games: [Game] = []
    @State private var warnings: [String] = []
    @State private var query = ""
    @State private var store = "All"
    @State private var state = "All"
    @State private var hide = false
    @State private var loading = false
    @State private var selected: String?
    private var visible: [Game] {
        (model.local + games).filter { g in
            (query.isEmpty || g.name.localizedCaseInsensitiveContains(query) || g.appId.contains(query))
                && (store == "All" || g.store == store.lowercased())
                && (state == "All" || (g.installPath != nil) == (state == "Installed"))
                && (!hide || g.compatibility?.macos.tier != "blocked" || g.compatibility?.ios.tier != "blocked")
        }
    }
    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Picker("Store", selection: $store) { ForEach(["All", "Steam", "Epic"], id: \.self) { Text($0) } }
                    .fixedSize()
                Picker("State", selection: $state) {
                    ForEach(["All", "Installed", "Not Installed"], id: \.self) { Text($0) }
                }.fixedSize()
                Toggle("Hide Blocked", isOn: $hide).help("Hide titles blocked on both platforms")
                Spacer()
                Button("Add Local Folder…", systemImage: "folder.badge.plus") {
                    guard let path = choose("Choose Windows game folder") else { return }
                    let game = Game(
                        store: "local", appId: URL(filePath: path).lastPathComponent, title: nil, installPath: path
                    )
                    if !model.local.contains(where: { $0.id == game.id }) { model.local.append(game) }
                    state = "All"
                    store = "All"
                    query = ""
                    selected = game.id
                }
            }.padding()
            ForEach(warnings.indices, id: \.self) { index in
                Notice(message: warnings[index]).frame(maxWidth: .infinity, alignment: .leading).padding(
                    .horizontal
                ).padding(.bottom, 8)
            }
            Divider()
            HSplitView {
                List(visible, selection: $selected) { game in
                    VStack(alignment: .leading, spacing: 5) {
                        HStack {
                            Text(game.name).font(.headline).lineLimit(1)
                            Spacer()
                            if game.installPath != nil {
                                Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                            }
                        }
                        Text(game.store.capitalized + " · " + game.appId).font(.caption).foregroundStyle(
                            .secondary)
                        HStack(spacing: 5) {
                            Text("Mac")
                            Pill(name: game.compatibility?.macos.tier ?? "untested")
                            Text("iOS")
                            Pill(name: game.compatibility?.ios.tier ?? "untested")
                        }.font(.caption)
                    }.padding(.vertical, 6)
                }.frame(minWidth: 295, idealWidth: 325)
                    .overlay {
                        if loading && games.isEmpty {
                            ProgressView()
                        } else if visible.isEmpty {
                            ContentUnavailableView(
                                "No matching games", systemImage: "books.vertical",
                                description: Text("Sign in under Settings or add a local folder."))
                        }
                    }
                if let game = visible.first(where: { $0.id == selected }) {
                    GameDetailView(game: game).id(game.id).frame(minWidth: 470)
                } else {
                    ContentUnavailableView(
                        "Select a game", systemImage: "gamecontroller",
                        description: Text("Inspect compatibility, manage downloads and build apps.")
                    ).frame(minWidth: 470)
                }
            }
        }.searchable(text: $query, placement: .toolbar, prompt: "Search titles or IDs")
            .task(id: model.revision) {
                loading = true
                defer { loading = false }
                do {
                    let preference = model.prefs.steamID
                    let args = preference.isEmpty ? [] : ["--steam-id", preference]
                    async let a: Stores = model.read(["store", "list-owned", "--store", "all"] + args)
                    async let b: Stores = model.read(["store", "list-installed", "--store", "all"])
                    let (owned, installed) = try await (a, b)
                    try Task.checkCancellation()
                    games = Stores.merge(owned, installed)
                    warnings = (owned.stores + installed.stores).compactMap { store in
                        guard store.isComplete == false || !(store.warnings ?? []).isEmpty else { return nil }
                        return
                            ([store.store.capitalized, store.source ?? "Source unavailable"]
                            + (store.isComplete == false ? ["Incomplete list"] : []) + (store.warnings ?? []))
                            .joined(separator: " · ")
                    }
                } catch {
                    if !Task.isCancelled {
                        warnings = [error.localizedDescription]
                        games = []
                    }
                }
            }
    }
}
