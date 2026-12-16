import AuthenticationServices
import class MusicKit.ApplicationMusicPlayer
import struct MusicKit.MusicAuthorization
import struct MusicKit.MusicCatalogSearchRequest
import struct MusicKit.MusicSubscription
import struct MusicKit.Song
import Security
import SwiftUI

private enum Credentials {
    private static let service = "app.ferrodeck.accounts"

    private static func query(_ scope: String) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: service, kSecAttrAccount: scope]
    }

    static func save(_ token: String, scope: String) throws {
        let key = query(scope)
        let values: [CFString: Any] = [
            kSecValueData: Data(token.utf8), kSecAttrAccessible: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
        ]
        let status = SecItemUpdate(key as CFDictionary, values as CFDictionary)
        if status == errSecItemNotFound {
            guard SecItemAdd(key.merging(values) { _, value in value } as CFDictionary, nil) == errSecSuccess else {
                throw PlaybackError.Unavailable
            }
        } else if status != errSecSuccess { throw PlaybackError.Unavailable }
    }

    static func read(_ scope: String) throws -> String {
        var request = query(scope)
        request[kSecReturnData] = true
        var item: CFTypeRef?
        guard SecItemCopyMatching(request as CFDictionary, &item) == errSecSuccess,
              let data = item as? Data, let value = String(data: data, encoding: .utf8) else {
            throw PlaybackError.Audio(reason: Display.text("No key is saved for this address."))
        }
        return value
    }

    static func clear() throws {
        let key: [CFString: Any] = [kSecClass: kSecClassGenericPassword, kSecAttrService: service]
        let status = SecItemDelete(key as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw PlaybackError.Unavailable }
    }
}

@MainActor
private final class LoginBrowser: NSObject, ASWebAuthenticationPresentationContextProviding {
    private var session: ASWebAuthenticationSession?
    private weak var window: UIWindow?

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        window ?? ASPresentationAnchor()
    }

    func login(_ address: String) async throws -> String {
        guard let url = URL(string: address), let scene = UIApplication.shared.connectedScenes
            .compactMap({ $0 as? UIWindowScene }).first(where: { $0.activationState == .foregroundActive }),
            let anchor = scene.keyWindow else { throw PlaybackError.Unavailable }
        window = anchor
        defer { session = nil }
        return try await withCheckedThrowingContinuation { continuation in
            let attempt = ASWebAuthenticationSession(url: url, callbackURLScheme: "app.ferrodeck.ios") { url, error in
                if let url { continuation.resume(returning: url.absoluteString) }
                else { continuation.resume(throwing: error ?? PlaybackError.Unavailable) }
            }
            attempt.presentationContextProvider = self
            session = attempt
            if !attempt.start() { continuation.resume(throwing: PlaybackError.Unavailable) }
        }
    }

    func cancel() { session?.cancel() }
}

struct Accounts: View {
    let player: Player
    let library: MusicLibrary
    @Environment(\.dismiss) private var dismiss
    @State private var browser = LoginBrowser()
    @State private var service = "Jellyfin"
    @State private var server = ""
    @State private var username = ""
    @State private var secret = ""
    @State private var code: String?
    @State private var tracks: [MusicTrack] = []
    @State private var zones: [Zone] = []
    @State private var notice = ""
    @State private var busy = false

    private var account: Bool { ["Emby", "Airsonic", "Audiobookshelf"].contains(service) }
    private var token: Bool { ["Navidrome", "Music Assistant"].contains(service) }
    private var client: String {
        let key = service == "Spotify" ? "SpotifyClientID" : "TidalClientID"
        return Bundle.main.object(forInfoDictionaryKey: key) as? String ?? ""
    }

    var body: some View {
        List {
            Section {
                Picker("Service", selection: $service) {
                    ForEach(["Jellyfin", "Navidrome", "Airsonic", "Emby", "Plex", "Audiobookshelf",
                             "Volumio", "Roon Server", "Music Assistant", "Apple Music", "Spotify",
                             "TIDAL", "Deezer"], id: \.self) { Text($0) }
                }
                switch service {
                case "Apple Music":
                    NavigationLink("Open Apple Music") { AppleCatalog(player: player) }
                case "Spotify", "TIDAL":
                    if client.isEmpty { Text("This build has no client ID.") }
                    else {
                        Text("You can link your account. Playback is unavailable in this build.")
                        Button("Sign in") { perform { try await webLogin() } }
                    }
                case "Deezer": Text("Partner access is not configured.")
                default: serverFields
                }
                if !notice.isEmpty { Text(notice) }
                if busy { ProgressView() }
            }
            if !zones.isEmpty {
                Section("Remote control") {
                    ForEach(zones, id: \.id) { zone in
                        VStack(alignment: .leading) {
                            Text(zone.name).bold()
                            Text([zone.title, zone.artist].joined(separator: " · "))
                            HStack {
                                Button("Previous") { send(.previous, zone) }
                                Button(Display.text(zone.playing ? "Pause" : "Play")) { send(zone.playing ? .pause : .play, zone) }
                                Button("Next") { send(.next, zone) }
                            }.buttonStyle(.bordered)
                        }
                    }
                }
            }
            Section {
                Button("Refresh") { perform {} }
                Button("Disconnect all and delete saved keys", role: .destructive) {
                    perform {
                        code = nil
                        tracks = []
                        zones = []
                        try Credentials.clear()
                        try await player.disconnect()
                    }
                }
            }
            if !tracks.isEmpty {
                Section("Library") {
                    ForEach(tracks.indices, id: \.self) { index in
                        Button(tracks[index].label) {
                            player.loadTracks(tracks, start: index)
                            dismiss()
                        }
                    }
                }
            }
        }
        .disabled(busy)
        .onAppear { perform {} }
        .onDisappear { browser.cancel() }
        .onChange(of: service) { _, _ in
            server = ""
            username = ""
            secret = ""
            code = nil
            notice = ""
        }
    }

