"""Route 3: a hosted Claude model writes the general theorem where routes 1, 1b and 2 do not reach.

  python3 route3.py files <tasks.jsonl> [shard k/n]                       → the test files it needs
  python3 route3.py run <tasks.jsonl> <supergateway checkout> <out.jsonl> [shard k/n]

tasks.jsonl (data/route3-tasks.jsonl): one call per (function, theorem) that route 1b left stuck or
timed out, with its captured arguments and result, the lifted leaf and route 1b's stuck point.
The model (ROUTE3_MODEL, default claude-opus-5-5; needs ANTHROPIC_API_KEY) states and proves

  theorem general (x : T) (h0 : …) … : callOutcome P "src/…" "f" (args x) = <rhs>
  theorem link : callOutcome P "src/…" "f" (args <literal>) = .ok (.ok <captured result>)

with the tools lean_check (the two theorems, checked by Lean under SG_LIMIT and SG_MEMWRAP), grep
and read (over lean/ and the checkout's src/). Accepted when both check with no sorry, no
native_decide and only the standard axioms, `link` uses `general` (so its hypotheses hold at the
literal), and no hypothesis pins x to one value (general.py's `pinned`). Per task one JSON line:
accepted, attempts (lean_check calls), turns, tokens by kind, dollars, the accepted statement.
"""
import json, os, re, subprocess, sys, tempfile
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from general import lean_run, lean_str, mangle, pinned, shard  # noqa: E402
from general1b import val, flt, shape  # noqa: E402

here = os.path.dirname(os.path.abspath(__file__))
lean = os.path.dirname(here)
MODEL = os.environ.get('ROUTE3_MODEL', 'claude-opus-5-5')
CHECKS = int(os.environ.get('ROUTE3_CHECKS', '5'))
TURNS = int(os.environ.get('ROUTE3_TURNS', '30'))
# $ per million tokens: input, output, cache write (5 min), cache read
PRICES = {'claude-opus-5-5': (4.0, 20.0, 5.0, 0.20), 'claude-sonnet-5-5': (2.0, 10.0, 2.5, 0.10),
          'claude-fable-5-2': (8.0, 40.0, 10.0, 0.20), 'claude-opus-4-8': (5.0, 25.0, 6.25, 0.50)}
AXIOMS = {'propext', 'Classical.choice', 'Quot.sound'}

SYSTEM = """You write Lean 4 theorems about JavaScript functions translated to Lean (the JsLean \
shallow embedding: a JS program is a `JS` monad value; `run m E h` steps it from heap `h`).

A test called a function with literal arguments. Route 1b lifted one literal leaf of the \
arguments to a variable `x` and tried to prove the function's result for every `x` by symbolic \
evaluation (`js_run`), splitting on branches (`js_split`); that got stuck (shown below), usually \
on a regular expression or string case-mapping applied to `x`.

Your job: state and prove
  theorem general (x : T) <hypotheses> : callOutcome P mod name (args x) = <rhs>
  theorem link : callOutcome P mod name (args literal) = .ok (.ok <captured>)
- `general`'s left-hand side is fixed (you write only hypotheses, rhs and proof). The rhs is a \
term in x, e.g. `.ok (.ok (.bool true))` or `.ok (.ok (.str (…)))` (a `Shape`, see \
SgTheorems/Harness.lean).
- hypotheses must describe a set of values, not one value: `x = Str.ofString "a"` or anything \
equivalent is rejected. A precondition such as "x has no '-' or '_'" or "x.size < 10" is fine. \
The weaker the hypotheses, the better; no hypotheses is best.
- `link` must be proved from `general` (instantiate it at the literal and discharge the \
hypotheses), so its hypotheses are shown to hold at the test's input.
- no `sorry`, no `native_decide`, no new axioms. You may write auxiliary lemmas (`aux`) above.

Useful: `simp only [callOutcome, runWith_eq]; js_run [@exportOf]` evaluates symbolically from \
the program's start-up (the start-up itself is closed and evaluated by the kernel; \
`set_option js.closedRuns true` is on); `js_split [@exportOf]` splits on branches whose \
condition mentions x and leaves one goal per path; `trace_state` prints the goal. You can stop \
`js_run` where it gets stuck and continue by hand (rewrite with your lemmas about the stuck \
term, then `js_run` again). Read the library (JsLean/Regex.lean, JsLean/Core.lean, \
JsLean/Proof/*.lean, SgTheorems/*.lean) and the generated module (SgGen/M_*.lean) with grep and \
read. Each lean_check is expensive (up to several minutes); check pieces in `aux` first when it \
helps. Stop when lean_check accepts."""

