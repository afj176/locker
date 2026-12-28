"""Build the Debian and RPM packages of Locker Desktop from the Linux bundles.

The release builder is Windows and has neither dpkg nor rpm, so both formats
are written here byte by byte. scripts/check-linux-packages.py reads them back
with its own parser, and CI installs them on the distributions.
"""
from io import BytesIO
from pathlib import Path
import hashlib
import lzma
import re
import struct
import sys
import tarfile

repo = Path(__file__).resolve().parents[1]
dist = repo/'target/desktop-dist'
assets = repo/'packaging/linux'
NAME = 'locker-desktop'
HOME = 'usr/lib/locker'
SITE = 'https://locker.wiki/'
SUMMARY = 'Run containers and Compose projects with Locker'
ABOUT = """Locker Desktop runs containers on this machine with Locker's own
lightweight runtime, from a locker.toml or a Docker Compose file. It shows
what will change before a project starts.

The package holds the desktop app, the locker command and the runtime. Your
package manager updates it: Locker's own updater is off in this copy."""
# For each CPU: Debian's name, RPM's name, the number RPM's lead holds for it
# and the name RPM gives it in a package's own "provides".
CPUS = {'x86_64': ('amd64', 'x86_64', 1, 'x86-64'), 'aarch64': ('arm64', 'aarch64', 19, 'aarch-64')}
# The Debian package that holds each library the app links. A library that is
# not named here stops the build: it needs a package before it can ship.
# t64 names are Debian 13 and Ubuntu 24.04. The plain ones came before.
GLIB = 'libglib2.0-0t64 | libglib2.0-0'
GTK = 'libgtk-3-0t64 | libgtk-3-0'
DEBIAN = {
    'libc.so.6': 'libc6', 'libgcc_s.so.1': 'libgcc-s1',
    'libgtk-3.so.0': GTK, 'libgdk-3.so.0': GTK,
    'libwebkit2gtk-4.1.so.0': 'libwebkit2gtk-4.1-0',
    'libjavascriptcoregtk-4.1.so.0': 'libjavascriptcoregtk-4.1-0',
    'libsoup-3.0.so.0': 'libsoup-3.0-0',
    'libglib-2.0.so.0': GLIB, 'libgobject-2.0.so.0': GLIB, 'libgio-2.0.so.0': GLIB,
    'libgdk_pixbuf-2.0.so.0': 'libgdk-pixbuf-2.0-0', 'libcairo.so.2': 'libcairo2',
    'libdbus-1.so.3': 'libdbus-1-3', 'libwayland-client.so.0': 'libwayland-client0',
}
# The file picker asks the desktop portal, and links open with xdg-open.
RECOMMENDS = ('xdg-desktop-portal', 'xdg-utils')


class Entry:
    """One path of the installed tree. No `data` and no `link` is a folder."""
    def __init__(self, path, mode=0o755, data=None, link=None, flags=0):
        self.path, self.mode, self.data, self.link, self.flags = path, mode, data, link, flags


def linked(blob):
    """The libraries an ELF program needs and the symbol versions it asks of each."""
    if blob[:6] != b'\x7fELF\x02\x01':
        raise ValueError('expected a 64-bit little-endian ELF program')
    start, = struct.unpack_from('<Q', blob, 0x28)
    size, count = struct.unpack_from('<HH', blob, 0x3A)
    sections = [struct.unpack_from('<IIQQQQIIQQ', blob, start+i*size) for i in range(count)]

    def text(table, offset):
        begin = sections[table][4]+offset
        return blob[begin:blob.index(b'\0', begin)].decode('ascii')
    libraries, versions = [], {}
    for _, kind, _, _, offset, length, link, info, _, _ in sections:
        if kind == 6:  # .dynamic
            for at in range(offset, offset+length, 16):
                tag, value = struct.unpack_from('<qQ', blob, at)
                if tag == 1:
                    libraries.append(text(link, value))
        if kind == 0x6ffffffe:  # .gnu.version_r
            at = offset
            for _ in range(info):
                _, entries, file, first, following = struct.unpack_from('<HHIII', blob, at)
                aux = at+first
                for _ in range(entries):
                    _, _, _, name, after = struct.unpack_from('<IHHII', blob, aux)
                    versions.setdefault(text(link, file), set()).add(text(link, name))
                    aux += after
                at += following
    if not libraries:
        raise ValueError('the desktop app names no libraries')
    return libraries, versions


def numbers(version):
    return tuple(int(part) for part in version.split('_')[1].split('.'))


