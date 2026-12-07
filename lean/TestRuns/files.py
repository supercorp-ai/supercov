"""The files a run may read, as a Lean list literal of (absolute path, text): the project's
package.json and its other checked-in JSON files (data a test reads, under 64 kB), the root's directory listing (`/__lean/dir:<root>`), and `/__lean/os.json`, what node:os reports on this machine (Node's view of it)."""
import json, os, re, subprocess, sys

root = os.path.realpath(sys.argv[1])


def lean_str(text):
    out = []
    for ch in text:
        if ch == '\\':
            out.append('\\\\')
        elif ch == '"':
            out.append('\\"')
        elif ch == '\n':
            out.append('\\n')
        elif ch == '\t':
            out.append('\\t')
        elif ord(ch) < 0x20:
            out.append('\\x%02x' % ord(ch))
        else:
            out.append(ch)
    return '"' + ''.join(out) + '"'


entries = []
# yargs' messages (y18n reads its locale file).
for rel in ['package.json', 'node_modules/yargs/locales/en.json']:
    p = os.path.join(root, rel)
    if os.path.isfile(p):
        entries.append(f'({lean_str(p)}, {lean_str(open(p, encoding="utf-8").read())})')
# The project's checked-in JSON (fixtures, baselines a test reads): what git tracks, as Node sees it.
try:
    tracked = subprocess.run(['git', '-C', root, 'ls-files', '-z', '--', '*.json'], capture_output=True,
                             text=True, check=True).stdout.split('\0')
except (OSError, subprocess.CalledProcessError):
    tracked = []
for rel in sorted(t for t in tracked if t and t != 'package.json' and not t.startswith('node_modules/')):
    p = os.path.join(root, rel)
    if os.path.isfile(p) and os.path.getsize(p) < 65536:
        try:
            entries.append(f'({lean_str(p)}, {lean_str(open(p, encoding="utf-8").read())})')
        except UnicodeDecodeError:
            pass
# The project root's directory listing (yargs finds package.json by walking up with escalade), and
# yargs' locales (y18n tries the locale's own file, then its language's).
entries.append(f'({lean_str("/__lean/dir:" + root)}, {lean_str(json.dumps(sorted(os.listdir(root))))})')
locales = os.path.join(root, 'node_modules/yargs/locales')
if os.path.isdir(locales):
    entries.append(f'({lean_str("/__lean/dir:" + locales)}, {lean_str(json.dumps(sorted(os.listdir(locales))))})')
OS_FACTS = ("const os = require('os'); process.stdout.write(JSON.stringify({ tmpdir: os.tmpdir(), "
            "homedir: os.homedir(), hostname: os.hostname(), networkInterfaces: os.networkInterfaces(), "
            "platform: os.platform(), type: os.type(), arch: os.arch(), release: os.release() }))")
try:
    facts = subprocess.run(['node', '-e', OS_FACTS], capture_output=True, text=True, check=True).stdout
    entries.append(f'({lean_str("/__lean/os.json")}, {lean_str(facts)})')
    # A name a test joins to the temporary directory (`join(tmpdir(), 'no-such-file')`) that is
    # not there: absent, as Node finds it (`/__lean/absent:<path>`).
    tmp = json.loads(facts)['tmpdir']
    named = re.compile(r"join\(\s*(?:os\.)?tmpdir\(\)\s*,\s*['\"]([^'\"/]+)['\"]\s*\)")
    absent = set()
    for top in ['test', 'tests']:
        for dirpath, dirnames, filenames in os.walk(os.path.join(root, top)):
            dirnames[:] = [d for d in dirnames if d != 'node_modules']
            for f in filenames:
                if f.endswith(('.ts', '.js', '.mjs', '.cjs', '.mts', '.cts')):
                    text = open(os.path.join(dirpath, f), encoding='utf-8', errors='replace').read()
                    # (a name ending in '-' is a mkdtemp prefix, not a path read)
                    absent.update(os.path.join(tmp, n) for n in named.findall(text) if not n.endswith('-'))
    for p in sorted(absent):
        if not os.path.lexists(p):
            entries.append(f'({lean_str("/__lean/absent:" + p)}, "")')
except (OSError, subprocess.CalledProcessError, ValueError, KeyError):
    pass
print('[' + ', '.join(entries) + ']')