TOOLS = [
    {'name': 'lean_check', 'description':
     'Check the two theorems with Lean. Returns "accepted" or the reasons and Lean\'s messages.',
     'input_schema': {'type': 'object', 'additionalProperties': False,
                      'required': ['aux', 'hypotheses', 'rhs', 'proof', 'link_proof'],
                      'properties': {
                          'aux': {'type': 'string', 'description': 'Lean declarations placed before `general` (may be empty)'},
                          'hypotheses': {'type': 'array', 'items': {'type': 'string'},
                                         'description': 'propositions about x, each becomes (hK : …)'},
                          'rhs': {'type': 'string', 'description': 'the result, a term in x'},
                          'proof': {'type': 'string', 'description': 'tactic block proving general (without `by`)'},
                          'link_proof': {'type': 'string', 'description': 'tactic block proving link from general (without `by`)'}}}},
    {'name': 'grep', 'description': 'Search lines (Python regex) in files under lean/ or the checkout (paths relative to them, glob allowed).',
     'input_schema': {'type': 'object', 'additionalProperties': False, 'required': ['pattern', 'path'],
                      'properties': {'pattern': {'type': 'string'}, 'path': {'type': 'string',
                                     'description': 'e.g. JsLean/Regex.lean, JsLean/Proof/*.lean, src/lib/headers.ts'}}}},
    {'name': 'read', 'description': 'Read lines of a file under lean/ or the checkout.',
     'input_schema': {'type': 'object', 'additionalProperties': False, 'required': ['path', 'start', 'count'],
                      'properties': {'path': {'type': 'string'}, 'start': {'type': 'integer'},
                                     'count': {'type': 'integer'}}}},
]


def resolve(path, repo):
    import glob
    out = []
    for root in (lean, repo):
        for p in sorted(glob.glob(os.path.join(root, path))):
            rp = os.path.realpath(p)
            if os.path.isfile(rp) and (rp.startswith(os.path.realpath(lean)) or rp.startswith(os.path.realpath(repo))):
                out.append(rp)
    return out


def tool_grep(inp, repo):
    rx = re.compile(inp['pattern'])
    hits = []
    for f in resolve(inp['path'], repo)[:200]:
        for n, line in enumerate(open(f, errors='replace'), 1):
            if rx.search(line):
                hits.append(f"{os.path.relpath(f, lean) if f.startswith(os.path.realpath(lean)) else os.path.relpath(f, repo)}:{n}: {line.rstrip()[:300]}")
                if len(hits) >= 80:
                    return '\n'.join(hits) + '\n(first 80 matches)'
    return '\n'.join(hits) or 'no matches'


def tool_read(inp, repo):
    fs = resolve(inp['path'], repo)
    if not fs:
        return 'no such file'
    lines = open(fs[0], errors='replace').read().splitlines()
    s = max(1, inp['start'])
    seg = lines[s - 1:s - 1 + min(max(1, inp['count']), 400)]
    return '\n'.join(f'{s + k}: {l[:400]}' for k, l in enumerate(seg)) or '(past the end)'


