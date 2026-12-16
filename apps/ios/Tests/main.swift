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

let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()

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
}
