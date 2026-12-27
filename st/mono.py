# mono.py <repo key> <name=binary>...: one package of a real repository, tested from inside it, plain and with each binary
import glob, json, os, re, subprocess, sys, time
CASES = {
 "query": dict(repo="TanStack/query", cases=[("packages/query-core","npx vitest run"),("packages/react-query","npx vitest run"),("packages/query-persist-client-core","npx vitest run")]),
 "router": dict(repo="TanStack/router", build="npx nx run @tanstack/router-core:build", cases=[("packages/router-core","npx vitest run"),("packages/history","npx vitest run")]),
 "zod": dict(repo="colinhacks/zod", ref="v4.1.12", cases=[("packages/zod","npx vitest run"),(".","npx vitest run")]),
 "toolkit": dict(repo="reduxjs/redux-toolkit", cases=[("packages/toolkit","npx vitest --typecheck --run")]),
 "kit": dict(repo="sveltejs/kit", edit=("packages/kit/src/utils/fork.spec.js", "\texpect(stdout).toBe('out\\n'.repeat(128 * 1024));", "\tconsole.error('TAIL ' + JSON.stringify([process.version, stderr.length, stderr.slice(-700)]));\n\texpect(stdout).toBe('out\\n'.repeat(128 * 1024));"), cases=[("packages/kit","npx vitest run -c vitest.kit.config.js")]),
 "effect": dict(repo="Effect-TS/effect", ref="effect@3.19.19", cases=[("packages/effect","npx vitest run"),("packages/printer","npx vitest run"),("packages/platform","npx vitest run")]),
 "tldraw": dict(repo="tldraw/tldraw", cases=[("packages/state","npx vitest run"),("packages/store","npx vitest run"),("packages/editor","npx vitest run")]),
 "react-router": dict(repo="remix-run/react-router", build="pnpm --filter react-router build", cases=[("packages/react-router","node --experimental-vm-modules --no-warnings=ExperimentalWarning ../../node_modules/jest/bin/jest.js")]),
 "otel": dict(repo="open-telemetry/opentelemetry-js", build="npx nx run-many -t compile -p @opentelemetry/core @opentelemetry/resources", cases=[("packages/opentelemetry-core","npx mocha 'test/**/*.test.ts' --exclude 'test/browser/**/*.ts'"),("packages/opentelemetry-resources","npx mocha 'test/**/*.test.ts' --exclude 'test/**/browser/**/*.ts'")]),
 "langchain": dict(repo="langchain-ai/langchainjs", build="pnpm --filter @langchain/core build", cases=[("libs/langchain-core","npx vitest run")]),
 "tseslint": dict(repo="typescript-eslint/typescript-eslint", build="pnpm exec nx run-many -t build -p scope-manager utils rule-tester parser", cases=[("packages/scope-manager","npx vitest run"),("packages/utils","npx vitest run"),("packages/rule-tester","npx vitest run"),("packages/parser","npx vitest run")]),
 "xstate": dict(repo="statelyai/xstate", cases=[("packages/core","npx vitest run"),(".","npx vitest run --project xstate")]),
 "ai": dict(repo="vercel/ai", build="pnpm turbo build --filter=ai", cases=[("packages/provider-utils","npx vitest --config vitest.node.config.js --run"),("packages/ai","npx vitest --config vitest.node.config.js --run")]),
 "vite": dict(repo="vitejs/vite", build="pnpm --filter ./packages/vite build", cases=[(".","npx vitest run"),("packages/vite","npx vitest run")]),
}
key=sys.argv[1]; binaries=[tuple(a.split("=",1)) for a in sys.argv[2:]]; spec=CASES[key]
work=os.environ["RUNNER_TEMP"]+"/r"; os.makedirs(work,exist_ok=True); tree=f"{work}/{key}"
def sh(command, cwd, limit, env=None):
    started=time.time()
    try:
        r=subprocess.run(["bash","-c",command],cwd=cwd,capture_output=True,text=True,errors="replace",timeout=limit,env={**os.environ,**(env or {})})
        code,out=r.returncode,r.stdout+r.stderr
    except subprocess.TimeoutExpired as e:
        code,out="timeout",((e.stdout or b"")+(e.stderr or b"")).decode("utf8","replace")
    return code,re.sub(r"\x1b\[[0-9;?]*[A-Za-z]","",out),time.time()-started
ref=spec.get("ref"); at=f"--branch {ref!r} " if ref else ""
print(sh(f"git clone -q --depth 1 {at}https://github.com/{spec['repo']} {tree}; git -C {tree} log -1 --format=%H",work,300)[1].strip(),flush=True)
install=spec.get("install")
if not install:
    has=lambda f: os.path.exists(f"{tree}/{f}")
    install="pnpm install --frozen-lockfile" if has("pnpm-lock.yaml") else "yarn install" if has("yarn.lock") else "npm ci --legacy-peer-deps"
