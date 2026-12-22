import SwiftUI
import UniformTypeIdentifiers

struct PlaylistSelection: Identifiable {
    let id = UUID()
    let track: MusicTrack
}

struct PlaylistStar: View {
    let track: MusicTrack
    let index: Int
    @Binding var selection: PlaylistSelection?
    let saved: [Bool]

    var body: some View {
        let included = saved.indices.contains(index) && saved[index]
        Button {
            selection = PlaylistSelection(track: track)
        } label: {
            Image(systemName: included ? "star.fill" : "star").frame(width: 44, height: 44)
        }
        .buttonStyle(.borderless)
        .accessibilityLabel(Display.text("Add to playlist") + " · " + track.label)
        .accessibilityValue(included ? Display.text("Already added") : "")
    }
}

private struct MembershipRequest: Equatable {
    let tracks: [MusicTrack]
    let revision: Int
}

extension View {
    @MainActor func playlistPicker(_ player: Player, tracks: [MusicTrack],
                                   selection: Binding<PlaylistSelection?>, saved: Binding<[Bool]>) -> some View {
        self.sheet(item: selection) { item in
            PlaylistPicker(player: player, track: item.track)
        }
        .task(id: MembershipRequest(tracks: tracks, revision: player.playlistRevision)) {
            guard !tracks.isEmpty else { saved.wrappedValue = []; return }
            let flags = try? await Task.detached {
                let library = try await Store.shared.library()
                return try library.playlistMembership(tracks: tracks)
            }.value
            if !Task.isCancelled { saved.wrappedValue = flags ?? [] }
        }
    }
}

private struct PlaylistPicker: View {
    let player: Player
    let track: MusicTrack
    @Environment(\.dismiss) private var dismiss
    @State private var choices: [PlaylistChoice] = []
    @State private var name = ""
    @State private var busy = true
    @State private var failure: String?
    @State private var added: UInt32?
    @State private var created = false
    @State private var server = false
    @State private var lists: [ServerPlaylist] = []
    @State private var confirm: Int?
    @State private var sent: String?
    @State private var uncertain = false

    private var service: String { playlistService(provider: track.provider, id: track.id) }

    var body: some View {
        NavigationStack {
            List {
                Text(track.label).font(.headline)
                if busy { ProgressView() }
                if let failure { Text(failure).foregroundStyle(.red) }
                if server && failure != nil {
                    if uncertain { Text("Please check the server before trying again.") }
                } else if let sent {
                    Text(Display.text("Added to %@", sent))
                } else if let confirm {
                    Text(confirm < 0 ? name : lists[confirm].name)
                    Button("Save to server") { send(confirm) }
                } else if let added {
                    Text(Display.text("Added to %@", created ? name : choices[Int(added)].name))
                    Button("Undo") { save(nil) }
                } else {
                    if !server && !service.isEmpty {
                        Button(Display.text("Server playlists") + " · " + service) {
                            failure = nil
                            name = ""
                            busy = true
                            server = true
                        }
                    }
                    Section("New playlist") {
                        TextField("Playlist name", text: $name)
                        Button("Create and add") {
                            if server { confirm = -1 } else { save(nil) }
                        }
                            .disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    if server {
                        ForEach(lists.indices, id: \.self) { i in
                            Button(lists[i].name) { confirm = i }
                        }
                    } else {
                        ForEach(choices.indices, id: \.self) { i in
                            Button { save(UInt32(i)) } label: {
                                HStack {
                                    Text(choices[i].name)
                                    Spacer()
                                    if choices[i].included { Label("Add again", systemImage: "checkmark") }
                                }
                            }
                        }
                    }
                }
            }
            .disabled(busy)
            .navigationTitle(server ? Display.text("Server playlists") + " · " + service : Display.text("Add to playlist"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                Button(added == nil && sent == nil ? Display.text("Cancel") : Display.text("Done")) { dismiss() }
                    .disabled(busy)
            }
        }
        .interactiveDismissDisabled(busy)
        .task(id: server) {
            defer { busy = false }
            do {
                let library = try await Store.shared.library()
                if server {
                    lists = try await Task.detached { try library.serverPlaylists(track: track) }.value
                } else {
                    choices = try await Task.detached { try library.playlistChoices(track: track) }.value
                }
            } catch { failure = (error as? PlaybackError)?.message ?? Display.text("Couldn’t open the library.") }
        }
    }

    private func send(_ index: Int) {
        guard !busy else { return }
        busy = true
        let list = index < 0 ? nil : lists[index]
        let title = list?.name ?? name.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            defer { busy = false }
            do {
                let library = try await Store.shared.library()
                try await Task.detached {
                    try library.saveToServer(track: track, playlist: list, name: list == nil ? title : "")
                }.value
                sent = title
            } catch {
                uncertain = true
                failure = (error as? PlaybackError)?.message ?? Display.text("Couldn’t process the playlist.")
            }
        }
    }

    private func save(_ index: UInt32?) {
        guard !busy else { return }
        busy = true
        failure = nil
        let undo = added
        let newList = created
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            defer { busy = false }
            do {
                let library = try await Store.shared.library()
                if undo == nil { try player.rememberFile(track) }
                let result = try await Task.detached { () throws -> UInt32? in
                    if let undo {
                        try library.undoPlaylistAdd(index: undo, track: track, created: newList)
                        return nil
                    }
                    if let index {
                        try library.addTrack(index: index, track: track)
                        return index
                    }
                    return try library.createListWithTrack(name: title, track: track)
                }.value
                player.playlistRevision += 1
                if undo != nil { dismiss() }
                else {
                    name = title
                    created = index == nil
                    added = result
                }
            } catch { failure = (error as? PlaybackError)?.message ?? Display.text("Couldn’t process the playlist.") }
        }
    }
}

