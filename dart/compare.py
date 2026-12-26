"""Line-by-line comparison of the VM's coverage with the prototype's.

usage: compare.py <vm lcov> <our lcov> <package dir> <out json> [<our report.json>]
"""

import json
import re
import sys
from pathlib import Path


def lcov(path, package, branches=None):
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
        elif row.startswith('BRDA:') and branches is not None:
            line, _, _, hits = row[5:].split(',')
            branches.setdefault(name, []).append((int(line), 0 if hits == '-' else int(hits)))
    return files


def why(text):
    """Why the VM lists a line that we do not count."""
    if text.startswith('@'):
        return 'annotation, which the VM reports for the method below it'
    if re.search(r'\bconst\b', text):
        return 'const constructor or constant'
    return 'other'


def blocks(vm, report, package):
    """Checks each block the VM counts as a branch against ours."""
    agree, differ, alone = 0, [], []
    ours = json.loads(Path(report).read_text())['files']
    for name, rows in vm.items():
        if name not in ours:
            continue
        source = (package / name).read_text().splitlines()
        for line, hits in rows:
            text = source[line - 1].strip()
            found = [hit for _, at, hit in ours[name]['functions'] if at == line or text.startswith('@') and line < at <= line + 4]
            found += [arm[3] for arm in ours[name]['branches'] if line in (arm[1], arm[4])]
            if not found and (text.endswith('{') or re.match(r'(case|default|else|on|\} (else|catch|on))\b', text)):
                # The VM names the line of the label, we name the first line of its code.
                found += [arm[3] for arm in ours[name]['branches'] if arm[4] and line < arm[4] <= line + 2]
            if not found:
                alone.append([name, line, text[:90], hits])
            elif bool(hits) in map(bool, found):
                agree += 1
            else:
                differ.append([name, line, text[:90], hits, found])
    return agree, differ, alone


def main():
    vm_path, our_path, package, out, *report = sys.argv[1:]
    package = Path(package)
    branches = {}
    vm, ours = lcov(vm_path, package, branches), lcov(our_path, package)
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
    reasons = {}
    for row in groups['vm line without ours']:
        reasons.setdefault(why(row[2]), []).append(row)
    print('  vm lines without ours:', {reason: len(rows) for reason, rows in reasons.items()})
    groups['vm line without ours'] = reasons.get('other', [])
    if report and branches:
        agree, differ, alone = blocks(branches, report[0], package)
        print(f'  vm blocks: {agree} agree, {len(differ)} differ, {len(alone)} without ours')
        for row in differ[:20]:
            print('   block differs', row)
        for row in alone[:12]:
            print('   block without ours', row)
    for key in ('only vm hit', 'only ours hit', 'vm line without ours', 'file missing in ours', 'file missing in vm'):
        for row in groups.get(key, [])[:25]:
            print(f'  {key}: {row}')


main()
