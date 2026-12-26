# stepfiles.py <project>: test files that do one thing more each, and programs a test could start
import os, sys
root = sys.argv[1]
T = "import test from 'node:test';\n"
A = "import assert from 'node:assert/strict';\n"
L = "import * as commander from '../index.js';\n"
def tests(n, body=lambda i: ''): return '\n' + '\n'.join(f"test('number {i}', () => {{\n{body(i)}}});\n" for i in range(n))
def checks(i): return ''.join(f"  assert.equal({i} + {k}, {i + k});\n" for k in range(5))
def parses(i): return ("  const program = new commander.Command();\n  program.option('-p, --port <number>', 'port').option('-d, --debug').argument('[file]');\n"
    f"  program.parse(['node', 'x', '-p', '{i}', 'some-file']);\n  assert.equal(program.opts().port, '{i}');\n  assert.deepEqual(program.args, ['some-file']);\n")
files = {
    'tests/zz-0-nothing.test.js': 'export {};\n',
    'tests/zz-1-runner.test.js': T + '\nexport { test };\n',
    'tests/zz-2-one-test.test.js': T + tests(1),
    'tests/zz-3-assert.test.js': T + A + '\nexport { assert };\n' + tests(1),
    'tests/zz-4-commander.test.js': T + A + L + '\nexport { assert, commander };\n' + tests(1),
    'tests/zz-5-ten-tests.test.js': T + A + L + '\nexport { assert, commander };\n' + tests(10),
    'tests/zz-6-fifty-tests.test.js': T + A + L + '\nexport { assert, commander };\n' + tests(50),
    'tests/zz-7-ten-checking.test.js': T + A + L + '\nexport { commander };\n' + tests(10, checks),
    'tests/zz-8-ten-parsing.test.js': T + A + L + tests(10, parses),
    'tests/zz-9-fifty-parsing.test.js': T + A + L + tests(50, parses),
    'tests/fixtures/zz-p0-nothing.js': 'export {};\n',
    'tests/fixtures/zz-p1-commander.js': L.replace("'../", "'../../") + '\nexport { commander };\n',
    'tests/fixtures/zz-p2-parsing.js': L.replace("'../", "'../../") + "\nconst program = new commander.Command();\nprogram.option('-p, --port <number>', 'port').option('-d, --debug').argument('[file]');\nprogram.parse(['node', 'x', '-p', '80', 'some-file']);\nconsole.log(program.opts());\n",
}
for name, text in files.items():
    with open(os.path.join(root, name), 'w') as f: f.write(text)
