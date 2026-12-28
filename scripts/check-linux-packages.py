"""Read the Debian and RPM packages back and fail closed on anything unexpected.

This parser shares no code with scripts/linux-packages.py, which wrote them. It
holds each package against the Linux bundle it was made from: the same
programs, in the system layout, with the marker that turns Locker's updater off.
"""
from io import BytesIO
from pathlib import Path
import hashlib
import lzma
import re
import struct
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT/'target/desktop-dist'
ASSETS = ROOT/'packaging/linux'
HOME = 'usr/lib/locker'
# For each CPU: Debian's name, its number in an ELF program and in an RPM lead.
CPUS = {'x86_64': ('amd64', 62, 1), 'aarch64': ('arm64', 183, 19)}
PROGRAMS = ('locker', 'locker-desktop', 'locker-project', 'locker-images', 'locker-runtime-v1')
# The libraries the app has always needed, as each family of packages names them.
DEBIAN = ('libgtk-3-0t64 | libgtk-3-0', 'libwebkit2gtk-4.1-0', 'libglib2.0-0t64 | libglib2.0-0')
REDHAT = ('libgtk-3.so.0()(64bit)', 'libwebkit2gtk-4.1.so.0()(64bit)', 'libc.so.6()(64bit)')


def require(ok, label):
    if not ok:
        raise ValueError(label)


def text(name):
    return (ASSETS/name).read_bytes().replace(b'\r', b'')


def bundle(cpu, version):
    """The files of the Linux bundle: path to (kind, executable, bytes or link)."""
    header, _, body = (DIST/f'locker-desktop-linux-{cpu}.run').read_bytes().partition(b'\n__LOCKER_PAYLOAD__\n')
    require(f"version='{version}'".encode() in header and hashlib.sha256(body).hexdigest().encode() in header,
            'bundle version or checksum')
    files = {}
    with tarfile.open(fileobj=BytesIO(body), mode='r:gz') as archive:
        for item in archive:
            name = item.name.removeprefix('./')
            if name in ('', '.'):
                continue
            if item.isdir():
                files[name] = ('folder', True, None)
            elif item.issym():
                files[name] = ('link', True, item.linkname)
            else:
                require(item.isfile(), 'bundle entry '+name)
                files[name] = ('file', bool(item.mode & 0o111), archive.extractfile(item).read())
    return files


def unpack(blob):
    """A tar as path to (kind, mode, bytes or link), every entry owned by root."""
    files = {}
    with tarfile.open(fileobj=BytesIO(blob), mode='r:') as archive:
        for item in archive:
            # The first entry is the root itself, which tar reads back as a lone dot.
            name = '' if item.name == '.' else item.name.removeprefix('./')
            require((item.uid, item.gid, item.uname, item.gname) == (0, 0, 'root', 'root'), 'owner of '+item.name)
            require((item.name == '.' or item.name.startswith('./')) and name not in files, 'path '+item.name)
            if item.isdir():
                files[name] = ('folder', item.mode, None)
            elif item.issym():
                files[name] = ('link', item.mode, item.linkname)
            else:
                require(item.isfile(), 'entry '+item.name)
                files[name] = ('file', item.mode, archive.extractfile(item).read())
    return files


