from pathlib import Path
import contextlib
import io
import os
import re
import shutil
import subprocess
import tempfile
import tomllib
import unittest
from unittest.mock import patch

import release

# Every file of this checkout that carries the Desktop version.
STAMPED = ["Cargo.lock", "Cargo.toml", "README.md", "desktop/Cargo.lock", "desktop/Cargo.toml",
           "mobile/Cargo.lock", "website/src/ui.mjs"]


def pr(*names):
    return dict(labels=[dict(name=name) for name in names], merged_at="now",
                base=dict(ref="main", repo=dict(full_name="afj176/locker")),
                merge_commit_sha="abc", number=123)


def tree(temp):
    """Copy the files a release stamps, as this checkout has them, and return their version."""
    root = Path(temp)
    for name in STAMPED:
        (root/name).parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(release.ROOT/name, root/name)
    (root/"docs").mkdir()
    return root, tomllib.loads((root/"Cargo.toml").read_text())["workspace"]["package"]["version"]


def shared(root):
    """The versions the phone lockfile holds for the crates it builds from this workspace."""
    packages = {p["name"]: p["version"] for p in
                tomllib.loads((root/"mobile/Cargo.lock").read_text())["package"]}
    return packages["locker-core"], packages["locker-fleet"]


def sync_pr(number, version, state="open", repo="afj176/locker", ref=None):
    return dict(number=number, state=state, html_url=f"https://github.com/afj176/locker/pull/{number}",
                head=dict(ref=ref or f"release-sync/v{version}", repo=dict(full_name=repo)),
                base=dict(ref="main"), labels=[])


