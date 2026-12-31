"""Reproduce the exact changes reported by both timed commands."""
import json, hashlib, subprocess, sys
from pathlib import Path

here = Path(__file__).parent
project = sys.argv[1]
out = Path(sys.argv[2]).resolve()
out.mkdir(exist_ok=True)
plan = json.loads((here / (project + '.json')).read_text())
raw = json.loads((out.parent/'archive/infection-0.json').read_text())
theirs = {entry['id']:entry['mutator'] for entry in raw['escaped']}
ours = {row['id']:row for row in map(json.loads,(out.parent/'archive/supercov-0.jsonl').open())}
results = []
sha = lambda data: hashlib.sha256(data).hexdigest()


def run(label, *args):
    with (out / (label + '.log')).open('wb') as stream:
        return subprocess.run(['timeout','60','php','-d','memory_limit=512M','vendor/bin/phpunit',
                               '--fail-on-risky','--fail-on-warning', *args],
                              stdout=stream, stderr=subprocess.STDOUT).returncode


assert run('control') == 0
for i, case in enumerate(plan):
    target = Path(case['file'])
    assert target.resolve().is_relative_to(Path.cwd()) and target.suffix == '.php'
    original = target.read_bytes()
    item = theirs[case['other']]
    assert item['originalFilePath'].endswith('/' + project + '/' + case['file'])
    assert original == item['originalSourceCode'].encode() and sha(original) == case['original']
    data = item['mutatedSourceCode'].encode()
    assert sha(data) == case['changed'] and data != original
    row = ours[case['id']]
    assert row['strong']['status'] == 'killed' and row['file'] == case['file']
    result = dict(case, trials=[])
    for trial in range(3):
        prefix = f'{i}-{trial}'
        try:
            target.write_bytes(data)
            code = run(prefix)
        finally:
            target.write_bytes(original)
        assert run(prefix + '-control') == 0
        result['trials'].append(code)
        if project == 'pennant':
            args = ['--order-by=reverse','--filter','test_it_(serializes_eloquent_models|can_use_eloquent_morph_map_for_scope_serialization)$']
            try:
                target.write_bytes(data)
                answer = run(prefix + '-order', *args)
            finally:
                target.write_bytes(original)
            assert run(prefix + '-order-control', *args) == 0
            result.setdefault('reversePair', []).append(answer)
    results.append(result)
    (out/'results.json').write_text(json.dumps(results,indent=2))
    print(i, result['trials'], flush=True)
