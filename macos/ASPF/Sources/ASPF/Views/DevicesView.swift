import SwiftUI

struct DevicePicker: View {
    @Environment(Model.self) var model
    @Binding var device: String
    let empty: String
    var body: some View {
        Picker("Device", selection: $device) {
            Text(empty).tag("")
            ForEach(model.devices) { d in Text("\(d.name) · \(d.transport) · \(d.state)").tag(d.id) }
        }
    }
}
struct InstallView: View {
    @Environment(Model.self) var model
    @Environment(\.dismiss) var dismiss
    var initial: String = ""
    @State private var device = ""
    @State private var app = ""
    @State private var launch = true
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Install & Launch on Device").font(.headline)
            Picker("iOS app", selection: $app) {
                Text("Select a signed .app").tag("")
                ForEach(model.products.filter(\.deployable)) { p in Text(p.name).tag(p.path) }
            }
            DevicePicker(device: $device, empty: "Select a device")
            Toggle("Launch after installation", isOn: $launch)
            HStack {
                if !initial.isEmpty { Button("Cancel") { dismiss() } }
                Spacer()
                Button("Install / Reinstall") {
                    if !initial.isEmpty { dismiss() }
                    model.submit(
                        .installIOS, app + " · " + device,
                        ["ios-install", app, "--device", device] + (launch ? ["--launch"] : []))
                }.disabled(device.isEmpty || app.isEmpty).buttonStyle(.borderedProminent)
            }
        }.onAppear { app = initial }
    }
}
struct DevicesView: View {
    @Environment(Model.self) var model
    var body: some View {
        Form {
            Section {
                Label("Apple Account · Personal Team", systemImage: "person.crop.circle.badge.checkmark").font(
                    .headline)
                Text(
                    "Sign in under Xcode Settings → Accounts. Free provisioning allows 3 installed apps per device, 10 App IDs and 7-day profiles. Extended memory entitlements require a paid team."
                )
            }
            Section("Physical devices") {
                Notice(message: model.deviceError)
                if model.devices.isEmpty {
                    Text("Connect a trusted iPhone or iPad via USB and enable Developer Mode.")
                }
                ForEach(model.devices) { d in
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text(d.name).font(.headline)
                            Text(d.model + " · " + d.productType)
                            Spacer()
                            Text(d.platform + " " + d.osVersion)
                            if let major = Int(d.osVersion.split(separator: ".").first ?? ""), major < 26 {
                                Pill(name: "Unsupported")
                            }
                        }
                        Text(d.udid).font(.callout.monospaced()).textSelection(.enabled)
                        Text(
                            [
                                d.state, d.transport, d.pairing, "Developer Mode " + d.developerMode, d.gpuFamily,
                                d.freeBytes.map { bytes($0) + " free" } ?? "Free space unavailable",
                            ].compactMap { $0 }.joined(separator: " · "))
                    }
                }
            }
            Section("Signing identities") {
                Notice(message: model.identityError)
                if model.identities.isEmpty { Text("No Apple Development identities found.") }
                ForEach(model.identities, id: \.sha1) { item in
                    LabeledContent(item.name, value: item.teamIds.joined(separator: ", "))
                    ForEach(item.profileExpirations ?? [], id: \.self) { date in
                        Text("Profile expires · " + date).font(.caption)
                    }
                }
            }
            Section { InstallView() }
        }.formStyle(.grouped)
    }
}
