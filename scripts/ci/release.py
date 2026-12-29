"""Plan a merged PR release, stamp an isolated checkout and ask for the version back on main. No Git writes."""
import base64
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]
BUMP = ("release:major", "release:minor", "release:patch")


def version(text):
    if not re.fullmatch(r"(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}", text):
        raise ValueError("Expected a stable three-part version")
    parts = tuple(map(int, text.split(".")))
    if max(parts) > 65535:
        raise ValueError("Version exceeds the Windows resource limit")
    return parts


def desktop_key(number, root=ROOT):
    # Always use a trusted checkout of the corresponding release for offline checks.
    requested = version(number)
    policy = json.loads((root/"packaging/desktop-trust.json").read_text())
    if policy is not None and requested > version(policy["bridge"]):
        return base64.b64decode(policy["public_der"], validate=True)
    return (root/"packaging/release-public.der").read_bytes()


def label(pr):
    names = [item["name"] for item in pr["labels"] if item["name"].casefold().startswith("release:")]
    if not names:
        return None
    if len(names) != 1 or names[0] not in BUMP:
        raise ValueError("Use exactly one of " + ", ".join(BUMP))
    return names[0]


def bump(previous, kind):
    values = list(version(previous))
    i = BUMP.index(kind)
    values[i] += 1
    result = ".".join(map(str, values[:i+1] + [0]*(2-i)))
    version(result)
    return result


def api(path, method="GET", **fields):
    command = ["gh", "api", "repos/afj176/locker/" + path]
    if method != "GET":
        command += ["--method", method]
    for key, value in fields.items():
        command += ["-f", f"{key}={value}"]
    reply = subprocess.check_output(command)
    return json.loads(reply) if reply.strip() else None


def plan(sha):
    if os.environ["GITHUB_EVENT_NAME"] == "workflow_dispatch":
        # Manual runs never output a previous release, so they cannot publish.
        current = tomllib.loads((ROOT/"Cargo.toml").read_text())["workspace"]["package"]["version"]
        if os.environ.get("GH_TOKEN"):
            tag = api("releases/latest")["tag_name"]
            if not tag.startswith("v") or version(tag[1:]) < version(current):
                raise ValueError("Latest release does not match the release line")
            current = tag[1:]
        if os.environ.get("REHEARSAL") == "signed":
            policy = json.loads((ROOT/"packaging/desktop-trust.json").read_text())
            if not policy:
                raise ValueError("Review the Desktop cloud pin before a signed rehearsal")
            current = max(current, policy["bridge"], key=version)
        with open(os.environ["GITHUB_OUTPUT"], "a") as out:
            print("version=" + bump(current, "release:patch"), file=out)
        return
    if os.environ["GITHUB_EVENT_NAME"] != "push":
        raise ValueError("Expected push or workflow_dispatch")
    prs = [pr for pr in api(f"commits/{sha}/pulls")
           if pr["merged_at"] and pr["base"]["ref"] == "main"
           and pr["base"]["repo"]["full_name"] == "afj176/locker"
           and pr["merge_commit_sha"] == sha]
    if not prs:
        return
    if len(prs) != 1:
        raise ValueError("Ambiguous merge")
    kind = label(prs[0])
    if not kind:
        return
    tag = api("releases/latest")["tag_name"]
    if not tag.startswith("v"):
        raise ValueError("Expected a vX.Y.Z release")
    new = bump(tag[1:], kind)
    # A replay of the same main commit must not release twice.
    if api(f"compare/{tag}...{sha}")["ahead_by"] == 0:
        raise ValueError("Merge already released")
    print(f"PR #{prs[0]['number']} requests {kind} from {tag} to v{new}")
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print(f"version={new}\nprevious={tag}", file=out)


