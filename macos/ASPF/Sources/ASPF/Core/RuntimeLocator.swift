import Foundation

struct Problem: LocalizedError {
    let errorDescription: String?
    init(_ text: String) { errorDescription = text }
}

struct RuntimeLocator: Sendable {
    let binary: URL
    let root: URL?
    static func resolve(
        resources: URL? = Bundle.main.resourceURL, custom: String,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) async throws -> Self {
        let paths = [resources?.appending(path: "Runtime").path, custom, environment["PORT_RUNTIME_SDK"]]
        let fm = FileManager.default
        for path in paths.compactMap({ $0 }) where !path.isEmpty {
            let root = URL(filePath: path)
            let binary = root.appending(path: "bin/port-factory")
            if fm.fileExists(atPath: root.appending(path: "sdk-manifest.json").path),
                fm.isExecutableFile(atPath: binary.path)
            {
                return Self(binary: binary, root: root)
            }
        }
        if let bin = environment["PORT_FACTORY_BIN"], fm.isExecutableFile(atPath: bin) {
            return Self(binary: URL(filePath: bin), root: nil)
        }
        throw Problem(
            "Runtime SDK missing. Choose a Runtime folder containing sdk-manifest.json and bin/port-factory.")
    }
}
