KINDS = [('page faults, memory (kernel)', r'fault|folio|pte|rmqueue|anonymous|memcg|lruvec|alloc_|_alloc|zap_|mas_|mmap|munmap|vma|unmap|clear_page|clear_huge|kernel_init_pages|charge|swap|free_|_free|tlb|rmap|page|mm_|madvise|mprotect|filemap|xas_|xa_'),
 ('parsing (V8)', r'Scanner|AstValueFactory|AstRawString|ParserBase|PreParser|::Parser|PerfectKeywordHash|Scope::|DeclarationScope|CharacterStream|FuncNameInferrer|AstConsString|ParseInfo|parsing::|Declaration|VariableMap|AstNodeFactory|ExpressionParsing|PatternRewriter|ScopeInfo::Create|VariableProxy'),
 ('bytecode generation (V8)', r'interpreter::Bytecode|interpreter::Constant|interpreter::Register|interpreter::Handler|FeedbackVectorSpec|ControlFlowBuilder|SourcePositionTableBuilder|AstTraversal|InterpreterCompilationJob|Compiler::|FinalizeUnoptimized|interpreter::Block|interpreter::Loop'),
 ('baseline compiler (V8)', r'[Bb]aseline|Sparkplug|MacroAssembler|Assembler::'),
 ('optimizing compilers (V8)', r'maglev|compiler::|turboshaft|Turbo|Schedule|RegisterAllocat|OptimizedCompil|Lithium|deopt|Deopt'),
 ('code cache and snapshot reading (V8)', r'Deserializer|SnapshotByteSource|Snapshot|CodeSerializer|StringTable|PostProcess|SerializedCodeData|Checksum|SharedStringAccess|ComputeAndSetRawHash|Adler'),
 ('garbage collection (V8)', r'Scaveng|Mark|Sweep|Evacuat|GarbageCollect|heap::|Heap::|GCTracer|RememberedSet|SlotSet|PagedSpace|NewSpace|SemiSpace|MemoryChunk|Allocator|cppgc|ArrayBuffer(Sweeper|Extension)'),
 ('running JavaScript (V8)', r'^Builtins_|\[JIT\]|Runtime_|LookupIterator|JSObject|JSReceiver|JSFunction|Map::|TransitionsAccessor|DescriptorArray|IC::|Accessor|FeedbackVector|Object::|Factory::|Isolate::|Invoke|Execution::|HashTable|Dictionary|String|Script|SharedFunctionInfo|StackFrame|FrameSummary|CallSite|ErrorUtils|MessageFormatter|Context|JsonStringif|JsonPars|Json|RegExp|Date|Icu|icu_|Handle|Bootstrapper|Genesis|Template|ApiNatives|v8::'),
 ('starting the program (linker, ICU, crypto)', r'ld-linux|_dl_|enumEitherTrie|sprp|OPENSSL|ossl|EVP|ERR_|CRYPTO|bn_|probable|u_|ures|umutablecptrie|utrie|uprv|BN_'),
 ('files and processes (kernel)', r'vfs|ext4|path_|lookup|dentry|inode|open|read|write|stat|exec|elf_|clone|fork|copy_|namei|leftmatch_fb|link_path|do_sys|syscall|entry_|ksys|fput|fget|file_|seq_|proc_|jbd2|generic_|getname|strncpy|security|apparmor|cgroup|exit|release|wait_'),
 ('switching and waiting (kernel)', r'sched|switch|futex|spin_unlock|wake|rq_|update_|enqueue|dequeue|pick_|hrtimer|timer|irq|softirq|idle|ep_|epoll|eventfd|poll|ttwu|cpu|rcu|psi_|hv|hyperv')]
def kind(dso, symbol):
    kernel = 'kernel' in dso
    if 'ld-linux' in dso: return KINDS[8][0]
    if 'JIT' in dso: return KINDS[7][0]
    for name, pattern in KINDS:
        if ('(kernel)' in name) != kernel: continue
        if re.search(pattern, symbol): return name
    return 'other of the kernel' if kernel else 'other of ' + ('node' if dso == 'node' else 'libraries: ' + dso.split('.')[0])

chosen = [('nothing', f'tests/zz-0-nothing.test.js', False), ('commander', 'tests/zz-4-commander.test.js', False), ('fifty', 'tests/zz-6-fifty-tests.test.js', False), ('parsing', 'tests/zz-9-fifty-parsing.test.js', False), ('program', 'tests/fixtures/zz-p2-parsing.js', True)]
TIMES = 60; RATE = 9999
def sampled(c, f, p):
    cwd, env = environment(c, p); script = f'{out}/some.sh'; data = f'{out}/perf-some.data'; table = {}
    open(script, 'w').write(f'for i in $(seq {TIMES}); do node {f} > /dev/null 2>&1; done\n')
    r = subprocess.run(['perf', 'record', '-q', '-F', str(RATE), '-e', 'cpu-clock', '-o', data, '--', 'bash', script], cwd=cwd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    if r.returncode: print('perf', c, r.returncode, r.stderr[:500])
    r = subprocess.run(['perf', 'report', '-i', data, '--stdio', '-F', 'sample,comm,dso,symbol', '-t', '\t'], capture_output=True, text=True)
    for l in r.stdout.splitlines():
        q = [x.strip() for x in l.split('\t')]
        if len(q) < 4 or not q[0].isdigit() or q[1] in ('bash', 'perf', 'perf-exec', 'seq'): continue
        key = ('background' if q[1].startswith(('V8Worker', 'libuv', 'Delayed', 'Signal')) else 'main', q[2], re.sub(r'^\[.\] ', '', q[3])); table[key] = table.get(key, 0) + int(q[0]) * 1000 / RATE / TIMES
    os.remove(data); empty(); shutil.rmtree('/tmp/ov/v8cov', ignore_errors=True)
    return table
last = {}
for title, f, p in chosen:
    tables = {c: sampled(c, f, p) for c in cases}
    for where in ('main', 'background'):
        sums = {}
        for c in cases:
            for (w, dso, sym), n in tables[c].items():
                if w == where: k = kind(dso, sym); sums.setdefault(k, {}); sums[k][c] = sums[k].get(c, 0) + n
        print(f"\n{title}, {where} thread, ms per process: {'':<14}" + ''.join(f'{c:>9}' for c in cases) + '   over plain')
        for k, v in sorted(sums.items(), key=lambda x: -abs(x[1].get(cases[-1], 0) - x[1].get('plain', 0))): print(f"  {k:<44}" + ''.join(f'{v.get(c, 0):9.2f}' for c in cases) + '   ' + ''.join(f"{v.get(c, 0) - v.get('plain', 0):+9.2f}" for c in cases[1:]))
        print(f"  {'all':<44}" + ''.join(f"{sum(v.get(c, 0) for v in sums.values()):9.2f}" for c in cases))
        d = {k: tables[cases[-1]].get(k, 0) - tables['plain'].get(k, 0) for k in {*tables[cases[-1]], *tables['plain']} if k[0] == where}
        print(f'{title}, {where}: {cases[-1]} over plain, by function'); [print(f'  {v:+7.3f} ms  {kind(k[1], k[2])[:34]:<34} {k[1][:18]:<18} {k[2][:110]}') for k, v in sorted(d.items(), key=lambda x: -abs(x[1]))[:34]]