def tree(cpu, kind, version):
    """The files a package installs, and the moment the bundle was built."""
    header, archive = (dist/f'{NAME}-linux-{cpu}.run').read_bytes().split(b'\n__LOCKER_PAYLOAD__\n', 1)
    if (hashlib.sha256(archive).hexdigest().encode() not in header
            or f"version='{version}'".encode() not in header or b'\ndesktop=1\n' not in header):
        raise ValueError('unverified or mismatched Desktop bundle for '+cpu)
    entries, loose, stamp = [Entry(HOME)], {}, 0
    with tarfile.open(fileobj=BytesIO(archive), mode='r:gz') as bundle:
        for item in bundle:
            name = item.name.removeprefix('./')
            if name in ('', '.'):
                continue
            if any(part in ('', '.', '..') for part in name.split('/')) or item.mode & 0o7000:
                raise ValueError('unexpected path or mode in the bundle: '+item.name)
            stamp = max(stamp, item.mtime)
            if item.isfile() and name in ('peek.png', 'desktop-licenses.txt'):
                loose[name] = bundle.extractfile(item).read()
            elif item.isfile():
                data = bundle.extractfile(item).read()
                entries.append(Entry(f'{HOME}/{name}', 0o755 if item.mode & 0o111 else 0o644, data))
            elif item.isdir():
                entries.append(Entry(f'{HOME}/{name}'))
            elif item.issym() and not item.linkname.startswith('/') and '..' not in item.linkname.split('/'):
                entries.append(Entry(f'{HOME}/{name}', 0o777, link=item.linkname))
            else:
                raise ValueError('unexpected entry in the bundle: '+item.name)
    icon = loose['peek.png']
    width, height = struct.unpack_from('>II', icon, 16)
    if icon[:8] != b'\x89PNG\r\n\x1a\n' or width != height or width not in (48, 64, 128, 256, 512):
        raise ValueError('the icon needs a size the icon theme has a folder for')
    notices = {'deb': f'usr/share/doc/{NAME}', 'rpm': f'usr/share/licenses/{NAME}'}[kind]
    licence = (repo/'LICENSE').read_bytes().replace(b'\r', b'')
    entries += [
        # Its presence turns Locker's own updater off. The word says who owns the files.
        Entry(f'{HOME}/packaged', 0o644, kind.encode()+b'\n'),
        Entry(f'{HOME}/apparmor.profile', 0o644, (assets/'apparmor.profile').read_bytes().replace(b'\r', b'')),
        Entry('usr/bin/locker', 0o777, link='../lib/locker/locker'),
        Entry(f'usr/bin/{NAME}', 0o777, link=f'../lib/locker/{NAME}'),
        Entry(f'usr/share/applications/{NAME}.desktop', 0o644,
              (assets/f'{NAME}.desktop').read_bytes().replace(b'\r', b'')),
        Entry(f'usr/share/icons/hicolor/{width}x{height}/apps/{NAME}.png', 0o644, icon),
        Entry(notices),
        Entry(f'{notices}/copyright' if kind == 'deb' else f'{notices}/LICENSE', 0o644, licence, flags=128),
        Entry(f'{notices}/third-party-licenses.txt', 0o644, loose['desktop-licenses.txt'], flags=128),
    ]
    paths = [entry.path for entry in entries]
    if len(set(paths)) != len(paths):
        raise ValueError('two entries for one path')
    for program in ('locker', NAME, 'locker-project', 'locker-images', 'locker-runtime-v1'):
        if not any(e.path == f'{HOME}/{program}' and e.mode == 0o755 and e.data for e in entries):
            raise ValueError('the bundle has no program named '+program)
    return sorted(entries, key=lambda entry: entry.path.encode()), stamp


def archive(entries, stamp):
    """An uncompressed tar of the tree, with every folder above each path."""
    out = BytesIO()
    with tarfile.open(fileobj=out, mode='w', format=tarfile.GNU_FORMAT) as tar:
        made = set()

        def add(path, kind, mode, data=b'', link=''):
            info = tarfile.TarInfo('./'+path if path else './')
            info.type, info.mode, info.size, info.linkname = kind, mode, len(data), link
            info.mtime, info.uname, info.gname = stamp, 'root', 'root'
            tar.addfile(info, BytesIO(data))

        def folder(path):
            if path in made:
                return
            if path:
                folder(path.rpartition('/')[0])
            made.add(path)
            add(path, tarfile.DIRTYPE, 0o755)
        for entry in entries:
            folder(entry.path.rpartition('/')[0])
            if entry.link is not None:
                add(entry.path, tarfile.SYMTYPE, 0o777, link=entry.link)
            elif entry.data is not None:
                add(entry.path, tarfile.REGTYPE, entry.mode, entry.data)
            else:
                folder(entry.path)
    return out.getvalue()


