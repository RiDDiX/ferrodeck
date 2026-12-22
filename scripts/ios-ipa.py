#!/usr/bin/env python3
"""Package an unsigned device build for signing on another Mac."""

import plistlib
import sys
import zipfile
from pathlib import Path

if len(sys.argv) != 3:
    sys.exit("Usage: scripts/ios-ipa.py FerroDeck.xcarchive output.ipa")

archive, output = map(Path, sys.argv[1:])
app = archive / "Products/Applications/FerroDeck.app"
info = plistlib.loads((app / "Info.plist").read_bytes())
if (info["CFBundleIdentifier"] != "app.ferrodeck.ios"
        or info["DTPlatformName"] != "iphoneos"
        or sorted(info["UIDeviceFamily"]) != [1, 2]
        or info["CFBundleExecutable"] != "FerroDeck"):
    sys.exit("An iPhone and iPad device archive is required.")
with (app / "FerroDeck").open("rb") as binary:
    if binary.read(8) != bytes.fromhex("cffaedfe 0c000001"):
        sys.exit("Expected an ARM64 Mach-O executable.")
if (app / "_CodeSignature").exists() or (app / "embedded.mobileprovision").exists():
    sys.exit("The archive contains a signature or provisioning profile.")
prefix = "Payload/FerroDeck.app/"
with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED) as ipa:
    for path in sorted(app.rglob("*")):
        if path.is_symlink():
            sys.exit(f"Unexpected symlink in the app bundle: {path}")
        if path.is_file() and not path.name.startswith("._"):
            ipa.write(path, prefix + str(path.relative_to(app)))

with zipfile.ZipFile(output) as ipa:
    for name in ["Info.plist", "OFL.txt", "OPUS.txt", *info["UIAppFonts"]]:
        if not ipa.getinfo(prefix + name).file_size:
            sys.exit(f"Empty resource: {name}")
    if not (ipa.getinfo(prefix + "FerroDeck").external_attr >> 16 & 0o111) or ipa.testzip():
        sys.exit("The package is corrupt or the app is missing execute permissions.")
