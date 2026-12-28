"""Linux packages of this checkout, for a pull request, on this machine's CPU.

The locker command, its project and image tools and the runtime are built
here. The desktop app, the guest files, the icon and the notices come from a
published release, pinned by the digest GitHub lists for the file: a release
links the app on Windows against Debian 12's libraries, and it is that app the
packages have to find libraries for. Needs musl-tools and the musl Rust target.
"""
from io import BytesIO
from pathlib import Path
import hashlib
import os
import platform
import subprocess
import sys
import tarfile
import tomllib
import urllib.request

repo = Path(__file__).resolve().parents[2]
PUBLISHED = '0.2.22'
DIGESTS = {
    'x86_64': '977e1f1528bb83f01c030ec8b90f0e17a8d5d3604936bd9d680e3d8b3db3bbfe',
    'aarch64': '50f2da208eed362ee7e3247f0362ee2f10ba0322dc2ef4057d9ef6995c802ecf',
}
# Each program of the bundle, and the file a build here makes for it.
BUILT = {'locker': 'locker', 'locker-project': 'locker-project', 'locker-images': 'locker-images',
         'locker-runtime-v1': 'locker-runtime'}
MARK = b'\n__LOCKER_PAYLOAD__\n'


def assemble(version, bundle, built):
    """The published bundle with this checkout's programs and version in it."""
    header, archive = bundle.split(MARK, 1)
    digest = hashlib.sha256(archive).hexdigest().encode()
    old = f"version='{PUBLISHED}'".encode()
    if header.count(digest) != 1 or header.count(old) != 1:
        raise ValueError('unexpected installer header')
    payload, left = BytesIO(), dict(BUILT)
    with tarfile.open(fileobj=BytesIO(archive), mode='r:gz') as original, \
         tarfile.open(fileobj=payload, mode='w:gz', format=tarfile.GNU_FORMAT) as out:
        for item in original:
            file = left.pop(item.name.removeprefix('./'), None)
            if file:
                data = (built/file).read_bytes()
                item.size = len(data)
                out.addfile(item, BytesIO(data))
            else:
                out.addfile(item, original.extractfile(item) if item.isfile() else None)
    if left:
        raise ValueError('the published bundle has no '+', '.join(left))
    header = header.replace(old, f"version='{version}'".encode())
    return header.replace(digest, hashlib.sha256(payload.getbuffer()).hexdigest().encode())+MARK+payload.getvalue()


def main():
    cpu = platform.machine()
    name = f'locker-desktop-linux-{cpu}.run'
    version = tomllib.loads((repo/'Cargo.toml').read_text())['workspace']['package']['version']
    target = f'{cpu}-unknown-linux-musl'
    # Static programs, as releases are. Without debug data the packages stay small.
    subprocess.run(['cargo', 'build', '--locked', '--target', target, '-p', 'locker', '-p', 'locker-runtime',
                    '-p', 'locker-images'], cwd=repo, check=True, env={**os.environ, 'CARGO_PROFILE_DEV_DEBUG': '0'})
    address = f'https://github.com/afj176/locker/releases/download/v{PUBLISHED}/{name}'
    with urllib.request.urlopen(address, timeout=120) as response:
        bundle = response.read()
    if hashlib.sha256(bundle).hexdigest() != DIGESTS[cpu]:
        raise ValueError('the published bundle is not the pinned one')
    dist = repo/'target/desktop-dist'
    dist.mkdir(parents=True, exist_ok=True)
    (dist/name).write_bytes(assemble(version, bundle, repo/'target'/target/'debug'))
    for script in ('linux-packages.py', 'check-linux-packages.py'):
        subprocess.run([sys.executable, repo/'scripts'/script, version, cpu], check=True)


if __name__ == '__main__':
    main()
