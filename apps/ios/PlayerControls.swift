import SwiftUI

struct Artwork: View {
    let track: Track

    var body: some View {
        Color(red: 0.1, green: 0.16, blue: 0.17)
            .aspectRatio(1, contentMode: .fit)
            .overlay {
                if let cover = track.cover {
                    Image(uiImage: cover).resizable().scaledToFit()
                } else {
                    Image(systemName: "music.note").font(.largeTitle).foregroundStyle(Color.turquoise)
                }
            }
            .overlay(Rectangle().stroke(.secondary.opacity(0.5), lineWidth: 0.5))
            .accessibilityHidden(true)
    }
}

struct Marquee: View {
    let text: String
    let font: Font
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var phase
    @Environment(\.displayScale) private var scale
    @Environment(\.layoutDirection) private var direction
    @State private var textWidth: CGFloat = 0
    @State private var available: CGFloat = 0
    @State private var offset: CGFloat = 0
    @State private var forward = true
    @GestureState private var held = false

    private struct Motion: Equatable {
        let text: String
        let travel: CGFloat
        let enabled: Bool
    }

    var body: some View {
        if reduceMotion {
            Text(text).font(font).fixedSize(horizontal: false, vertical: true)
        } else {
            let travel = ceil(max(0, textWidth - available) * scale) / scale
            let motion = Motion(text: text, travel: travel, enabled: phase == .active && !held)
            Text(text)
                .font(font)
                .lineLimit(1)
                .hidden()
                .frame(maxWidth: .infinity)
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { available = $0 }
                .overlay(alignment: .leading) {
                    Text(text)
                        .font(font)
                        .fixedSize()
                        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { textWidth = $0 }
                        .offset(x: direction == .rightToLeft ? offset : -offset)
                }
                .clipped()
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(text)
                .simultaneousGesture(DragGesture(minimumDistance: 0).updating($held) { _, value, _ in value = true })
                .onChange(of: text) { _, _ in offset = 0; forward = true }
                .onChange(of: travel) { _, distance in
                    offset = min(offset, distance)
                    if offset == 0 { forward = true }
                }
                .task(id: motion) {
                    if phase != .active { offset = 0; forward = true }
                    guard motion.enabled, available > 0, travel > 0 else { return }
                    while !Task.isCancelled {
                        do {
                            try await Task.sleep(for: offset == 0 || offset == travel ? .milliseconds(1500) : Display.interval(scale: scale))
                        } catch { return }
                        let step = Display.step(scale: scale)
                        offset = forward ? min(travel, offset + step) : max(0, offset - step)
                        if offset == 0 || offset == travel { forward.toggle() }
                    }
                }
        }
    }
}

struct Spectrum: View {
    let levels: [Float]
    let accent: Color

    var body: some View {
        Canvas { context, size in
            let cell = size.width / CGFloat(max(1, levels.count))
            for (index, level) in levels.enumerated() {
                let height = max(1, CGFloat(level) * size.height)
                let bar = CGRect(x: CGFloat(index) * cell, y: size.height - height, width: cell * 0.72, height: height)
                context.fill(Path(bar), with: .color(accent))
            }
        }
        .frame(height: 48)
        .accessibilityHidden(true)
    }
}

struct Meter: View {
    let left: Float
    let right: Float
    let accent: Color

    var body: some View {
        Canvas { context, size in
            let width = size.width / 20
            for (row, value) in [left, right].enumerated() {
                let active = Display.meter(value)
                for i in 0..<20 {
                    let rect = CGRect(x: CGFloat(i) * width, y: CGFloat(row) * 9, width: max(1, width - 2), height: 7)
                    let on = i >= 18 ? Color.orange : accent
                    let off = Color(red: 27 / 255, green: 38 / 255, blue: 37 / 255)
                    context.fill(Path(rect), with: .color(i < active ? on : off))
                }
            }
        }
        .frame(height: 16)
        .accessibilityHidden(true)
    }
}

struct SeekBar: View {
    let player: Player
    @Binding var remaining: Bool
    @State private var preview: Double?