def statement(t):
    m = mangle(t['file_test'])
    P = f'SgGen.P_{m}.prog'
    at = tuple(t['leaf'])
    ty = 'Str' if t['kind'] == 'string' else 'Float'
    args = lambda x: '(do pure #[' + ', '.join(val(a, at, x, (j,)) for j, a in enumerate(t['args'])) + '])'
    lit = f'(Str.ofString {lean_str(t["value"])})' if t['kind'] == 'string' else flt(t['value'])
    call = lambda x: f"callOutcome {P} {lean_str(t['module'])} {lean_str(t['export'])} {args(x)}"
    return m, ty, call, lit


def check(t, c, d, tag):
    m, ty, call, lit = statement(t)
    for k, h in enumerate(c['hypotheses']):
        if pinned(h) or re.search(r'\bx\s*=\s*Str\.ofString|Str\.ofString\s+"[^"]*"\s*=\s*x\b', h):
            return False, f'hypothesis h{k} pins x to one value: {h}'
    text = ' '.join([c['aux'], c['proof'], c['link_proof']])
    if re.search(r'\bsorry\b|native_decide|\baxiom\b|implemented_by|extern', text):
        return False, 'sorry, native_decide, axioms, implemented_by and extern are not allowed'
    if not re.search(r'\bgeneral\b', c['link_proof']):
        return False, 'link_proof must use `general`'
    hs = ''.join(f' (h{k} : {h})' for k, h in enumerate(c['hypotheses']))
    src = f"""import SgTheorems.General
import SgGen.P_{m}
open JsLean JsLean.Sg JsLean.Proof
set_option maxRecDepth 100000
set_option maxHeartbeats 0
set_option js.closedRuns true
{c['aux']}

theorem general (x : {ty}){hs} : {call('x')} = {c['rhs']} := by
{indent(c['proof'])}

theorem link : {call(lit)} = .ok (.ok {shape(t['captured'])}) := by
{indent(c['link_proof'])}

#print axioms general
#print axioms link
"""
    res, ms, _, why, out = lean_run(src, d, tag)
    if res != 'proved':
        return False, f'{res} after {ms / 1000:.0f} s:\n{clip(out)}'
    ax = set()
    for line in re.findall(r"depends on axioms: \[([^\]]*)\]", out):
        ax |= {a.strip() for a in line.split(',') if a.strip()}
    if 'sorryAx' in ax or ax - AXIOMS:
        return False, f'uses axioms {sorted(ax - AXIOMS)}'
    return True, f'accepted ({ms / 1000:.0f} s)'


def indent(s):
    return '\n'.join('  ' + l for l in s.strip('\n').splitlines()) or '  skip'


