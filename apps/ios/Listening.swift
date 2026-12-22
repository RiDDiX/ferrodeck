import SwiftUI

/// One entry per track. None means that the source has no favorites.
struct TrackMarks {
    var liked: [Bool?] = []
    var stored: [Bool] = []

    func liked(_ index: Int) -> Bool? { liked.indices.contains(index) ? liked[index] : nil }
    func stored(_ index: Int) -> Bool { stored.indices.contains(index) && stored[index] }
}

private struct MarksRequest: Equatable {
    let tracks: [MusicTrack]
    let revision: Int
}

extension View {
    @MainActor func trackMarks(_ player: Player, tracks: [MusicTrack], marks: Binding<TrackMarks>) -> some View {
        task(id: MarksRequest(tracks: tracks, revision: player.markRevision)) {
            let found = try? await Task.detached {
                let library = try await Store.shared.library()
                return TrackMarks(liked: try library.favorites(tracks: tracks), stored: library.downloaded(tracks: tracks))
            }.value
            if !Task.isCancelled { marks.wrappedValue = found ?? TrackMarks() }
        }
    }
}

struct Heart: View {
    let player: Player
    let track: MusicTrack
    let liked: Bool?

    var body: some View {
        if let liked {
            Button { player.change { try $0.setFavorite(track: track, favorite: !liked) } } label: {
                Image(systemName: liked ? "heart.fill" : "heart").frame(width: 44, height: 44)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(Display.text(liked ? "Remove from favorites" : "Add to favorites") + " · " + track.label)
        }
    }
}

struct TrackMenu: View {
    let player: Player
    let track: MusicTrack
    let marks: TrackMarks
    let index: Int

    var body: some View {
        let liked = marks.liked(index)
        let stored = marks.stored(index)
        if track.live {
            Heart(player: player, track: track, liked: liked)
        } else if !track.provider.isEmpty {
            Menu {
                if let liked {
                    Button { player.change { try $0.setFavorite(track: track, favorite: !liked) } } label: {
                        Label(Display.text(liked ? "Remove from favorites" : "Add to favorites"),
                              systemImage: liked ? "heart.slash" : "heart")
                    }
                }
                if stored {
                    Button("Remove download", systemImage: "trash", role: .destructive) {
                        player.change { try $0.removeDownloads(tracks: [track]) }
                    }
                } else {
                    Button("Download", systemImage: "arrow.down.circle") {
                        player.change { try $0.download(tracks: [track]) }
                    }
                }
            } label: {
                HStack(spacing: 2) {
                    if liked == true { Image(systemName: "heart.fill").font(.caption) }
                    if stored { Image(systemName: "arrow.down.circle.fill").font(.caption) }
                    Image(systemName: "ellipsis")
                }
                .frame(minWidth: 44, minHeight: 44)
            }
            .accessibilityLabel(Display.text("More actions") + " · " + track.label)
            .accessibilityValue([liked == true ? Display.text("Favorite") : "", stored ? Display.text("Downloaded") : ""]
                .filter { !$0.isEmpty }.joined(separator: ", "))
        }
    }
}

/// What the changes of the lists are doing now.
struct ChangeNotice: View {
    let player: Player

    var body: some View {
        VStack {
            if player.downloads.waiting > 0 {
                Text(Display.text("Downloading tracks: %@", String(player.downloads.waiting)))
            }
            if let notice = player.notice ?? player.downloads.error { Text(notice).foregroundStyle(.red) }
        }
        .font(.footnote).padding(.horizontal)
    }
}

struct Downloads: View {
    let player: Player
    let library: MusicLibrary
    let close: DismissAction
    @State private var tracks: [MusicTrack] = []
    @State private var clear = false

