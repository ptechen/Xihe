import subprocess
import tempfile
import unittest
from pathlib import Path

from release_version import release_version


class ReleaseVersionTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.manifest = self.root / "xihe-app/Cargo.toml"
        self.manifest.parent.mkdir()
        self.configure("0.1.0")
        self.git("init", "-q")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.com")
        self.commit()

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True)

    def configure(self, version):
        self.manifest.write_text(
            f'[package]\nname = "xihe-app-ui"\nversion = "{version}"\n'
        )

    def commit(self):
        self.git("add", ".")
        self.git("commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "Merge")

    def test_first_release_and_retries(self):
        self.git("tag", "main-pr-11")
        self.assertEqual(release_version(self.root), "0.1.0")
        self.assertEqual(release_version(self.root), "0.1.0")
        self.git("tag", "0.1.0")
        self.assertIsNone(release_version(self.root))
        self.commit()
        self.assertEqual(release_version(self.root), "0.1.1")
        self.git("tag", "0.1.1")
        self.commit()
        self.assertEqual(release_version(self.root), "0.1.2")

    def test_numeric_order_and_manual_version_jump(self):
        self.git("tag", "0.1.9")
        self.commit()
        self.git("tag", "0.1.10")
        self.commit()
        self.assertEqual(release_version(self.root), "0.1.11")
        self.configure("0.2.0")
        self.assertEqual(release_version(self.root), "0.2.0")

    def test_superseded_commit(self):
        self.commit()
        self.git("tag", "0.1.0")
        self.git("checkout", "-q", "HEAD^")
        self.assertIsNone(release_version(self.root))

    def test_reject_invalid_version(self):
        self.configure("0.1.01")
        with self.assertRaises(ValueError):
            release_version(self.root)


if __name__ == "__main__":
    unittest.main()