    @ViewBuilder private var serverFields: some View {
        if let code {
            Text(Display.text("Confirm code %1$@ in %2$@.", code, service))
            if service == "Plex", let url = URL(string: "https://plex.tv/link") {
                Link("Open Plex", destination: url)
            }
            Button("Check approval") {
                perform {
                    if try await Task.detached(operation: { try library.confirmLogin() }).value {
                        self.code = nil
                        notice = Display.text("Connected")
                    } else { notice = Display.text("Waiting for approval.") }
                }
            }
            Button("Cancel") { self.code = nil }
        } else {
            if service != "Plex" {
                TextField("Server address", text: $server)
                    .autocorrectionDisabled().textInputAutocapitalization(.never).keyboardType(.URL)
                    .onChange(of: server) { _, _ in secret = "" }
            }
            if service == "Roon Server" { Text("Enter a private IP address and port, then approve the extension in Roon.") }
            if service == "Volumio" { Text("Use HTTP only on a trusted local network.") }
            if account { TextField("Username", text: $username).autocorrectionDisabled().textInputAutocapitalization(.never) }
            if account || token {
                SecureField(Display.text(token ? "API key or token" : "Password"), text: $secret)
            }
            if token { Text("The key is saved in Keychain. Leave this field blank to sign in again.") }
            Button("Connect") { perform { try await connect() } }
        }
    }

    private func webLogin() async throws {
        let redirect = "app.ferrodeck.ios://auth/" + service.lowercased()
        let url = try library.startLogin(service: service, clientId: client, redirect: redirect)
        let callback = try await browser.login(url)
        let result = try await Task.detached { try library.finishLogin(callback: callback) }.value
        try Credentials.save(result.token, scope: result.service)
        notice = Display.text("Connected to %@.", result.service)
    }

    private func connect() async throws {
        let name = service
        let address = server.trimmingCharacters(in: .whitespacesAndNewlines)
        let scope = name + "\n" + address
        let key = token && secret.isEmpty ? try Credentials.read(scope) : secret
        secret = ""
        let user = username
        code = try await Task.detached { try library.login(service: name, server: address, user: user, secret: key) }.value
        if token { try Credentials.save(key, scope: scope) }
        if code == nil { notice = Display.text("Connected") }
    }

    private func send(_ action: Transport, _ zone: Zone) {
        perform { try await Task.detached { try library.control(zone: zone.id, action: action) }.value }
    }

    private func perform(_ action: @escaping () async throws -> Void) {
        guard !busy else { return }
        busy = true
        notice = ""
        Task {
            defer { busy = false }
            do {
                try await action()
                tracks = try await Task.detached { try library.catalog() }.value
                zones = try await Task.detached { try library.zones() }.value
            } catch let error as PlaybackError {
                notice = error.message
            } catch { notice = Display.text("The operation failed or was cancelled.") }
        }
    }
}

private struct AppleCatalog: View {
    let player: Player
    private let music = ApplicationMusicPlayer.shared
    @ObservedObject private var state = ApplicationMusicPlayer.shared.state
    @State private var query = ""
    @State private var results: [MusicKit.Song] = []
    @State private var notice = ""
    @State private var current: MusicKit.Song?
    @State private var busy = false

    var body: some View {
        List {
            Section {
                TextField("Title or artist", text: $query)
                Button("Search Apple Music") { search() }.disabled(query.isEmpty || busy)
                if !notice.isEmpty { Text(notice) }
                if busy { ProgressView() }
            }
            if let current {
                Section("Apple Music") {
                    Text(current.title + " · " + current.artistName)
                    Button(Display.text(state.playbackStatus == .playing ? "Pause" : "Resume")) {
                        if state.playbackStatus == .playing { music.pause() } else { play(nil) }
                    }
                    Button("Stop") { music.stop(); self.current = nil }
                }
            }
            ForEach(results) { song in
                Button(song.title + " · " + song.artistName) { play(song) }
                    .disabled(player.busy || busy)
            }
        }
        .navigationTitle("Apple Music")
        .onDisappear { if current != nil { music.stop() } }
    }

    private func search() {
        busy = true
        notice = ""
        Task {
            defer { busy = false }
            do {
                guard await MusicAuthorization.request() == .authorized else {
                    notice = Display.text("Allow access to Apple Music to continue.")
                    return
                }
                let subscription = try await MusicSubscription.current
                guard subscription.canPlayCatalogContent else {
                    notice = Display.text("An Apple Music subscription is required for playback.")
                    return
                }
                let request = MusicCatalogSearchRequest(term: query, types: [MusicKit.Song.self])
                results = Array(try await request.response().songs)
                if results.isEmpty { notice = Display.text("No results.") }
            } catch { notice = Display.text("MusicKit is unavailable. Check your sign-in and app permissions.") }
        }
    }

    private func play(_ song: MusicKit.Song?) {
        busy = true
        Task {
            defer { busy = false }
            do {
                try await player.pauseForMusic()
                if let song {
                    music.queue = ApplicationMusicPlayer.Queue(for: [song])
                    current = song
                }
                try await music.play()
            } catch { notice = Display.text("Apple Music playback failed.") }
        }
    }
}
