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

    def test_historical_key_selection(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root/"packaging").mkdir()
            (root/"packaging/release-public.der").write_bytes(b"old")
            bridge = root/"packaging/desktop-trust.json"
            bridge.write_text("null")
            self.assertEqual(release.desktop_key("1.0.0", root), b"old")
            bridge.write_text('{"bridge":"0.2.15","public_der":"bmV3"}')
            self.assertEqual(release.desktop_key("0.2.14", root), b"old")
            self.assertEqual(release.desktop_key("0.2.15", root), b"old")
            self.assertEqual(release.desktop_key("0.2.16", root), b"new")

    def test_manual_run_cannot_publish(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root/"packaging").mkdir()
            (root/"Cargo.toml").write_text('[workspace.package]\nversion = "0.2.14"')
            policy = root/"packaging/desktop-trust.json"
            output = root/"out"
            with patch.object(release, "ROOT", root), patch.dict(
                os.environ, GITHUB_OUTPUT=str(output), GITHUB_EVENT_NAME="workflow_dispatch",
                REHEARSAL="signed", GH_TOKEN="fixture"
            ), patch.object(release, "api", return_value={"tag_name": "v0.2.14"}):
                policy.write_text("null")
                with self.assertRaises(ValueError):
                    release.plan("abc")
                policy.write_text('{"bridge":"0.2.15"}')
                release.plan("abc")
                self.assertEqual(output.read_text(), "version=0.2.16\n")
                os.environ["REHEARSAL"] = "platform"
                release.plan("abc")
                self.assertEqual(output.read_text().splitlines()[-1], "version=0.2.15")

    def test_tree(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for name in ["Cargo.toml", "Cargo.lock", "desktop/Cargo.toml", "desktop/Cargo.lock",
                         "website/src/ui.mjs", "README.md"]:
                (root/name).parent.mkdir(exist_ok=True, parents=True)
                shutil.copyfile(release.ROOT/name, root/name)
            old = tomllib.loads((root/"Cargo.toml").read_text())["workspace"]["package"]["version"]
            new = release.bump(old, "release:minor")
            history = f"Fixed in {old} on 192.{old}:7444"
            (root/"docs").mkdir()
            (root/"docs/history.md").write_text(history)
            phone = release.ROOT/"mobile/Cargo.lock"
            if phone.exists():
                (root/"mobile").mkdir()
                shutil.copyfile(phone, root/"mobile/Cargo.lock")
            release.stamp(new, root)
            for lock in ["Cargo.lock", "desktop/Cargo.lock"]:
                packages = tomllib.loads((root/lock).read_text())["package"]
                for package in packages:
                    if package["name"].startswith("locker"):
                        self.assertEqual(package["version"], new)
            if phone.exists():
                shared = {p["name"]: p["version"] for p in
                          tomllib.loads((root/"mobile/Cargo.lock").read_text())["package"]}
                self.assertEqual((shared["locker-core"], shared["locker-fleet"]), (new, new))
                self.assertNotEqual(shared["locker-remote-core"], new)
            self.assertEqual((root/"docs/history.md").read_text(), history)
            readme = (root/"README.md").read_text(encoding="utf-8")
            self.assertEqual(readme.count(f"/download/v{new}/locker-desktop-"), 5)
            for cpu in ("aarch64", "x86_64"):
                self.assertIn(f"/download/v{new}/locker-desktop-macos-{cpu}.pkg", readme)
            self.assertIn(f"desktopVersion = '{new}'", (root/"website/src/ui.mjs").read_text(encoding="utf-8"))
            with self.assertRaises(ValueError):
                release.stamp(new, root)
