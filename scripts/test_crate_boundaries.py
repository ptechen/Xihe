"""Regression tests for Cargo metadata checks in both workspaces."""

import json
import unittest
from unittest.mock import patch

import check_crate_boundaries as boundaries


def package(name, target=None, *, forwards=None, **overrides):
    dependencies = []
    if target:
        dependencies.append(
            {
                "name": target,
                "rename": None,
                "uses_default_features": False,
                "features": [],
                **overrides,
            }
        )
    return {"name": name, "dependencies": dependencies, "features": forwards or {}}


class CrateBoundariesTest(unittest.TestCase):
    def issues(self, *args, **kwargs):
        return list(boundaries.violations(package(*args, **kwargs)))

    def test_new_workspace_member_requires_a_policy(self):
        root = [package(name) for name in boundaries.ALLOWED]
        metadata = [root, [package("xihe-new")]]
        with (
            patch.object(
                boundaries.subprocess,
                "check_output",
                side_effect=[json.dumps({"packages": p}) for p in metadata],
            ),
            self.assertRaisesRegex(SystemExit, "Missing dependency policy.*xihe-new"),
        ):
            boundaries.main()

    def test_demo_can_use_ecs_but_not_the_host(self):
        self.assertFalse(
            self.issues(
                "xihe-demo",
                "xihe-ecs-agent",
                forwards={"live": ["xihe-ecs-agent/openai"]},
            )
        )
        self.assertTrue(self.issues("xihe-demo", "xihe-studio", rename="studio"))
        self.assertTrue(self.issues("xihe-demo", "tauri-build", kind="build"))

    def test_device_types_do_not_enable_runtime_features(self):
        for name in ("xihe-protocol", "xihe-app-ui"):
            with self.subTest(name=name):
                self.assertFalse(
                    self.issues(
                        name,
                        "xihe-p2p",
                        forwards={"default": ["serde/derive", "dep:devices"]},
                        rename="devices",
                        optional=True,
                    )
                )
                self.assertTrue(
                    self.issues(name, "xihe-p2p", uses_default_features=True)
                )
                self.assertTrue(self.issues(name, "xihe-p2p", features=["runtime"]))
                self.assertTrue(
                    self.issues(
                        name, "xihe-p2p", forwards={"default": ["xihe-p2p/runtime"]}
                    )
                )
                self.assertTrue(
                    self.issues(
                        name,
                        "xihe-p2p",
                        rename="devices",
                        optional=True,
                        forwards={"extra": ["devices?/runtime"]},
                    )
                )


if __name__ == "__main__":
    unittest.main()
