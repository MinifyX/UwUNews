import SwiftUI
import UniformTypeIdentifiers
import UwUNewsCore

struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @AppStorage("openLinksInApp") private var openLinksInApp = true
    @State private var importing = false
    @State private var exported: OpmlFile?

    var body: some View {
        List {
            Section {
                if let account = model.account {
                    LabeledContent(String(localized: "Konto"), value: account.username)
                    LabeledContent(String(localized: "Server"), value: account.server)
                    Button(String(localized: "Abmelden"), role: .destructive) {
                        Task { await model.signOut() }
                    }
                }
            } header: {
                Text(String(localized: "UwUMail"))
            } footer: {
                Text(String(localized: "Dein UwUMail-Server holt die Feeds und merkt sich, was gelesen und gemerkt ist. Wie lange Artikel bleiben, stellst du in UwUMail ein. Mitteilungen auf dem iPhone kommen später vom Server."))
            }

            Section(String(localized: "Lesen")) {
                Toggle(String(localized: "Links in der App öffnen"), isOn: $openLinksInApp)
            }

            Section {
                Button {
                    importing = true
                } label: {
                    Label(String(localized: "OPML importieren"), systemImage: "square.and.arrow.down")
                }
                Button {
                    Task {
                        if let text = await model.exportOpml() { exported = OpmlFile(text: text) }
                    }
                } label: {
                    Label(String(localized: "OPML exportieren"), systemImage: "square.and.arrow.up")
                }
                .disabled(model.sources.isEmpty)
            } header: {
                Text(String(localized: "Umziehen"))
            } footer: {
                Text(String(localized: "OPML ist die Liste, die fast jeder Feed-Reader lesen und schreiben kann."))
            }

            Section(String(localized: "Über")) {
                LabeledContent(String(localized: "Version"), value: Self.version)
                Link(destination: URL(string: "https://github.com/MinifyX/UwUNews")!) {
                    Label(String(localized: "Quellcode (GPL-3.0)"), systemImage: "chevron.left.forwardslash.chevron.right")
                }
            }
        }
        .listStyle(.insetGrouped)
        .canvasBackground()
        .navigationTitle(String(localized: "Einstellungen"))
        .fileImporter(isPresented: $importing, allowedContentTypes: OpmlFile.readable) { result in
            guard case let .success(url) = result else { return }
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            guard let data = try? Data(contentsOf: url) else { return }
            Task { await model.importOpml(data) }
        }
        .fileExporter(
            isPresented: Binding(get: { exported != nil }, set: { if !$0 { exported = nil } }),
            document: exported,
            contentType: OpmlFile.type,
            defaultFilename: "UwUNews.opml"
        ) { _ in exported = nil }
    }

    static var version: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "?"
        let build = info?["CFBundleVersion"] as? String ?? "?"
        return "\(short) (\(build))"
    }
}

struct OpmlFile: FileDocument {
    static let type = UTType(filenameExtension: "opml", conformingTo: .xml) ?? .xml
    static let readable: [UTType] = [type, .xml, .plainText, .data]
    static var readableContentTypes: [UTType] { readable }

    var text: String

    init(text: String) { self.text = text }

    init(configuration: ReadConfiguration) throws {
        text = String(decoding: configuration.file.regularFileContents ?? Data(), as: UTF8.self)
    }

    func fileWrapper(configuration _: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: Data(text.utf8))
    }
}