struct LibraryScreen: View {
    let player: Player
    @Environment(\.dismiss) private var dismiss
    @State private var section = 0
    @State private var library: MusicLibrary?
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            Group {
                if let library {
                    switch section {
                    case 1: PlaylistEditor(player: player, library: library)
                    case 2: CacheSettings(player: player, library: library)
                    case 3: Downloads(player: player, library: library, close: dismiss)
                    case 4: Radio(player: player, library: library, close: dismiss)
                    case 5: PlaybackSettings(player: player)
                    default: Accounts(player: player, library: library)
                    }
                } else if let failure {
                    Text(failure)
                } else {
                    ProgressView()
                }
            }
            .navigationTitle("Library")
            .navigationBarTitleDisplayMode(.inline)
            .safeAreaInset(edge: .top) {
                VStack {
                    Picker("Section", selection: $section) {
                        Text("Sources").tag(0)
                        Text("Playlists").tag(1)
                        Text("Downloads").tag(3)
                        Text("Radio").tag(4)
                        Text("Playback").tag(5)
                        Text("Cache").tag(2)
                    }
                    .pickerStyle(.menu)
                    ChangeNotice(player: player)
                }
                .padding(.horizontal)
            }
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    if let settings = URL(string: UIApplication.openSettingsURLString) {
                        Link(destination: settings) {
                            Label("Language", systemImage: "globe").labelStyle(.titleAndIcon)
                        }
                        .accessibilityHint("Choose English, German or Russian in iOS Settings.")
                    }
                }
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
        .task {
            section = player.deck ? 1 : 0
            player.notice = nil
            player.watchDownloads()
            do { library = try await Store.shared.library() }
            catch { failure = Display.text("Couldn’t open the library.") }
        }
    }
}

private struct CacheSettings: View {
    let player: Player
    let library: MusicLibrary
    @State private var info: CacheInfo?
    @State private var custom = ""
    @State private var clear = false
    @State private var failed = false
    @State private var busy = false
    private let limits: [UInt64] = [0, 256, 512, 1000, 2000, 5000, 10000]

