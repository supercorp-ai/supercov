"""The files a run may read, as a Lean list literal of (absolute path, text): the project's
package.json, the root's directory listing (`/__lean/dir:<root>`), and `/__lean/os.json`, what node:os reports on this machine (Node's view of it)."""
import json, os, subprocess, sys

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
# The project root's directory listing (yargs finds package.json by walking up with escalade).
entries.append(f'({lean_str("/__lean/dir:" + root)}, {lean_str(json.dumps(sorted(os.listdir(root))))})')
OS_FACTS = ("const os = require('os'); process.stdout.write(JSON.stringify({ tmpdir: os.tmpdir(), "
            "homedir: os.homedir(), hostname: os.hostname(), networkInterfaces: os.networkInterfaces(), "
            "platform: os.platform(), type: os.type(), arch: os.arch(), release: os.release() }))")
try:
    facts = subprocess.run(['node', '-e', OS_FACTS], capture_output=True, text=True, check=True).stdout
    entries.append(f'({lean_str("/__lean/os.json")}, {lean_str(facts)})')
except (OSError, subprocess.CalledProcessError):
    pass
print('[' + ', '.join(entries) + ']')
