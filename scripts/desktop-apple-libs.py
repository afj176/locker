"""Link-only TextAPI declarations for the frameworks used by the locked Rust GUI.
No framework implementations ship in the bundle. Native builds use Xcode's SDK.
"""
from pathlib import Path
from collections import defaultdict

repo = Path(__file__).resolve().parents[1]
root = repo / "target/tools/desktop-apple"
symbols = defaultdict(set)
for line in (repo / "packaging/desktop/apple-imports.txt").read_text().splitlines():
    name, symbol = line.split()
    symbols[name].add(symbol)
# Loaded by name through the Objective-C runtime.
for name in ("CoreVideo", "UniformTypeIdentifiers", "WebKit"):
    symbols[name] = set()
for key, names in symbols.items():
    if key == "objc":
        path = "/usr/lib/libobjc.A.dylib"
        file = root / "libobjc.tbd"
    else:
        path = f"/System/Library/Frameworks/{key}.framework/{key}"
        file = root / f"{key}.framework/{key}.tbd"
    file.parent.mkdir(parents=True, exist_ok=True)
    text = f"""--- !tapi-tbd
tbd-version: 4
targets: [ x86_64-macos, arm64-macos ]
install-name: '{path}'
"""
    if names:
        text += "exports:\n  - targets: [ x86_64-macos, arm64-macos ]\n    symbols: [ "
        text += ", ".join(repr(x) for x in sorted(names)) + " ]\n"
    file.write_text(text + "...\n", encoding="utf-8", newline="\n")
