from pathlib import Path
import os
import re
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

    def test_install_commands_follow_the_published_packages(self):
        import base64
        import json
        names = [f"locker-desktop-{target}.run" for target in release.UNIX] + ["locker-desktop-windows-x86_64.exe"]

        def envelope(root, number, product="locker-desktop-v1", files=None):
            if files is None:
                files = {name: {"size": 1, "sha256": f"{i + 1:x}" * 64} for i, name in enumerate(names)}
            payload = json.dumps({"product": product, "version": number, "expires": 1, "files": files})
            path = root/"manifest.json"
            path.write_text(json.dumps({"payload": base64.b64encode(payload.encode()).decode(), "signature": ""}))
            return path

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            scripts = [root/"website/src/install.sh", root/"website/src/install.ps1"]
            scripts[0].parent.mkdir(parents=True)
            for script in scripts:
                shutil.copyfile(release.ROOT/"website/src"/script.name, script)
            before = [script.read_bytes() for script in scripts]
            written = release.installers("1.2.3", envelope(root, "1.2.3"), root)
            self.assertEqual(written, ["website/src/install.ps1", "website/src/install.sh"])
            shell, windows = [script.read_bytes().decode() for script in scripts]
            self.assertNotIn("\r", shell + windows)
            self.assertIn("\n    version=1.2.3\n", shell)
            for i, target in enumerate(release.UNIX):
                self.assertIn(f"            target={target}\n            expected={f'{i + 1:x}' * 64} ;;\n", shell)
            self.assertIn("\n    $version = '1.2.3'\n", windows)
            self.assertIn(f"\n    $expected = '{'5' * 64}'\n", windows)
            # Nothing else in either script changes, and a later release writes over an earlier one.
            def rest(text):
                return re.sub(r"[0-9a-f]{64}", "DIGEST", re.sub(r"(version(?: = '|=))[0-9.]+", r"\1VERSION", text))
            self.assertEqual([rest(shell), rest(windows)], [rest(old.decode()) for old in before])
            self.assertEqual((rest(shell).count("DIGEST"), rest(windows).count("DIGEST")), (4, 1))
            release.installers("1.2.10", envelope(root, "1.2.10"), root)
            self.assertIn("\n    version=1.2.10\n", scripts[0].read_text())
            self.assertIn("\n    $version = '1.2.10'\n", scripts[1].read_text())
            stamped = [script.read_bytes() for script in scripts]
            # Another release's manifest, another product, a missing package and a placeholder digest are refused.
            missing = {name: {"size": 1, "sha256": "a" * 64} for name in names[1:]}
            empty = {name: {"size": 1, "sha256": "0" * 64} for name in names}
            for manifest in [envelope(root, "1.2.9"), envelope(root, "1.2.11", "locker-stable-v1"),
                             envelope(root, "1.2.11", files=missing), envelope(root, "1.2.11", files=empty)]:
                with self.assertRaises((ValueError, KeyError)):
                    release.installers("1.2.11", manifest, root)
            self.assertEqual([script.read_bytes() for script in scripts], stamped)
            # When one script has lost a place for its digest, neither is written.
            scripts[1].write_text(scripts[1].read_text().replace("$expected = '", "$wanted = '"), newline="\n")
            with self.assertRaises(ValueError):
                release.installers("1.2.11", envelope(root, "1.2.11"), root)
            self.assertEqual(scripts[0].read_bytes(), stamped[0])
