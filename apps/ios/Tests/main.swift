import Foundation

precondition(Display.time(247.99) == "4:07")
precondition(Display.time(3599.99) == "59:59")
precondition(Display.time(3600) == "1:00:00")
precondition(Display.time(43447) == "12:04:07")
precondition(Display.time(.nan) == "–:––")

precondition(Display.meter(0) == 0)
precondition(Display.meter(.nan) == 0)
precondition(Display.meter(pow(10, Float(-24) / 20)) == 10)
precondition(Display.meter(1) == 20)
precondition(Display.meter(1.1) == 20)

precondition([1.9, 2, 4.9, 60].map { Display.line([2, 5], at: $0) } == [nil, 0, 0, 1])

precondition(Display.interval(scale: 1.25) == .milliseconds(50))
precondition(Display.interval(scale: 1.5) == .milliseconds(34))
for scale: CGFloat in [1, 1.25, 1.5, 2, 3] {
    let pixels = Display.step(scale: scale) * scale
    precondition(pixels == pixels.rounded())
}

precondition(Display.limit(0) == "Disabled")
precondition(Display.limit(512) == "512 MB")
precondition(Display.limit(1536) == "1536 MB")
precondition(Display.limit(10000) == "10 GB")
precondition(Display.cacheSize("768") == 768)
for invalid in ["", "-1", "0", "xyz", String(UInt64.max)] { precondition(Display.cacheSize(invalid) == nil) }

var results = LibraryResults<Int, String>()
let initial = results.request!
precondition(initial.query.isEmpty && !initial.more)
results.receive(initial, tracks: [1], hasMore: true, continuation: 7)
let batch = results.request!
precondition(batch.continuation == 7 && results.tracks == [1])
results.receive(batch, tracks: [2], hasMore: false)
precondition(results.request == nil && results.tracks == [1, 2])
results.search("")
results.receive(results.request!, tracks: [1], hasMore: true, continuation: 8)
results.fail(results.request!, message: "Offline")
precondition(results.error == "Offline" && results.tracks == [1] && !results.hasMore)
results.search("  Музыка \n")
let search = results.request!
precondition(search.query == "Музыка" && !search.more)
results.receive(initial, tracks: [0], hasMore: false)
precondition(results.request == search && results.tracks.isEmpty)
results.receive(search, tracks: [1, 2], hasMore: true)
results.loadMore()
let next = results.request!
results.loadMore()
precondition(results.request == next && next.query == search.query && next.more)
results.fail(next, message: "Offline")
precondition(results.error == "Offline" && results.tracks == [1, 2] && results.hasMore)
results.loadMore()
let retry = results.request!
precondition(retry != next && retry.more && results.error == nil)
results.receive(retry, tracks: [3], hasMore: false)
results.loadMore()
precondition(results.tracks == [1, 2, 3] && results.request == nil)
results.search("Музыка")
results.fail(search, message: "Stale")
precondition(results.request != search && results.error == nil && results.tracks.isEmpty)
results.search("   ")
precondition(results.request!.query.isEmpty && !results.request!.more)
results.receive(results.request!, items: ["One"], tracks: [], hasMore: true)
results.loadMore()
results.receive(results.request!, items: ["Two"], tracks: [], hasMore: true)
precondition(results.items == ["One", "Two"] && results.tracks.isEmpty)
results.loadMore()
let albums = results.request!
results.search("")
results.receive(albums, items: ["Late"], tracks: [], hasMore: false)
precondition(results.items.isEmpty && results.request != nil)
results.search(" Vega ")
let artists = results.request!
results.receive(artists, items: ["Vega"], tracks: [], hasMore: true)
results.loadMore()
let moreArtists = results.request!
precondition(moreArtists.query == "Vega" && moreArtists.more)
results.search("Vega")
let sameName = results.request!
results.receive(moreArtists, items: ["Late"], tracks: [], hasMore: false)
precondition(results.request == sameName && results.items.isEmpty && !results.hasMore)

let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()

let pages = (0...3).flatMap { Display.carRows(page: $0, count: 25, limit: 10) }
precondition(pages == Array(0..<25))
precondition(Display.carRows(page: 0, count: 0, limit: 10).isEmpty)
precondition(Display.carRows(page: 0, count: 500, limit: 500).count == 48)

func strings(_ language: String, _ table: String) throws -> [String: String] {
    let url = root.appendingPathComponent("\(language).lproj/\(table).strings")
    let data = try Data(contentsOf: url)
    return try PropertyListSerialization.propertyList(from: data, format: nil) as! [String: String]
}

for table in ["Localizable", "InfoPlist"] {
    let english = try strings("en", table)
    if table == "InfoPlist" {
        let data = try Data(contentsOf: root.appendingPathComponent("Info.plist"))
        let info = try PropertyListSerialization.propertyList(from: data, format: nil) as! [String: Any]
        precondition(info["CFBundleDevelopmentRegion"] as? String == "en")
        for key in ["NSAppleMusicUsageDescription", "NSLocalNetworkUsageDescription"] {
            precondition(english[key] != nil && english[key] == info[key] as? String)
        }
    }
    for language in ["de", "ru"] {
        let translated = try strings(language, table)
        precondition(translated.keys == english.keys)
        for (key, source) in english {
            let value = translated[key]!
            precondition(!value.isEmpty)
            for token in ["%@", "%1$@", "%2$@"] {
                precondition(source.components(separatedBy: token).count == value.components(separatedBy: token).count)
            }
        }
    }
}

for (language, label) in [("en", "Language"), ("de", "Sprache"), ("ru", "Язык")] {
    let bundle = Bundle(url: root.appendingPathComponent("\(language).lproj"))!
    precondition(bundle.localizedString(forKey: "Language", value: nil, table: nil) == label)
    let code = bundle.localizedString(forKey: "Confirm code %1$@ in %2$@.", value: nil, table: nil)
    let message = String(format: code, "2381", "Plex")
    precondition(message.contains("2381") && message.contains("Plex"))
    let prompt = bundle.localizedString(forKey: "Delete “%@”?", value: nil, table: nil)
    precondition(String(format: prompt, "100% Музыка").contains("100% Музыка"))
    let heading = bundle.localizedString(forKey: "Results for “%@”", value: nil, table: nil)
    precondition(String(format: heading, "100% Музыка").contains("100% Музыка"))
}
