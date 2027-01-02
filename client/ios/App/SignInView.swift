import AgentHubKit
import SwiftUI

struct SignInView: View {
    @Environment(Hub.self) private var hub
    @State private var server = ""
    @State private var username = ""
    @State private var password = ""
    @State private var appKey = ""
    @State private var problem: String?
    @State private var busy = false

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("agenthub.example.com", text: $server)
                        .textContentType(.URL)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("server")
                } header: {
                    Text("Your AgentHub")
                } footer: {
                    if let url = try? ServerAddress.parse(server), ServerAddress.isUnencrypted(url) {
                        Label("Plain http: your password crosses your network unencrypted. Use https if you can.",
                              systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.orange)
                    }
                }
                Section {
                    TextField("Username", text: $username)
                        .textContentType(.username)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("username")
                    SecureField("Password", text: $password)
                        .textContentType(.password)
                        .accessibilityIdentifier("password")
                        .onSubmit(signIn)
                }
                if let appKeyProblem = hub.appKeyProblem {
                    Section {
                        SecureField("App key", text: $appKey)
                            .accessibilityIdentifier("app-key")
                    } header: {
                        Text("App key")
                    } footer: {
                        Text(appKeyProblem.explanation).foregroundStyle(.orange)
                    }
                }
                if let problem {
                    Section { Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(.red) }
                }
                Section {
                    Button(action: signIn) {
                        HStack {
                            Text("Sign in")
                            if busy { Spacer(); ProgressView() }
                        }
                    }
                    .disabled(busy || server.isEmpty || username.isEmpty || password.isEmpty)
                    .accessibilityIdentifier("sign-in")
                }
            }
            .hubListStyle()
            .frame(maxWidth: 560) // a readable form on iPad and in wide windows
            .frame(maxWidth: .infinity)
            .hubPageBackground()
            .navigationTitle("AgentHub")
            .onAppear { server = hub.server?.absoluteString ?? server }
            .onChange(of: hub.accessLoginsFinished) { signIn() }
        }
    }

    private func signIn() {
        // Return in the password field still submits while the button is disabled.
        guard !busy else { return }
        let url: URL
        do { url = try ServerAddress.parse(server) } catch {
            problem = error.localizedDescription
            return
        }
        busy = true
        Task {
            defer { busy = false }
            do {
                let key = appKey.trimmingCharacters(in: .whitespacesAndNewlines)
                try await hub.signIn(server: url, username: username, password: password, appKey: key.isEmpty ? nil : key)
                password = ""
                appKey = ""
                problem = nil
            } catch CoreError.CloudflareChallenge {
                problem = nil // the app key section says what to do
            } catch {
                problem = error.userMessage
            }
        }
    }
}

struct SettingsView: View {
    @Environment(Hub.self) private var hub
    let user: HubUser

    var body: some View {
        Form {
            Section("Signed in") {
                LabeledContent("Name", value: user.displayName)
                LabeledContent("Server", value: hub.server?.host() ?? "")
                LabeledContent("Connection", value: connectionText)
            }
            Section {
                LabeledContent("Notifications", value: PushRegistrar.shared.pushEnabled
                    ? String(localized: "Push") : String(localized: "While the app runs"))
            } footer: {
                if !PushRegistrar.shared.pushEnabled {
                    Text("This copy of the app was built without push notifications, which need a paid Apple developer membership. New questions show up while AgentHub runs and when iOS lets it refresh in the background.")
                }
            }
            AppKeySection()
            Section {
                Button("Sign out", role: .destructive) { Task { await hub.signOut() } }
            }
        }
        .hubListStyle()
        .navigationTitle("Settings")
    }

    private var connectionText: String {
        switch hub.connection {
        case .connecting: String(localized: "Connecting…")
        case .online: String(localized: "Online")
        case .offline(let reason): String(localized: "Offline: \(reason)")
        case .needsAccessLogin: String(localized: "Cloudflare Access login needed")
        case .replaced: String(localized: "Screen sharing has the connection")
        case .refused(let reason): String(localized: "Refused: \(reason)")
        case .disabled: String(localized: "Paused")
        case .unavailable: String(localized: "Chat only: this server has no device connection")
        case .cloudflareChallenge(let appKeySent):
            appKeySent ? String(localized: "Stopped by Cloudflare: the app key is not accepted")
                : String(localized: "Stopped by Cloudflare: an app key is needed")
        }
    }
}

/// The app key for Cloudflare's browser check, kept in the shared keychain (the screen broadcast uses it too).
private struct AppKeySection: View {
    @Environment(Hub.self) private var hub
    @State private var key = ""
    @State private var problem: String?
    @State private var kept = false

    var body: some View {
        Section {
            SecureField(kept ? "Kept; type to replace" : "App key", text: $key)
            HStack {
                Button("Save") { save(key.trimmingCharacters(in: .whitespacesAndNewlines)) }
                    .disabled(key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                Spacer()
                if kept { Button("Forget", role: .destructive) { save(nil) } }
            }
            .buttonStyle(.borderless)
        } header: {
            Text("App key")
        } footer: {
            if let problem {
                Text(problem).foregroundStyle(.red)
            } else if let appKeyProblem = hub.appKeyProblem {
                Text(appKeyProblem.explanation).foregroundStyle(.orange)
            } else {
                Text("Only needed when Cloudflare's browser check stands in front of your AgentHub. It is sent only to your AgentHub, over https.")
            }
        }
        .onAppear { kept = hub.hasAppKey }
    }

    private func save(_ value: String?) {
        Task {
            do {
                try await hub.setAppKey(value)
                key = ""
                problem = nil
                kept = hub.hasAppKey
            } catch {
                problem = error.userMessage
            }
        }
    }
}