def squeeze(data):
    # CRC32 is the check every xz reader has, the small ones in installers included.
    return lzma.compress(data, format=lzma.FORMAT_XZ, check=lzma.CHECK_CRC32, preset=6)


def debian(cpu, version, entries, stamp, libraries, versions):
    floor = max((v for v in versions.get('libc.so.6', ()) if v.startswith('GLIBC_')), key=numbers)
    depends = []
    for library in libraries:
        package = DEBIAN[library]
        if library == 'libc.so.6':
            package += f" (>= {floor.split('_')[1]})"
        if package not in depends:
            depends.append(package)
    installed = sum(len(e.data or b'') for e in entries)
    about = '\n'.join(' '+(line or '.') for line in ABOUT.splitlines())
    control = f"""Package: {NAME}
Version: {version}
Architecture: {CPUS[cpu][0]}
Maintainer: Locker <https://github.com/afj176/locker/issues>
Installed-Size: {-(-installed//1024)}
Depends: {', '.join(depends)}
Recommends: {', '.join(RECOMMENDS)}
Section: devel
Priority: optional
Homepage: {SITE}
Description: {SUMMARY}
{about}
"""
    sums = ''.join(f'{hashlib.md5(e.data).hexdigest()}  {e.path}\n' for e in entries if e.data is not None)
    scripts = [Entry(name, 0o755, (assets/name).read_bytes().replace(b'\r', b'')) for name in ('postinst', 'prerm')]
    members = [
        ('debian-binary', b'2.0\n'),
        ('control.tar.xz', squeeze(archive(
            [Entry('control', 0o644, control.encode()), Entry('md5sums', 0o644, sums.encode()), *scripts], stamp))),
        ('data.tar.xz', squeeze(archive(entries, stamp))),
    ]
    out = b'!<arch>\n'
    for name, data in members:
        out += f'{name:<16}{stamp:<12}{0:<6}{0:<6}{"100644":<8}{len(data):<10}`\n'.encode()+data+b'\n'*(len(data) % 2)
    return out


def store(tags, region):
    """One RPM header: an index of tags sorted by number, then their values."""
    values, index = bytearray(), []
    for tag, kind, value in sorted(tags, key=lambda item: item[0]):
        width = {3: 2, 4: 4}.get(kind, 1)
        values += b'\0'*(-len(values) % width)
        offset = len(values)
        if kind in (3, 4):
            values += struct.pack('>%d%s' % (len(value), 'H' if kind == 3 else 'I'), *value)
        elif kind == 7:
            values += value
        else:
            value = [value] if isinstance(value, str) else value
            values += b''.join(item.encode()+b'\0' for item in value)
        count = 1 if kind == 6 else len(value)
        index.append((tag, kind, offset, count))
    # The first entry says the rest may not change. Its value is the last 16
    # bytes: the same entry, pointing back over the whole index.
    index.insert(0, (region, 7, len(values), 16))
    values += struct.pack('>IIiI', region, 7, -16*len(index), 16)
    return (b'\x8e\xad\xe8\x01\0\0\0\0'+struct.pack('>II', len(index), len(values))
            + b''.join(struct.pack('>IIiI', *entry) for entry in index)+bytes(values))


