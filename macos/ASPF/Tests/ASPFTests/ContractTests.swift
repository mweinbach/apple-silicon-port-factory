import Foundation
import Testing

@testable import ASPF

private func fixture<T>(_ name: String, _ type: T.Type) throws -> T where T: Decodable & Sendable {
    let file = try #require(Bundle.module.url(forResource: name, withExtension: "json", subdirectory: "Fixtures"))
    let env = try Envelope<T>.parse(Data(contentsOf: file))
    #expect(env.ok == (env.exitCode == 0))
    return try #require(env.data)
}
@Test func contracts() throws {
    let updates = try fixture("check-updates", Updates.self)
    #expect(updates.status == "both_updates_available")
    #expect(updates.latest?.runtimeSdk?.sdkVersion == "1.1.0")
    #expect(updates.latest?.releaseUrl == "https://example.org/v1.1.0")
    try PortFactoryClient.validate(["check-updates", "--app-version", "1.0.0"])
    try PortFactoryClient.validate(["sdk-install-update", "--archive", "/tmp/sdk.tar.gz", "--sha256", "abc"])
    let setup = try fixture("setup-check", Setup.self)
    #expect(setup.prerequisitesForSetup.contains { $0.id == "runtime_sdk" })
    #expect(setup.canBuildMacosUnsealed && setup.canBuildMacosSealed)
    for id in ["metal_shader_converter", "dxilconv"] {
        let item = try #require(setup.prerequisites.first { $0.id == id })
        #expect(item.optional == true && item.status == "missing")
        #expect(!setup.prerequisitesForSetup.contains { $0.id == id })
    }
    #expect(try fixture("sdk-info", SDK.self).targets.contains("macos"))
    #expect(try fixture("status", Stores.self).stores.count == 2)
    #expect(try fixture("accounts", Stores.self).stores.first?.active == "default")
    let owned = try fixture("list-owned", Stores.self)
    let installed = try fixture("list-installed", Stores.self)
    let steam = try #require(owned.stores.first)
    #expect(steam.isComplete == false)
    #expect(steam.warnings?.isEmpty == false)
    #expect(steam.games?.first?.compatibility?.macos.tier == "untested")
    #expect(steam.games?.first?.compatibility?.ios.tier == "untested")
    #expect(Stores.merge(owned, installed).count == 1)
    #expect(try fixture("compatibility", Platforms.self).ios.tier == "untested")
    #expect(try fixture("ios-devices", Devices.self).devices.first?.fidelity == "physical")
    #expect(try fixture("ios-identities", Identities.self).identities.first?.teamIds.count == 1)
    #expect(try fixture("bundles", Products.self).bundles.first?.mac == true)
    #expect(try fixture("shader-capture-inspect", Capture.self).iosSupported == 0)
    #expect(try fixture("estimate-storage", Estimate.self).sourceBytes == 0)
    let reports = try fixture("bundle-verify", Verification.self).bundles
    #expect(reports.first?.checks.first?.status == "fail")
    let native = try #require(reports.first { $0.passed && $0.shaderMode == "Built-in shader converter" })
    #expect(native.checks.contains { $0.name == "cold_dxil_metald" && $0.status == "pass" })
    #expect(reports.contains { $0.passed && $0.shaderMode == "Precompiled shaders" })
}

@Test func progress() throws {
    let input = """
        {"schema_version":1,"event":"progress","percent":21.5,"phase":"fetch","message":"Downloading","bytes_done":43,"bytes_total":200}
        {"schema_version":1,"event":"qr_challenge","reset":true}
        {"schema_version":1,"event":"qr_challenge","line":"  ▀▄  "}
        {"schema_version":1,"event":"login_url","url":"https://example.org"}
        {"schema_version":1,"event":"complete","ok":true,"exit_code":0,"data":{},"command":"store","error":null}
        {"schema_version":1,"event":"error","ok":false,"exit_code":1,"error":"Failed","command":"store","data":null}
        """
    let rows = try input.split(separator: "\n").map { try Event.parse(Data($0.utf8)) }
    #expect(rows[0].percent == 21.5 && rows[0].bytesDone == 43)
    #expect(rows[1].reset == true)
    #expect(rows[2].line == "  ▀▄  ")
    #expect(rows[3].url == "https://example.org")
    #expect(rows[4].ok == true)
    #expect(rows[5].error == "Failed")
    #expect(throws: Problem.self) { try Event.parse(Data(#"{"schema_version":2,"event":"complete"}"#.utf8)) }
}
@Test func invalidIdentifiers() {
    for args in [
        ["store", "download", "--qr"], ["store", "login", "--account", "-v"],
        ["ios-install", "/tmp/a.app", "--device", "--launch"], ["compatibility", " -x"],
        ["store", "launch-args", "42", "--fresh-auth"],
    ] {
        #expect(throws: Problem.self) { try PortFactoryClient.validate(args) }
    }
}
@Test(.enabled(if: ProcessInfo.processInfo.environment["PORT_FACTORY_BIN"] != nil))
func liveClient() async throws {
    let runtime = try await RuntimeLocator.resolve(resources: nil, custom: "")
    let client = PortFactoryClient(runtime: runtime)
    let setup: Setup = try await client.read(["setup-check"])
    let _: Devices = try await client.read(["ios-devices"])
    let _: Identities = try await client.read(["ios-identities"])
    let _: SDK = try await client.read(["sdk-info"])
    let _: Products = try await client.read(["bundles"])
    let _: Stores = try await client.read(["store", "accounts", "--store", "all"])
    let status: Stores = try await client.read(["store", "status", "--store", "all", "--offline"])
    #expect(status.stores.count == 2)
    #expect(!setup.prerequisites.isEmpty)
}

@Test func nonzeroAndMalformedResponses() async throws {
    let bin = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: bin) }
    let script = #"""
        #!/bin/sh
        echo '{"command":"store","schema_version":1,"ok":true,"exit_code":0,"data":{},"error":null}'
        exit 3
        """#
    try Data(script.utf8).write(to: bin)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: bin.path)
    let client = PortFactoryClient(runtime: .init(binary: bin, root: nil))
    await #expect(throws: Problem.self) { try await client.execute(["store", "accounts"]) }
    let broken = PortFactoryClient(runtime: .init(binary: URL(filePath: "/bin/echo"), root: nil))
    await #expect(throws: Problem.self) { try await broken.execute(["setup-check"]) }
}
