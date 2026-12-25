"""Build the Desktop variants from the corresponding headless payloads."""
from pathlib import Path
from io import BytesIO
import hashlib
import plistlib
import struct
import tarfile
import sys
import re

repo = Path(__file__).resolve().parents[1]
work = repo/'target/package'
dist = repo/'target/desktop-dist'
dist.mkdir(exist_ok=True)
version = sys.argv[1]
if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+',version):
    raise ValueError('expected a stable release version')
assets = repo/'desktop/ui/assets'
png = (assets/'peek.png').read_bytes()
licenses = (dist.parent/'desktop-licenses.txt').read_bytes()


def add(out, path, blob, mode=0o644):
    info = tarfile.TarInfo('./'+path)
    info.size = len(blob)
    info.mode = mode
    out.addfile(info, BytesIO(blob))


def app_files(gui):
    root = 'Locker Desktop.app/Contents/'
    meta = {
        'CFBundleExecutable': 'locker-desktop',
        'CFBundleIdentifier': 'wiki.locker.desktop',
        'CFBundleName': 'Locker Desktop',
        'CFBundleDisplayName': 'Locker Desktop',
        'CFBundlePackageType': 'APPL',
        'CFBundleShortVersionString': version,
        'CFBundleVersion': version,
        'CFBundleIconFile': 'Locker.icns',
        'LSMinimumSystemVersion': '12.0',
        'NSHighResolutionCapable': True,
    }
    icon = struct.pack('>4sI4sI',b'icns',len(png)+16,b'ic07',len(png)+8)+png
    return {root+'MacOS/locker-desktop':gui,
            root+'Info.plist':plistlib.dumps(meta),
            root+'Resources/Locker.icns':icon,
            root+'Resources/Licenses.txt':licenses}


def build(os_name, cpu, target):
    cli_setup = (repo/'target/dist'/f'locker-{os_name}-{cpu}.run').read_bytes()
    header, archive = cli_setup.split(b'\n__LOCKER_PAYLOAD__\n',1)
    digest = hashlib.sha256(archive).hexdigest().encode()
    if digest not in header or f"version='{version}'".encode() not in header:
        raise ValueError('unverified or mismatched CLI bundle')
    gui = (repo/'desktop/target'/f'{cpu}-{target}/release/locker-desktop').read_bytes()
    extras = app_files(gui) if os_name=='macos' else {
        'locker-desktop':gui, 'peek.png':png, 'desktop-licenses.txt':licenses}
    signed_cli = None
    if os_name == 'macos' and len(sys.argv) > 2:
        # Optional previously notarized application. Preserve its sealed contents exactly.
        signed = Path(sys.argv[2])/cpu/'Locker Desktop.app'
        signed_cli = (signed.parent/'locker').read_bytes()
        for seal in ('Contents/_CodeSignature/CodeResources', 'Contents/CodeResources'):
            if not (signed/seal).is_file():
                raise ValueError('missing Mac app resource seal or stapled ticket')
        for path, data in extras.items():
            if path.endswith('/MacOS/locker-desktop'):
                continue
            if (signed.parent/path).read_bytes() != data:
                raise ValueError('unexpected app resource or version in signed bundle')
        extras = {p.relative_to(signed.parent).as_posix():p.read_bytes() for p in signed.rglob('*') if p.is_file()}
    payload = BytesIO()
    with tarfile.open(fileobj=BytesIO(archive),mode='r:gz') as original, \
         tarfile.open(fileobj=payload,mode='w:gz',format=tarfile.GNU_FORMAT) as out:
        for item in original:
            if signed_cli is not None and item.name == './locker':
                add(out, 'locker', signed_cli, 0o755)
                signed_cli = None
                continue
            out.addfile(item,original.extractfile(item) if item.isfile() else None)
        if signed_cli is not None:
            raise ValueError('missing Mac CLI entry in original package')
        for path, blob in extras.items():
            add(out,path,blob,0o755 if path.endswith('locker-desktop') else 0o644)
    if b'desktop=0\n' not in header:
        raise ValueError('rebuild the CLI installers from the updated installer template')
    header = header.replace(b'desktop=0\n',b'desktop=1\n',1)
    header = header.replace(digest, hashlib.sha256(payload.getbuffer()).hexdigest().encode())
    path = dist/f'locker-desktop-{os_name}-{cpu}.run'
    path.write_bytes(header+b'\n__LOCKER_PAYLOAD__\n'+payload.getvalue())


for cpu in ('x86_64','aarch64'):
    build('linux',cpu,'unknown-linux-gnu')
    build('macos',cpu,'apple-darwin')
