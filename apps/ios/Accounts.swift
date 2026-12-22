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
    @State private var libraries: [MediaLibrary] = []
    @State private var zones: [Zone] = []
    @State private var assistantConnected = false
    @State private var notice = ""
    @State private var rememberPlex = true
    @State private var busy = false

    private var account: Bool { ["Emby", "Airsonic", "Audiobookshelf", "OpenSubsonic", "WebDAV"].contains(service) }
    private var assistant: Bool { service == "Music Assistant" }
    private var token: Bool { service == "Navidrome" || assistant || (service == "OpenSubsonic" && username.isEmpty) }
    private var client: String {
        let key = service == "Spotify" ? "SpotifyClientID" : "TidalClientID"
        return Bundle.main.object(forInfoDictionaryKey: key) as? String ?? ""
    }

    var body: some View {
        List {
            if !libraries.isEmpty {
                Section("Libraries") {
                    NavigationLink {
                        browse(nil)
                    } label: {
                        Label("All libraries", systemImage: "magnifyingglass")
                    }
                    ForEach(libraries, id: \.self) { item in
                        NavigationLink {
                            browse(item)
                        } label: {
                            LabeledContent(item.name, value: item.service)
                        }
                        .swipeActions(allowsFullSwipe: false) {
                            Button("Disconnect server", role: .destructive) {
                                perform {
                                    defer { libraries.removeAll { $0.provider == item.provider } }
                                    try await player.disconnect(provider: item.provider)
                                }
                            }
                        }
                    }
                }
            }
            Section {
                Picker("Service", selection: $service) {
                    ForEach(["Jellyfin", "Navidrome", "Airsonic", "Emby", "Plex", "Audiobookshelf",
                             "Volumio", "Roon Server", "Music Assistant", "MPD", "Apple Music", "Spotify",
                             "TIDAL", "Deezer", "OpenSubsonic", "WebDAV"], id: \.self) { Text($0) }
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
                        ZoneControls(zone: zone) { send($0, zone) }
                        if assistantConnected {
                            NavigationLink {
                                AssistantTracks(library: library, zone: zone)
                            } label: {
                                Label("Browse tracks", systemImage: "music.note.list")
                            }
                        }
                    }
                }
            }
            Section {
                Button("Refresh") { perform(refresh: true) {} }
                Button("Disconnect all and delete saved keys", role: .destructive) {
                    perform {
                        code = nil
                        libraries = []
                        zones = []
                        try Credentials.clear()
                        try await player.disconnect()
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

    private func browse(_ selection: MediaLibrary?) -> some View {
        LibraryBrowser(library: library, selection: selection, libraries: libraries, player: player,
                       close: dismiss, parent: nil, view: selection?.isMusic == true ? .albums : .tracks)
    }

    @ViewBuilder private var serverFields: some View {
        if let code {
            Text(Display.text("Confirm code %1$@ in %2$@.", code, service))
            if service == "Plex", let url = URL(string: "https://plex.tv/link") {
                Link("Open Plex", destination: url)
            }
            Button("Check approval") {
                perform {
                    if let approved = try await Task.detached(operation: { try library.confirmLogin() }).value {
                        self.code = nil
                        notice = Display.text("Connected")
                        if !approved.isEmpty && rememberPlex {
                            do { try Credentials.save(approved.base64EncodedString(), scope: "Plex") }
                            catch { notice = Display.text("Could not save your Plex sign-in. Connected for this session only.") }
                        }
                    } else { notice = Display.text("Waiting for approval.") }
                }
            }
            Button("Cancel") { self.code = nil }
        } else {
            let http = assistant && server.trimmingCharacters(in: .whitespacesAndNewlines).lowercased().hasPrefix("http://")
            if assistant {
                Text("Use the Music Assistant address and a token from Settings → Profile → Security. For the Home Assistant app, use the host IP and port 8095.")
            }
            if service == "OpenSubsonic" {
                Text("Requires formPost v1. Enter a username and password, or leave the username blank and enter an API key.")
            }
            if service != "Plex" {
                TextField("Server address", text: $server, prompt: assistant ? Text(verbatim: "http://192.168.1.10:8095") : nil)
                    .autocorrectionDisabled().textInputAutocapitalization(.never).keyboardType(.URL)
                    .onChange(of: server) { _, _ in secret = "" }
            }
            if service == "Plex" {
                Button("Use saved Plex sign-in") {
                    perform {
                        guard let device = Data(base64Encoded: try Credentials.read("Plex")) else {
                            throw PlaybackError.Unavailable
                        }
                        try await Task.detached { try library.restorePlex(credential: device) }.value
                        notice = Display.text("Connected")
                    }
                }
                Toggle("Remember Plex on this device", isOn: $rememberPlex)
            }
            if service == "WebDAV" { Text("Enter the HTTPS address of a WebDAV music folder. Files are read only.") }
            if service == "Roon Server" { Text("Enter a private IP address and port, then approve the extension in Roon.") }
            if service == "Volumio" { Text("Use HTTP only on a trusted local network.") }
            if service == "MPD" { Text("Enter the private IPv4 address and port of a password-free MPD server on a trusted LAN.") }
            if account {
                TextField("Username", text: $username).autocorrectionDisabled().textInputAutocapitalization(.never)
                    .onChange(of: username) { _, _ in if service == "OpenSubsonic" { secret = "" } }
            }
            if account || token {
                SecureField(Display.text(assistant ? "Profile token" : token ? "API key or token" : "Password"), text: $secret)
            }
            if token { Text("The key is saved in Keychain. Leave this field blank to sign in again.") }
            if http { Text("HTTP sends your token unencrypted. Use only a trusted network.").foregroundStyle(.red) }
            Button(Display.text(http ? "Connect via HTTP" : "Connect")) { perform { try await connect() } }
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

    private func perform(refresh: Bool = false, _ action: @escaping () async throws -> Void) {
        guard !busy else { return }
        busy = true
        notice = ""
        Task {
            defer { busy = false }
            do {
                try await action()
                let catalog = await Task.detached {
                    try refresh ? library.refreshLibraries() : library.libraries()
                }.result
                if case .success(let items) = catalog { libraries = items }
                let remote = try await Task.detached {
                    try (library.zones(), library.assistantConnected())
                }.value
                zones = remote.0
                assistantConnected = remote.1
                _ = try catalog.get()
            } catch let error as PlaybackError {
                notice = error.message
            } catch { notice = Display.text("The operation failed or was cancelled.") }
        }
    }
}

private struct ZoneControls: View {
    let zone: Zone
    let send: (Transport) -> Void

    var body: some View {
        VStack(alignment: .leading) {
            Text(zone.name).bold()
            Text([zone.title, zone.artist].filter { !$0.isEmpty }.joined(separator: " · "))
            HStack {
                Button("Previous") { send(.previous) }
                Button(Display.text(zone.playing ? "Pause" : "Play")) { send(zone.playing ? .pause : .play) }
                Button("Next") { send(.next) }
            }.buttonStyle(.bordered)
            if let volume = zone.volume {
                HStack {
                    Button("Volume down", systemImage: "minus") { send(.volumeDown) }
                    Text("Volume")
                    Text(verbatim: "\(volume)%")
                    Button("Volume up", systemImage: "plus") { send(.volumeUp) }
                }.labelStyle(.iconOnly).buttonStyle(.bordered)
            }
        }
    }
}

private struct AssistantTracks: View {
    let library: MusicLibrary
    @State var zone: Zone
    @State private var draft = ""
    @State private var query = ""
    @State private var number: UInt32 = 0
    @State private var page: RemotePage?
    @State private var queued: UInt64?
    @State private var notice = ""
    @State private var busy = false

    var body: some View {
        List {
            Section {
                ZoneControls(zone: zone) { action in
                    command { try library.control(zone: $0, action: action) }
                }
                HStack {
                    TextField("Title or artist", text: $draft).submitLabel(.search).onSubmit(search)
                    Button("Search", action: search).buttonStyle(.bordered)
                }
                if !query.isEmpty { Text(Display.text("Results for “%@”", query)) }
            }
            if let page {
                if page.tracks.isEmpty { Text("No results.") }
                ForEach(page.tracks, id: \.id) { track in
                    VStack(alignment: .leading) {
                        Text(track.title)
                        Text(track.artist).font(.subheadline).foregroundStyle(.secondary)
                        HStack {
                            Button("Play") {
                                command { try library.playTrack(id: $0, track: track.id, append: false) }
                            }
                            Button(Display.text(queued == track.id ? "Queued" : "Add to queue")) {
                                command(append: track.id) { try library.playTrack(id: $0, track: track.id, append: true) }
                            }
                        }.buttonStyle(.bordered)
                    }
                }
                if number > 0 || page.more {
                    HStack {
                        Button("Previous page") { load(query, number - 1) }.disabled(number == 0)
                        Button("Next page") { load(query, number + 1) }.disabled(!page.more)
                    }.buttonStyle(.bordered)
                }
            }
        }
        .id(number)
        .disabled(busy)
        .overlay { if busy { ProgressView() } }
        .alert(notice, isPresented: Binding(get: { !notice.isEmpty }, set: { if !$0 { notice = "" } })) {
            Button("OK") { notice = "" }
        }
        .navigationTitle(zone.name)
        .task { if page == nil { load("", 0) } }
    }

    private func search() { load(draft.trimmingCharacters(in: .whitespacesAndNewlines), 0) }

    private func load(_ text: String, _ next: UInt32) {
        perform {
            page = try await Task.detached { try library.tracks(query: text, page: next) }.value
            query = text
            number = next
            queued = nil
        }
    }

    private func command(append: UInt64? = nil, _ action: @escaping (String) throws -> Void) {
        let id = zone.id
        perform {
            queued = nil
            let current = try await Task.detached {
                try action(id)
                return append == nil ? try library.zones().first { $0.id == id } : nil
            }.value
            if let current { zone = current }
            queued = append
        }
    }

    private func perform(_ action: @escaping () async throws -> Void) {
        guard !busy else { return }
        busy = true
        Task {
            defer { busy = false }
            do { try await action() }
            catch { notice = (error as? PlaybackError)?.message ?? Display.text("The operation failed or was cancelled.") }
        }
    }
}

private extension MusicLibrary {
    func page(selection: MediaLibrary?, view: LibraryView, parent: LibraryItem?,
              request: LibraryResults<MusicTrack, LibraryItem>.Request) async throws -> CatalogPage {
        try Task.checkCancellation()
        if let id = request.continuation { return try continueCatalog(id: id) }
        return try catalog(selection: selection, view: view, parent: parent?.id ?? "",
                           query: request.query, more: request.more)
    }
}

private extension LibraryView {
    var title: String {
        switch self {
        case .artists: Display.text("Artists")
        case .albums: Display.text("Albums")
        case .tracks: Display.text("Tracks")
        case .genres, .genre: Display.text("Genres")
        case .favorites: Display.text("Favorites")
        case .playlists, .playlist: Display.text("Playlists")
        }
    }

    /// What an entry of this list opens.
    var inside: LibraryView {
        switch self {
        case .artists: .albums
        case .genres: .genre
        case .playlists: .playlist
        default: .tracks
        }
    }

    /// The list with the entry that holds these tracks or albums.
    var outside: LibraryView? {
        switch self {
        case .albums: .artists
        case .tracks: .albums
        case .playlist: .playlists
        default: nil
        }
    }
}

private struct LibraryRow: View {
    let library: MusicLibrary
    let selection: MediaLibrary
    let item: LibraryItem
    let artist: Bool
    let showSource: Bool
    @State private var image: CGImage?

    var body: some View {
        HStack(spacing: 12) {
            ZStack {
                Color.secondary.opacity(0.12)
                if let image { Image(decorative: image, scale: 1).resizable().scaledToFill() }
                else { Image(systemName: artist ? "person.fill" : "music.note").foregroundStyle(.secondary) }
            }
            .frame(width: 48, height: 48)
            .clipShape(RoundedRectangle(cornerRadius: artist ? 24 : 6))
            .accessibilityHidden(true)
            VStack(alignment: .leading) {
                Text(item.title)
                if !item.subtitle.isEmpty { Text(item.subtitle).font(.subheadline).foregroundStyle(.secondary) }
                if showSource { Text(selection.service + " · " + selection.name).font(.caption).foregroundStyle(.secondary) }
            }
        }
        .task(id: item.coverId) {
            image = nil
            guard let id = item.coverId else { return }
            let thumbnail = await Task.detached(priority: .utility) { () -> CGImage? in
                guard let data = try? library.artwork(selection: selection, coverId: id) else { return nil }
                return Track.thumbnail(data, size: 160)
            }.value
            if !Task.isCancelled { image = thumbnail }
        }
    }
}

private struct LibraryBrowser: View {
    let library: MusicLibrary
    let selection: MediaLibrary?
    let libraries: [MediaLibrary]
    let player: Player
    let close: DismissAction
    let parent: LibraryItem?
    @State var view: LibraryView
    @State private var target: LibraryView = .tracks
    @State private var draft = ""
    @State private var results = LibraryResults<MusicTrack, LibraryItem>()
    @State private var saving: PlaylistSelection?
    @State private var saved = [Bool]()
    @State private var marks = TrackMarks()

    var body: some View {
        if parent == nil {
            content
                .searchable(text: $draft, placement: .navigationBarDrawer(displayMode: .always),
                            prompt: Text(target == .tracks ? Display.text("Title, artist or album") : target.title))
                .onSubmit(of: .search) {
                    results.search(draft)
                    view = results.query.isEmpty ? .tracks : target
                }
        } else { content }
    }

    private func choices(_ views: [LibraryView]) -> some View {
        ForEach(views, id: \.self) { option in
            Text(option.title).tag(option)
        }
    }

    private var content: some View {
        List {
            if parent == nil, selection?.isMusic ?? libraries.contains(where: \.isMusic) {
                Picker("Search for", selection: $target) { choices([.artists, .albums, .tracks]) }.pickerStyle(.menu)
            }
            if let selection, selection.isMusic, parent == nil, results.query.isEmpty {
                Picker("Library", selection: Binding(get: { view }, set: { tab in
                    view = tab
                    draft = ""
                    results.search("")
                })) { choices([.artists, .albums, .tracks, .genres, .favorites, .playlists]) }.pickerStyle(.menu)
            }
            if !results.query.isEmpty {
                Section(view.title + " · " + Display.text("Results for “%@”", results.query)) {
                    Button("Show all tracks") {
                        view = .tracks
                        draft = ""
                        results.search("")
                    }
                }
            }
            ForEach(results.items, id: \.self) { item in
                let source = selection ?? libraries[Int(item.libraryIndex)]
                NavigationLink {
                    LibraryBrowser(library: library, selection: source, libraries: libraries, player: player,
                                   close: close, parent: item, view: view.inside)
                } label: {
                    LibraryRow(library: library, selection: source, item: item, artist: view == .artists,
                               showSource: selection == nil)
                }
            }
            ForEach(results.tracks.indices, id: \.self) { index in
                let track = results.tracks[index]
                HStack {
                    Button {
                        player.loadTracks(results.tracks, start: index, catalog: library)
                        close()
                    } label: {
                        VStack(alignment: .leading) {
                            Text(track.title).foregroundStyle(.primary)
                            let service = libraries.first { $0.provider == track.provider }?.service ?? ""
                            Text([track.artist, track.album, service].filter { !$0.isEmpty }.joined(separator: " · "))
                                .font(.subheadline).foregroundStyle(.secondary)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .disabled(player.busy)
                    PlaylistStar(track: track, index: index, selection: $saving, saved: saved)
                    TrackMenu(player: player, track: track, marks: marks, index: index)
                }
            }
            if results.request != nil {
                ProgressView()
            } else if let error = results.error {
                Text(error)
                Button("Retry") {
                    if results.hasMore { results.loadMore() }
                    else { results.search(results.query) }
                }
            } else if results.hasMore {
                Button("Load more") { results.loadMore() }
            } else if results.tracks.isEmpty && results.items.isEmpty {
                Text("No results.")
            }
        }
        .navigationTitle(parent?.title ?? selection?.name ?? Display.text("All libraries"))
        .playlistPicker(player, tracks: results.tracks, selection: $saving, saved: $saved)
        .trackMarks(player, tracks: results.tracks, marks: $marks)
        .safeAreaInset(edge: .bottom) { ChangeNotice(player: player) }
        .toolbar {
            if let selection, let id = parent?.id, let list = view.outside {
                Button("Download", systemImage: "arrow.down.circle") {
                    player.change { try $0.downloadGroup(selection: selection, view: list, id: id) }
                }
            }
        }
        .onAppear {
            // Opening a child replaces the server cursor for the previous list.
            if results.hasMore { results.search(results.query) }
        }
        .task(id: results.request) { [request = results.request] in
            guard let request else { return }
            do {
                let page = try await library.page(selection: selection, view: view, parent: parent, request: request)
                guard !Task.isCancelled else { return }
                guard selection != nil || page.items.allSatisfy({ libraries.indices.contains(Int($0.libraryIndex)) })
                else { throw PlaybackError.Unavailable }
                results.receive(request, items: page.items, tracks: page.tracks,
                                hasMore: page.hasMore, continuation: page.continuation)
            } catch {
                guard !Task.isCancelled else { return }
                let message = (error as? PlaybackError)?.message ?? Display.text("The operation failed or was cancelled.")
                results.fail(request, message: message)
            }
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
