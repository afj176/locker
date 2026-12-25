from pathlib import Path
import os
import shutil
import tempfile
import tomllib
import unittest
from unittest.mock import patch

import release


def pr(*names):
    return dict(labels=[dict(name=name) for name in names], merged_at="now",
                base=dict(ref="main", repo=dict(full_name="afj176/locker")),
                merge_commit_sha="abc", number=123)


class ReleaseTest(unittest.TestCase):
    def test_label(self):
        self.assertIsNone(release.label(pr("docs")))
        for kind in release.BUMP:
            self.assertEqual(release.label(pr("docs", kind)), kind)
        for names in [release.BUMP, ["RELEASE:patch"], ["release:beta"], ["release:patch", "release:minor"]]:
            with self.assertRaises(ValueError):
                release.label(pr(*names))

    def test_versions(self):
        self.assertEqual([release.bump("0.2.14", k) for k in release.BUMP],
                         ["1.0.0", "0.3.0", "0.2.15"])
        for invalid in ("1.2", "01.2.3", "1.2.3-rc", "1.0.65535"):
            with self.assertRaises(ValueError):
                release.bump(invalid, "release:patch")

    def test_merge_only(self):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp)/"output"
            with patch.dict(os.environ, GITHUB_OUTPUT=str(output), GITHUB_EVENT_NAME="push"):
                for prs in [[], [pr()], [pr("release:major") | {"merged_at": None}],
                            [pr("release:patch") | {"merge_commit_sha": "other"}]]:
                    with patch.object(release, "api", side_effect=[prs]):
                        release.plan("abc")
                    self.assertFalse(output.exists())
                data = [[pr("release:minor")], {"tag_name": "v1.2.3"}]
                with patch.object(release, "api", side_effect=data + [{"ahead_by": 0}]):
                    with self.assertRaises(ValueError):
                        release.plan("abc")
                with patch.object(release, "api", side_effect=data + [{"ahead_by": 1}]):
                    release.plan("abc")
                self.assertEqual(output.read_text(), "version=1.3.0\nprevious=v1.2.3\n")

    def test_tree(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for name in ["Cargo.toml", "Cargo.lock", "desktop/Cargo.toml", "desktop/Cargo.lock",
                         "website/src/ui.mjs", "README.md", "docs/native-fleet.md", "docs/desktop-install.md"]:
                (root/name).parent.mkdir(exist_ok=True, parents=True)
                shutil.copyfile(release.ROOT/name, root/name)
            old = tomllib.loads((root/"Cargo.toml").read_text())["workspace"]["package"]["version"]
            new = release.bump(old, "release:minor")
            history = f"Fixed in {old} on 192.{old}:7444"
            (root/"docs/history.md").write_text(history)
            release.stamp(new, root)
            for lock in ["Cargo.lock", "desktop/Cargo.lock"]:
                packages = tomllib.loads((root/lock).read_text())["package"]
                for package in packages:
                    if package["name"].startswith("locker"):
                        self.assertEqual(package["version"], new)
            self.assertEqual((root/"docs/history.md").read_text(), history)
            self.assertIn(f"/v{new}/locker-node-{new}", (root/"docs/native-fleet.md").read_text())
            self.assertEqual((root/"README.md").read_text().count(f"/download/v{new}/locker-desktop-"), 5)
            with self.assertRaises(ValueError):
                release.stamp(new, root)
