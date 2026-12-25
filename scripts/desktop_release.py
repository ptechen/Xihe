"""Build Xihe desktop packages and assemble a Tauri v2 GitHub release manifest."""

import base64
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "xihe-app"
CONFIG = json.loads((APP / "src-tauri/tauri.conf.json").read_text(encoding="utf-8"))
# Tauri target, bundler output, stable GitHub asset name.
PACKAGES = {
    "macOS": ("darwin-aarch64", "macos/*.app.tar.gz", "Xihe-macOS-arm64.app.tar.gz"),
    "Windows": ("windows-x86_64", "nsis/*.exe", "Xihe-Windows-x64-setup.exe"),
    "Linux": ("linux-x86_64", "deb/*.deb", "Xihe-Linux-amd64.deb"),
}


def version():
    # PR numbers can merge out of order. Retries keep their original run number.
    major, minor, patch = CONFIG["version"].split(".")
    return f"{major}.{minor}.{int(patch) + int(os.environ['GITHUB_RUN_NUMBER'])}"


def build(platform):
    assets = ROOT / "target/release-assets"
    signed = bool(os.environ.get("TAURI_SIGNING_PRIVATE_KEY"))
    config = ["--config", json.dumps({"version": version()})]
    if signed:
        config += ["--config", "src-tauri/tauri.updater.conf.json"]
    elif os.environ.get("TAURI_SIGNING_PRIVATE_KEY_PASSWORD"):
        raise SystemExit("TAURI_SIGNING_PRIVATE_KEY is missing")

    _, pattern, name = PACKAGES[platform]
    if platform == "macOS":
        subprocess.run(["bash", ROOT / "scripts/build_macos.sh", *config], check=True)
        shutil.copyfile(ROOT / "target/Xihe-macOS.zip", assets / "Xihe-macOS-arm64.zip")
        if not signed:
            return
    else:
        kind = pattern.split("/")[0]
        subprocess.run(
            [
                "cargo",
                "tauri",
                "build",
                "--ci",
                "--bundles",
                kind,
                *config,
                "--",
                "--locked",
            ],
            cwd=APP,
            check=True,
        )
    (bundle,) = (APP / "target/release/bundle").glob(pattern)
    shutil.copyfile(bundle, assets / name)
    if signed:
        shutil.copyfile(str(bundle) + ".sig", assets / (name + ".sig"))
    if platform == "Linux":
        subprocess.run(["dpkg-deb", "--info", assets / name], check=True)


def manifest(assets, repository, pr):
    release = version()
    base = f"https://github.com/{repository}/releases/download/main-pr-{pr}"
    pubkey = base64.b64decode(CONFIG["plugins"]["updater"]["pubkey"]).splitlines()[1]
    platforms = {}
    for target, _, name in PACKAGES.values():
        if not (assets / name).stat().st_size:
            raise SystemExit(f"Empty update package: {name}")
        signature = (assets / (name + ".sig")).read_text(encoding="ascii").strip()
        lines = base64.b64decode(signature, validate=True).splitlines()
        # The CLI only warns on a mismatched signing key. Fail publication instead.
        # Minisign stores an eight-byte key ID after its two-byte algorithm tag.
        if base64.b64decode(lines[1])[2:10] != base64.b64decode(pubkey)[2:10]:
            raise SystemExit(f"Unexpected updater signing key for {name}")
        if not lines[2].endswith(f"\tversion:{release}".encode()):
            raise SystemExit(f"Unexpected signed version for {name}")
        platforms[target] = {"url": f"{base}/{name}", "signature": signature}
    return {"version": release, "notes": f"Xihe · PR #{pr}", "platforms": platforms}


if __name__ == "__main__":
    if sys.argv[1] == "manifest":
        directory = ROOT / "assets"
        data = manifest(directory, os.environ["GITHUB_REPOSITORY"], os.environ["PR"])
        (directory / "latest.json").write_text(json.dumps(data, indent=2) + "\n")
    else:
        build(sys.argv[1])
