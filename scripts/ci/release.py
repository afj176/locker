"""Plan a merged PR release and stamp an isolated checkout. No Git writes."""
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


def api(path):
    return json.loads(subprocess.check_output(["gh", "api", "repos/afj176/locker/" + path]))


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
        stamp(sys.argv[2])
    elif sys.argv[1] == "installers":
        print(*installers(sys.argv[2], sys.argv[3]), sep="\n")
    else:
        raise SystemExit("Expected check, plan, desktop-key VERSION, stamp VERSION or installers VERSION MANIFEST")
