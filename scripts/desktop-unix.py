"""Build the Desktop variants from the corresponding headless payloads."""
from pathlib import Path
from io import BytesIO
import hashlib
import plistlib
import shutil
import struct
import tarfile
import sys
import re

repo = Path(__file__).resolve().parents[1]
dist = repo/'target/desktop-dist'
version = sys.argv[1]
if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+',version):
    raise ValueError('expected a stable release version')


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


def bundle(source, destination, extras, repack=False):
    header, archive = source.read_bytes().split(b'\n__LOCKER_PAYLOAD__\n',1)
    digest = hashlib.sha256(archive).hexdigest().encode()
    if digest not in header or f"version='{version}'".encode() not in header:
        raise ValueError('unverified or mismatched input bundle')
    if not repack:
        if b'desktop=0\n' not in header:
            raise ValueError('rebuild the CLI installers from the updated installer template')
        header = header.replace(b'desktop=0\n',b'desktop=1\n',1)
    payload = BytesIO()
    with tarfile.open(fileobj=BytesIO(archive),mode='r:gz') as original, \
         tarfile.open(fileobj=payload,mode='w:gz',format=tarfile.GNU_FORMAT) as out:
        for item in original:
            if repack and item.name.removeprefix('./') in extras:
                continue
            out.addfile(item,original.extractfile(item) if item.isfile() else None)
        for path, blob in extras.items():
            executable = path == 'locker' or path.endswith('locker-desktop')
            add(out,path,blob,0o755 if executable else 0o644)
    header = header.replace(digest, hashlib.sha256(payload.getbuffer()).hexdigest().encode())
    destination.write_bytes(header+b'\n__LOCKER_PAYLOAD__\n'+payload.getvalue())


def repack_mac(source, signed):
    # Preserve the signed bytes and both resource seals in the updater and Finder installer.
    for cpu in ('x86_64','aarch64'):
        name = f'locker-desktop-macos-{cpu}.run'
        root = signed/cpu
        app = root/'Locker Desktop.app'
        extras = {p.relative_to(root).as_posix():p.read_bytes() for p in app.rglob('*') if p.is_file()}
        extras['locker'] = (root/'locker').read_bytes()
        for seal in ('Contents/_CodeSignature/CodeResources', 'Contents/CodeResources'):
            if not (app/seal).is_file():
                raise ValueError('missing Mac app resource seal or stapled ticket')
        bundle(source/name, signed/name, extras, repack=True)


if sys.argv[2:3] == ['--repack-mac']:
    repack_mac(Path(sys.argv[3]), Path(sys.argv[4]))
else:
    dist.mkdir(exist_ok=True)
    png = (repo/'desktop/ui/assets/peek.png').read_bytes()
    licenses = (dist.parent/'desktop-licenses.txt').read_bytes()
    for cpu in ('x86_64','aarch64'):
        for system, target in [('linux','unknown-linux-gnu'), ('macos','apple-darwin')]:
            gui = (repo/'desktop/target'/f'{cpu}-{target}/release/locker-desktop').read_bytes()
            destination = dist/f'locker-desktop-{system}-{cpu}.run'
            if system == 'macos' and len(sys.argv) > 2:
                # The Apple job built both files together. Never recompress the updater here.
                signed = Path(sys.argv[2])/destination.name
                with tarfile.open(fileobj=BytesIO(signed.read_bytes().split(b'\n__LOCKER_PAYLOAD__\n',1)[1])) as archive:
                    for path, data in app_files(gui).items():
                        if not path.endswith('/MacOS/locker-desktop') and archive.extractfile('./'+path).read() != data:
                            raise ValueError('unexpected app resource or version in signed bundle')
                for file in (signed, signed.with_suffix('.pkg')):
                    shutil.copyfile(file, dist/file.name)
                continue
            extras = app_files(gui) if system == 'macos' else {
                'locker-desktop':gui, 'peek.png':png, 'desktop-licenses.txt':licenses}
            bundle(repo/'target/dist'/f'locker-{system}-{cpu}.run', destination, extras)
