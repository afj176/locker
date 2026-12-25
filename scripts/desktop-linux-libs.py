"""Create a link-only Debian 12 sysroot on Windows. Never execute package code."""
import concurrent.futures
import hashlib
import lzma
from pathlib import Path
import re
import tarfile
import urllib.request
import time
import io

BASE = 'https://deb.debian.org/debian/'
OUT = Path(__file__).resolve().parents[1] / 'target' / 'desktop-libs'
OUT.mkdir(parents=True, exist_ok=True)
NAMES = """libgtk-3-0 libgdk-pixbuf-2.0-0 libglib2.0-0 libatk1.0-0
libpango-1.0-0 libpangocairo-1.0-0 libcairo2 libcairo-gobject2
libwebkit2gtk-4.1-0 libjavascriptcoregtk-4.1-0 libsoup-3.0-0 libdbus-1-3
libx11-6 libxrandr2 libwayland-client0 libxkbcommon0 libxdo3
libc6 libc6-dev libgcc-s1 libgcc-12-dev libdbus-1-dev libgtk-3-dev
libglib2.0-dev libatk1.0-dev libpango1.0-dev libgdk-pixbuf-2.0-dev
libjavascriptcoregtk-4.1-dev libwebkit2gtk-4.1-dev libsoup-3.0-dev
libcairo2-dev libwayland-dev libx11-dev libxrandr-dev libxkbcommon-dev""".split()


def fetch(url, expected=None):
    cache = OUT / (expected or 'InRelease')
    if expected and cache.is_file() and hashlib.sha256(cache.read_bytes()).hexdigest() == expected:
        return cache.read_bytes()
    for attempt in range(4):
        try:
            with urllib.request.urlopen(BASE + url, timeout=80) as response:
                blob = response.read()
            if expected and hashlib.sha256(blob).hexdigest() != expected:
                raise ValueError('SHA256 mismatch for ' + url)
            cache.write_bytes(blob)
            return blob
        except OSError:
            if attempt == 3:
                raise
            time.sleep(2)


def extract(item):
    dest, filename, checksum = item
    data = fetch(filename, checksum)
    if data[:8] != b'!<arch>\n':
        raise ValueError(filename)
    pos = 8
    while pos + 60 < len(data):
        size = int(data[pos+48:pos+58])
        if data[pos:pos+9] == b'data.tar.':
            with tarfile.open(fileobj=io.BytesIO(data[pos+60:pos+60+size]), mode='r:*') as archive:
                for entry in archive:
                    lib = Path(entry.name).name
                    if entry.isfile() and lib.endswith('.pc'):
                        (dest / lib).write_bytes(archive.extractfile(entry).read())
                    if entry.isfile() and re.fullmatch(r'lib[A-Za-z0-9_.-]+\.so\.[0-9.]+',lib):
                        (dest / (lib.split('.so.')[0] + '.so')).write_bytes(archive.extractfile(entry).read())
                    if entry.isfile() and lib in ('Scrt1.o','crti.o','crtn.o','crtbeginS.o','crtendS.o',
                                                  'libc_nonshared.a','libpthread.a','libdl.a','librt.a','libutil.a'):
                        (dest / lib).write_bytes(archive.extractfile(entry).read())
            return
        pos += 60 + size + size % 2
    raise ValueError(filename)


def packages(arch, release):
    dest = OUT / arch
    dest.mkdir(exist_ok=True)
    name = 'main/binary-' + arch + '/Packages.xz'
    digest = re.search(r'^ ([a-f0-9]{64})\s+\d+ '+re.escape(name)+r'$', release, re.M)[1]
    index = lzma.decompress(fetch('dists/bookworm/' + name, digest)).decode()
    packages = []
    for record in index.split('\n\n'):
        if record.split('\n',1)[0][9:] in NAMES:
            values = dict(line.split(': ',1) for line in record.splitlines() if ': ' in line and not line.startswith(' '))
            packages.append((dest, values['Filename'], values['SHA256']))
    if len(packages) != len(NAMES):
        raise ValueError('Incomplete sysroot for ' + arch)
    with concurrent.futures.ThreadPoolExecutor(5) as pool:
        list(pool.map(extract, packages))
    print(arch, len(list(dest.glob('*.so'))), 'link libraries')


if __name__ == '__main__':
    manifest = fetch('dists/bookworm/InRelease').decode()
    for cpu in ['amd64', 'arm64']:
        packages(cpu, manifest)
