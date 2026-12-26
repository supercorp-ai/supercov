using System.Diagnostics;
using System.Reflection;
using System.Reflection.Metadata;
using System.Reflection.PortableExecutable;
using System.Runtime.Loader;
using System.Text.Json;

namespace Supercov.Worker;

/// <summary>
/// Runs tests for one mutant at a time, each in its own copy of the test assembly and the code under test.
/// worker &lt;test assembly&gt; &lt;assembly under test&gt;... ; one JSON command per line on standard input, one answer per line on standard output.
/// </summary>
static class Program
{
    static string tests = "";
    static readonly Dictionary<string, string> Own = new(StringComparer.OrdinalIgnoreCase);
    static Stream reply = null!;

    static void Main(string[] argv)
    {
        reply = Console.OpenStandardOutput();
        var input = new StreamReader(Console.OpenStandardInput());
        // Tests may print; the answers must stay readable.
        Console.SetOut(TextWriter.Null);
        Console.SetError(TextWriter.Null);
        Console.SetIn(TextReader.Null);
        tests = Path.GetFullPath(argv[0]);
        Isolate(argv.Skip(1).Append(Path.GetFileNameWithoutExtension(tests)).Append("Supercov.Runtime"));
        string[][] cases = [];
        while (input.ReadLine() is { } line)
        {
            using var command = JsonDocument.Parse(line);
            var r = command.RootElement;
            switch (r.GetProperty("do").GetString())
            {
                case "record": Record(r.GetProperty("cases").GetString()!, r.GetProperty("parallel").GetBoolean()); break;
                case "cases": cases = JsonSerializer.Deserialize<string[][]>(File.ReadAllText(r.GetProperty("file").GetString()!))!; Answer(new { ready = cases.Length }); break;
                case "run": Try(r, cases); break;
            }
        }
    }

    static void Answer(object value)
    {
        var bytes = JsonSerializer.SerializeToUtf8Bytes(value);
        reply.Write(bytes);
        reply.WriteByte((byte)'\n');
        reply.Flush();
    }

    /// <summary>Everything that refers to the code under test must be loaded next to it.</summary>
    static void Isolate(IEnumerable<string> names)
    {
        var directory = Path.GetDirectoryName(tests)!;
        var references = new Dictionary<string, HashSet<string>>(StringComparer.OrdinalIgnoreCase);
        var own = names.ToHashSet(StringComparer.OrdinalIgnoreCase);
        foreach (var file in Directory.GetFiles(directory, "*.dll"))
        {
            try
            {
                using var pe = new PEReader(File.OpenRead(file));
                if (!pe.HasMetadata) continue;
                var m = pe.GetMetadataReader();
                if (!m.IsAssembly) continue;
                var name = Path.GetFileNameWithoutExtension(file);
                references[name] = m.AssemblyReferences.Select(h => m.GetString(m.GetAssemblyReference(h).Name)).ToHashSet(StringComparer.OrdinalIgnoreCase);
                // A library that writes types at run time (mocks) ties them to the first copy it sees.
                if (!name.StartsWith("xunit", StringComparison.OrdinalIgnoreCase) && m.TypeReferences.Select(m.GetTypeReference).Any(t => m.GetString(t.Name) == "ModuleBuilder" && m.GetString(t.Namespace) == "System.Reflection.Emit")) own.Add(name);
            }
            catch (BadImageFormatException) { }
        }
        for (var more = true; more;)
        {
            more = false;
            foreach (var (name, uses) in references) if (!own.Contains(name) && uses.Overlaps(own)) more |= own.Add(name);
        }
        foreach (var name in own) if (File.Exists(Path.Combine(directory, name + ".dll"))) Own[name] = Path.Combine(directory, name + ".dll");
    }

    sealed class Context() : AssemblyLoadContext("supercov", false)
    {
        protected override Assembly? Load(AssemblyName name) => name.Name != null && Own.TryGetValue(name.Name, out var path) ? LoadFromAssemblyPath(path) : null;
    }

    /// <summary>A fresh copy of the code with its switches within reach.</summary>
    sealed class Copy
    {
        readonly Context context = new();
        readonly Assembly assembly;
        readonly FieldInfo active, limit, stop, sink;
        readonly Func<Assembly, string[][]> list;
        readonly Action<Assembly, string[], bool, Func<string[], bool>> run;

