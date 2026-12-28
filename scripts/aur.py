"""Fill in the AUR package of a published Locker Desktop release.

Writes target/aur/PKGBUILD and target/aur/.SRCINFO, ready to commit to the AUR
repository of locker-desktop-bin. The checksums come from the release's own
SHA256SUMS-desktop, or from a file in that format given with --sums.
"""
from pathlib import Path
import re
import shlex
import sys
import urllib.request

repo = Path(__file__).resolve().parents[1]
RELEASES = 'https://github.com/afj176/locker/releases/download'
# makepkg writes these fields in this order, then the ones that end in a CPU.
ONE = ('pkgdesc', 'pkgver', 'pkgrel', 'url')
MANY = ('arch', 'license', 'depends', 'optdepends', 'provides', 'conflicts', 'noextract', 'options')
EACH = ('source', 'sha256sums')


def render(version, sums):
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', version):
        raise ValueError('expected a stable release version')
    digests = {}
    for line in sums.splitlines():
        digest, _, name = line.partition('  ')
        found = re.fullmatch(r'locker-desktop-linux-(x86_64|aarch64)\.deb', name)
        if found:
            if not re.fullmatch(r'[0-9a-f]{64}', digest) or found[1] in digests:
                raise ValueError('unexpected checksum line: '+line)
            digests[found[1]] = digest
    if set(digests) != {'x86_64', 'aarch64'}:
        raise ValueError('the release lists no Debian package for each CPU')
    build = (repo/'packaging/aur/PKGBUILD').read_text(encoding='utf-8').replace('\r', '')
    for mark, value in (('@VERSION@', version), ('@SHA256_X86_64@', digests['x86_64']),
                        ('@SHA256_AARCH64@', digests['aarch64'])):
        if build.count(mark) != 1:
            raise ValueError('expected one '+mark)
        build = build.replace(mark, value)
    # The fields are one line each and use only $pkgver, so they read without a shell.
    fields = {}
    for name, value in re.findall(r'^(\w+)=(.+)$', build.split('\npackage()')[0], re.M):
        items = shlex.split(value[1:-1] if value.startswith('(') else value)
        fields[name] = [item.replace('$pkgver', version) for item in items]
    name, = fields['pkgname']
    lines = ['pkgbase = '+name]
    for key in ONE+MANY:
        lines += [f'\t{key} = {item}' for item in fields[key]]
    for cpu in fields['arch']:
        for key in EACH:
            lines += [f'\t{key}_{cpu} = {item}' for item in fields[f'{key}_{cpu}']]
    known = {'pkgname', *ONE, *MANY, *(f'{key}_{cpu}' for key in EACH for cpu in fields['arch'])}
    if set(fields) != known:
        raise ValueError('a field .SRCINFO would lose: '+', '.join(sorted(set(fields) ^ known)))
    return build, '\n'.join(lines)+f'\n\npkgname = {name}\n'


def main(version, *options):
    if len(options) == 2 and options[0] == '--sums':
        sums = Path(options[1]).read_text(encoding='utf-8')
    elif not options:
        with urllib.request.urlopen(f'{RELEASES}/v{version}/SHA256SUMS-desktop', timeout=60) as response:
            sums = response.read().decode()
    else:
        raise SystemExit('usage: aur.py VERSION [--sums FILE]')
    out = repo/'target/aur'
    out.mkdir(parents=True, exist_ok=True)
    for file, content in zip(('PKGBUILD', '.SRCINFO'), render(version, sums)):
        (out/file).write_text(content, encoding='utf-8', newline='\n')
    print('Wrote', out/'PKGBUILD', 'and .SRCINFO for', version)


if __name__ == '__main__':
    main(*sys.argv[1:])
