"""The classification tasks from changed-fns.py's output: every distinct change a test reaches.

  python3 refactor-tasks.py <supergateway clone> <changed.jsonl> <out refactor-tasks.jsonl>

A changed function once per (file, name, old source, new source); a module start-up once per
(file, old text, new text), with the file's diff. Removed functions and modules that tests reach
are behaviour changes by definition and get no task.
"""
import difflib, hashlib, json, subprocess, sys

repo, changed_f, out_f = sys.argv[1:4]


def show(rev, f):
    q = subprocess.run(['git', '-C', repo, 'show', f'{rev}:{f}'], capture_output=True, text=True)
    return q.stdout if q.returncode == 0 else ''


def key(r, c):
    """The task a change of commit r belongs to (None: no task)."""
    if c['kind'] == 'changed':
        return ('fn', c['file'], c['fn'], c['old'], c['new']), {'old': c['old'], 'new': c['new']}
    if c['kind'] == 'module start-up':
        o, n = show(r['parent'], c['file']), show(r['commit'], c['file'])
        k = ('mod', c['file'], hashlib.sha1(o.encode()).hexdigest(), hashlib.sha1(n.encode()).hexdigest())
        return k, {'diff': ''.join(difflib.unified_diff(o.splitlines(True), n.splitlines(True),
                                                        'old/' + c['file'], 'new/' + c['file'], n=3))}
    return None, None


if __name__ == '__main__':
    items = {}
    for line in open(changed_f):
        r = json.loads(line)
        for c in r['changes']:
            if not c['tests']:
                continue
            k, body = key(r, c)
            if k is not None and k not in items:
                items[k] = dict(id=f'c{len(items):03d}', kind=c['kind'], file=c['file'], fn=c['fn'], **body)
    with open(out_f, 'w') as o:
        for v in items.values():
            o.write(json.dumps(v) + '\n')
    print(len(items), 'tasks')