code,out,took=sh(install,tree,900); print(f"{install}: {code} in {took:.0f} s"); 
if code: print(out[-1500:])
if spec.get("build"):
    code,out,took=sh(spec["build"],tree,1200); print(f"{spec['build']}: {code} in {took:.0f} s")
    if code: print(out[-2500:])
if spec.get("edit"):
    path,old,new=spec["edit"]; text=open(f"{tree}/{path}").read(); print("edited", text.count(old)); open(f"{tree}/{path}","w").write(text.replace(old,new))
print("installed", sh("ls node_modules | wc -l; ls node_modules/.pnpm 2>/dev/null | wc -l",tree,60)[1].split(),flush=True)
def tests(out):
    lines=[l.strip() for l in out.splitlines()]
    keep=[l for l in lines if re.match(r"(Tests?:?|Test Files|Test Suites:|Type Errors|Errors)\s+\S",l) or re.match(r"\d+ (passing|failing|pending)",l)]
    # Mocha gives its time in the same line.
    return "; ".join(re.sub(r"\s+"," ",re.sub(r"\s*\([\d.]+ ?(?:ms|s|m)\)","",l)) for l in keep[-5:])
def reasons(out):
    # Each distinct message with what follows it, as the runner prints it below a FAIL line.
    lines=out.splitlines(); seen=[]; kept=[]
    for at,line in enumerate(lines):
        m=re.match(r"\s*(?:[^\s:]*Error|TypeError|ReferenceError|SyntaxError|Error|AssertionError)\b.*",line)
        if not m: continue
        key=re.sub(r"\d+","0",line.strip())[:160]
        if key in seen: continue
        seen.append(key); kept.append("\n        ".join(l[:400] for l in lines[max(0,at-2):at+9]))
    return kept
def state(): return sh("git status --porcelain --untracked-files=all | head -400",tree,120)[1]
only=os.environ.get("ONLY")
for directory,command in spec["cases"]:
    if only and not re.search(only,directory): continue
    cwd=f"{tree}/{directory}"; print(f"\n== {spec['repo']} {directory}: {command}",flush=True)
    if not os.path.isdir(cwd): print("   no such directory"); continue
    for _ in range(2):
        code,out,took=sh(command,cwd,900,{"CI":"1"}); plain=(code,tests(out)); after=state()
        print(f"   plain   exit {code} {took:6.1f} s | {tests(out)}",flush=True)
    if code: print("      "+"\n      ".join([l for l in out.splitlines() if re.search(r"FAIL|Error|✖|×",l)][:6]))
    for round in range(1,1+int(os.environ.get("ROUNDS","2"))):
        for name,binary in binaries:
            code,out,took=sh(f"{binary} -- {command}",cwd,1200,{"CI":"1","SUPERCOV_PHASE_TIMING":"1"})
            asked=time.time(); summary=sh(f"{binary} runs latest summary",cwd,120)[1]; asked=time.time()-asked
            lines=" ".join(l.strip() for l in summary.splitlines() if re.search(r"^\s*(lines|branches)\b",l,re.I))[:160]
            timing="; ".join(l.strip()[:300] for l in out.splitlines() if "[supercov] timings" in l)[:700]
            same=(code,tests(out))==plain
            print(f"   {name:7} exit {code} {took:6.1f} s | {tests(out)} | {lines} | {'as plain' if same else 'DIFFERENT'}",flush=True)
            print(f"      {timing}; first question {asked*1000:.0f} ms")
            if name=="new" and round==1:
                for beside in glob.glob(f"{cwd}/.supercov/workspaces/workspace/**/.supercov/own-dependents.json",recursive=True,include_hidden=True)[:2]: print("      with it:",open(beside).read()[:900])
            if not same:
                print("      "+"\n      ".join([l[:300] for l in out.splitlines() if re.search(r"FAIL|✖|×|\[supercov\]",l)][:24]),flush=True)
                print("      "+"\n      ".join([l[:500] for l in out.splitlines() if re.search(r"error TS\d+|TAIL ",l)][:30]),flush=True)
                for reason in reasons(out)[:14]: print("      -- reason\n        "+reason,flush=True)
            if round==1:
                stored=sorted(glob.glob(f"{cwd}/.supercov/runs/run_*"),key=os.path.getmtime)
                kept=os.environ["RUNNER_TEMP"]+"/runs"; os.makedirs(kept,exist_ok=True)
                if stored: sh(f"cp -R {stored[-1]} {kept}/{key}-{directory.replace('/','_')}-{name}; ls -la {stored[-1]}",cwd,120)
                for l in sh(f"ls -la {stored[-1]}",cwd,60)[1].splitlines() if stored else []: print("      stored:",l)
            now=state()
            if now!=after: print("      the checkout differs:", sorted(set(now.splitlines())^set(after.splitlines()))[:12]); after=now