def stamp(new, root=ROOT):
    old = tomllib.loads((root/"Cargo.toml").read_text())["workspace"]["package"]["version"]
    if version(new) <= version(old):
        raise ValueError("Refusing to reuse or lower source version")
    replacements = {}

    def replace(file, prefix, suffix='"'):
        path = root/file
        text = replacements.get(path, path.read_text(encoding="utf-8"))
        pattern = prefix + old + suffix
        if text.count(pattern) != 1:
            raise ValueError(f"Version mismatch in {file} at {prefix}")
        replacements[path] = text.replace(pattern, prefix + new + suffix)

    for file in ("Cargo.toml", "desktop/Cargo.toml"):
        replace(file, '\nversion = "')
    for name in ("locker", "locker-core", "locker-fleet", "locker-images", "locker-runtime", "locker-desktop"):
        lock = "desktop/Cargo.lock" if name == "locker-desktop" else "Cargo.lock"
        replace(lock, f'name = "{name}"\nversion = "')
    # The phone apps build the shared crates from this workspace under their own lockfile.
    if (root/"mobile/Cargo.lock").exists():
        for name in ("locker-core", "locker-fleet"):
            replace("mobile/Cargo.lock", f'name = "{name}"\nversion = "')
    replace("website/src/ui.mjs", "export const desktopVersion = '", "'")
    # Keep historical release notes, IP examples and standalone CLI versions intact.
    for path in [root/"README.md", *(root/"docs").glob("*.md")]:
        text = path.read_text(encoding="utf-8")
        updated = re.sub(r'(Download (?:Locker )?Desktop |\[(?:Locker )?Desktop |'
                         r'/download/v|\\download\\v|locker-node-|desktop-key |= "locker |The v(?=\d+\.\d+\.\d+ Desktop release))'
                         + re.escape(old) + r'(?![\d.])', lambda m: m[1] + new, text)
        if updated != text:
            replacements[path] = updated
    link = f"https://github.com/afj176/locker/releases/download/v{new}/locker-desktop-"
    if replacements.get(root/"README.md", "").count(link) != 5:
        raise ValueError("Missing or stale release links in README.md")
    for path, text in replacements.items():
        path.write_text(text, encoding="utf-8", newline="\n")
    # The release commit takes exactly this list, so it cannot leave a stamped file behind.
    return sorted(path.relative_to(root).as_posix() for path in replacements)


def returned(pull):
    """The version a pull request from this repository's release-sync branch brings to main."""
    match = re.fullmatch(r"release-sync/v(.+)", pull["head"]["ref"])
    repo = pull["head"]["repo"]
    if not match or not repo or repo["full_name"] != "afj176/locker" or pull["base"]["ref"] != "main":
        return None
    try:
        return version(match[1])
    except ValueError:
        return None


def sync(number):
    """Open the pull request that brings a published release's version back to main.

    A release stamps a copy of main and pushes that commit to release-sync/vX.Y.Z.
    Until it is merged, main and the README on GitHub stay on an older version.
    Safe to run again: it opens nothing twice.
    """
    tag = "v" + number
    branch = "release-sync/" + tag
    # A publish that stopped before going public, or a rerun after a later release.
    if api("releases/latest")["tag_name"] != tag:
        print(f"{tag} is not the latest release, so there is nothing to bring to main")
        return
    known = [pull for pull in api(f"pulls?state=all&base=main&head=afj176:{branch}")
             if returned(pull) == version(number)]
    pull = next((item for item in known if item["state"] == "open"), None)
    if known and not pull:
        print(f"{known[0]['html_url']} was already merged or closed. Leaving it to that decision.")
        return
    compare = f"https://github.com/afj176/locker/compare/main...{branch}?expand=1"
    if not pull:
        run = "{}/{}/actions/runs/{}".format(*(os.environ.get(name, "") for name in (
            "GITHUB_SERVER_URL", "GITHUB_REPOSITORY", "GITHUB_RUN_ID")))
        body = "\n".join([
            f"Locker Desktop {number} is published. This brings its version back to `main`: the one "
            "commit the release made, which changes only version numbers (the Cargo manifests and "
            "lockfiles, the website's `desktopVersion`), the download links in the README, and the "
            "version and package digests in the website's install commands.",
            "",
            "Until it is merged, the README on GitHub offers the installers of an older release.",
            "",
            "- Leave it without a `release:` label. Merging it then releases nothing.",
            "- The release started the `check` job on this branch. If GitHub also shows workflows "
            "waiting for approval, approve them: checks on a pull request opened by a workflow wait "
            "for a person.",
            "- If `main` has moved since the release, update the branch before merging.",
            "",
            f"Opened by the release workflow: {run}",
        ])
        try:
            pull = api("pulls", "POST", base="main", head=branch, body=body,
                       title=f"Bring main to Locker Desktop {number}: version numbers and download links")
        except subprocess.CalledProcessError as error:
            if b"not permitted to create" not in (error.output or b""):
                raise
            raise ValueError(
                "GitHub Actions may not create pull requests in this repository. Its owner can allow it "
                "under Settings > Actions > General > Workflow permissions > Allow GitHub Actions to "
                "create and approve pull requests, then run this job again. "
                f"To open it by hand instead, without a release: label, use {compare}") from None
    print(f"{pull['html_url']} brings {number} to main")
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as out:
            print(f"[Pull request {pull['number']}]({pull['html_url']}) brings {number} back to `main`. "
                  "Merge it without a `release:` label.", file=out)
    # GitHub holds or skips the checks of a pull request opened with the workflow's own token.
    # A run started on the branch reports on the same commit and waits for nobody.
    try:
        api("actions/workflows/release-check.yml/dispatches", "POST", ref=branch)
    except subprocess.CalledProcessError:
        print(f"::warning::Could not start the check on {branch}. Approve the workflows waiting on "
              f"{pull['html_url']}, or close and reopen it, so the required check runs.")
    # An older release never merged changes the same lines and would only conflict now.
    for old in api("pulls?state=open&base=main&per_page=100"):
        earlier = returned(old)
        if earlier and earlier < version(number):
            api(f"issues/{old['number']}/comments", "POST",
                body=f"Locker Desktop {number} is out, and #{pull['number']} brings that version to "
                     "`main` instead. Closing this one. Its branch and tag are untouched.")
            api(f"pulls/{old['number']}", "PATCH", state="closed")
            print(f"Closed {old['html_url']}, replaced by #{pull['number']}")


