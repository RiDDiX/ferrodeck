import Foundation

enum Display {
    static func text(_ key: String, _ values: CVarArg...) -> String {
        let value = NSLocalizedString(key, comment: "")
        return values.isEmpty ? value : String(format: value, locale: Locale.current, arguments: values)
    }

    static func time(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds >= 0, seconds < Double(Int.max) else { return "–:––" }
        let value = Int(seconds)
        let minutes = value / 60
        let hours = minutes / 60
        let prefix = hours > 0 ? "\(hours):" + String(format: "%02d", minutes % 60) : String(minutes)
        return prefix + ":" + String(format: "%02d", value % 60)
    }

    static func meter(_ peak: Float) -> Int {
        guard peak > 0 else { return 0 }
        return Int(ceil(min(1, max(0, 1 + 20 * log10(peak) / 48)) * 20))
    }

    static func carRows(page: Int, count: Int, limit: Int) -> Range<Int> {
        let size = max(1, min(48, limit - 2))
        let start = min(page * size, count)
        return start..<min(count, start + size)
    }

    /// The line that is sung now, or none before the first one.
    static func line(_ starts: [Double], at seconds: Double) -> Int? { starts.lastIndex { $0 <= seconds } }

    // Whole physical pixels keep text edges sharp.
    static func step(scale: CGFloat) -> CGFloat { ceil(scale) / scale }
    static func interval(scale: CGFloat) -> Duration {
        .milliseconds(30 * step(scale: scale) <= 40 ? 34 : 50)
    }
}

extension Display {
    static func limit(_ mb: UInt64) -> String {
        if mb == 0 { return text("Disabled") }
        return mb.isMultiple(of: 1000) ? text("%@ GB", String(mb / 1000)) : text("%@ MB", String(mb))
    }

    static func cacheSize(_ text: String) -> UInt64? {
        guard let value = UInt64(text), value > 0, value <= UInt64.max / 1_000_000 else { return nil }
        return value
    }
}

struct LibraryResults<Track, Item> {
    struct Request: Equatable {
        let id = UUID()
        let query: String
        let more: Bool
        var continuation: UInt64?
    }

    private(set) var request: Request? = Request(query: "", more: false)
    private(set) var query = ""
    private(set) var items: [Item] = []
    private(set) var tracks: [Track] = []
    private(set) var hasMore = false
    private(set) var error: String?

    mutating func search(_ text: String) {
        query = text.trimmingCharacters(in: .whitespacesAndNewlines)
        items = []
        tracks = []
        hasMore = false
        error = nil
        request = Request(query: query, more: false)
    }

    mutating func loadMore() {
        guard hasMore, request == nil else { return }
        error = nil
        request = Request(query: query, more: true)
    }

    mutating func receive(_ pending: Request, items groups: [Item] = [], tracks page: [Track],
                          hasMore: Bool, continuation: UInt64? = nil) {
        guard pending == request else { return }
        items.append(contentsOf: groups)
        tracks.append(contentsOf: page)
        self.hasMore = hasMore
        request = continuation.map { Request(query: query, more: true, continuation: $0) }
    }

    mutating func fail(_ pending: Request, message: String) {
        guard pending == request else { return }
        error = message
        // A failed batch cannot be continued. Offer a new search instead of the next page.
        if pending.continuation != nil { hasMore = false }
        request = nil
    }
}