    var body: some View {
        let position = preview ?? player.position
        VStack(spacing: 0) {
            Slider(value: Binding(get: { min(position, player.duration) }, set: { preview = $0 }),
                   in: 0...(player.duration > 0 ? player.duration : 1), onEditingChanged: { editing in
                if !editing, let value = preview {
                    player.seek(value)
                    preview = nil
                }
            })
            .frame(minHeight: 44)
            .accessibilityLabel("Position")
            .accessibilityValue(Display.time(position))
            .accessibilityAdjustableAction { direction in
                player.seek(position + (direction == .increment ? 5 : -5))
            }
            .disabled(player.duration <= 0 || player.busy)
            .onChange(of: player.index) { _, _ in preview = nil }
            if !player.deck || preview != nil {
                HStack {
                    Text(Display.time(position))
                    Spacer()
                    Text(player.duration > 0 ? (remaining ? "−" + Display.time(ceil(player.duration - position)) : Display.time(player.duration)) : "–:––")
                }
                .font(.custom("B612Mono-Regular", size: 13))
                .foregroundStyle(.secondary)
                .contentShape(Rectangle())
                .onTapGesture { remaining.toggle() }
            }
        }
    }
}

struct QueueSheet: View {
    let player: Player
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var saving: PlaylistSelection?
    @State private var saved = [Bool]()
    @State private var marks = TrackMarks()

    var body: some View {
        NavigationStack {
            Group {
                if player.deck { tracks }
                else { tracks.searchable(text: $query, prompt: "Title or artist") }
            }
            .navigationTitle("Queue")
            .playlistPicker(player, tracks: player.queue, selection: $saving, saved: $saved)
            .trackMarks(player, tracks: player.queue, marks: $marks)
            .navigationBarTitleDisplayMode(.inline)
            .safeAreaInset(edge: .bottom) { ChangeNotice(player: player) }
            .toolbar { Button("Done") { dismiss() } }
        }
    }