    var body: some View {
        Form {
            if let info {
                let current = info.limit / 1_000_000
                Section("Offline and streaming cache") {
                    Picker("Size limit", selection: Binding(get: { current }, set: { update($0, info.automatic) })) {
                        ForEach(limits, id: \.self) { value in
                            Text(Display.limit(value)).tag(value)
                        }
                        if !limits.contains(current) { Text(Display.limit(current)).tag(current) }
                    }
                    HStack {
                        TextField("Custom size in MB", text: $custom).keyboardType(.numberPad)
                        Button("Apply") {
                            if let value = Display.cacheSize(custom) { update(value, info.automatic) }
                        }.disabled(Display.cacheSize(custom) == nil)
                    }
                    Toggle("Automatically cache tracks I play", isOn: Binding(
                        get: { info.automatic }, set: { update(current, $0) }
                    )).disabled(current == 0)
                }
                Section("Storage") {
                    LabeledContent("Audio", value: size(info.audio))
                    LabeledContent("Artwork", value: size(info.covers))
                    LabeledContent("Used", value: size(info.audio + info.covers))
                    Button("Clear cache", role: .destructive) { clear = true }
                }
            }
        }
        .disabled(busy)
        .task(id: player.playing) {
            repeat {
                info = await Task.detached { library.cacheInfo() }.value
                if !player.playing { return }
                try? await Task.sleep(for: .seconds(1))
            } while !Task.isCancelled
        }
        .confirmationDialog("Delete all cached audio and artwork?", isPresented: $clear, titleVisibility: .visible) {
            Button("Clear cache", role: .destructive) { update(nil, false) }
            Button("Cancel", role: .cancel) {}
        }
        .alert("Couldn’t update the cache.", isPresented: $failed) { Button("OK") {} }
    }

    private func size(_ bytes: UInt64) -> String {
        Display.text("%@ MB", (Double(bytes) / 1e6).formatted(.number.precision(.fractionLength(2))))
    }

    private func update(_ limit: UInt64?, _ automatic: Bool) {
        busy = true
        Task {
            defer { busy = false }
            do {
                info = try await Task.detached {
                    if let limit { try library.configureCache(megabytes: limit, automatic: automatic) }
                    else { try library.clearCache() }
                    return library.cacheInfo()
                }.value
                custom = ""
            } catch { failed = true }
        }
    }
}

private struct PlaylistFile: FileDocument {
    static let m3u = UTType(filenameExtension: "m3u8") ?? .plainText
    static var readableContentTypes: [UTType] { [.json, m3u] }
    let data: Data

    init(_ text: String) { data = Data(text.utf8) }
    init(configuration: ReadConfiguration) throws {
        guard let data = configuration.file.regularFileContents else { throw CocoaError(.fileReadCorruptFile) }
        self.data = data
    }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: data)
    }

    static func read(_ url: URL) throws -> String {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        let limit = 2 * 1024 * 1024
        guard let data = try file.read(upToCount: limit + 1), data.count <= limit,
              let text = String(data: data, encoding: .utf8) else { throw CocoaError(.fileReadCorruptFile) }
        return text
    }
}

private struct PlaylistEditor: View {
    let player: Player
    let library: MusicLibrary
    @Environment(\.dismiss) private var dismiss
    @State private var lists: [SavedList] = []
    @State private var selected: UInt32 = 0
    @State private var name = ""
    @State private var json = false
    @State private var importing = false
    @State private var exporting = false
    @State private var deleting = false
    @State private var busy = false
    @State private var failed = false
    @State private var document: PlaylistFile?

    private var list: SavedList? {
        lists.indices.contains(Int(selected)) ? lists[Int(selected)] : nil
    }

