"""Is each change a refactor (behaviour kept) or a behaviour change? One Claude API call per change.

  python3 classify-refactors.py <refactor-tasks.jsonl> <out.jsonl> [jobs]

refactor-tasks.jsonl (from changed-fns.py's output): every distinct change in the commits after the
pin that a test reaches: a function whose translated code changed (its old and new source), or a
module whose start-up changed (the file's diff). The model (REFACTOR_MODEL, default
claude-opus-5-5; needs ANTHROPIC_API_KEY) answers with a verdict; tokens and dollars per call are
recorded. This is the upper bound's classifier, not a proof: a refactor here is what a proof of
old ≡ new would have to establish.
"""
import concurrent.futures as cf, json, os, re, sys

MODEL = os.environ.get('REFACTOR_MODEL', 'claude-opus-5-5')
# $/M tokens: input, output, cache write, cache read
PRICES = {'claude-opus-5-5': (4.0, 20.0, 5.0, 0.20), 'claude-sonnet-5-5': (2.0, 10.0, 2.5, 0.10)}

SYSTEM = """You compare two versions of TypeScript code from an MCP gateway and decide whether the change \
keeps behaviour.

A change is a REFACTOR when, for every input and every state of the program, the new version's \
observable behaviour equals the old one's: the value it returns or resolves to, what it throws or \
rejects with, the calls it makes to other functions and the outside world (with the same arguments, \
in the same order), what it writes to shared state, and its timing in terms of awaits and \
scheduled tasks. Assume every function it calls behaves as it did before (a change to a callee is \
judged separately). Renaming locals, extracting or inlining a helper, reformatting, changing types \
only, or restructuring control flow with the same results are refactors. Changed messages, \
defaults, conditions, error handling, argument values, ordering of effects, or added or removed \
effects are BEHAVIOUR changes. If behaviour differs only for inputs the program can never pass, \
say so but still answer BEHAVIOUR unless the code itself makes those inputs impossible.

For a module start-up change you get the file's diff: judge only what runs when the module is \
loaded and the values it exports (functions whose bodies changed are judged separately).

End your answer with one line of JSON: {"verdict": "refactor" | "behaviour", "confidence": 0-1, \
"why": "<one sentence>"}"""


def one(client, t):
    if t['kind'] == 'changed':
        body = (f"File {t['file']}, function `{t['fn']}`.\n\nOld version:\n```ts\n{t['old']}\n```\n\n"
                f"New version:\n```ts\n{t['new']}\n```")
    else:
        body = f"File {t['file']}: its module start-up changed. The file's diff:\n```diff\n{t['diff']}\n```"
    rec = {'id': t['id'], 'kind': t['kind'], 'file': t['file'], 'fn': t['fn'], 'model': MODEL}
    try:
        with client.beta.messages.stream(
                model=MODEL, max_tokens=32000, system=SYSTEM,
                messages=[{'role': 'user', 'content': body}],
                thinking={'type': 'adaptive'}, output_config={'effort': 'medium'},
                betas=['server-side-fallback-2026-07-01'], extra_body={'fallbacks': 'default'}) as st:
            resp = st.get_final_message()
    except Exception as e:  # noqa
        rec.update(verdict=None, error=str(e)[:300])
        return rec
    u = resp.usage
    p = PRICES.get(MODEL, PRICES['claude-opus-5-5'])
    rec.update(input_tokens=u.input_tokens, output_tokens=u.output_tokens,
               cache_write_tokens=u.cache_creation_input_tokens or 0, cache_read_tokens=u.cache_read_input_tokens or 0,
               served_by=resp.model, stop=resp.stop_reason)
    rec['usd'] = round((rec['input_tokens'] * p[0] + rec['output_tokens'] * p[1] + rec['cache_write_tokens'] * p[2]
                        + rec['cache_read_tokens'] * p[3]) / 1e6, 4)
    text = ''.join(b.text for b in resp.content if getattr(b, 'type', '') == 'text')
    m = None
    for m in re.finditer(r'\{[^{}]*"verdict"[^{}]*\}', text):
        pass
    try:
        v = json.loads(m.group(0)) if m else {}
    except ValueError:
        v = {}
    if not v:
        w = re.search(r'"verdict"\s*:\s*"(refactor|behaviour|behavior)"', text)
        v = {'verdict': 'behaviour' if w and w.group(1) == 'behavior' else w.group(1)} if w else {}
    rec.update(verdict=v.get('verdict'), confidence=v.get('confidence'), why=v.get('why'), tail=text[-600:])
    return rec


def main():
    import anthropic
    client = anthropic.Anthropic()
    tasks = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
    only = set(filter(None, os.environ.get('REFACTOR_IDS', '').split(',')))
    if only:
        tasks = [t for t in tasks if t['id'] in only]
    jobs = int(sys.argv[3]) if len(sys.argv) > 3 else 8
    with open(sys.argv[2], 'w') as out, cf.ThreadPoolExecutor(jobs) as ex:
        for rec in ex.map(lambda t: one(client, t), tasks):
            out.write(json.dumps(rec) + '\n')
            out.flush()
            print(rec['id'], rec['kind'], rec.get('fn'), rec.get('verdict'), rec.get('usd'), flush=True)


if __name__ == '__main__':
    main()
