"""Install the pinned Tauri CLI and Trunk binaries on GitHub-hosted runners."""

import hashlib
import os
import subprocess
import tarfile
import tempfile
import zipfile
from pathlib import Path

# SHA-256 digests of the upstream archives, in Tauri CLI / Trunk order.
DIGESTS = {
    "aarch64-apple-darwin": (
        "222e3bf173cb79d80075dcabdc8df6c4def0776bdcd9229893cb410c64b635f4",
        "84238ecc7def5ece23c257a392789ead196121adf4e1e7c25302a3d9c475275a",
    ),
    "x86_64-pc-windows-msvc": (
        "bc23ef46bd4fa12d8492a7b47c671b3da91aaff1599d127a39782d6fbd87d154",
        "d8bb35a396c6bc3df97ce108b945cb4b2f15f71b8be0972efd48b5e02664bcef",
    ),
    "x86_64-unknown-linux-gnu": (
        "b1c20ce3911604d27a61b7c7db67bf621e316c6e9d75f52c4b77d78c7069d42a",
        "26fca8a9952e46cd7d8b8b9a2e2c1786c090fc14b8e10b6678ab4d0f9f1a385f",
    ),
}


def install(directory, repo, tag, archive_name, digest, binary):
    archive = directory / archive_name
    subprocess.run(
        [
            "gh",
            "release",
            "download",
            tag,
            "-R",
            repo,
            "-p",
            archive_name,
            "-D",
            directory,
        ],
        check=True,
    )
    if hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
        raise SystemExit(f"Checksum mismatch for {archive.name}")
    dest = directory / binary
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as package:
            dest.write_bytes(package.read(binary))
    else:
        with tarfile.open(archive) as package:
            dest.write_bytes(package.extractfile(binary).read())
    dest.chmod(0o755)
    archive.unlink()


def main():
    version = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(
        line.split()[1] for line in version.splitlines() if line.startswith("host:")
    )
    tauri_hash, trunk_hash = DIGESTS[host]
    tools = Path(tempfile.mkdtemp(dir=os.environ["RUNNER_TEMP"]))
    tauri_ext = "tgz" if "linux" in host else "zip"
    trunk_ext = "zip" if "windows" in host else "tar.gz"
    exe = ".exe" if "windows" in host else ""
    install(
        tools,
        "tauri-apps/tauri",
        "tauri-cli-v2.13.0",
        f"cargo-tauri-{host}.{tauri_ext}",
        tauri_hash,
        "cargo-tauri" + exe,
    )
    install(
        tools,
        "trunk-rs/trunk",
        "v0.22.2",
        f"trunk-{host}.{trunk_ext}",
        trunk_hash,
        "trunk" + exe,
    )
    with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as path:
        print(tools, file=path)


if __name__ == "__main__":
    main()
