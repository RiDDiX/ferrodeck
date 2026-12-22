import AVFoundation
import ImageIO
import MediaPlayer
import Network
import Observation
import UIKit

struct Track {
    var title: String
    var artist = ""
    var album = ""
    var cover: UIImage?
    var palette: CoverPalette?

    static func thumbnail(_ data: Data, size: Int) -> CGImage? {
        guard data.count <= 8 * 1024 * 1024,
              let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: size,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    mutating func artwork(_ data: Data) {
        guard let image = Self.thumbnail(data, size: 640) else { return }
        cover = UIImage(cgImage: image)
        let rgb = CGColorSpaceCreateDeviceRGB()
        let format = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        guard let sample = CGContext(data: nil, width: 32, height: 32, bitsPerComponent: 8, bytesPerRow: 128,
                                     space: rgb, bitmapInfo: format),
              let pixels = sample.data?.assumingMemoryBound(to: UInt8.self) else { return }
        sample.interpolationQuality = .none
        sample.draw(image, in: CGRect(x: 0, y: 0, width: 32, height: 32))
        var samples = [UInt32]()
        samples.reserveCapacity(1024)
        for offset in stride(from: 0, to: 4096, by: 4) {
            let alpha = UInt32(pixels[offset + 3])
            if alpha < 128 { continue }
            let r = UInt32(pixels[offset]) * 255 / alpha
            let g = UInt32(pixels[offset + 1]) * 255 / alpha
            let b = UInt32(pixels[offset + 2]) * 255 / alpha
            samples.append(alpha << 24 | r << 16 | g << 8 | b)
        }
        palette = coverPalette(pixels: samples)
    }

    static func read(_ url: URL) async -> Track {
        var track = Track(title: url.deletingPathExtension().lastPathComponent)
        let asset = AVURLAsset(url: url)
        guard let tags = try? await asset.load(.commonMetadata) else { return track }
        for item in tags {
            guard !Task.isCancelled else { break }
            switch item.commonKey {
            case .commonKeyTitle:
                if let title = try? await item.load(.stringValue), !title.isEmpty { track.title = title }
            case .commonKeyArtist: track.artist = (try? await item.load(.stringValue)) ?? ""
            case .commonKeyAlbumName: track.album = (try? await item.load(.stringValue)) ?? ""
            case .commonKeyArtwork:
                if track.cover == nil, let data = try? await item.load(.dataValue) { track.artwork(data) }
            default: break
            }
        }
        return track
    }
}

actor Store {
    static let shared = Store()
    private lazy var result = Result {
        let files = FileManager.default
        let support = try files.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        // Downloads can be fetched again and must not fill the backup of the device.
        var downloads = support.appendingPathComponent("downloads", isDirectory: true)
        try files.createDirectory(at: downloads, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try downloads.setResourceValues(values)
        let caches = try files.url(for: .cachesDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        return try MusicLibrary(directory: support.path, cacheDir: caches.path)
    }
    func library() throws -> MusicLibrary { try result.get() }
}

extension MusicTrack {
    var live: Bool { provider == "Radio-stations" }
    var label: String {
        [title, artist, String(provider.prefix(while: { $0 != "-" }))].filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

extension PlaybackError {
    var message: String {
        switch self {
        case .Audio(let reason):
            return translateMessage(language: Bundle.main.preferredLocalizations.first ?? "en", message: reason)
        case .InvalidValue:
            return Display.text("Invalid value.")
        case .Unavailable:
            return Display.text("This action is unavailable.")
        }
    }
}

/// The limits are in kbps. Zero keeps the original.
struct Options: Equatable {
    var report = true
    var endless = false
    var onlineLyrics = false
    var loudness = Loudness.off
    var wifi = 0
    var mobile = 0
    private static let modes: [Loudness] = [.off, .track, .album]

    static func read(_ store: UserDefaults = .standard) -> Options {
        let mode = store.integer(forKey: "loudness")
        return Options(report: store.object(forKey: "report") as? Bool ?? true, endless: store.bool(forKey: "endless"),
                       onlineLyrics: store.bool(forKey: "onlineLyrics"),
                       loudness: modes.indices.contains(mode) ? modes[mode] : .off,
                       wifi: store.integer(forKey: "wifiKbps"), mobile: store.integer(forKey: "mobileKbps"))
    }

    func save(_ store: UserDefaults = .standard) {
        store.set(report, forKey: "report")
        store.set(endless, forKey: "endless")
        store.set(onlineLyrics, forKey: "onlineLyrics")
        store.set(Self.modes.firstIndex(of: loudness) ?? 0, forKey: "loudness")
        store.set(wifi, forKey: "wifiKbps")
        store.set(mobile, forKey: "mobileKbps")
    }

    func limit(expensive: Bool) -> UInt32 { UInt32(clamping: expensive ? mobile : wifi) }
}

// Only the current track keeps its security-scoped file access.
private actor Audio {
    let core = Playback()
    private var scopedURL: URL?
    private let network = NWPathMonitor()

    init() { network.start(queue: .global(qos: .utility)) }

    func open(_ item: MusicTrack, url: URL?, options: Options) async throws -> (PlaybackStatus, [Chapter]) {
        try core.stop()
        scopedURL?.stopAccessingSecurityScopedResource()
        scopedURL = url?.startAccessingSecurityScopedResource() == true ? url : nil
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback)
            try session.setActive(true)
            if let url {
                try core.open(path: url.path)
                return (try core.status(), [])
            }
            let library = try await Store.shared.library()
            let book = try? library.book(track: item)
            try core.openStream(library: library, track: item, seconds: book?.resume ?? 0,
                                kbps: options.limit(expensive: network.currentPath.isExpensive))
            return (try core.status(), book?.chapters ?? [])
        } catch {
            scopedURL?.stopAccessingSecurityScopedResource()
            scopedURL = nil
            try? session.setActive(false, options: .notifyOthersOnDeactivation)
            throw error
        }
    }

    func play(_ value: Bool) throws -> PlaybackStatus {
        let session = AVAudioSession.sharedInstance()
        if value {
            try session.setActive(true)
            do { try core.play() }
            catch {
                try? session.setActive(false, options: .notifyOthersOnDeactivation)
                throw error
            }
        } else {
            try core.pause()
            try? session.setActive(false, options: .notifyOthersOnDeactivation)
        }
        return try core.status()
    }

    func seek(_ seconds: Double) throws -> PlaybackStatus {
        try core.seek(seconds: seconds)
        return try core.status()
    }

    deinit {
        network.cancel()
        scopedURL?.stopAccessingSecurityScopedResource()
    }
}

@MainActor @Observable
final class Player {
    @MainActor private final class Completion: PlaybackListener {
        weak var player: Player?
        init(_ player: Player) { self.player = player }
        nonisolated func finished() {
            Task { @MainActor in player?.refresh() }
        }
    }

    private let audio = Audio()
    private var refreshPending = false
    private var tags: Task<Void, Never>?
    private var commandsInstalled = false
    private var pauseRequested = false
    private(set) var busy = false
    private(set) var queue: [MusicTrack] = []
    var playlistRevision = 0
    /// Grows when favorites or downloads change.
    private(set) var markRevision = 0
    private(set) var downloads = DownloadStatus(tracks: 0, size: 0, waiting: 0, error: nil)
    private var watching: Task<Void, Never>?
    var notice: String?
    var options = Options.read() {
        didSet {
            guard options != oldValue else { return }
            options.save()
            applyOptions()
            if playing { extend() }
        }
    }
    private var queuedCatalog: MusicLibrary?
    private(set) var chapters: [Chapter] = []
    private var selectedFiles: [String: URL] = [:]
    var current: MusicTrack? {
        guard queue.indices.contains(index), let track else { return nil }
        var item = queue[index]
        item.title = track.title
        item.artist = track.artist
        item.album = track.album
        if duration > 0, duration < Double(UInt32.max) { item.duration = UInt32(duration) }
        return item
    }
    private(set) var index = 0
    private(set) var track: Track?
    private(set) var status: PlaybackStatus?
    var error: String?
    var deck = false
    var analyzing = false
    private(set) var spectrum = [Float]()
    var visible = true
    var volume: Float = 1
    var bands = [Float](repeating: 0, count: 10)
    var preamp: Float = 0
    var equalizing = true
    var playing: Bool { status?.playing == true }
    var duration: Double { status?.durationSeconds ?? 0 }
    var position: Double { status?.positionSeconds ?? 0 }
    var format: String {
        guard let status, queue.indices.contains(index) else { return "" }
        let item = queue[index]
        let container = item.provider.isEmpty ? (item.path as NSString).pathExtension.uppercased()
            : String(item.provider.prefix(while: { $0 != "-" }))
        let rate = Display.text("%@ kHz", (Double(status.sampleRate) / 1000).formatted())
        return "\(container)  ·  \(rate)"
    }

    init() {
        do { try audio.core.setListener(listener: Completion(self)) }
        catch { self.error = Display.text("Playback status unavailable.") }
        applyOptions()
    }

    private func applyOptions() {
        try? audio.core.setReporting(on: options.report)
        try? audio.core.setLoudness(mode: options.loudness)
    }

    /// Change favorites or downloads, even if the view closes meanwhile.
    func change(_ action: @escaping @Sendable (MusicLibrary) throws -> Void) {
        notice = nil
        Task {
            do {
                let library = try await Store.shared.library()
                try await Task.detached { try action(library) }.value
            } catch {
                notice = (error as? PlaybackError)?.message ?? Display.text("The operation failed or was cancelled.")
            }
            markRevision += 1
            watchDownloads()
        }
    }

    func watchDownloads() {
        watching?.cancel()
        watching = Task {
            guard let library = try? await Store.shared.library() else { return }
            repeat {
                let next = library.downloadStatus()
                if next.tracks != downloads.tracks { markRevision += 1 }
                downloads = next
                try? await Task.sleep(for: .seconds(1))
            } while downloads.waiting > 0 && !Task.isCancelled
        }
    }

    // Ask while the last track plays, so that the next one can follow at once.
    private func extend() {
        guard options.endless, index == queue.count - 1, let last = queue.last, !last.provider.isEmpty, !last.live
        else { return }
        let tracks = queue
        Task {
            let further = await Task.detached { () -> [MusicTrack] in
                guard let library = try? await Store.shared.library() else { return [] }
                return (try? library.further(track: last, queue: tracks)) ?? []
            }.value
            guard !further.isEmpty, options.endless, queue == tracks else { return }
            queue = tracks + further
            if !busy, let status, status.finished, !status.interrupted, !status.deviceFailed { select(index + 1) }
            else { publish() }
        }
    }

    func load(_ files: [URL]) {
        guard !busy, !files.isEmpty else { return }
        selectedFiles.removeAll()
        loadTracks(files.map { url in
            selectedFiles[url.path] = url
            return MusicTrack(provider: "", id: "", path: url.path,
                              title: url.deletingPathExtension().lastPathComponent, artist: "", album: "", duration: nil)
        }, start: 0)
    }

    func loadTracks(_ items: [MusicTrack], start: Int, catalog: MusicLibrary? = nil) {
        guard !busy, items.indices.contains(start) else { return }
        saveProgress()
        do {
            try (catalog ?? queuedCatalog)?.setCatalogQueue(playing: catalog != nil)
        } catch {
            self.error = Display.text("This action is unavailable.")
            return
        }
        queuedCatalog = catalog
        queue = items
        track = nil
        status = nil
        select(start)
    }

    func rememberFile(_ item: MusicTrack) throws {
        guard item.provider.isEmpty, let url = selectedFiles[item.path] else { return }
        let bookmark = try url.bookmarkData(options: .minimalBookmark, includingResourceValuesForKeys: nil, relativeTo: nil)
        UserDefaults.standard.set(bookmark, forKey: "file." + item.path)
    }

    private func localURL(_ item: MusicTrack) throws -> URL? {
        guard item.provider.isEmpty else { return nil }
        if let url = selectedFiles[item.path] { return url }
        guard let data = UserDefaults.standard.data(forKey: "file." + item.path) else {
            throw CocoaError(.fileReadNoPermission)
        }
        var stale = false
        return try URL(resolvingBookmarkData: data, bookmarkDataIsStale: &stale)
    }

    /// Of the current track, if it is on this device.
    var file: String? {
        guard queue.indices.contains(index) else { return nil }
        return (try? localURL(queue[index]))?.path
    }

    func disconnect(provider: String? = nil) async throws {
        let library = try await Store.shared.library()
        let playing = current?.provider ?? ""
        let disconnectPlaying = try provider.map { try library.sourceMatches(provider: $0, saved: playing) } ?? true
        if !playing.isEmpty && disconnectPlaying {
            tags?.cancel()
            try audio.core.stop()
            track = nil
            queue = []
            queuedCatalog = nil
            status = nil
            chapters = []
            MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
        try await Task.detached {
            if let provider { try library.disconnectSource(provider: provider) }
            else { try library.disconnect() }
        }.value
    }

    func saveProgress() {
        guard current?.provider.hasPrefix("Audiobookshelf-") == true, status != nil else { return }
        do {
            guard let progress = try audio.core.bookProgress() else { return }
            Task {
                do { try await Task.detached { try progress.save() }.value }
                catch { self.error = Display.text("Couldn’t save your listening position.") }
            }
        } catch { self.error = Display.text("Couldn’t save your listening position.") }
    }

    func select(_ next: Int) {
        guard !busy, queue.indices.contains(next) else { return }
        saveProgress()
        tags?.cancel()
        spectrum = []
        chapters = []
        index = next
        track = nil
        status = nil
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
        let item = queue[next]
        let url: URL?
        do { url = try localURL(item) }
        catch {
            try? audio.core.stop()
            self.error = Display.text("Use Open files to grant access to this file.")
            return
        }
        perform {
            let (state, chapters) = try await self.audio.open(item, url: url, options: self.options)
            self.chapters = chapters
            let initial = Track(title: item.title, artist: item.artist, album: item.album)
            self.track = initial
            self.tags = Task {
                var info = initial
                if let url { info = await Track.read(url) }
                else if let library = try? await Store.shared.library() {
                    info = await Task.detached {
                        var result = initial
                        if let bytes = try? library.cover(track: item) { result.artwork(bytes) }
                        return result
                    }.value
                }
                guard !Task.isCancelled else { return }
                self.track = info
                self.publish()
            }
            if url == nil {
                Task {
                    // Lists of saved tracks do not know the favorites.
                    let known = await Task.detached { () -> Bool in
                        guard let library = try? await Store.shared.library() else { return false }
                        return (try? library.favorite(track: item)) != nil
                    }.value
                    if known { self.markRevision += 1 }
                }
            }
            self.extend()
            return state
        }
    }

    func pauseForMusic() async throws {
        guard !busy else { throw PlaybackError.Unavailable }
        if playing {
            busy = true
            defer { busy = false }
            saveProgress()
            status = try await audio.play(false)
            publish()
        }
    }

    func play(_ value: Bool) {
        if busy && !value { pauseRequested = true }
        guard !busy, value != playing, track != nil else { return }
        if !value { saveProgress() }
        perform { try await self.audio.play(value) }
    }

    func seek(_ seconds: Double) {
        guard !busy, duration > 0, seconds.isFinite else { return }
        perform { try await self.audio.seek(min(max(0, seconds), self.duration)) }
    }

    private func perform(_ operation: @escaping () async throws -> PlaybackStatus) {
        busy = true
        Task {
            let starting = status == nil
            do {
                status = try await operation()
                if pauseRequested && playing { status = try await audio.play(false) }
            } catch let issue as PlaybackError {
                self.error = issue.message
            } catch {
                self.error = Display.text("The audio file or output device is unavailable. Try again.")
            }
            let completed = starting && !pauseRequested && status?.finished == true
            pauseRequested = false
            busy = false
            let pending = refreshPending
            refreshPending = false
            if completed, let status { finish(status) }
            else {
                publish()
                if pending { refresh() }
            }
        }
    }

    func updateEQ() {
        do {
            try audio.core.setEq(bands: equalizing ? bands : Array(repeating: 0, count: 10),
                                 preamp: equalizing ? preamp : 0)
        } catch { self.error = Display.text("Couldn’t adjust the equalizer.") }
    }

    func updateVolume() {
        do { try audio.core.setVolume(volume: volume) }
        catch { self.error = Display.text("Couldn’t adjust the volume.") }
    }

    func monitor() async {
        while visible && playing && !Task.isCancelled {
            try? await Task.sleep(for: .milliseconds(deck || analyzing ? 100 : 200))
            guard !Task.isCancelled else { return }
            if !busy { refresh() }
        }
    }

    private func refresh() {
        if busy { refreshPending = true; return }
        guard playing else { return }
        do {
            let state = try audio.core.status()
            status = state
            if let title = state.liveTitle, title != track?.title, queue.indices.contains(index) {
                track?.title = title
                track?.artist = queue[index].title
                publish()
            }
            if state.playing && visible && analyzing, let levels = try? audio.core.spectrum(), !levels.isEmpty {
                spectrum = levels
            }
            if !state.playing { finish(state) }
        } catch {
            self.error = Display.text("Playback status unavailable.")
            play(false)
        }
    }

    private func finish(_ state: PlaybackStatus) {
        if state.interrupted {
            error = Display.text("The audio stream was interrupted.")
        } else if state.deviceFailed {
            error = Display.text("Audio device disconnected.")
        } else if state.finished && queue.indices.contains(index + 1) {
            select(index + 1)
            return
        }
        saveProgress()
        publish()
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    private func publish() {
        let center = MPRemoteCommandCenter.shared()
        center.previousTrackCommand.isEnabled = index > 0
        center.nextTrackCommand.isEnabled = queue.indices.contains(index + 1)
        center.changePlaybackPositionCommand.isEnabled = duration > 0
        center.playCommand.isEnabled = track != nil && !playing
        center.pauseCommand.isEnabled = playing
        guard let track else { return }
        var values: [String: Any] = [
            MPMediaItemPropertyTitle: track.title,
            MPMediaItemPropertyArtist: track.artist,
            MPMediaItemPropertyAlbumTitle: track.album,
            // The stored status is stale while the app is in the background.
            MPNowPlayingInfoPropertyElapsedPlaybackTime: (try? audio.core.status())?.positionSeconds ?? position,
            MPNowPlayingInfoPropertyPlaybackRate: playing ? 1.0 : 0.0,
        ]
        if duration > 0 { values[MPMediaItemPropertyPlaybackDuration] = duration }
        if let cover = track.cover {
            values[MPMediaItemPropertyArtwork] = MPMediaItemArtwork(boundsSize: cover.size) { _ in cover }
        }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = values
    }

    func installCommands() {
        guard !commandsInstalled else { return }
        commandsInstalled = true
        let center = MPRemoteCommandCenter.shared()
        center.playCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.play(true) }
            return .success
        }
        center.pauseCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.play(false) }
            return .success
        }
        center.previousTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in if let self { self.select(self.index - 1) } }
            return .success
        }
        center.nextTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in if let self { self.select(self.index + 1) } }
            return .success
        }
        center.changePlaybackPositionCommand.addTarget { [weak self] event in
            guard let seek = event as? MPChangePlaybackPositionCommandEvent else { return .commandFailed }
            Task { @MainActor in self?.seek(seek.positionTime) }
            return .success
        }
        publish()
    }
}