def redhat(cpu, version, entries, stamp, libraries, versions):
    release, arch = '1', CPUS[cpu][1]
    payload = bytearray()

    def member(name, mode, links, body, inode):
        fields = (inode, mode, 0, 0, links, stamp, len(body), 0, 0, 0, 0, len(name)+1, 0)
        head = b'070701'+b''.join(b'%08x' % field for field in fields)+name.encode()+b'\0'
        payload.extend(head+b'\0'*(-len(head) % 4)+body+b'\0'*(-len(body) % 4))
    files = {key: [] for key in ('size', 'mode', 'digest', 'link', 'flags', 'base', 'folder')}
    folders = []
    for inode, entry in enumerate(entries, 1):
        body = entry.link.encode() if entry.link is not None else entry.data or b''
        kind = 0o120000 if entry.link is not None else 0o100000 if entry.data is not None else 0o040000
        member('./'+entry.path, kind | entry.mode, 2 if kind == 0o040000 else 1, body, inode)
        parent, _, base = ('/'+entry.path).rpartition('/')
        if parent+'/' not in folders:
            folders.append(parent+'/')
        files['size'].append(len(body))
        files['mode'].append(kind | entry.mode)
        files['digest'].append(hashlib.sha256(entry.data).hexdigest() if entry.data is not None else '')
        files['link'].append(entry.link or '')
        files['flags'].append(entry.flags)
        files['base'].append(base)
        files['folder'].append(folders.index(parent+'/'))
    member('TRAILER!!!', 0, 1, b'', 0)
    packed = squeeze(bytes(payload))
    count = len(entries)

    # What rpmbuild would find in the app: each library, and each symbol version of it.
    needs = []
    for library in libraries:
        needs.append(library+'()(64bit)')
        needs += [f'{library}({symbols})(64bit)' for symbols in sorted(versions.get(library, ()), key=numbers)]
    # rpm itself has to know these features of the package. 0x100000a: its version, at most.
    features = [('rpmlib(CompressedFileNames)', '3.0.4-1'), ('rpmlib(FileDigests)', '4.6.0-1'),
                ('rpmlib(PayloadFilesHavePrefix)', '4.0-1'), ('rpmlib(PayloadIsXz)', '5.2-1')]
    label = f'{version}-{release}'
    tags = [
        (100, 8, ['C']), (1000, 6, NAME), (1001, 6, version), (1002, 6, release),
        (1004, 9, [SUMMARY]), (1005, 9, [ABOUT]), (1006, 4, [stamp]), (1007, 6, 'locker.wiki'),
        (1009, 4, [sum(files['size'])]), (1011, 6, 'Locker'), (1014, 6, 'MIT'), (1016, 9, ['Development/Tools']),
        (1020, 6, SITE), (1021, 6, 'linux'), (1022, 6, arch),
        (1028, 4, files['size']), (1030, 3, files['mode']), (1033, 3, [0]*count), (1034, 4, [stamp]*count),
        (1035, 8, files['digest']), (1036, 8, files['link']), (1037, 4, files['flags']),
        (1039, 8, ['root']*count), (1040, 8, ['root']*count),
        (1044, 6, f'{NAME}-{label}.src.rpm'), (1045, 4, [0xffffffff]*count),
        (1047, 8, [NAME, f'{NAME}({CPUS[cpu][3]})']),
        (1112, 4, [8, 8]), (1113, 8, [label, label]),
        (1049, 8, [name for name, _ in features]+needs),
        (1048, 4, [0x100000a]*len(features)+[0x4000]*len(needs)),
        (1050, 8, [limit for _, limit in features]+['']*len(needs)),
        (5046, 8, list(RECOMMENDS)), (5048, 4, [0]*len(RECOMMENDS)), (5047, 8, ['']*len(RECOMMENDS)),
        (1064, 6, '4.18.2'), (1095, 4, [1]*count), (1096, 4, list(range(1, count+1))), (1097, 8, ['']*count),
        (1116, 4, files['folder']), (1117, 8, files['base']), (1118, 8, folders),
        (1124, 6, 'cpio'), (1125, 6, 'xz'), (1126, 6, '6'),
        (5011, 4, [8]), (5062, 6, 'utf-8'),
        (5092, 8, [hashlib.sha256(packed).hexdigest()]), (5093, 4, [8]),
        (5097, 8, [hashlib.sha256(payload).hexdigest()]),
    ]
    header = store(tags, 63)
    signature = store([
        (269, 6, hashlib.sha1(header).hexdigest()), (273, 6, hashlib.sha256(header).hexdigest()),
        (1000, 4, [len(header)+len(packed)]), (1004, 7, hashlib.md5(header+packed).digest()),
        (1007, 4, [len(payload)]),
    ], 62)
    lead = struct.pack('>4sBBhh66shh16s', b'\xed\xab\xee\xdb', 3, 0, 0, CPUS[cpu][2],
                       f'{NAME}-{label}'.encode(), 1, 5, b'')
    return lead+signature+b'\0'*(-len(signature) % 8)+header+packed


def main(version, *cpus):
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', version):
        raise ValueError('expected a stable release version')
    # A release has both CPUs. A test build names the one it made.
    if any(cpu not in CPUS for cpu in cpus):
        raise ValueError('unknown CPU')
    for cpu in cpus or CPUS:
        for suffix, build in (('deb', debian), ('rpm', redhat)):
            entries, stamp = tree(cpu, suffix, version)
            app = next(entry.data for entry in entries if entry.path == f'{HOME}/{NAME}')
            libraries, versions = linked(app)
            unknown = [library for library in libraries if library not in DEBIAN]
            if unknown:
                raise ValueError('no package named for '+', '.join(unknown))
            file = dist/f'{NAME}-linux-{cpu}.{suffix}'
            file.write_bytes(build(cpu, version, entries, stamp, libraries, versions))
            print(file.name, file.stat().st_size)


if __name__ == '__main__':
    main(*sys.argv[1:])
