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
    static string tests = "", home = "";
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
        home = Directory.GetCurrentDirectory();
        string[] names = [.. argv.Skip(1), Path.GetFileNameWithoutExtension(tests), "Supercov.Runtime"];
        Isolate(names, Environment.GetEnvironmentVariable("SUPERCOV_ISOLATE") == "all");
        string[][] cases = [];
        while (input.ReadLine() is { } line)
        {
            using var command = JsonDocument.Parse(line);
            var r = command.RootElement;
            switch (r.GetProperty("do").GetString())
            {
                case "record": Record(r.GetProperty("cases").GetString()!, r.GetProperty("parallel").GetBoolean()); break;
                case "cases":
                    cases = JsonSerializer.Deserialize<string[][]>(File.ReadAllText(r.GetProperty("file").GetString()!))!;
                    foreach (var (c, seconds) in cases.Zip(r.GetProperty("seconds").EnumerateArray().Select(x => x.GetDouble())))
                        foreach (var name in new[] { Key(c[1], c[2], c[3]), Key(c[1], c[2]) }) Usual[name] = Math.Max(Usual.GetValueOrDefault(name), seconds);
                    var twice = Twice();
                    if (!twice) Isolate(names, true);
                    Answer(new { ready = cases.Length, twice, own = Own.Count });
                    break;
                case "run": Try(r, cases); break;
            }
        }
    }

    static void Answer(object value)
    {
        var bytes = JsonSerializer.SerializeToUtf8Bytes(value);
        lock (reply)
        {
            until = long.MaxValue;
            reply.Write(bytes);
            reply.WriteByte((byte)'\n');
            reply.Flush();
        }
    }

    // ---- a test that takes far longer than usual

    /// <summary>Seconds each test took without a mutant, by class, method and name, and by class and method.</summary>
    static readonly Dictionary<string, double> Usual = [];
    static long until = long.MaxValue;
    static string running = "", stage = "";
    static Thread? watch;

    static string Key(params string[] parts) => string.Join("|", parts);

    /// <summary>What runs now has this long.</summary>
    static void Allow(double seconds, string what)
    {
        running = what;
        Volatile.Write(ref until, Stopwatch.GetTimestamp() + (long)(seconds * Stopwatch.Frequency));
        if (watch != null) return;
        watch = new Thread(Watch) { IsBackground = true, Priority = ThreadPriority.Highest };
        watch.Start();
    }

    /// <summary>A thread that hangs cannot be ended, so the whole process goes.</summary>
    static void Watch()
    {
        while (true)
        {
            Thread.Sleep(50);
            if (Stopwatch.GetTimestamp() < Volatile.Read(ref until)) continue;
            lock (reply)
            {
                if (Stopwatch.GetTimestamp() < Volatile.Read(ref until)) continue;
                reply.Write(JsonSerializer.SerializeToUtf8Bytes(new { timeout = true, test = running, stage }));
                reply.WriteByte((byte)'\n');
                reply.Flush();
                Process.GetCurrentProcess().Kill();
            }
        }
    }

    /// <summary>A failed Debug.Assert fails the test, as it does under every test host.</summary>
    sealed class Asserts : TraceListener
    {
        public override void Fail(string? message) => Fail(message, null);
        public override void Fail(string? message, string? detail) => throw new InvalidOperationException("Debug.Assert: " + message + " " + detail);
        public override void Write(string? message) { }
        public override void WriteLine(string? message) { }
    }

    /// <summary>Can the tests be set up a second time in this process? A library that keeps state for the whole process may refuse.</summary>
    static bool Twice()
    {
        Allow(60, "setting up the tests");
        try { for (var i = 0; i < 2; i++) (warm = new Copy()).Start(); return true; }
        catch (TypeInitializationException) { warm = null; return false; }
        finally { Volatile.Write(ref until, long.MaxValue); }
    }

    /// <summary>Everything that refers to the code under test must be loaded next to it. With everything, each copy also gets its own set of the other libraries.</summary>
    static void Isolate(IEnumerable<string> names, bool everything)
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
        if (everything)
        {
            // What the test framework itself uses stays shared with it.
            var shared = references.Keys.Where(n => n.StartsWith("xunit", StringComparison.OrdinalIgnoreCase)).ToHashSet(StringComparer.OrdinalIgnoreCase);
            for (var queue = new Queue<string>(shared); queue.TryDequeue(out var name);)
                foreach (var use in references[name]) if (references.ContainsKey(use) && shared.Add(use)) queue.Enqueue(use);
            own.UnionWith(references.Keys.Where(n => !shared.Contains(n)));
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

        public void Start() { using (context.EnterContextualReflection()) System.Runtime.CompilerServices.RuntimeHelpers.RunModuleConstructor(assembly.ManifestModule.ModuleHandle); }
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
        Trace.Listeners.Clear();
        Trace.Listeners.Add(new Asserts());
        copy.Run(cases.Select(c => c[0]).ToArray(), parallel, r => { if (r[3] == "0") lock (failures) failures.Add(new { type = r[0], method = r[1], name = r[2], why = r[4] }); return true; });
        Answer(new { listed, seconds = clock.Elapsed.TotalSeconds, cases = cases.Length, rows, failures });
    }

    /// <summary>A copy used for one mutant after another. It is fast, because its code is compiled already, and only its confirmed kills count.</summary>
    static Copy? warm;

    sealed record Outcome(int Ran, string[]? Killer, string? Error, bool Spent);

    /// <summary>Runs tests in order until one fails. What tests can change for the whole process is put back first.</summary>
    static Outcome Attempt(Copy copy, int mutant, long turns, string[][] chosen, HashSet<string> flaky, string step)
    {
        var ran = 0;
        string[]? killer = null;
        string? error = null;
        Trace.Listeners.Clear();
        Trace.Listeners.Add(new Asserts());
        Directory.SetCurrentDirectory(home);
        stage = step;
        copy.Stopped = false;
        copy.Limit = turns;
        copy.Active = mutant;
        Allow(15, "before the first test");
        try
        {
            copy.Run([.. chosen.Select(c => c[0])], false, t =>
            {
                if (t[3] == "start") { Allow(3 + 5 * (Usual.TryGetValue(Key(t[0], t[1], t[2]), out var usual) || Usual.TryGetValue(Key(t[0], t[1]), out usual) ? usual : 2), t[2]); return true; }
                Allow(15, "after " + t[2]);
                ran++;
                if (t[3] == "1" || flaky.Contains(Key(t[0], t[1], t[2]))) return true;
                killer ??= t;
                return false;
            });
        }
        catch (Exception e) { error = e.ToString(); }
        copy.Active = 0;
        return new(ran, killer, error, copy.Stopped);
    }

    static void Try(JsonElement r, string[][] cases)
    {
        var clock = Stopwatch.StartNew();
        var mutant = r.GetProperty("mutant").GetInt32();
        var chosen = r.GetProperty("cases").EnumerateArray().Select(c => cases[c.GetInt32()]).ToArray();
        var turns = r.GetProperty("turns").GetInt64();
        var flaky = r.TryGetProperty("known", out var known) ? known.EnumerateArray().Select(k => k.GetString()!).ToHashSet() : [];
        string? before = null;
        var tried = 0.0;

        void Reply(Outcome x, string? confirmed, string where) => Answer(new
        {
            mutant, ran = x.Ran, killer = x.Killer == null ? null : Key(x.Killer[0], x.Killer[1], x.Killer[2]), why = x.Killer?[4], spent = x.Spent, error = x.Error, confirmed, where,
            warm = before, tried = Math.Round(tried, 4), total = Math.Round(clock.Elapsed.TotalSeconds, 4), memory = Environment.WorkingSet,
        });

        // The same test on its own: it has to fail with the mutant and pass without it.
        bool Certain(Func<Copy> place, string[] killer, string step)
        {
            var same = chosen.Where(c => c[1] == killer[0] && c[2] == killer[1]).ToArray();
            var named = same.Where(c => c[3] == killer[2]).ToArray();
            var again = named.Length > 0 ? named : same;
            if (again.Length == 0) return false;
            return Fails(Attempt(place(), mutant, turns, again, flaky, step + ", again"), killer) && Attempt(place(), 0, long.MaxValue, again, flaky, step + ", without").Killer == null;
        }

        static bool Fails(Outcome o, string[] killer) => o.Killer is { } k && Key(k[0], k[1], k[2]) == Key(killer[0], killer[1], killer[2]);

        if (!r.GetProperty("fresh").GetBoolean())
        {
            warm ??= new Copy();
            var quick = Attempt(warm, mutant, turns, chosen, flaky, "warm");
            tried = clock.Elapsed.TotalSeconds;
            if (quick.Spent) { warm = null; Reply(quick, null, "warm"); return; }
            if (quick.Error == null && quick.Killer != null && Certain(() => warm!, quick.Killer, "warm")) { Reply(quick, "alone", "warm"); return; }
            before = quick.Error != null ? "error" : quick.Killer != null ? "unsure" : "survived";
            // Something the mutant or an earlier one left behind: start over.
            if (quick.Error != null || quick.Killer != null) warm = null;
        }

        // A survivor is one only if it survives with nothing set up beforehand.
        var copy = new Copy();
        var o = Attempt(copy, mutant, turns, chosen, flaky, "fresh");
        string? sure = null;
        if (o.Killer is { } killer && !o.Spent)
        {
            // What the mutant changed while a type was set up stays in the copy, and sometimes the tests before it matter.
            sure = Certain(() => copy, killer, "fresh") ? "alone" : Certain(() => new Copy(), killer, "new") ? "alone, new" : InOrder(killer);
        }

        string InOrder(string[] killer)
        {
            if (!Fails(Attempt(new Copy(), mutant, turns, chosen, flaky, "order"), killer)) return "no";
            var without = Attempt(new Copy(), 0, long.MaxValue, chosen, flaky, "order, without");
            return without.Killer == null ? "in order" : Fails(without, killer) ? "without" : "no";
        }
        Reply(o, sure, "fresh");
    }
}
