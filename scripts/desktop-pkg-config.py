"""Target-only link flags for GTK Rust bindings using the Bookworm runtime libraries."""
import sys
import os
import re
from pathlib import Path

args = sys.argv[1:]
root = Path(os.environ["LOCKER_LINUX_LIBS"])
names = {p.name[3:-3].lower(): p.name[3:-3] for p in root.glob("lib*.so")}
names.update({"gtk+-3.0":"gtk-3", "gdk-3.0":"gdk-3","gdk-x11-3.0":"gdk-3","gdk-pixbuf-2.0":"gdk_pixbuf-2.0",
              "gdk-wayland-3.0":"gdk-3","atk":"atk-1.0", "pango":"pango-1.0",
              "pangocairo":"pangocairo-1.0","libsoup-3.0":"soup-3.0"})
key = next((s.lower() for s in args if s.lower() in names), None)
if key is None:
    sys.exit('Unsupported cross dependency ' + repr(args))
metadata = (root / (key + '.pc')).read_text()
version = re.search(r'^Version:\s*([0-9.]+)', metadata, re.M)[1]
for arg in args:
    match = re.fullmatch(r'\S+ >= ([0-9.]+)',arg)
    if match and tuple(map(int,version.split('.'))) < tuple(map(int,match[1].split('.'))):
        sys.exit('Library too old for '+arg)
if '--variable=targets' in args:
    print(re.search(r'^targets=(.*)',metadata,re.M)[1])
elif '--modversion' in args:
    print(version)
elif '--libs' in args:
    print('-L' + root.as_posix().replace(' ', '\\ ') + ' -l' + names[key])
