"""Prepare opt-in mobile notification build inputs on the release runner."""
import base64
import json
import os
from pathlib import Path
import plistlib
import sys
from urllib.parse import urlsplit


def configure(platform, generated):
    url = urlsplit(os.environ["XIHE_PUSH_URL"])
    if (url.scheme != "https" or not url.hostname or url.username or url.password
            or url.query or url.fragment):
        raise ValueError("Expected a credential-free HTTPS push endpoint")
    if platform == "Android":
        data = base64.b64decode(os.environ["GOOGLE_CONFIG"], validate=True)
        clients = json.loads(data)["client"]
        if not any(c["client_info"].get("android_client_info", {}).get("package_name")
                   == "com.app.xihe_app" for c in clients):
            raise ValueError("Expected Firebase config for com.app.xihe_app")
        (generated / "android/app/google-services.json").write_bytes(data)
    elif platform == "iOS":
        folder = generated / "apple"
        file = folder / "xihe-app_iOS/xihe-app_iOS.entitlements"
        keys = plistlib.loads(file.read_bytes())
        keys["aps-environment"] = "production"
        file.write_bytes(plistlib.dumps(keys))
        project = folder / "project.yml"
        src = project.read_text()
        key = "        com.apple.developer.networking.multicast: true"
        if key not in src:
            raise ValueError("Cannot locate iOS entitlements")
        if "aps-environment:" not in src:
            project.write_text(src.replace(key, key + "\n        aps-environment: production"))
    else:
        raise ValueError("Unknown mobile target")


if __name__ == "__main__":
    configure(sys.argv[1], Path("xihe-app/src-tauri/gen"))