        public Copy()
        {
            assembly = context.LoadFromAssemblyPath(tests);
            var s = context.LoadFromAssemblyPath(Own["Supercov.Runtime"]).GetType("Supercov.S", true)!;
            active = s.GetField("Active")!;
            limit = s.GetField("Limit")!;
            stop = s.GetField("Stop")!;
            sink = s.GetField("Sink")!;
            var entry = assembly.GetType("SupercovHook.Entry", true)!;
            list = entry.GetMethod("List")!.CreateDelegate<Func<Assembly, string[][]>>();
            run = entry.GetMethod("Run")!.CreateDelegate<Action<Assembly, string[], bool, Func<string[], bool>>>();
        }

        public int Active { set => active.SetValue(null, value); }
        public long Limit { set => limit.SetValue(null, value); }
        public bool Stopped { get => (bool)stop.GetValue(null)!; set => stop.SetValue(null, value); }
        public Action<string[], bool, double, long, int[]> Sink { set => sink.SetValue(null, value); }
        public string[][] List() { using (context.EnterContextualReflection()) return list(assembly); }
        public void Run(string[] cases, bool parallel, Func<string[], bool> each) { using (context.EnterContextualReflection()) run(assembly, cases, parallel, each); }
    }

    /// <summary>All tests once, noting which mutants each one reaches and how long it takes.</summary>
    static void Record(string file, bool parallel)
    {
        var clock = Stopwatch.StartNew();
        var copy = new Copy();
        var cases = copy.List();
        File.WriteAllText(file, JsonSerializer.Serialize(cases));
        var listed = clock.Elapsed.TotalSeconds;
        // Cases are matched to finished tests by class, method and, where a method has several, name.
        var rows = new List<object>();
        var failures = new List<object>();
        copy.Sink = (names, passed, seconds, turns, ids) => rows.Add(new { kind = names[0], group = names[1], type = names[2], method = names[3], name = names[4], passed, seconds, turns, ids });
        copy.Active = -1;
        copy.Run(cases.Select(c => c[0]).ToArray(), parallel, r => { if (r[3] == "0") lock (failures) failures.Add(new { type = r[0], method = r[1], name = r[2], why = r[4] }); return true; });
        Answer(new { listed, seconds = clock.Elapsed.TotalSeconds, cases = cases.Length, rows, failures });
    }

    static void Try(JsonElement r, string[][] cases)
    {
        var clock = Stopwatch.StartNew();
        var mutant = r.GetProperty("mutant").GetInt32();
        var chosen = r.GetProperty("cases").EnumerateArray().Select(c => cases[c.GetInt32()]).ToArray();
        var turns = r.GetProperty("turns").GetInt64();
        var flaky = r.TryGetProperty("known", out var known) ? known.EnumerateArray().Select(k => k.GetString()!).ToHashSet() : [];
        var confirm = r.GetProperty("confirm").GetBoolean();
        var copy = new Copy { Active = mutant, Limit = turns };
        var loaded = clock.Elapsed.TotalSeconds;
        var ran = 0;
        string[]? killer = null;
        string? error = null;
        try
        {
            copy.Run([.. chosen.Select(c => c[0])], false, t =>
            {
                ran++;
                if (t[3] == "1" || flaky.Contains(t[0] + "|" + t[1] + "|" + t[2])) return true;
                killer ??= t;
                return false;
            });
        }
        catch (Exception e) { error = e.ToString(); }
        var spent = copy.Stopped;
        var first = clock.Elapsed.TotalSeconds;
        // A kill counts only if the same test passes without the mutant, here or in a fresh copy.
        string? confirmed = null;
        if (confirm && killer != null && !spent)
        {
            var same = chosen.Where(c => c[1] == killer[0] && c[2] == killer[1]).ToArray();
            var named = same.Where(c => c[3] == killer[2]).ToArray();
            string[] again = [.. (named.Length > 0 ? named : same).Select(c => c[0])];
            confirmed = Passes(copy, again, killer) ? "here" : Passes(new Copy(), again, killer) ? "fresh" : "no";
        }
        Answer(new
        {
            mutant, ran, killer = killer == null ? null : string.Join("|", killer.Take(3)), why = killer?[4], spent, error, confirmed,
            loaded = Math.Round(loaded, 4), seconds = Math.Round(first, 4), total = Math.Round(clock.Elapsed.TotalSeconds, 4), memory = Environment.WorkingSet,
        });
    }

    static bool Passes(Copy copy, string[] cases, string[] killer)
    {
        copy.Active = 0;
        copy.Stopped = false;
        copy.Limit = long.MaxValue;
        var passed = false;
        copy.Run(cases, false, t =>
        {
            if (t[0] != killer[0] || t[1] != killer[1] || t[2] != killer[2]) return true;
            passed = t[3] == "1";
            return false;
        });
        return passed;
    }
}
