"""Check direct dependency boundaries in both Cargo workspaces, including optional edges."""

import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
# Only these packages can be direct project dependencies, even under aliases.
ALLOWED = {
    "xihe-app": {"xihe-studio", "xihe-protocol"},
    "xihe-app-ui": {"xihe-protocol", "xihe-p2p"},
    "xihe-studio": {
        "xihe-channels",
        "xihe-documents",
        "xihe-ecs-agent",
        "xihe-evolution",
        "xihe-extensions",
        "xihe-files",
        "xihe-p2p",
        "xihe-protocol",
        "xihe-scheduler",
        "xihe-sqlite",
    },
    "xihe-channels": {"xihe-protocol"},
    "xihe-documents": set(),
    "xihe-evolution": {"xihe-ecs-agent", "xihe-protocol"},
    "xihe-extensions": {"xihe-ecs-agent", "xihe-protocol"},
    "xihe-files": {"xihe-ecs-agent", "xihe-protocol"},
    "xihe-scheduler": {"xihe-protocol"},
    "xihe-protocol": {"xihe-p2p"},
    "xihe-ecs-agent": {"xihe-sqlite"},
    "xihe-p2p": {"xihe-sqlite"},
    "xihe-sqlite": set(),
}


def violations(package):
    name = package["name"]
    for dep in package["dependencies"]:
        target = dep["name"]
        if (target.startswith("xihe-") or "path" in dep) and target not in ALLOWED[
            name
        ]:
            yield f"{name} may not depend on {target}"
        if name != "xihe-app" and (target == "tauri" or target.startswith("tauri-")):
            yield f"{name} must keep {target} in the Tauri host"
        if (
            name in {"xihe-protocol", "xihe-app-ui"}
            and target == "xihe-p2p"
            and (dep["uses_default_features"] or dep["features"])
        ):
            yield f"{name} needs only xihe-p2p types, disable its runtime features"


def main():
    seen = set()
    errors = []
    for root in (ROOT, ROOT / "xihe-app"):
        data = subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--locked", "--format-version=1"],
            cwd=root,
        )
        for package in json.loads(data)["packages"]:
            if package["name"] in ALLOWED:
                seen.add(package["name"])
                errors.extend(violations(package))
    for name in sorted(ALLOWED.keys() - seen):
        errors.append(f"Missing workspace member: {name}")
    if errors:
        raise SystemExit("\n".join(errors))
    print(f"Checked {len(seen)} packages across both Cargo workspaces")


if __name__ == "__main__":
    main()
