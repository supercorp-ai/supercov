from pathlib import Path
import statistics,json,os,sys,subprocess,re,time
name=sys.argv[1]
case=json.loads(Path('benchmarks/mutation-csharp/projects.json').read_text())[name]
at=Path(os.environ['RUNNER_TEMP'])/'probe-scan'
at.mkdir()
tree=at/'project'
run=subprocess.run
run(['git','clone','-q',case['repo'],str(tree)],check=True)
run(['git','checkout','-q',case['sha']],cwd=tree,check=True)
for path,pattern in case.get('leaveOut',{}).items():
 p=tree/path
 p.write_text(''.join(x for x in p.read_text(encoding='utf-8-sig').splitlines(True) if not re.search(pattern,x)))
framework=case['framework']
run(['dotnet','build',case['test'],'-f',framework,'-c','Release','--verbosity','quiet'],cwd=tree,check=True)
libraries=[f for f in tree.rglob(Path(case['test']).stem+'.dll') if f.with_suffix('.deps.json').is_file()]
print('found',libraries,flush=True)
lib=max(libraries,key=lambda p:len(list(p.parent.glob('*.dll'))))
source=Path('runtime/csharp/worker/Worker.cs').read_text()
body=source[source.index('static class Own\n'):source.index('/// <summary>The tests and the code they test, loaded anew.')]
alt=body.replace('static class Own','static class Handles').replace('tables.GetString(t.Name) == "ModuleBuilder" && tables.GetString(t.Namespace) == "System.Reflection.Emit"','tables.StringComparer.Equals(t.Name, "ModuleBuilder") && tables.StringComparer.Equals(t.Namespace, "System.Reflection.Emit")')
assert 'StringComparer.Equals(t.Name' in alt
harness="""
static class Check
{
    static void Main(string[] args)
    {
        string[] names = [Path.GetFileNameWithoutExtension(args[0]), "Supercov.Runtime"];
        var all = args[2] == "all";
        var begin = GC.GetAllocatedBytesForCurrentThread();
        var now = Stopwatch.GetTimestamp();
        if (args[1] == "own")
            Own.Find(args[0], names, all);
        else
            Handles.Find(args[0], names, all);
        var ms = Stopwatch.GetElapsedTime(now).TotalMilliseconds;
        var bytes = GC.GetAllocatedBytesForCurrentThread() - begin;
        var list = Directory.GetFiles(Path.GetDirectoryName(args[0])!, "*.dll").Select(Path.GetFileNameWithoutExtension)
            .Where(s => (args[1] == "own" ? Own.Path(s) : Handles.Path(s)) != null).OrderBy(n => n).ToArray();
        Console.WriteLine(JsonSerializer.Serialize(new {ms, bytes, list}));
    }
}
"""
tools=at/'tools'
tools.mkdir()
(tools/'Check.cs').write_text(source[source.index('using System;'):source.index('/// <summary>A test case:')]+body+alt+harness)
(tools/'Check.csproj').write_text(f'<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>{framework}</TargetFramework><OutputType>Exe</OutputType><Nullable>enable</Nullable></PropertyGroup></Project>')
run(['dotnet','build','-c','Release','--verbosity','quiet'],cwd=tools,check=True)
binary=tools/'bin'/'Release'/framework/'Check.dll'
out=at/'out'
out.mkdir()
results={}
for mode in ('own','all'):
 matches=None
 pairs=[]
 for i in range(-1,18):
  pair={}
  for kind in (['own','handles'] if i%2==0 else ['handles','own']):
   start=time.monotonic()
   sample=json.loads(subprocess.check_output(['dotnet',str(binary),str(lib),kind,mode],cwd=tools))
   sample['wallMs']=(time.monotonic()-start)*1000
   current=sample.pop('list')
   if matches==None:matches=current
   assert matches==current and matches
   pair[kind]=sample
  if i>=0:pairs.append(pair)
 print(name,mode,len(matches),[(k,round(statistics.median(p['own'][k] for p in pairs),2),round(statistics.median(p['handles'][k] for p in pairs),2)) for k in ('ms','wallMs','bytes')])
 results[mode]=dict(assemblies=matches,pairs=pairs)
(out/(name+'.json')).write_text(json.dumps(dict(project=name,sha=case['sha'],framework=framework,dllCount=len(list(lib.parent.glob('*.dll'))),results=results),indent=2)+'\n')
