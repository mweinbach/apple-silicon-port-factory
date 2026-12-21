import Foundation

struct Envelope<T: Decodable & Sendable>: Decodable, Sendable {
    let schemaVersion: Int, command: String, ok: Bool, exitCode: Int, data: T?, error: String?
    static func parse(_ bytes: Data) throws -> Self {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let value = try decoder.decode(Self.self, from: bytes)
        guard value.schemaVersion == 1 else { throw Problem("Unsupported CLI schema") }
        return value
    }
}
struct Event: Codable, Sendable {
    let schemaVersion: Int, event: String
    let phase: String?, message: String?, percent: Double?, bytesDone: Int64?, bytesTotal: Int64?
    let reset: Bool?, line: String?, url: String?, error: String?, ok: Bool?, exitCode: Int?
    static func parse(_ bytes: Data) throws -> Self {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        let row = try d.decode(Self.self, from: bytes)
        guard row.schemaVersion == 1,
            ["progress", "qr_challenge", "login_url", "complete", "error"].contains(row.event)
        else { throw Problem("Unexpected progress protocol") }
        return row
    }
}
struct Setup: Decodable {
    struct Item: Decodable, Identifiable {
        let id: String, name: String, status: String, version: String?, detail: String, remediation: String,
            requiredFor: [String], optional: Bool?
    }
    var prerequisitesForSetup: [Item] { prerequisites.filter { $0.optional != true } }
    let prerequisites: [Item], canBuildIosSealed: Bool, canBuildMacosSealed: Bool, canBuildMacosUnsealed: Bool
}
struct SDK: Decodable {
    let mode: String, sdkVersion: String, gitCommit: String?, shaderNamespace: String?, targets: [String],
        verified: Bool
}
struct Rating: Decodable {
    struct Evidence: Decodable {
        let gameVersion: String?, buildId: String?, aspfVersion: String, hardware: String, source: String,
            unimplementedInstructionCount: Int?
    }
    struct Coverage: Decodable { let resolved: Int, total: Int }
    let tier: String, reasons: [String], blockers: [String], graphicsApis: [String], importCoverage: Coverage?,
        evidence: Evidence?
}
struct Platforms: Decodable { let macos: Rating, ios: Rating }
struct Game: Decodable, Identifiable {
    struct Artwork: Decodable { let url: String? }
    let store: String, appId: String, title: String?, installPath: String?
    var version: String? = nil, buildId: String? = nil, icon: String? = nil, keyImages: [Artwork]? = nil,
        compatibility: Platforms? = nil
    var id: String { "\(store):\(appId):\(installPath ?? "")" }
    var name: String { title ?? appId }
    var art: URL? {
        guard let value = keyImages?.first?.url ?? icon, let url = URL(string: value), url.scheme == "https" else {
            return nil
        }
        return url
    }
    var source: String { installPath ?? appId }
    var storeArgs: [String] { [appId, "--store", store] }
    var maintenance: [String] { storeArgs + (installPath.map { ["--out", $0] } ?? []) }
}
struct Store: Decodable, Identifiable {
    let store: String, account: String?, username: String?, displayName: String?, loggedIn: Bool?, state: String?,
        warning: String?, accounts: [String]?, active: String?
    let isComplete: Bool?, warnings: [String]?, source: String?, games: [Game]?
    var id: String { store }
}
struct Stores: Decodable {
    let stores: [Store]
    static func merge(_ owned: Self, _ installed: Self) -> [Game] {
        var rows = [String: Game]()
        for g in (owned.stores + installed.stores).flatMap({ $0.games ?? [] }) {
            var game = g
            if let old = rows[g.id] {
                game.keyImages = old.keyImages ?? g.keyImages
                game.icon = old.icon ?? g.icon
                game.version = g.version ?? old.version
            }
            rows[g.id] = game
        }
        for g in rows.values where g.installPath != nil {
            let key = "\(g.store):\(g.appId):"
            if let old = rows.removeValue(forKey: key) {
                rows[g.id]?.keyImages = old.keyImages ?? g.keyImages
                rows[g.id]?.icon = old.icon ?? g.icon
            }
        }
        return rows.values.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }
}
struct DLCs: Decodable {
    struct DLC: Decodable { let appId: String, title: String? }
    let dlcs: [DLC]?
}
struct Update: Decodable { let updateAvailable: Bool }
struct Devices: Decodable {
    struct Device: Decodable, Identifiable {
        let identifier: String, udid: String, name: String, model: String, productType: String, platform: String,
            fidelity: String, state: String, tunnel: String, transport: String, pairing: String,
            developerMode: String, osVersion: String, freeBytes: Int64?, gpuFamily: String?
        var id: String { identifier }
    }
    let devices: [Device]
}
struct Identities: Decodable {
    struct Identity: Decodable { let name: String, sha1: String, teamIds: [String], profileExpirations: [String]? }
    let identities: [Identity]
}
struct Product: Decodable, Identifiable {
    let name: String, path: String, platform: String, signing: String, bundleId: String, sizeBytes: Int64,
        runtime: String, gameExe: String
    var id: String { path }
    var mac: Bool { platform == "macOS" }
    var deployable: Bool { platform == "iOS" && path.hasSuffix(".app") }
}
struct Products: Decodable { let bundles: [Product] }
struct Capture: Decodable {
    struct Sources: Decodable { let shaders: [String], pipelines: [String] }
    struct Issue: Decodable { let count: Int }
    let iosSupported: Int, iosUnsupported: Int, psoRecipes: Int, standaloneRequests: Int, issues: [String: Issue],
        sources: Sources
}
struct Estimate: Decodable {
    let sourceBytes: Int64, optimizedOutputBytes: Int64, peakAdditionalBytes: Int64, destinationFreeBytes: Int64,
        fitsEstimate: Bool, scope: String
}
struct Verification: Decodable {
    struct Check: Decodable { let name: String, status: String, detail: String }
    struct Report: Decodable {
        let appPath: String, steamIpc: String, gpuFamily: String?, passed: Bool, checks: [Check]
        var shaderMode: String? {
            switch checks.first(where: { $0.name == "msc_mode" })?.detail {
            case "native-no-msc": "Built-in shader converter"
            case "sealed-no-msc": "Precompiled shaders"
            case "host-msc-opt-in", "host-msc": "Host MSC"
            case "bundled-msc-local-only": "Bundled MSC · Local only"
            case let mode: mode
            }
        }
    }
    let bundles: [Report]
}
