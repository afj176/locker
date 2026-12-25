"""Collect UI licenses and the available notices from the locked desktop crates."""
import json
from pathlib import Path
import subprocess

root = Path(__file__).resolve().parents[1]
targets = ('x86_64-pc-windows-msvc', 'x86_64-unknown-linux-gnu',
           'aarch64-unknown-linux-gnu', 'x86_64-apple-darwin', 'aarch64-apple-darwin')
packages = {}
for platform in targets:
    data = subprocess.check_output([
        'cargo', 'metadata', '--locked', '--offline', '--format-version=1',
        '--manifest-path', 'desktop/Cargo.toml', '--filter-platform', platform,
    ], cwd=root)
    for package in json.loads(data)['packages']:
        if package['source']:
            packages[package['id']] = package

lines = ['Locker Desktop', '', 'Fonts, icons and terminal libraries', '']
for file in sorted((root / 'desktop/ui/assets').glob('*-LICENSE.txt')):
    lines += [file.name, file.read_text(encoding='utf-8'), '']
lines += ['Rust dependencies across the five desktop targets, including build dependencies.',
          'See the source archives for additional project-specific notices.', '']
texts = {}
for key in sorted(packages):
    p = packages[key]
    label = p['name'] + ' ' + p['version']
    lines += [label + '  ' + (p['license'] or 'See source'),
              'https://crates.io/api/v1/crates/{name}/{version}/download'.format(**p)]
    if p.get('repository'):
        lines.append(p['repository'])
    directory = Path(p['manifest_path']).parent
    for file in sorted(directory.iterdir()):
        if not file.is_file() or not file.name.lower().startswith(
                ('license', 'licence', 'notice', 'copyright', 'copying')):
            continue
        text = file.read_text(encoding='utf-8', errors='replace').strip()
        if text:
            texts.setdefault(text, []).append(label + ' / ' + file.name)
    lines.append('')
for text, sources in texts.items():
    lines += ['-' * 72, *sources, '', text, '']
(root / 'target/desktop-licenses.txt').write_text('\n'.join(lines), encoding='utf-8', newline='\n')
print(f'Included the UI licenses and declarations for {len(packages)} desktop dependencies.')
