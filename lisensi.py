"""Writes the licences of every library inside laci.exe to target/LISENSI-PUSTAKA.txt: python lisensi.py"""
import json, os, re, subprocess
TARGET = 'x86_64-pc-windows-msvc'
def cargo(*words): return subprocess.run(['cargo', *words], check=True, capture_output=True, encoding='utf-8').stdout
used = set(re.findall(r'^(\S+) v(\S+)', cargo('tree', '-e', 'normal', '--prefix', 'none', '--target', TARGET), re.M))
packages = [p for p in json.loads(cargo('metadata', '--format-version', '1', '--filter-platform', TARGET))['packages']
            if (p['name'], p['version']) in used and p['name'] != 'laci']
texts, without = {}, []
for p in sorted(packages, key=lambda p: p['name']):
    folder = os.path.dirname(p['manifest_path']); found = False
    for root in (folder, os.path.join(folder, 'LICENSES')):
        for name in sorted(os.listdir(root)) if os.path.isdir(root) else []:
            path = os.path.join(root, name)
            # Slint is used under the GPL, whose text is in LICENSE.
            if os.path.isfile(path) and re.match(r'(licen[sc]e|copying|notice|copyright|unlicense)', name, re.I) or root != folder and name.startswith('GPL'):
                text = open(path, encoding='utf-8', errors='replace').read().strip()
                texts.setdefault(text, []).append(f"{p['name']} {p['version']}"); found = True
    if not found: without.append(p)
os.makedirs('target', exist_ok=True)
with open('target/LISENSI-PUSTAKA.txt', 'w', encoding='utf-8', newline='\n') as out:
    out.write('Laci memakai pustaka di bawah ini. Terima kasih untuk semua pembuatnya.\n\n')
    for p in packages: out.write(f"{p['name']} {p['version']}: {p['license']} {p['repository'] or ''}\n")
    for text, names in texts.items(): out.write(f"\n{'=' * 80}\n{', '.join(sorted(set(names)))}\n{'=' * 80}\n\n{text}\n")
print(len(packages), 'pustaka,', len(texts), 'teks. Tanpa file lisensi:', ', '.join(f"{p['name']} ({p['license']})" for p in without) or 'tidak ada')
