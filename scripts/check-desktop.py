"""Fail closed on a wrong CPU, missing guest or unexpected app bundle layout."""
from pathlib import Path
from io import BytesIO
import hashlib
import importlib.util
import plistlib
import struct
import sys
import tarfile

spec = importlib.util.spec_from_file_location('base', Path(__file__).with_name('check-packages.py'))
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)
import mac_header
require, member = base.require, base.member
root = base.ROOT
desktop = root/'target/desktop-dist'
version = sys.argv[1]


def check_ui(blob):
    # Rust includes each UI file byte-for-byte. Reject a stale embed even
    # when its version string matches the checkout.
    ui = root / 'desktop/ui'
    for path in [*ui.iterdir(), *(ui/'assets').iterdir()]:
        if path.suffix in {'.js', '.html', '.css', '.svg', '.webp', '.woff2'} or path.name == 'peek.png':
            require(path.read_bytes() in blob, 'wrong embedded UI asset: ' + path.name)


def check_header(blob, name):
    # Signing adds to the header. Without room, it overwrites the code after it.
    found = mac_header.problem(blob, False)
    require(not found, f'Mac {name}: {found}')


def check_gui(blob, arch, mac):
    check_ui(blob)
    require(version.encode('ascii') in blob, 'wrong Desktop version')
    if mac:
        require(struct.unpack_from('<II',blob)==(0xfeedfacf,base.CPUS[arch][1]),'wrong Mac CPU')
        offset, needs, signature = 32, [], False
        for _ in range(struct.unpack_from('<I',blob,16)[0]):
            cmd,size = struct.unpack_from('<II',blob,offset)
            if cmd==12:
                lib = blob[offset+24:offset+size].rstrip(b'\0')
                require(lib.startswith((b'/usr/lib/',b'/System/Library/Frameworks/')),'unexpected dylib')
                needs.append(lib.split(b'/')[-1])
            signature |= cmd==29
            offset+=size
        require(signature or arch=='x86_64','missing arm64 signature')
        check_header(blob, 'Desktop')
        require({b'WebKit',b'AppKit',b'Foundation',b'libobjc.A.dylib'}.issubset(needs),'Mac frameworks')
    else:
        require(blob[:6]==b'\x7fELF\x02\x01' and struct.unpack_from('<H',blob,18)[0]==base.CPUS[arch][0], 'wrong Linux CPU')
        loader = b'/lib64/ld-linux-x86-64.so.2\0' if arch=='x86_64' else b'/lib/ld-linux-aarch64.so.1\0'
        for lib in (loader,b'libwebkit2gtk-4.1.so.0\0',b'libgtk-3.so.0\0',b'libc.so.6\0'):
            require(lib in blob, 'missing '+repr(lib))


if sys.argv[2:] == ['--targets']:
    target = root / 'desktop/target'
    win = (target / 'release/locker-desktop.exe').read_bytes()
    require(win[:2] == b'MZ', 'expected Windows executable')
    off = struct.unpack_from('<I', win, 60)[0]
    require(win[off:off+6] == b'PE\0\0\x64\x86', 'wrong Windows CPU')
    require(version.encode('ascii') in win, 'wrong Windows version')
    check_ui(win)
    print('windows x86_64 OK')
    for arch in base.CPUS:
        for system in ['apple-darwin', 'unknown-linux-gnu']:
            name = arch + '-' + system
            check_gui((target / name / 'release/locker-desktop').read_bytes(), arch, system == 'apple-darwin')
            print(name, 'OK')
    raise SystemExit(0)

require(sys.argv[2:] in ([], ['--windows-only']), 'unknown package check mode')
for arch in (base.CPUS if not sys.argv[2:] else []):
    for os in ['linux','macos']:
        path = desktop/f'locker-desktop-{os}-{arch}.run'
        raw = path.read_bytes()
        require(b'\ndesktop=1\n' in raw[:1024] and f"version='{version}'".encode() in raw[:4096],'installer header')
        payload = base.payload(raw)
        if os=='linux':
            base.check_linux(payload,arch)
            node = (root/'target/package'/arch/'linux.tgz').read_bytes()
            require(node == base.payload((base.DIST/f'locker-linux-{arch}.run').read_bytes()),'node archive mismatch')
            with tarfile.open(fileobj=BytesIO(node),mode='r:gz') as headless, \
                 tarfile.open(fileobj=BytesIO(payload),mode='r:gz') as bundled:
                for binary in ('locker','locker-project','locker-images','locker-runtime-v1'):
                    require(member(headless,binary)==member(bundled,binary),'node binary differs from Desktop: '+binary)
        with tarfile.open(fileobj=BytesIO(payload),mode='r:gz') as archive:
            entry = 'locker-desktop' if os=='linux' else 'Locker Desktop.app/Contents/MacOS/locker-desktop'
            require(archive.getmember('./'+entry).mode & 0o111, 'nonexecutable app')
            license_path = 'desktop-licenses.txt' if os=='linux' else 'Locker Desktop.app/Contents/Resources/Licenses.txt'
            require(member(archive,license_path)==(root/'target/desktop-licenses.txt').read_bytes(), 'wrong notices')
            require(version.encode('ascii') in member(archive,'locker'), 'wrong CLI version')
            check_gui(member(archive,entry), arch, os=='macos')
            if os=='macos':
                prefix='Locker Desktop.app/Contents/'
                require(struct.unpack_from('<II',member(archive,'locker')) == (0xfeedfacf,base.CPUS[arch][1]), 'wrong Mac CLI CPU')
                check_header(member(archive,'locker'), 'CLI')
                for executable in ('locker', entry):
                    require(archive.getmember('./'+executable).mode & 0o111 == 0o111, 'missing Mac execute bits')
                info=plistlib.loads(member(archive,prefix+'Info.plist'))
                require(info['CFBundleVersion']==version and info['CFBundleExecutable']=='locker-desktop','bundle info')
                require(member(archive,prefix+'Resources/Locker.icns').startswith(b'icns'),'missing icon')
                require(member(archive,'linux.tgz')==base.payload((base.DIST/f'locker-linux-{arch}.run').read_bytes()),'guest mismatch')
            else:
                require(member(archive,'peek.png')[:4]==b'\x89PNG','menu icon')
        print(path.name,'OK')
if not sys.argv[2:]:
    # The Debian and RPM packages, each against the Linux bundle checked above.
    spec = importlib.util.spec_from_file_location('linux', Path(__file__).with_name('check-linux-packages.py'))
    linux = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(linux)
    linux.main(version)
check_ui((root/'target/desktop-stage/locker-desktop.exe').read_bytes())
exe=(desktop/'locker-desktop-windows-x86_64.exe').read_bytes()
require(exe[:2]==b'MZ' and exe[struct.unpack_from('<I',exe,0x3c)[0]:][:6]==b'PE\0\0\x64\x86','setup architecture')
require(version.encode('utf-16-le') in exe, 'wrong setup version')
require(version.encode('ascii') in (root/'target/desktop-stage/locker-desktop.exe').read_bytes(), 'wrong GUI version')
for name in ['target/package/x86_64/windows.tgz','target/x86_64-pc-windows-msvc/release/locker.exe','target/desktop-stage/locker-desktop.exe','target/desktop-licenses.txt']:
    require((root/name).read_bytes() in exe,'missing '+name)
print('Windows Desktop, CLI and guest OK')
