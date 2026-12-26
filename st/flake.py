"""flake.py <project dir> <edited file> <runs> <mode> <command>: how often the command fails, and which tests.
mode: same (nothing changes), edited (a new method each run), clean (no .supercov kept)."""
import collections, os, re, shutil, subprocess, sys, time
root, edited, runs, mode, command = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], sys.argv[5]
path = os.path.join(root, edited); text = open(path).read()
failed = collections.Counter(); bad = 0; shown = 0; began = time.time()
for n in range(runs):
    if mode == 'edited': open(path, 'w').write(text + f'\ndef supercov_edited_{n}; end\n')
    if mode == 'clean': shutil.rmtree(os.path.join(root, '.supercov'), ignore_errors=True)
    done = subprocess.run(['bash', '-c', command], cwd=root, capture_output=True, text=True, errors='replace')
    if done.returncode:
        bad += 1
        said = done.stdout + done.stderr
        names = re.findall(r'^\s*\d+\) (?:Failure|Error):\n(\S+)', said, re.M)
        failed.update(names or ['?'])
        if shown < 6:
            shown += 1; at = said.find('1) '); print(f'--- run {n}:\n' + said[max(at - 40, 0):][:1200], flush=True)
print(f'{mode}: {bad} of {runs} runs failed in {time.time() - began:.0f} s', dict(failed))
