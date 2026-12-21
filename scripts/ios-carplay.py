#!/usr/bin/env python3
"""Build the CarPlay variant with an approved audio profile and existing iOS bindings."""

import plistlib
import subprocess
import sys
import tempfile
from pathlib import Path

ios = Path(__file__).resolve().parents[1] / "apps/ios"
info = plistlib.loads((ios / "Info.plist").read_bytes())
info["UIApplicationSceneManifest"] = {
    "UIApplicationSupportsMultipleScenes": True,
    "UISceneConfigurations": {
        "CPTemplateApplicationSceneSessionRoleApplication": [{
            "UISceneClassName": "CPTemplateApplicationScene",
            "UISceneDelegateClassName": "$(PRODUCT_MODULE_NAME).CarScene",
            "UISceneConfigurationName": "FerroDeck",
        }]
    },
}
with tempfile.TemporaryDirectory() as work:
    manifest = Path(work) / "Info.plist"
    manifest.write_bytes(plistlib.dumps(info))
    result = subprocess.run([
        "xcodebuild", "-project", str(ios / "FerroDeck.xcodeproj"), "-scheme", "FerroDeck",
        *sys.argv[1:], f"INFOPLIST_FILE={manifest}", "CODE_SIGN_STYLE=Manual",
        "CODE_SIGN_ENTITLEMENTS=CarPlay.entitlements",
        "SWIFT_ACTIVE_COMPILATION_CONDITIONS=$(inherited) FERRODECK_CARPLAY",
    ])
    sys.exit(result.returncode)