    private var tracks: some View {
        List(player.queue.indices.filter { index in
            query.isEmpty || player.queue[index].label.localizedCaseInsensitiveContains(query)
        }, id: \.self) { i in
            HStack {
                Button {
                    player.select(i)
                    dismiss()
                } label: {
                    HStack {
                        Text("\(i + 1)").font(.custom("B612Mono-Regular", size: 13))
                        Text(player.queue[i].label)
                            .fixedSize(horizontal: false, vertical: true)
                        Spacer()
                        if i == player.index { Image(systemName: "waveform").accessibilityLabel("Current track") }
                    }
                    .frame(minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(player.busy)
                if !player.queue[i].live {
                    PlaylistStar(track: i == player.index ? player.current ?? player.queue[i] : player.queue[i],
                                 index: i, selection: $saving, saved: saved)
                }
                TrackMenu(player: player, track: player.queue[i], marks: marks, index: i)
            }
        }
    }
}

struct Equalizer: View {
    @Bindable var player: Player
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var upper = false
    private let labels = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"]

    var body: some View {
        NavigationStack {
            GeometryReader { area in
                let split = area.size.width < 568
                let first = split && upper ? 5 : 0
                let horizontal = typeSize.isAccessibilitySize || area.size.width < 300
                ScrollView {
                    VStack(spacing: 12) {
                        Toggle("Enable equalizer", isOn: $player.equalizing)
                        FrequencyCurve(bands: player.equalizing ? player.bands : Array(repeating: 0, count: 10),
                                       rate: player.status?.outputRate ?? 48000)
                            .equatable()
                        HStack {
                            Text("Preamp")
                            Slider(value: $player.preamp, in: -24...12, step: 0.5)
                                .accessibilityLabel("Preamp in decibels")
                                .accessibilityValue(decibels(player.preamp))
                            value(player.preamp)
                        }
                        .frame(minHeight: 44)
                        if split && !horizontal {
                            Picker("Frequency range", selection: $upper) {
                                Text("31–500 Hz").tag(false)
                                Text("1–16 kHz").tag(true)
                            }
                            .pickerStyle(.segmented)
                        }
                        if horizontal {
                            ForEach(labels.indices, id: \.self) { i in
                                HStack {
                                    Text(labels[i])
                                    Slider(value: $player.bands[i], in: -12...12, step: 0.5)
                                        .accessibilityLabel(frequency(i))
                                        .accessibilityValue(decibels(player.bands[i]))
                                    value(player.bands[i])
                                }
                                .frame(minHeight: 44)
                            }
                        } else {
                            HStack(spacing: 0) {
                                ForEach(first..<(first + (split ? 5 : 10)), id: \.self) { i in
                                    VStack {
                                        value(player.bands[i])
                                        Slider(value: $player.bands[i], in: -12...12, step: 0.5)
                                            .frame(width: 196)
                                            .rotationEffect(.degrees(-90))
                                            .frame(width: 44, height: 196)
                                            .accessibilityLabel(frequency(i))
                                            .accessibilityValue(decibels(player.bands[i]))
                                            .sensoryFeedback(.selection, trigger: player.bands[i] == 0) { _, zero in zero }
                                        Text(labels[i]).font(.custom("B612Mono-Regular", size: 13))
                                    }
                                    .frame(maxWidth: .infinity)
                                }
                            }
                        }
                        ViewThatFits(in: .horizontal) {
                            HStack { presets }
                            VStack { presets }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.large)
                    }
                    .padding(.horizontal, 24)
                    .padding(.vertical, 12)
                }
            }
            .navigationTitle("Equalizer")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { dismiss() } }
        }
        .interactiveDismissDisabled()
        .onChange(of: player.bands) { _, _ in player.updateEQ() }
        .onChange(of: player.preamp) { _, _ in player.updateEQ() }
        .onChange(of: player.equalizing) { _, _ in player.updateEQ() }
    }

    @ViewBuilder private var presets: some View {
        Button("Flat") { preset(0, [Float](repeating: 0, count: 10)) }
        Button("Contour") { preset(-3, [3, 6, 3.5, 0, -3, -4.5, -1, 3, 5, 2]) }
        Button("Presence") { preset(-4, [-6, -3, 0, 2, 4.5, 2, -2, 6, 0, -5]) }
    }

    private func preset(_ preamp: Float, _ bands: [Float]) {
        player.preamp = preamp
        player.bands = bands
    }

    private func frequency(_ index: Int) -> String {
        let label = labels[index]
        return label.hasSuffix("k") ? Display.text("%@ kHz", String(label.dropLast())) : Display.text("%@ Hz", label)
    }

    private func decibels(_ gain: Float) -> String {
        Display.text("%@ dB", gain.formatted(.number.precision(.fractionLength(1))))
    }

    private func value(_ gain: Float) -> some View {
        Text(gain.formatted(.number.precision(.fractionLength(1))))
            .font(.custom("B612Mono-Regular", size: 13))
            .foregroundStyle(player.equalizing ? Color.primary : .secondary)
            .accessibilityLabel(decibels(gain))
    }
}

private struct FrequencyCurve: View, Equatable {
    let bands: [Float]
    let rate: UInt32
    @Environment(\.displayScale) private var scale

    static func == (lhs: Self, rhs: Self) -> Bool { lhs.bands == rhs.bands && lhs.rate == rhs.rate }

    var body: some View {
        let values = eqCurve(bands: bands, rate: rate)
        Canvas { context, size in
            let center = size.height / 2
            var baseline = Path()
            baseline.move(to: CGPoint(x: 0, y: center))
            baseline.addLine(to: CGPoint(x: size.width, y: center))
            context.stroke(baseline, with: .color(.secondary), lineWidth: 1 / scale)
            var path = Path()
            for (index, db) in values.enumerated() {
                let point = CGPoint(x: size.width * CGFloat(index) / CGFloat(values.count - 1),
                                    y: center - CGFloat(db) * (center - 2) / 12)
                if index == 0 { path.move(to: point) } else { path.addLine(to: point) }
            }
            context.stroke(path, with: .color(.accentColor), lineWidth: (2 * scale).rounded() / scale)
        }
        .frame(height: 80)
        .accessibilityLabel("Frequency response")
    }
}