def debian(blob, cpu, version):
    require(blob[:8] == b'!<arch>\n', 'not a Debian package')
    members, at = [], 8
    while at < len(blob):
        name, size = blob[at:at+16].decode().rstrip(), int(blob[at+48:at+58])
        require(blob[at+58:at+60] == b'`\n', 'archive member')
        members.append((name, blob[at+60:at+60+size]))
        at += 60+size+size % 2
    require([name for name, _ in members] == ['debian-binary', 'control.tar.xz', 'data.tar.xz']
            and members[0][1] == b'2.0\n', 'Debian package members')
    control = unpack(lzma.decompress(members[1][1]))
    require(set(control) == {'', 'control', 'md5sums', 'postinst', 'prerm'}, 'control files')
    for script in ('postinst', 'prerm'):
        require(control[script] == ('file', 0o755, text(script)), script)
    fields = {}
    for line in control['control'][2].decode().splitlines():
        if not line.startswith(' '):
            key, _, value = line.partition(': ')
            require(key not in fields and value, 'control field '+line)
            fields[key] = value
    require(fields['Package'] == 'locker-desktop' and fields['Version'] == version
            and fields['Architecture'] == CPUS[cpu][0], 'Debian name, version or CPU')
    depends = fields['Depends'].split(', ')
    require(all(package in depends for package in DEBIAN), 'Debian dependencies')
    require(any(re.fullmatch(r'libc6 \(>= 2\.\d+\)', package) for package in depends), 'glibc floor')
    files = unpack(lzma.decompress(members[2][1]))
    sums = {path: digest for digest, path in
            (line.split('  ', 1) for line in control['md5sums'][2].decode().splitlines())}
    regular = {path: data for path, (kind, _, data) in files.items() if kind == 'file'}
    require(sums == {path: hashlib.md5(data).hexdigest() for path, data in regular.items()}, 'md5sums')
    require(int(fields['Installed-Size']) >= sum(map(len, regular.values()))//1024, 'installed size')
    return files


def header(blob, at):
    """One RPM header at `at`: its tags, and where it ends."""
    require(blob[at:at+8] == b'\x8e\xad\xe8\x01\0\0\0\0', 'RPM header magic')
    count, size = struct.unpack_from('>II', blob, at+8)
    values = at+16+16*count
    tags = {}
    for i in range(count):
        tag, kind, offset, length = struct.unpack_from('>IIiI', blob, at+16+16*i)
        start = values+offset
        if kind == 3:
            value = list(struct.unpack_from('>%dH' % length, blob, start))
        elif kind == 4:
            value = list(struct.unpack_from('>%dI' % length, blob, start))
        elif kind == 7:
            value = blob[start:start+length]
        else:
            require(kind in (6, 8, 9), 'RPM value type')
            value = []
            for _ in range(length):
                end = blob.index(b'\0', start)
                value.append(blob[start:end].decode())
                start = end+1
            value = value[0] if kind == 6 else value
        require(tag not in tags, 'repeated RPM tag')
        tags[tag] = value
    return tags, values+size


def redhat(blob, cpu, version):
    # The lead: format 3.0, a binary package, the CPU, the name, Linux, a signature header.
    lead = (b'\xed\xab\xee\xdb\3\0\0\0'+CPUS[cpu][2].to_bytes(2, 'big')
            + f'locker-desktop-{version}-1'.encode().ljust(66, b'\0')+b'\0\1\0\5'+bytes(16))
    require(blob[:96] == lead, 'RPM lead')
    signature, end = header(blob, 96)
    start = end+(-end % 8)
    require(not any(blob[end:start]) and set(signature) == {62, 269, 273, 1000, 1004, 1007}, 'RPM signature header')
    tags, body = header(blob, start)
    packed = blob[body:]
    head = blob[start:body]
    require(signature[273] == hashlib.sha256(head).hexdigest() and signature[269] == hashlib.sha1(head).hexdigest()
            and signature[1004] == hashlib.md5(head+packed).digest() and signature[1000] == [len(head)+len(packed)],
            'RPM header digests')
    require(tags[5092] == [hashlib.sha256(packed).hexdigest()] and tags[5093] == [8] and tags[5011] == [8],
            'RPM payload digest')
    require((tags[1000], tags[1001], tags[1002], tags[1021], tags[1022]) ==
            ('locker-desktop', version, '1', 'linux', cpu), 'RPM name, version or CPU')
    require(tags[1044] == f'locker-desktop-{version}-1.src.rpm' and tags[1014] == 'MIT', 'RPM source or licence')
    require((tags[1124], tags[1125]) == ('cpio', 'xz'), 'RPM payload format')
    require(tags[1047][0] == 'locker-desktop' and tags[1113] == [f'{version}-1']*2 and tags[1112] == [8, 8],
            'RPM provides')
    needs = dict(zip(tags[1049], zip(tags[1048], tags[1050])))
    require(len(tags[1049]) == len(tags[1048]) == len(tags[1050]) and all(name in needs for name in REDHAT),
            'RPM dependencies')
    require(needs['rpmlib(PayloadIsXz)'] == (0x100000a, '5.2-1'), 'RPM feature dependencies')
    require(any(re.fullmatch(r'libc\.so\.6\(GLIBC_2\.\d+\)\(64bit\)', name) for name in needs), 'glibc floor')
    data = lzma.decompress(packed)
    require(signature[1007] == [len(data)] and tags[5097] == [hashlib.sha256(data).hexdigest()], 'RPM payload size')
    # The header lists what rpm installs. The payload has to hold the same, in the same order.
    listed = []
    for i, base in enumerate(tags[1117]):
        path = (tags[1118][tags[1116][i]]+base).lstrip('/')
        mode, link = tags[1030][i], tags[1036][i]
        require((tags[1039][i], tags[1040][i]) == ('root', 'root'), 'owner of '+path)
        listed.append((path, mode, tags[1028][i], tags[1035][i], link))
    require([path for path, *_ in listed] == sorted(path for path, *_ in listed) and len(set(listed)) == len(listed),
            'RPM file order')
    files, at = {}, 0
    for path, mode, size, digest, link in listed:
        require(data[at:at+6] == b'070701', 'cpio entry')
        fields = [int(data[at+6+8*i:at+14+8*i], 16) for i in range(13)]
        name = data[at+110:at+110+fields[11]-1].decode()
        at += 110+fields[11]
        at += -at % 4
        content = data[at:at+fields[6]]
        at += fields[6]
        at += -at % 4
        require(name == './'+path and fields[1] == mode and fields[6] == size and fields[2:4] == [0, 0],
                'payload entry '+name)
        kind = {0o040000: 'folder', 0o100000: 'file', 0o120000: 'link'}[mode & 0o170000]
        if kind == 'file':
            require(digest == hashlib.sha256(content).hexdigest(), 'digest of '+path)
        else:
            require(digest == '' and (content.decode() == link if kind == 'link' else not content), 'entry '+path)
        files[path] = (kind, mode & 0o7777, content if kind == 'file' else link if kind == 'link' else None)
    require(data[at:at+6] == b'070701' and data[at+110:at+120] == b'TRAILER!!!', 'cpio trailer')
    require(tags[1009] == [sum(size for _, _, size, _, _ in listed)], 'RPM size')
    licences = [path for (path, *_), flags in zip(listed, tags[1037]) if flags == 128]
    require(licences == [f'usr/share/licenses/locker-desktop/{name}' for name in ('LICENSE', 'third-party-licenses.txt')],
            'RPM licence files')
    return files


def layout(files, cpu, kind, original):
    """The installed tree, whatever format carried it."""
    notices = 'usr/share/doc/locker-desktop' if kind == 'deb' else 'usr/share/licenses/locker-desktop'
    licence = notices+('/copyright' if kind == 'deb' else '/LICENSE')
    expected = {
        f'{HOME}/packaged': kind.encode()+b'\n',
        f'{HOME}/apparmor.profile': text('apparmor.profile'),
        'usr/share/applications/locker-desktop.desktop': text('locker-desktop.desktop'),
        'usr/share/icons/hicolor/128x128/apps/locker-desktop.png': original['peek.png'][2],
        licence: (ROOT/'LICENSE').read_bytes().replace(b'\r', b''),
        notices+'/third-party-licenses.txt': original['desktop-licenses.txt'][2],
    }
    for path, data in expected.items():
        require(files.get(path) == ('file', 0o644, data), path)
    for name in ('locker', 'locker-desktop'):
        require(files.get('usr/bin/'+name) == ('link', 0o777, '../lib/locker/'+name), 'command '+name)
    # Every program and private file of the bundle, byte for byte, where the programs look for them.
    inside = {path: entry for path, entry in files.items() if path.startswith(HOME+'/')}
    for name, (sort, executable, content) in original.items():
        if name in ('peek.png', 'desktop-licenses.txt'):
            continue
        mode = 0o777 if sort == 'link' else 0o755 if executable else 0o644
        require(inside.pop(f'{HOME}/{name}', None) == (sort, mode, content), 'bundled '+name)
    require(set(inside) == {f'{HOME}/packaged', f'{HOME}/apparmor.profile'}, 'unexpected files beside the programs')
    for name in PROGRAMS:
        program = files[f'{HOME}/{name}']
        require(program[:2] == ('file', 0o755) and program[2][:6] == b'\x7fELF\x02\x01'
                and struct.unpack_from('<H', program[2], 18)[0] == CPUS[cpu][1], 'program '+name)
    require(files.get(HOME) == ('folder', 0o755, None), 'program folder')
    system = {'', 'usr', 'usr/bin', 'usr/lib', 'usr/share', 'usr/share/applications', 'usr/share/doc',
              'usr/share/licenses', 'usr/share/icons', 'usr/share/icons/hicolor',
              'usr/share/icons/hicolor/128x128', 'usr/share/icons/hicolor/128x128/apps'}
    for path, (sort, mode, _) in files.items():
        # Read-only for everyone but root, with nothing that runs as another user.
        require(sort == 'link' or mode in (0o755, 0o644), 'mode of '+path)
        require(path in system or path in expected or path in (notices, 'usr/bin/locker', 'usr/bin/locker-desktop')
                or path == HOME or path.startswith(HOME+'/'), 'unexpected path '+path)
    entry = dict(line.split('=', 1) for line in text('locker-desktop.desktop').decode().splitlines() if '=' in line)
    require(entry['Exec'] == 'locker-desktop' and entry['Icon'] == 'locker-desktop' and entry['Type'] == 'Application',
            'desktop entry')


def main(version, *cpus):
    # A release has both CPUs. A test build names the one it made.
    require(all(cpu in CPUS for cpu in cpus), 'unknown CPU')
    require(b'profile locker "/usr/lib/locker/locker{' in text('apparmor.profile'), 'AppArmor profile path')
    for cpu in cpus or CPUS:
        original = bundle(cpu, version)
        for kind, read in (('deb', debian), ('rpm', redhat)):
            path = DIST/f'locker-desktop-linux-{cpu}.{kind}'
            layout(read(path.read_bytes(), cpu, version), cpu, kind, original)
            print(path.name, 'OK')


if __name__ == '__main__':
    main(*sys.argv[1:])
