"""jacoco.py <jacoco.xml> <lcov> <root> <out>: line by line, what JaCoCo says
of the plain run beside what Supercov says of its own."""
import os, re, sys, collections
import xml.etree.ElementTree as E
report, lcov, root, out = sys.argv[1:5]
ours, file = {}, None
for line in open(lcov, errors='replace'):
    line = line.rstrip('\n')
    if line.startswith('SF:'): file = line[3:]; ours[file] = {}
    elif line.startswith('DA:'):
        at, hits = line[3:].split(',')[:2]; ours[file][int(at)] = int(hits)
places = collections.defaultdict(list)
for path in ours:
    try: text = open(os.path.join(root, path), errors='replace').read()
    except OSError: continue
    package = re.search(r'^\s*package\s+([\w.`]+)', text, re.M)
    places[((package.group(1).replace('`', '') if package else '').replace('.', '/'), os.path.basename(path))].append(path)
parser = E.XMLParser()
tree = E.parse(report, parser)
count, samples = collections.Counter(), collections.defaultdict(list)
for package in tree.getroot().iter('package'):
    for source in package.findall('sourcefile'):
        found = places.get((package.get('name'), source.get('name')), [])
        if len(found) != 1: count['files not matched'] += 1; continue
        count['files'] += 1
        path = found[0]; text = open(os.path.join(root, path), errors='replace').read().splitlines()
        seen = set()
        for line in source.findall('line'):
            at, covered = int(line.get('nr')), int(line.get('ci')) > 0
            seen.add(at)
            mine = ours[path].get(at)
            kind = ('both' if covered else 'JaCoCo not, we do') if mine else ('JaCoCo does, we say no' if covered else 'neither') if mine is not None else ('only JaCoCo counts, run' if covered else 'only JaCoCo counts, not run')
            count[kind] += 1
            if kind not in ('both', 'neither'): samples[kind].append(f'{path}:{at}: {text[at-1].strip()[:160] if at <= len(text) else "?"}')
        for at in ours[path]:
            if at not in seen: count['only we count'] += 1; samples['only we count'].append(f'{path}:{at}: {text[at-1].strip()[:160]}')
with open(out, 'w') as file:
    for kind, lines in samples.items():
        file.write(f'== {kind}: {len(lines)}\n' + '\n'.join(lines) + '\n')
print(', '.join(f'{kind} {number}' for kind, number in sorted(count.items())))
for kind in ('JaCoCo not, we do', 'JaCoCo does, we say no'):
    for line in samples[kind][:12]: print(f'  {kind}: {line}')
