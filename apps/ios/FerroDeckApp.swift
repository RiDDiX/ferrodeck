import AVFoundation
import Combine
import SwiftUI
import UniformTypeIdentifiers

@main @MainActor
struct FerroDeckApp: App {
    #if FERRODECK_CARPLAY
    @State private var player = CarScene.player
    #else
    @State private var player = Player()
    #endif

    var body: some Scene {
        WindowGroup {
            PlayerScreen(player: player)
                .preferredColorScheme(player.deck ? .dark : nil)
                .task(id: player.playing && player.visible ? player.index : -1) { await player.monitor() }
                .onAppear { player.installCommands() }
                .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.interruptionNotification)) {
                    if ($0.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt) == AVAudioSession.InterruptionType.began.rawValue {
                        player.play(false)
                    }
                }
                .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.routeChangeNotification)) {
                    if ($0.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt) == AVAudioSession.RouteChangeReason.oldDeviceUnavailable.rawValue {
                        player.play(false)
                    }
                }
        }
    }
}

extension Color {
    init(argb: UInt32) {
        self.init(red: Double((argb >> 16) & 255) / 255, green: Double((argb >> 8) & 255) / 255,
                  blue: Double(argb & 255) / 255)
    }

    static let display = Color(red: 6 / 255, green: 9 / 255, blue: 10 / 255)
    static let turquoise = Color(red: 98 / 255, green: 210 / 255, blue: 193 / 255)
    static let ink = Color(red: 6 / 255, green: 33 / 255, blue: 29 / 255)
}

