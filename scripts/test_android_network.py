"""Keep release WebView media access restricted to the native loopback server."""

import json
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

TAURI = Path(__file__).resolve().parents[1] / "xihe-app" / "src-tauri"
RELEASE = TAURI / "gen/android/app/src/release"


class ArtifactNetworkTest(unittest.TestCase):
    def test_only_loopback_allows_cleartext(self):
        application = ET.parse(RELEASE / "AndroidManifest.xml").find("application")
        key = "{http://schemas.android.com/apk/res/android}networkSecurityConfig"
        self.assertEqual(application.get(key), "@xml/network_security_config")
        config = ET.parse(RELEASE / "res/xml/network_security_config.xml")
        self.assertEqual(config.find("base-config").get("cleartextTrafficPermitted"), "false")
        domains = config.findall(".//domain-config")
        self.assertEqual(len(domains), 1)
        self.assertEqual(domains[0].get("cleartextTrafficPermitted"), "true")
        self.assertEqual(
            [(d.text, d.get("includeSubdomains")) for d in domains[0].findall("domain")],
            [("127.0.0.1", "false")],
        )
        csp = json.loads((TAURI / "tauri.conf.json").read_text())["app"]["security"]["csp"]
        sources = {parts[0]: parts[1:] for parts in map(str.split, csp.split(";")) if parts}
        for directive in ("img-src", "media-src"):
            self.assertIn("http://127.0.0.1:*", sources[directive])


if __name__ == "__main__":
    unittest.main()
