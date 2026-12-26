"""Line-by-line comparison of the VM's coverage with the prototype's.

usage: compare.py <vm lcov> <our lcov> <package dir> <out json>
"""

import json
import re
import sys
from pathlib import Path


def lcov(path, package):
    files, name = {}, None
    for row in Path(path).read_text().splitlines():
        if row.startswith('SF:'):
            name = row[3:]
            if name.startswith('/'):
                name = name.split(f'/{package.name}/', 1)[-1] if f'/{package.name}/' in name else name
                at = name.rfind('/lib/')
                name = name[at + 1:] if at >= 0 else name
            files[name] = {}
        elif row.startswith('DA:'):
            line, hits = row[3:].split(',')[:2]
            files[name][int(line)] = max(files[name].get(int(line), 0), int(hits))
    return files


def main():
    vm_path, our_path, package, out = sys.argv[1:]
    package = Path(package)
    vm, ours = lcov(vm_path, package), lcov(our_path, package)
    groups = {key: [] for key in ('same hit', 'same miss', 'only vm hit', 'only ours hit', 'vm line without ours', 'our line without vm')}
    for name in sorted(vm):
        theirs, mine = vm[name], ours.get(name)
        if mine is None:
            groups.setdefault('file missing in ours', []).append([name, len(theirs), sum(1 for h in theirs.values() if h)])
            continue
        source = (package / name).read_text().splitlines()
        for line in sorted({*theirs, *mine}):
            text = source[line - 1].strip()[:110] if line <= len(source) else '?'
            row = [name, line, text]
            if line not in mine:
                groups['vm line without ours'].append([*row, theirs[line]])
            elif line not in theirs:
                groups['our line without vm'].append([*row, mine[line]])
            elif bool(theirs[line]) == bool(mine[line]):
                groups['same hit' if mine[line] else 'same miss'].append(row)
            else:
                groups['only vm hit' if theirs[line] else 'only ours hit'].append(row)
    for name in sorted(set(ours) - set(vm)):
        groups.setdefault('file missing in vm', []).append([name, len(ours[name]), sum(1 for h in ours[name].values() if h)])
    Path(out).write_text(json.dumps(groups, indent=0))
    print(json.dumps({key: len(rows) for key, rows in groups.items()}))
    for key in ('only vm hit', 'only ours hit', 'vm line without ours', 'file missing in ours', 'file missing in vm'):
        for row in groups.get(key, [])[:25]:
            print(f'  {key}: {row}')


main()
