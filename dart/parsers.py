"""tree-sitter's Dart grammars against the Dart team's own parser.

usage: parsers.py dev <out> [seconds]
"""

import ctypes
import json
import site
import subprocess
import sys
import time
from collections import Counter
from pathlib import Path

from common import WORK, PROJECTS

HERE = Path(__file__).resolve().parent
GRAMMARS = {
    'crates.io tree-sitter-dart 0.3.0': ('https://github.com/nielsenko/tree-sitter-dart', '4928e18ce0c6a11ebd2bfb9db3766c70b17ad4dc'),
    'UserNobody14 main': ('https://github.com/UserNobody14/tree-sitter-dart', '0038280b774b65c1b89ba7fec50624d8baed9fe1'),
}


def fetch(url, commit, into):
    into.mkdir(parents=True)
    git = lambda *args: subprocess.run(['git', *args], cwd=into, check=True)
    git('init', '-q', '.')
    git('fetch', '-q', '--depth', '1', url, commit)
    git('-c', 'advice.detachedHead=false', 'checkout', '-q', 'FETCH_HEAD')


def language(name, url, commit):
    from tree_sitter import Language
    root = WORK / ('grammar-' + str(abs(hash(url)) % 10000))
    fetch(url, commit, root)
    sources = [str(p) for p in (root / 'src').glob('*.c')]
    library = root / 'dart.so'
    subprocess.run(['gcc', '-shared', '-fPIC', '-O2', '-I', str(root / 'src'), *sources, '-o', str(library)], check=True)
    function = ctypes.CDLL(str(library)).tree_sitter_dart
    function.restype = ctypes.c_void_p
    return Language(function())


def ranges(tree):
    """The same ranges the Dart program prints."""
    found = {'logical': set(), 'conditional': set(), 'if': set(), 'block': set(), 'arrow': set()}
    stack = [tree.root_node]
    while stack:
        node = stack.pop()
        kind = node.type
        named = [c for c in node.children if c.is_named and 'comment' not in c.type and not c.type.endswith('_operator')]
        if kind in ('logical_and_expression', 'logical_or_expression'):
            row, todo = [], [node]
            while todo:
                part = todo.pop(0)
                if part.type == kind:
                    inner = [c for c in part.children if c.is_named and 'comment' not in c.type and not c.type.endswith('_operator')]
                    # An operand may take several sibling nodes: split at the operator.
                    groups, last = [], []
                    for child in part.children:
                        if child.type in ('&&', '||', 'logical_and_operator', 'logical_or_operator'):
                            groups.append(last)
                            last = []
                        elif 'comment' not in child.type:
                            last.append(child)
                    groups.append(last)
                    for group in groups:
                        if len(group) == 1 and group[0].type == kind:
                            todo.append(group[0])
                        elif group:
                            row += [group[0].start_byte, group[-1].end_byte]
            if not (node.parent and node.parent.type == kind):
                pairs = sorted(zip(row[::2], row[1::2]))
                found['logical'].add(tuple(x for pair in pairs for x in pair))
        elif kind == 'conditional_expression':
            groups, last = [], []
            for child in node.children:
                if child.type in ('?', ':'):
                    groups.append(last)
                    last = []
                elif 'comment' not in child.type:
                    last.append(child)
            groups.append(last)
            if len(groups) == 3 and all(groups):
                found['conditional'].add(tuple(x for g in groups for x in (g[0].start_byte, g[-1].end_byte)))
        elif kind == 'if_statement':
            condition = node.child_by_field_name('condition')
            then = node.child_by_field_name('consequence')
            if condition is None:
                inside = [c for c in node.children if c.is_named and 'comment' not in c.type]
                condition, then = inside[0], then or inside[1]
            start, end = condition.start_byte, condition.end_byte
            text = tree.root_node.text[start:end] if condition.type.startswith('parenthesized') and condition.children[0].type == '(' else None
            if text is not None and node.children[1] == condition:
                inside = [c for c in condition.children if c.type not in ('(', ')') and 'comment' not in c.type]
                start, end = inside[0].start_byte, inside[-1].end_byte
            if not any(c.type == 'case' for c in node.children):
                found['if'].add((start, end, then.start_byte, then.end_byte))
        elif kind == 'block':
            found['block'].add((node.start_byte, node.end_byte))
        stack.extend(node.children)
    return found


def main():
    out = Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    subprocess.run([sys.executable, '-m', 'pip', 'install', '-q', '--break-system-packages', 'tree-sitter'], check=True)
    # The folder pip made did not exist when this program started.
    sys.path.append(site.getusersitepackages())
    folders = {}
    for name in ('bloc', 'dio', 'shelf', 'fl_chart'):
        fetch(PROJECTS[name]['repo'], PROJECTS[name]['commit'], WORK / 'corpus' / name)
        folders[name] = WORK / 'corpus' / name
    flutter = Path(subprocess.run(['which', 'flutter'], capture_output=True, text=True).stdout.strip()).resolve().parents[1]
    folders['flutter/packages'] = flutter / 'packages'
    subprocess.run(['cp', '-a', str(HERE / 'proto'), str(WORK / 'proto')], check=True)
    subprocess.run(['dart', 'pub', 'get'], cwd=WORK / 'proto', check=True, stdout=subprocess.DEVNULL)
    subprocess.run(['dart', 'compile', 'exe', 'bin/ranges.dart', '-o', WORK / 'ranges'], cwd=WORK / 'proto', check=True, stdout=subprocess.DEVNULL)
    lines = subprocess.run([WORK / 'ranges', *folders.values()], check=True, capture_output=True, text=True).stdout.splitlines()
    files = [json.loads(line) for line in lines]
    print(len(files), 'files,', sum(1 for f in files if f['errors']), 'with errors in the Dart parser')
    for f in [f for f in files if f['errors']][:20]:
        print('   Dart parser error in', f['path'].replace(str(WORK), '').replace(str(flutter), ''))
    from tree_sitter import Parser
    limit = float(sys.argv[3]) if len(sys.argv) > 3 else 150
    for name, (url, commit) in GRAMMARS.items():
        parser = Parser(language(name, url, commit))
        began, broken, seen, clean = time.monotonic(), [], 0, 0
        table = Counter()
        samples = {}
        for file in files:
            if file['errors'] or time.monotonic() - began > limit:
                continue
            seen += 1
            data = open(file['path'], 'rb').read()
            tree = parser.parse(data)
            if tree.root_node.has_error:
                broken.append(file['path'])
                continue
            clean += 1
            found = ranges(tree)
            for kind in ('logical', 'conditional', 'if', 'block'):
                want = {tuple(row) for row in file[kind]}
                table[kind, 'both'] += len(want & found[kind])
                table[kind, 'only Dart'] += len(want - found[kind])
                table[kind, 'only tree-sitter'] += len(found[kind] - want)
                for row in list(want - found[kind])[:1]:
                    samples.setdefault(kind, []).append((file['path'].split('/')[-1], data[row[0]:row[-1]].decode()[:120]))
        print(f'\n{name}: {seen} files in {time.monotonic() - began:.0f} s, {len(broken)} with parse errors ({100 * len(broken) / max(1, seen):.1f}%)')
        print('  ', {f'{kind} {what}': count for (kind, what), count in sorted(table.items())})
        for path in broken[:15]:
            print('   error in', path.replace(str(WORK), '').replace(str(flutter), ''))
        for kind, rows in samples.items():
            print('  ', kind, rows[:6])


main()
