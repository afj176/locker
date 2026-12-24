"""Record the precise Alpine sources and Rust license declarations for a release."""
import json
from pathlib import Path
import subprocess
import tarfile

root = Path(__file__).resolve().parents[1]
lines = [
    "# Third-party components",
    "",
    "The Linux helper bundle and Windows guest include Alpine components. "
    "These are the package versions in the release build and links to their "
    "source recipes, including source URLs, checksums and patches. The ARM build "
    "uses the corresponding aarch64 Alpine packages.",
    "",
    "| Component | Version | License | Alpine source recipe |",
    "|---|---|---|---|",
]
with tarfile.open(root / "target/package/x86_64/windows.tgz") as tar:
    content = tar.extractfile("./lib/apk/db/installed").read().decode()
for paragraph in content.split("\n\n"):
    fields = {k: v for k, _, v in (line.partition(":") for line in paragraph.splitlines())}
    if not fields.get("P"):
        continue
    package, origin, rev = fields["P"], fields["o"], fields["c"]
    repo = "community" if origin == "slirp4netns" else "main"
    url = f"https://gitlab.alpinelinux.org/alpine/aports/-/tree/{rev}/{repo}/{origin}"
    lines.append(f"| {package} | {fields['V']} | {fields['L']} | [{origin}]({url}) |")

lines.extend([
    "", "The Mac installer downloads [Lima](https://github.com/lima-vm/lima/tree/v2.3.2) "
    "and a [Debian cloud image](https://cloud.debian.org/images/cloud/trixie/) separately.",
    "", "## Rust dependencies", "",
    "The following table includes build and test dependencies. Refer to each archive "
    "for its license files, authors and copyright notices. [Cargo.lock](../Cargo.lock) "
    "pins the source checksums.",
    "", "| Component | Version | License |", "|---|---|---|",
])
packages = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--offline", "--format-version", "1"], cwd=root
))["packages"]
for item in packages:
    if item["source"]:
        name, v = item["name"], item["version"]
        url = f"https://crates.io/api/v1/crates/{name}/{v}/download"
        lines.append(f"| [{name}]({url}) | {v} | {item['license'] or 'See archive'} |")
(root / "docs/third-party.md").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