UNIX = ("linux-x86_64", "linux-aarch64", "macos-aarch64", "macos-x86_64")


def installers(new, envelope, root=ROOT):
    """Point the install commands on the website at the Desktop packages of one release.

    `envelope` is that release's signed Desktop manifest. The caller has verified its
    signature and the files it lists. The scripts keep their text: only the version and
    the digest of each package change. Returns the files it wrote, for the release commit.
    """
    version(new)
    manifest = json.loads(base64.b64decode(json.loads(Path(envelope).read_text())["payload"], validate=True))
    if manifest.get("product") != "locker-desktop-v1" or manifest.get("version") != new:
        raise ValueError("Expected the Desktop manifest of the release being published")

    def digest(name):
        value = manifest["files"][name]["sha256"]
        if not re.fullmatch(r"[0-9a-f]{64}", value) or value == "0"*64:
            raise ValueError("Invalid digest for " + name)
        return value

    rules = {
        "website/src/install.sh": [(r"(\n    version=)[0-9.]+(\n)", new)] + [
            (rf"(\n            target={re.escape(target)}\n            expected=)[0-9a-f]{{64}}( ;;\n)",
             digest(f"locker-desktop-{target}.run")) for target in UNIX],
        "website/src/install.ps1": [
            (r"(\n    \$version = ')[0-9.]+('\n)", new),
            (r"(\n    \$expected = ')[0-9a-f]{64}('\n)", digest("locker-desktop-windows-x86_64.exe"))],
    }
    written = {}
    for file, edits in rules.items():
        text = (root/file).read_text(encoding="utf-8")
        for pattern, value in edits:
            text, count = re.subn(pattern, lambda found: found[1] + value + found[2], text)
            if count != 1:
                raise ValueError(f"Expected one place for {value} in {file}")
        written[root/file] = text
    for path, text in written.items():
        path.write_text(text, encoding="utf-8", newline="\n")
    return sorted(path.relative_to(root).as_posix() for path in written)


if __name__ == "__main__":
    if sys.argv[1] == "check":
        print(label(json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())["pull_request"])
              or "No release requested")
    elif sys.argv[1] == "plan":
        plan(os.environ["GITHUB_SHA"])
    elif sys.argv[1] == "desktop-key":
        sys.stdout.buffer.write(desktop_key(sys.argv[2]))
    elif sys.argv[1] == "stamp":
        print("\n".join(stamp(sys.argv[2])))
    elif sys.argv[1] == "installers":
        print(*installers(sys.argv[2], sys.argv[3]), sep="\n")
    elif sys.argv[1] == "sync":
        sync(sys.argv[2])
    else:
        raise SystemExit("Expected check, plan, desktop-key VERSION, stamp VERSION, "
                         "installers VERSION MANIFEST or sync VERSION")