private struct PlayerScreen: View {
    @Bindable var player: Player
    @Environment(\.colorScheme) private var scheme
    @Environment(\.scenePhase) private var phase
    @Environment(\.displayScale) private var scale
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.colorSchemeContrast) private var contrast
    private var opaque: Bool { reduceTransparency || contrast == .increased }
    private var dark: Bool { player.deck || scheme == .dark }
    @State private var library = false
    @State private var importing = false
    @State private var equalizer = false
    @State private var queue = false
    @State private var lyrics = false
    @State private var marks = TrackMarks()
    @State private var saving: PlaylistSelection?
    @State private var saved = [Bool]()
    @State private var keepAwake = false
    @State private var remaining = false
    @State private var showSpectrum = false
    @AppStorage("artworkColors") private var artworkColors = true

    private var analyzing: Bool {
        showSpectrum && !reduceMotion && !library && !equalizer && !queue && !lyrics && !importing && saving == nil && phase == .active
    }

    private var accent: Color {
        if artworkColors, !opaque, let palette = player.track?.palette {
            return Color(argb: dark ? palette.dark : palette.light)
        }
        return dark ? .turquoise : Color(red: 0, green: 105 / 255, blue: 94 / 255)
    }

    var body: some View {
        GeometryReader { area in
            VStack(spacing: 4) {
                header.background(glass())
                ScrollView {
                    content(area.size)
                        .padding(12)
                        .frame(maxWidth: .infinity, minHeight: max(0, area.size.height - 284))
                        .background(glass(display: player.deck))
                }
                .scrollBounceBehavior(.basedOnSize)
                if player.track != nil {
                    SeekBar(player: player, remaining: $remaining)
                    transport.padding(.vertical, 6).frame(maxWidth: .infinity).background(glass())
                    if area.size.height >= 400 { volume }
                }
            }
            .frame(maxWidth: 760)
            .padding(.horizontal, area.size.width < 360 ? 12 : 24)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background {
            let shade = artworkColors ? (player.track?.palette.map { Color(argb: $0.tint) } ?? Color.turquoise) : Color.turquoise
            let base = dark ? Color(red: 16/255, green: 21/255, blue: 27/255) : Color(uiColor: .systemGroupedBackground)
            base.overlay(LinearGradient(colors: [shade.opacity(opaque ? 0 : (dark ? 0.24 : 0.12)), .clear],
                                        startPoint: .topLeading, endPoint: .bottomTrailing))
                .ignoresSafeArea()
        }
        .tint(accent)
        .fileImporter(isPresented: $importing, allowedContentTypes: [.audio], allowsMultipleSelection: true) { result in
            switch result {
            case .success(let urls): player.load(urls)
            case .failure(let error):
                if (error as? CocoaError)?.code != .userCancelled { player.error = Display.text("The selected files are unavailable.") }
            }
        }
        .sheet(isPresented: $equalizer) { Equalizer(player: player).tint(accent) }
        .sheet(isPresented: $library) { LibraryScreen(player: player).tint(accent) }
        .sheet(isPresented: $queue) { QueueSheet(player: player).tint(accent) }
        .sheet(isPresented: $lyrics) { LyricsSheet(player: player).tint(accent) }
        .trackMarks(player, tracks: [player.current].compactMap { $0 }, marks: $marks)
        .onChange(of: player.notice) { _, value in
            // The library shows its own notices.
            if let value, !library, !queue { player.error = value }
        }
        .playlistPicker(player, tracks: [player.current].compactMap { $0 }, selection: $saving, saved: $saved)
        .alert("Playback", isPresented: Binding(get: { player.error != nil }, set: { if !$0 { player.error = nil } })) {
            Button("OK") { player.error = nil }
        } message: { Text(player.error ?? "") }
        .onChange(of: analyzing, initial: true) { _, value in player.analyzing = value }
        .onChange(of: phase, initial: true) { _, value in
            player.visible = value == .active
            if !player.visible { keepAwake = false }
            if value == .background { player.saveProgress() }
        }
        .onChange(of: keepAwake) { _, value in
            UIApplication.shared.isIdleTimerDisabled = value && player.deck && player.visible
        }
        .onDisappear { UIApplication.shared.isIdleTimerDisabled = false }
    }

    private func glass(display: Bool = false) -> some View {
        let surface = dark ? Color(red: 32/255, green: 42/255, blue: 53/255) : Color.white
        let opacity = display ? 0.90 : (dark ? 0.80 : 0.84)
        return RoundedRectangle(cornerRadius: 16)
            .fill((display ? Color.display : surface).opacity(opaque ? 1 : opacity))
            .overlay(alignment: .top) {
                Rectangle().fill(.white.opacity(dark ? 0.16 : 0.65)).frame(height: 1 / scale)
                    .padding(.horizontal, 16)
            }
    }

    private var header: some View {
        HStack(spacing: 4) {
            if player.deck {
                tool("Full mode", icon: "rectangle.portrait") {
                    keepAwake = false
                    player.deck = false
                }
                tool(keepAwake ? "Allow screen sleep" : "Keep screen awake", icon: keepAwake ? "sun.max.fill" : "sun.max") {
                    keepAwake.toggle()
                }
                .foregroundStyle(keepAwake ? accent : .secondary)
            } else {
                Text("FerroDeck").font(.headline).lineLimit(1).minimumScaleFactor(0.65)
                Spacer(minLength: 0)
                tool("Open files", icon: "folder.badge.plus") { importing = true }
                tool("Deck mode", icon: "rectangle") { player.deck = true }
            }
            if player.deck { Spacer(minLength: 0) }
            tool("Playlists, sources and cache", icon: "music.note.list") { library = true }
            Menu {
                Button("Queue") { queue = true }.disabled(player.queue.isEmpty)
                Button("Lyrics") { lyrics = true }.disabled(player.track == nil || player.current?.live == true)
                if !opaque {
                    Button(artworkColors ? "Use fixed colors" : "Use artwork colors") { artworkColors.toggle() }
                }
                if !reduceMotion {
                    Button(showSpectrum ? "Hide spectrum" : "Show spectrum") { showSpectrum.toggle() }
                }
                ForEach(player.chapters.indices, id: \.self) { i in
                    Button(player.chapters[i].title) { player.seek(player.chapters[i].start) }
                }
            } label: { Image(systemName: "list.bullet").frame(width: 44, height: 44) }
            .accessibilityLabel("Queue and chapters")
            tool("Equalizer", icon: "slider.horizontal.3") { equalizer = true }
            if player.deck {
                Menu {
                    Button("Volume down") { player.volume = max(0, player.volume - 0.05) }
                    Button("Volume up") { player.volume = min(1, player.volume + 0.05) }
                } label: { Image(systemName: "speaker.wave.2").frame(width: 44, height: 44) }
                .accessibilityLabel("Volume")
            }
        }
        .buttonStyle(.plain)
        .disabled(player.busy)
        .onChange(of: player.volume) { _, _ in player.updateVolume() }
    }

    @ViewBuilder private func content(_ size: CGSize) -> some View {
        if let track = player.track {
            let wide = size.width >= 480 && size.height < size.width
            let side = min(380, max(120, size.height - (player.deck ? 470 : 380)))
            let stack = wide ? AnyLayout(HStackLayout(spacing: 20)) : AnyLayout(VStackLayout(spacing: 12))
            stack {
                if !player.deck || (wide ? size.width >= 740 && size.height > 340 : size.height > 590) {
                    Artwork(track: track)
                        .frame(width: wide ? min(side, size.width * 0.28) : min(side, size.width - 56))
                }
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 4) {
                        Marquee(text: track.title, font: player.deck ? .title2.bold() : .title2.weight(.semibold))
                        if let current = player.current {
                            if !current.live {
                                PlaylistStar(track: current, index: 0, selection: $saving, saved: saved)
                            }
                            Heart(player: player, track: current, liked: marks.liked(0))
                        }
                    }
                    if !track.artist.isEmpty { Marquee(text: track.artist, font: .body) }
                    if !track.album.isEmpty { Marquee(text: track.album, font: .subheadline).foregroundStyle(.secondary) }
                    if !player.deck || size.height >= 360 {
                        Text(player.format).font(.custom("B612Mono-Regular", size: 13)).foregroundStyle(accent)
                    }
                    if analyzing {
                        Spectrum(levels: player.playing ? player.spectrum : [], accent: accent)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if player.deck {
                    VStack {
                        Button {
                            remaining.toggle()
                        } label: {
                            Text(remaining && player.duration > 0 ? "−" + Display.time(ceil(player.duration - player.position)) : Display.time(player.position))
                                .font(.custom("B612Mono-Bold", size: wide ? 56 : 72))
                                .minimumScaleFactor(0.35).lineLimit(1)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(Display.text(remaining ? "Time remaining" : "Elapsed time"))
                        Meter(left: player.status?.peakLeft ?? 0, right: player.status?.peakRight ?? 0, accent: accent)
                    }
                    .frame(maxWidth: wide ? min(290, size.width * 0.36) : 360)
                }
            }
        } else if player.busy {
            Label("Opening file", systemImage: "music.note")
        } else {
            VStack(spacing: 20) {
                Image(systemName: "waveform").font(.system(size: 62)).foregroundStyle(accent)
                Text("Your music").font(.title2.bold())
                Button("Open files") {
                    player.deck = false
                    keepAwake = false
                    importing = true
                }
                .buttonStyle(.borderedProminent).controlSize(.large)
                .foregroundStyle(scheme == .dark || player.deck ? Color.ink : .white)
            }
        }
    }

    private var transport: some View {
        HStack(spacing: 16) {
            tool("Previous track", icon: "backward.end.fill", size: 64) { player.select(player.index - 1) }
                .disabled(player.index == 0)
            tool(player.playing ? "Pause" : "Play", icon: player.playing ? "pause.fill" : "play.fill", size: 72) {
                player.play(!player.playing)
            }
            .foregroundStyle(scheme == .dark || player.deck ? Color.ink : .white)
            .background(accent, in: RoundedRectangle(cornerRadius: 12))
            tool("Next track", icon: "forward.end.fill", size: 64) { player.select(player.index + 1) }
                .disabled(!player.queue.indices.contains(player.index + 1))
        }
        .font(.title2)
        .buttonStyle(.plain)
        .disabled(player.busy)
    }

    private var volume: some View {
        HStack {
            Image(systemName: "speaker.fill")
            Slider(value: $player.volume).accessibilityLabel("Volume")
            Image(systemName: "speaker.wave.3.fill")
        }
        .frame(minHeight: 48)
        .disabled(player.busy)
    }

    private func tool(_ label: LocalizedStringKey, icon: String, size: CGFloat = 44, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon).frame(width: size, height: size).contentShape(Rectangle())
        }
        .accessibilityLabel(label)
    }
}