    var body: some View {
        List {
            Section("My playlists") {
                if !lists.isEmpty {
                    Picker("Playlist", selection: $selected) {
                        ForEach(lists.indices, id: \.self) { i in Text(lists[i].name).tag(UInt32(i)) }
                    }
                }
                TextField("Playlist name", text: $name)
                HStack {
                    Button("New") { edit { try library.createList(name: name) } }
                    if list != nil {
                        Button("Rename") { edit { try library.renameList(index: selected, name: name); return selected } }
                    }
                }
                .buttonStyle(.bordered)
                .disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                if list != nil {
                    HStack {
                        Button("Move up") { moveList(selected - 1) }.disabled(selected == 0)
                        Button("Move down") { moveList(selected + 1) }.disabled(Int(selected) == lists.count - 1)
                        Button("Delete", role: .destructive) { deleting = true }
                    }
                    .buttonStyle(.borderless)
                }
            }
            Section {
                Picker("Format", selection: $json) {
                    Text("M3U8").tag(false)
                    Text("JSON").tag(true)
                }.pickerStyle(.segmented)
                HStack {
                    Button("Import") { importing = true }
                    Button("Export") { export() }.disabled(list == nil)
                    if let tracks = list?.tracks, tracks.contains(where: { !$0.provider.isEmpty }) {
                        Button("Download") { player.change { try $0.download(tracks: tracks) } }
                    }
                }.buttonStyle(.bordered)
            }
            if let list {
                Section(list.name) {
                    if let item = player.current, !item.live {
                        Button {
                            do {
                                try player.rememberFile(item)
                                edit { try library.addTrack(index: selected, track: item); return selected }
                            } catch { failed = true }
                        } label: { Label(item.title, systemImage: "plus") }
                    }
                    ForEach(list.tracks.indices, id: \.self) { i in
                        Button(list.tracks[i].label) {
                            player.loadTracks(list.tracks, start: i)
                            dismiss()
                        }
                        .swipeActions {
                            Button("Remove", role: .destructive) {
                                edit { try library.removeTrack(index: selected, position: UInt32(i)); return selected }
                            }
                        }
                        .accessibilityAction(named: "Move up") { if i > 0 { move(i, i - 1) } }
                        .accessibilityAction(named: "Move down") { if i + 1 < list.tracks.count { move(i, i + 1) } }
                    }
                    .onMove { offsets, target in
                        if offsets.count == 1, let from = offsets.first { move(from, target > from ? target - 1 : target) }
                    }
                }
            }
        }
        .disabled(busy)
        .toolbar { EditButton() }
        .onAppear { edit { selected } }
        .confirmationDialog(Display.text("Delete “%@”?", list?.name ?? ""), isPresented: $deleting, titleVisibility: .visible) {
            Button("Delete playlist", role: .destructive) { edit { try library.deleteList(index: selected); return 0 } }
            Button("Cancel", role: .cancel) {}
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.data]) { result in
            guard case .success(let url) = result else { return }
            let local = player.current.map { [$0] } ?? []
            edit {
                try library.importList(data: PlaylistFile.read(url), name: url.deletingPathExtension().lastPathComponent,
                                       json: json, local: local)
            }
        }
        .fileExporter(isPresented: $exporting, document: document, contentType: json ? .json : PlaylistFile.m3u,
                      defaultFilename: (list?.name ?? Display.text("Playlist")) + (json ? ".json" : ".m3u8")) { result in
            if case .failure = result { failed = true }
        }
        .alert("Couldn’t process the playlist.", isPresented: $failed) { Button("OK") {} }
    }

    private func edit(_ change: @escaping () throws -> UInt32) {
        busy = true
        Task {
            defer { busy = false }
            do {
                let result = try await Task.detached { (try change(), try library.lists()) }.value
                lists = result.1
                player.playlistRevision += 1
                selected = result.0
                name = ""
            } catch { failed = true }
        }
    }

    private func moveList(_ to: UInt32) {
        edit { try library.moveList(source: selected, destination: to); return to }
    }

    private func move(_ source: Int, _ destination: Int) {
        edit {
            try library.moveTrack(index: selected, source: UInt32(source), destination: UInt32(destination))
            return selected
        }
    }

    private func export() {
        busy = true
        let index = selected
        let format = json
        Task {
            defer { busy = false }
            do {
                let text = try await Task.detached { try library.exportList(index: index, json: format) }.value
                document = PlaylistFile(text)
                exporting = true
            } catch { failed = true }
        }
    }
}
