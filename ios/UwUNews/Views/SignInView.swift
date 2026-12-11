import AuthenticationServices
import SwiftUI
import UwUNewsCore

/// "Mit UwUMail anmelden": the address (and the server, when it is not the address's domain),
/// then the server's own sign-in page in a browser sheet. UwUNews keeps only the app password the
/// server makes for it.
struct SignInView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.webAuthenticationSession) private var webAuthenticationSession
    @State private var address = ""
    @State private var server = ""
    @State private var busy = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    VStack(spacing: 10) {
                        Image("Nyu-happy")
                            .resizable()
                            .scaledToFit()
                            .frame(width: 110, height: 110)
                            .accessibilityHidden(true)
                        Text(String(localized: "News aus deinem UwUMail"))
                            .font(UwUFont.style(.title3, weight: .bold))
                        Text(String(localized: "Dein UwUMail-Server holt die Feeds. UwUNews zeigt sie an, gelesen und gemerkt sind überall gleich."))
                            .font(UwUFont.style(.subheadline))
                            .foregroundStyle(Palette.muted)
                            .multilineTextAlignment(.center)
                    }
                    .frame(maxWidth: .infinity)
                    .listRowBackground(Color.clear)
                }

                Section {
                    TextField(String(localized: "E-Mail-Adresse"), text: $address)
                        .keyboardType(.emailAddress)
                        .textContentType(.username)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    TextField(String(localized: "Server (optional)"), text: $server)
                        .keyboardType(.URL)
                        .textContentType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                } footer: {
                    Text(String(localized: "Leer lassen, wenn der Server unter der Domain deiner Adresse erreichbar ist. Sonst z. B. mail.example.com."))
                }

                if let error {
                    Section {
                        Label(error, systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(Palette.danger)
                    }
                }

                Section {
                    Button {
                        Task { await signIn() }
                    } label: {
                        HStack {
                            Spacer()
                            if busy { ProgressView().padding(.trailing, 6) }
                            Text(String(localized: "Mit UwUMail anmelden"))
                                .font(UwUFont.style(.body, weight: .semibold))
                            Spacer()
                        }
                    }
                    .buttonStyle(.glassProminent)
                    .disabled(busy || (address.trimmingCharacters(in: .whitespaces).isEmpty
                            && server.trimmingCharacters(in: .whitespaces).isEmpty))
                    .listRowBackground(Color.clear)
                } footer: {
                    Text(String(localized: "Die Anmeldung läuft auf der Seite deines Servers. Das App-Passwort für UwUNews siehst und widerrufst du im Portal unter Sicherheit."))
                }
            }
            .canvasBackground()
            .navigationTitle(String(localized: "Anmelden"))
        }
    }

    private func signIn() async {
        busy = true
        error = nil
        defer { busy = false }
        let started = await model.beginSignIn(server: server, address: address)
        let signIn: SignIn
        switch started {
        case let .success(value): signIn = value
        case let .failure(failure):
            error = failure.readable
            return
        }
        guard let url = URL(string: signIn.url) else { return }
        do {
            let callback = try await webAuthenticationSession.authenticate(
                using: url,
                callbackURLScheme: signIn.callbackScheme,
                preferredBrowserSession: .ephemeral
            )
            if let failure = await model.finishSignIn(callback) {
                if case NewsError.Cancelled = failure { return }
                error = failure.readable
            }
        } catch ASWebAuthenticationSessionError.canceledLogin {
            return
        } catch let failure {
            error = failure.localizedDescription
        }
    }
}

/// Signed in, but the admin has News switched off on that server.
struct NotEnabledView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(spacing: 18) {
            EmptyState(
                title: String(localized: "News ist auf diesem Server nicht eingeschaltet"),
                message: String(localized: "Die Verwaltung deines UwUMail-Servers kann News in den Einstellungen einschalten. Danach erscheint hier alles von selbst."),
                mood: .sleepy,
                action: (String(localized: "Nochmal nachsehen"), { Task { await model.refresh() } })
            )
            if let account = model.account {
                Button(String(localized: "Abmelden (\(account.username))"), role: .destructive) {
                    Task { await model.signOut() }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Palette.canvas)
    }
}