    var body: some View {
        List {
            Section {
                if tracks.isEmpty { Text("Download tracks, albums or playlists to play them without a connection.") }
                else {
                    LabeledContent("Used", value: Display.text("%@ MB",
                        (Double(player.downloads.size) / 1e6).formatted(.number.precision(.fractionLength(1)))))
                }
                if player.downloads.waiting > 0 {
                    Button("Stop downloads") { player.change { $0.cancelDownloads() } }
                }
                if !tracks.isEmpty { Button("Remove all downloads", role: .destructive) { clear = true } }
            }
            ForEach(tracks.indices, id: \.self) { index in
                let track = tracks[index]
                Button {
                    player.loadTracks(tracks, start: index)
                    close()
                } label: {
                    VStack(alignment: .leading) {
                        Text(track.title).foregroundStyle(.primary)
                        Text([track.artist, track.album].filter { !$0.isEmpty }.joined(separator: " · "))
                            .font(.subheadline).foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(player.busy)
                .swipeActions {
                    Button("Remove", role: .destructive) { player.change { try $0.removeDownloads(tracks: [track]) } }
                }
            }
        }
        .task(id: player.markRevision) {
            let found = await Task.detached { library.downloads() }.value
            if !Task.isCancelled { tracks = found }
        }
        .confirmationDialog("Remove all downloads from this device?", isPresented: $clear, titleVisibility: .visible) {
            Button("Remove all downloads", role: .destructive) {
                player.change {
                    $0.cancelDownloads()
                    try $0.removeDownloads(tracks: $0.downloads())
                }
            }
            Button("Cancel", role: .cancel) {}
        }
    }
}

struct Radio: View {
    let player: Player
    let library: MusicLibrary
    let close: DismissAction
    @State private var draft = ""
    @State private var results = LibraryResults<MusicTrack, LibraryItem>()
    @State private var marks = TrackMarks()

    var body: some View {
        List {
            Section {
                TextField("Station name or address", text: $draft)
                    .autocorrectionDisabled().textInputAutocapitalization(.never)
                    .submitLabel(.search)
                    .onSubmit { results.search(draft) }
                Button("Search") { results.search(draft) }
                if !results.query.isEmpty { Text(Display.text("Results for “%@”", results.query)) }
            } footer: {
                Text("The heart keeps a station in this list. Searches go to radio-browser.info, a public directory.")
            }
            ForEach(results.tracks.indices, id: \.self) { index in
                let station = results.tracks[index]
                HStack {
                    Button {
                        player.loadTracks(results.tracks, start: index)
                        close()
                    } label: {
                        VStack(alignment: .leading) {
                            Text(station.title).foregroundStyle(.primary)
                            Text(station.artist).font(.subheadline).foregroundStyle(.secondary)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .disabled(player.busy)
                    Heart(player: player, track: station, liked: marks.liked(index))
                }
            }
            if results.request != nil {
                ProgressView()
            } else if let error = results.error {
                Text(error)
                Button("Retry") { results.search(results.query) }
            } else if results.hasMore {
                Button("Load more") { results.loadMore() }
            } else if results.tracks.isEmpty && !results.query.isEmpty {
                Text("No results.")
            }
        }
        .trackMarks(player, tracks: results.tracks, marks: $marks)
        .task(id: results.request) { [request = results.request] in
            guard let request else { return }
            do {
                let page = try await Task.detached { try library.stations(query: request.query, more: request.more) }.value
                guard !Task.isCancelled else { return }
                results.receive(request, tracks: page.tracks, hasMore: page.hasMore)
            } catch {
                guard !Task.isCancelled else { return }
                results.fail(request, message: (error as? PlaybackError)?.message
                    ?? Display.text("The operation failed or was cancelled."))
            }
        }
    }
}

struct PlaybackSettings: View {
    @Bindable var player: Player

    var body: some View {
        Form {
            Section {
                Toggle("Report plays to the server", isOn: $player.options.report)
                Toggle("Go on with similar tracks", isOn: $player.options.endless)
                Picker("Even volume", selection: $player.options.loudness) {
                    Text("Off").tag(Loudness.off)
                    Text("By track").tag(Loudness.track)
                    Text("By album").tag(Loudness.album)
                }
            }
            Section {
                rates("Wi-Fi", $player.options.wifi)
                rates("Mobile data", $player.options.mobile)
            } header: { Text("Streaming quality") } footer: {
                Text("Applies from the next track. Downloads keep the original files.")
            }
            OnlineLyrics(player: player)
        }
    }

    private func rates(_ title: LocalizedStringKey, _ selection: Binding<Int>) -> some View {
        Picker(title, selection: selection) {
            ForEach([0, 256, 192, 128, 96, 64], id: \.self) { rate in
                Text(rate == 0 ? Display.text("Original") : Display.text("%@ kbps", String(rate))).tag(rate)
            }
        }
    }
}

private struct OnlineLyrics: View {
    @Bindable var player: Player

    var body: some View {
        Section {
            Toggle("Search lyrics on lrclib.net", isOn: $player.options.onlineLyrics)
        } footer: {
            Text("lrclib.net may know them. It receives the title, artist, album and length of each track.")
        }
    }
}

private struct LyricsRequest: Equatable {
    let track: MusicTrack?
    let online: Bool
}

struct LyricsSheet: View {
    let player: Player
    @Environment(\.dismiss) private var dismiss
    @State private var lyrics: Lyrics?
    @State private var loading = true

    var body: some View {
        NavigationStack {
            Group {
                if let lyrics { lines(lyrics) }
                else if loading { ProgressView() }
                else {
                    Form {
                        Text("No lyrics found")
                        if !player.options.onlineLyrics { OnlineLyrics(player: player) }
                    }
                }
            }
            .navigationTitle("Lyrics")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { dismiss() } }
        }
        .task(id: LyricsRequest(track: player.current, online: player.options.onlineLyrics)) {
            loading = true
            lyrics = nil
            guard let track = player.current else { loading = false; return }
            let (file, seconds, online) = (player.file, player.duration, player.options.onlineLyrics)
            let found = await Task.detached { () -> Lyrics? in
                guard let library = try? await Store.shared.library() else { return nil }
                return (try? library.lyrics(track: track, file: file, seconds: seconds, online: online)) ?? nil
            }.value
            guard !Task.isCancelled else { return }
            lyrics = found
            loading = false
        }
    }

    private func lines(_ lyrics: Lyrics) -> some View {
        let current = lyrics.synced ? Display.line(lyrics.lines.map(\.seconds), at: player.position) : nil
        return ScrollViewReader { scroll in
            List(lyrics.lines.indices, id: \.self) { i in
                let text = Text(lyrics.lines[i].text.isEmpty ? "♪" : lyrics.lines[i].text)
                    .fontWeight(i == current ? .bold : .regular)
                    .foregroundStyle(i == current ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
                Group {
                    if lyrics.synced {
                        Button { player.seek(lyrics.lines[i].seconds) } label: {
                            text.frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityAddTraits(i == current ? .isSelected : [])
                    } else { text }
                }
                .listRowSeparator(.hidden)
            }
            .listStyle(.plain)
            .onChange(of: current, initial: true) { _, line in
                if let line { withAnimation { scroll.scrollTo(line, anchor: .center) } }
            }
        }
    }
}