class Hub:
    """Stands in for the GitHub API: answers reads from a list of pull requests, records writes."""

    def __init__(self, latest, pulls=(), refuse=()):
        self.latest, self.pulls, self.refuse, self.writes = latest, list(pulls), refuse, []

    def __call__(self, path, method="GET", **fields):
        if path == "releases/latest":
            return dict(tag_name=self.latest)
        if method == "GET":
            name, _, query = path.partition("?")
            query = dict(part.split("=") for part in query.split("&"))
            assert name == "pulls" and query["base"] == "main", path
            return [p for p in self.pulls
                    if query["state"] in ("all", p["state"]) and query.get("head") in (
                        None, p["head"]["repo"]["full_name"].split("/")[0] + ":" + p["head"]["ref"])]
        self.writes.append((method, path, fields))
        if path in self.refuse:
            raise subprocess.CalledProcessError(1, "gh", output=self.refuse[path])
        if path == "pulls":
            self.pulls.append(sync_pr(99, fields["head"].removeprefix("release-sync/v")))
            return self.pulls[-1]
        if method == "PATCH":
            next(p for p in self.pulls if path == f"pulls/{p['number']}").update(fields)

    def run(self, number):
        # Keep what sync prints out of the test log: a "::warning::" line there would mark the real run.
        self.printed = io.StringIO()
        with tempfile.TemporaryDirectory() as temp:
            summary = Path(temp)/"summary"
            with patch.object(release, "api", self), patch.dict(os.environ, GITHUB_STEP_SUMMARY=str(summary)), \
                    contextlib.redirect_stdout(self.printed):
                release.sync(number)
            return summary.read_text() if summary.exists() else ""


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
            root, old = tree(temp)
            new = release.bump(old, "release:minor")
            history = f"Fixed in {old} on 192.{old}:7444"
            (root/"docs/history.md").write_text(history)
            (root/"docs/install.md").write_text(f"Download Locker Desktop {old} first")
            before = {path: path.read_bytes() for path in root.rglob("*") if path.is_file()}
            reported = release.stamp(new, root)
            # publish.ps1 commits what stamp reports, so the report must name every file that changed.
            changed = sorted(path.relative_to(root).as_posix() for path in before if path.read_bytes() != before[path])
            self.assertEqual(reported, changed)
            self.assertEqual(reported, sorted(STAMPED + ["docs/install.md"]))
            for lock in ["Cargo.lock", "desktop/Cargo.lock"]:
                packages = tomllib.loads((root/lock).read_text())["package"]
                for package in packages:
                    if package["name"].startswith("locker"):
                        self.assertEqual(package["version"], new)
            self.assertEqual(shared(root), (new, new))
            remote = {p["name"]: p["version"] for p in
                      tomllib.loads((root/"mobile/Cargo.lock").read_text())["package"]}["locker-remote-core"]
            self.assertNotEqual(remote, new)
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

    def planned(self, latest):
        """What a merged pull request labeled release:patch plans when this is the latest release."""
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp)/"output"
            with patch.dict(os.environ, GITHUB_OUTPUT=str(output), GITHUB_EVENT_NAME="push"), patch.object(
                    release, "api", side_effect=[[pr("release:patch")], {"tag_name": "v" + latest}, {"ahead_by": 1}]):
                release.plan("abc")
            return dict(line.split("=") for line in output.read_text().split())["version"]

    def test_next_release_when_the_version_never_reached_main(self):
        # The last release's pull request is still open: main holds an older version than the latest release.
        with tempfile.TemporaryDirectory() as temp:
            root, on_main = tree(temp)
            latest = release.bump(on_main, "release:patch")
            new = self.planned(latest)
            self.assertEqual(new, release.bump(latest, "release:patch"))
            self.assertEqual(release.stamp(new, root), STAMPED)
            self.assertEqual(shared(root), (new, new))
            self.assertEqual((root/"README.md").read_text(encoding="utf-8").count(f"/download/v{new}/"), 5)

    def test_next_release_when_the_version_reached_main(self):
        # The last release's pull request was merged: main holds exactly what that release stamped.
        with tempfile.TemporaryDirectory() as temp:
            root, before = tree(temp)
            latest = release.bump(before, "release:patch")
            release.stamp(latest, root)
            new = self.planned(latest)
            self.assertEqual(release.stamp(new, root), STAMPED)
            self.assertEqual(shared(root), (new, new))
            readme = (root/"README.md").read_text(encoding="utf-8")
            self.assertEqual((readme.count(f"/download/v{new}/"), readme.count(f"/download/v{latest}/")), (5, 0))

    def test_a_stamped_file_missing_from_main_stops_the_next_release(self):
        # The release commit once left mobile/Cargo.lock out. Merged like that, main cannot be stamped again.
        with tempfile.TemporaryDirectory() as temp:
            root, before = tree(temp)
            latest = release.bump(before, "release:patch")
            release.stamp(latest, root)
            shutil.copyfile(release.ROOT/"mobile/Cargo.lock", root/"mobile/Cargo.lock")
            with self.assertRaisesRegex(ValueError, "mobile/Cargo.lock"):
                release.stamp(release.bump(latest, "release:patch"), root)

    def test_merging_the_version_back_releases_nothing(self):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp)/"output"
            merged = sync_pr(31, "0.2.24", "closed") | dict(merged_at="now", merge_commit_sha="abc")
            merged["base"]["repo"] = dict(full_name="afj176/locker")
            with patch.dict(os.environ, GITHUB_OUTPUT=str(output), GITHUB_EVENT_NAME="push"), patch.object(
                    release, "api", side_effect=[[merged]]):
                release.plan("abc")
            self.assertFalse(output.exists())

    def test_sync_opens_one_pull_request(self):
        hub = Hub("v0.2.24")
        summary = hub.run("0.2.24")
        (method, path, fields), check = hub.writes
        self.assertEqual((method, path, fields["head"], fields["base"]), ("POST", "pulls", "release-sync/v0.2.24", "main"))
        self.assertIn("0.2.24", fields["title"])
        self.assertNotIn("labels", fields)
        self.assertEqual(check, ("POST", "actions/workflows/release-check.yml/dispatches", {"ref": "release-sync/v0.2.24"}))
        self.assertIn("/pull/99", summary)
        # A second run finds it open and only starts the check again.
        hub.writes.clear()
        hub.run("0.2.24")
        self.assertEqual(hub.writes, [check])

    def test_sync_does_nothing_without_its_release(self):
        # publish stopped before the release went public, or a later release has replaced it.
        for latest in ("v0.2.23", "v0.2.25"):
            hub = Hub(latest)
            self.assertEqual(hub.run("0.2.24"), "")
            self.assertEqual(hub.writes, [])

    def test_sync_leaves_a_merged_or_closed_pull_request_alone(self):
        hub = Hub("v0.2.24", [sync_pr(31, "0.2.24", "closed")])
        hub.run("0.2.24")
        self.assertEqual(hub.writes, [])

    def test_sync_closes_the_pull_requests_it_replaces(self):
        # 0.2.23 was never merged. Its pull request changes the same lines and could only conflict now.
        stale = sync_pr(30, "0.2.23")
        others = [sync_pr(27, "0.2.22", repo="stranger/locker"), sync_pr(28, "0.2.25"),
                  sync_pr(29, "", ref="fix/readme"), sync_pr(26, "0.2.x")]
        hub = Hub("v0.2.24", [stale, *others])
        hub.run("0.2.24")
        self.assertEqual([(method, path) for method, path, _ in hub.writes],
                         [("POST", "pulls"), ("POST", "actions/workflows/release-check.yml/dispatches"),
                          ("POST", "issues/30/comments"), ("PATCH", "pulls/30")])
        self.assertIn("#99", hub.writes[2][2]["body"])
        self.assertEqual(stale["state"], "closed")
        self.assertEqual({pull["state"] for pull in others}, {"open"})

    def test_sync_names_the_setting_that_stops_it(self):
        refused = b'{"message":"GitHub Actions is not permitted to create or approve pull requests."}'
        with self.assertRaisesRegex(ValueError, "Allow GitHub Actions to create and approve pull requests"):
            Hub("v0.2.24", refuse={"pulls": refused}).run("0.2.24")
        with self.assertRaises(subprocess.CalledProcessError):
            Hub("v0.2.24", refuse={"pulls": b'{"message":"Validation Failed"}'}).run("0.2.24")

    def test_sync_survives_a_check_it_could_not_start(self):
        hub = Hub("v0.2.24", [sync_pr(30, "0.2.23")],
                  refuse={"actions/workflows/release-check.yml/dispatches": b""})
        self.assertIn("/pull/99", hub.run("0.2.24"))
        self.assertIn("::warning::Could not start the check", hub.printed.getvalue())
        self.assertEqual(hub.pulls[0]["state"], "closed")
