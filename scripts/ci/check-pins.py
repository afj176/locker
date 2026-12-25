"""Check the exact public policy embedded in the actual executables before signing."""
import io
import json
from pathlib import Path
import tarfile

root = Path(__file__).resolve().parents[2]
policy = (root / "packaging/desktop-trust.json").read_bytes()
legacy = (root / "packaging/release-public.der").read_bytes()
if json.loads(policy) is None:
    raise SystemExit("Pin the public transition policy before signing the bridge or a cloud release")


def check(label, program):
    if not program or policy not in program or legacy not in program:
        raise ValueError("Missing release policy in " + label)


target = root / "target"
check("Windows", (target / "x86_64-pc-windows-msvc/release/locker.exe").read_bytes())
for cpu in ["aarch64", "x86_64"]:
    for system in ["linux", "macos"]:
        name = f"locker-desktop-{system}-{cpu}.run"
        blob = (target / "desktop-dist" / name).read_bytes().split(b"\n__LOCKER_PAYLOAD__\n", 1)[1]
        with tarfile.open(fileobj=io.BytesIO(blob), mode="r:gz") as tar:
            check(name, tar.extractfile("./locker").read())
    with tarfile.open(target / "package" / cpu / "linux.tgz", "r:gz") as tar:
        check("node " + cpu, tar.extractfile("./locker").read())
print("Matched legacy and transition pins in five operator CLIs and both node archives")
