#!/usr/bin/env bash
set -euo pipefail

tag=${1:?Usage: scripts/macos.sh v0.1.2 2 output.dmg [window.png]}
build=${2:?Build number is required}
image=${3:?DMG path is required}
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ && $build =~ ^[0-9]+$ && $image == *.dmg ]]

work=$(mktemp -d "${TMPDIR:-/tmp}/ferrodeck.XXXXXXXX")
mount="$work/volume"
mounted=false
cleanup() {
    if [[ -n ${pid:-} ]]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" || true
    fi
    if [[ $mounted == true ]]; then hdiutil detach "$mount" || return 1; fi
    rm -rf "$work"
}
trap 'cleanup || exit 1' EXIT

app="$work/root/FerroDeck.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$mount"
ln -s /Applications "$work/root/Applications"
cp apps/desktop/fonts/{OFL,OPUS}.txt apps/desktop/FerroDeck.icns "$app/Contents/Resources/"
printf '%s\n' "$tag" "${GITHUB_SHA:-$(git rev-parse HEAD)}" > "$app/Contents/Resources/BUILD"
plist="$app/Contents/Info.plist"
plutil -create xml1 "$plist"
plutil -insert CFBundleExecutable -string ferrodeck "$plist"
plutil -insert CFBundleName -string FerroDeck "$plist"
plutil -insert CFBundlePackageType -string APPL "$plist"
plutil -insert CFBundleIdentifier -string app.ferrodeck.desktop "$plist"
plutil -insert CFBundleIconFile -string FerroDeck.icns "$plist"
plutil -insert CFBundleVersion -string "$build" "$plist"
plutil -insert CFBundleShortVersionString -string "${tag#v}" "$plist"
plutil -insert LSMinimumSystemVersion -string 14.2 "$plist"
plutil -insert NSHighResolutionCapable -bool true "$plist"
plutil -lint "$plist"
bin="$app/Contents/MacOS/ferrodeck"
lipo -create "${CARGO_TARGET_DIR:-target}"/{aarch64,x86_64}-apple-darwin/release/ferrodeck -output "$bin"
chmod 755 "$bin"
codesign --force --sign "${FERRODECK_MACOS_SIGN_IDENTITY:--}" "$app"

hdiutil create -volname FerroDeck -fs HFS+ -format UDZO -srcfolder "$work/root" "$image"
hdiutil verify "$image"
hdiutil attach -nobrowse -noautoopen -readonly -mountpoint "$mount" "$image"
mounted=true
[[ $(readlink "$mount/Applications") == /Applications ]]
app="$mount/FerroDeck.app"
codesign --verify --all-architectures --strict "$app"
bin="$app/Contents/MacOS/ferrodeck"
test -x "$bin"
lipo "$bin" -verify_arch arm64 x86_64

if [[ -n ${4:-} ]]; then
    "$bin" &
    pid=$!
    window=$(xcrun swift - "$pid" <<'SWIFT'
import AppKit
let pid = Int(CommandLine.arguments[1])!
for _ in 0..<60 {
    let rows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]]
    for row in rows ?? [] where row[kCGWindowOwnerPID as String] as? Int == pid {
        if row[kCGWindowLayer as String] as? Int == 0, let id = row[kCGWindowNumber as String] as? Int {
            print(id)
            exit(0)
        }
    }
    Thread.sleep(forTimeInterval: 0.25)
}
exit(1)
SWIFT
    )
    sleep 1
    screencapture -x -o -l "$window" "$4"
    test -s "$4"
    kill -0 "$pid"
fi
