import Foundation
import Observation
import Security

enum SteamKey {
    static var query: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "com.portfactory.ASPF",
            kSecAttrAccount as String: "Steam Web API",
        ]
    }
    static func load() throws -> String? {
        var item: CFTypeRef?
        var request = query
        request[kSecReturnData as String] = true
        let status = SecItemCopyMatching(request as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = item as? Data else {
            throw Problem("Cannot read Steam API key from Keychain")
        }
        return String(data: data, encoding: .utf8)
    }
    static func save(_ value: String) async throws {
        let attrs = [kSecValueData as String: Data(value.utf8)]
        var status =
            value.isEmpty
            ? SecItemDelete(query as CFDictionary) : SecItemUpdate(query as CFDictionary, attrs as CFDictionary)
        if status == errSecItemNotFound {
            if value.isEmpty { return }
            status = SecItemAdd(query.merging(attrs) { _, new in new } as CFDictionary, nil)
        }
        if status != errSecSuccess { throw Problem("Keychain rejected the change (\(status))") }
    }
}

struct Preferences: Codable, Sendable {
    static let home = URL.homeDirectory
    static let support = home.appending(path: "Library/Application Support/PortFactory")
    static let containers = support.appending(path: "Containers")
    var games = home.appending(path: "Games/PortFactory").path
    var apps = home.appending(path: "Games/PortFactory/Apps").path
    var extraFolders: [String] = []
    var custom = "", gpu = "apple7", profile = "balanced", team = "", steamUser = "", steamID = ""
    func client() async throws -> PortFactoryClient {
        var client = PortFactoryClient(runtime: try await RuntimeLocator.resolve(custom: custom))
        client.environment["PORT_GAMES_DIR"] = games
        if !steamUser.isEmpty { client.environment["PORT_STEAM_USER"] = steamUser }
        return client
    }
}
@MainActor @Observable final class AppSettings {
    var value: Preferences {
        didSet { UserDefaults.standard.set(try? JSONEncoder().encode(value), forKey: "preferences") }
    }
    init() {
        value =
            UserDefaults.standard.data(forKey: "preferences").flatMap {
                try? JSONDecoder().decode(Preferences.self, from: $0)
            } ?? Preferences()
    }
}