def clip(out, n=6000):
    out = re.sub(r'/\S*/[\w.]+\.lean', 'check.lean', out)
    return out if len(out) <= n else out[:n // 2] + '\n…\n' + out[-n // 2:]


def solve(t, repo, d):
    import anthropic
    client = anthropic.Anthropic()
    m, ty, call, lit = statement(t)
    src = ''
    try:
        src = open(os.path.join(repo, t['module'])).read()
    except OSError:
        pass
    task = (f"Function `{t['export']}` of {t['module']} (TypeScript source below), called by the test "
            f"\"{t['test']}\" ({t['file_test']}) with arguments {json.dumps(t['args'])}; it returned "
            f"{json.dumps(t['captured'])}. Lifted leaf: argument path {t['leaf']} (a {t['kind']}, value "
            f"{json.dumps(t['value'])}) becomes x : {ty}.\n\nThe left-hand side of `general`:\n  {call('x')}\n"
            f"and of `link`:\n  {call(lit)} = .ok (.ok {shape(t['captured'])})\n\n"
            f"Route 1b stopped with: {t['result']}. {t.get('why') or ''}\n\n"
            f"Generated module: SgGen/M_{mangle(t['module'])}.lean; linked program: SgGen/P_{m}.lean.\n\n"
            f"```ts\n{src}\n```")
    msgs = [{'role': 'user', 'content': [{'type': 'text', 'text': task, 'cache_control': {'type': 'ephemeral'}}]}]
    rec = {'model': MODEL, 'attempts': 0, 'turns': 0, 'input_tokens': 0, 'output_tokens': 0,
           'cache_write_tokens': 0, 'cache_read_tokens': 0, 'accepted': False, 'checks': []}
    while rec['turns'] < TURNS and rec['attempts'] < CHECKS:
        rec['turns'] += 1
        with client.beta.messages.stream(
                model=MODEL, max_tokens=64000, system=SYSTEM, messages=msgs, tools=TOOLS,
                thinking={'type': 'adaptive'}, output_config={'effort': 'high'},
                cache_control={'type': 'ephemeral'},
                betas=['server-side-fallback-2026-07-01'], extra_body={'fallbacks': 'default'}) as st:
            resp = st.get_final_message()
        u = resp.usage
        rec['input_tokens'] += u.input_tokens
        rec['output_tokens'] += u.output_tokens
        rec['cache_write_tokens'] += u.cache_creation_input_tokens or 0
        rec['cache_read_tokens'] += u.cache_read_input_tokens or 0
        rec['served_by'] = resp.model
        if resp.stop_reason == 'refusal':
            rec['stop'] = 'refusal'
            break
        msgs.append({'role': 'assistant', 'content': resp.content})
        uses = [b for b in resp.content if b.type == 'tool_use']
        if not uses:
            rec['stop'] = f'no tool call ({resp.stop_reason})'
            break
        results = []
        for b in uses:
            inp = b.input if isinstance(b.input, dict) else {}
            try:
                if b.name == 'lean_check':
                    rec['attempts'] += 1
                    c = {k: inp.get(k, [] if k == 'hypotheses' else '') for k in ('aux', 'hypotheses', 'rhs', 'proof', 'link_proof')}
                    ok, why = check(t, c, d, f"r3{abs(hash(t['variant']))}_{rec['attempts']}")
                    rec['checks'].append({'ok': ok, 'why': why[:300]})
                    if ok:
                        rec.update(accepted=True, statement=c)
                    out = 'accepted' if ok else why
                elif b.name == 'grep':
                    out = tool_grep(inp, repo)
                elif b.name == 'read':
                    out = tool_read(inp, repo)
                else:
                    out = f'unknown tool {b.name}'
            except Exception as e:  # noqa
                out = f'tool error: {e}'
            results.append({'type': 'tool_result', 'tool_use_id': b.id, 'content': out})
        msgs.append({'role': 'user', 'content': results})
        if rec['accepted']:
            break
    p = PRICES.get(MODEL, PRICES['claude-opus-5-5'])
    rec['dollars'] = round((rec['input_tokens'] * p[0] + rec['output_tokens'] * p[1] +
                            rec['cache_write_tokens'] * p[2] + rec['cache_read_tokens'] * p[3]) / 1e6, 4)
    return rec


def main():
    cmd, tasks = sys.argv[1], [json.loads(l) for l in open(sys.argv[2]) if l.strip()]
    if os.environ.get('ROUTE3_ONE_PER_FUNCTION'):  # a pilot: the first task of each function
        firsts = {}
        for t in tasks:
            firsts.setdefault((t['module'], t['export']), t)
        tasks = list(firsts.values())
    if cmd == 'files':
        print(' '.join(sorted({t['file_test'] for t in shard(tasks, sys.argv[3] if len(sys.argv) > 3 else '')})))
        return
    repo, out_f = sys.argv[3], sys.argv[4]
    mine = shard(tasks, sys.argv[5] if len(sys.argv) > 5 else '')
    d = tempfile.mkdtemp()
    with open(out_f, 'a') as f:
        for t in mine:
            r = {k: t[k] for k in ('theorem', 'module', 'export', 'variant', 'kind', 'value')}
            r.update(solve(t, repo, d))
            f.write(json.dumps(r) + '\n')
            f.flush()
            print(t['variant'][:100], r['accepted'], r['attempts'], r['turns'], r['dollars'], flush=True)


if __name__ == '__main__':
    main()
