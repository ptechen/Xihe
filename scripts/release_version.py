"""Select the Xihe version for a merged main commit before building any packages."""

import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
STABLE = re.compile(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}")


def numbers(version):
    return tuple(map(int, version.split(".")))


def next_patch(version):
    major, minor, patch = numbers(version)
    return f"{major}.{minor}.{patch + 1}"


def release_version(root):
    with (root / "xihe-app/Cargo.toml").open("rb") as manifest:
        configured = tomllib.load(manifest)["package"]["version"]
    if not STABLE.fullmatch(configured):
        raise ValueError("Expected X.Y.Z in xihe-app/Cargo.toml [package].version")

    def tags(*args):
        output = subprocess.check_output(
            ["git", "tag", "--list", *args], cwd=root, text=True
        )
        return [tag for tag in output.splitlines() if STABLE.fullmatch(tag)]

    # A retry must not publish the same or an older commit as a new update.
    if tags("--contains", "HEAD"):
        return None
    latest = max(tags(), key=numbers, default=None)
    if latest is None or numbers(configured) > numbers(latest):
        return configured
    return next_patch(latest)


if __name__ == "__main__":
    version = release_version(ROOT)
    if version is None:
        print("Skipping a commit already covered by a release.", file=sys.stderr)
    else:
        print(version)
